//! The walked file index, stored as a tree: each entry keeps its own name and
//! a link to its parent folder, so the text of a folder's path is stored once
//! instead of once per file below it. Full paths are built only for the rows a
//! reply prints and for "/" queries.
//!
//! An entry costs one 16-byte `Node` plus its name text (lowercase, and the
//! original only when it differs). 900k entries take ~30 MB instead of ~135 MB
//! as full paths.
//!
//! The parallel walk builds one `Part` per walker thread, with no channel and
//! no per-path `String`; an entry's id is (part << LOCAL_BITS) | its place in
//! the part, so ids sort the same way a single list in walk order would.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

/// Node.parent flags.
const DIR: u32 = 1 << 31;
/// The low bits index Table.prefixes (the text before a walk root's name)
/// instead of naming a parent entry.
const PREFIX: u32 = 1 << 30;
const VALUE: u32 = PREFIX - 1;
const LOCAL_BITS: u32 = 26;
const LOCAL: u32 = (1 << LOCAL_BITS) - 1;
const MAX_PARTS: usize = 1 << (30 - LOCAL_BITS);
/// Node.orig when the original name equals the lowercase one.
const SAME: u32 = u32::MAX;
/// Node.mtime when the real value does not fit u32 (Part.big holds it).
const BIG: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    /// DIR | PREFIX | parent id (or prefix index).
    parent: u32,
    /// Start of the lowercase name in Part.names; it ends at the next node's
    /// start minus the '\0' separator.
    name: u32,
    /// Start of the original-case name in Part.origs ('\0'-terminated), or SAME.
    orig: u32,
    mtime: u32,
}

#[derive(Default)]
pub struct Part {
    nodes: Vec<Node>,
    /// Lowercase names (str::to_lowercase), each followed by '\0'. One buffer,
    /// so a query term is found with one SIMD scan instead of a call per entry.
    names: String,
    origs: String,
    /// (local index, mtime) for the rare mtime beyond u32, in index order.
    big: Vec<(u32, i64)>,
    /// Bit per local index: removed by a live update (kept-fresh index).
    /// Empty until the first removal.
    dead: Vec<u64>,
}

impl Part {
    fn push(&mut self, parent: u32, name: &str, mtime: i64, dir: bool) -> u32 {
        let local = self.nodes.len() as u32;
        let lc = name.to_lowercase();
        let orig = if lc == name {
            SAME
        } else {
            let at = self.origs.len() as u32;
            self.origs.push_str(name);
            self.origs.push('\0');
            at
        };
        let m = if (0..BIG as i64).contains(&mtime) {
            mtime as u32
        } else {
            self.big.push((local, mtime));
            BIG
        };
        self.nodes.push(Node { parent: parent | if dir { DIR } else { 0 }, name: self.names.len() as u32, orig, mtime: m });
        self.names.push_str(&lc);
        self.names.push('\0');
        local
    }

    #[inline]
    fn is_dead(&self, local: usize) -> bool {
        self.dead.get(local / 64).is_some_and(|w| w >> (local % 64) & 1 != 0)
    }

    fn shrink(&mut self) {
        self.nodes.shrink_to_fit();
        self.names.shrink_to_fit();
        self.origs.shrink_to_fit();
        self.big.shrink_to_fit();
    }

    fn name_end(&self, local: usize) -> usize {
        self.nodes.get(local + 1).map(|n| n.name as usize).unwrap_or(self.names.len()) - 1
    }

