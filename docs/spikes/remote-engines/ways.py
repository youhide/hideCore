#!/usr/bin/env python3
"""What a request to a remote engine costs, by the way there. As the user `near`:

    ways.py HOST [REPEATS]

A request is what the app asks most: GET /containers/json?all=1.
"""

import http.client
import os
import socket
import statistics
import subprocess
import sys
import tempfile
import time

host = sys.argv[1]
repeats = int(sys.argv[2]) if len(sys.argv) > 2 else 7
REMOTE = "/var/run/docker.sock"
PATH = "/v1.51/containers/json?all=1"
QUIET = ["-o", "BatchMode=yes"]
folder = tempfile.mkdtemp(prefix="ways")


class Http(http.client.HTTPConnection):
    """HTTP over whatever `connect` makes."""

    def __init__(self, make):
        super().__init__("docker")
        self.make = make

    def connect(self):
        self.sock = self.make()


def unix(path):
    def make():
        one = socket.socket(socket.AF_UNIX)
        one.connect(path)
        return one

    return make


def program(command):
    def make():
        ours, theirs = socket.socketpair()
        make.child = subprocess.Popen(command, stdin=theirs, stdout=theirs)
        theirs.close()
        return ours

    return make


def ask(connection):
    connection.request("GET", PATH)
    answer = connection.getresponse()
    body = answer.read()
    assert answer.status == 200, body
    return len(body)


def each(name, make, before=None):
    times = []
    for _ in range(repeats):
        begun = time.monotonic()
        connection = Http(make)
        size = ask(connection)
        times.append(time.monotonic() - begun)
        connection.close()
    tell(name, times, size)


def tell(name, times, size):
    ms = sorted(1000 * one for one in times)
    print(f"{name:<58} median {statistics.median(ms):7.0f} ms   worst {ms[-1]:7.0f} ms   ({size} bytes)")


dial = ["docker", "system", "dial-stdio"]
each("a connection of ssh for each (docker's own way)", program(["ssh", *QUIET, host, "--", *dial]))

master = f"{folder}/master"
subprocess.run(["ssh", *QUIET, "-fN", "-M", "-S", master, host], check=True)
each(
    "dial-stdio on a shared connection (ControlMaster)",
    program(["ssh", *QUIET, "-S", master, host, "--", *dial]),
)
subprocess.run(["ssh", "-S", master, "-O", "exit", host], stderr=subprocess.DEVNULL)

forward = f"{folder}/docker.sock"
begun = time.monotonic()
tunnel = subprocess.Popen(["ssh", *QUIET, "-NT", "-L", f"{forward}:{REMOTE}", host])
while not os.path.exists(forward):
    time.sleep(0.002)
print(f"{'a forwarded socket: until it is there, once':<58} {1000 * (time.monotonic() - begun):14.0f} ms")
each("a forwarded socket, a connection for each request", unix(forward))
kept = Http(unix(forward))
ask(kept)
times = []
for _ in range(repeats):
    begun = time.monotonic()
    size = ask(kept)
    times.append(time.monotonic() - begun)
tell("a forwarded socket, one connection for all requests", times, size)
kept.close()
tunnel.terminate()
tunnel.wait()
