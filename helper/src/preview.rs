//! Rich previews for the launcher's file preview pane.
//!
//! Protocol (inside `serve`, see files.rs):
//!   preview\t<seq>\t<path>  -> one line "<seq>\tPREVIEW\t<json>"
//!   prefetch\t<path>        -> no reply; warms the cache for a later `preview`
//! Work runs on two worker threads, never on the stdin loop, so `files`
//! replies are never held up. Only the newest pending `preview` is kept: an
//! older one that has not started yet is dropped without a reply (the launcher
//! only shows the newest seq anyway). Prefetches run newest first, after any
//! pending preview.
//!
//! JSON: path, kind (text|code|markdown|image|pdf|video|audio|dir|binary|missing),
//! mime, size, mtime, and per kind: lang, html (code, syntax-coloured spans in
//! a <pre>), text (text, markdown), lines, truncated, thumb (pdf, video),
//! width/height (image, video), duration (video, audio; seconds), pages (pdf),
//! entries [{name, dir, size}] plus total (dir).
//!
//! Colours come from the Omarchy theme (colors.toml), reloaded when it changes.
//! Results are cached in memory by path + mtime + size; thumbnails on disk
//! under ~/.cache/thomas-launcher/previews/<hash>.png.

use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, Read, Stdout, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use syntect::highlighting::{
    Color, FontStyle, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme,
    ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

const MAX_LINES: usize = 200;
const MAX_BYTES: usize = 64 * 1024;
const MAX_LINE_CHARS: usize = 400;
const MD_BYTES: usize = 16 * 1024;
const MAX_ENTRIES: usize = 200;
const TOOL_TIMEOUT: Duration = Duration::from_secs(3);
const HIGHLIGHT_BUDGET: Duration = Duration::from_millis(250);
const CACHE_LIMIT: usize = 512;
const THUMB_SIZE: &str = "640";

// ------------------------------------------------------------------ palette

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    #[cfg(test)]
    fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
    fn mix(self, other: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 * t + b as f32 * (1.0 - t)).round() as u8;
        Rgb(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub fg: Rgb,
    pub bg: Rgb,
    pub keyword: Rgb,
    pub string: Rgb,
    pub comment: Rgb,
    pub number: Rgb,
    pub function: Rgb,
    pub kind: Rgb,
}

fn parse_hex(s: &str) -> Option<Rgb> {
    let h = s.trim().trim_matches(|c| c == '"' || c == '\'').strip_prefix('#')?;
    if h.len() < 6 || !h[..6].bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(Rgb(c(0)?, c(2)?, c(4)?))
}

/// Omarchy colors.toml → syntax palette. Named keys first (magenta, green…),
/// then the terminal slots (color5, color2…), then fixed fallbacks.
pub fn palette_from_toml(text: &str) -> Palette {
    let mut keys: HashMap<String, Rgb> = HashMap::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        if let Some(c) = parse_hex(v) {
            keys.insert(k.trim().to_string(), c);
        }
    }
    let pick = |names: &[&str], fallback: Rgb| names.iter().find_map(|n| keys.get(*n).copied()).unwrap_or(fallback);
    let fg = pick(&["foreground", "color7", "color15"], Rgb(0xdd, 0xdd, 0xdd));
    let bg = pick(&["background", "color0"], Rgb(0x16, 0x16, 0x16));
    Palette {
        fg,
        bg,
        keyword: pick(&["magenta", "color5"], fg),
        string: pick(&["green", "color2"], fg),
        comment: fg.mix(bg, 0.55),
        number: pick(&["yellow", "color3"], fg),
        function: pick(&["blue", "color4"], fg),
        kind: pick(&["cyan", "color6"], fg),
    }
}

fn color(c: Rgb) -> Color {
    Color { r: c.0, g: c.1, b: c.2, a: 255 }
}

