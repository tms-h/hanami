"""Add the LAUNCHER_HELPER_SNAPSHOT / LAUNCHER_HELPER_DUMP test hooks to a copy of
the old (pre-tree) helper/src/files.rs, so difftest.py can run it on one index:
    python3 difftest_patch_old.py <old-copy>/helper/src/files.rs
then build that copy and write the snapshot with LAUNCHER_HELPER_DUMP=<file> serve.
"""
import sys
p = sys.argv[1]
f = open(p).read()
a = "fn walk(home: &PathBuf) -> Table {\n"
assert a in f
f = f.replace(a, a + '''    // Test hook (differential test only): load a fixed index.
    if let Ok(snap) = std::env::var("LAUNCHER_HELPER_SNAPSHOT") {
        let mut t = Table::default();
        for line in std::fs::read_to_string(snap).unwrap_or_default().lines() {
            let mut f = line.splitn(3, '\\t');
            let (Some(m), Some(d), Some(p)) = (f.next(), f.next(), f.next()) else { continue };
            t.push(p, m.parse().unwrap_or(0), d == "1");
        }
        return t;
    }
''')
b = "    drop(tx);\n    let mut t = Table::default();\n    for (p, m, d) in rx {\n        t.push(&p, m, d);\n    }\n"
assert b in f
f = f.replace(b, b + '''    // Test hook: write the walk, in walk order, as a snapshot.
    if let Ok(dump) = std::env::var("LAUNCHER_HELPER_DUMP") {
        let mut s = String::new();
        for sp in &t.spans {
            s.push_str(&format!("{}\\t{}\\t{}\\n", sp.mtime, sp.dir as u8, t.path(sp)));
        }
        let _ = std::fs::write(dump, s);
    }
''')
open(p, 'w').write(f)
print("patched")
