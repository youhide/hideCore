#!/bin/sh
# Boots the guest's own base image in QEMU with one more disk (k3s, images, these
# scripts) and a shell on port 2323 of the loopback, for trials. The base image gets
# one file for that. As root, for the files' owners.
# Usage: guest.sh KERNEL BASE_IMG KIT_DIR WORK_DIR
#   KIT_DIR: k3s/bin of rancher/k3s, a static `docker`, images.tar of `docker save`.
# Then: guest.sh sh 'COMMAND' runs a command in the guest.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$1" = sh ]; then
  exec python3 -I - "$2" <<'PY'
import socket, sys
s = socket.create_connection(("127.0.0.1", 2323))
s.sendall(("export PATH=/usr/sbin:/usr/bin:/sbin:/bin:/run/kit/k3s/bin:/run/kit KUBECONFIG=/mnt/data/environments/kubernetes/rancher/kubeconfig DOCKER_HOST=unix:///run/environments/docker/run/docker.sock\n{ " + sys.argv[1] + "\n} 2>&1\nexit\n").encode())
s.shutdown(socket.SHUT_WR)
while data := s.recv(65536):
    sys.stdout.buffer.write(data); sys.stdout.flush()
PY
fi
kernel=$1 base=$2 kit=$3 work=$4
mkdir -p "$work"
if [ ! -f "$work/base.img" ]; then
  fsck.erofs --extract="$work/root" "$base" >/dev/null
  mkdir -p "$work/root/etc/udhcpc/post-bound" "$work/root/run"
  cat > "$work/root/etc/udhcpc/post-bound/kit" <<'IN'
#!/bin/sh
[ -d /run/kit ] && exit 0
mkdir -p /run/kit
mount -t erofs -o ro /dev/vdc /run/kit
setsid nc -lk -p 2323 -e /bin/sh </dev/null >/dev/null 2>&1 &
IN
  chmod 755 "$work/root/etc/udhcpc/post-bound/kit"
  mkfs.erofs --quiet -zlz4hc -T0 --all-root "$work/base.img" "$work/root"
fi
cp "$here/environment.sh" "$kit/"
rm -f "$work/kit.img"
mkfs.erofs --quiet -T0 --all-root "$work/kit.img" "$kit"
[ -f "$work/data.img" ] || truncate -s 16G "$work/data.img"
net=user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:2323-:2323,hostfwd=tcp:127.0.0.1:16443-:6443
disk() { echo "-drive file=$2,if=none,id=$1,format=raw$3 -device virtio-blk-pci,drive=$1"; }
# shellcheck disable=SC2046
exec qemu-system-x86_64 -M q35 -cpu max -smp 4 -m 6144 -accel tcg,thread=multi \
  -display none -monitor none -serial none -no-reboot -kernel "$kernel" \
  -append "console=hvc0 panic=-1 root=/dev/vda rootfstype=erofs ro" \
  $(disk base "$work/base.img" ,readonly=on) $(disk data "$work/data.img" ,discard=unmap) \
  $(disk kit "$work/kit.img" ,readonly=on) \
  -nic "$net${NET:-}" -device virtio-serial-pci \
  -chardev "file,id=console,path=$work/console.log" -device virtconsole,chardev=console \
  -device virtio-rng-pci