/// A syntect theme built from the palette: scope → colour, nothing else.
pub fn theme_for(p: &Palette) -> Theme {
    let item = |sel: &str, c: Rgb| ThemeItem {
        scope: ScopeSelectors::from_str(sel).expect("static selector"),
        style: StyleModifier { foreground: Some(color(c)), background: None, font_style: Some(FontStyle::empty()) },
    };
    Theme {
        settings: ThemeSettings { foreground: Some(color(p.fg)), background: Some(color(p.bg)), ..Default::default() },
        scopes: vec![
            item("comment, punctuation.definition.comment", p.comment),
            item("string, punctuation.definition.string, constant.character.escape", p.string),
            item("constant.numeric, constant.language, constant.character, constant.other, support.constant", p.number),
            item("keyword, storage, keyword.operator.word, keyword.other", p.keyword),
            item("keyword.operator, punctuation", p.fg),
            item(
                "entity.name.function, support.function, variable.function, meta.function-call.identifier",
                p.function,
            ),
            item(
                "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, \
                 entity.name.interface, support.type, support.class, storage.type, entity.other.inherited-class",
                p.kind,
            ),
            // Declaration words are storage.type too in Sublime grammars
            // (fn, struct, class, def); they read as keywords, not types.
            item(
                "storage.type.function, storage.type.struct, storage.type.enum, storage.type.trait, \
                 storage.type.impl, storage.type.class, storage.type.module, storage.type.type, \
                 storage.type.union, storage.type.interface, storage.type.namespace, keyword.declaration",
                p.keyword,
            ),
        ],
        ..Default::default()
    }
}

fn theme_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("HOME").ok()?).join(".local/state/omarchy/current/theme/colors.toml"))
}

struct ThemeState {
    stamp: Option<SystemTime>,
    palette: Palette,
    theme: Arc<Theme>,
}

static THEME: Mutex<Option<ThemeState>> = Mutex::new(None);

/// The current theme, rebuilt when colors.toml's mtime changes.
fn current_theme() -> (Palette, Arc<Theme>) {
    let path = theme_path();
    let stamp = path.as_ref().and_then(|p| fs::metadata(p).ok()).and_then(|m| m.modified().ok());
    let mut st = THEME.lock().unwrap();
    if st.as_ref().is_none_or(|s| s.stamp != stamp) {
        let text = path.and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
        let palette = palette_from_toml(&text);
        let theme = Arc::new(theme_for(&palette));
        *st = Some(ThemeState { stamp, palette, theme });
    }
    let s = st.as_ref().unwrap();
    (s.palette.clone(), Arc::clone(&s.theme))
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

// ------------------------------------------------------------------ html

pub fn escape_into(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("    "),
            '\r' => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    escape_into(s, &mut o);
    o
}

/// Colour `text` with `syntax` into "<pre>…</pre>" of spans. Runs of the
/// foreground colour stay plain text. Past the time budget the rest is plain.
pub fn highlight(text: &str, syntax: &SyntaxReference, theme: &Theme, fg: Rgb) -> String {
    let ss = syntaxes();
    let hl = Highlighter::new(theme);
    let mut ps = ParseState::new(syntax);
    let mut hs = HighlightState::new(&hl, ScopeStack::new());
    let mut out = String::with_capacity(text.len() * 2);
    out.push_str("<pre>");
    let start = Instant::now();
    let fg = color(fg);
    let mut run_color: Option<Color> = None;
    let mut run = String::new();
    let flush = |out: &mut String, c: Option<Color>, run: &mut String| {
        if run.is_empty() {
            return;
        }
        match c {
            Some(c) if c != fg => {
                out.push_str(&format!("<span style=\"color:#{:02x}{:02x}{:02x}\">", c.r, c.g, c.b));
                escape_into(run, out);
                out.push_str("</span>");
            }
            _ => escape_into(run, out),
        }
        run.clear();
    };
    let mut lines = text.split_inclusive('\n');
    for line in lines.by_ref() {
        if start.elapsed() > HIGHLIGHT_BUDGET {
            flush(&mut out, run_color, &mut run);
            escape_into(line, &mut out);
            break;
        }
        let Ok(ops) = ps.parse_line(line, ss) else {
            flush(&mut out, run_color, &mut run);
            escape_into(line, &mut out);
            continue;
        };
        for (style, piece) in HighlightIterator::new(&mut hs, &ops, line, &hl) {
            let c = if piece.trim().is_empty() { run_color } else { Some(style.foreground) };
            if c != run_color {
                flush(&mut out, run_color, &mut run);
                run_color = c;
            }
            run.push_str(piece);
        }
    }
    flush(&mut out, run_color, &mut run);
    for line in lines {
        escape_into(line, &mut out);
    }
    out.push_str("</pre>");
    out
}

// ------------------------------------------------------------------ kinds

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Code,
    Markdown,
    Image,
    Pdf,
    Video,
    Audio,
    Dir,
    Binary,
    Missing,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Code => "code",
            Kind::Markdown => "markdown",
            Kind::Image => "image",
            Kind::Pdf => "pdf",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Dir => "dir",
            Kind::Binary => "binary",
            Kind::Missing => "missing",
        }
    }
}

