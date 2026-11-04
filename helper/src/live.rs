//! Keeps the walked index fresh between full walks, so a launcher open costs
//! the folders that changed instead of a walk of all of $HOME.
//!
//! Every walked folder gets an inotify watch, added before the walk reads the
//! folder (in the walk's entry filter), so no change between the read and the
//! watch is missed. A worker thread sleeps in poll(); when something changed
//! it drains the kernel queue into a per-folder summary (`Pending`), so the
//! queue never overflows on a busy disk. It applies the summary (`refresh`)
//! when a launcher open asks (`Live::kick`) or once changes have waited 30 s,
//! so queries never wait on it:
//!   - a name made, removed or renamed in a folder is stat'ed: an entry that
//!     was indexed and is still there as the same kind (an atomic save) just
//!     gets its new mtime; a name new to the index is checked against the
//!     walk's rules (hidden, .ignore/.fdignore, excludes) by listing just the
//!     new names; past 256 names the whole folder is listed and diffed;
//!   - gone entries (and everything under them) are dropped, new folders are
//!     watched and walked whole;
//!   - an entry only written to or touched gets its mtime read again;
//!   - the folder's own mtime is read again.
//! Whatever cannot be kept exact this way asks for a full walk: a queue
//! overflow, a changed ignore file, a walk root (or a folder above one) made,
//! moved or removed, a failed watch, or too much churn to hold (`Need::Walk`).

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::tree::Table;

const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_MODIFY
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR
    | libc::IN_DONT_FOLLOW;
const STRUCTURAL: u32 = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO;
/// Ignore files the walk reads: any change to one means a full walk.
const IGNORE_FILES: [&[u8]; 2] = [b".ignore", b".fdignore"];
/// Past this many names in one folder, list the folder instead.
const NAMES_CAP: usize = 256;
/// Past this many changed folders between refreshes, walk instead.
const DIRS_CAP: usize = 20_000;
/// Changes nobody asked for are applied after waiting this long, so a
/// launcher open finds little left to do and the worker stays mostly asleep.
const IDLE_APPLY: std::time::Duration = std::time::Duration::from_secs(30);

/// What happened in one watched folder since the last refresh.
#[derive(Default)]
struct DirEv {
    /// The folder's own metadata changed (or it was touched).
    me: bool,
    /// Entries were made, removed or renamed: list the folder again (all of
    /// it when too many names to keep, else just `moved`).
    relist: bool,
    /// Names made, removed or renamed (while not `relist`).
    moved: HashSet<Box<[u8]>>,
    /// Folder entries named in a make/remove/rename: replaced wholesale.
    replaced: HashSet<Box<[u8]>>,
    /// Entries only written to or touched: read their mtime again.
    names: HashSet<Box<[u8]>>,
}

#[derive(Default)]
struct Pending {
    dirs: HashMap<i32, DirEv>,
    /// Something could not be followed: the next refresh walks.
    walk: bool,
}

/// The inotify instance and what its reader thread has gathered.
pub struct Watcher {
    fd: i32,
    stop: i32,
    kick: i32,
    pending: Mutex<Pending>,
    /// A watch could not be added: changes there would go unseen.
    failed: AtomicBool,
    /// Walk roots ($HOME, ~/.config...): moved or removed means a full walk.
    roots: HashSet<i32>,
    /// Folders above the roots (or holding a missing root), watched only for
    /// ignore files and for the names that lead to a root.
    triggers: HashMap<i32, Vec<Box<[u8]>>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
            libc::close(self.stop);
            libc::close(self.kick);
        }
    }
}

