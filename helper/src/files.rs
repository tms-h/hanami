//! Resident file index for the launcher's Files section.
//!
//! Protocol (stdin/stdout, one request per line, every reply flushed):
//!   files\t<seq>\t<query>   -> up to 40 lines "<seq>\t<mtime>\t<file|directory>\t<path>",
//!                              then "<seq>\tEND"
//!   reindex                 -> walk $HOME again in the background (no reply)
//!   calc\t<seq>\t<query>    -> one line "<seq>\tCALC\t<json>", json empty when the
//!                              query is not a currency/time/unit conversion
//!                              (see convert.rs)
//!   preview\t<seq>\t<path>  -> "<seq>\tPREVIEW\t<json>" (see preview.rs)
//!   prefetch\t<path>        -> no reply; warms the preview cache
//! Exits when stdin closes, so it dies with the shell that started it.
//!
//! Matching and ranking follow FileSearch.js in the launcher plugin: every query
//! term must appear in order in the name (or in the full path when the query
//! has a "/"); results rank by match tier, then newest first.

use std::io::{BufRead, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Instant, UNIX_EPOCH};

const EXCLUDES: [&str; 8] = ["node_modules", "__pycache__", "target", "venv", ".venv", "build", "_build", "dist"];
const LIMIT: usize = 40;
/// A folder listing shows the whole folder (the launcher scrolls); this only
/// guards against a pasted path to something like /usr/lib.
const LIST_LIMIT: usize = 2000;
const STALE_SECS: u64 = 20;
/// Tier offset for a hit whose earlier words matched folders above it.
const FOLDER_WORDS: u8 = 2;
/// Hidden folders the walk of $HOME skips but where Thomas keeps files he edits
/// (configs, scripts, notes). Each is walked as its own root.
const DOT_ROOTS: [&str; 4] = [".config", ".local/bin", ".claude/notes", ".claude/skills"];
/// App profile data under ~/.config: tens of thousands of cache files that
/// would only crowd real matches.
const DOT_EXCLUDES: [&str; 6] = ["chromium", "chromium-headless", "discord", "Codex", "Grok Bot", "google-chrome"];

/// One walked path. Text lives in the table's two shared buffers (paths, and
/// lowercase names), so 250k entries cost two allocations, not half a million.
/// Lowercase full paths are made on the fly for the rare "/" queries.
#[derive(Clone, Copy)]
struct Span {
    path: u32,
    path_len: u32,
    name: u32,
    name_len: u32,
    mtime: i64,
    dir: bool,
}

#[derive(Default)]
struct Table {
    paths: String,
    names: String,
    spans: Vec<Span>,
}

impl Table {
    fn push(&mut self, path: &str, mtime: i64, dir: bool) {
        let name = path.rfind('/').map(|i| &path[i + 1..]).unwrap_or(path).to_lowercase();
        self.spans.push(Span {
            path: self.paths.len() as u32,
            path_len: path.len() as u32,
            name: self.names.len() as u32,
            name_len: name.len() as u32,
            mtime,
            dir,
        });
        self.paths.push_str(path);
        self.names.push_str(&name);
    }
    fn path(&self, s: &Span) -> &str {
        &self.paths[s.path as usize..(s.path + s.path_len) as usize]
    }
    fn name_lc(&self, s: &Span) -> &str {
        &self.names[s.name as usize..(s.name + s.name_len) as usize]
    }
}

fn lowercase_into(s: &str, out: &mut String) {
    out.clear();
    if s.is_ascii() {
        out.push_str(s);
        out.make_ascii_lowercase();
    } else {
        out.extend(s.chars().flat_map(char::to_lowercase));
    }
}

struct Index {
    entries: Option<Arc<Table>>,
    built: Instant,
    /// Bumped by every finished walk.
    generation: u64,
}

struct Shared {
    index: Mutex<Index>,
    ready: Condvar,
    walking: AtomicBool,
    home: PathBuf,
    out: crate::preview::Out,
    /// The newest files request (seq, query) and the index generation it was
    /// answered from. A walk that lands later answers it again, so a file made
    /// a moment ago shows up without another keystroke.
    last: Mutex<Option<(String, String, u64)>>,
}