    /// Lowercase names of every entry whose name holds `needle`, as local
    /// indexes in order, appended to `out`.
    fn containing(&self, needle: &memchr::memmem::Finder, out: &mut Vec<u32>) {
        let hay = self.names.as_bytes();
        let n = self.nodes.len();
        let len = needle.needle().len();
        let (mut pos, mut i) = (0, 0);
        while let Some(k) = needle.find(&hay[pos..]) {
            let at = pos + k;
            // Move to the entry whose name holds `at` (hits only go forward).
            while i + 1 < n && self.nodes[i + 1].name as usize <= at {
                i += 1;
            }
            let end = self.name_end(i);
            if at + len <= end {
                if !self.is_dead(i) {
                    out.push(i as u32);
                }
                // One hit per entry: carry on from the next name.
                pos = end + 1;
            } else {
                // Ran over the '\0' into the next name (only a needle holding '\0').
                pos = at + 1;
            }
            if pos >= hay.len() {
                break;
            }
        }
    }
}

#[derive(Default)]
pub struct Table {
    parts: Vec<Part>,
    /// Text before a walk root's name ("/home/thomas/" for ~/.config).
    prefixes: Vec<String>,
    /// The part live updates append to (made on first use).
    delta: Option<usize>,
    dead_count: usize,
}

#[inline]
fn split(id: u32) -> (usize, usize) {
    ((id >> LOCAL_BITS) as usize, (id & LOCAL) as usize)
}

impl Table {
    pub fn len(&self) -> usize {
        self.parts.iter().map(|p| p.nodes.len()).sum::<usize>() - self.dead_count
    }

    /// Bytes held by the index (capacity, not length).
    pub fn bytes(&self) -> usize {
        self.parts.iter().map(|p| p.nodes.capacity() * 16 + p.names.capacity() + p.origs.capacity() + p.big.capacity() * 16 + p.dead.capacity() * 8).sum::<usize>()
            + self.prefixes.iter().map(|s| s.capacity()).sum::<usize>()
    }

