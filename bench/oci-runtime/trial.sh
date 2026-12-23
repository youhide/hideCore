#!/bin/sh
# Tries an OCI runtime in hideCore's own guest system: boots the guest's kernel
# in QEMU on a disk with the files of its base image, puts the runtime where
# runc is, starts dockerd as the agent does (hidecore-runtime in front) and runs
# works.sh. Emulated without KVM: for what works, never for times.
# Usage: trial.sh DIR GUEST RUNTIME OUT [works|box|remap]   (as root)
#   DIR/docker   Docker's static programs, its command line included
#   DIR/rt       the runtimes; DIR/plugins docker-compose and docker-buildx
#   DIR/images   *.tar for `docker load`; DIR/criu a folder of criu's files, or none
#   GUEST        kernel and base.img, from the Guest workflow
#   box          dockerd in a user namespace, with the cgroup controllers that a
#                user's systemd hands on: cpu, memory and pids (ADR 0028)
#   remap        dockerd with --userns-remap
set -eu
dir=$1 guest=$2 runtime=$3 out=$4 how=${5:-works}
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "$dir/trial-$runtime-$how.XXXX")
trap 'rm -rf "$work"' EXIT
root=$work/root
fsck.erofs --extract="$root" "$guest/base.img" >/dev/null
cp "$dir/docker/docker" "$root/usr/local/bin/"
cp "$dir/rt/$runtime" "$root/usr/local/bin/runc"
mkdir -p "$root/usr/local/lib/docker/cli-plugins" "$root/images"
cp "$dir"/plugins/* "$root/usr/local/lib/docker/cli-plugins/"
cp "$dir"/images/*.tar "$root/images/"
[ ! -d "$dir/criu" ] || cp -a --update=none "$dir/criu/." "$root/"
cp "$here/works.sh" "$root/works.sh"
cat > "$root/engine.sh" <<'INSIDE'
#!/bin/sh
# In the box: PID 1 of a user namespace's.
mount -t proc proc /proc; mount -t sysfs sysfs /sys; mount -t cgroup2 none /sys/fs/cgroup
mount -t tmpfs tmpfs /run; mount -t tmpfs tmpfs /tmp; ip link set lo up
mkdir /sys/fs/cgroup/init; echo $$ > /sys/fs/cgroup/init/cgroup.procs
until [ -z "$(cat /sys/fs/cgroup/cgroup.procs)" ]; do sleep 1; done  # who started us leaves
for c in $(cat /sys/fs/cgroup/cgroup.controllers); do echo +$c > /sys/fs/cgroup/cgroup.subtree_control; done
echo "controllers in the box: $(cat /sys/fs/cgroup/cgroup.subtree_control)"
exec sh /trial.sh /data/box
INSIDE
cat > "$root/trial.sh" <<'INSIDE'
#!/bin/sh
# Starts dockerd as the agent does, then works.sh. $1: its data; $2…: more options.
data=$1; shift
mkdir -p "$data"
dockerd --host=unix:///run/docker.sock --group=root --log-level=warn --experimental \
  --add-runtime=hidecore=/usr/local/bin/hidecore-runtime --default-runtime=hidecore \
  --data-root="$data" "$@" > /run/dockerd.log 2>&1 &
export DOCKER_HOST=unix:///run/docker.sock HOME=/run/home
n=0; until docker info >/dev/null 2>&1; do n=$((n+1)); [ $n -lt 200 ] || { echo "dockerd did not start"; tail -20 /run/dockerd.log; exit 1; }; sleep 1; done
for image in /images/*.tar; do docker load -q -i "$image"; done
sh /works.sh $(cat /which)
echo "--- dockerd's log"; grep -v "level=warning" /run/dockerd.log | cut -c1-400 | sort | uniq -c | sort -rn | head -30
INSIDE
cat > "$root/start.sh" <<'INSIDE'
#!/bin/sh
export PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
mount -t proc proc /proc; mount -t sysfs sysfs /sys; mount -t devtmpfs dev /dev 2>/dev/null
mkdir -p /dev/pts /dev/shm; mount -t devpts devpts /dev/pts; mount -t tmpfs shm /dev/shm
mount -t tmpfs run /run; mount -t tmpfs tmp /tmp; mount -t cgroup2 none /sys/fs/cgroup
exec > /dev/hvc0 2>&1 < /dev/null
dmesg -n 1
ip link set lo up; ip link set eth0 up; udhcpc -i eth0 -q -n -s /usr/share/udhcpc/default.script >/dev/null 2>&1
echo 1 > /proc/sys/net/ipv4/ip_forward
mkdir /sys/fs/cgroup/init; echo $$ > /sys/fs/cgroup/init/cgroup.procs
for c in $(cat /sys/fs/cgroup/cgroup.controllers); do echo +$c > /sys/fs/cgroup/cgroup.subtree_control; done
echo "kernel $(uname -r), controllers: $(cat /sys/fs/cgroup/cgroup.subtree_control)"; runc --version | head -1
case $(cat /how) in
  works) sh /trial.sh /data ;;
  remap)
    echo "dockremap:100000:65536" > /etc/subuid; cp /etc/subuid /etc/subgid
    echo "dockremap:x:900:900::/:/bin/false" >> /etc/passwd; echo "dockremap:x:900:" >> /etc/group
    sh /trial.sh /data --userns-remap=default ;;
  box)
    c=/sys/fs/cgroup/user; mkdir -p $c/box; echo "+cpu +memory +pids" > $c/cgroup.subtree_control
    chown -R 100000:100000 $c/box
    sh -c "echo \$\$ > $c/box/cgroup.procs; exec box sh /engine.sh" &
    until [ -n "$(cat $c/box/init/cgroup.procs 2>/dev/null)" ]; do sleep 1; done
    for p in $(cat $c/box/cgroup.procs); do echo $p > /sys/fs/cgroup/init/cgroup.procs; done
    wait ;;
esac
echo "THE END"; sync; poweroff -f
INSIDE
cc -O2 -static -o "$root/usr/local/bin/box" "$here/box.c"
[ "$how" != box ] || { mkdir "$root/data"; chown -R 100000:100000 "$root"; }  # it unpacks its own
chmod +x "$root/start.sh"
echo "$how" > "$root/how"
echo "${WHICH:-}" > "$root/which"
truncate -s 6G "$work/disk.img"
mke2fs -q -t ext4 -d "$root" "$work/disk.img"
rm -rf "$root"
timeout "${LIMIT:-3000}" qemu-system-x86_64 -M q35 -cpu max -smp 2 -m 3072 -accel tcg,thread=multi \
  -display none -monitor none -serial none -no-reboot -kernel "$guest/kernel" \
  -append "console=hvc0 panic=-1 root=/dev/vda rw init=/start.sh hidecore.hybrid=/tmp/shop/node_modules" \
  -drive "file=$work/disk.img,if=none,id=disk,format=raw" -device virtio-blk-pci,drive=disk \
  -nic user,model=virtio-net-pci -device virtio-rng-pci \
  -device virtio-serial-pci -chardev "file,id=console,path=$out" -device virtconsole,chardev=console \
  || echo "QEMU ended with $?" >> "$out"
tr -d '\r' < "$out" | grep -cE '^PASS' | sed "s/^/$runtime $how: passed /"
tr -d '\r' < "$out" | grep -E '^(FAIL|SKIP)' || true
