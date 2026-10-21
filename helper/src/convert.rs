//! Smart-calculator conversions for the launcher: currency, time zones, units.
//!
//!   100 aud in hkd        9am perth in hong kong      5 km in mi
//!   $50 usd to aud        time in tokyo / now in nyc  30c in f
//!
//! `convert(q)` answers one JSON object
//!   {"kind":"currency|time|unit","display":"…","copy":"…","detail":"…"}
//! or None. It runs on every keystroke, so anything that is not a conversion
//! is turned away before any table or rate is touched.
//!
//! Rates come from open.er-api.com (free, no key), cached in
//! ~/.cache/thomas-launcher/rates.json and refreshed in the background once
//! the cache is a day old. The reply never waits on the network: offline, the
//! last cache answers and the detail line says how old it is.

use chrono::{DateTime, Duration, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

const RATES_URL: &str = "https://open.er-api.com/v6/latest/USD";
const UA: &str = "hanami-launcher-rates/0.1 (+https://github.com/tms-h/hanami)";
const RATES_MAX_AGE: i64 = 24 * 3600;
const RETRY_AFTER: i64 = 10 * 60;

// ------------------------------------------------------------------ entry

/// Everything a conversion depends on besides the query, so tests can fix it.
pub struct Ctx<'a> {
    pub now: DateTime<Utc>,
    pub local: Tz,
    pub rates: Option<&'a Rates>,
}

pub fn convert(q: &str) -> Option<String> {
    let lower = q.trim().to_lowercase();
    if !maybe_conversion(&lower) {
        return None;
    }
    let guard = rates_slot().lock().unwrap();
    let ctx = Ctx { now: Utc::now(), local: local_tz(), rates: guard.as_ref() };
    let have_rates = ctx.rates.is_some();
    let r = convert_with(&lower, &ctx);
    drop(guard);
    if !have_rates || r.as_ref().is_some_and(|j| j.contains("\"currency\"")) {
        maybe_refresh();
    }
    r
}

/// For the one-shot CLI: fetch now (blocking) when the cache is missing or
/// stale, since a background refresh would die with the process.
pub fn warm_blocking() {
    if cache_age().is_none_or(|a| a >= RATES_MAX_AGE) {
        if let Err(e) = fetch_rates() {
            eprintln!("launcher-helper: rates: {e}");
        }
    }
}

/// Load the rate cache and start a refresh if it is stale (serve start).
pub fn warm() {
    drop(rates_slot().lock());
    maybe_refresh();
}

/// The cheap gate: a separator word, or a "time in …" question.
fn maybe_conversion(lower: &str) -> bool {
    lower.contains(" in ")
        || lower.contains(" to ")
        || lower.contains(" as ")
        || lower.starts_with("time ")
        || lower.starts_with("now ")
}

pub fn convert_with(lower: &str, ctx: &Ctx) -> Option<String> {
    let lower = lower.trim();
    if !maybe_conversion(lower) {
        return None;
    }
    // "time in tokyo", "now in nyc", "time tokyo"
    for p in ["time in ", "now in ", "time at ", "time "] {
        if let Some(place) = lower.strip_prefix(p) {
            if let Some(r) = time_now_in(place, ctx) {
                return Some(r);
            }
        }
    }
    // Every " in " / " to " / " as " is a candidate split ("5 in in cm").
    for (i, _) in lower.match_indices(' ') {
        let rest = &lower[i..];
        let sep = [" in ", " to ", " as "].iter().find(|s| rest.starts_with(**s));
        let Some(sep) = sep else { continue };
        let (lhs, rhs) = (lower[..i].trim(), rest[sep.len()..].trim());
        if lhs.is_empty() || rhs.is_empty() {
            continue;
        }
        if let Some(r) = unit(lhs, rhs).or_else(|| currency(lhs, rhs, ctx)).or_else(|| time_at(lhs, rhs, ctx)) {
            return Some(r);
        }
    }
    None
}

fn reply(kind: &str, display: &str, copy: &str, detail: &str) -> String {
    serde_json::json!({ "kind": kind, "display": display, "copy": copy, "detail": detail }).to_string()
}

// ---------------------------------------------------------------- numbers