fn walk(home: &PathBuf) -> Table {
    let (tx, rx) = mpsc::channel::<(String, i64, bool)>();
    let mut builder = ignore::WalkBuilder::new(home);
    for d in DOT_ROOTS {
        let p = home.join(d);
        if p.is_dir() {
            builder.add(p);
        }
    }
    let config = home.join(".config");
    builder
        .hidden(true)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(true)
        .parents(true)
        .add_custom_ignore_filename(".fdignore")
        .follow_links(false)
        .threads(4)
        .filter_entry(move |e| match e.file_name().to_str() {
            Some(n) if EXCLUDES.contains(&n) => false,
            Some(n) if DOT_EXCLUDES.contains(&n) => e.path().parent() != Some(config.as_path()),
            _ => true,
        });
    builder.build_parallel().run(|| {
        let tx = tx.clone();
        let home_root = home.clone();
        Box::new(move |res| {
            let Ok(e) = res else { return ignore::WalkState::Continue };
            // $HOME itself is not a result; the extra roots (~/.config...) are.
            if e.depth() == 0 && e.path() == home_root.as_path() {
                return ignore::WalkState::Continue;
            }
            let Some(path) = e.path().to_str() else { return ignore::WalkState::Continue };
            let path = path.trim_end_matches('/').to_string();
            let (mtime, dir) = match e.metadata() {
                Ok(m) => (
                    m.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0),
                    m.is_dir(),
                ),
                Err(_) => (0, false),
            };
            let _ = tx.send((path, mtime, dir));
            ignore::WalkState::Continue
        })
    });
    drop(tx);
    let mut t = Table::default();
    for (p, m, d) in rx {
        t.push(&p, m, d);
    }
    t.paths.shrink_to_fit();
    t.names.shrink_to_fit();
    t.spans.shrink_to_fit();
    t
}

fn start_walk(shared: &Arc<Shared>) {
    if shared.walking.swap(true, Ordering::SeqCst) {
        return;
    }
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let entries = walk(&shared.home);
        eprintln!(
            "launcher-helper: walked {} entries in {} ms ({} KB text)",
            entries.spans.len(),
            t0.elapsed().as_millis(),
            (entries.paths.len() + entries.names.len()) / 1024
        );
        let mut idx = shared.index.lock().unwrap();
        idx.entries = Some(Arc::new(entries));
        idx.built = Instant::now();
        idx.generation += 1;
        let generation = idx.generation;
        drop(idx);
        shared.walking.store(false, Ordering::SeqCst);
        shared.ready.notify_all();
        let stale = shared.last.lock().unwrap().clone().filter(|l| l.2 != 0 && l.2 < generation);
        if let Some((seq, q, _)) = stale {
            if let Ok(g) = answer(&shared, &shared.out, &seq, &q) {
                let mut last = shared.last.lock().unwrap();
                if last.as_ref().map(|l| l.0 == seq).unwrap_or(false) {
                    *last = Some((seq, q, g));
                }
            }
        }
        // The walk's per-path temporaries are freed by now; hand the pages back.
        unsafe { libc::malloc_trim(0) };
    });
}

/// FileSearch.js clean(): drop wrapping quotes/backticks, trailing sentence
/// punctuation, and a leading "~" or "$HOME".
fn clean(query: &str) -> String {
    let mut q = query.trim();
    q = q.trim_start_matches(['`', '\'', '"']).trim_end_matches(['`', '\'', '"']);
    q = q.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
    for lead in ["~", "$HOME"] {
        if let Some(rest) = q.strip_prefix(lead) {
            if rest.is_empty() || rest.starts_with('/') {
                q = rest;
                break;
            }
        }
    }
    q.trim().to_string()
}

fn terms(query: &str) -> Vec<String> {
    clean(query).to_lowercase().split_whitespace().map(str::to_string).collect()
}

fn in_order(hay: &str, finders: &[memchr::memmem::Finder]) -> bool {
    let hay = hay.as_bytes();
    let mut at = 0;
    for f in finders {
        match f.find(&hay[at..]) {
            Some(i) => at += i + f.needle().len(),
            None => return false,
        }
    }
    true
}

/// "_", "-" and "." runs become one space, as in FileSearch.js.
fn spaced_into(s: &str, out: &mut String) {
    out.clear();
    let mut run = false;
    for c in s.chars() {
        if matches!(c, '.' | '_' | '-') {
            if !run {
                out.push(' ');
            }
            run = true;
        } else {
            out.push(c);
            run = false;
        }
    }
}

/// Name without its last extension (JS: lower.replace(/\.[^.]+$/, "")).
fn stem(lower: &str) -> &str {
    match lower.rfind('.') {
        Some(i) if i + 1 < lower.len() => &lower[..i],
        _ => lower,
    }
}

