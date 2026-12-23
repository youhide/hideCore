"""Watches a folder as programs in containers do, and raises events as hideCore's agent
does (ADR 0015). It takes commands, one a line, and answers each with one line of JSON.

    watch.py FOLDER

`here` is a watcher in this distribution. `container` has a user and a mount namespace of
its own and the folder bound to another place, as a container has it. `node` is fs.watch of
Node.js in the same place, which is what most development servers go by.
"""

import ctypes
import json
import os
import select
import signal
import struct
import subprocess
import sys
import time

libc = ctypes.CDLL(None, use_errno=True)
NAMES = {
    0x2: "MODIFY", 0x4: "ATTRIB", 0x8: "CLOSE_WRITE", 0x40: "MOVED_FROM", 0x80: "MOVED_TO",
    0x100: "CREATE", 0x200: "DELETE", 0x400: "DELETE_SELF", 0x800: "MOVE_SELF",
}
MASK = sum(NAMES)
NODE = """
const fs = require('fs');
for (const folder of ['.', 'sub'])
  fs.watch(folder, (what, name) => console.log(what + ' ' + (folder === '.' ? '' : folder + '/') + name));
console.log('ready');
"""


def check(result, what):
    if result < 0:
        raise OSError(ctypes.get_errno(), what)
    return result


def follow(folder, out):
    """Prints what inotify says of the folder, of the one in it and of one file."""
    notify = check(libc.inotify_init1(0), "inotify_init1")
    watched = {}
    for path in [".", "sub", "watched.txt"]:
        full = os.path.join(folder, path).encode()
        watched[check(libc.inotify_add_watch(notify, full, MASK), path)] = path
    out.write("ready\n")
    out.flush()
    while True:
        data = os.read(notify, 65536)
        while data:
            wd, mask, _, length = struct.unpack("iIII", data[:16])
            name = data[16 : 16 + length].rstrip(b"\0").decode(errors="replace")
            data = data[16 + length :]
            kinds = "|".join(text for bit, text in NAMES.items() if mask & bit)
            out.write(f"{kinds or hex(mask)} {watched.get(wd, '?')}/{name}\n")
            out.flush()


class Watcher:
    def __init__(self, command, folder):
        self.lines = []
        self.process = subprocess.Popen(
            command, cwd=folder, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        self.rest = b""
        end = time.time() + 20
        while "ready" not in self.lines and time.time() < end and self.process.poll() is None:
            self.read(0.2)
        self.works = "ready" in self.lines
        self.problem = "" if self.works else " / ".join(self.lines)[-300:]
        self.lines = []

    def read(self, wait):
        pipe = self.process.stdout
        while select.select([pipe], [], [], wait)[0]:
            data = os.read(pipe.fileno(), 65536)
            if not data:
                return
            wait = 0
            *whole, self.rest = (self.rest + data).split(b"\n")
            self.lines += [line.decode(errors="replace") for line in whole]


def touch(root, path):
    """What the agent does: chmod to the mode that the file has."""
    folder, name = os.path.split(os.path.join(root, path))
    at = os.open(folder, os.O_PATH | os.O_DIRECTORY)
    try:
        os.link("/", name, dst_dir_fd=at)
    except OSError:
        pass
    try:
        file = os.open(os.path.join(root, path), os.O_PATH | os.O_NOFOLLOW)
    except FileNotFoundError:
        file, at = at, None
    mode = os.fstat(file).st_mode & 0o7777
    os.chmod(f"/proc/self/fd/{file}", mode)
    os.close(file)
    if at is not None:
        os.close(at)
    return f"{mode:o}"


def main(root):
    me = os.path.abspath(__file__)
    room = "/run/hidecore-trial-bound"
    os.makedirs(room, exist_ok=True)
    inside = ["unshare", "--user", "--map-root-user", "--mount", "--propagation", "private"]
    bound = 'mount --bind "$1" "$2" && cd "$2" && shift 2 && exec "$@"'
    boxed = inside + ["sh", "-c", bound, "sh", root, room]
    watchers = {
        "here": Watcher([sys.executable, me, "--follow", root], root),
        "container": Watcher(boxed + [sys.executable, me, "--follow", "."], "/"),
        "node": Watcher(boxed + ["node", "-e", NODE], "/"),
    }

    def seen(wait):
        time.sleep(wait)
        said = {}
        for name, watcher in watchers.items():
            watcher.read(0)
            said[name], watcher.lines = watcher.lines, []
        return said

    def do(command, path):
        if command == "seen":
            return seen(float(path or 2))
        if command == "touch":
            begin = time.time()
            for one in path.split("|"):
                mode = touch(root, one)
            return {"mode": mode, "ms": round((time.time() - begin) * 1000, 1)}
        if command == "read":
            with open(os.path.join(root, path), "rb") as file:
                return {"text": file.read(200).decode(errors="replace")}
        if command == "stat":
            stat = os.stat(os.path.join(root, path))
            return {"mode": f"{stat.st_mode:o}", "uid": stat.st_uid, "size": stat.st_size}
        if command == "list":
            return {"names": sorted(os.listdir(os.path.join(root, path or ".")))}
        if command == "write":
            with open(os.path.join(root, path), "w") as file:
                file.write("from Linux\n")
            return {}
        return {"error": f"no command {command}"}

    works = {name: watcher.works or watcher.problem for name, watcher in watchers.items()}
    print(json.dumps({"ready": works}), flush=True)
    for line in sys.stdin:
        command, _, path = line.strip().partition(" ")
        if command == "end":
            break
        if not command:
            continue
        try:
            answer = do(command, path)
        except Exception as error:
            answer = {"error": str(error)}
        print(json.dumps(answer), flush=True)
    for watcher in watchers.values():
        watcher.process.send_signal(signal.SIGKILL)


if sys.argv[1] == "--follow":
    follow(sys.argv[2], sys.stdout)
else:
    main(sys.argv[1])