    /// Every live entry id in index order.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.parts.iter().enumerate().flat_map(|(p, part)| {
            (0..part.nodes.len() as u32).filter(move |&l| !part.is_dead(l as usize)).map(move |l| (p as u32) << LOCAL_BITS | l)
        })
    }

    /// Entries removed or added by live updates since the walk (the garbage a
    /// full walk would reclaim).
    pub fn churn(&self) -> usize {
        self.dead_count + self.parts.get(self.delta.unwrap_or(usize::MAX)).map_or(0, |p| p.nodes.len())
    }

    pub fn alive(&self, id: u32) -> bool {
        let (p, l) = split(id);
        self.parts.get(p).is_some_and(|part| l < part.nodes.len() && !part.is_dead(l))
    }

    /// Change an entry's mtime in place.
    pub fn set_mtime(&mut self, id: u32, mtime: i64) {
        let (p, l) = split(id);
        let part = &mut self.parts[p];
        let at = part.big.partition_point(|b| (b.0 as usize) < l);
        let has_big = part.big.get(at).is_some_and(|b| b.0 as usize == l);
        if (0..BIG as i64).contains(&mtime) {
            if has_big {
                part.big.remove(at);
            }
            part.nodes[l].mtime = mtime as u32;
        } else {
            if has_big {
                part.big[at].1 = mtime;
            } else {
                part.big.insert(at, (l as u32, mtime));
            }
            part.nodes[l].mtime = BIG;
        }
    }

    /// Mark one entry removed (its subtree is the caller's job).
    pub fn kill(&mut self, id: u32) {
        let (p, l) = split(id);
        let part = &mut self.parts[p];
        if part.dead.len() <= l / 64 {
            part.dead.resize(part.nodes.len().div_ceil(64).max(l / 64 + 1), 0);
        }
        if part.dead[l / 64] >> (l % 64) & 1 == 0 {
            part.dead[l / 64] |= 1 << (l % 64);
            self.dead_count += 1;
        }
    }

    /// Add an entry under folder `parent` (None: directly under $HOME, the
    /// walk's first prefix). Returns its id, or None when ids run out.
    pub fn add(&mut self, parent: Option<u32>, name: &str, mtime: i64, dir: bool) -> Option<u32> {
        let p = match self.delta {
            Some(p) => p,
            None => {
                if self.parts.len() >= MAX_PARTS {
                    return None;
                }
                self.parts.push(Part::default());
                self.delta = Some(self.parts.len() - 1);
                self.parts.len() - 1
            }
        };
        if self.parts[p].nodes.len() as u32 >= LOCAL {
            return None;
        }
        let local = self.parts[p].push(parent.unwrap_or(PREFIX), name, mtime, dir);
        Some((p as u32) << LOCAL_BITS | local)
    }

    /// The parent folder id (None for $HOME, the first prefix) of a live
    /// entry, or Err for the other walk roots (~/.config...).
    pub fn parent_key(&self, id: u32) -> Result<Option<u32>, ()> {
        match self.parent(id) {
            Ok(p) => Ok(Some(p)),
            Err(0) => Ok(None),
            Err(_) => Err(()),
        }
    }

    #[inline]
    fn node(&self, id: u32) -> &Node {
        let (p, l) = split(id);
        &self.parts[p].nodes[l]
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.node(id).parent & DIR != 0
    }

    pub fn mtime(&self, id: u32) -> i64 {
        let (p, l) = split(id);
        let n = &self.parts[p].nodes[l];
        if n.mtime != BIG {
            return n.mtime as i64;
        }
        let big = &self.parts[p].big;
        big[big.partition_point(|b| (b.0 as usize) < l)].1
    }

    pub fn name_lc(&self, id: u32) -> &str {
        let (p, l) = split(id);
        let part = &self.parts[p];
        &part.names[part.nodes[l].name as usize..part.name_end(l)]
    }

    fn name_orig(&self, id: u32) -> &str {
        let (p, l) = split(id);
        let part = &self.parts[p];
        match part.nodes[l].orig {
            SAME => &part.names[part.nodes[l].name as usize..part.name_end(l)],
            at => {
                let s = &part.origs[at as usize..];
                &s[..memchr::memchr(0, s.as_bytes()).unwrap_or(s.len())]
            }
        }
    }

    /// The parent entry, or None when the parent is a prefix.
    fn parent(&self, id: u32) -> Result<u32, usize> {
        let p = self.node(id).parent;
        if p & PREFIX != 0 {
            Err((p & VALUE) as usize)
        } else {
            Ok(p & VALUE)
        }
    }

    /// The entry's full path (as the walk saw it) appended to `out`.
    pub fn path_into(&self, id: u32, out: &mut String) {
        let mut chain = [0u32; 64];
        let mut n = 0;
        let mut cur = id;
        let prefix = loop {
            if n == chain.len() {
                // Deeper than 64: build the parent the slow way.
                self.path_into(cur, out);
                out.push('/');
                break None;
            }
            chain[n] = cur;
            n += 1;
            match self.parent(cur) {
                Ok(p) => cur = p,
                Err(k) => break Some(k),
            }
        };
        if let Some(k) = prefix {
            out.push_str(&self.prefixes[k]);
        }
        for (j, &c) in chain[..n].iter().rev().enumerate() {
            if j > 0 {
                out.push('/');
            }
            out.push_str(self.name_orig(c));
        }
    }

    #[cfg(test)]
    pub fn path(&self, id: u32) -> String {
        let mut s = String::new();
        self.path_into(id, &mut s);
        s
    }

    /// Ids of entries whose lowercase name holds `needle`, in index order.
    pub fn containing(&self, needle: &memchr::memmem::Finder, out: &mut Vec<u32>) {
        let mut local = Vec::new();
        for (p, part) in self.parts.iter().enumerate() {
            local.clear();
            part.containing(needle, &mut local);
            out.extend(local.iter().map(|&l| (p as u32) << LOCAL_BITS | l));
        }
    }

    /// For "/" queries: calls `f(id, path_lc)` for every entry in order, with
    /// the lowercase full path (char-wise, as lowercase_into).
    #[cfg(test)]
    pub fn each_path_lc(&self, mut f: impl FnMut(u32, &mut String)) {
        let mut cache = PathCache::new(true);
        let mut buf = String::new();
        for id in self.ids() {
            cache.path_into(self, id, &mut buf);
            f(id, &mut buf);
        }
    }

    /// For "/" queries: calls `f(id, head, key, sep)` for every entry in
    /// order. The entry's lowercase path is head + (sep ? "/" : "") + its
    /// name, char-wise lowercased; `key` names the head (same key, same
    /// head), so per-folder work can be memoised.
    pub fn each_head_lc(&self, mut f: impl FnMut(u32, &str, u64, bool)) {
        let mut cache = PathCache::new(true);
        let mut pre = String::new();
        let mut pre_k = usize::MAX;
        for id in self.ids() {
            match self.parent(id) {
                Ok(p) => f(id, cache.folder(self, p), p as u64, true),
                Err(k) => {
                    if k != pre_k {
                        pre.clear();
                        crate::files::lowercase_append(&self.prefixes[k], &mut pre);
                        pre_k = k;
                    }
                    f(id, &pre, 1 << 40 | k as u64, false)
                }
            }
        }
    }

    pub fn name_orig_pub(&self, id: u32) -> &str {
        self.name_orig(id)
    }
}

