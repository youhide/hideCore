# How hideCore.app is laid out and signed (ADR 0013), the same for a local
# build and for a release. Sourced by bundle.sh and package-macos.sh.

app_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
app_computer="hideCore Computer.app"
app_programs=(hidecore hidecored hidecore-ui hidecore-computer)

# start_app APP VERSION: a new bundle with all but its programs, the guest
# and the Docker command line.
start_app() {
    rm -rf "$1"
    mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources" "$1/Contents/Library/LaunchAgents"
    cp "$app_root/assets/icons/hidecore.icns" "$1/Contents/Resources/"
    cp "$app_root/assets/macos/io.github.youhide.hidecore.daemon.plist" "$1/Contents/Library/LaunchAgents/"
    sed "s/@VERSION@/$2/g" "$app_root/assets/macos/Info.plist" > "$1/Contents/Info.plist"
    # The program of a whole computer, an app of its own inside: each that runs has its
    # window and its place in the Dock (ADR 0042).
    local computer=$1/Contents/Helpers/$app_computer/Contents
    mkdir -p "$computer/MacOS" "$computer/Resources"
    cp "$app_root/assets/icons/hidecore.icns" "$computer/Resources/"
    sed "s/@VERSION@/$2/g" "$app_root/assets/macos/Computer.plist" > "$computer/Info.plist"
}

# app_program APP NAME: where the app has one of our programs.
app_program() {
    case $2 in
        hidecore-computer) echo "$1/Contents/Helpers/$app_computer/Contents/MacOS/$2" ;;
        *) echo "$1/Contents/MacOS/$2" ;;
    esac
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
# out. The daemon and a whole computer create VMs: they need the entitlement.
sign_app() {
    local app=$1 plists
    shift
    plists=("$app/Contents/Info.plist" "$app/Contents/Helpers/$app_computer/Contents/Info.plist")
    [[ -d $app/Contents/Library ]] && plists+=("$app"/Contents/Library/LaunchAgents/*.plist)
    plutil -lint -s "${plists[@]}"
    codesign --force "$@" "$app"/Contents/Resources/docker/bin/* \
        "$app"/Contents/Resources/docker/cli-plugins/* "$app/Contents/MacOS/hidecore"
    codesign --force "$@" --entitlements "$app_root/scripts/hidecore.entitlements" \
        "$app/Contents/MacOS/hidecored" "$app/Contents/Helpers/$app_computer"
    codesign --force "$@" "$app"
    codesign --verify --deep --strict "$app"
}
