//! Launcher backdrops (port of the plugin's backdrops.py).
//!
//! crop: pick the calmest 16:3 window of a picture's sky (under the search text).
//! rank: score each band against the wallpaper and theme palette, best first,
//!       and write the theme-tinted petal texture under ~/.cache/thomas-launcher/.
//!
//! Palette match = 65% hue similarity (chroma-weighted 18-bin hue histogram,
//! cosine) + 20% saturation closeness + 15% brightness closeness. The theme's
//! colours count as a quarter of the target hue histogram.
//! Calm = 1 - edge strength under the search text.

use image::imageops::FilterType;
use image::{GrayImage, RgbImage};
use std::fs;
use std::path::{Path, PathBuf};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const BAND: f64 = 300.0 / 1600.0;
const VIDEO: [&str; 5] = ["mp4", "webm", "mkv", "mov", "gif"];

/// Pillow's RGB -> HSV, as 0..1 floats of the 8-bit channels.
fn hsv(p: [u8; 3]) -> (f64, f64, f64) {
    let (r, g, b) = (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let v = mx;
    if mn == mx {
        return (0.0, 0.0, (v * 255.0) as u8 as f64 / 255.0);
    }
    let cr = mx - mn;
    let s = cr / mx;
    let rc = (mx - r) / cr;
    let gc = (mx - g) / cr;
    let bc = (mx - b) / cr;
    let h = if r == mx {
        bc - gc
    } else if g == mx {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    let h = (h / 6.0).rem_euclid(1.0);
    let q = |x: f64| ((x * 255.0) as u8) as f64 / 255.0;
    (q(h), q(s), q(v))
}

struct Feats {
    hist: [f64; 18],
    chroma: f64,
    light: f64,
}

fn feats_of(px: impl Iterator<Item = [u8; 3]>) -> Feats {
    let mut hist = [0.0; 18];
    let (mut ws, mut vs, mut n) = (0.0, 0.0, 0usize);
    for p in px {
        let (h, s, v) = hsv(p);
        let w = s * v;
        hist[((h * 18.0) as usize) % 18] += w;
        ws += w;
        vs += v;
        n += 1;
    }
    let norm = hist.iter().map(|x| x * x).sum::<f64>().sqrt() + 1e-9;
    hist.iter_mut().for_each(|x| *x /= norm);
    let n = n.max(1) as f64;
    Feats { hist, chroma: ws / n, light: vs / n }
}

/// hsv_feats: thumbnail to fit 240x240, then the features.
fn hsv_feats(im: &RgbImage) -> Feats {
    let (w, h) = im.dimensions();
    let scale = (240.0 / w as f64).min(240.0 / h as f64).min(1.0);
    let small = if scale < 1.0 {
        let nw = ((w as f64 * scale).round() as u32).max(1);
        let nh = ((h as f64 * scale).round() as u32).max(1);
        // Area-averaging shrink, close to Pillow's reducing thumbnail().
        image::imageops::thumbnail(im, nw, nh)
    } else {
        im.clone()
    };
    feats_of(small.pixels().map(|p| p.0))
}

/// Pillow's "L" conversion.
fn luma(im: &RgbImage) -> GrayImage {
    GrayImage::from_fn(im.width(), im.height(), |x, y| {
        let p = im.get_pixel(x, y).0;
        let l = (p[0] as u32 * 19595 + p[1] as u32 * 38470 + p[2] as u32 * 7471 + 0x8000) >> 16;
        image::Luma([l as u8])
    })
}

/// Pillow FIND_EDGES (3x3, centre 8, ring -1, border pixels copied), as 0..1.
fn edges(im: &RgbImage) -> Vec<Vec<f64>> {
    let g = luma(im);
    let (w, h) = (g.width() as i64, g.height() as i64);
    let at = |x: i64, y: i64| g.get_pixel(x as u32, y as u32).0[0] as i64;
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| {
                    let v = if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                        at(x, y)
                    } else {
                        let mut s = 8 * at(x, y);
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                if dx != 0 || dy != 0 {
                                    s -= at(x + dx, y + dy);
                                }
                            }
                        }
                        s.clamp(0, 255)
                    };
                    v as f64 / 255.0
                })
                .collect()
        })
        .collect()
}