/// "1,000.5", "-5", "1.5k", "2m" -> value and the text after it.
fn leading_number(s: &str) -> Option<(f64, &str)> {
    let s = s.trim_start();
    let b = s.as_bytes();
    let mut end = 0;
    if end < b.len() && (b[end] == b'-' || b[end] == b'+') {
        end += 1;
    }
    let start_digits = end;
    while end < b.len() && (b[end].is_ascii_digit() || b[end] == b'.' || (b[end] == b',' && end > start_digits)) {
        end += 1;
    }
    let text: String = s[..end].chars().filter(|c| *c != ',').collect();
    if !text.bytes().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut v: f64 = text.parse().ok()?;
    let mut rest = &s[end..];
    // a bare k / m suffix multiplies only when nothing alphabetic follows it
    // directly ("1.5k aud"), so "5m" stays five metres.
    for (suf, mul) in [("k ", 1e3), ("bn ", 1e9)] {
        if let Some(r) = rest.strip_prefix(suf) {
            if currency_code(r.trim()).is_some() || r.trim().starts_with('$') {
                v *= mul;
                rest = r;
            }
        }
    }
    Some((v, rest.trim()))
}

/// At most 6 significant digits, no trailing zeros.
fn sig(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "0".into();
    }
    let mag = v.abs().log10().floor() as i32;
    let decimals = (5 - mag).clamp(0, 10) as usize;
    let s = format!("{v:.decimals$}");
    trim_zeros(&s)
}

fn fixed(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}")
}

fn trim_zeros(s: &str) -> String {
    if s.contains('.') {
        let t = s.trim_end_matches('0').trim_end_matches('.');
        if t == "-0" { "0".into() } else { t.into() }
    } else {
        s.into()
    }
}

