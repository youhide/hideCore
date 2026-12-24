#!/usr/bin/env python3
"""One ssh that finds the socket, is told to forward it, and ends with whoever started it.
As the user `near`, in a folder it may write: one-connection.py find-socket.sh"""

import os, signal, subprocess, sys, time

script = open(sys.argv[1]).read()
import shlex


def start(host):
    if os.path.exists("one"):
        os.remove("one")
    return subprocess.Popen(
        [
            "ssh",
            "-T",
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPath=" + os.path.abspath("one"),
            "-o",
            "ControlPersist=no",
            "-o",
            "ClearAllForwardings=yes",
            "--",
            host,
            "exec sh -c " + shlex.quote(script),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )


if len(sys.argv) > 2:
    p = start("fast")
    p.stdout.readline()
    print("holding", p.pid, flush=True)
    time.sleep(100)
for h in ["fast", "slow"]:
    t = time.monotonic()
    p = start(h)
    a = [p.stdout.readline().strip(), p.stdout.readline().strip()]
    t1 = time.monotonic()
    s = a[1].split(" ", 2)[-1]
    out = ""
    if a[1].startswith("hidecore socket"):
        r = subprocess.run(
            [
                "ssh",
                "-F",
                "none",
                "-S",
                "one",
                "-O",
                "forward",
                "-L",
                os.path.abspath("one.sock") + ":" + s,
                "x",
            ]
        )
        out = subprocess.run(
            ["curl", "-sS", "--unix-socket", "one.sock", "http://d/_ping"], capture_output=True, text=True
        )
        out = out.stdout + out.stderr
        if os.path.exists("one.sock"):
            os.remove("one.sock")
    print(h, a, "%d ms, ping after %d ms" % (1000 * (t1 - t), 1000 * (time.monotonic() - t)), out)
    p.stdin.close()
    print("   ended by closing its input:", p.wait(5))
c = subprocess.Popen(
    [sys.executable, os.path.abspath(__file__), sys.argv[1], "hold"], stdout=subprocess.PIPE, text=True
)
pid = int(c.stdout.readline().split()[1])
c.kill()
c.wait()
time.sleep(0.5)
print(
    "ssh after the app was killed:",
    "still there"
    if os.path.exists(f"/proc/{pid}") and open(f"/proc/{pid}/stat").read().split()[2] != "Z"
    else "gone",
)