/// True when `needle` starts `hay` or starts a word in it (JS: (" " + hay).indexOf(" " + needle) >= 0).
fn starts_word(hay: &str, needle: &str) -> bool {
    hay.starts_with(needle) || memchr::memmem::find_iter(hay.as_bytes(), needle.as_bytes()).any(|i| i > 0 && hay.as_bytes()[i - 1] == b' ')
}

/// How well a name fits one needle:
/// 0 = exact name, 1 = exact stem, 2 = prefix, 3 = starts a word, 4 = elsewhere.
fn name_tier(lower: &str, needle: &str, buf: &mut String) -> u8 {
    if lower == needle {
        return 0;
    }
    let st = stem(lower);
    if st == needle {
        return 1;
    }
    spaced_into(st, buf);
    if *buf == needle {
        return 1;
    }
    if lower.starts_with(needle) {
        return 2;
    }
    spaced_into(lower, buf);
    if buf.starts_with(needle) {
        return 2;
    }
    if starts_word(buf, needle) {
        return 3;
    }
    4
}

/// Tier of one hit. Every query reads the same way: the last thing typed is
/// about the entry's own name, everything before it narrows where it lives.
///   0-4  the name fits the query (see name_tier)
///   2-6  same fits shifted by FOLDER_WORDS, when earlier words matched a
///        folder above rather than the name: "jane videos" puts the videos
///        folder (2) above junk whose name merely contains both words (4)
///   10+  only a folder above matched ("videos/" finds things deep inside);
///        deeper entries rank lower, so a folder's own files come before
///        files in its subfolders.
fn tier(name_lc: &str, path_lc: &str, needle: &str, is_path: bool, buf: &mut String) -> u8 {
    if is_path {
        let tail = needle.trim_end_matches('/');
        if tail.is_empty() {
            return 10;
        }
        if needle.ends_with('/') {
            // "videos/": the folder, then its children, then deeper.
            if path_lc.ends_with(tail) {
                return 0;
            }
            let parent = &path_lc[..path_lc.len() - name_lc.len()];
            if parent.trim_end_matches('/').ends_with(tail) {
                return 1;
            }
            let below = path_lc.rfind(tail).map(|i| path_lc[i + tail.len()..].matches('/').count()).unwrap_or(9);
            return (10 + below.min(20)) as u8;
        }
        // "videos/rec": how well "rec" fits the name, when the path match ends in it.
        let seg = tail.rsplit('/').next().unwrap_or(tail);
        if !seg.is_empty() && path_lc.ends_with(name_lc) && name_lc.contains(seg) {
            let head = &tail[..tail.len() - seg.len()];
            let parent = &path_lc[..path_lc.len() - name_lc.len()];
            if head.is_empty() || parent.contains(head) {
                return name_tier(name_lc, seg, buf);
            }
        }
        let below = path_lc.rfind(seg).map(|i| path_lc[i..].matches('/').count()).unwrap_or(9);
        return (10 + below.min(20)) as u8;
    }
    name_tier(name_lc, needle, buf)
}

/// Matching hits as (index, tier), best first, at most LIMIT.
fn query(t: &Table, q: &str, home: &str) -> Vec<(usize, u8)> {
    let ts = terms(q);
    if ts.is_empty() {
        return Vec::new();
    }
    let finders: Vec<memchr::memmem::Finder> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
    let is_path = clean(q).contains('/');
    let needle = ts.join(" ");
    let last = ts.last().unwrap().as_str();
    let last_finder = memchr::memmem::Finder::new(last.as_bytes());
    let mut buf = String::new();
    let mut path_lc = String::new();
    let mut hits: Vec<(u8, i64, usize)> = Vec::new();
    for (i, sp) in t.spans.iter().enumerate() {
        let name = t.name_lc(sp);
        if is_path {
            lowercase_into(t.path(sp), &mut path_lc);
            // A folder's path ends in "/" too, so "curtin/" finds ~/Work/curtin itself.
            if sp.dir {
                path_lc.push('/');
            }
            if in_order(&path_lc, &finders) {
                let p = path_lc.trim_end_matches('/');
                hits.push((tier(name, p, &needle, true, &mut buf), -sp.mtime, i));
            }
            continue;
        }
        if in_order(name, &finders) {
            hits.push((tier(name, "", &needle, false, &mut buf), -sp.mtime, i));
        } else if ts.len() > 1 && last_finder.find(name.as_bytes()).is_some() {
            // "dotfiles rec": earlier words name a folder above (below $HOME), the last one the file.
            let path = t.path(sp);
            let parent = path.strip_prefix(home).unwrap_or(path);
            let parent = &parent[..parent.len().saturating_sub(name.len())];
            lowercase_into(parent, &mut path_lc);
            if in_order(&path_lc, &finders[..finders.len() - 1]) {
                hits.push((FOLDER_WORDS + name_tier(name, last, &mut buf), -sp.mtime, i));
            }
        }
    }
    if hits.len() > LIMIT {
        hits.select_nth_unstable(LIMIT);
        hits.truncate(LIMIT);
    }
    hits.sort_unstable();
    hits.into_iter().map(|h| (h.2, h.0)).collect()
}