fn ext_kind(ext: &str) -> Option<(Kind, &'static str)> {
    Some(match ext {
        "png" => (Kind::Image, "image/png"),
        "jpg" | "jpeg" => (Kind::Image, "image/jpeg"),
        "gif" => (Kind::Image, "image/gif"),
        "webp" => (Kind::Image, "image/webp"),
        "bmp" => (Kind::Image, "image/bmp"),
        "svg" => (Kind::Image, "image/svg+xml"),
        "ico" => (Kind::Image, "image/vnd.microsoft.icon"),
        "tif" | "tiff" => (Kind::Image, "image/tiff"),
        "avif" => (Kind::Image, "image/avif"),
        "pdf" => (Kind::Pdf, "application/pdf"),
        "mp4" | "m4v" => (Kind::Video, "video/mp4"),
        "mkv" => (Kind::Video, "video/x-matroska"),
        "webm" => (Kind::Video, "video/webm"),
        "mov" => (Kind::Video, "video/quicktime"),
        "avi" => (Kind::Video, "video/x-msvideo"),
        "wmv" => (Kind::Video, "video/x-ms-wmv"),
        "flv" => (Kind::Video, "video/x-flv"),
        "mp3" => (Kind::Audio, "audio/mpeg"),
        "flac" => (Kind::Audio, "audio/flac"),
        "ogg" | "oga" => (Kind::Audio, "audio/ogg"),
        "opus" => (Kind::Audio, "audio/opus"),
        "wav" => (Kind::Audio, "audio/wav"),
        "m4a" => (Kind::Audio, "audio/mp4"),
        "aac" => (Kind::Audio, "audio/aac"),
        "md" | "markdown" | "mdx" => (Kind::Markdown, "text/markdown"),
        "zip" => (Kind::Binary, "application/zip"),
        "gz" | "tgz" => (Kind::Binary, "application/gzip"),
        "xz" => (Kind::Binary, "application/x-xz"),
        "zst" => (Kind::Binary, "application/zstd"),
        "tar" => (Kind::Binary, "application/x-tar"),
        "7z" => (Kind::Binary, "application/x-7z-compressed"),
        "rar" => (Kind::Binary, "application/vnd.rar"),
        "iso" => (Kind::Binary, "application/x-iso9660-image"),
        "so" | "o" | "a" | "exe" | "dll" | "bin" | "class" | "wasm" | "pyc" => (Kind::Binary, "application/octet-stream"),
        "ttf" => (Kind::Binary, "font/ttf"),
        "otf" => (Kind::Binary, "font/otf"),
        "woff" => (Kind::Binary, "font/woff"),
        "woff2" => (Kind::Binary, "font/woff2"),
        "sqlite" | "sqlite3" | "db" => (Kind::Binary, "application/vnd.sqlite3"),
        "docx" => (Kind::Binary, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xlsx" => (Kind::Binary, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "pptx" => (Kind::Binary, "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        _ => return None,
    })
}

fn magic_kind(head: &[u8]) -> Option<(Kind, &'static str)> {
    let starts = |m: &[u8]| head.starts_with(m);
    Some(if starts(b"%PDF") {
        (Kind::Pdf, "application/pdf")
    } else if starts(b"\x89PNG") {
        (Kind::Image, "image/png")
    } else if starts(b"\xff\xd8\xff") {
        (Kind::Image, "image/jpeg")
    } else if starts(b"GIF8") {
        (Kind::Image, "image/gif")
    } else if starts(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        (Kind::Image, "image/webp")
    } else if starts(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        (Kind::Audio, "audio/wav")
    } else if head.get(4..8) == Some(b"ftyp") {
        (Kind::Video, "video/mp4")
    } else if starts(b"\x1a\x45\xdf\xa3") {
        (Kind::Video, "video/x-matroska")
    } else if starts(b"OggS") {
        (Kind::Audio, "audio/ogg")
    } else if starts(b"fLaC") {
        (Kind::Audio, "audio/flac")
    } else if starts(b"ID3") {
        (Kind::Audio, "audio/mpeg")
    } else if starts(b"PK\x03\x04") {
        (Kind::Binary, "application/zip")
    } else if starts(b"\x7fELF") {
        (Kind::Binary, "application/x-executable")
    } else if starts(b"\x1f\x8b") {
        (Kind::Binary, "application/gzip")
    } else if starts(b"SQLite format 3") {
        (Kind::Binary, "application/vnd.sqlite3")
    } else {
        return None;
    })
}

/// Text when the head has no NUL and is UTF-8 (a cut final character is fine).
pub fn looks_text(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && head.len() - e.valid_up_to() < 4,
    }
}