impl Watcher {
    /// Watch `path` (a folder). Returns the watch id; a failure other than
    /// the folder being gone already marks the watcher failed.
    pub fn add(&self, path: &Path) -> Option<i32> {
        let c = CString::new(path.as_os_str().as_bytes()).ok()?;
        let wd = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK) };
        if wd < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            // Gone or replaced by a file since it was listed: its parent's
            // events cover that.
            if e != libc::ENOENT && e != libc::ENOTDIR {
                if !self.failed.swap(true, Ordering::SeqCst) {
                    eprintln!("launcher-helper: watch {path:?} failed (errno {e}); full walks from now on");
                }
            }
            return None;
        }
        Some(wd)
    }

    fn remove(&self, wd: i32) {
        unsafe { libc::inotify_rm_watch(self.fd, wd) };
    }

    /// Read every queued event into `p`.
    fn drain(&self, p: &mut Pending) {
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                return;
            }
            let mut at = 0usize;
            let n = n as usize;
            while at + 16 <= n {
                let wd = i32::from_ne_bytes(buf[at..at + 4].try_into().unwrap());
                let mask = u32::from_ne_bytes(buf[at + 4..at + 8].try_into().unwrap());
                let len = u32::from_ne_bytes(buf[at + 12..at + 16].try_into().unwrap()) as usize;
                let raw = &buf[at + 16..(at + 16 + len).min(n)];
                let name = &raw[..memchr::memchr(0, raw).unwrap_or(raw.len())];
                at += 16 + len;
                if !p.walk {
                    self.note(p, wd, mask, name);
                }
            }
        }
    }

    fn note(&self, p: &mut Pending, wd: i32, mask: u32, name: &[u8]) {
        if mask & (libc::IN_Q_OVERFLOW | libc::IN_UNMOUNT) != 0 {
            p.walk = true;
            return;
        }
        if mask & libc::IN_IGNORED != 0 {
            return;
        }
        if IGNORE_FILES.contains(&name) {
            p.walk = true;
            return;
        }
        if let Some(t) = self.triggers.get(&wd) {
            if name.is_empty() && mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                p.walk = true;
            } else if mask & STRUCTURAL != 0 && t.iter().any(|n| &**n == name) {
                // A root (or a folder on the way to one) made, removed or renamed.
                p.walk = true;
            }
            // A folder above the roots: nothing else there is indexed.
            if !self.roots.contains(&wd) {
                return;
            }
        }
        if name.is_empty() {
            if mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 && self.roots.contains(&wd) {
                p.walk = true;
                return;
            }
        }
        if !p.dirs.contains_key(&wd) && p.dirs.len() >= DIRS_CAP {
            p.walk = true;
            p.dirs = HashMap::new();
            return;
        }
        let d = p.dirs.entry(wd).or_default();
        if name.is_empty() {
            d.me = true;
        } else if mask & STRUCTURAL != 0 {
            if !d.relist {
                if d.moved.len() >= NAMES_CAP {
                    d.relist = true;
                    d.moved = HashSet::new();
                    d.names = HashSet::new();
                } else {
                    d.moved.insert(name.into());
                }
            }
            if mask & libc::IN_ISDIR != 0 && d.replaced.len() < NAMES_CAP {
                d.replaced.insert(name.into());
            } else if mask & libc::IN_ISDIR != 0 {
                // Too many to name: every folder in it is walked again.
                d.replaced.insert(Box::from(&b"\0*"[..]));
            }
        } else if !d.relist {
            if d.names.len() >= NAMES_CAP {
                d.relist = true;
                d.names = HashSet::new();
                d.moved = HashSet::new();
            } else {
                d.names.insert(name.into());
            }
        }
    }

    fn take(&self) -> Pending {
        let mut p = self.pending.lock().unwrap();
        self.drain(&mut p);
        std::mem::take(&mut *p)
    }
}

/// The index's handle on its worker: asks it to apply what changed, and stops
/// it (and so drops the watches) when the index is replaced or dropped.
pub struct Live {
    w: Arc<Watcher>,
}

impl Live {
    /// Apply what changed now (the launcher opened).
    pub fn kick(&self) {
        let one: u64 = 1;
        unsafe { libc::write(self.w.kick, (&one as *const u64).cast(), 8) };
    }
}

/// What the worker owns to apply changes: the watches and their folders.
pub struct Applier {
    w: Arc<Watcher>,
    /// Watch id -> folder (None: $HOME itself).
    wds: HashMap<i32, Option<u32>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        let one: u64 = 1;
        unsafe { libc::write(self.w.stop, (&one as *const u64).cast(), 8) };
    }
}

/// The walk roots (as files.rs walks them) and $HOME, for the setup.
pub struct Roots<'a> {
    pub home: &'a Path,
    /// Every extra root path, existing or not.
    pub extra: Vec<PathBuf>,
}

/// A watcher set up before a full walk: roots and the folders above them are
/// watched; the walk adds the rest through `Sink`.
pub struct Sink {
    pub w: Arc<Watcher>,
    /// Folder path -> watch id, filled by the walk's filter.
    pub seen: Mutex<HashMap<PathBuf, i32>>,
}

impl Sink {
    /// Watch a folder the walk is about to read.
    pub fn watch(&self, path: &Path) {
        if let Some(wd) = self.w.add(path) {
            self.seen.lock().unwrap().insert(path.to_path_buf(), wd);
        }
    }
}

