# The build environment for the guest: Debian for the kernel toolchain, QEMU
# (boot-test.sh) and mkfs.erofs; Alpine's static apk, which installs Alpine
# packages for any architecture and checks their signatures; and rustup's
# musl targets for the agent. clang and lld build pasta for either processor.
FROM alpine:3.25 AS alpine
RUN apk add --no-cache apk-tools-static alpine-keys

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      bc bison build-essential bzip2 ca-certificates clang cpio curl e2fsprogs erofs-utils \
      flex gcc-aarch64-linux-gnu gzip libelf-dev libssl-dev lld llvm lz4 xz-utils \
      qemu-system-arm qemu-system-x86 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=alpine /sbin/apk.static /usr/local/bin/apk.static
COPY --from=alpine /usr/share/apk/keys /usr/share/apk/keys
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
ENV PATH=/root/.cargo/bin:$PATH
