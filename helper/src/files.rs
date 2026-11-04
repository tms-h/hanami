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

use crate::tree::Table;

pub(crate) fn lowercase_into(s: &str, out: &mut String) {
    out.clear();
    lowercase_append(s, out);
}

/// lowercase_into without clearing `out` first.
pub(crate) fn lowercase_append(s: &str, out: &mut String) {
    if s.is_ascii() {
        let at = out.len();
        out.push_str(s);
        out[at..].make_ascii_lowercase();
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
    // Test hook: a fixed index, so two builds can be compared row for row.
    if let Ok(snap) = std::env::var("LAUNCHER_HELPER_SNAPSHOT") {
        return crate::tree::load_snapshot(&snap).unwrap_or_default();
    }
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
    crate::tree::walk_into_table(builder.build_parallel(), home)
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
            "launcher-helper: walked {} entries in {} ms ({} KB index)",
            entries.len(),
            t0.elapsed().as_millis(),
            entries.bytes() / 1024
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

/// in_order's greedy scan on bytes: how many leading terms fit, in order, and
/// where the last fitted one ends.
fn greedy(hay: &[u8], finders: &[memchr::memmem::Finder]) -> (usize, usize) {
    let mut at = 0;
    for (k, f) in finders.iter().enumerate() {
        match f.find(&hay[at..]) {
            Some(i) => at += i + f.needle().len(),
            None => return (k, at),
        }
    }
    (finders.len(), at)
}

/// "_", "-" and "." runs become one space, as in FileSearch.js.
/// Works on bytes: the three marks are ASCII, so no UTF-8 sequence is split.
fn spaced_into(s: &str, out: &mut String) {
    out.clear();
    let mut v = std::mem::take(out).into_bytes();
    let mut run = false;
    for &b in s.as_bytes() {
        if matches!(b, b'.' | b'_' | b'-') {
            if !run {
                v.push(b' ');
            }
            run = true;
        } else {
            v.push(b);
            run = false;
        }
    }
    // Only ASCII bytes were swapped or dropped, whole, so `v` is still UTF-8.
    *out = String::from_utf8(v).unwrap_or_default();
}

/// Name without its last extension (JS: lower.replace(/\.[^.]+$/, "")).
fn stem(lower: &str) -> &str {
    match lower.rfind('.') {
        Some(i) if i + 1 < lower.len() => &lower[..i],
        _ => lower,
    }
}

/// True when `needle` starts `hay` or starts a word in it (JS: (" " + hay).indexOf(" " + needle) >= 0).
/// `needle` is prebuilt once per query (same non-overlapping scan as memmem::find_iter).
fn starts_word(hay: &str, needle: &memchr::memmem::Finder) -> bool {
    hay.as_bytes().starts_with(needle.needle()) || needle.find_iter(hay.as_bytes()).any(|i| i > 0 && hay.as_bytes()[i - 1] == b' ')
}

/// How well a name fits one needle:
/// 0 = exact name, 1 = exact stem, 2 = prefix, 3 = starts a word, 4 = elsewhere.
fn name_tier(lower: &str, needle: &str, buf: &mut String) -> u8 {
    name_tier_with(lower, &memchr::memmem::Finder::new(needle.as_bytes()), buf)
}

/// name_tier with the needle's finder built once per query, not per hit.
fn name_tier_with(lower: &str, finder: &memchr::memmem::Finder, buf: &mut String) -> u8 {
    name_tier_upto(lower, finder, buf, 4).unwrap_or(4)
}

fn has_marks(s: &str) -> bool {
    memchr::memchr3(b'.', b'_', b'-', s.as_bytes()).is_some()
}

/// name_tier, but None as soon as the tier is known to be above `max` (the
/// hit could not make the list). A name with no "._-" is its own spaced form,
/// so it is not copied.
fn name_tier_upto(lower: &str, finder: &memchr::memmem::Finder, buf: &mut String, max: u8) -> Option<u8> {
    // Terms come from a str, so the needle is valid UTF-8.
    let needle = std::str::from_utf8(finder.needle()).unwrap_or_default();
    if lower == needle {
        return Some(0);
    }
    let st = stem(lower);
    if st == needle {
        return (max >= 1).then_some(1);
    }
    if has_marks(st) {
        spaced_into(st, buf);
        if *buf == needle {
            return (max >= 1).then_some(1);
        }
    }
    if max < 2 {
        return None;
    }
    if lower.starts_with(needle) {
        return Some(2);
    }
    let spaced: &str = if has_marks(lower) {
        spaced_into(lower, buf);
        buf
    } else {
        lower
    };
    if spaced.starts_with(needle) {
        return Some(2);
    }
    if max < 3 {
        return None;
    }
    if starts_word(spaced, finder) {
        return Some(3);
    }
    (max >= 4).then_some(4)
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

/// Matching hits as (id, tier), best first, at most LIMIT.
fn query(t: &Table, q: &str, home: &str) -> Vec<(u32, u8)> {
    let ts = terms(q);
    if ts.is_empty() {
        return Vec::new();
    }
    let finders: Vec<memchr::memmem::Finder> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
    let is_path = clean(q).contains('/');
    let needle = ts.join(" ");
    let last_finder = finders.last().unwrap();
    let needle_finder = memchr::memmem::Finder::new(needle.as_bytes());
    let mut buf = String::new();
    let mut hits: Vec<(u8, i64, u32)> = Vec::new();
    let mut cut = Cut::new();
    if is_path {
        // The path is head (its folder, shared by siblings) + tail ("/" + name).
        // in_order is greedy and memmem finds leftmost hits, so the terms that
        // fit wholly in the head fit at the same places in the whole path; that
        // (count, end) is worked out once per folder. The next term can only
        // start in the head's last len-1 bytes or later, so just that short
        // stretch plus the tail is searched per entry.
        let n = finders.len();
        // As in tier(): the needle without trailing "/" and its last segment.
        let tail_text = needle.trim_end_matches('/');
        let (tail_empty, needle_slash) = (tail_text.is_empty(), needle.ends_with('/'));
        let seg = tail_text.rsplit('/').next().unwrap_or(tail_text);
        let mut memo: Vec<(u64, u32, u32)> = vec![(u64::MAX, 0, 0); 256];
        let mut s: Vec<u8> = Vec::new();
        let mut path_lc = String::new();
        let mut name = String::new();
        t.each_head_lc(|id, head, key, sep| {
            let slot = &mut memo[(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize];
            if slot.0 != key {
                let (k, at) = greedy(head.as_bytes(), &finders);
                *slot = (key, k as u32, at as u32);
            }
            let (k, at) = (slot.1 as usize, slot.2 as usize);
            lowercase_into(t.name_orig_pub(id), &mut name);
            let dir = t.is_dir(id);
            let name = &name;
            let tail = |out: &mut Vec<u8>| {
                if sep {
                    out.push(b'/');
                }
                out.extend_from_slice(name.as_bytes());
                // A folder's path ends in "/" too, so "curtin/" finds ~/Work/curtin itself.
                if dir {
                    out.push(b'/');
                }
            };
            let hit = k == n || {
                let from = at.max(head.len().saturating_sub(finders[k].needle().len() - 1));
                s.clear();
                s.extend_from_slice(&head.as_bytes()[from..]);
                tail(&mut s);
                greedy(&s, &finders[k..]).0 == n - k
            };
            if hit {
                // tier() gives 10+ when the name cannot hold the last segment
                // (see its "videos/rec" case): skip such a hit, before its path
                // is built, once the list's worst is below 10.
                let m = -t.mtime(id);
                let Some(max) = max_tier(cut, m, id) else { return };
                if max < 10 && (tail_empty || (!needle_slash && (seg.is_empty() || !t.name_lc(id).contains(seg)))) {
                    return;
                }
                let mut full = std::mem::take(&mut path_lc).into_bytes();
                full.clear();
                full.extend_from_slice(head.as_bytes());
                tail(&mut full);
                path_lc = String::from_utf8(full).unwrap_or_default();
                let p = path_lc.trim_end_matches('/');
                hits.push((tier(t.name_lc(id), p, &needle, true, &mut buf), -t.mtime(id), id));
                keep_best(&mut hits, &mut cut);
            }
        });
    } else {
        // Every hit's name holds the first term (all terms match in order) or,
        // for the folder-words case, the last one: one SIMD scan of the names
        // buffer per term finds those entries, and only they are checked.
        let mut cand = Vec::new();
        t.containing(&finders[0], &mut cand);
        if ts.len() > 1 {
            let mut more = Vec::new();
            t.containing(last_finder, &mut more);
            cand = merge_sorted(&cand, &more);
        }
        let mut path = String::new();
        let mut path_lc = String::new();
        let mut folders = crate::tree::PathCache::new(false);
        for id in cand {
            let name = t.name_lc(id);
            if in_order(name, &finders) {
                let m = -t.mtime(id);
                let Some(max) = max_tier(cut, m, id) else { continue };
                if let Some(tr) = name_tier_upto(name, &needle_finder, &mut buf, max) {
                    hits.push((tr, m, id));
                    keep_best(&mut hits, &mut cut);
                }
            } else if ts.len() > 1 && last_finder.find(name.as_bytes()).is_some() {
                // "dotfiles rec": earlier words name a folder above (below $HOME), the last one the file.
                let m = -t.mtime(id);
                let max = match max_tier(cut, m, id) {
                    Some(x) if x >= FOLDER_WORDS => x - FOLDER_WORDS,
                    _ => continue,
                };
                folders.path_into(t, id, &mut path);
                let parent = path.strip_prefix(home).unwrap_or(&path);
                let parent = &parent[..parent.len().saturating_sub(name.len())];
                lowercase_into(parent, &mut path_lc);
                if in_order(&path_lc, &finders[..finders.len() - 1]) {
                    if let Some(tr) = name_tier_upto(name, last_finder, &mut buf, max) {
                        hits.push((FOLDER_WORDS + tr, m, id));
                        keep_best(&mut hits, &mut cut);
                    }
                }
            }
        }
    }
    trim_ties(&mut hits);
    // Ties on (tier, mtime) go by full path, so every walk gives one order (the
    // id is walk order, which differs between walker threads run to run).
    let mut folders = crate::tree::PathCache::new(false);
    let mut ranked: Vec<(u8, i64, String, u32)> = hits
        .into_iter()
        .map(|(tr, m, id)| {
            let mut p = String::new();
            folders.path_into(t, id, &mut p);
            (tr, m, p, id)
        })
        .collect();
    ranked.sort_unstable_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    ranked.truncate(LIMIT);
    ranked.into_iter().map(|h| (h.3, h.0)).collect()
}

/// The hit list's cut so far: the LIMIT-th best (tier, -mtime) once a trim
/// has run, and the length that triggers the next trim.
#[derive(Clone, Copy)]
struct Cut {
    key: Option<(u8, i64)>,
    next: usize,
}

impl Cut {
    fn new() -> Self {
        Cut { key: None, next: 64 * LIMIT }
    }
}

/// Keep the best LIMIT by (tier, -mtime) plus every hit tied with the
/// LIMIT-th (the path decides among those later). Returns that boundary.
fn trim_ties(hits: &mut Vec<(u8, i64, u32)>) -> Option<(u8, i64)> {
    if hits.len() <= LIMIT {
        return None;
    }
    hits.select_nth_unstable_by_key(LIMIT - 1, |h| (h.0, h.1));
    let b = (hits[LIMIT - 1].0, hits[LIMIT - 1].1);
    hits.retain(|h| (h.0, h.1) <= b);
    Some(b)
}

/// Bound the hit list: past `cut.next` hits, trim it (trim_ties). Hits tied
/// at the boundary stay, so the trigger doubles if ties alone fill it.
#[inline]
fn keep_best(hits: &mut Vec<(u8, i64, u32)>, cut: &mut Cut) {
    if hits.len() >= cut.next {
        if let Some(b) = trim_ties(hits) {
            cut.key = Some(b);
        }
        cut.next = (64 * LIMIT).max(2 * hits.len());
    }
}

/// The highest tier a hit with this -mtime could have and still make the
/// list; None when no tier could. At least LIMIT hits already have
/// (tier, -mtime) <= the boundary, so a hit strictly above it is never shown;
/// one equal to it is kept for the path tie-break.
#[inline]
fn max_tier(cut: Cut, m: i64, _id: u32) -> Option<u8> {
    match cut.key {
        None => Some(u8::MAX),
        Some((ct, cm)) if m <= cm => Some(ct),
        Some((ct, _)) => ct.checked_sub(1),
    }
}

/// Union of two ascending id lists, ascending, no repeats.
fn merge_sorted(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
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
    let mut path = String::new();
    for (id, tier) in query(&entries, q, &home) {
        path.clear();
        entries.path_into(id, &mut path);
        writeln!(o, "{seq}\t{}\t{}:{tier}\t{path}", entries.mtime(id), if entries.is_dir(id) { "directory" } else { "file" })?;
    }
    writeln!(o, "{seq}\tEND")?;
    o.flush()?;
    eprintln!("launcher-helper: query {q:?} in {} us", t0.elapsed().as_micros());
    Ok(generation)
}

pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    // Blocks of 256 KB and up (the index's buffers, the walk's folder map,
    // big hit lists) get their own mapping and go back to the kernel when
    // freed. glibc's default raises this bar after each big free, so every
    // reindex left those blocks in the walker threads' arenas and RSS crept
    // up walk after walk (48 -> 95 MB over 20 reindexes; flat with this).
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024) };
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
        let mut b = crate::tree::Builder::default();
        for (p, d) in paths {
            b.push(p, 0, *d);
        }
        b.finish()
    }

    fn found(t: &Table, q: &str) -> Vec<String> {
        query(t, q, "/h").into_iter().map(|(i, _)| t.path(i)).collect()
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

    /// The old "/" scan: lowercase every full path, in_order over all of it.
    fn slash_reference(t: &Table, q: &str) -> Vec<(u32, u8)> {
        let ts = terms(q);
        let finders: Vec<_> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
        let needle = ts.join(" ");
        let mut hits = Vec::new();
        t.each_path_lc(|id, p| {
            if t.is_dir(id) {
                p.push('/');
            }
            if in_order(p, &finders) {
                hits.push((tier(t.name_lc(id), p.trim_end_matches('/'), &needle, true, &mut String::new()), -t.mtime(id), id));
            }
        });
        hits.sort_by_key(|h: &(u8, i64, u32)| (h.0, h.1, t.path(h.2)));
        hits.truncate(LIMIT);
        hits.into_iter().map(|h| (h.2, h.0)).collect()
    }

    /// The old name scan: every entry, full tier, no early cut.
    fn name_reference(t: &Table, q: &str, home: &str) -> Vec<(u32, u8)> {
        let ts = terms(q);
        let finders: Vec<_> = ts.iter().map(|x| memchr::memmem::Finder::new(x.as_bytes())).collect();
        let needle = ts.join(" ");
        let last = ts.last().unwrap().as_str();
        let mut hits = Vec::new();
        for id in t.ids() {
            let name = t.name_lc(id);
            if in_order(name, &finders) {
                hits.push((name_tier(name, &needle, &mut String::new()), -t.mtime(id), id));
            } else if ts.len() > 1 && name.contains(last) {
                let path = t.path(id);
                let parent = path.strip_prefix(home).unwrap_or(&path);
                let parent = parent[..parent.len().saturating_sub(name.len())].to_lowercase();
                if in_order(&parent, &finders[..finders.len() - 1]) {
                    hits.push((FOLDER_WORDS + name_tier(name, last, &mut String::new()), -t.mtime(id), id));
                }
            }
        }
        hits.sort_by_key(|h: &(u8, i64, u32)| (h.0, h.1, t.path(h.2)));
        hits.truncate(LIMIT);
        hits.into_iter().map(|h| (h.2, h.0)).collect()
    }

    #[test]
    fn ties_do_not_depend_on_walk_order() {
        // The same entries walked in two orders (as two walker threads might
        // reach them), with thousands of equal (tier, mtime) hits.
        let mut rows = vec![("/h/A".to_string(), true), ("/h/B".to_string(), true)];
        for i in 0..3000 {
            rows.push((format!("/h/{}/menu{}.qml", if i % 2 == 0 { "A" } else { "B" }, i % 7), false));
            rows.push((format!("/h/{}/x{i}menu", if i % 3 == 0 { "A" } else { "B" }), false));
        }
        let build = |order: &[(String, bool)]| {
            let mut b = crate::tree::Builder::default();
            for (p, d) in order {
                b.push(p, 5, *d);
            }
            b.finish()
        };
        let mut rev = rows.clone();
        rev[2..].reverse();
        let (t1, t2) = (build(&rows), build(&rev));
        for q in ["menu", "menu qml", "a menu", "h/a/", "x1"] {
            assert_eq!(found(&t1, q), found(&t2, q), "query {q:?}");
        }
    }

    #[test]
    fn early_cut_keeps_the_same_best_rows() {
        // Far more hits than the 2,560 that trigger a cut, with tied mtimes.
        let mut b = crate::tree::Builder::default();
        let words = ["a", "ab", "a_b", "b-a.txt", "xa", "a.md", "rec", "a rec", "Ab", "ba_a"];
        for d in 0..60 {
            let dir = format!("/h/dir{}{}", d, words[d % words.len()]);
            b.push(&dir, (d % 7) as i64, true);
            for i in 0..120 {
                b.push(&format!("{dir}/{}{}", words[(i * 7 + d) % words.len()], i % 13), ((i * 31 + d) % 50) as i64, false);
            }
        }
        let t = b.finish();
        for q in ["a", "ab", "a b", "dir a", "dir1 rec", "b", "a.md", "x", "rec 1"] {
            assert_eq!(query(&t, q, "/h"), name_reference(&t, q, "/h"), "query {q:?}");
        }
    }

    #[test]
    fn slash_queries_with_early_cut_match_full_path_scan() {
        // Thousands of hits under one folder, so the cut kicks in.
        let mut b = crate::tree::Builder::default();
        b.push("/h/Work", 1, true);
        b.push("/h/Work/replays", 2, true);
        for d in 0..30 {
            let dir = format!("/h/Work/replays/run{d}");
            b.push(&dir, (d % 5) as i64, true);
            for i in 0..150 {
                let name = ["rec.json", "a.json", "re", "replay-x", "b"][(i + d) % 5];
                b.push(&format!("{dir}/{i}{name}"), ((i * 13 + d) % 40) as i64, false);
            }
        }
        let t = b.finish();
        for q in ["replays/", "work/re", "replays/run1", "work/replays/", "/", "s/r", "run1/1re", "plays/run2/"] {
            assert_eq!(query(&t, q, "/h"), slash_reference(&t, q), "query {q:?}");
        }
    }

    #[test]
    fn slash_queries_match_full_path_scan() {
        let mut b = crate::tree::Builder::default();
        let mut m = 0;
        for d in ["Work", "Work/Curtin", "Work/Curtin/rec", "Work/abab", "Work/abab/ab", "Videos", "Videos/Recordings", "Ünï", "Ünï/ΣΑΣ"] {
            m += 7;
            b.push(&format!("/h/{d}"), m % 5, true);
            for f in ["rec.sh", "a-b.txt", "ba", "curtin.md", "x/y", "ΣΑΣ.md"] {
                m += 3;
                b.push(&format!("/h/{d}/{f}"), m % 4, false);
            }
        }
        let t = b.finish();
        for q in ["work/curtin/", "curtin/", "videos/rec", "ab/ab", "b/a", "work/ab ab", "h/", "/", "rk/cu", "k/c rec", "σας/", "ünï/σ", "/rec", "o/r"] {
            assert_eq!(query(&t, q, "/h"), slash_reference(&t, q), "query {q:?}");
        }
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