fn syntax_for(path: &Path, first_line: &str) -> Option<&'static SyntaxReference> {
    let ss = syntaxes();
    let name = path.file_name()?.to_string_lossy();
    let ext = path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let by_name = match name.as_ref() {
        "Makefile" | "makefile" | "GNUmakefile" => ss.find_syntax_by_name("Makefile"),
        "Dockerfile" => ss.find_syntax_by_extension("Dockerfile"),
        "PKGBUILD" | ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" => ss.find_syntax_by_extension("sh"),
        _ => None,
    };
    let s = by_name
        .or_else(|| if ext.is_empty() { None } else { ss.find_syntax_by_extension(&ext) })
        .or_else(|| ss.find_syntax_by_first_line(first_line))?;
    if s.name == "Plain Text" {
        None
    } else {
        Some(s)
    }
}

/// Kind and mime from the extension, then the first bytes.
pub fn detect(path: &Path, head: &[u8]) -> (Kind, String) {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if let Some((k, m)) = ext_kind(&ext) {
        // An extension that lies about text (e.g. ".db" notes) still reads as text.
        if !(k == Kind::Binary && looks_text(head) && !head.is_empty()) {
            return (k, m.to_string());
        }
    }
    if let Some((k, m)) = magic_kind(head) {
        return (k, m.to_string());
    }
    if looks_text(head) {
        let first = std::str::from_utf8(head).unwrap_or("").lines().next().unwrap_or("");
        return match syntax_for(path, first) {
            Some(s) => (Kind::Code, format!("text/x-{}", s.name.to_lowercase().replace(' ', "-"))),
            None => (Kind::Text, "text/plain".into()),
        };
    }
    (Kind::Binary, "application/octet-stream".into())
}

// ------------------------------------------------------------------ helpers

