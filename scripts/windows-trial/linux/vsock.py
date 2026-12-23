"""The Linux side of the trial of vsock: serves on a free port, and says first which one it
is and which VM it is in, as hideCore's launcher would (ADR 0033, 3). Ends with its input.

The first byte of a connection says what it is for:
  e  echo until the other side has no more, then `end` and close
  s  swallow everything, then answer how much it was
  g  give what the next 8 bytes (little endian) say
  w  wait: write until nobody reads any more, and keep the connection
"""

import json
import os
import socket
import subprocess
import sys
import threading

BLOCK = bytes(65536)
peers = set()


def serve(stream):
    try:
        kind = stream.recv(1)
        if kind == b"e":
            while data := stream.recv(65536):
                stream.sendall(data)
            stream.sendall(b"end")
        elif kind == b"s":
            total = 0
            while data := stream.recv(1 << 20):
                total += len(data)
            stream.sendall(total.to_bytes(8, "little"))
        elif kind == b"g":
            left = b""
            while len(left) < 8:
                left += stream.recv(8 - len(left))
            left = int.from_bytes(left, "little")
            while left > 0:
                left -= stream.send(BLOCK[: min(left, len(BLOCK))])
        elif kind == b"w":
            while True:
                stream.sendall(BLOCK)
    except OSError:
        pass
    finally:
        stream.close()


def vm_id():
    for command in (["wslinfo", "--vm-id"], ["/usr/bin/wslinfo", "--vm-id"]):
        try:
            said = subprocess.run(command, capture_output=True, text=True, timeout=10)
        except (OSError, subprocess.TimeoutExpired) as error:
            problem = str(error)
            continue
        if said.returncode == 0 and said.stdout.strip():
            return said.stdout.strip(), ""
        problem = (said.stdout + said.stderr).strip() or f"ended with {said.returncode}"
    return None, problem


def accept(listener):
    while True:
        stream, (cid, _) = listener.accept()
        peers.add(cid)
        threading.Thread(target=serve, args=(stream,), daemon=True).start()


# `--local` is TCP on this computer: only to try these scripts where there is no vsock.
local = "--local" in sys.argv
if local:
    listener = socket.create_server(("127.0.0.1", 0))
    port, vm, problem = listener.getsockname()[1], "local", ""
else:
    listener = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    listener.bind((socket.VMADDR_CID_ANY, socket.VMADDR_PORT_ANY))
    port = listener.getsockname()[1]
    vm, problem = vm_id()
listener.listen(4096)
threading.Thread(target=accept, args=(listener,), daemon=True).start()
print(json.dumps({"port": port, "vm": vm, "problem": problem, "kernel": os.uname().release}), flush=True)

for line in sys.stdin:
    if line.strip() == "peers":
        print(json.dumps({"peers": sorted(map(str, peers))}), flush=True)
    elif line.strip() == "own":
        # How a program in this VM, in any distribution, looks to the one that listens.
        peers.clear()
        said = {}
        for name, cid in (("loopback", 1), ("any", 0xFFFFFFFF)):
            try:
                with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as one:
                    one.settimeout(3)
                    one.connect((cid, port))
                    one.sendall(b"e")
                    one.shutdown(socket.SHUT_WR)
                    said[name] = one.recv(3).decode()
            except (OSError, OverflowError) as error:
                said[name] = str(error)
        print(json.dumps({"tried": said, "peers": sorted(map(str, peers))}), flush=True)
    elif line.strip() == "end":
        break