/// Thousands separators for the display line.
fn grouped(s: &str) -> String {
    let (sign, body) = s.strip_prefix('-').map_or(("", s), |b| ("-", b));
    let (int, frac) = body.split_once('.').map_or((body, None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}

// ------------------------------------------------------------------ units

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dim {
    Length,
    Mass,
    Volume,
    Temp,
    Speed,
    Data,
    Duration,
    Area,
}

/// (names, dimension, factor to the base unit, display symbol)
/// Bases: m, kg, l, (temperature is special), m/s, byte, s, m².
const UNITS: &[(&[&str], Dim, f64, &str)] = &[
    (&["mm", "millimetre", "millimetres", "millimeter", "millimeters"], Dim::Length, 1e-3, "mm"),
    (&["cm", "centimetre", "centimetres", "centimeter", "centimeters"], Dim::Length, 1e-2, "cm"),
    (&["m", "metre", "metres", "meter", "meters"], Dim::Length, 1.0, "m"),
    (&["km", "kilometre", "kilometres", "kilometer", "kilometers", "kms"], Dim::Length, 1e3, "km"),
    (&["in", "inch", "inches", "\""], Dim::Length, 0.0254, "in"),
    (&["ft", "foot", "feet", "'"], Dim::Length, 0.3048, "ft"),
    (&["yd", "yard", "yards"], Dim::Length, 0.9144, "yd"),
    (&["mi", "mile", "miles"], Dim::Length, 1609.344, "mi"),
    (&["nmi", "nautical mile", "nautical miles"], Dim::Length, 1852.0, "nmi"),
    (&["mg", "milligram", "milligrams"], Dim::Mass, 1e-6, "mg"),
    (&["g", "gram", "grams", "gramme", "grammes"], Dim::Mass, 1e-3, "g"),
    (&["kg", "kgs", "kilo", "kilos", "kilogram", "kilograms"], Dim::Mass, 1.0, "kg"),
    (&["t", "tonne", "tonnes", "metric ton", "metric tons"], Dim::Mass, 1e3, "t"),
    (&["oz", "ounce", "ounces"], Dim::Mass, 0.028349523125, "oz"),
    (&["lb", "lbs", "pound", "pounds"], Dim::Mass, 0.45359237, "lb"),
    (&["st", "stone", "stones"], Dim::Mass, 6.35029318, "st"),
    (&["ml", "millilitre", "millilitres", "milliliter", "milliliters"], Dim::Volume, 1e-3, "ml"),
    (&["cl", "centilitre", "centilitres"], Dim::Volume, 1e-2, "cl"),
    (&["dl", "decilitre", "decilitres"], Dim::Volume, 1e-1, "dl"),
    (&["l", "litre", "litres", "liter", "liters"], Dim::Volume, 1.0, "l"),
    (&["m3", "m³", "cubic metre", "cubic metres", "cubic meter", "cubic meters"], Dim::Volume, 1e3, "m³"),
    (&["gal", "gallon", "gallons"], Dim::Volume, 3.785411784, "gal"),
    (&["qt", "quart", "quarts"], Dim::Volume, 0.946352946, "qt"),
    (&["pt", "pint", "pints"], Dim::Volume, 0.473176473, "pt"),
    (&["cup", "cups"], Dim::Volume, 0.2365882365, "cups"),
    (&["fl oz", "floz", "fluid ounce", "fluid ounces"], Dim::Volume, 0.0295735295625, "fl oz"),
    (&["tbsp", "tablespoon", "tablespoons"], Dim::Volume, 0.01478676478125, "tbsp"),
    (&["tsp", "teaspoon", "teaspoons"], Dim::Volume, 0.00492892159375, "tsp"),
    (&["c", "celsius", "centigrade", "degc", "degrees c", "degrees celsius"], Dim::Temp, 0.0, "°C"),
    (&["f", "fahrenheit", "degf", "degrees f", "degrees fahrenheit"], Dim::Temp, 1.0, "°F"),
    (&["k", "kelvin", "kelvins"], Dim::Temp, 2.0, "K"),
    (&["m/s", "mps", "metres per second", "meters per second"], Dim::Speed, 1.0, "m/s"),
    (&["km/h", "kmh", "kph", "kmph", "km/hr"], Dim::Speed, 1.0 / 3.6, "km/h"),
    (&["mph", "mi/h", "miles per hour"], Dim::Speed, 0.44704, "mph"),
    (&["kn", "knot", "knots", "kt"], Dim::Speed, 1852.0 / 3600.0, "kn"),
    (&["ft/s", "fps"], Dim::Speed, 0.3048, "ft/s"),
    (&["bit", "bits"], Dim::Data, 0.125, "bit"),
    (&["b", "byte", "bytes"], Dim::Data, 1.0, "B"),
    (&["kb", "kilobyte", "kilobytes"], Dim::Data, 1e3, "kB"),
    (&["mb", "megabyte", "megabytes"], Dim::Data, 1e6, "MB"),
    (&["gb", "gigabyte", "gigabytes"], Dim::Data, 1e9, "GB"),
    (&["tb", "terabyte", "terabytes"], Dim::Data, 1e12, "TB"),
    (&["kib", "kibibyte", "kibibytes"], Dim::Data, 1024.0, "KiB"),
    (&["mib", "mebibyte", "mebibytes"], Dim::Data, 1048576.0, "MiB"),
    (&["gib", "gibibyte", "gibibytes"], Dim::Data, 1073741824.0, "GiB"),
    (&["tib", "tebibyte", "tebibytes"], Dim::Data, 1099511627776.0, "TiB"),
    (&["kbit", "kilobit", "kilobits"], Dim::Data, 125.0, "kbit"),
    (&["mbit", "megabit", "megabits"], Dim::Data, 125e3, "Mbit"),
    (&["gbit", "gigabit", "gigabits"], Dim::Data, 125e6, "Gbit"),
    (&["ms", "millisecond", "milliseconds"], Dim::Duration, 1e-3, "ms"),
    (&["s", "sec", "secs", "second", "seconds"], Dim::Duration, 1.0, "s"),
    (&["min", "mins", "minute", "minutes"], Dim::Duration, 60.0, "min"),
    (&["h", "hr", "hrs", "hour", "hours"], Dim::Duration, 3600.0, "h"),
    (&["d", "day", "days"], Dim::Duration, 86400.0, "days"),
    (&["wk", "wks", "week", "weeks"], Dim::Duration, 604800.0, "weeks"),
    (&["month", "months"], Dim::Duration, 2629746.0, "months"),
    (&["yr", "yrs", "year", "years"], Dim::Duration, 31556952.0, "years"),
    (&["m2", "m²", "sq m", "sqm", "square metre", "square metres", "square meter", "square meters"], Dim::Area, 1.0, "m²"),
    (&["km2", "km²", "sq km", "square kilometre", "square kilometres"], Dim::Area, 1e6, "km²"),
    (&["ha", "hectare", "hectares"], Dim::Area, 1e4, "ha"),
    (&["acre", "acres", "ac"], Dim::Area, 4046.8564224, "acres"),
    (&["ft2", "ft²", "sq ft", "sqft", "square foot", "square feet"], Dim::Area, 0.09290304, "ft²"),
    (&["mi2", "mi²", "sq mi", "square mile", "square miles"], Dim::Area, 2589988.110336, "mi²"),
];

fn unit_named(name: &str) -> Option<(Dim, f64, &'static str)> {
    let n = name.trim().trim_start_matches('°').trim();
    let n = n.strip_prefix("degrees ").map_or(n, |r| r).trim();
    UNITS.iter().find(|u| u.0.contains(&n)).map(|u| (u.1, u.2, u.3))
}

fn to_kelvin(v: f64, which: f64) -> f64 {
    match which as i32 {
        0 => v + 273.15,
        1 => (v - 32.0) * 5.0 / 9.0 + 273.15,
        _ => v,
    }
}

fn from_kelvin(k: f64, which: f64) -> f64 {
    match which as i32 {
        0 => k - 273.15,
        1 => (k - 273.15) * 9.0 / 5.0 + 32.0,
        _ => k,
    }
}

fn unit(lhs: &str, rhs: &str) -> Option<String> {
    let (v, from_name) = leading_number(lhs)?;
    let (fd, ff, fs) = unit_named(from_name)?;
    let (td, tf, ts) = unit_named(rhs)?;
    if fd != td || fs == ts {
        return None;
    }
    let out = if fd == Dim::Temp { from_kelvin(to_kelvin(v, ff), tf) } else { v * ff / tf };
    let copy = sig(out);
    let sp = |s: &str| if s.starts_with('°') { String::new() } else { " ".into() };
    let display = format!("{}{}{}", grouped(&copy), sp(ts), ts);
    let detail = format!("{}{}{} → {}", trim_zeros(&format!("{v}")), sp(fs), fs, ts);
    Some(reply("unit", &display, &copy, &detail))
}

// --------------------------------------------------------------- currency

pub struct Rates {
    /// units of each currency per 1 USD
    pub per_usd: HashMap<String, f64>,
    /// when the source last updated the rates (unix seconds)
    pub updated: i64,
}

const CURRENCY_NAMES: &[(&str, &str)] = &[
    ("euro", "EUR"), ("euros", "EUR"), ("yen", "JPY"), ("yuan", "CNY"), ("rmb", "CNY"),
    ("renminbi", "CNY"), ("pound", "GBP"), ("pounds", "GBP"), ("quid", "GBP"), ("sterling", "GBP"),
    ("won", "KRW"), ("rupee", "INR"), ("rupees", "INR"), ("baht", "THB"), ("ringgit", "MYR"),
    ("peso", "MXN"), ("pesos", "MXN"), ("franc", "CHF"), ("francs", "CHF"), ("rand", "ZAR"),
];

/// Display prefix for a currency; others show the code after the number.
const SYMBOLS: &[(&str, &str)] = &[
    ("USD", "US$"), ("AUD", "A$"), ("HKD", "HK$"), ("NZD", "NZ$"), ("CAD", "C$"), ("SGD", "S$"),
    ("EUR", "€"), ("GBP", "£"), ("JPY", "¥"), ("CNY", "CN¥"), ("KRW", "₩"), ("INR", "₹"),
    ("TWD", "NT$"), ("THB", "฿"),
];

/// Prefixes written before an amount ("$50", "hk$50", "€20").
const PREFIXES: &[(&str, Option<&str>)] = &[
    ("us$", Some("USD")), ("a$", Some("AUD")), ("au$", Some("AUD")), ("hk$", Some("HKD")),
    ("nz$", Some("NZD")), ("c$", Some("CAD")), ("s$", Some("SGD")), ("€", Some("EUR")),
    ("£", Some("GBP")), ("¥", Some("JPY")), ("₩", Some("KRW")), ("₹", Some("INR")), ("$", None),
];

/// ISO code (3 letters) or a known name. The code must look like one; whether
/// the rate table has it is checked later.
fn currency_code(s: &str) -> Option<String> {
    let s = s.trim();
    if let Some((_, c)) = CURRENCY_NAMES.iter().find(|(n, _)| *n == s) {
        return Some((*c).into());
    }
    (s.len() == 3 && s.bytes().all(|b| b.is_ascii_alphabetic())).then(|| s.to_ascii_uppercase())
}

fn currency(lhs: &str, rhs: &str, ctx: &Ctx) -> Option<String> {
    let rates = ctx.rates?;
    let mut lhs = lhs.trim();
    let mut prefix_code: Option<&str> = None;
    for (p, code) in PREFIXES {
        if let Some(r) = lhs.strip_prefix(p) {
            lhs = r;
            prefix_code = *code;
            break;
        }
    }
    let (v, rest) = leading_number(lhs)?;
    let from = if rest.is_empty() { prefix_code.map(String::from)? } else { currency_code(rest)? };
    let to = currency_code(rhs)?;
    let (rf, rt) = (*rates.per_usd.get(&from)?, *rates.per_usd.get(&to)?);
    if from == to || rf <= 0.0 {
        return None;
    }
    let rate = rt / rf;
    let out = v * rate;
    let decimals = if matches!(to.as_str(), "JPY" | "KRW" | "IDR" | "VND") { 0 } else { 2 };
    let copy = fixed(out, decimals);
    let display = match SYMBOLS.iter().find(|(c, _)| *c == to) {
        Some((_, sym)) => format!("{sym} {}", grouped(&copy)),
        None => format!("{} {to}", grouped(&copy)),
    };
    let when = Utc.timestamp_opt(rates.updated, 0).single().map(|t| t.format("%-d %b").to_string()).unwrap_or_default();
    let stale = ctx.now.timestamp() - rates.updated > 2 * RATES_MAX_AGE;
    let detail = format!(
        "{} {from} → {to} · rate {} · {when}{}",
        trim_zeros(&format!("{v}")),
        sig(rate),
        if stale { " (offline, cached)" } else { "" }
    );
    Some(reply("currency", &display, &copy, &detail))
}

fn cache_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("HOME").ok()?).join(".cache/thomas-launcher/rates.json"))
}

