# The build environment for the guest's kernel and initramfs. Debian for the
# kernel toolchain and QEMU (boot-test.sh); the agent itself is built for
# musl by rustup's target.
FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      bc bison build-essential ca-certificates cpio curl e2fsprogs flex gzip \
      gcc-aarch64-linux-gnu libelf-dev libssl-dev lz4 xz-utils \
      qemu-system-arm qemu-system-x86 \
 && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --target x86_64-unknown-linux-musl --target aarch64-unknown-linux-musl
ENV PATH=/root/.cargo/bin:$PATH