fn mtime_secs(m: &fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn read_head(path: &Path, n: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Ok(f) = fs::File::open(path) {
        let _ = f.take(n as u64).read_to_end(&mut buf);
    }
    buf
}

/// Up to MAX_LINES lines / MAX_BYTES bytes, long lines cut. (text, shown lines, truncated)
fn text_head(bytes: &[u8], total_len: u64) -> (String, usize, bool) {
    let cut = bytes.len().min(MAX_BYTES);
    let s = String::from_utf8_lossy(&bytes[..cut]);
    let mut out = String::with_capacity(s.len());
    let mut n = 0;
    let mut truncated = (total_len as usize) > cut;
    for line in s.split_inclusive('\n') {
        if n == MAX_LINES {
            truncated = true;
            break;
        }
        let body = line.trim_end_matches('\n');
        if body.chars().count() > MAX_LINE_CHARS {
            out.extend(body.chars().take(MAX_LINE_CHARS));
            out.push('…');
            out.push('\n');
        } else {
            out.push_str(line);
        }
        n += 1;
    }
    (out, n, truncated)
}

fn count_lines(path: &Path, size: u64) -> Option<usize> {
    if size > 8 * 1024 * 1024 {
        return None;
    }
    let data = fs::read(path).ok()?;
    let n = memchr::memchr_iter(b'\n', &data).count();
    Some(if data.last().is_some_and(|&b| b != b'\n') { n + 1 } else { n })
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Run a tool under nice 19 with a timeout; stdout on success.
fn run_tool(tool: &str, args: &[&std::ffi::OsStr]) -> Option<String> {
    let mut child = Command::new("nice")
        .arg("-n")
        .arg("19")
        .arg(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut s = String::new();
                child.stdout.take()?.read_to_string(&mut s).ok()?;
                return if status.success() { Some(s) } else { None };
            }
            Ok(None) if start.elapsed() < TOOL_TIMEOUT => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn cache_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("HOME").ok()?).join(".cache/thomas-launcher/previews");
    fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn thumb_name(path: &Path, mtime: i64, size: u64) -> String {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    mtime.hash(&mut h);
    size.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// A cached thumbnail, or one made by `make(tmp_png)` and renamed into place.
fn thumb(path: &Path, mtime: i64, size: u64, make: impl FnOnce(&Path) -> bool) -> Option<PathBuf> {
    let dir = cache_dir()?;
    let name = thumb_name(path, mtime, size);
    let out = dir.join(format!("{name}.png"));
    if out.exists() {
        return Some(out);
    }
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.tmp{}-{n}.png", std::process::id()));
    let ok = make(&tmp) && tmp.exists();
    if ok && fs::rename(&tmp, &out).is_ok() {
        return Some(out);
    }
    let _ = fs::remove_file(&tmp);
    None
}

fn svg_size(head: &[u8]) -> Option<(f64, f64)> {
    let s = String::from_utf8_lossy(head);
    let start = s.find("<svg")?;
    let tag = &s[start..start + s[start..].find('>')?];
    let attr = |name: &str| -> Option<String> {
        let mut from = 0;
        while let Some(i) = tag[from..].find(name) {
            let at = from + i;
            from = at + name.len();
            let before = tag[..at].chars().last();
            if before.is_some_and(|c| !c.is_whitespace()) {
                continue;
            }
            let rest = tag[from..].trim_start().strip_prefix('=')?.trim_start();
            let q = rest.chars().next()?;
            let rest = &rest[1..];
            return Some(rest[..rest.find(q)?].to_string());
        }
        None
    };
    let num = |v: &str| -> Option<f64> {
        if v.ends_with('%') {
            return None;
        }
        v.trim().trim_end_matches("px").parse().ok()
    };
    if let (Some(w), Some(h)) = (attr("width").and_then(|v| num(&v)), attr("height").and_then(|v| num(&v))) {
        return Some((w, h));
    }
    let vb: Vec<f64> = attr("viewBox")?.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|x| x.parse().ok()).collect();
    if vb.len() == 4 {
        Some((vb[2], vb[3]))
    } else {
        None
    }
}

pub fn dir_entries(path: &Path) -> (Vec<Value>, usize) {
    let Ok(rd) = fs::read_dir(path) else { return (Vec::new(), 0) };
    let mut all: Vec<(bool, bool, String, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let dir = match e.file_type() {
            Ok(t) if t.is_symlink() => fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false),
            Ok(t) => t.is_dir(),
            Err(_) => false,
        };
        all.push((name.starts_with('.'), !dir, name, e.path()));
    }
    let total = all.len();
    all.sort_by_cached_key(|a| (a.0, a.1, a.2.to_lowercase()));
    let shown = all
        .into_iter()
        .take(MAX_ENTRIES)
        .map(|(_, file, name, p)| {
            let size = if file { fs::metadata(&p).map(|m| m.len()).unwrap_or(0) } else { 0 };
            json!({ "name": name, "dir": !file, "size": size })
        })
        .collect();
    (shown, total)
}

fn ffprobe(path: &Path) -> (Option<f64>, Option<(u64, u64)>) {
    let out = run_tool(
        "ffprobe",
        &[
            "-v".as_ref(),
            "error".as_ref(),
            "-select_streams".as_ref(),
            "v:0".as_ref(),
            "-show_entries".as_ref(),
            "stream=width,height:format=duration".as_ref(),
            "-of".as_ref(),
            "json".as_ref(),
            path.as_os_str(),
        ],
    );
    let Some(v) = out.and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return (None, None) };
    let dur = v["format"]["duration"].as_str().and_then(|d| d.parse::<f64>().ok());
    let st = &v["streams"][0];
    let dims = match (st["width"].as_u64(), st["height"].as_u64()) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    (dur, dims)
}

// ------------------------------------------------------------------ preview

