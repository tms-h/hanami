#!/usr/bin/env python3
"""Differential test: two launcher-helper builds, same index, same requests.

    python3 difftest.py <old-binary> <new-binary> <snapshot.tsv> <out-dir>

The snapshot ("<mtime>\\t<0|1>\\t<path>" per line, in walk order) is loaded by
both builds through LAUNCHER_HELPER_SNAPSHOT, so ties between equal hits break
the same way. Requests (files, "/" queries, folder listings, calc, previews,
prefetch, reindex) are made from the snapshot with a fixed seed, sent one at a
time (each waits for its reply), and every reply block is diffed. The one-shot
subcommands (`convert`, `preview`, `crop`, `rank`) are diffed too. stderr
(timing lines) is kept apart and used only for the latency figures.
"""
import os, random, re, subprocess, sys, time, json

old, new, snap, out = sys.argv[1:5]
os.makedirs(out, exist_ok=True)
HOME = os.environ["HOME"]
rng = random.Random(7)

rows = []
with open(snap, encoding="utf-8") as f:
    for line in f:
        m, d, p = line.rstrip("\n").split("\t", 2)
        rows.append((p, d == "1"))
files = [p for p, d in rows if not d]
dirs = [p for p, d in rows if d]


def tokens(p):
    name = p.rsplit("/", 1)[-1]
    return [t for t in re.split(r"[^A-Za-z0-9]+", name) if len(t) >= 3]


def sample_tokens(n):
    got = []
    while len(got) < n:
        ts = tokens(rng.choice(rows)[0])
        if ts:
            got.append(rng.choice(ts))
    return got


def typo(w):
    i = rng.randrange(len(w))
    k = rng.choice(["drop", "swap", "dup"])
    if k == "drop" and len(w) > 3:
        return w[:i] + w[i + 1:]
    if k == "swap" and i + 1 < len(w):
        return w[:i] + w[i + 1] + w[i] + w[i + 2:]
    return w[:i] + w[i] + w[i:]


def rel(p):
    return p[len(HOME) + 1:] if p.startswith(HOME + "/") else p


reqs = []
# Fixed cases Thomas types.
for q in ["menu qml", "menu", "qml", "readme", "Cargo.toml", "main.rs", "dotfiles rec", "jane videos", "hanami",
          "assessments yaml", "`~/Work/x.pdf`", "Menu.QML.", "~", "$HOME", "~foo", "a", "zz", "deque benchmark report",
          "launcher helper", "files rs", "  spaced   out  ", "\"quoted name\"", "résumé", "ΣΑΣ", "UPPER CASE"]:
    reqs.append(("files", q))
for w in sample_tokens(90):  # single words, as typed (mixed case kept)
    reqs.append(("files", w))
for w in sample_tokens(40):  # abbreviations
    reqs.append(("files", w[: rng.randint(2, 4)]))
for w in sample_tokens(30):  # typos
    reqs.append(("files", typo(w)))
for _ in range(45):  # multi-term: folder word + name word, or two name words
    p = rng.choice(files)
    parts = [s for s in rel(p).split("/") if s]
    nt = tokens(p)
    if len(parts) >= 2 and nt and rng.random() < 0.6:
        fw = [t for t in re.split(r"[^A-Za-z0-9]+", rng.choice(parts[:-1])) if len(t) >= 3] or [parts[0]]
        reqs.append(("files", f"{rng.choice(fw).lower()} {rng.choice(nt)[:5]}"))
    else:
        a, b = sample_tokens(2)
        reqs.append(("files", f"{a} {b}" if rng.random() < 0.5 else f"{a} {b} {sample_tokens(1)[0]}"))
for q in ["work/curtin/", "curtin/", "videos/", "videos/rec", "Work/hanami/helper/src", "config/hypr", ".config/", "src/main", "/rec", "/menu",
          "hanami/", "notes/", "bin/", "/", "//", "a/b"]:
    reqs.append(("files", q))
for _ in range(30):  # "/" queries from real paths
    parts = [s for s in rel(rng.choice(files)).split("/") if s]
    if len(parts) >= 2:
        i = rng.randrange(len(parts) - 1)
        seg = parts[i] + "/" + parts[i + 1][: rng.randint(1, 6)]
        reqs.append(("files", seg if rng.random() < 0.7 else parts[i] + "/"))
