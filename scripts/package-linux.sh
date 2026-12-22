#!/usr/bin/env bash
# Packages hideCore for Linux in dist/: a .deb, an .rpm, an AppImage, and the
# sources that go with them (ADR 0025, ADR 0029). Everything is built in a
# container (packaging/linux/Dockerfile), for the oldest systems it runs on.
# Usage: scripts/package-linux.sh VERSION GUEST_DIR [ARCH]
#   GUEST_DIR  what scripts/fetch-guest.sh made
#   ARCH       x86_64 or aarch64: this computer's unless given. Another one than
#              its own needs Docker to run programs for it, slowly.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$1
guest=$(cd "$2" && pwd)
arch=${3:-$(uname -m | sed 's/^arm64$/aarch64/')}
case $arch in
    x86_64) platform=linux/amd64 ;;
    aarch64) platform=linux/arm64 ;;
    *) echo "unknown architecture: $arch" >&2; exit 1 ;;
esac
mkdir -p dist

docker build -q --platform "$platform" -t "hidecore-package-$arch" packaging/linux >/dev/null
docker run --rm --platform "$platform" \
    -v "$PWD:/src:ro" -v "$guest:/guest:ro" -v "$PWD/dist:/dist" \
    -v "hidecore-package-$arch:/build" -e "OWNER=$(id -u):$(id -g)" \
    "hidecore-package-$arch" /src/packaging/linux/package.sh "$version"