/// Mean edge strength where the search text sits: left 70%, middle 60% of the height.
fn text_zone_mean(g: &[Vec<f64>]) -> f64 {
    let hh = g.len();
    let ww = g.first().map_or(0, |r| r.len());
    let (y0, y1, x1) = ((hh as f64 * 0.2) as usize, (hh as f64 * 0.8) as usize, (ww as f64 * 0.7) as usize);
    let (mut s, mut n) = (0.0, 0usize);
    for row in &g[y0..y1] {
        for v in &row[..x1] {
            s += v;
            n += 1;
        }
    }
    if n == 0 { 0.0 } else { s / n as f64 }
}

fn round(x: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    (x * m).round() / m
}

/// Python's float repr for the rounded values we print (1.0, not 1).
fn num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 { format!("{x:.1}") } else { format!("{x}") }
}

fn open_rgb(p: &Path) -> Res<RgbImage> {
    Ok(image::open(p)?.to_rgb8())
}

fn write_atomic(path: &Path, data: &[u8]) -> Res<()> {
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn save_jpeg(im: &RgbImage, path: &Path, quality: u8) -> Res<()> {
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality).encode_image(im)?;
    write_atomic(path, &buf)
}

pub fn crop_cmd(src: &str, dst: &str) -> Res<()> {
    let im = open_rgb(Path::new(src))?;
    let (w, h) = im.dimensions();
    let bh = (w as f64 * BAND) as u32;
    let sh = ((400.0 * h as f64 / w as f64) as u32).max(1);
    let small = image::imageops::resize(&im, 400, sh, FilterType::CatmullRom);
    let g = edges(&small);
    let sbh = (400.0 * BAND) as u32;
    let mut best: Option<(f64, u32, f64)> = None;
    // Sky only: the band comes from the top 55% of the picture.
    let last = ((sh.saturating_sub(sbh)) as f64 * 0.55) as u32;
    let mut y = 0;
    while y <= last.max(1) {
        let y1 = (y + sbh).min(sh) as usize;
        let busy = text_zone_mean(&g[y as usize..y1]);
        let win = image::imageops::crop_imm(&small, 0, y, 400, y1 as u32 - y).to_image();
        let (mut c, mut l, mut n) = (0.0, 0.0, 0.0);
        for p in win.pixels() {
            let (_, s, v) = hsv(p.0);
            c += s * v;
            l += v;
            n += 1.0;
        }
        let cost = busy - 0.15 * (c / n) - 0.05 * (l / n); // calm first, then colourful and not murky
        if best.map_or(true, |b| cost < b.0) {
            best = Some((cost, y, busy));
        }
        y += 2;
    }
    let (_, by, busy) = best.ok_or("picture too small")?;
    let y = (by as f64 * h as f64 / sh as f64) as u32;
    let band = image::imageops::crop_imm(&im, 0, y, w, (y + bh).min(h) - y).to_image();
    let band = image::imageops::resize(&band, 1600, 300, FilterType::Lanczos3);
    save_jpeg(&band, Path::new(dst), 90)?;
    println!("{{\"y\": {}, \"busy\": {}}}", num(round(y as f64 / h as f64, 3)), num(round(busy, 4)));
    Ok(())
}

/// Crops the band at a known offset (fraction of the picture's height), the
/// way `crop` saves its pick. fetch-art uses it to rebuild the shipped bands exactly.
pub fn crop_at(src: &Path, dst: &Path, y_frac: f64) -> Res<()> {
    let im = open_rgb(src)?;
    let (w, h) = im.dimensions();
    let bh = ((w as f64 * BAND) as u32).min(h);
    let y = ((y_frac * h as f64).round() as u32).min(h - bh);
    let band = image::imageops::crop_imm(&im, 0, y, w, bh).to_image();
    let band = image::imageops::resize(&band, 1600, 300, FilterType::Lanczos3);
    save_jpeg(&band, dst, 90)
}