/// Build the preview JSON for one path (no cache).
pub fn build(path_str: &str) -> Value {
    let path = Path::new(path_str);
    let mut o = Map::new();
    o.insert("path".into(), json!(path_str));
    let Ok(meta) = fs::metadata(path) else {
        o.insert("kind".into(), json!(Kind::Missing.name()));
        o.insert("mime".into(), json!(""));
        o.insert("size".into(), json!(0));
        o.insert("mtime".into(), json!(0));
        return Value::Object(o);
    };
    let size = meta.len();
    let mtime = mtime_secs(&meta);
    o.insert("size".into(), json!(size));
    o.insert("mtime".into(), json!(mtime));
    if meta.is_dir() {
        let (entries, total) = dir_entries(path);
        o.insert("kind".into(), json!(Kind::Dir.name()));
        o.insert("mime".into(), json!("inode/directory"));
        o.insert("entries".into(), Value::Array(entries));
        o.insert("total".into(), json!(total));
        return Value::Object(o);
    }
    let head = read_head(path, MAX_BYTES + 1);
    let (kind, mime) = detect(path, &head[..head.len().min(8192)]);
    o.insert("kind".into(), json!(kind.name()));
    o.insert("mime".into(), json!(mime));
    match kind {
        Kind::Code | Kind::Text | Kind::Markdown => {
            let (text, shown, truncated) = text_head(&head, size);
            let lines = count_lines(path, size).unwrap_or(shown);
            o.insert("lines".into(), json!(lines));
            o.insert("truncated".into(), json!(truncated));
            if kind == Kind::Markdown {
                let cut = text.char_indices().map(|(i, _)| i).take_while(|&i| i <= MD_BYTES).last().unwrap_or(0);
                let md = if text.len() > MD_BYTES { &text[..cut] } else { &text[..] };
                o.insert("text".into(), json!(md));
            } else if kind == Kind::Code {
                let first = text.lines().next().unwrap_or("");
                if let Some(syn) = syntax_for(path, first) {
                    let (pal, theme) = current_theme();
                    o.insert("lang".into(), json!(syn.name));
                    o.insert("html".into(), json!(highlight(&text, syn, &theme, pal.fg)));
                }
                o.insert("text".into(), json!(text));
            } else {
                o.insert("text".into(), json!(text));
            }
        }
        Kind::Image => {
            let dims = if mime == "image/svg+xml" {
                svg_size(&head).map(|(w, h)| (w.round() as u64, h.round() as u64))
            } else {
                imagesize::size(path).ok().map(|d| (d.width as u64, d.height as u64))
            };
            if let Some((w, h)) = dims {
                o.insert("width".into(), json!(w));
                o.insert("height".into(), json!(h));
            }
        }
        Kind::Pdf => {
            if let Some(info) = run_tool("pdfinfo", &[path.as_os_str()]) {
                if let Some(p) = info.lines().find_map(|l| l.strip_prefix("Pages:")).and_then(|p| p.trim().parse::<u64>().ok()) {
                    o.insert("pages".into(), json!(p));
                }
            }
            let t = thumb(path, mtime, size, |tmp| {
                // pdftoppm appends ".png" to the prefix it is given.
                let prefix = tmp.with_extension("");
                run_tool(
                    "pdftoppm",
                    &["-f".as_ref(), "1".as_ref(), "-l".as_ref(), "1".as_ref(), "-png".as_ref(), "-singlefile".as_ref(),
                      "-scale-to".as_ref(), THUMB_SIZE.as_ref(), path.as_os_str(), prefix.as_os_str()],
                )
                .is_some()
            });
            if let Some(t) = t {
                o.insert("thumb".into(), json!(t.to_string_lossy()));
            }
        }
        Kind::Video => {
            let (dur, dims) = ffprobe(path);
            if let Some(d) = dur {
                o.insert("duration".into(), json!((d * 10.0).round() / 10.0));
            }
            if let Some((w, h)) = dims {
                o.insert("width".into(), json!(w));
                o.insert("height".into(), json!(h));
            }
            let t = thumb(path, mtime, size, |tmp| {
                let quick = run_tool(
                    "ffmpegthumbnailer",
                    &["-i".as_ref(), path.as_os_str(), "-o".as_ref(), tmp.as_os_str(), "-s".as_ref(),
                      THUMB_SIZE.as_ref(), "-t".as_ref(), "10%".as_ref(), "-c".as_ref(), "png".as_ref()],
                )
                .is_some();
                quick && tmp.exists()
                    || run_tool(
                        "ffmpeg",
                        &["-v".as_ref(), "error".as_ref(), "-y".as_ref(), "-ss".as_ref(),
                          format!("{:.1}", dur.unwrap_or(10.0) * 0.1).as_ref(), "-i".as_ref(), path.as_os_str(),
                          "-frames:v".as_ref(), "1".as_ref(), "-vf".as_ref(), "scale=640:-2".as_ref(), tmp.as_os_str()],
                    )
                    .is_some()
            });
            if let Some(t) = t {
                o.insert("thumb".into(), json!(t.to_string_lossy()));
            }
        }
        Kind::Audio => {
            if let (Some(d), _) = ffprobe(path) {
                o.insert("duration".into(), json!((d * 10.0).round() / 10.0));
            }
        }
        Kind::Dir | Kind::Binary | Kind::Missing => {}
    }
    Value::Object(o)
}

struct Cached {
    mtime: i64,
    size: u64,
    json: Arc<String>,
}

static CACHE: Mutex<Option<HashMap<String, Cached>>> = Mutex::new(None);

