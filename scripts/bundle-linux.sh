#!/bin/sh
# Builds hideCore's folder for Linux: the programs in bin/ and the guest in
# guest/ (ADR 0028). For development: scripts/package-linux.sh makes packages.
# Usage: scripts/bundle-linux.sh GUEST_DIR [OUT_DIR]
#   GUEST_DIR  has base.img (guest/README.md)
#   OUT_DIR    target/hideCore unless given
# PROFILE=debug makes a debug build. `pasta` is taken from the computer when
# the guest folder has none: the package `passt` has it.
set -eu
cd "$(dirname "$0")/.."
guest=${1:?which guest folder?}
target=${CARGO_TARGET_DIR:-target}
out=${2:-$target/hideCore}
profile=${PROFILE:-release}
release=
[ "$profile" = release ] && release=--release
command -v fsck.erofs >/dev/null || {
  echo "fsck.erofs is missing: install erofs-utils" >&2
  exit 1
}

musl=$(uname -m)-unknown-linux-musl
# The app by itself: beside it the daemon would get the app's way to speak Wayland, which is a C
# library that a server may not have, and that keeps a desktop's own words to itself.
# shellcheck disable=SC2086 # Nothing, or one word.
cargo build --locked $release -p hidecore-cli -p hidecore-daemon
# shellcheck disable=SC2086
cargo build --locked $release -p hidecore-ui
# shellcheck disable=SC2086
cargo build --locked $release -p hidecore-computer
# shellcheck disable=SC2086
cargo build --locked $release -p hidecore-guest --target "$musl"

rm -rf "$out"
mkdir -p "$out/bin" "$out/guest"
for program in hidecore hidecored hidecore-ui hidecore-computer; do
  cp "$target/$profile/$program" "$out/bin/"
done
cp "$target/$musl/$profile/hidecore-guest" "$out/guest/"
for file in "$guest"/pasta*; do
  [ ! -f "$file" ] || install -m 755 "$file" "$out/guest/"
done

# The box's base system: the VM's, unpacked, with this build's agent.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fsck.erofs --extract="$work/base" "$guest/base.img" >/dev/null
cp "$out/guest/hidecore-guest" "$work/base/sbin/hidecore-guest"
tar -C "$work/base" --sort=name --owner=0 --group=0 --numeric-owner -czf "$out/guest/base.tar.gz" .
echo "$out: run $out/bin/hidecore start"