/// A query that names a real folder ("~/Work/x/", "/etc/", "Work/curtin/rec")
/// is answered like a file picker's path box: that folder read from disk
/// (always fresh, hidden entries too when the filter starts with "."), every
/// entry, filtered by what follows the last "/". Returns the folder and the filter.
fn folder_of(q: &str, home: &str) -> Option<(PathBuf, String)> {
    let mut s = q.trim();
    s = s.trim_start_matches(['`', '\'', '"']).trim_end_matches(['`', '\'', '"']).trim();
    let expanded = if s == "~" || s == "$HOME" {
        format!("{home}/")
    } else if let Some(r) = s.strip_prefix("~/").or_else(|| s.strip_prefix("$HOME/")) {
        format!("{home}/{r}")
    } else {
        s.to_string()
    };
    // A path that already is a folder lists that folder, slash or not.
    let trimmed = expanded.trim_end_matches('/');
    if expanded.contains('/') && !trimmed.is_empty() && !expanded.ends_with('/') {
        let whole = if trimmed.starts_with('/') {
            [PathBuf::from(trimmed), PathBuf::from(format!("{home}{trimmed}"))]
        } else {
            [PathBuf::from(format!("{home}/{trimmed}")), PathBuf::new()]
        };
        if let Some(d) = whole.into_iter().find(|p| !p.as_os_str().is_empty() && p.is_dir()) {
            return Some((d, String::new()));
        }
    }
    let cut = expanded.rfind('/')?;
    let (dir, filter) = (&expanded[..=cut], &expanded[cut + 1..]);
    let candidates: Vec<PathBuf> = if dir.starts_with('/') {
        // "/rec" is a name search from the files-only prefix, not a listing of /.
        if dir == "/" && !s.ends_with('/') {
            return None;
        }
        vec![PathBuf::from(dir), PathBuf::from(format!("{home}{dir}"))]
    } else {
        vec![PathBuf::from(format!("{home}/{dir}"))]
    };
    let dir = candidates.into_iter().find(|p| p.is_dir())?;
    Some((dir, filter.trim().to_lowercase()))
}

struct Listed {
    path: String,
    mtime: i64,
    dir: bool,
    tier: u8,
    name_lc: String,
}

fn list_folder(dir: &std::path::Path, filter: &str) -> Vec<Listed> {
    let ts: Vec<String> = filter.split_whitespace().map(str::to_string).collect();
    let finders: Vec<memchr::memmem::Finder> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
    let needle = ts.join(" ");
    let show_hidden = filter.starts_with('.');
    let mut buf = String::new();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
        if name.starts_with('.') && !show_hidden {
            continue;
        }
        let mut name_lc = String::new();
        lowercase_into(&name, &mut name_lc);
        if !in_order(&name_lc, &finders) {
            continue;
        }
        let path = e.path();
        // Follow symlinks, so a linked folder lists as a folder.
        let meta = std::fs::metadata(&path).or_else(|_| e.metadata());
        let (mtime, is_dir) = match meta {
            Ok(m) => (
                m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0),
                m.is_dir(),
            ),
            Err(_) => (0, false),
        };
        let tier = if needle.is_empty() { 0 } else { name_tier(&name_lc, &needle, &mut buf) };
        let Some(path) = path.to_str().map(str::to_string) else { continue };
        out.push(Listed { path, mtime, dir: is_dir, tier, name_lc });
    }
    // Best fit first, then folders before files, then by name, as in a file picker.
    out.sort_by(|a, b| (a.tier, !a.dir, &a.name_lc).cmp(&(b.tier, !b.dir, &b.name_lc)));
    out.truncate(LIST_LIMIT);
    out
}