/// The preview JSON, from the cache when the file has not changed. Directories
/// are always listed fresh (their mtime misses size changes of their files).
pub fn preview_json(path: &str) -> Arc<String> {
    let stamp = fs::metadata(path).ok().map(|m| (mtime_secs(&m), m.len(), m.is_dir()));
    if let Some((mtime, size, false)) = stamp {
        if let Some(c) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(path)) {
            if c.mtime == mtime && c.size == size {
                return Arc::clone(&c.json);
            }
        }
    }
    let json = Arc::new(build(path).to_string());
    if let Some((mtime, size, false)) = stamp {
        let mut g = CACHE.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() >= CACHE_LIMIT {
            m.clear();
        }
        m.insert(path.to_string(), Cached { mtime, size, json: Arc::clone(&json) });
    }
    json
}

// ------------------------------------------------------------------ worker

pub type Out = Arc<Mutex<BufWriter<Stdout>>>;

#[derive(Default)]
struct Queue {
    preview: Option<(String, String)>,
    prefetch: VecDeque<String>,
}

pub struct Worker {
    q: Mutex<Queue>,
    cv: Condvar,
}

const PREFETCH_LIMIT: usize = 32;
const THREADS: usize = 2;

impl Worker {
    pub fn start(out: Out) -> Arc<Worker> {
        let w = Arc::new(Worker { q: Mutex::new(Queue::default()), cv: Condvar::new() });
        // Load the syntaxes and theme off the request path.
        std::thread::spawn(|| {
            syntaxes();
            current_theme();
        });
        for _ in 0..THREADS {
            let w = Arc::clone(&w);
            let out = Arc::clone(&out);
            std::thread::spawn(move || w.run(out));
        }
        w
    }

    /// Replace any pending preview: only the newest one is answered.
    pub fn preview(&self, seq: &str, path: &str) {
        self.q.lock().unwrap().preview = Some((seq.to_string(), path.to_string()));
        self.cv.notify_one();
    }

    pub fn prefetch(&self, path: &str) {
        let mut q = self.q.lock().unwrap();
        q.prefetch.retain(|p| p != path);
        q.prefetch.push_back(path.to_string());
        while q.prefetch.len() > PREFETCH_LIMIT {
            q.prefetch.pop_front();
        }
        drop(q);
        self.cv.notify_one();
    }

    fn run(&self, out: Out) {
        loop {
            let job = {
                let mut q = self.q.lock().unwrap();
                loop {
                    if let Some(p) = q.preview.take() {
                        break (Some(p.0), p.1);
                    }
                    if let Some(p) = q.prefetch.pop_back() {
                        break (None, p);
                    }
                    q = self.cv.wait(q).unwrap();
                }
            };
            let t0 = Instant::now();
            let json = preview_json(&job.1);
            if let Some(seq) = job.0 {
                let mut o = out.lock().unwrap();
                let _ = writeln!(o, "{seq}\tPREVIEW\t{json}");
                let _ = o.flush();
                eprintln!("launcher-helper: preview {:?} in {} us", job.1, t0.elapsed().as_micros());
            }
        }
    }
}

