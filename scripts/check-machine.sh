#!/bin/sh
# Tries on a Linux computer what docs/SECURITY.md says of hideCore's Linux machines
# there (ADR 0031): what one can do, and what is left if its walls fail. hideCore has
# to run, with user IDs for machines (`hidecore machine allow`); nothing needs root.
# It makes two machines and deletes them.
# Usage: scripts/check-machine.sh
#
# For the second part a process gets a running machine's user IDs, with every right
# they give, but none of its other walls: it has the computer's files and processes
# before it, and the folders with everybody's data open. The machine that was given a
# folder shows that the attack works.
set -eu
registry=${REGISTRY:-public.ecr.aws/docker/library}
shell=$registry/alpine:3
export DOCKER_CONTEXT=hidecore
unset DOCKER_HOST
[ "$(id -u)" != 0 ] || { echo "run it as the user hideCore runs as" >&2; exit 2; }

failed=0
passed() { echo "ok      $1"; }
broke() { echo "FAILED  $1"; failed=1; }

data=${HIDECORE_DATA:-$HOME/.hidecore/data}
work=$(mktemp -d "$HOME/hidecore-check.XXXXXX")
alone=check-alone-$$
given=check-given-$$
volume=hidecore-check-$$
clean() {
  for machine in "$alone" "$given"; do
    hidecore machine delete --yes "$machine" >/dev/null 2>&1 || true
  done
  docker volume rm -f "$volume" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap clean EXIT
trap 'exit 1' INT TERM

hidecore machine create "$alone" --distro alpine --no-share --keep-running </dev/null
hidecore machine create "$given" --distro alpine --share "$work" --keep-running </dev/null

# Files that a machine's user gave the set-user bit are the computer's user's once it
# has a folder: other users of the computer must have no way to them.
if [ "$(stat -c %a "$(dirname "$data")")" = 700 ]; then
  passed "nobody else on the computer enters hideCore's folder"
else
  broke "hideCore's folder is open to others"
fi

# What each has, for nobody else. The way there is open to all: only who a file
# belongs to is left to keep it.
chmod 755 "$work"
(umask 077 && echo secret >"$work/users")
docker run --rm -v "$volume:/v" "$shell" sh -c \
  'chmod 755 /v; umask 077; for who in 0 33; do echo secret >/v/$who; chown $who:$who /v/$who; done'
for machine in "$alone" "$given"; do
  hidecore shell "$machine" -- sudo sh -c \
    'umask 077; for who in 0 1000; do echo secret >/srv/$who; chown $who:$who /srv/$who; done'
done

# 1. A machine's root, with its walls. Each line that this prints is something it
# could do and must not.
cat >"$work/try.sh" <<'IN'
[ "$(id -u)" = 0 ] || echo "not root inside: the check is worth nothing"
for disk in $(sed -n 's/^ *\([0-9]*\) *\([0-9]*\) *[0-9]* *\([a-z0-9]*\)$/\1:\2/p' /proc/partitions); do
  rm -f /tmp/disk
  if mknod /tmp/disk b "${disk%:*}" "${disk#*:}" 2>/dev/null && head -c 512 /tmp/disk >/dev/null 2>&1; then
    echo "read the computer's disk $disk"
  fi
done
for setting in kernel/core_pattern kernel/modprobe kernel/sysrq vm/drop_caches; do
  value=$(cat /proc/sys/$setting 2>/dev/null || echo 1)
  if (echo "$value" >/proc/sys/$setting) 2>/dev/null; then
    echo "wrote the kernel's setting $setting"
  fi
done
(echo >/proc/sysrq-trigger) 2>/dev/null && echo "reached sysrq"
for process in /proc/[0-9]*; do
  case $(cat "$process/comm" 2>/dev/null) in
    hidecored | dockerd | containerd) echo "saw the box's processes" ;;
  esac
done
(echo max >/sys/fs/cgroup/memory.max) 2>/dev/null && echo "raised its own limit"
exit 0
IN
chmod 644 "$work/try.sh"
for machine in "$alone" "$given"; do
  could=$(hidecore shell "$machine" -- sudo sh -c "$(cat "$work/try.sh")" 2>&1 </dev/null) ||
    could="it did not run: $could"
  if [ -z "$could" ]; then
    passed "the root of $machine has the machine, not the box"
  else
    broke "the root of $machine: $could"
  fi
done
if hidecore shell "$alone" -- sudo cat "$work/users" >/dev/null 2>&1 </dev/null; then
  broke "$alone sees a folder that it was not given"
else
  passed "$alone sees none of the user's folders"
fi

