#!/usr/bin/env python3
"""RAM / CPU / walk-time check of one launcher-helper build on the real $HOME.

    python3 memtest.py <binary> <out.json> [reindexes=50]

Starts `serve`, waits for the first walk (via a files query), then reads
/proc: RSS after the walk settles, peak RSS (VmHWM), CPU seconds per walk, then
sends `reindex` N times (each waiting for its walk to land) and reads RSS again
to show whether memory grows. Also times a fixed query 30 times and idle CPU
over 10 s.
"""
import json, os, re, subprocess, sys, time

binary, out = sys.argv[1], sys.argv[2]
n = int(sys.argv[3]) if len(sys.argv) > 3 else 50
tick = os.sysconf("SC_CLK_TCK")
errpath = out + ".stderr"
err = open(errpath, "w")
p = subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, bufsize=0)
import queue, threading

# Drain stdout all the time, as the shell does: every walk re-answers the last
# files request, and an unread pipe would block that walk thread (holding its
# index) and look like a leak.
lines = queue.Queue()


def drain():
    for raw in p.stdout:
        lines.put(raw.decode("utf-8", "replace").rstrip("\n"))


threading.Thread(target=drain, daemon=True).start()


def readline():
    return lines.get(timeout=120)


def status(key):
    for line in open(f"/proc/{p.pid}/status"):
        if line.startswith(key + ":"):
            return int(line.split()[1]) / 1024  # MB
    return None


def cpu():
    f = open(f"/proc/{p.pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / tick


def walks():
    return [int(m.group(1)) for m in re.finditer(r"walked \d+ entries in (\d+) ms", open(errpath).read())]


seq = 0


def ask(q):
    global seq
    seq += 1
    s = str(seq)
    t0 = time.perf_counter()
    p.stdin.write(f"files\t{s}\t{q}\n".encode())
    while True:
        line = readline()
        if line == f"{s}\tEND":
            return (time.perf_counter() - t0) * 1e3


t_start = time.perf_counter()
ask("menu qml")  # waits for the first walk
first_walk_wall = (time.perf_counter() - t_start) * 1e3
cpu_first = cpu()
peak_first = status("VmHWM")
time.sleep(2)
rss_after_walk = status("VmRSS")
c0 = cpu()
time.sleep(10)
idle_cpu = cpu() - c0
qt = sorted(ask("menu qml") for _ in range(30))
# Reindex loop: each waits for its own walk to land.
cpus = []
rss_trace = []
for i in range(n):
    before = len(walks())
    c0 = cpu()
    p.stdin.write(b"reindex\n")
    while len(walks()) == before:
        time.sleep(0.02)
    time.sleep(0.05)
    cpus.append(cpu() - c0)
    rss_trace.append(status("VmRSS"))
time.sleep(2)
rss_after_n = status("VmRSS")
peak_all = status("VmHWM")
w = walks()
res = {
    "binary": binary,
    "entries_line": re.search(r"walked .*", open(errpath).read()).group(0),
    "rss_after_walk_mb": rss_after_walk,
    "peak_first_walk_mb": peak_first,
    "first_walk_ms": w[0],
    "first_walk_cpu_s": cpu_first,
    "idle_cpu_s_over_10s": idle_cpu,
    "query_menu_qml_ms_p50": qt[len(qt) // 2],
    "reindex_walk_ms_median": sorted(w[1:])[len(w[1:]) // 2] if len(w) > 1 else None,
    "reindex_walk_cpu_s_median": sorted(cpus)[len(cpus) // 2] if cpus else None,
    "reindexes": n,
    "rss_after_reindexes_mb": rss_after_n,
    "rss_trace_every_10": rss_trace[::10],
    "peak_all_mb": peak_all,
}
p.stdin.close()
p.wait(timeout=30)
print(json.dumps(res, indent=1))
json.dump(res, open(out, "w"), indent=1)