fn theme_hist(path: &str) -> Option<[f64; 18]> {
    const KEYS: [&str; 8] =
        ["accent", "foreground", "background", "color1", "color4", "color5", "color6", "selection_background"];
    let text = fs::read_to_string(path).ok()?;
    let mut cols = Vec::new();
    for line in text.lines() {
        // re.match(r'\s*([a-z_]+)\s*=\s*"#([0-9a-fA-F]{6})"', line)
        let l = line.trim_start();
        let key_len = l.bytes().take_while(|b| b.is_ascii_lowercase() || *b == b'_').count();
        if key_len == 0 {
            continue;
        }
        let (key, rest) = l.split_at(key_len);
        let Some(rest) = rest.trim_start().strip_prefix('=') else { continue };
        let Some(hex) = rest.trim_start().strip_prefix("\"#") else { continue };
        if hex.len() < 7 || hex.as_bytes()[6] != b'"' || !hex[..6].bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if KEYS.contains(&key) {
            let c = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
            cols.push([c(0), c(2), c(4)]);
        }
    }
    if cols.is_empty() { None } else { Some(feats_of(cols.into_iter()).hist) }
}

fn wallpaper_image(path: &str) -> Res<(PathBuf, RgbImage)> {
    let real = fs::canonicalize(path)?;
    let ext = real.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if VIDEO.contains(&ext.as_str()) {
        let out = std::env::temp_dir().join("launcher-wp-frame.jpg");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-ss", "1", "-i"])
            .arg(&real)
            .args(["-frames:v", "1"])
            .arg(&out)
            .status()?
            .success();
        if !ok {
            return Err("ffmpeg could not read the wallpaper".into());
        }
        let im = open_rgb(&out)?;
        return Ok((real, im));
    }
    let im = open_rgb(&real)?;
    Ok((real, im))
}

/// The card used to sample a baked, blurred copy of the wallpaper; it now uses
/// Hyprland's real blur like every other popup. Old copies are cleared here.
fn clear_old_glass() {
    let Ok(home) = std::env::var("HOME") else { return };
    let dir = PathBuf::from(home).join(".cache/thomas-launcher");
    let Ok(rd) = fs::read_dir(&dir) else { return };
    for old in rd.flatten() {
        if old.file_name().to_string_lossy().starts_with("glass-") {
            let _ = fs::remove_file(old.path());
        }
    }
}

/// The theme colour petals take: bright_magenta, else magenta.
fn theme_petal_colour(path: &str) -> Option<[u8; 3]> {
    let text = fs::read_to_string(path).ok()?;
    let mut found: Option<[u8; 3]> = None;
    for line in text.lines() {
        let l = line.trim_start();
        for (key, strong) in [("bright_magenta", true), ("magenta", false)] {
            let Some(rest) = l.strip_prefix(key) else { continue };
            let Some(rest) = rest.trim_start().strip_prefix('=') else { continue };
            let Some(hex) = rest.trim_start().strip_prefix("\"#") else { continue };
            if hex.len() < 6 || !hex[..6].bytes().all(|b| b.is_ascii_hexdigit()) { continue }
            let c = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
            if strong || found.is_none() { found = Some([c(0), c(2), c(4)]); }
            if strong { return found; }
        }
    }
    found
}

