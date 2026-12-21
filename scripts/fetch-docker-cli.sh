#!/usr/bin/env bash
# Puts the pinned docker CLI, Compose and buildx for one Mac architecture in
# DEST: DEST/bin/docker and DEST/cli-plugins/docker-{compose,buildx}, each
# checked against its pinned checksum. Downloads are kept in
# target/docker-cli/ between runs.
# Usage: scripts/fetch-docker-cli.sh x86_64|aarch64 DEST
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
arch=$1
dest=$2
. "$root/guest/versions"
. "$here/docker-cli.versions"
case $arch in
    x86_64) go_arch=amd64 ;;
    aarch64) go_arch=arm64 ;;
    *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac
cache=$root/target/docker-cli
mkdir -p "$cache" "$dest/bin" "$dest/cli-plugins"

# fetch URL FILE SHA256: downloads once, then checks.
fetch() {
    if [[ ! -f $cache/$2 ]]; then
        curl -sSfL -o "$cache/$2.partial" "$1"
        mv "$cache/$2.partial" "$cache/$2"
    fi
    echo "$3  $cache/$2" | shasum -a 256 -c - >/dev/null
}

sum=DOCKER_CLI_SHA256_$arch
fetch "https://download.docker.com/mac/static/stable/$arch/docker-$DOCKER.tgz" \
    "docker-$DOCKER-$arch.tgz" "${!sum}"
tar -xzf "$cache/docker-$DOCKER-$arch.tgz" -C "$dest/bin" --strip-components=1 docker/docker

sum=COMPOSE_SHA256_$arch
fetch "https://github.com/docker/compose/releases/download/v$COMPOSE/docker-compose-darwin-$arch" \
    "docker-compose-$COMPOSE-$arch" "${!sum}"
install -m 755 "$cache/docker-compose-$COMPOSE-$arch" "$dest/cli-plugins/docker-compose"

sum=BUILDX_SHA256_$arch
fetch "https://github.com/docker/buildx/releases/download/v$BUILDX/buildx-v$BUILDX.darwin-$go_arch" \
    "buildx-$BUILDX-$arch" "${!sum}"
install -m 755 "$cache/buildx-$BUILDX-$arch" "$dest/cli-plugins/docker-buildx"