pub fn parse_rates(raw: &str) -> Option<Rates> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let per_usd = v["rates"]
        .as_object()?
        .iter()
        .filter_map(|(k, r)| Some((k.to_ascii_uppercase(), r.as_f64()?)))
        .collect::<HashMap<_, _>>();
    if per_usd.is_empty() {
        return None;
    }
    let updated = v["time_last_update_unix"].as_i64().unwrap_or(0);
    Some(Rates { per_usd, updated })
}

static RATES: OnceLock<Mutex<Option<Rates>>> = OnceLock::new();
static FETCHING: AtomicBool = AtomicBool::new(false);
static LAST_TRY: AtomicI64 = AtomicI64::new(0);

fn rates_slot() -> &'static Mutex<Option<Rates>> {
    RATES.get_or_init(|| {
        let r = cache_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| parse_rates(&s));
        Mutex::new(r)
    })
}

/// The cache file's age decides (its mtime is when we fetched it).
fn cache_age() -> Option<i64> {
    let m = std::fs::metadata(cache_path()?).ok()?.modified().ok()?;
    Some(m.elapsed().map(|d| d.as_secs() as i64).unwrap_or(0))
}

fn maybe_refresh() {
    if cache_age().is_some_and(|a| a < RATES_MAX_AGE) {
        return;
    }
    let now = Utc::now().timestamp();
    if now - LAST_TRY.load(Ordering::Relaxed) < RETRY_AFTER || FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    LAST_TRY.store(now, Ordering::Relaxed);
    std::thread::spawn(|| {
        let _ = fetch_rates();
        FETCHING.store(false, Ordering::SeqCst);
    });
}