/// A set of entry ids as one bit per entry: O(1) membership for passes over
/// the whole index (no hashing per entry).
pub struct IdSet {
    bits: Vec<Vec<u64>>,
}

impl IdSet {
    pub fn new(t: &Table) -> Self {
        IdSet { bits: t.parts.iter().map(|p| vec![0; p.nodes.len().div_ceil(64)]).collect() }
    }
    pub fn insert(&mut self, id: u32) {
        let (p, l) = split(id);
        self.bits[p][l / 64] |= 1 << (l % 64);
    }
    #[inline]
    pub fn contains(&self, id: u32) -> bool {
        let (p, l) = split(id);
        self.bits.get(p).and_then(|b| b.get(l / 64)).is_some_and(|w| w >> (l % 64) & 1 != 0)
    }
}

/// The paths of recently seen folders (direct-mapped, 256 slots), so building
/// many entries' paths walks few parent chains: the walk visits a folder's
/// files close together, between its subfolders' entries. Lives for one query.
pub struct PathCache {
    lower: bool,
    slots: Vec<(u32, String)>,
}

impl PathCache {
    const SLOTS: usize = 256;

    /// `lower`: paths come out char-wise lowercase (as lowercase_into).
    pub fn new(lower: bool) -> Self {
        PathCache { lower, slots: (0..Self::SLOTS).map(|_| (u32::MAX, String::new())).collect() }
    }

    fn append(&self, s: &str, out: &mut String) {
        if self.lower {
            crate::files::lowercase_append(s, out);
        } else {
            out.push_str(s);
        }
    }

    /// Full path of folder entry `p`.
    fn folder(&mut self, t: &Table, p: u32) -> &str {
        let s = (p.wrapping_mul(0x9E37_79B1) >> 24) as usize % Self::SLOTS;
        if self.slots[s].0 != p {
            let mut text = std::mem::take(&mut self.slots[s].1);
            self.slots[s].0 = u32::MAX;
            text.clear();
            match t.parent(p) {
                Ok(up) => {
                    let up = self.folder(t, up);
                    text.push_str(up);
                    text.push('/');
                }
                Err(k) => self.append(&t.prefixes[k], &mut text),
            }
            self.append(t.name_orig(p), &mut text);
            self.slots[s] = (p, text);
        }
        &self.slots[s].1
    }

    /// The entry's full path, replacing `out`'s contents.
    pub fn path_into(&mut self, t: &Table, id: u32, out: &mut String) {
        out.clear();
        match t.parent(id) {
            Ok(p) => {
                out.push_str(self.folder(t, p));
                out.push('/');
            }
            Err(k) => self.append(&t.prefixes[k], out),
        }
        self.append(t.name_orig(id), out);
    }
}

// ------------------------------------------------------------------ building