for q in ["~/Work/", "~/Work", "~/Work/hanami/", "~/Work/hanami/helper/src/", "~/Work/hanami/helper/src/fi", "~/.config/", "~/.config/hy",
          "~/Work/.", "/etc/", "/etc/pa", "/usr/bin/z", "Work/curtin/", "Work/curtin/rec", "~/", "$HOME/Work/", "~/Work/hanami/README"]:
    reqs.append(("files", q))
for _ in range(15):  # folder queries from real folders under ~/Work
    d = rng.choice([x for x in dirs if x.startswith(HOME + "/Work/")] or dirs)
    reqs.append(("files", "~/" + rel(d) + "/" + (rng.choice(sample_tokens(1))[:2] if rng.random() < 0.5 else "")))
for q in ["1 usd in aud", "100 aud to usd", "5 km in miles", "10 kg in lb", "100 f in c", "3pm sydney in london", "9am perth to new york",
          "1 eur", "250 jpy in aud", "12 inches in cm", "1 gb in mb", "60 mph in kmh", "hello", "", "1+1", "2 hours in minutes",
          "5 ft 11 in cm", "time in tokyo", "37 c in f", "1 btc in usd"]:
    reqs.append(("calc", q))
# Previews: code, markdown, pdf, images, folders, plus missing paths.
by_ext = {}
for p in files:
    e = p.rsplit(".", 1)[-1].lower() if "." in p.rsplit("/", 1)[-1] else ""
    by_ext.setdefault(e, []).append(p)
picks = []
for e, n in [("rs", 4), ("py", 4), ("qml", 4), ("md", 5), ("pdf", 4), ("png", 4), ("jpg", 3), ("json", 2), ("toml", 2), ("txt", 2), ("sh", 2), ("", 2)]:
    pool = [p for p in by_ext.get(e, []) if os.path.exists(p)]
    picks += rng.sample(pool, min(n, len(pool)))
picks += rng.sample([d for d in dirs if os.path.isdir(d)], 5)
picks += [HOME + "/does/not/exist.rs", HOME]
for p in picks:
    reqs.append(("preview", p))
# Interleave a few prefetch / reindex lines (no reply).
rng.shuffle(reqs)
for i in sorted(rng.sample(range(len(reqs)), 6), reverse=True):
    reqs.insert(i, ("reindex", ""))
for i in sorted(rng.sample(range(len(reqs)), 6), reverse=True):
    reqs.insert(i, ("prefetch", rng.choice(picks)))

with open(os.path.join(out, "requests.txt"), "w", encoding="utf-8") as f:
    for k, q in reqs:
        f.write(f"{k}\t{q}\n")


class Server:
    """One `serve` process on the snapshot; replies read line by line."""

    def __init__(self, binary, tag):
        env = dict(os.environ, LAUNCHER_HELPER_SNAPSHOT=snap)
        self.err = open(os.path.join(out, f"{tag}.stderr"), "w")
        self.p = subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.err, env=env, bufsize=0)
        self.buf = b""
        self.lat = []

    def readline(self):
        while b"\n" not in self.buf:
            chunk = os.read(self.p.stdout.fileno(), 1 << 16)
            if not chunk:
                raise EOFError
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return line.decode("utf-8", "replace")

    def send(self, data):
        self.t0 = time.perf_counter()
        self.p.stdin.write(data)

    def reply(self, kind, s):
        got = []
        while True:
            line = self.readline()
            if not line.startswith(s + "\t"):
                continue  # a late re-answer of an older request
            got.append(line)
            rest = line[len(s) + 1:]
            if (kind == "files" and rest == "END") or (kind == "calc" and rest.startswith("CALC\t")) or (kind == "preview" and rest.startswith("PREVIEW\t")):
                break
        if kind == "files":
            self.lat.append(time.perf_counter() - self.t0)
        return got

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=30)


def run_both():
    """Both builds get each request at the same moment, so live disk state
    (folder listings, /tmp mtimes) and the clock (time conversions) match."""
    a, b = Server(old, "old"), Server(new, "new")
    ob, nb = [], []
    for seq, (kind, q) in enumerate(reqs, start=1):
        s = str(seq)
        if kind in ("reindex", "prefetch"):
            line = b"reindex\n" if kind == "reindex" else f"prefetch\t{q}\n".encode()
            a.send(line)
            b.send(line)
            ob.append((kind, []))
            nb.append((kind, []))
            continue
        line = f"{kind}\t{s}\t{q}\n".encode()
        # Alternate which build goes first, so neither always gets a warm disk cache.
        first, second = (a, b) if seq % 2 else (b, a)
        first.send(line)
        r1 = first.reply(kind, s)
        second.send(line)
        r2 = second.reply(kind, s)
        ra, rb = (r1, r2) if first is a else (r2, r1)
        ob.append((f"{kind}\t{q}", ra))
        nb.append((f"{kind}\t{q}", rb))
    a.close()
    b.close()
    return ob, a.lat, nb, b.lat


