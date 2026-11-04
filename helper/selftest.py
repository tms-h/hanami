#!/usr/bin/env python3
"""Self-vs-self: N fresh `serve` processes of one build on the real $HOME (each
does its own parallel walk, no snapshot) get the same files requests in
lockstep; every reply is compared with process 0's. Tied rows must come out
in the same order on every walk.

    python3 selftest.py <binary> <requests.txt> <N> <out-dir>

requests.txt is difftest.py's (lines "<kind>\\t<query>"); only files requests are used.
"""
import os, subprocess, sys, time

binary, reqfile, n, out = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
os.makedirs(out, exist_ok=True)
qs = [l.rstrip("\n").split("\t", 1)[1] for l in open(reqfile, encoding="utf-8") if l.startswith("files\t")]
env = {k: v for k, v in os.environ.items() if k != "LAUNCHER_HELPER_SNAPSHOT"}


class Srv:
    def __init__(self, i):
        self.p = subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=open(os.path.join(out, f"p{i}.stderr"), "w"), env=env, bufsize=0)
        self.buf = b""

    def line(self):
        while b"\n" not in self.buf:
            c = os.read(self.p.stdout.fileno(), 1 << 16)
            if not c:
                raise EOFError
            self.buf += c
        l, self.buf = self.buf.split(b"\n", 1)
        return l.decode("utf-8", "replace")

    def ask(self, s, q):
        self.p.stdin.write(f"files\t{s}\t{q}\n".encode())
        got = []
        while True:
            l = self.line()
            if not l.startswith(s + "\t"):
                continue  # re-answer of an older request after a walk
            got.append(l)
            if l == f"{s}\tEND":
                return got


srvs = [Srv(i) for i in range(n)]
# First query waits for each process's own walk.
for s in srvs:
    s.ask("0", "zzzqqq-warmup")
mism = 0
with open(os.path.join(out, "mismatches.txt"), "w", encoding="utf-8") as f:
    for k, q in enumerate(qs, start=1):
        rep = [s.ask(str(k), q) for s in srvs]
        for i in range(1, n):
            if rep[i] != rep[0]:
                mism += 1
                f.write(f"### p{i} {q!r}\n--- p0\n" + "\n".join(rep[0]) + f"\n--- p{i}\n" + "\n".join(rep[i]) + "\n")
for s in srvs:
    s.p.stdin.close()
    s.p.wait(timeout=30)
print(f'{{"processes": {n}, "files_requests": {len(qs)}, "comparisons": {len(qs) * (n - 1)}, "mismatches": {mism}}}')