fn fetch_rates() -> Result<(), Box<dyn std::error::Error>> {
    let body = ureq::get(RATES_URL).set("User-Agent", UA).timeout(std::time::Duration::from_secs(10)).call()?.into_string()?;
    let rates = parse_rates(&body).ok_or("bad rates reply")?;
    let path = cache_path().ok_or("no HOME")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body)?;
    std::fs::rename(&tmp, &path)?;
    *rates_slot().lock().unwrap() = Some(rates);
    Ok(())
}

// ------------------------------------------------------------- time zones

/// (alias, zone, display name)
const ZONE_ALIASES: &[(&str, &str, &str)] = &[
    ("hk", "Asia/Hong_Kong", "Hong Kong"), ("hkt", "Asia/Hong_Kong", "HKT"),
    ("nyc", "America/New_York", "New York"), ("ny", "America/New_York", "New York"),
    ("new york city", "America/New_York", "New York"),
    ("sf", "America/Los_Angeles", "San Francisco"), ("san francisco", "America/Los_Angeles", "San Francisco"),
    ("la", "America/Los_Angeles", "Los Angeles"), ("seattle", "America/Los_Angeles", "Seattle"),
    ("uk", "Europe/London", "London"), ("england", "Europe/London", "London"),
    ("beijing", "Asia/Shanghai", "Beijing"), ("china", "Asia/Shanghai", "China"),
    ("delhi", "Asia/Kolkata", "Delhi"), ("new delhi", "Asia/Kolkata", "Delhi"), ("mumbai", "Asia/Kolkata", "Mumbai"),
    ("bangalore", "Asia/Kolkata", "Bangalore"), ("india", "Asia/Kolkata", "India"), ("ist", "Asia/Kolkata", "IST"),
    ("japan", "Asia/Tokyo", "Japan"), ("jst", "Asia/Tokyo", "JST"), ("korea", "Asia/Seoul", "Korea"), ("kst", "Asia/Seoul", "KST"),
    ("singapore", "Asia/Singapore", "Singapore"), ("sgt", "Asia/Singapore", "SGT"),
    ("utc", "UTC", "UTC"), ("gmt", "Etc/GMT", "GMT"), ("z", "UTC", "UTC"),
    ("awst", "Australia/Perth", "AWST"), ("acst", "Australia/Adelaide", "ACST"), ("aest", "Australia/Brisbane", "AEST"),
    ("aedt", "Australia/Sydney", "AEDT"), ("canberra", "Australia/Sydney", "Canberra"),
    ("pst", "America/Los_Angeles", "PST"), ("pdt", "America/Los_Angeles", "PDT"), ("pt", "America/Los_Angeles", "Pacific"),
    ("mst", "America/Denver", "MST"), ("mdt", "America/Denver", "MDT"),
    ("cst", "America/Chicago", "CST"), ("cdt", "America/Chicago", "CDT"),
    ("est", "America/New_York", "EST"), ("edt", "America/New_York", "EDT"), ("et", "America/New_York", "Eastern"),
    ("bst", "Europe/London", "BST"), ("cet", "Europe/Paris", "CET"), ("cest", "Europe/Paris", "CEST"),
    ("eet", "Europe/Athens", "EET"), ("nzst", "Pacific/Auckland", "NZST"), ("nzdt", "Pacific/Auckland", "NZDT"),
    ("nz", "Pacific/Auckland", "New Zealand"), ("wellington", "Pacific/Auckland", "Wellington"),
    ("dubai", "Asia/Dubai", "Dubai"), ("gst", "Asia/Dubai", "GST"), ("taipei", "Asia/Taipei", "Taipei"),
    ("bay area", "America/Los_Angeles", "Bay Area"), ("boston", "America/New_York", "Boston"),
    ("washington", "America/New_York", "Washington"), ("dc", "America/New_York", "Washington"),
    ("austin", "America/Chicago", "Austin"), ("dallas", "America/Chicago", "Dallas"),
    ("munich", "Europe/Berlin", "Munich"), ("frankfurt", "Europe/Berlin", "Frankfurt"),
    ("here", "", ""), ("local", "", ""),
];

