# How hideCore.app is laid out and signed (ADR 0013), the same for a local
# build and for a release. Sourced by bundle.sh and package-macos.sh.

app_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

# start_app APP VERSION: a new bundle with all but its programs, the guest
# and the Docker command line.
start_app() {
    rm -rf "$1"
    mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources" "$1/Contents/Library/LaunchAgents" \
        "$1/Contents/Library/LaunchDaemons"
    cp "$app_root/assets/icons/hidecore.icns" "$1/Contents/Resources/"
    cp "$app_root/assets/macos/io.github.youhide.hidecore.daemon.plist" "$1/Contents/Library/LaunchAgents/"
    cp "$app_root/assets/macos/io.github.youhide.hidecore.helper.plist" "$1/Contents/Library/LaunchDaemons/"
    sed "s/@VERSION@/$2/g" "$app_root/assets/macos/Info.plist" > "$1/Contents/Info.plist"
}

# add_guest APP x86_64|aarch64 DIR: the guest that Macs with this processor
# boot, from a folder with `kernel` and `base.img`.
add_guest() {
    mkdir -p "$1/Contents/Resources/guest/$2"
    # Clones on APFS: the base image costs no space or time.
    cp -c "$3/kernel" "$3/base.img" "$1/Contents/Resources/guest/$2/" 2>/dev/null \
        || cp "$3/kernel" "$3/base.img" "$1/Contents/Resources/guest/$2/"
}

# sign_app APP CODESIGN_ARGUMENTS...: every program in it, from the inside
# out. The daemon creates VMs: it needs the entitlement.
sign_app() {
    local app=$1 plists
    shift
    plists=("$app/Contents/Info.plist")
    [[ -d $app/Contents/Library ]] && plists+=("$app"/Contents/Library/Launch*/*.plist)
    plutil -lint -s "${plists[@]}"
    codesign --force "$@" "$app"/Contents/Resources/docker/bin/* \
        "$app"/Contents/Resources/docker/cli-plugins/* "$app/Contents/MacOS/hidecore"
    # A local build has none.
    [[ ! -f $app/Contents/MacOS/hidecore-helper ]] \
        || codesign --force "$@" "$app/Contents/MacOS/hidecore-helper"
    codesign --force "$@" --entitlements "$app_root/scripts/hidecore.entitlements" \
        "$app/Contents/MacOS/hidecored"
    codesign --force "$@" "$app"
    codesign --verify --deep --strict "$app"
}
