#!/usr/bin/env bash
# Whether each graphics card of this Mac can compile the shaders that draw the
# app, as scripts/build-macos.sh makes their library, and whether the library
# names a folder of this Mac.
# macOS keeps what it compiled once, for every program: a library that is broken
# works where a sound one with the same shaders ran before. So each shader gets a
# number here that no Mac has compiled.
# Usage: scripts/check-shaders.sh OUT, the folder of GPUI's build with
# shaders.metal and scene.h.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
out=$(cd "$1" && pwd -P)
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
export PATH=$here/build-macos:$PATH

perl -0pe 's/(fragment float4 \w+_fragment\([^{]*\)\s*\{)/
    sprintf("%s if (input.position.x == %d.5) { return float4(0.0); }", $1, 100000 + int(rand(4000000)))/ge' \
    "$out/shaders.metal" > "$work/shaders.metal"
if cmp -s "$out/shaders.metal" "$work/shaders.metal"; then
    echo "the shaders are written in a new way: this check has to follow" >&2
    exit 1
fi
# As GPUI's build calls them.
(
    cd "$work"
    xcrun -sdk macosx metal -gline-tables-only -mmacosx-version-min=12.0 -MO -c "$work/shaders.metal" \
        -include "$out/scene.h" -o "$work/shaders.air"
    xcrun -sdk macosx metallib "$work/shaders.air" -o "$work/shaders.metallib"
)
if strings -a "$work/shaders.metallib" | grep -E "$HOME|$work|$here"; then
    echo "the shader library names a folder of this Mac" >&2
    exit 1
fi
/usr/bin/xcrun swift "$here/build-macos/shaders.swift" "$work/shaders.metallib"