fn zone_names() -> &'static HashMap<String, (Tz, String)> {
    static MAP: OnceLock<HashMap<String, (Tz, String)>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for tz in chrono_tz::TZ_VARIANTS.iter() {
            let name = tz.name();
            if name.starts_with("Etc/") || !name.contains('/') {
                continue;
            }
            let city = name.rsplit('/').next().unwrap_or(name).replace('_', " ");
            m.entry(city.to_lowercase()).or_insert((*tz, city));
            m.insert(name.to_lowercase(), (*tz, name.replace('_', " ")));
        }
        for (alias, zone, display) in ZONE_ALIASES {
            if let Ok(tz) = zone.parse::<Tz>() {
                m.insert((*alias).into(), (tz, (*display).into()));
            }
        }
        m
    })
}

fn local_tz() -> Tz {
    static LOCAL: OnceLock<Tz> = OnceLock::new();
    *LOCAL.get_or_init(|| {
        if let Ok(tz) = std::env::var("TZ") {
            if let Ok(t) = tz.trim_start_matches(':').parse() {
                return t;
            }
        }
        std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|p| p.to_str().and_then(|s| s.split("zoneinfo/").nth(1)).and_then(|z| z.parse().ok()))
            .unwrap_or(Tz::UTC)
    })
}

fn city_of(tz: Tz) -> String {
    tz.name().rsplit('/').next().unwrap_or("").replace('_', " ")
}

fn place(s: &str, ctx: &Ctx) -> Option<(Tz, String)> {
    let s = s.trim().trim_end_matches(['?', '.']).trim();
    let s = s.strip_prefix("the ").unwrap_or(s);
    if s.is_empty() || s == "here" || s == "local" {
        return Some((ctx.local, city_of(ctx.local)));
    }
    zone_names().get(s).cloned()
}

