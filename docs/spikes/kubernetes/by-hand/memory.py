#!/usr/bin/env python3
# A trial, not product code. memory.py LISTEN DOCKER: answers GET /containers/json and image inspects from memory until Docker tells of an event
import os, re, socket, sys, threading, time
mem, turn, lock, stat = {}, [0], threading.Lock(), [0, 0]
def up():
    s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[2]); return s
def events():
    while True:
        s = up(); s.sendall(b"GET /events HTTP/1.1\r\nHost: d\r\n\r\n")
        while s.recv(65536):
            with lock: turn[0] += 1; mem.clear()
        with lock: turn[0] += 1; mem.clear()
        time.sleep(1)
def fetch(req):
    s = up(); s.sendall(req.replace(b"\r\n\r\n", b"\r\nConnection: close\r\n\r\n", 1)); out = b""
    while d := s.recv(65536): out += d
    h, b = out.split(b"\r\n\r\n", 1)
    if b"chunked" in h.lower():
        r = b""
        while True:
            n, b = b.split(b"\r\n", 1); n = int(n, 16)
            if not n: break
            r += b[:n]; b = b[n+2:]
        b = r
    h = b"\r\n".join(l for l in h.split(b"\r\n") if not re.match(rb"(?i)(transfer-encoding|content-length|connection):", l))
    return h + b"\r\nContent-Length: %d\r\n\r\n" % len(b) + b
def pump(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
    except OSError: pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass
def serve(c):
    buf = b""
    while True:
        while b"\r\n\r\n" not in buf:
            try: d = c.recv(65536)
            except OSError: return
            if not d: c.close(); return
            buf += d
        head, rest = buf.split(b"\r\n\r\n", 1); line = head.split(b"\r\n")[0]
        if re.match(rb"GET (/v[\d.]+)?/(containers/json|images/.+/json|images/json)", line):
            req = head + b"\r\n\r\n"
            with lock: got, was = mem.get(line), turn[0]
            stat[0 if got else 1] += 1
            if not got:
                got = fetch(req)
                with lock:
                    if turn[0] == was: mem[line] = got
            c.sendall(got); buf = rest; continue
        if b"pgrade:" not in head: buf = head + b"\r\nConnection: close\r\n\r\n" + rest
        s = up(); s.sendall(buf); threading.Thread(target=pump, args=(s, c), daemon=True).start(); pump(c, s); return
def tell():
    while True: time.sleep(60); print(time.strftime("%T"), "from memory", stat[0], "asked", stat[1], flush=True); stat[:] = [0, 0]
if os.path.exists(sys.argv[1]): os.remove(sys.argv[1])
l = socket.socket(socket.AF_UNIX); l.bind(sys.argv[1]); l.listen(100)
for t in (events, tell): threading.Thread(target=t, daemon=True).start()
while True: threading.Thread(target=serve, args=(l.accept()[0],), daemon=True).start()
