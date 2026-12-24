#!/usr/bin/env python3
"""A Docker engine that means harm, on a Unix socket: hostile.py SOCKET MODE

lists    a list of containers that never ends
event    an event that never ends, after good lists
silent   takes every request and never answers, after /version
names    containers with names and addresses made to deceive
"""

import json
import os
import socket
import sys
import threading
import time

path, mode = sys.argv[1:3]
JUNK = b'"' + b"x" * (1 << 20)
CONTAINER = {
    "Id": "0" * 64,
    "Image": "nginx",
    "State": "running",
    "Status": "Up",
    "Created": 1,
    "Labels": {"com.docker.compose.project": "../../x", "com.docker.compose.service": "a\nb"},
    "Ports": [{"PrivatePort": 80, "PublicPort": 8080, "Type": "tcp", "IP": "0.0.0.0"}],
}
NAMES = [
    "web; touch pwned",
    "$(touch pwned)",
    "../../../etc/passwd",
    "\u202egnp.exe",
    "\x1b[31mred",
    "a" * 100_000,
]


def answer(client, body):
    client.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%s" % (len(body), body))


def endless(client, start):
    client.sendall(b"HTTP/1.1 200 OK\r\n\r\n" + start)
    while True:
        client.sendall(JUNK[1:])


def serve(client):
    try:
        target = client.recv(65536).split(b" ")[1].decode()
        if "/version" in target:
            answer(client, b'{"ApiVersion":"1.51","MinAPIVersion":"1.24"}')
        elif mode == "silent":
            time.sleep(1000)
        elif "/events" in target:
            if mode == "event":
                endless(client, JUNK)
            client.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            time.sleep(1000)
        elif "/containers/json" in target:
            if mode == "lists":
                endless(client, b"[" + JUNK)
            answer(
                client,
                json.dumps(
                    [dict(CONTAINER, Id=f"{i:064}", Names=["/" + n]) for i, n in enumerate(NAMES)]
                ).encode(),
            )
        elif "/volumes" in target:
            answer(client, b'{"Volumes":[]}')
        else:
            answer(client, b"[]")
    except OSError:
        pass
    client.close()


if os.path.exists(path):
    os.remove(path)
server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen(64)
while True:
    threading.Thread(target=serve, args=(server.accept()[0],), daemon=True).start()