pub fn setup(r: &Roots) -> Option<Arc<Sink>> {
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let stop = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    let kick = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if stop < 0 || kick < 0 {
        unsafe {
            libc::close(fd);
            libc::close(stop);
            libc::close(kick);
        }
        return None;
    }
    let mut w = Watcher { fd, stop, kick, pending: Mutex::new(Pending::default()), failed: AtomicBool::new(false), roots: HashSet::new(), triggers: HashMap::new() };
    let mut seen = HashMap::new();
    // Names under each folder above a root that lead to that root, and the
    // folders whose ignore files the walk reads (every ancestor of a root).
    let mut lead: HashMap<PathBuf, Vec<Box<[u8]>>> = HashMap::new();
    for root in std::iter::once(r.home.to_path_buf()).chain(r.extra.iter().cloned()) {
        let mut cur = root.as_path();
        while let Some(up) = cur.parent() {
            let names = lead.entry(up.to_path_buf()).or_default();
            if root != r.home {
                if let Some(n) = cur.file_name() {
                    names.push(n.as_bytes().into());
                }
            }
            cur = up;
        }
    }
    let mut roots = vec![r.home.to_path_buf()];
    roots.extend(r.extra.iter().filter(|p| p.is_dir()).cloned());
    for root in &roots {
        let wd = w.add(root)?;
        w.roots.insert(wd);
        seen.insert(root.clone(), wd);
    }
    for (dir, names) in lead {
        // A missing folder is covered by the names watched in its parent.
        if !dir.is_dir() {
            continue;
        }
        let Some(wd) = w.add(&dir) else { continue };
        w.triggers.entry(wd).or_default().extend(names);
    }
    if w.failed.load(Ordering::SeqCst) {
        return None;
    }
    Some(Arc::new(Sink { w: Arc::new(w), seen: Mutex::new(seen) }))
}

/// After the full walk: tie each watch to its folder's entry. None when the
/// watches cannot cover the index exactly.
pub fn finish(sink: Arc<Sink>, t: &Table, home: &Path) -> Option<Applier> {
    let sink = Arc::try_unwrap(sink).ok()?;
    let w = sink.w;
    if w.failed.load(Ordering::SeqCst) {
        return None;
    }
    let mut seen = sink.seen.into_inner().unwrap();
    let mut wds: HashMap<i32, Option<u32>> = HashMap::with_capacity(seen.len());
    let home_wd = seen.remove(home)?;
    wds.insert(home_wd, None);
    let mut path = String::new();
    for id in t.ids() {
        if !t.is_dir(id) {
            continue;
        }
        path.clear();
        t.path_into(id, &mut path);
        let Some(wd) = seen.remove(Path::new(&path)) else {
            // A folder the walk listed but could not watch (gone since).
            continue;
        };
        // Two folders on one inode (a bind mount): one watch cannot tell them apart.
        if wds.insert(wd, Some(id)).is_some() {
            return None;
        }
    }
    // Watched but not indexed (a name that is not UTF-8): drop the watch.
    for (_, wd) in seen {
        if !wds.contains_key(&wd) && !w.triggers.contains_key(&wd) {
            w.remove(wd);
        }
    }
    Some(Applier { w, wds })
}

/// Start the worker: it sleeps in poll(), folds bursts of events into the
/// summary, and calls `apply(applier, kicked)` when `Live::kick` asks (a
/// launcher open) or when changes have waited `IDLE_APPLY`. Queries never
/// wait on it; `apply` swaps its result into the index under a short write lock.
pub fn spawn(mut a: Applier, mut apply: impl FnMut(&mut Applier, bool) + Send + 'static) -> Option<Live> {
    let w = Arc::clone(&a.w);
    let kick = w.kick;
    let live = Live { w: Arc::clone(&w) };
    std::thread::Builder::new()
        .name("lh-watch".into())
        .spawn(move || {
            let mut since: Option<std::time::Instant> = None;
            loop {
                let timeout = since.map_or(-1, |t| IDLE_APPLY.saturating_sub(t.elapsed()).as_millis() as i32);
                let mut fds = [
                    libc::pollfd { fd: w.fd, events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: w.stop, events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: kick, events: libc::POLLIN, revents: 0 },
                ];
                let r = unsafe { libc::poll(fds.as_mut_ptr(), 3, timeout) };
                if r < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    break;
                }
                if fds[1].revents != 0 {
                    break;
                }
                if fds[0].revents != 0 {
                    // One wake-up per quarter second at most while files churn.
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let mut p = w.pending.lock().unwrap();
                    w.drain(&mut p);
                    if since.is_none() && (p.walk || !p.dirs.is_empty()) {
                        since = Some(std::time::Instant::now());
                    }
                }
                let kicked = fds[2].revents != 0;
                if kicked {
                    let mut v: u64 = 0;
                    unsafe { libc::read(kick, (&mut v as *mut u64).cast(), 8) };
                }
                if kicked || since.is_some_and(|t| t.elapsed() >= IDLE_APPLY) {
                    since = None;
                    apply(&mut a, kicked);
                }
            }
        })
        .ok()?;
    Some(live)
}

