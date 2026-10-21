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
const STALE_SECS: u64 = 20;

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
}

struct Shared {
    index: Mutex<Index>,
    ready: Condvar,
    walking: AtomicBool,
    home: PathBuf,
}

fn walk(home: &PathBuf) -> Table {
    let (tx, rx) = mpsc::channel::<(String, i64, bool)>();
    let mut builder = ignore::WalkBuilder::new(home);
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
        .filter_entry(|e| match e.file_name().to_str() {
            Some(n) => !EXCLUDES.contains(&n),
            None => true,
        });
    builder.build_parallel().run(|| {
        let tx = tx.clone();
        Box::new(move |res| {
            let Ok(e) = res else { return ignore::WalkState::Continue };
            if e.depth() == 0 {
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
        drop(idx);
        shared.walking.store(false, Ordering::SeqCst);
        shared.ready.notify_all();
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

/// 0 = exact name, 1 = exact stem, 2 = prefix, 3 = starts a word, 4 = elsewhere.
fn tier(name_lc: &str, path_lc: &str, needle: &str, is_path: bool, buf: &mut String) -> u8 {
    if is_path {
        let tail = needle.trim_end_matches('/');
        return if !tail.is_empty() && path_lc.ends_with(tail) { 0 } else { 4 };
    }
    let lower = name_lc;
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

fn query(t: &Table, q: &str) -> Vec<usize> {
    let ts = terms(q);
    if ts.is_empty() {
        return Vec::new();
    }
    let finders: Vec<memchr::memmem::Finder> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
    let is_path = clean(q).contains('/');
    let needle = ts.join(" ");
    let mut buf = String::new();
    let mut path_lc = String::new();
    let mut hits: Vec<(u8, i64, usize)> = Vec::new();
    for (i, sp) in t.spans.iter().enumerate() {
        let name = t.name_lc(sp);
        let hay = if is_path {
            lowercase_into(t.path(sp), &mut path_lc);
            path_lc.as_str()
        } else {
            name
        };
        if in_order(hay, &finders) {
            hits.push((tier(name, &path_lc, &needle, is_path, &mut buf), -sp.mtime, i));
        }
    }
    if hits.len() > LIMIT {
        hits.select_nth_unstable(LIMIT);
        hits.truncate(LIMIT);
    }
    hits.sort_unstable();
    hits.into_iter().map(|h| h.2).collect()
}

pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var("HOME")?);
    let shared = Arc::new(Shared {
        index: Mutex::new(Index { entries: None, built: Instant::now() }),
        ready: Condvar::new(),
        walking: AtomicBool::new(false),
        home,
    });
    start_walk(&shared);
    crate::convert::warm();
    let stdin = std::io::stdin();
    // Shared with the preview workers, so whole lines never interleave.
    let out: crate::preview::Out = Arc::new(Mutex::new(BufWriter::new(std::io::stdout())));
    let previews = crate::preview::Worker::start(Arc::clone(&out));
    for line in stdin.lock().lines() {
        let line = line?;
        let mut parts = line.splitn(3, '\t');
        match parts.next() {
            Some("files") => {
                let seq = parts.next().unwrap_or("0");
                let q = parts.next().unwrap_or("");
                let t0 = Instant::now();
                let entries = {
                    let mut idx = shared.index.lock().unwrap();
                    // Only the very first query waits for a walk.
                    while idx.entries.is_none() {
                        idx = shared.ready.wait(idx).unwrap();
                    }
                    if idx.built.elapsed().as_secs() >= STALE_SECS {
                        start_walk(&shared);
                    }
                    Arc::clone(idx.entries.as_ref().unwrap())
                };
                let mut out = out.lock().unwrap();
                for i in query(&entries, q) {
                    let e = &entries.spans[i];
                    writeln!(out, "{seq}\t{}\t{}\t{}", e.mtime, if e.dir { "directory" } else { "file" }, entries.path(e))?;
                }
                writeln!(out, "{seq}\tEND")?;
                out.flush()?;
                eprintln!("launcher-helper: query {q:?} in {} us", t0.elapsed().as_micros());
            }
            Some("calc") => {
                let seq = parts.next().unwrap_or("0");
                let q = parts.next().unwrap_or("");
                let r = crate::convert::convert(q).unwrap_or_default();
                let mut o = out.lock().unwrap();
                writeln!(o, "{seq}\tCALC\t{r}")?;
                o.flush()?;
            }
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
        assert_eq!(tier_of("/h/Work/curtin/x", "Work/curtin/"), 4);
    }
}
