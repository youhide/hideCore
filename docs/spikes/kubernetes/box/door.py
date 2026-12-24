#!/usr/bin/env python3
# door.py DOCKERD_PID SOCKET: between cri-dockerd and dockerd. A trial, not product code.
# 1. POST /images/create of an image whose own repository it was not pulled from is
#    answered from here: it was built here. 2. A bind of a folder of this computer that is
#    not shared is refused. All else goes through as it is.
import http.client, json, os, re, socket, sys, threading, urllib.parse
pid, path = sys.argv[1:3]
DOCKER = f"/proc/{pid}/root/run/docker.sock"
def log(*a): print(*a, flush=True)
def up():
    s = socket.socket(socket.AF_UNIX); s.connect(DOCKER); return s
def ask(p):
    c = http.client.HTTPConnection("docker"); c.sock = up(); c.request("GET", p); r = c.getresponse(); b = r.read(); c.close(); return r.status, b
def full(name):
    name = name.split("@")[0]; first = name.split("/")[0]
    if "/" not in name: name = "library/" + name
    if not ("." in first or ":" in first or first == "localhost") or first == name.split("/")[-1]: name = "docker.io/" + name
    return re.sub(r":[^/:]*$", "", name)
def built_here(q):
    name, tag = q.get("fromImage", [""])[0], q.get("tag", [""])[0]
    if "@" in name or tag.startswith("sha256:"): return None
    ref = f"{name}:{tag}" if tag else name
    st, b = ask("/images/" + urllib.parse.quote(ref, safe="/:") + "/json")
    if st != 200: return None
    pulled = [p["Repository"] for p in (json.loads(b).get("Identity") or {}).get("Pull") or []]
    return None if full(name) in pulled else ref
def refused(body):
    h = (json.loads(body).get("HostConfig") or {})
    for f in [b.split(":")[0] for b in h.get("Binds") or []] + [m["Source"] for m in h.get("Mounts") or [] if m.get("Type") == "bind"]:
        r = os.path.normpath(f)
        # On this computer, and the engine has nothing there: the rule that hideCore has.
        if os.path.exists(r) and not os.path.lexists(f"/proc/{pid}/root{r}"):
            return f"{r} is on this computer, but not shared with containers. Add it, or a folder it is in, in Settings, Shared folders, and start hideCore again"
def answer(c, code, obj):
    b = json.dumps(obj).encode() + b"\r\n"
    c.sendall(f"HTTP/1.1 {code}\r\nApi-Version: 1.57\r\nContent-Type: application/json\r\nContent-Length: {len(b)}\r\n\r\n".encode() + b)
def pump(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
    except OSError: pass
    try: b.shutdown(socket.SHUT_WR)
    except OSError: pass
def serve(c):
    f = c.makefile("rb"); u = None
    try:
        while True:
            line = f.readline()
            if not line: return
            head, n, chunked, upg = [line], 0, False, False
            while (l := f.readline()) not in (b"\r\n", b""):
                head.append(l); k, _, v = l.decode().partition(":"); k = k.lower(); v = v.strip()
                if k == "content-length": n = int(v)
                if k == "transfer-encoding": chunked = True
                if k == "upgrade": upg = True
            method, target, _ = line.decode().split(); url = urllib.parse.urlsplit(target); p = re.sub(r"^/v[\d.]+", "", url.path)
            body = f.read(n) if n else b""
            if method == "POST" and p == "/images/create" and (r := built_here(urllib.parse.parse_qs(url.query))):
                log("here:", r); answer(c, "200 OK", {"status": f"Status: {r} was built here"}); continue
            if method == "POST" and p == "/containers/create" and (why := refused(body)):
                log("refused:", why); answer(c, "403 Forbidden", {"message": "hideCore: " + why}); continue
            # One request, one connection to dockerd: simple, and enough for a trial.
            u = up(); u.sendall(b"".join(h for h in head if upg or not h.lower().startswith(b"connection:")) + (b"" if upg else b"Connection: close\r\n") + b"\r\n" + body)
            if upg or chunked: threading.Thread(target=pump, args=(c, u), daemon=True).start()
            pump(u, c); return
    except (OSError, ValueError) as e: log("connection:", e)
    finally:
        f.close(); c.close()
        if u: u.close()
if os.path.exists(path): os.unlink(path)
s = socket.socket(socket.AF_UNIX); s.bind(path); s.listen(256); log("open", path)
while True: threading.Thread(target=serve, args=(s.accept()[0],), daemon=True).start()
