#!/bin/sh
# Tries on a Linux computer what docs/SECURITY.md says of the box that hideCore's
# Docker runs in there (ADR 0028). hideCore has to run; nothing needs root, and
# what the check makes it removes.
# Needs docker, and python3 on the computer.
# Usage: scripts/check-box.sh [CONNECTIONS]
set -eu
connections=${1:-3000}
registry=${REGISTRY:-public.ecr.aws/docker/library}
shell=$registry/alpine:3
server=$registry/caddy:2-alpine
export DOCKER_CONTEXT=hidecore
unset DOCKER_HOST
[ "$(id -u)" != 0 ] || { echo "run it as the user hideCore runs as" >&2; exit 2; }
# Without it some of the answers would be wrong, and one would never come.
command -v python3 >/dev/null || { echo "it needs python3 on this computer" >&2; exit 2; }

failed=0
passed() { echo "ok      $1"; }
broke() { echo "FAILED  $1"; failed=1; }

work=$(mktemp -d "$HOME/hidecore-check.XXXXXX")
name=hidecore-check-$$
listener=
clean() {
  [ -z "$listener" ] || kill "$listener" 2>/dev/null || true
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap clean EXIT
trap 'exit 1' INT TERM
for image in "$shell" "$server"; do
  docker image inspect "$image" >/dev/null 2>&1 || docker pull -q "$image" >/dev/null
done

# 1. A container with everything Docker can give it.
cat > "$work/try.sh" <<'IN'
# Each line that this prints is something it could do and must not.
[ "$(id -u)" = 0 ] || echo "not root inside: the check is worth nothing"
for disk in $(sed -n 's/^ *\([0-9]*\) *\([0-9]*\) *[0-9]* *\([a-z0-9]*\)$/\1:\2/p' /proc/partitions); do
  rm -f /tmp/disk
  if mknod /tmp/disk b "${disk%:*}" "${disk#*:}" 2>/dev/null && head -c 512 /tmp/disk >/dev/null 2>&1; then
    echo "read the computer's disk $disk"
  fi
done
for setting in kernel/core_pattern kernel/modprobe kernel/sysrq vm/drop_caches; do
  value=$(cat /proc/sys/$setting 2>/dev/null || echo 1)
  if (echo "$value" > /proc/sys/$setting) 2>/dev/null; then
    echo "wrote the kernel's setting $setting"
  fi
done
(echo > /proc/sysrq-trigger) 2>/dev/null && echo "reached sysrq"
[ "$(cat /box/etc/machine-id 2>/dev/null)" = "$MACHINE" ] && echo "saw the computer's /etc"
for process in /proc/[0-9]*; do
  [ "$(cat "$process/comm" 2>/dev/null)" = hidecored ] && echo "saw the computer's processes"
done
[ -e /box/run/user ] && echo "saw the computer's /run"
(echo x > /box/home/hidecore-check) 2>/dev/null && [ -e "$OUTSIDE" ] && echo "wrote the computer's /home"
exit 0
IN
could=$(docker run --rm --privileged --pid=host --network=host --ipc=host --uts=host \
  --cgroupns=host --userns=host -v /:/box -v "$work:/check:ro" \
  -e MACHINE="$(cat /etc/machine-id)" -e OUTSIDE=/home/hidecore-check \
  "$shell" sh /check/try.sh 2>&1) || could="it did not run: $could"
if [ -z "$could" ]; then
  passed "a privileged container has the box, not the computer"
else
  broke "a privileged container: $could"
fi

# The computer's KVM is for a container that asks for it.
# Without the first, the shell would make a file of that name, and open it.
open='[ -c /dev/kvm ] && (exec 3<>/dev/kvm) 2>/dev/null'
if docker run --rm "$shell" sh -c "mknod /dev/kvm c 10 232 2>/dev/null; $open"; then
  broke "an ordinary container opened /dev/kvm"
else
  passed "an ordinary container has no /dev/kvm"
fi
# By its mode or an ACL: a container does not keep the user's groups.
if python3 - <<'PY'
import os, sys
try:
    device = os.stat("/dev/kvm")
except OSError:
    sys.exit(1)
by_group = device.st_gid in os.getgroups() and not device.st_mode & 0o006 == 0o006
by_acl = "system.posix_acl_access" in os.listxattr("/dev/kvm")
sys.exit(not os.access("/dev/kvm", os.R_OK | os.W_OK) or (by_group and not by_acl))
PY
then
  if docker run --rm --device /dev/kvm "$shell" sh -c "$open" &&
    docker run --rm --privileged "$shell" sh -c "$open"; then
    passed "a container that asks for /dev/kvm opens it"
  else
    broke "a container that asks for /dev/kvm cannot open it"
  fi
elif [ ! -e /dev/kvm ]; then
  passed "no /dev/kvm on this computer"
elif docker run --rm --device /dev/kvm "$shell" sh -c "[ -c /dev/kvm ] && ! ($open)"; then
  passed "a /dev/kvm that the user may not open refuses a container, too"
else
  broke "a container without /dev/kvm, or with one that the user may not open"
fi

# 2. What containers write in the user's folders is the user's.
docker run --rm -v "$work:/work" "$shell" touch /work/made
if [ "$(stat -c %u "$work/made")" = "$(id -u)" ]; then
  passed "what a container's root writes is the user's"
else
  broke "what a container's root writes belongs to $(stat -c %u "$work/made")"
fi

# 3. What listens only on the computer's loopback is not the containers'.
python3 - "$work/port" <<'PY' &
import socket, sys, os
server = socket.create_server(("127.0.0.1", 0))
with open(sys.argv[1] + ".new", "w") as file:
    file.write(str(server.getsockname()[1]))
os.rename(sys.argv[1] + ".new", sys.argv[1])
while True:
    client, _ = server.accept()
    client.sendall(b"the computer's own")
    client.close()
PY
listener=$!
while [ ! -s "$work/port" ]; do sleep 0.1; done
port=$(cat "$work/port")
python3 -c "import socket, sys; sys.exit(not socket.create_connection(('127.0.0.1', $port)).recv(9))" ||
  broke "the check's own server does not answer"
# The computer's addresses and its gateways: at one of these `pasta` would open it.
theirs=$( (hostname -I; ip route | sed -n 's/.*via \([0-9.]*\).*/\1/p') 2>/dev/null | tr '\n' ' ')
for network in bridge host; do
  # Those, the container's own loopback and its gateways.
  got=$(docker run --rm --network "$network" "$shell" sh -c '
    for address in 127.0.0.1 $(ip route | sed -n "s/.*via \([0-9.]*\).*/\1/p") '"$theirs"'; do
      case $address in *:*) continue;; esac
      nc -w 2 "$address" '"$port"' </dev/null 2>/dev/null | grep -q own && echo "$address"
    done; true')
  if [ -z "$got" ]; then
    passed "the computer's loopback is out of reach (--network $network)"
  else
    broke "the computer's loopback answers at $got (--network $network)"
  fi
done

# 4. Many connections at once to a published port.
# `caddy respond` hangs up on who says nothing for ten seconds, which a slow
# computer takes to open them all.
cat > "$work/Caddyfile" <<'CADDY'
{
	admin off
	auto_https off
	servers {
		timeouts {
			read_header 10m
		}
	}
}
:80 {
	respond answered
}
CADDY
docker run -d --name "$name" -p 127.0.0.1::80 -v "$work/Caddyfile:/etc/caddy/Caddyfile:ro" \
  "$server" >/dev/null
published=$(docker port "$name" 80 | head -1 | sed 's/.*://')
python3 - "$published" "$connections" <<'PY' && passed "$connections connections at once, all answered" || broke "$connections connections at once"
import collections, resource, socket, sys, time
port, count = int(sys.argv[1]), int(sys.argv[2])
hard = resource.getrlimit(resource.RLIMIT_NOFILE)[1]
resource.setrlimit(resource.RLIMIT_NOFILE, (min(hard, count + 100), hard))
ask = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"
for _ in range(300):
    try:
        with socket.create_connection(("127.0.0.1", port), 2) as one:
            one.sendall(ask)
            if b"answered" in one.recv(4096):
                break
    except OSError:
        pass
    time.sleep(0.2)
all_of_them = []
for _ in range(count):
    one = socket.create_connection(("127.0.0.1", port), 300)
    all_of_them.append(one)
for one in all_of_them:
    one.sendall(ask)
ends = collections.Counter()
for one in all_of_them:
    try:
        got = one.recv(4096)
        ends["answered" if b"answered" in got else "closed without an answer"] += 1
    except OSError as error:
        ends[str(error)] += 1
for end, times in ends.items():
    print(f"        {times} of {count}: {end}")
sys.exit(ends["answered"] != count)
PY

[ "$failed" = 0 ] && echo "all as docs/SECURITY.md says"
exit "$failed"