/// The petal texture tinted with the theme colour, cached by colour. The
/// launcher's particles use it as is: Qt's particle painter drops the tint
/// colour for petals made before the first frame, so the colour lives in the
/// texture instead.
fn petal(colors: &str, plugin_dir: &Path) -> Option<PathBuf> {
    let [r, g, b] = theme_petal_colour(colors)?;
    let dir = PathBuf::from(std::env::var("HOME").ok()?).join(".cache/thomas-launcher");
    let out = dir.join(format!("petal-{r:02x}{g:02x}{b:02x}.png"));
    if out.exists() { return Some(out); }
    let mut im = image::open(plugin_dir.join("petal.png")).ok()?.to_rgba8();
    for p in im.pixels_mut() {
        p.0[0] = (p.0[0] as u32 * r as u32 / 255) as u8;
        p.0[1] = (p.0[1] as u32 * g as u32 / 255) as u8;
        p.0[2] = (p.0[2] as u32 * b as u32 / 255) as u8;
    }
    fs::create_dir_all(&dir).ok()?;
    for old in fs::read_dir(&dir).ok()?.flatten() {
        if old.file_name().to_string_lossy().starts_with("petal-") { let _ = fs::remove_file(old.path()); }
    }
    let tmp = dir.join(format!("petal-{r:02x}{g:02x}{b:02x}.tmp.png"));
    im.save(&tmp).ok()?;
    fs::rename(&tmp, &out).ok()?;
    Some(out)
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

pub fn rank_cmd(args: &[String]) -> Res<()> {
    let (cache, a) = match args.first().map(String::as_str) {
        Some("--cache") if args.len() >= 2 => (Some(args[1].clone()), &args[2..]),
        _ => (None, args),
    };
    if a.len() != 3 {
        return Err("rank needs <wallpaper> <colors.toml> <dir>".into());
    }
    let (wp_path, wp) = wallpaper_image(&a[0])?;
    clear_old_glass();
    let wf = hsv_feats(&wp);
    let mut wh = wf.hist;
    if let Some(th) = theme_hist(&a[1]) {
        for i in 0..18 {
            wh[i] = 0.75 * wh[i] + 0.25 * th[i];
        }
        let n = wh.iter().map(|x| x * x).sum::<f64>().sqrt() + 1e-9;
        wh.iter_mut().for_each(|x| *x /= n);
    }
    let dir = Path::new(&a[2]);
    let list: serde_json::Value = serde_json::from_str(&fs::read_to_string(dir.join("backdrops.json"))?)?;
    let mut out: Vec<(f64, String)> = Vec::new();
    for b in list.as_array().ok_or("backdrops.json is not a list")? {
        let file = b["file"].as_str().ok_or("backdrop without file")?;
        // Art not fetched yet (fetch-art): rank only the bands that exist.
        let Ok(im) = open_rgb(&dir.join(file)) else { continue };
        let f = hsv_feats(&im);
        let hue: f64 = f.hist.iter().zip(wh.iter()).map(|(x, y)| x * y).sum();
        let m = 0.65 * hue
            + 0.2 * (1.0 - ((f.chroma - wf.chroma).abs() / 0.4).min(1.0))
            + 0.15 * (1.0 - ((f.light - wf.light).abs() / 0.5).min(1.0));
        let small = image::imageops::resize(&im, 400, 75, FilterType::CatmullRom);
        let calm = 1.0 - text_zone_mean(&edges(&small)) * 4.0;
        let row = format!(
            "{{\"id\": {}, \"match\": {}, \"hue\": {}, \"calm\": {}}}",
            serde_json::to_string(&b["id"])?,
            num(round(m, 3)),
            num(round(hue, 3)),
            num(round(calm, 3))
        );
        out.push((round(m, 3), row));
    }
    out.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    let rows: Vec<String> = out.into_iter().map(|r| r.1).collect();
    let petal = dir.parent().and_then(|pd| petal(&a[1], pd));
    let r = format!(
        "{{\"wallpaper\": {}, \"petal\": {}, \"ranked\": [{}]}}",
        json_str(&wp_path.to_string_lossy()),
        petal.map(|p| json_str(&p.to_string_lossy())).unwrap_or_else(|| "null".into()),
        rows.join(", ")
    );
    if let Some(c) = cache {
        let c = Path::new(&c);
        if let Some(p) = c.parent() {
            fs::create_dir_all(p)?;
        }
        write_atomic(c, r.as_bytes())?;
    }
    println!("{r}");
    Ok(())
}
