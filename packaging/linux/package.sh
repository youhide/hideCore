#!/usr/bin/env bash
# Builds and packs hideCore for this container's processor: what
# scripts/package-linux.sh runs. The sources are in /src, the guests in /guest,
# the packages go to /dist, and /build is kept from one run to the next.
# Usage: package.sh VERSION
set -euo pipefail
cd /src

version=$1
arch=$(uname -m)
case $arch in
    x86_64) deb_arch=amd64 machine='\x3e' ;;
    aarch64) deb_arch=arm64 machine='\xb7' ;;
    *) echo "unknown architecture: $arch" >&2; exit 1 ;;
esac
grep -qx "version = \"$version\"" Cargo.toml || { echo "Cargo.toml is not at $version" >&2; exit 1; }
guest=/guest/$arch
for file in base.img licenses.json pasta; do
    [[ -s $guest/$file ]] || { echo "no $file in $guest" >&2; exit 1; }
done
. guest/versions
here=/src/packaging/linux
id=io.github.youhide.hidecore

export CARGO_HOME=/build/cargo CARGO_TARGET_DIR=/build/target
export DOCKER_CLI_CACHE=/build/docker-cli
# Rustup's own programs stay in the image.
export RUSTUP_HOME=/root/.rustup
musl=$arch-unknown-linux-musl
# The app by itself: beside it the daemon would get the app's way to speak Wayland, which is a C
# library that a server may not have, and that keeps a desktop's own words to itself.
cargo build --locked --release -p hidecore-cli -p hidecore-daemon
cargo build --locked --release -p hidecore-ui
cargo build --locked --release -p hidecore-computer
cargo build --locked --release -p hidecore-appimage --target "$musl"
built=$CARGO_TARGET_DIR/release

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# hideCore's folder, the same in every package.
root=$work/root
app=$root/usr/lib/hidecore
install -d "$app/bin" "$app/guest"
install -m755 "$built/hidecore" "$built/hidecored" "$built/hidecore-ui" \
    "$built/hidecore-computer" "$app/bin/"
for file in "$guest"/pasta*; do
    printf "$machine" | cmp -s - <(dd if="$file" bs=1 skip=18 count=1 status=none) \
        || { echo "$file is for another processor" >&2; exit 1; }
    install -m755 "$file" "$app/guest/"
done
# The VM's base system, unpacked, and the agent that is in it.
fsck.erofs --extract="$work/base" "$guest/base.img" >/dev/null
install -m755 "$work/base/sbin/hidecore-guest" "$app/guest/"
# What shows windows on a Mac (ADR 0040): here a program speaks to the user's own desktop.
# The list of licenses names it all the same.
for one in usr/bin/hidecore-compositor usr/libexec/x11; do
    [[ -e $work/base/$one ]] || { echo "no $one in the base system" >&2; exit 1; }
    rm -r "${work:?}/base/$one"
done
tar -C "$work/base" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - . \
    | gzip -9n > "$app/guest/base.tar.gz"
scripts/fetch-docker-cli.sh "$arch" "$app/docker" linux

# The licenses of everything in it, for the app to show, and the sources they
# ask for. It fails if any of it is unaccounted for (ADR 0025).
name=hideCore-$version-linux-$arch-sources
mkdir "$work/$name"
for folder in /guest/sources/*/; do
    # The computer has a kernel of its own.
    [[ $folder == */linux/ ]] || cp -R "$folder" "$work/$name/"
done
cargo run --quiet --locked --release -p hidecore-licenses -- \
    --cache /build/licenses --sources "$work/$name" linux "$app" --guest "$guest" \
    --target "$arch-unknown-linux-gnu" --alpine "$ALPINE" --passt "$PASST"
tar -cf "/dist/$name.tar" -C "$work" "$name"

# What a system has around it.
share=$root/usr/share
install -d "$root/usr/bin"
ln -s ../lib/hidecore/bin/hidecore "$root/usr/bin/hidecore"
install -Dm644 "$here/hidecore.service" "$root/usr/lib/systemd/user/hidecore.service"
install -Dm644 "$here/hidecore.toml" "$root/usr/lib/oxinit/user-units/hidecore.toml"
install -Dm644 "$here/$id.desktop" "$share/applications/$id.desktop"
install -Dm644 assets/icons/hidecore.png "$share/icons/hicolor/256x256/apps/$id.png"
install -Dm644 assets/icons/hidecore.svg "$share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 LICENSE-MIT "$share/doc/hidecore/LICENSE-MIT"
install -Dm644 LICENSE-APACHE "$share/doc/hidecore/LICENSE-APACHE"

