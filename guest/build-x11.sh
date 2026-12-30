#!/bin/sh
# Builds what X11 programs in the guest need to have windows (ADR 0040, 6), static, inside
# guest/Dockerfile's image, with the repository at /src: Xwayland, xwayland-satellite and
# xkbcomp. Their sources and checksums are in crates/hidecore-licenses/known.toml, which
# they are handed on with.
# Usage: build-x11.sh x86_64|arm64 OUT_DIR
set -eu
arch=$1
here=$(cd "$(dirname "$0")" && pwd)
. "$here/versions"
mkdir -p "$2"
out=$(cd "$2" && pwd)

case $arch in
  x86_64) cpu=x86_64 ;;
  arm64) cpu=aarch64 ;;
  *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac
build=${BUILD_DIR:-/build}/x11-$arch
# With what else was fetched, which the workflow keeps.
archives=${BUILD_DIR:-/build}/licenses/linked
rm -rf "$build"
mkdir -p "$build/src" "$build/log" "$build/lib/pkgconfig" "$archives"

# What it is built for, from Alpine, every package's signature checked: its C library, the
# headers of the kernel and of the X protocol, and three small libraries.
root=$build/root
apk.static --quiet --root "$root" --arch "$cpu" --initdb --no-cache --no-scripts \
  --keys-dir "${APK_KEYS:-/usr/share/apk/keys}/$cpu" \
  --repository "https://dl-cdn.alpinelinux.org/alpine/v$ALPINE/main" \
  --repository "https://dl-cdn.alpinelinux.org/alpine/v$ALPINE/community" \
  add compiler-rt libdrm-dev libffi-dev libmd-dev libxshmfence-dev linux-headers musl-dev \
  wayland-protocols xcb-proto xorgproto xtrans zlib-dev zlib-static
lib=$root/usr/lib
find "$lib" -name '*.so' -delete
builtins=$(find "$lib" -name 'libclang_rt.builtins*.a')

# A compiler for it, that sees nothing of this image. Each program is one file, with an address
# of its own at each start, and without what it does not use.
export CC="$build/cc" AR=llvm-ar RANLIB=llvm-ranlib STRIP=llvm-strip
cat > "$CC" <<EOF
#!/bin/sh
links=yes
for one in "\$@"; do
  case \$one in
    -c | -E | -S | -M | -MM) links=no ;;
    # Only checks of a build ask for one.
    -shared) links=shared ;;
  esac
done
set -- --target=$cpu-alpine-linux-musl --sysroot=$root -nostdinc \\
  -isystem $(clang -print-resource-dir)/include -isystem $root/usr/include \\
  -I$build/include -I$root/usr/include/libdrm -Os -fPIE -ffunction-sections -fdata-sections \\
  -fstack-protector-strong -Wno-unused-command-line-argument "\$@"
case \$links in
  no) exec clang "\$@" ;;
  shared) exec clang -nostdlib -fuse-ld=lld "\$@" ;;
esac
exec clang -static-pie -nostdlib -fuse-ld=lld -Wl,--gc-sections -Wl,-z,now -L$build/lib -L$lib \\
  $lib/rcrt1.o $lib/crti.o "\$@" $lib/libc.a $builtins $lib/crtn.o
EOF
chmod +x "$CC"

# What the packages say of themselves, with where they are.
export PKG_CONFIG_LIBDIR="$build/lib/pkgconfig"
for file in "$lib"/pkgconfig/*.pc "$root"/usr/share/pkgconfig/*.pc; do
  sed "s|^\([a-z_]*\)=/|\1=$root/|; s|=\${pc_sysrootdir}|=|" "$file" \
    > "$PKG_CONFIG_LIBDIR/${file##*/}"
done
# Of these their headers are wanted, and nothing of what they are for: that is 3D.
rm "$PKG_CONFIG_LIBDIR/xshmfence.pc" "$PKG_CONFIG_LIBDIR"/libdrm*.pc

# Runs a step. What it says is of use only if it fails.
quietly() {
  name=$1
  shift
  "$@" > "$build/log/$name" 2>&1 || {
    echo "building $name:" >&2
    grep -i -B2 -A8 'error' "$build/log/$name" | head -40 >&2
    tail -20 "$build/log/$name" >&2
    exit 1
  }
}