/// FxHash: the folder map's keys are paths, hashed once per walked entry.
#[derive(Default)]
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x51_7c_c1_b7_27_22_0a_95;
        let mut h = self.0;
        let mut c = bytes.chunks_exact(8);
        for w in &mut c {
            h = (h.rotate_left(5) ^ u64::from_le_bytes(w.try_into().unwrap())).wrapping_mul(K);
        }
        for &b in c.remainder() {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(K);
        }
        self.0 = h;
    }
}

type Map = HashMap<Box<[u8]>, u32, BuildHasherDefault<Fx>>;
const SHARDS: usize = 32;

/// Folder path -> its id, for linking children to parents while the walk runs.
/// Lives only for one walk.
struct Folders {
    shards: Vec<Mutex<Map>>,
}

impl Folders {
    fn new() -> Self {
        Folders { shards: (0..SHARDS).map(|_| Mutex::new(Map::default())).collect() }
    }
    fn shard(&self, key: &[u8]) -> &Mutex<Map> {
        let mut h = Fx::default();
        h.write(key);
        &self.shards[(h.0 >> 59) as usize % SHARDS]
    }
    fn insert(&self, key: &[u8], id: u32) {
        self.shard(key).lock().unwrap().insert(key.into(), id);
    }
    fn get(&self, key: &[u8]) -> Option<u32> {
        self.shard(key).lock().unwrap().get(key).copied()
    }
}

/// Builds a one-part table from paths given parent-first (tests, snapshots).
#[derive(Default)]
pub struct Builder {
    part: Part,
    prefixes: Vec<String>,
    prefix_ids: HashMap<String, u32>,
    folders: HashMap<String, u32>,
}

impl Builder {
    pub fn push(&mut self, path: &str, mtime: i64, dir: bool) {
        let cut = path.rfind('/');
        let parent = cut.and_then(|i| self.folders.get(&path[..i]).copied());
        let (parent, name) = match (parent, cut) {
            (Some(p), Some(i)) => (p, &path[i + 1..]),
            _ => {
                let (pre, name) = cut.map(|i| (&path[..=i], &path[i + 1..])).unwrap_or(("", path));
                let n = self.prefixes.len() as u32;
                let k = *self.prefix_ids.entry(pre.to_string()).or_insert(n);
                if k == n {
                    self.prefixes.push(pre.to_string());
                }
                (PREFIX | k, name)
            }
        };
        let id = self.part.push(parent, name, mtime, dir);
        if dir {
            self.folders.insert(path.to_string(), id);
        }
    }
    pub fn finish(mut self) -> Table {
        self.part.shrink();
        Table { parts: vec![self.part], prefixes: self.prefixes, ..Default::default() }
    }
}

/// Snapshot of a walk for tests: lines "<mtime>\t<0|1>\t<path>" in walk order.
pub fn load_snapshot(file: &str) -> std::io::Result<Table> {
    let text = std::fs::read_to_string(file)?;
    let mut b = Builder::default();
    for line in text.lines() {
        let mut f = line.splitn(3, '\t');
        let (Some(m), Some(d), Some(p)) = (f.next(), f.next(), f.next()) else { continue };
        b.push(p, m.parse().unwrap_or(0), d == "1");
    }
    Ok(b.finish())
}

struct Shared<'a> {
    folders: &'a Folders,
    prefixes: &'a Mutex<Vec<String>>,
    done: &'a Mutex<Vec<Option<Part>>>,
    home: &'a Path,
}

struct Visitor<'a> {
    no: u32,
    part: Part,
    s: &'a Shared<'a>,
}

impl Drop for Visitor<'_> {
    fn drop(&mut self) {
        let mut part = std::mem::take(&mut self.part);
        part.shrink();
        self.s.done.lock().unwrap()[self.no as usize] = Some(part);
    }
}