# A template with the lines that have everyone's hideCore leave.
fill() {
    sed -e "/^@LEAVE@$/{r $here/leave.sh" -e "d}" "$1"
}

# .rpm, for Fedora, openSUSE and the like. The libraries come out of the
# programs; Vulkan is opened at run time.
rpm=$work/rpm
mkdir -p "$rpm"
fill "$here/hidecore.spec.in" | sed -e "s|@VERSION@|${version//-/\~}|" -e "s|@ROOT@|$root|" \
    > "$rpm/hidecore.spec"
rpmbuild --quiet --define "_topdir $rpm" --define "_build_id_links none" \
    --define "_binary_payload w9.zstdio" --target "$arch" -bb "$rpm/hidecore.spec"
cp "$rpm/RPMS/$arch"/hidecore-*.rpm "/dist/hidecore-$version-1.$arch.rpm"

# AppImage: hideCore's own program in front, which copies the folder to the
# user's (crates/hidecore-appimage), and what other programs show it with.
image=$work/image
mkdir -p "$image/usr/lib"
cp -a "$app" "$image/usr/lib/"
cp -a "$share" "$image/usr/"
# The version is what an update looks for in it (crates/hidecore-update).
sed "s|^Exec=.*|Exec=hidecore|" "$here/$id.desktop" > "$image/$id.desktop"
echo "X-AppImage-Version=$version" >> "$image/$id.desktop"
cp "$image/$id.desktop" "$image/usr/share/applications/"
cp assets/icons/hidecore.png "$image/$id.png"
ln -s "$id.png" "$image/.DirIcon"
file=/dist/hideCore-$version-$arch.AppImage
cp "$CARGO_TARGET_DIR/$musl/release/hidecore-appimage" "$file"
strip "$file"
# What says that a program is an AppImage of the second kind.
printf 'AI\x02' | dd of="$file" bs=1 seek=8 conv=notrunc status=none
mksquashfs "$image" "$work/squashfs" -comp gzip -b 1M -all-root -no-xattrs -quiet -no-progress
cat "$work/squashfs" >> "$file"
chmod 755 "$file"
[[ $("$file" --appimage-offset) == $(($(stat -c %s "$file") - $(stat -c %s "$work/squashfs"))) ]]

# .deb, for Debian, Ubuntu and the like: with AppArmor's profile, which Ubuntu
# asks for. It is no configuration file, or it would outlive the package.
install -Dm644 "$here/apparmor-hidecore" "$root/etc/apparmor.d/hidecore"
install -d "$root/DEBIAN"
# What a hideOS of its own needs (ADR 0050). apt names it and does not install it.
suggests=
[[ $arch != x86_64 ]] || suggests="
Suggests: qemu-system-x86, qemu-system-modules-opengl, ovmf"
# The C library our programs ask for.
libc=$(objdump -T "$app"/bin/* | sed -n 's/.*GLIBC_\([0-9.]*\).*/\1/p' | sort -Vu | tail -1)
cat > "$root/DEBIAN/control" <<CONTROL
Package: hidecore
Version: ${version//-/\~}
Section: admin
Priority: optional
Architecture: $deb_arch
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Depends: libc6 (>= $libc), systemd, dbus-user-session, uidmap, libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libxcb1, libx11-xcb1, libwayland-client0, libxcursor1, libxi6, libvulkan1$suggests
Maintainer: hideCore contributors <noreply@github.com>
Homepage: https://github.com/youhide/hideCore
Description: Docker containers without a virtual machine and without root
 hideCore runs Docker for a user, in namespaces of their own: no virtual
 machine, no root, and nothing of the computer's own is changed. With an app
 for containers, images, volumes and builds, and a command line.
CONTROL
install -m755 "$here/deb/postinst" "$root/DEBIAN/postinst"
fill "$here/deb/prerm.in" > "$root/DEBIAN/prerm"
chmod 755 "$root/DEBIAN/prerm"
dpkg-deb --root-owner-group --build "$root" "/dist/hidecore_${version}_$deb_arch.deb" >/dev/null

chown "$OWNER" /dist/*
ls -l /dist
