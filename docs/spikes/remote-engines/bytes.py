#!/usr/bin/env python3
"""What looking at a remote engine costs in bytes, each over an ssh connection of its own.
As the user `near`: bytes.py HOST LINK_LOG. Nothing else may use the link meanwhile."""

import concurrent.futures
import http.client
import os
import socket
import subprocess
import sys
import tempfile
import time

host, log = sys.argv[1:3]
folder = tempfile.mkdtemp(prefix="bytes")


class Http(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("docker")
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(self.path)


def get(sock, path, seconds=None):
    """The whole answer, or what comes of it in `seconds`."""
    connection = Http(sock)
    connection.request("GET", "/v1.51" + path)
    answer = connection.getresponse()
    if seconds is None:
        return len(answer.read())
    connection.sock and connection.sock.settimeout(0.5)
    end, read = time.monotonic() + seconds, 0
    while time.monotonic() < end:
        try:
            read += len(answer.read1(65536))
        except (TimeoutError, OSError):
            time.sleep(0.05)
    connection.close()
    return read


def totals():
    lines = [line.split() for line in open(log) if " close " in line]
    return (int(lines[-1][4]), int(lines[-1][6])) if lines else (0, 0)


number = 0


def over(name, what, *options):
    global number
    number += 1
    sock = f"{folder}/{number}.sock"
    before = totals()
    ssh = subprocess.Popen(
        ["ssh", "-o", "BatchMode=yes", *options, "-NT", "-L", f"{sock}:/var/run/docker.sock", host]
    )
    while not os.path.exists(sock):
        time.sleep(0.01)
    begun = time.monotonic()
    what(sock)
    took = time.monotonic() - begun
    ssh.terminate()
    ssh.wait()
    time.sleep(0.6)
    after = totals()
    print(f"{name:<52} up {after[0] - before[0]:>7}  down {after[1] - before[1]:>8}   {1000 * took:>6.0f} ms")


LISTS = ["/containers/json?all=1", "/images/json", "/volumes", "/networks"]


def together(paths):
    def ask(sock):
        with concurrent.futures.ThreadPoolExecutor(16) as pool:
            list(pool.map(lambda path: get(sock, path), paths))

    return ask


def in_turn(paths):
    return lambda sock: [get(sock, path) for path in paths]


ids = subprocess.run(["ssh", host, "docker ps -q"], capture_output=True, text=True, check=True).stdout.split()
stats = [f"/containers/{one}/stats?stream=0&one-shot=1" for one in ids]
talker = "/containers/talker/logs?stdout=1&stderr=1&timestamps=1&tail=10000"
time.sleep(0.6)
over("the connection itself", lambda sock: None)
over(
    "nothing for 10 s, asked every 5 s if it lives",
    lambda sock: time.sleep(10),
    "-o",
    "ServerAliveInterval=5",
)
over("the four lists, one after the other", in_turn(LISTS))
over("the four lists at once", together(LISTS))
over("the four lists at once, compressed", together(LISTS), "-C")
over(f"one look at {len(ids)} containers, one after the other", in_turn(stats))
over(f"one look at {len(ids)} containers, all at once", together(stats))
over(
    "Docker's own stream of one container, 8 s",
    lambda sock: get(sock, f"/containers/{ids[0]}/stats?stream=1", 8),
)
over("ten thousand lines of a log", in_turn([talker]))
over("ten thousand lines of a log, compressed", in_turn([talker]), "-C")
over("the last thousand", in_turn([talker.replace("10000", "1000")]))
