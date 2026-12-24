#!/bin/sh
# Builds what Windows gives WSL (ADR 0033), from a base image that is built:
#   distribution.tar.gz  what `wsl --import` takes: the launcher, and next to nothing else.
#                        It is imported once and stays for as long as the user has hideCore.
#   base.tar.gz          the box's base system, unpacked and packed again. One for each version.
#   pasta                what carries the box's network (build-pasta.sh)
# Usage: guest/build-wsl.sh IN_DIR OUT_DIR [AGENT]
#   IN_DIR   has base.img and pasta
#   AGENT    in place of the one in the image, for development
set -eu
in=${1:?which guest folder?}
out=${2:?where to?}
here=$(cd "$(dirname "$0")" && pwd)
command -v fsck.erofs >/dev/null || {
  echo "fsck.erofs is missing: install erofs-utils" >&2
  exit 1
}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
pack() {
  tar -C "$1" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - . | gzip -9n
}

fsck.erofs --extract="$work/base" "$in/base.img" >/dev/null
[ -z "${3:-}" ] || install -m 755 "$3" "$work/base/sbin/hidecore-guest"
pack "$work/base" > "$out/base.tar.gz"

root=$work/distribution
for folder in bin dev etc mnt proc root run sbin sys usr/bin var; do
  mkdir -p "$root/$folder"
done
mkdir -m 1777 "$root/tmp"
install -m 755 "$work/base/sbin/hidecore-guest" "$root/hidecore-launch"
install -m 644 "$here/wsl/wsl.conf" "$root/etc/wsl.conf"
install -m 644 "$here/wsl/wsl-distribution.conf" "$root/etc/wsl-distribution.conf"
# The box's owner has a name for `pasta`, which asks for it.
cat > "$root/etc/passwd" <<EOF
root:x:0:0:root:/root:/hidecore-launch
hidecore:x:2000000000:2000000000:hideCore:/hidecore:/hidecore-launch
EOF
cat > "$root/etc/group" <<EOF
root:x:0:
hidecore:x:2000000000:
EOF
pack "$root" > "$out/distribution.tar.gz"
[ "$in" -ef "$out" ] || install -m 755 "$in/pasta" "$out/pasta"
ls -l "$out/distribution.tar.gz" "$out/base.tar.gz" "$out/pasta"