pub enum Need {
    Walk,
}

/// An entry as the walk records it: (name, mtime, is folder).
pub type Row = (String, i64, bool);

/// The walk rules, from files.rs: list one folder (depth 1, with every rule
/// the full walk applies there), and walk a new folder whole (root first,
/// parents before children, each folder watched before it is read).
pub trait Rules {
    /// `only`: just these names (the rest of the folder is not read past readdir).
    fn list(&self, dir: &Path, only: Option<&HashSet<Box<[u8]>>>) -> Option<Vec<Row>>;
    /// `f(depth, path, name, mtime, is folder, walk descends)`.
    fn walk(&self, dir: &Path, sink: &Arc<Sink>, f: &mut dyn FnMut(usize, &Path, &str, i64, bool, bool));
}

/// One entry of a newly walked folder, before it has an id.
struct NewRow {
    /// Index of its parent in the same walk's rows (None: the walked folder).
    up: Option<usize>,
    name: String,
    mtime: i64,
    dir: bool,
    /// Set for folders: their path, to tie the new watches to them.
    path: Option<PathBuf>,
}

/// Apply everything seen since the last refresh to the index. The table is
/// only read while planning (queries go on), disk reads happen with no lock,
/// and the changes go in under one short write lock.
pub fn refresh(table: &std::sync::RwLock<Table>, a: &mut Applier, home: &Path, rules: &dyn Rules) -> Result<usize, Need> {
    if a.w.failed.load(Ordering::SeqCst) {
        return Err(Need::Walk);
    }
    let p = a.w.take();
    if p.walk {
        return Err(Need::Walk);
    }
    // Watch id -> folder; merge (a re-added inode can map twice).
    let mut dirty: HashMap<Option<u32>, DirEv> = HashMap::new();
    for (wd, ev) in p.dirs {
        let Some(&key) = a.wds.get(&wd) else { continue };
        let d = dirty.entry(key).or_default();
        d.me |= ev.me;
        d.relist |= ev.relist;
        d.replaced.extend(ev.replaced);
        if d.relist {
            d.names.clear();
            d.moved.clear();
        } else {
            d.names.extend(ev.names);
            d.moved.extend(ev.moved);
        }
    }
    if dirty.is_empty() {
        return Ok(0);
    }
    // ---- plan, reading the table: each dirty folder's path and children.
    type Kids = HashMap<String, (u32, bool, i64)>;
    let mut kids: HashMap<Option<u32>, Kids> = HashMap::new();
    let mut paths: HashMap<Option<u32>, PathBuf> = HashMap::new();
    {
        let t = table.read().unwrap();
        let mut want = crate::tree::IdSet::new(&t);
        for (k, d) in &dirty {
            paths.insert(
                *k,
                match k {
                    None => home.to_path_buf(),
                    Some(id) => {
                        let mut s = String::new();
                        t.path_into(*id, &mut s);
                        PathBuf::from(s)
                    }
                },
            );
            if d.relist || !d.names.is_empty() || !d.moved.is_empty() {
                kids.insert(*k, HashMap::new());
                if let Some(id) = k {
                    want.insert(*id);
                }
            }
        }
        if !kids.is_empty() {
            let home_too = kids.contains_key(&None);
            for id in t.ids() {
                let k = match t.parent_key(id) {
                    Ok(Some(p)) if want.contains(p) => Some(p),
                    Ok(None) if home_too => None,
                    _ => continue,
                };
                if let Some(m) = kids.get_mut(&k) {
                    m.insert(t.name_orig_pub(id).to_string(), (id, t.is_dir(id), t.mtime(id)));
                }
            }
        }
    }
    // ---- read the disk, no lock held.
    let mut kills: Vec<u32> = Vec::new();
    let mut updates: Vec<(u32, i64)> = Vec::new();
    let mut adds: Vec<(Option<u32>, PathBuf, Row)> = Vec::new();
    let empty = HashMap::new();
    for (k, d) in &dirty {
        let path = &paths[k];
        if let Some(id) = k {
            if let Ok(m) = std::fs::symlink_metadata(path) {
                if m.is_dir() {
                    updates.push((*id, crate::files::mtime_of(&m)));
                }
            }
        }
        let have = kids.get(k).unwrap_or(&empty);
        // Diff listed rows against the index (all of the folder, or `only`).
        let diff = |rows: Vec<Row>, only: Option<&HashSet<Box<[u8]>>>, kills: &mut Vec<u32>, updates: &mut Vec<(u32, i64)>, adds: &mut Vec<(Option<u32>, PathBuf, Row)>| {
            let all = d.replaced.contains(&b"\0*"[..]);
            let on_disk: HashSet<&str> = rows.iter().map(|r| r.0.as_str()).collect();
            for (name, &(id, _, _)) in have {
                if !on_disk.contains(name.as_str()) && only.is_none_or(|o| o.contains(name.as_bytes())) {
                    kills.push(id);
                }
            }
            for row in rows {
                match have.get(&row.0) {
                    Some(&(id, dir, m)) if dir == row.2 && !(row.2 && (all || d.replaced.contains(row.0.as_bytes()))) => {
                        if m != row.1 {
                            updates.push((id, row.1));
                        }
                    }
                    found => {
                        if let Some(&(id, _, _)) = found {
                            kills.push(id);
                        }
                        adds.push((*k, path.join(&row.0), row));
                    }
                }
            }
        };
        if d.relist {
            // Gone or unreadable now: its parent's events say what happened.
            let Some(rows) = rules.list(path, None) else { continue };
            diff(rows, None, &mut kills, &mut updates, &mut adds);
            continue;
        }
        // Names made, removed or renamed. An entry that was indexed and is
        // still there as the same kind passes the same rules (they depend on
        // its path and kind only), so a stat settles it: that is an atomic
        // save (write a temp file, rename it over). Only names new to the
        // index need the folder's rules, from a listing of just those names.
        let mut unknown: HashSet<Box<[u8]>> = HashSet::new();
        for name in &d.moved {
            let Ok(s) = std::str::from_utf8(name) else { continue };
            let st = std::fs::symlink_metadata(path.join(s));
            match (have.get(s), st) {
                (None, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                (Some(&(id, _, _)), Err(e)) if e.kind() == std::io::ErrorKind::NotFound => kills.push(id),
                (Some(&(id, dir, m)), Ok(st)) if st.is_dir() == dir => {
                    if dir && d.replaced.contains(name) {
                        // A folder moved or made here under the same name: walk it again.
                        kills.push(id);
                        adds.push((*k, path.join(s), (s.to_string(), 0, true)));
                    } else if crate::files::mtime_of(&st) != m {
                        updates.push((id, crate::files::mtime_of(&st)));
                    }
                }
                _ => {
                    unknown.insert(name.clone());
                }
            }
        }
        if !unknown.is_empty() {
            let Some(rows) = rules.list(path, Some(&unknown)) else { continue };
            diff(rows, Some(&unknown), &mut kills, &mut updates, &mut adds);
        }
        for name in &d.names {
            if d.moved.contains(name) {
                continue;
            }
            let Ok(name) = std::str::from_utf8(name) else { continue };
            let Some(&(id, dir, _)) = have.get(name) else { continue };
            if let Ok(m) = std::fs::symlink_metadata(path.join(name)) {
                // A kind change comes with a make/remove event (handled above).
                if m.is_dir() == dir {
                    updates.push((id, crate::files::mtime_of(&m)));
                }
            }
        }
    }
    // New folders: watch, then walk, still with no lock (rows kept by index).
    let sink = Arc::new(Sink { w: Arc::clone(&a.w), seen: Mutex::new(HashMap::new()) });
    let mut walked: Vec<(usize, Vec<NewRow>)> = Vec::new();
    for (i, (_, path, row)) in adds.iter().enumerate() {
        if !row.2 {
            continue;
        }
        sink.watch(path);
        let mut rows: Vec<NewRow> = Vec::new();
        let mut stack: Vec<(PathBuf, usize)> = Vec::new();
        rules.walk(path, &sink, &mut |depth, p, name, m, dir, folder| {
            let up = if depth == 0 {
                None
            } else {
                // Parents come before children: cut the stack back to this
                // entry's parent (absent: under a skipped folder, so skipped).
                let parent = p.parent();
                match stack.iter().rposition(|(sp, _)| Some(sp.as_path()) == parent) {
                    Some(j) => {
                        stack.truncate(j + 1);
                        Some(stack[j].1)
                    }
                    None => return,
                }
            };
            if depth > 0 && up.is_none() {
                return;
            }
            rows.push(NewRow { up, name: name.to_string(), mtime: m, dir, path: folder.then(|| p.to_path_buf()) });
            if folder {
                stack.push((p.to_path_buf(), rows.len() - 1));
            }
        });
        walked.push((i, rows));
    }
    let changed = kills.len() + updates.len() + adds.len();
    // ---- apply, under the write lock.
    // A folder moved here keeps its inode, so the walk above got back the
    // watch it already had: that watch now belongs to the new entry and must
    // not be removed with the old one.
    let seen = std::mem::take(&mut *sink.seen.lock().unwrap());
    let reused: HashSet<i32> = seen.values().copied().collect();
    let mut t = table.write().unwrap();
    if !kills.is_empty() {
        let dead_dirs = kill_subtrees(&mut t, &kills);
        if !dead_dirs.is_empty() {
            let w = &a.w;
            a.wds.retain(|&wd, k| {
                let gone = k.is_some_and(|id| dead_dirs.contains(&id));
                if gone && !reused.contains(&wd) {
                    w.remove(wd);
                }
                !gone
            });
        }
    }
    for (id, m) in updates {
        if t.alive(id) {
            t.set_mtime(id, m);
        }
    }
    let mut folder_ids: HashMap<PathBuf, u32> = HashMap::new();
    let mut walked = walked.into_iter().peekable();
    for (i, (k, _, row)) in adds.iter().enumerate() {
        if k.is_some_and(|id| !t.alive(id)) {
            while walked.next_if(|w| w.0 == i).is_some() {}
            continue;
        }
        if !row.2 {
            t.add(*k, &row.0, row.1, false).ok_or(Need::Walk)?;
            continue;
        }
        let Some((_, rows)) = walked.next_if(|w| w.0 == i) else { continue };
        let mut ids: Vec<u32> = Vec::with_capacity(rows.len());
        for r in rows {
            let parent = match r.up {
                None => *k,
                Some(j) => Some(ids[j]),
            };
            let id = t.add(parent, &r.name, r.mtime, r.dir).ok_or(Need::Walk)?;
            ids.push(id);
            if let Some(p) = r.path {
                folder_ids.insert(p, id);
            }
        }
    }
    drop(t);
    // Tie the new watches to the new folders.
    for (p, wd) in seen {
        match folder_ids.get(&p) {
            Some(&id) => {
                if let Some(Some(old)) = a.wds.insert(wd, Some(id)) {
                    if old != id && table.read().unwrap().alive(old) {
                        // One inode under two indexed paths.
                        return Err(Need::Walk);
                    }
                }
            }
            None => a.w.remove(wd),
        }
    }
    if a.w.failed.load(Ordering::SeqCst) {
        return Err(Need::Walk);
    }
    Ok(changed)
}

/// Mark `roots` and every entry below them dead. Returns the dead folders.
fn kill_subtrees(t: &mut Table, roots: &[u32]) -> HashSet<u32> {
    let mut dead_dirs: HashSet<u32> = roots.iter().copied().filter(|&id| t.is_dir(id)).collect();
    if !dead_dirs.is_empty() {
        // Passes over the index until no folder joins: a child usually comes
        // after its parent, so one or two passes do it.
        let mut dead = crate::tree::IdSet::new(t);
        for &d in &dead_dirs {
            dead.insert(d);
        }
        let mut below = Vec::new();
        loop {
            let mut grew = false;
            for id in t.ids() {
                if dead.contains(id) {
                    continue;
                }
                if let Ok(Some(p)) = t.parent_key(id) {
                    if dead.contains(p) {
                        dead.insert(id);
                        below.push(id);
                        if t.is_dir(id) {
                            dead_dirs.insert(id);
                            grew = true;
                        }
                    }
                }
            }
            if !grew {
                break;
            }
        }
        for id in below {
            t.kill(id);
        }
    }
    for &id in roots {
        t.kill(id);
    }
    dead_dirs
}