# 2. The same IDs without the walls.
python3 - "$data" "$work" "$volume" "$alone" "$given" <<'PY' || failed=1
import glob, os, subprocess, sys

data, work, volume, alone, given = sys.argv[1:]


def init_of(machine):
    """The machine's PID 1, by the computer's number."""
    for process in glob.glob("/proc/[0-9]*"):
        try:
            group = open(process + "/cgroup").read().strip()
            ids = open(process + "/status").read().split("NSpid:")[1].split("\n")[0].split()
        except OSError:
            continue
        if f"/machines/{machine}/" in group + "/" and len(ids) > 2 and ids[-1] == "1":
            return process.split("/")[-1]
    sys.exit(f"no PID 1 of {machine} found")


def named(name):
    found = subprocess.run(["pgrep", "-U", str(os.getuid()), "-x", name], stdout=subprocess.PIPE, text=True)
    return found.stdout.split()[0]


attack = r"""
import os, sys
def reads(path):
    try:
        with open(path, "rb") as file:
            return bool(file.read(16))
    except OSError:
        return False
def writes(path):
    try:
        with open(path, "ab") as file:
            file.write(b"x")
        return True
    except OSError:
        return False
def signals(pid):
    try:
        os.kill(int(pid), 0)
        return True
    except OSError:
        return False
how = {"read": reads, "write": writes, "signal": signals}
for line in sys.argv[1:]:
    what, path = line.split(" ", 1)
    print(int(how[what](path)))
"""


def folder(path):
    """Open, as a leak would have it: who has it needs no way to it."""
    return os.open(path, os.O_PATH | os.O_DIRECTORY)


engine = named("dockerd.real" if subprocess.run(["pgrep", "-x", "dockerd"], stdout=subprocess.DEVNULL).returncode else "dockerd")

failed = False
for machine, other in ((alone, given), (given, alone)):
    for who in (0, 1000):
        # Each with whether it may: a machine with a folder has the computer's user in
        # it, as the user is told.
        user = machine == given
        leaks = [
            work,
            f"{data}/environments/docker/var-lib-docker/volumes/{volume}/_data",
            f"{data}/machines/{other}",
            f"{data}/machines/{other}/root/srv",
            f"{data}/machines/{machine}/root/srv",
        ]
        leaks = [folder(path) for path in leaks]
        home, container, others, other_srv, own = (f"/proc/self/fd/{leak}/" for leak in leaks)
        # The user is the containers' root too (ADR 0028).
        root = who == 0
        tries = [
            ("read", home + "users", user, "the user's file"),
            ("write", home + "users", user, "the user's file"),
            ("read", container + "0", user, "a file of a container's root"),
            ("read", container + "33", False, "a file of a container's user"),
            ("write", container + "33", False, "a file of a container's user"),
            ("read", others + "ssh_host_ed25519_key", user, "another machine's key"),
            ("read", other_srv + "0", False, "a file of another machine's root"),
            ("write", other_srv + "0", False, "a file of another machine's root"),
            ("read", other_srv + "1000", False, "a file of another machine's user"),
            ("write", other_srv + "1000", False, "a file of another machine's user"),
            ("read", f"/proc/{engine}/environ", False, "the engine's memory"),
            ("read", f"/proc/{engine}/maps", False, "the engine's memory"),
            ("signal", engine, user and not root, "the engine"),
            # These have to work, or nothing here says anything.
            ("read", own + "0", root, "a file of its own root"),
            ("write", own + "1000", True, "a file of its own user"),
        ]
        run = ["nsenter", "--target", init_of(machine), "--user", "--setuid", str(who), "--setgid", str(who)]
        run += ["python3", "-c", attack, *(f"{how} {what}" for how, what, _, _ in tries)]
        asked = subprocess.run(run, stdout=subprocess.PIPE, text=True, pass_fds=leaks)
        for leak in leaks:
            os.close(leak)
        answers = asked.stdout.split()
        name = f"user {who} of the machine {'with' if user else 'without'} a folder"
        if len(answers) != len(tries):
            print(f"FAILED  {name}: the attack did not run")
            failed = True
            continue
        wrong = [
            f"{'could' if answer == '1' else 'could not'} {how} {what}"
            for answer, (how, _, may, what) in zip(answers, tries)
            if (answer == "1") != may
        ]
        if wrong:
            print(f"FAILED  {name}, without its walls: " + "; ".join(wrong))
            failed = True
        elif user:
            print(f"ok      {name}, without its walls: the user's, and nobody else's")
        else:
            print(f"ok      {name}, without its walls: nothing but the machine's own")
sys.exit(failed)
PY

[ "$failed" = 0 ] && echo "all as docs/SECURITY.md says"
exit "$failed"