/// Answer one files request. Returns the index generation it used (0 for a
/// folder listing, which reads the disk and is never stale).
fn answer(shared: &Arc<Shared>, out: &crate::preview::Out, seq: &str, q: &str) -> std::io::Result<u64> {
    let t0 = Instant::now();
    let home = shared.home.to_string_lossy().to_string();
    if let Some((dir, filter)) = folder_of(q, &home) {
        let rows = list_folder(&dir, &filter);
        let mut o = out.lock().unwrap();
        writeln!(o, "{seq}\tDIR\t{}", dir.to_string_lossy().trim_end_matches('/'))?;
        for r in &rows {
            writeln!(o, "{seq}\t{}\t{}:{}\t{}", r.mtime, if r.dir { "directory" } else { "file" }, r.tier, r.path)?;
        }
        writeln!(o, "{seq}\tEND")?;
        o.flush()?;
        eprintln!("launcher-helper: listed {:?} ({} rows) in {} us", dir, rows.len(), t0.elapsed().as_micros());
        return Ok(0);
    }
    let (entries, generation) = {
        let mut idx = shared.index.lock().unwrap();
        // Only the very first query waits for a walk.
        while idx.entries.is_none() {
            idx = shared.ready.wait(idx).unwrap();
        }
        if idx.built.elapsed().as_secs() >= STALE_SECS {
            start_walk(shared);
        }
        (Arc::clone(idx.entries.as_ref().unwrap()), idx.generation)
    };
    let mut o = out.lock().unwrap();
    for (i, tier) in query(&entries, q, &home) {
        let e = &entries.spans[i];
        writeln!(o, "{seq}\t{}\t{}:{tier}\t{}", e.mtime, if e.dir { "directory" } else { "file" }, entries.path(e))?;
    }
    writeln!(o, "{seq}\tEND")?;
    o.flush()?;
    eprintln!("launcher-helper: query {q:?} in {} us", t0.elapsed().as_micros());
    Ok(generation)
}

pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var("HOME")?);
    // Shared with the preview workers, so whole lines never interleave.
    let out: crate::preview::Out = Arc::new(Mutex::new(BufWriter::new(std::io::stdout())));
    let shared = Arc::new(Shared {
        index: Mutex::new(Index { entries: None, built: Instant::now(), generation: 0 }),
        ready: Condvar::new(),
        walking: AtomicBool::new(false),
        home,
        out: Arc::clone(&out),
        last: Mutex::new(None),
    });
    start_walk(&shared);
    crate::convert::warm();
    let stdin = std::io::stdin();
    let previews = crate::preview::Worker::start(Arc::clone(&out));
    for line in stdin.lock().lines() {
        let line = line?;
        let mut parts = line.splitn(3, '\t');
        match parts.next() {
            Some("files") => {
                let seq = parts.next().unwrap_or("0").to_string();
                let q = parts.next().unwrap_or("").to_string();
                // Recorded before answering, so a walk landing mid-answer re-answers it.
                *shared.last.lock().unwrap() = Some((seq.clone(), q.clone(), 1));
                let g = answer(&shared, &out, &seq, &q)?;
                let mut last = shared.last.lock().unwrap();
                if last.as_ref().map(|l| l.0 == seq && l.2 == 1).unwrap_or(false) {
                    *last = Some((seq, q, g));
                }
            }
            Some("calc") => {
                let seq = parts.next().unwrap_or("0");
                let q = parts.next().unwrap_or("");
                let r = crate::convert::convert(q).unwrap_or_default();
                let mut o = out.lock().unwrap();
                writeln!(o, "{seq}\tCALC\t{r}")?;
                o.flush()?;
            }
            // Sent when the launcher opens: files made since the last walk get found.
            // A walk already running is not doubled (start_walk).
            Some("reindex") => start_walk(&shared),
            Some("preview") => {
                let seq = parts.next().unwrap_or("0");
                previews.preview(seq, parts.next().unwrap_or(""));
            }
            Some("prefetch") => previews.prefetch(parts.next().unwrap_or("")),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier_of(path: &str, q: &str) -> u8 {
        let lc = path.to_lowercase();
        let name = &lc[lc.rfind('/').map(|i| i + 1).unwrap_or(0)..];
        let is_path = clean(q).contains('/');
        tier(name, &lc, &terms(q).join(" "), is_path, &mut String::new())
    }

    fn matches(name: &str, q: &str) -> bool {
        let f: Vec<_> = terms(q).iter().map(|x| memchr::memmem::Finder::new(x.as_bytes()).into_owned()).collect();
        in_order(name, &f)
    }

    #[test]
    fn clean_strips_like_js() {
        assert_eq!(clean("  `~/Work/x.pdf` "), "/Work/x.pdf");
        assert_eq!(clean("~/a.pdf."), "/a.pdf");
        // Same order as the JS: quotes first, then punctuation.
        assert_eq!(clean("`a.pdf`."), "a.pdf`");
        assert_eq!(clean("$HOME"), "");
        assert_eq!(clean("~foo"), "~foo");
    }

    #[test]
    fn tiers() {
        let p = "/h/Deque_Benchmark_Report.pdf";
        assert_eq!(tier_of(p, "deque_benchmark_report.pdf"), 0);
        assert_eq!(tier_of(p, "deque benchmark report"), 1);
        assert_eq!(tier_of(p, "deque"), 2);
        assert_eq!(tier_of(p, "bench"), 3);
        assert_eq!(tier_of(p, "mark"), 4);
        assert!(matches("deque_benchmark_report.pdf", "deque bench"));
        assert!(!matches("deque_benchmark_report.pdf", "bench deque"));
        assert_eq!(tier_of("/h/Work/curtin", "Work/curtin/"), 0);
        // A folder's own files before files deeper inside it.
        assert_eq!(tier_of("/h/Work/curtin/x", "Work/curtin/"), 1);
        assert!(tier_of("/h/Work/curtin/a/b/x", "Work/curtin/") > tier_of("/h/Work/curtin/a/x", "Work/curtin/"));
        // "videos/rec": rec.sh by how well "rec" fits its name, above things deep in a rec* folder.
        assert_eq!(tier_of("/h/videos/rec.sh", "videos/rec"), 1);
        assert!(tier_of("/h/videos/recordings/a.mp4", "videos/rec") >= 10);
    }

    fn table(paths: &[(&str, bool)]) -> Table {
        let mut t = Table::default();
        for (p, d) in paths {
            t.push(p, 0, *d);
        }
        t
    }

    fn found(t: &Table, q: &str) -> Vec<String> {
        query(t, q, "/h").into_iter().map(|(i, _)| t.path(&t.spans[i]).to_string()).collect()
    }

    #[test]
    fn words_can_name_folders_above() {
        let t = table(&[
            ("/h/Work/jane-street-dotfiles/videos", true),
            ("/h/Work/jane-street-dotfiles/videos/rec.sh", false),
            ("/h/Work/x/%jane%videos%swap", false),
        ]);
        assert_eq!(found(&t, "dotfiles rec"), vec!["/h/Work/jane-street-dotfiles/videos/rec.sh"]);
        // The real folder beats junk whose name merely contains both words.
        assert_eq!(found(&t, "jane videos")[0], "/h/Work/jane-street-dotfiles/videos");
        // $HOME itself never counts as a folder word.
        assert!(found(&t, "h rec").is_empty());
    }

    #[test]
    fn folder_queries_read_the_folder() {
        let dir = std::env::temp_dir().join(format!("lh-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("drivers")).unwrap();
        for f in ["rec.sh", "launch.sh", "test.mp4", ".hidden"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let d = dir.to_str().unwrap();
        let (got, filter) = folder_of(&format!("{d}/"), "/nonexistent").unwrap();
        assert_eq!((got.as_path(), filter.as_str()), (dir.as_path(), ""));
        // No trailing slash: still that folder's contents.
        assert_eq!(folder_of(d, "/nonexistent").unwrap().1, "");
        let names = |f: &str| list_folder(&dir, f).into_iter().map(|l| l.name_lc).collect::<Vec<_>>();
        assert_eq!(names(""), vec!["drivers", "launch.sh", "rec.sh", "test.mp4"]);
        assert_eq!(names("rec"), vec!["rec.sh"]);
        assert_eq!(names(".h"), vec![".hidden"]);
        // "~/" and a home-relative "Work/" resolve under $HOME.
        let home = dir.parent().unwrap().to_str().unwrap();
        let leaf = dir.file_name().unwrap().to_str().unwrap();
        assert_eq!(folder_of(&format!("~/{leaf}/re"), home).unwrap(), (PathBuf::from(format!("{home}/{leaf}/")), "re".into()));
        assert_eq!(folder_of(&format!("{leaf}/"), home).unwrap().0, PathBuf::from(format!("{home}/{leaf}/")));
        // The files-only "/rec" is a name search, not a listing of "/".
        assert!(folder_of("/rec", home).is_none());
        assert!(folder_of("videos/rec", "/nonexistent").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