pub fn preview_cmd(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let path = args.first().ok_or("preview needs <path>")?;
    let t0 = Instant::now();
    let a = preview_json(path);
    let cold = t0.elapsed();
    let t1 = Instant::now();
    let _ = preview_json(path);
    eprintln!("cold {} us, cached {} us", cold.as_micros(), t1.elapsed().as_micros());
    println!("{a}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = "# c\nforeground = \"#e6dcc3\"\nbackground = \"#161a1c\"\nmagenta = \"#ee95c0\"\n\
                        green = \"#b5db7a\"\nyellow = \"#fcce73\"\nblue = \"#7ad5c9\"\ncyan = \"#7eda94\"\n";

    #[test]
    fn palette_named_keys() {
        let p = palette_from_toml(TOML);
        assert_eq!(p.fg, Rgb(0xe6, 0xdc, 0xc3));
        assert_eq!(p.keyword, Rgb(0xee, 0x95, 0xc0));
        assert_eq!(p.string, Rgb(0xb5, 0xdb, 0x7a));
        assert_eq!(p.kind, Rgb(0x7e, 0xda, 0x94));
        // comment = 55% foreground over the background
        assert_eq!(p.comment, Rgb(0xe6, 0xdc, 0xc3).mix(Rgb(0x16, 0x1a, 0x1c), 0.55));
    }

    #[test]
    fn palette_terminal_slots_and_fallback() {
        let p = palette_from_toml("color7 = '#aaaaaa'\ncolor0='#000000'\ncolor5 = \"#ff00ff\"\n");
        assert_eq!(p.fg, Rgb(0xaa, 0xaa, 0xaa));
        assert_eq!(p.keyword, Rgb(0xff, 0, 0xff));
        assert_eq!(p.string, p.fg); // missing green falls back to the foreground
    }

    #[test]
    fn scopes_map_to_palette() {
        let p = palette_from_toml(TOML);
        let th = theme_for(&p);
        let hl = Highlighter::new(&th);
        let style = |scope: &str| {
            let stack = ScopeStack::from_str(scope).unwrap();
            let c = hl.style_for_stack(stack.as_slice()).foreground;
            Rgb(c.r, c.g, c.b)
        };
        assert_eq!(style("source.rust keyword.control.rust"), p.keyword);
        assert_eq!(style("source.rust string.quoted.double.rust"), p.string);
        assert_eq!(style("source.rust comment.line.double-slash.rust"), p.comment);
        assert_eq!(style("source.rust constant.numeric.integer.rust"), p.number);
        assert_eq!(style("source.rust entity.name.function.rust"), p.function);
        assert_eq!(style("source.rust storage.type.rust"), p.kind);
        assert_eq!(style("source.rust storage.modifier.rust"), p.keyword);
        assert_eq!(style("source.rust storage.type.function.rust"), p.keyword);
        assert_eq!(style("source.rust storage.type.struct.rust"), p.keyword);
        assert_eq!(style("source.rust variable.other.rust"), p.fg);
    }

    #[test]
    fn highlight_escapes_and_colours() {
        let p = palette_from_toml(TOML);
        let th = theme_for(&p);
        let syn = syntaxes().find_syntax_by_extension("rs").unwrap();
        let html = highlight("fn a() -> bool { 1 < 2 && \"<b>\" == \"x\" }\n", syn, &th, p.fg);
        assert!(html.starts_with("<pre>") && html.ends_with("</pre>"));
        assert!(html.contains("&lt;b&gt;"));
        assert!(html.contains("&amp;&amp;"));
        assert!(!html.contains("<b>"));
        assert!(html.contains(&format!("color:{}", p.keyword.hex())));
        assert!(html.contains(&format!("color:{}", p.string.hex())));
    }

    #[test]
    fn escape_basics() {
        assert_eq!(escape("a<b>&\"c\"\td"), "a&lt;b&gt;&amp;&quot;c&quot;    d");
    }

    #[test]
    fn kinds() {
        let k = |name: &str, head: &[u8]| detect(Path::new(name), head).0;
        assert_eq!(k("a.rs", b"fn main() {}\n"), Kind::Code);
        assert_eq!(k("notes.txt", b"hello\n"), Kind::Text);
        assert_eq!(k("README.md", b"# hi\n"), Kind::Markdown);
        assert_eq!(k("x.png", b""), Kind::Image);
        assert_eq!(k("noext", b"%PDF-1.7\n"), Kind::Pdf);
        assert_eq!(k("clip", b"\0\0\0\x18ftypmp42"), Kind::Video);
        assert_eq!(k("song.flac", b"fLaC"), Kind::Audio);
        assert_eq!(k("blob", b"\x7fELF\x02\x01\0\0"), Kind::Binary);
        assert_eq!(k("script", b"#!/bin/bash\necho hi\n"), Kind::Code);
        assert_eq!(k("data.bin", b"\0\x01\x02"), Kind::Binary);
        assert!(looks_text("héllo".as_bytes()));
        assert!(looks_text(&"é".as_bytes()[..1])); // cut final character
        assert!(!looks_text(b"a\0b"));
    }

    #[test]
    fn dir_listing_order() {
        let d = std::env::temp_dir().join(format!("lh-preview-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("zeta")).unwrap();
        fs::create_dir_all(d.join(".hidden_dir")).unwrap();
        fs::write(d.join("Alpha.txt"), "abc").unwrap();
        fs::write(d.join(".dot"), "x").unwrap();
        let (e, total) = dir_entries(&d);
        let names: Vec<&str> = e.iter().map(|v| v["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["zeta", "Alpha.txt", ".hidden_dir", ".dot"]);
        assert_eq!(total, 4);
        assert_eq!(e[1]["size"], 3);
        assert_eq!(e[0]["dir"], true);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn svg_dims() {
        assert_eq!(svg_size(br#"<svg xmlns="x" width="24px" height="12">"#), Some((24.0, 12.0)));
        assert_eq!(svg_size(br#"<?xml?><svg viewBox="0 0 100 50" width="100%">"#), Some((100.0, 50.0)));
    }
}
