#!/usr/bin/env python3
# The dockerd it looks for listens on /run/hc-docker.sock, and has its data under k3/n/dk.
# idle.py NAME SECONDS: processor time of k3s, dockerd, containerd, the shims and the pods, in % of one processor
import os, subprocess, sys, time
hz = os.sysconf("SC_CLK_TCK")
def procs():
    out = {}
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            a = open(f"/proc/{p}/cmdline","rb").read().replace(b"\0", b" ").decode(); f = open(f"/proc/{p}/stat").read().rsplit(")",1)[1].split()
        except OSError: continue
        k = ("k3s" if "k3s server" in a else "dockerd" if a.startswith("dockerd") and "hc-docker" in a else "containerd" if "k3/n/dk" in a and "shim" not in a else "shims" if "shim" in a and "k3/n/dk" in a else "coredns" if a.startswith("/coredns") else "provisioner" if a.startswith("local-path-prov") else "door" if "memory.py" in a and "nohup" not in a else None)
        if k: out[p] = (k, int(f[11]) + int(f[12]) + int(f[13]) + int(f[14]))
    return out
def ctx(p):
    n = 0
    for t in os.listdir(f"/proc/{p}/task"):
        try: n += sum(int(l.split()[1]) for l in open(f"/proc/{p}/task/{t}/status") if "ctxt" in l)
        except OSError: pass
    return n
name, secs = sys.argv[1], float(sys.argv[2]); a = procs(); k = [p for p, v in a.items() if v[0] == "k3s"]; c0 = ctx(k[0]) if k else 0; t = time.time(); time.sleep(secs); b = procs(); dt = time.time() - t
got = {}
for p, (n, v) in b.items(): got[n] = got.get(n, 0) + v - (a[p][1] if p in a else 0)
r = {n: round(100 * v / hz / dt, 1) for n, v in sorted(got.items())}
extra = ""
if k:
    st = {l.split(":")[0]: l.split()[1] for l in open(f"/proc/{k[0]}/status") if l.startswith(("VmRSS", "RssAnon"))}
    extra = f"| k3s wakes {round((ctx(k[0]) - c0) / dt)}/s, anon {int(st['RssAnon'])//1024} MB, rss {int(st['VmRSS'])//1024} MB"
print(f"{name:28} total {round(sum(r.values()),1):5}%  {r} {extra}", flush=True)