ob, olat, nb, nlat = run_both()
def tie_order_only(a, b):
    """True when two files replies differ only in how rows tied on
    (tier, mtime) are ordered: the same (mtime, tier) at every position, the
    same rows inside each tied run, and, when the reply is full (40 rows),
    any choice among the rows tied at the 40th place. The old build breaks
    ties by walk order, the new one by path."""
    if len(a) != len(b) or a[-1:] != b[-1:] or not a[-1:] or not a[-1].endswith("\tEND"):
        return False
    ra, rb = [r.split("\t", 3) for r in a[:-1]], [r.split("\t", 3) for r in b[:-1]]
    if any(len(x) != 4 or len(y) != 4 or x[1] == "DIR" or y[1] == "DIR" for x, y in zip(ra, rb)):
        return False
    key = lambda r: (r[1], r[2].rsplit(":", 1)[-1])  # (mtime, tier); kind is not part of the rank
    if [key(x) for x in ra] != [key(y) for y in rb]:
        return False
    i = 0
    while i < len(ra):
        j = i
        while j < len(ra) and key(ra[j]) == key(ra[i]):
            j += 1
        last_run_of_full_reply = j == len(ra) and len(ra) == 40
        if not last_run_of_full_reply and sorted((r[2], r[3]) for r in ra[i:j]) != sorted((r[2], r[3]) for r in rb[i:j]):
            return False
        i = j
    return True


mism = 0
ties = 0
with open(os.path.join(out, "mismatches.txt"), "w", encoding="utf-8") as f:
    for (rq, a), (_, b) in zip(ob, nb):
        if a != b:
            if rq.startswith("files\t") and tie_order_only(a, b):
                ties += 1
                tag = "tie-order-only"
            else:
                mism += 1
                tag = "MISMATCH"
            f.write(f"### {tag} {rq}\n--- old\n" + "\n".join(a) + "\n--- new\n" + "\n".join(b) + "\n")

# One-shot subcommands.
one = []
for q in ["1 usd in aud", "5 km in miles", "3pm sydney in london", "hello", "100 f in c"]:
    one.append(["convert", q])
for pth in picks[:12]:
    one.append(["preview", pth])
one.append(["preview"])
one.append(["bogus"])
for args in one:
    a = subprocess.run([old] + args, capture_output=True)
    b = subprocess.run([new] + args, capture_output=True)
    strip = lambda e: re.sub(rb"cold \d+ us, cached \d+ us", b"", e)
    if (a.returncode, a.stdout, strip(a.stderr)) != (b.returncode, b.stdout, strip(b.stderr)):
        mism += 1
        with open(os.path.join(out, "mismatches.txt"), "a") as f:
            f.write(f"### one-shot {args}\n{a.returncode} {a.stdout[:300]!r}\n{b.returncode} {b.stdout[:300]!r}\n")


def server_lat(tag):
    v = []
    for line in open(os.path.join(out, f"{tag}.stderr"), errors="replace"):
        m = re.search(r"launcher-helper: (?:query .* in|listed .* rows\) in) (\d+) us$", line)
        if m:
            v.append(int(m.group(1)) / 1000)
    return v


def pct(v, q):
    v = sorted(v)
    return v[min(len(v) - 1, int(q * len(v)))] if v else float("nan")


ol, nl = server_lat("old"), server_lat("new")
nreplied = sum(1 for k, _ in reqs if k in ("files", "calc", "preview"))
summary = {
    "requests": len(reqs), "replied_requests": nreplied, "one_shot": len(one), "mismatches": mism, "tie_order_only": ties,
    "old_server_ms": {"n": len(ol), "p50": pct(ol, .5), "p99": pct(ol, .99)},
    "new_server_ms": {"n": len(nl), "p50": pct(nl, .5), "p99": pct(nl, .99)},
    "old_roundtrip_ms": {"p50": pct(olat, .5) * 1e3, "p99": pct(olat, .99) * 1e3},
    "new_roundtrip_ms": {"p50": pct(nlat, .5) * 1e3, "p99": pct(nlat, .99) * 1e3},
}
print(json.dumps(summary, indent=1))
json.dump(summary, open(os.path.join(out, "summary.json"), "w"), indent=1)
