#!/usr/bin/env bash
# Builds hideCore.app for this Mac from a local build, signed ad hoc: what
# development runs, laid out as the release is but for the launch agent: macOS
# ties an agent to its signature, and an ad hoc one is new with every build
# (ADR 0013). `hidecore start` runs this app's daemon itself.
#
# Usage: scripts/bundle.sh GUEST_DIR [debug|release]
#   GUEST_DIR: a guest image, a folder with `kernel` and `base.img`.
# The app is target/PROFILE/hideCore.app; its CLI is
# target/PROFILE/hideCore.app/Contents/MacOS/hidecore. CARGO_TARGET_DIR moves
# target/, as it does for cargo.
#
# To macOS it is another app than an installed hideCore, with an identifier
# of its own: macOS keeps one record of an app's permissions, and the two would
# overwrite each other's.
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
cargo build "${flags[@]}" -p hidecore-cli -p hidecore-daemon -p hidecore-ui -p hidecore-computer \
    --manifest-path "$root/Cargo.toml"

target=${CARGO_TARGET_DIR:-$root/target}/$profile
arch=$(uname -m | sed 's/arm64/aarch64/')
app=$target/hideCore.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
. "$here/app.sh"
# The daemon of the build before this one, and not that of an installed hideCore, which
# serves the same folder.
if pgrep -qxf "$app/Contents/MacOS/hidecored.*"; then
    "$app/Contents/MacOS/hidecore" stop
fi
start_app "$app" "$version"
rm -r "$app/Contents/Library"
for name in "${app_programs[@]}"; do
    cp "$target/$name" "$(app_program "$app" "$name")"
done
add_guest "$app" "$arch" "$guest"
"$here/fetch-docker-cli.sh" "$arch" "$app/Contents/Resources/docker"
id=io.github.youhide.hidecore
sed -i '' "s/<string>$id/<string>$id.dev/" "$app/Contents/Info.plist" \
    "$app/Contents/Helpers/$app_computer/Contents/Info.plist"
sign_app "$app" --sign -
echo "$app"