/// "9am", "9 am", "9:30pm", "21:00", "noon", "midnight", "now".
/// Needs am/pm or a colon, so a bare number never reads as a time.
fn time_spec(s: &str) -> Option<Option<NaiveTime>> {
    let s = s.trim();
    match s {
        "now" => return Some(None),
        "noon" | "midday" => return NaiveTime::from_hms_opt(12, 0, 0).map(Some),
        "midnight" => return NaiveTime::from_hms_opt(0, 0, 0).map(Some),
        _ => {}
    }
    let compact: String = s.chars().filter(|c| !c.is_whitespace() && *c != '.').collect();
    let (body, ampm) = if let Some(b) = compact.strip_suffix("am") {
        (b, Some(false))
    } else if let Some(b) = compact.strip_suffix("pm") {
        (b, Some(true))
    } else {
        (compact.as_str(), None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None if ampm.is_some() => (body.parse::<u32>().ok()?, 0),
        None => return None,
    };
    let h = match ampm {
        Some(pm) if (1..=12).contains(&h) => (h % 12) + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => h,
    };
    Some(Some(NaiveTime::from_hms_opt(h, m, 0)?))
}

/// "9am perth" / "perth 9am" / "9am" -> (time or now, place text)
fn split_time_place(lhs: &str) -> Option<(Option<NaiveTime>, &str)> {
    // try the time at the start (1 or 2 words: "9 am"), then at the end
    let idx: Vec<usize> = std::iter::once(0).chain(lhs.match_indices(' ').map(|(i, _)| i + 1)).collect();
    for n in [2usize, 1] {
        if idx.len() >= n {
            let cut = idx.get(n).map_or(lhs.len(), |i| i - 1);
            if let Some(t) = time_spec(&lhs[..cut]) {
                return Some((t, lhs[cut..].trim()));
            }
            let start = idx[idx.len() - n];
            if start > 0 {
                if let Some(t) = time_spec(&lhs[start..]) {
                    return Some((t, lhs[..start].trim()));
                }
            }
        }
    }
    None
}

fn hm(t: &DateTime<Tz>) -> String {
    t.format("%H:%M").to_string()
}

fn offset_note(a: &DateTime<Tz>, b: &DateTime<Tz>) -> String {
    let d = b.offset().fix().local_minus_utc() - a.offset().fix().local_minus_utc();
    if d == 0 {
        return "same time".into();
    }
    let (sign, d) = if d < 0 { ('−', -d) } else { ('+', d) };
    if d % 3600 == 0 {
        format!("{sign}{}h", d / 3600)
    } else {
        format!("{sign}{}h{:02}", d / 3600, (d % 3600) / 60)
    }
}

fn day_tag(t: &DateTime<Tz>, reference: chrono::NaiveDate) -> String {
    let d = t.date_naive();
    if d == reference {
        String::new()
    } else {
        format!(" {}", t.format("%a"))
    }
}

fn time_now_in(place_text: &str, ctx: &Ctx) -> Option<String> {
    let (tz, name) = place(place_text, ctx)?;
    if place_text.trim().is_empty() {
        return None;
    }
    let there = ctx.now.with_timezone(&tz);
    let here = ctx.now.with_timezone(&ctx.local);
    let display = format!("{}{} · {name}", hm(&there), day_tag(&there, here.date_naive()));
    let detail = format!("{} · {} {} · {}", there.format("%a %-d %b"), city_of(ctx.local), hm(&here), offset_note(&here, &there));
    Some(reply("time", &display, &hm(&there), &detail))
}

fn time_at(lhs: &str, rhs: &str, ctx: &Ctx) -> Option<String> {
    let (t, from_text) = split_time_place(lhs)?;
    let (from, from_name) = place(from_text, ctx)?;
    let (to, to_name) = place(rhs, ctx)?;
    let src = match t {
        None => ctx.now.with_timezone(&from),
        Some(t) => {
            let today = ctx.now.with_timezone(&from).date_naive();
            from.from_local_datetime(&today.and_time(t)).earliest().or_else(|| {
                // inside a DST gap: an hour later is the same wall clock reading
                from.from_local_datetime(&(today.and_time(t) + Duration::hours(1))).earliest()
            })?
        }
    };
    let dst = src.with_timezone(&to);
    let display = format!("{}{} · {to_name}", hm(&dst), day_tag(&dst, src.date_naive()));
    let detail = format!("{from_name} {} {} → {to_name} · {}", hm(&src), src.format("%a"), offset_note(&src, &dst));
    Some(reply("time", &display, &hm(&dst), &detail))
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn rates() -> Rates {
        let per_usd = [("USD", 1.0), ("AUD", 1.5), ("HKD", 7.8), ("JPY", 150.0), ("EUR", 0.9), ("GBP", 0.8)]
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
        Rates { per_usd, updated: 1792540800 } // 21 Oct 2026 00:00 UTC
    }

    fn ctx(r: &Rates) -> Ctx<'_> {
        Ctx {
            now: Utc.with_ymd_and_hms(2026, 10, 21, 4, 0, 0).unwrap(), // 12:00 Perth
            local: "Australia/Perth".parse().unwrap(),
            rates: Some(r),
        }
    }

    fn get(q: &str) -> Option<serde_json::Value> {
        let r = rates();
        convert_with(&q.to_lowercase(), &ctx(&r)).map(|s| serde_json::from_str(&s).unwrap())
    }

    fn display(q: &str) -> String {
        get(q).map(|v| v["display"].as_str().unwrap().to_string()).unwrap_or_default()
    }

    #[test]
    fn non_matches() {
        for q in ["spotify", "g cats", "1+2", "in", "cd ~/Work/in", "50 usd", "fire in the hole", "go to bed",
            "how to cook rice", "5 km", "time", "100 aud in", " in hkd", "100 xyz in abc", "5 km in kg"] {
            assert!(get(q).is_none(), "{q} -> {:?}", get(q));
        }
    }

    #[test]
    fn currency_cases() {
        assert_eq!(display("100 aud in hkd"), "HK$ 520.00");
        assert_eq!(get("100 aud in hkd").unwrap()["copy"], "520.00");
        assert_eq!(display("100aud to hkd"), "HK$ 520.00");
        assert_eq!(display("$50 usd in aud"), "A$ 75.00");
        assert!(get("$50 in aud").is_none()); // a bare $ is ambiguous
        assert_eq!(display("10 euros in usd"), "US$ 11.11");
        assert_eq!(display("1,000 usd in jpy"), "¥ 150,000");
        assert_eq!(display("1.5k usd to aud"), "A$ 2,250.00");
        assert!(get("100 aud in hkd").unwrap()["detail"].as_str().unwrap().contains("rate 5.2"));
    }

    #[test]
    fn stale_rates_say_so() {
        let mut r = rates();
        r.updated -= 5 * 86400;
        let c = ctx(&r);
        let v = convert_with("100 aud in hkd", &c).unwrap();
        assert!(v.contains("offline"), "{v}");
    }

    #[test]
    fn units_cases() {
        assert_eq!(display("5 km in mi"), "3.10686 mi");
        assert_eq!(display("30c in f"), "86°F");
        assert_eq!(display("30 °C to F"), "86°F");
        assert_eq!(display("0 k in c"), "-273.15°C");
        assert_eq!(display("10 lb to kg"), "4.53592 kg");
        assert_eq!(display("2 gal in l"), "7.57082 l");
        assert_eq!(display("1 gib in mb"), "1,073.74 MB");
        assert_eq!(display("90 min in h"), "1.5 h");
        assert_eq!(display("100 km/h in mph"), "62.1371 mph");
        assert_eq!(display("1 acre in m2"), "4,046.86 m²");
        assert_eq!(display("5 in in cm"), "12.7 cm");
        assert_eq!(display("10 pounds in kg"), "4.53592 kg");
        assert_eq!(display("1000000 m in km"), "1,000 km");
    }

    #[test]
    fn time_cases() {
        // 9:00 Perth (UTC+8) is 12:00 Sydney (AEDT, UTC+11) on 21 Oct
        assert_eq!(display("9am perth in sydney"), "12:00 · Sydney");
        assert_eq!(display("9am perth in hong kong"), "09:00 · Hong Kong");
        assert_eq!(display("9:30pm sydney to london"), "11:30 · London");
        assert_eq!(display("11pm perth in sydney"), "02:00 Thu · Sydney");
        assert_eq!(display("time in tokyo"), "13:00 · Tokyo");
        assert_eq!(display("now in nyc"), "00:00 · New York");
        assert_eq!(display("3pm in hk"), "15:00 · Hong Kong");
        assert_eq!(display("9 am perth in pst"), "18:00 Tue · PST");
        assert!(get("9am perth in sydney").unwrap()["detail"].as_str().unwrap().contains("+3h"));
        assert_eq!(get("time in tokyo").unwrap()["copy"], "13:00");
    }

    #[test]
    fn formatting() {
        assert_eq!(sig(3.106855961), "3.10686");
        assert_eq!(sig(1500.0), "1500");
        assert_eq!(sig(0.000123456789), "0.000123457");
        assert_eq!(grouped("1234567.5"), "1,234,567.5");
        assert_eq!(grouped("-1234"), "-1,234");
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// cargo test --release bench_convert -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_convert() {
        let _ = convert("1 usd in aud"); // load tables and the rate cache once
        let _ = convert("9am perth in hk");
        for q in ["spotify", "cd ~/Work/in", "how to cook rice", "100 aud in hkd", "9am perth in hong kong", "time in tokyo", "5 km in mi", "30c in f"] {
            let n = 2000;
            let t = Instant::now();
            for _ in 0..n {
                std::hint::black_box(convert(std::hint::black_box(q)));
            }
            println!("{q:28} {:7.2} us/call", t.elapsed().as_secs_f64() * 1e6 / n as f64);
        }
    }
}
