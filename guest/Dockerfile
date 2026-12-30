# The build environment for the guest: Debian for the kernel toolchain, QEMU
# (boot-test.sh) and mkfs.erofs; Alpine's static apk, which installs Alpine
# packages for any architecture and checks their signatures; and rustup's
# musl targets for the agent. clang and lld build pasta for either processor. libxkbcommon is for the
# checks of the compositor (scripts/check-linux.sh). meson, ninja, Python and libexpat build the X
# server (build-x11.sh).
FROM alpine:3.25 AS alpine
RUN apk add --no-cache apk-tools-static alpine-keys

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      bc bison build-essential bzip2 ca-certificates clang cpio curl e2fsprogs erofs-utils \
      flex gcc-aarch64-linux-gnu gzip libelf-dev libexpat1-dev libssl-dev libxkbcommon-dev lld llvm \
      lz4 meson ninja-build pkgconf python3 xz-utils \
      qemu-system-arm qemu-system-x86 xfsprogs \
 && rm -rf /var/lib/apt/lists/*
COPY --from=alpine /sbin/apk.static /usr/local/bin/apk.static
COPY --from=alpine /usr/share/apk/keys /usr/share/apk/keys
# All that rust-toolchain.toml asks for: rustup would get the rest at each use, together with
# a newer Rust once there is one, which it cannot put in the place of the image's.
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --component rustfmt --component clippy \
      --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
ENV PATH=/root/.cargo/bin:$PATH
