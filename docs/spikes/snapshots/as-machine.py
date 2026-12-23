#!/usr/bin/env python3
"""Runs a program as a machine's root: in a user namespace whose root is 1048576
outside, with mounts of its own. as-machine.py PROGRAM [ARGUMENT...]"""
import os
import sys

ready, go = os.pipe(), os.pipe()
child = os.fork()
if child == 0:
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNS)
    os.write(ready[1], b"1")
    os.read(go[0], 1)
    os.setgroups([])
    os.setresgid(0, 0, 0)
    os.setresuid(0, 0, 0)
    os.execvp(sys.argv[1], sys.argv[1:])
os.read(ready[0], 1)
for ids in ("uid_map", "gid_map"):
    with open(f"/proc/{child}/{ids}", "w") as file:
        file.write("0 1048576 65536\n")
os.write(go[1], b"1")
sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]))