# Unpacks the sources of $1, checked, to src/$1.
unpack() {
  pinned=$(sed -n "s|.*url = \"\([^\"]*/$1-[0-9][^\"]*\)\", sha256 = \"\([0-9a-f]*\)\".*|\1 \2|p" \
    "$here/../crates/hidecore-licenses/known.toml")
  url=${pinned% *}
  archive=$archives/${url##*/}
  [ -f "$archive" ] || curl -sSfL --retry 4 --retry-all-errors -o "$archive" "$url"
  echo "${pinned#* }  $archive" | sha256sum -c - > /dev/null
  mkdir "$build/src/$1"
  tar -xf "$archive" -C "$build/src/$1" --strip-components=1
}

configured() {
  name=$1
  shift
  unpack "$name"
  quietly "$name" sh -ec '
    cd "$1"
    shift
    ./configure --quiet "$@"
    make -s -j"$(nproc)"
    make -s install' sh "$build/src/$name" \
    --host="$cpu-alpine-linux-musl" --prefix="$build" --enable-static --disable-shared "$@"
}

cat > "$build/cross" <<EOF
[binaries]
c = '$CC'
ar = 'llvm-ar'
strip = 'llvm-strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'linux'
cpu_family = '$cpu'
cpu = '$cpu'
endian = 'little'
[built-in options]
prefer_static = true
EOF
with_meson() {
  name=$1
  shift
  unpack "$name"
  quietly "$name" sh -ec '
    source=$1
    shift
    meson setup --prefix "$PREFIX" --libdir lib --default-library static --buildtype plain \
      --cross-file "$PREFIX/cross" "$@" "$source/built" "$source"
    ninja -C "$source/built" install' sh "$build/src/$name" "$@"
}
export PREFIX="$build"

# What reads Wayland's protocols runs here, and is as new as they are.
unpack wayland
mkdir "$build/here"
printf '%s\n' '#define WAYLAND_VERSION "1"' > "$build/here/wayland-version.h"
quietly wayland-scanner cc -o "$build/here/wayland-scanner" -I"$build/here" \
  "$build/src/wayland/src/scanner.c" "$build/src/wayland/src/wayland-util.c" -lexpat
cat > "$PKG_CONFIG_LIBDIR/wayland-scanner.pc" <<EOF
bindir=$build/here
pkgdatadir=$build/share/wayland
wayland_scanner=$build/here/wayland-scanner
Name: Wayland Scanner
Description: Wayland scanner
Version: $(sed -n "s/.*version: '\([0-9.]*\)'.*/\1/p" "$build/src/wayland/meson.build" | head -1)
EOF
rm -r "$build/src/wayland"
PKG_CONFIG_PATH_FOR_BUILD=$PKG_CONFIG_LIBDIR with_meson wayland \
  -Dtests=false -Ddocumentation=false -Ddtd_validation=false -Dscanner=false

# The library of X clients.
export PKG_CONFIG="pkg-config --static"
sed -i "s|^pythondir=.*|pythondir=$(echo "$lib"/python3*/site-packages)|" \
  "$PKG_CONFIG_LIBDIR/xcb-proto.pc"
configured libXau
configured libxcb --disable-devel-docs --without-doxygen
CFLAGS="-include sys/ioctl.h" configured libX11 --disable-specs --without-xmlto --without-fop \
  --disable-malloc0returnsnull --disable-loadable-i18n --disable-loadable-xcursor \
  --disable-xthreads --disable-ipv6 --disable-tcp-transport --disable-composecache \
  --with-keysymdefdir="$root/usr/include/X11"

# The X server. It has no 3D, no network and no screen of its own.
configured libfontenc
configured libXfont2 --disable-freetype --disable-fc --disable-pcfformat --disable-bdfformat \
  --disable-snfformat --disable-devel-docs
with_meson libxkbfile
unpack libxcvt
quietly libxcvt sh -ec '
  cd "$1"
  "$CC" -Iinclude -c -o xcvt.o lib/libxcvt.c
  llvm-ar rcs "$PREFIX/lib/libxcvt.a" xcvt.o
  cp -r include/libxcvt "$PREFIX/include/"' sh "$build/src/libxcvt"
cat > "$PKG_CONFIG_LIBDIR/libxcvt.pc" <<EOF
Name: libxcvt
Description: modes of screens
Version: 0.1.3
Libs: -L$build/lib -lxcvt
Cflags: -I$build/include
EOF
neon=
[ "$cpu" != aarch64 ] || neon=-Da64-neon=enabled
with_meson pixman -Dtests=disabled -Ddemos=disabled -Dopenmp=disabled -Dgtk=disabled \
  -Dlibpng=disabled $neon
no=
for option in glamor glx xwayland_ei xvfb xdmcp xdm-auth-1 secure-rpc ipv6 input_thread \
  systemd_notify dpms xace xselinux xv mitshm dri3 drm libdecor xf86bigfont docs devel-docs \
  docs-pdf; do
  no="$no -D$option=false"
done
# It leaves its layouts' results in the one folder that it can write to.
with_meson xwayland $no -Dsha1=libmd \
  -Dxkb_dir=/usr/libexec/x11/xkb -Dxkb_bin_dir=/usr/libexec/x11 -Dxkb_output_dir=/mnt

# The other two are X clients.
configured xcb-util
configured xcb-util-image
configured xcb-util-renderutil
configured xcb-util-cursor
configured xkbcomp --with-xkb-config-root=/usr/libexec/x11/xkb

unpack xwayland-satellite
patch -s -d "$build/src/xwayland-satellite" -p1 --fuzz=0 < "$here/x11/xwayland-satellite.patch"
libraries=
for one in xcb-xfixes xcb-render-util xcb-image xcb-util xcb-render xcb-shm xcb Xau; do
  libraries="$libraries -l static=$one"
done
satellite() {
  cd "$build/src/xwayland-satellite"
  # Not the folder this was built in, which nobody else has.
  export RUSTFLAGS="-C target-feature=+crt-static -C link-self-contained=yes -C linker=rust-lld \
    -L native=$build/lib $libraries --remap-path-prefix=$build=/build \
    --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
  export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
    CARGO_PROFILE_RELEASE_PANIC=abort CARGO_PROFILE_RELEASE_STRIP=symbols \
    CARGO_PROFILE_RELEASE_OPT_LEVEL=s
  # It would ask Git, which knows only ours.
  export VERGEN_IDEMPOTENT=1 VERGEN_GIT_DESCRIBE="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
  export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_ALL_STATIC=1 PKG_CONFIG=pkg-config
  export CARGO_TARGET_DIR="$build/target"
  # cc is for programs that run here while it is built.
  env -u CC -u AR cargo build --release --locked --target "$cpu-unknown-linux-musl"
}
quietly xwayland-satellite satellite

llvm-strip -o "$out/Xwayland" "$build/bin/Xwayland"
llvm-strip -o "$out/xkbcomp" "$build/bin/xkbcomp"
cp "$build/target/$cpu-unknown-linux-musl/release/xwayland-satellite" "$out/"
ls -l "$out"
