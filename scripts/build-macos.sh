#!/usr/bin/env bash
# Builds hideCore's programs for both of Apple's processors, as a release has
# them: with no path of the Mac that built them inside. A Rust program keeps the
# path of its source files for its error messages, and a shader library that of
# the shaders and of the compiler. The programs are in
# target/{aarch64,x86_64}-apple-darwin/release.
# CARGO_TARGET_DIR moves target/, as it does for cargo.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
root=$(dirname "$here")

# Of two that match, the compiler takes the last. Cargo's own `trim-paths` does
# this once it is stable. The encoded form, as a folder's name may have a space.
flags=(
    --remap-path-prefix "$HOME=/home"
    --remap-path-prefix "$root=/hidecore"
    --remap-path-prefix "${RUSTUP_HOME:-$HOME/.rustup}=/rustup"
    --remap-path-prefix "${CARGO_HOME:-$HOME/.cargo}=/cargo"
)
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; echo "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS
# An xcrun that keeps those of the shader library out, which GPUI's build makes with it.
export PATH=$here/build-macos:$PATH

cd "$root"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$target"
    # Cargo does not know which xcrun made the library that it kept.
    cargo clean --release --target "$target" -p gpui_platform_apple
    cargo build --release --locked --target "$target" -p hidecore-cli -p hidecore-daemon -p hidecore-ui \
        -p hidecore-computer -p hidecore-screen
    library=$(find "${CARGO_TARGET_DIR:-target}/$target/release/build" -path '*gpui_platform_apple*' -name shaders.metallib)
    scripts/check-shaders.sh "$(dirname "$library")"
done
