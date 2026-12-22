#!/usr/bin/env bash
# Builds hideCore.app for this Mac from a local build, signed ad hoc: what
# development runs, laid out as the release is (ADR 0013), so the daemon
# runs as the app's launch agent here too.
#
# Usage: scripts/bundle.sh GUEST_DIR [debug|release]
#   GUEST_DIR: a guest image, a folder with `kernel` and `base.img`.
# The app is target/PROFILE/hideCore.app; its CLI is
# target/PROFILE/hideCore.app/Contents/MacOS/hidecore. CARGO_TARGET_DIR moves
# target/, as it does for cargo.
#
# To macOS it is another app than an installed hideCore, with an identifier
# of its own: macOS keeps one record of an app's launch agent and one of its
# permissions, and the two would overwrite each other's.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
guest=$1
profile=${2:-release}
for file in kernel base.img; do
    [[ -f $guest/$file ]] || { echo "no $file in $guest" >&2; exit 1; }
done

flags=()
[[ $profile == release ]] && flags=(--release)
cargo build "${flags[@]}" -p hidecore-cli -p hidecore-daemon -p hidecore-ui --manifest-path "$root/Cargo.toml"

target=${CARGO_TARGET_DIR:-$root/target}/$profile
arch=$(uname -m | sed 's/arm64/aarch64/')
app=$target/hideCore.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
. "$here/app.sh"
start_app "$app" "$version"
cp "$target/hidecore" "$target/hidecored" "$target/hidecore-ui" "$app/Contents/MacOS/"
add_guest "$app" "$arch" "$guest"
"$here/fetch-docker-cli.sh" "$arch" "$app/Contents/Resources/docker"
id=io.github.youhide.hidecore
sed -i '' "s/<string>$id/<string>$id.dev/" "$app/Contents/Info.plist" "$app/Contents/Library/LaunchAgents/"*.plist
sign_app "$app" --sign -
echo "$app"
