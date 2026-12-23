#!/usr/bin/env bash
# Packages what scripts/build-macos.sh built as hideCore.app in a .dmg in dist/: programs
# and Docker's command line for both processors in one, and a guest for each.
#
# With a Developer ID Application certificate in the keychain, all of it is
# signed with that; with an App Store Connect API key in NOTARY_KEY,
# NOTARY_KEY_ID and NOTARY_ISSUER, the app and the .dmg are notarized and the
# tickets stapled, so macOS opens them without a warning, even offline.
# SIGN_IDENTITY=- signs ad hoc, to look at the package without the key: do not
# open such an app where a real hideCore is used (ADR 0013).
# Usage: scripts/package-macos.sh VERSION GUEST_DIR
#   GUEST_DIR: what scripts/fetch-guest.sh made.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
version=$1
guest=$2
target=${CARGO_TARGET_DIR:-$root/target}
dist=$root/dist
dmg=$dist/hideCore-$version-macos-universal.dmg
. "$here/app.sh"

mkdir -p "$dist"
# Beside the result: the Mac's own disk may be another, and smaller.
work=$(mktemp -d "$dist/.work.XXXXXX")
trap 'rm -rf "$work"' EXIT
stage=$work/stage
app=$stage/hideCore.app
start_app "$app" "$version"
for name in hidecore hidecored hidecore-ui; do
    lipo -create -output "$app/Contents/MacOS/$name" \
        "$target/aarch64-apple-darwin/release/$name" "$target/x86_64-apple-darwin/release/$name"
done
for arch in x86_64 aarch64; do
    add_guest "$app" "$arch" "$guest/$arch"
    "$here/fetch-docker-cli.sh" "$arch" "$work/docker-$arch"
done
mkdir -p "$app/Contents/Resources/docker/bin" "$app/Contents/Resources/docker/cli-plugins"
for tool in bin/docker bin/docker-credential-osxkeychain cli-plugins/docker-compose \
    cli-plugins/docker-buildx; do
    lipo -create -output "$app/Contents/Resources/docker/$tool" \
        "$work/docker-x86_64/$tool" "$work/docker-aarch64/$tool"
done

# The licenses of everything in it, for the app to show, and the sources they
# ask for. It fails if any of it is unaccounted for (ADR 0025).
sources=$work/hideCore-$version-sources
cp -cR "$guest/sources" "$sources"
(cd "$root" && cargo run --quiet --locked --release -p hidecore-licenses -- \
    --cache "$target/licenses" --sources "$sources" app "$app" --guest "$guest")
# With nobody's name as the files' owner.
tar --uid 0 --gid 0 --uname "" --gname "" -cf "$dist/hideCore-$version-sources.tar" -C "$work" "hideCore-$version-sources"

# Nothing that is handed on names a folder of the Mac it was made on.
if named=$(LC_ALL=C grep -rlaF -e "$HOME" -e "$root" -e "$(cd "$root" && pwd -P)" "$app" "$sources"); then
    echo "package: a path of this Mac is in:" >&2
    echo "$named" >&2
    exit 1
fi

identity=${SIGN_IDENTITY:-$(security find-identity -v -p codesigning \
    | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}
notarize() {
    # It exits with 0 for a refusal too.
    local answer
    answer=$(xcrun notarytool submit "$1" --wait --output-format json \
        --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER")
    echo "$answer"
    [[ $(jq -r .status <<< "$answer") == Accepted ]] && return
    xcrun notarytool log "$(jq -r .id <<< "$answer")" \
        --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >&2
    return 1
}

signed=false
if [[ -n $identity && $identity != - ]]; then
    signed=true
    echo "Signing with $identity"
    # The hardened runtime is what notarization asks for.
    sign_app "$app" --options runtime --timestamp --sign "$identity"
else
    echo "Signing ad hoc, for this Mac only"
    sign_app "$app" --options runtime --sign -
fi

notary=false
if $signed && [[ -n ${NOTARY_KEY:-} && -n ${NOTARY_KEY_ID:-} && -n ${NOTARY_ISSUER:-} ]]; then
    notary=true
    # The app first, so its own ticket is stapled: it then opens offline
    # once copied out of the disk image.
    ditto -c -k --keepParent "$app" "$work/hideCore.zip"
    notarize "$work/hideCore.zip"
    rm "$work/hideCore.zip"
    xcrun stapler staple "$app"
fi

ln -s /Applications "$stage/Applications"
# hdiutil's own guess of the size can be too small for what goes in ("No space left on
# device"). What is left empty takes nothing in the compressed image.
megabytes=$(($(du -sk "$stage" | cut -f1) / 1024 * 5 / 4 + 64))
hdiutil create -volname hideCore -srcfolder "$stage" -size "${megabytes}m" -ov -format ULFO "$dmg"

if $signed; then
    codesign --force --timestamp --sign "$identity" "$dmg"
fi
if $notary; then
    notarize "$dmg"
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
fi
du -sh "$app"
ls -l "$dmg" "$dist/hideCore-$version-sources.tar"