impl ignore::ParallelVisitor for Visitor<'_> {
    fn visit(&mut self, res: Result<ignore::DirEntry, ignore::Error>) -> ignore::WalkState {
        use ignore::WalkState::Continue;
        let Ok(e) = res else { return Continue };
        // $HOME itself is not a result; the extra roots (~/.config...) are.
        if e.depth() == 0 && e.path() == self.s.home {
            return Continue;
        }
        let Some(path) = e.path().to_str() else { return Continue };
        let path = path.trim_end_matches('/');
        let (parent, name) = if e.depth() == 0 {
            let (pre, name) = path.rfind('/').map(|i| (&path[..=i], &path[i + 1..])).unwrap_or(("", path));
            let mut pres = self.s.prefixes.lock().unwrap();
            pres.push(pre.to_string());
            (PREFIX | (pres.len() - 1) as u32, name)
        } else {
            // The walker reaches a folder's entries only after visiting the
            // folder, so its id is already in the map.
            let Some(up) = e.path().parent().and_then(|p| p.to_str()) else { return Continue };
            let Some(p) = self.s.folders.get(up.as_bytes()) else { return Continue };
            let Some(name) = e.file_name().to_str() else { return Continue };
            (p, name)
        };
        let (mtime, dir) = match e.metadata() {
            Ok(m) => (
                m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0),
                m.is_dir(),
            ),
            Err(_) => (0, false),
        };
        let local = self.part.push(parent, name, mtime, dir);
        if local > LOCAL {
            // Past what an id can address: stop growing (never at 900k entries).
            self.part.nodes.pop();
            return ignore::WalkState::Quit;
        }
        if e.file_type().is_some_and(|t| t.is_dir()) {
            self.s.folders.insert(e.path().as_os_str().as_encoded_bytes(), self.no << LOCAL_BITS | local);
        }
        Continue
    }
}

struct Spawner<'a> {
    next: u32,
    s: &'a Shared<'a>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for Spawner<'s> {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        let no = self.next;
        self.next += 1;
        assert!((no as usize) < MAX_PARTS, "too many walker threads");
        self.s.done.lock().unwrap().push(None);
        Box::new(Visitor { no, part: Part::default(), s: self.s })
    }
}

/// Run a configured parallel walk of `home` (and the extra roots added to the
/// builder) straight into per-thread parts.
pub fn walk_into_table(walker: ignore::WalkParallel, home: &Path) -> Table {
    let folders = Folders::new();
    let prefixes = Mutex::new(Vec::new());
    let done = Mutex::new(Vec::new());
    // $HOME's children hang off a prefix: "$HOME/" (or "$HOME" when it ends in "/").
    if let Some(h) = home.to_str() {
        let pre = if h.ends_with('/') { h.to_string() } else { format!("{h}/") };
        prefixes.lock().unwrap().push(pre);
        folders.insert(h.as_bytes(), PREFIX);
        // A child's parent() drops a trailing "/", so key that form too.
        folders.insert(h.trim_end_matches('/').as_bytes(), PREFIX);
    }
    let shared = Shared { folders: &folders, prefixes: &prefixes, done: &done, home };
    walker.visit(&mut Spawner { next: 0, s: &shared });
    drop(folders);
    let mut prefixes = prefixes.into_inner().unwrap();
    prefixes.shrink_to_fit();
    let parts = done.into_inner().unwrap().into_iter().map(Option::unwrap_or_default).collect();
    Table { parts, prefixes, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(paths: &[(&str, i64, bool)]) -> Table {
        let mut b = Builder::default();
        for &(p, m, d) in paths {
            b.push(p, m, d);
        }
        b.finish()
    }

    #[test]
    fn paths_round_trip() {
        let rows = [
            ("/h/Work", 5, true),
            ("/h/Work/Curtin", 6, true),
            ("/h/Work/Curtin/Ünï ΣΑΣ.md", 7, false),
            ("/h/Work/x.txt", 1 << 40, false),
            ("/h/.config", 0, true),
            ("/h/.config/hypr", 3, true),
            ("/elsewhere/a", 2, false),
        ];
        let t = build(&rows);
        assert_eq!(t.len(), rows.len());
        let ids: Vec<u32> = t.ids().collect();
        for (id, (p, m, d)) in ids.iter().zip(rows) {
            assert_eq!(t.path(*id), p);
            assert_eq!(t.mtime(*id), m);
            assert_eq!(t.is_dir(*id), d);
            let name = &p[p.rfind('/').unwrap() + 1..];
            assert_eq!(t.name_lc(*id), name.to_lowercase());
        }
        // Path text is shared: "/h/Work/Curtin" is stored once, not per child.
        assert!(t.parts[0].names.len() < rows.iter().map(|r| r.0.len()).sum::<usize>() / 2);
    }

    #[test]
    fn lowercase_paths_match_lowercase_into() {
        let t = build(&[("/h/A", 0, true), ("/h/A/B", 0, true), ("/h/A/B/ΣΑΣ", 0, false), ("/h/A/c", 0, false), ("/h/D", 0, false)]);
        let mut got = Vec::new();
        t.each_path_lc(|id, p| got.push((id, p.clone())));
        for (id, p) in got {
            let mut want = String::new();
            crate::files::lowercase_into(&t.path(id), &mut want);
            assert_eq!(p, want);
        }
    }

    #[test]
    fn path_cache_matches_chain_walk() {
        // Enough folders that cache slots collide and get evicted.
        let mut b = Builder::default();
        let mut paths = Vec::new();
        for i in 0..40 {
            let d = format!("/h/D{i}");
            b.push(&d, 0, true);
            paths.push(d.clone());
            for j in 0..30 {
                let s = format!("{d}/Sub{j}");
                b.push(&s, 0, true);
                b.push(&format!("{s}/F.txt"), 0, false);
                b.push(&format!("{d}/f{j}"), 0, false);
                paths.extend([s.clone(), format!("{s}/F.txt"), format!("{d}/f{j}")]);
            }
        }
        let t = b.finish();
        let mut c = PathCache::new(false);
        let mut s = String::new();
        let ids: Vec<u32> = t.ids().collect();
        for (k, &id) in ids.iter().enumerate().rev().chain(ids.iter().enumerate()) {
            c.path_into(&t, id, &mut s);
            assert_eq!(s, paths[k]);
            assert_eq!(s, t.path(id));
        }
    }

    #[test]
    fn containing_stays_inside_one_name() {
        let t = build(&[("/h/ab", 0, false), ("/h/cd", 0, false), ("/h/xabx", 0, false), ("/h/abab", 0, false)]);
        let f = memchr::memmem::Finder::new(b"ab");
        let mut ids = Vec::new();
        t.containing(&f, &mut ids);
        let names: Vec<_> = ids.iter().map(|&i| t.name_lc(i)).collect();
        assert_eq!(names, ["ab", "xabx", "abab"]);
        // "bc" spans "ab\0cd" only across the separator: no hit.
        let mut none = Vec::new();
        t.containing(&memchr::memmem::Finder::new(b"b\0c"), &mut none);
        assert!(none.is_empty());
    }

    #[test]
    fn walk_matches_paths_on_disk() {
        let dir = std::env::temp_dir().join(format!("lh-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("A/b/C")).unwrap();
        for f in ["A/x.txt", "A/b/Y.md", "A/b/C/z", "top"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let w = ignore::WalkBuilder::new(&dir).threads(3).build_parallel();
        let t = walk_into_table(w, &dir);
        let mut got: Vec<String> = t.ids().map(|i| t.path(i)).collect();
        got.sort();
        let d = dir.to_str().unwrap();
        let want: Vec<String> = ["A", "A/b", "A/b/C", "A/b/C/z", "A/b/Y.md", "A/x.txt", "top"].iter().map(|s| format!("{d}/{s}")).collect();
        assert_eq!(got, want);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
