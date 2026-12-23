#!/usr/bin/env bash
# Puts the pinned docker CLI, Compose and buildx for one architecture, of macOS
# unless Linux is asked for, in DEST: DEST/bin/docker and DEST/cli-plugins/docker-{compose,buildx}, each
# checked against its pinned checksum. On macOS also DEST/bin/docker-credential-osxkeychain. Downloads are kept in
# target/docker-cli/ between runs.
# Usage: scripts/fetch-docker-cli.sh x86_64|aarch64 DEST [linux]
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
arch=$1
dest=$2
system=${3:-darwin}
. "$root/guest/versions"
. "$here/docker-cli.versions"
case $arch in
    x86_64) go_arch=amd64 ;;
    aarch64) go_arch=arm64 ;;
    *) echo "unknown architecture $arch" >&2; exit 1 ;;
esac
cache=${DOCKER_CLI_CACHE:-$root/target/docker-cli}
mkdir -p "$cache" "$dest/bin" "$dest/cli-plugins"

# fetch URL FILE SHA256: downloads once, then checks.
fetch() {
    if [[ ! -f $cache/$2 ]]; then
        curl -sSfL -o "$cache/$2.partial" "$1"
        mv "$cache/$2.partial" "$cache/$2"
    fi
    # Linux has the first, and macOS the second.
    if command -v sha256sum >/dev/null; then
        echo "$3  $cache/$2" | sha256sum -c - >/dev/null
    else
        echo "$3  $cache/$2" | shasum -a 256 -c - >/dev/null
    fi
}

case $system in
    darwin) folder=mac prefix= sum=DOCKER_CLI_SHA256_$arch ;;
    # The archive the engine comes from.
    linux) folder=linux prefix=LINUX_ sum=DOCKER_SHA256_$arch ;;
    *) echo "unknown system $system" >&2; exit 1 ;;
esac
fetch "https://download.docker.com/$folder/static/stable/$arch/docker-$DOCKER.tgz" \
    "docker-$DOCKER-$system-$arch.tgz" "${!sum}"
tar -xzf "$cache/docker-$DOCKER-$system-$arch.tgz" -C "$dest/bin" --strip-components=1 docker/docker

sum=COMPOSE_${prefix}SHA256_$arch
fetch "https://github.com/docker/compose/releases/download/v$COMPOSE/docker-compose-$system-$arch" \
    "docker-compose-$COMPOSE-$system-$arch" "${!sum}"
install -m 755 "$cache/docker-compose-$COMPOSE-$system-$arch" "$dest/cli-plugins/docker-compose"

sum=BUILDX_${prefix}SHA256_$arch
fetch "https://github.com/docker/buildx/releases/download/v$BUILDX/buildx-v$BUILDX.$system-$go_arch" \
    "buildx-$BUILDX-$system-$arch" "${!sum}"
install -m 755 "$cache/buildx-$BUILDX-$system-$arch" "$dest/cli-plugins/docker-buildx"

if [[ $system == darwin ]]; then
    sum=CREDENTIALS_SHA256_$arch
    name=docker-credential-osxkeychain
    fetch "https://github.com/docker/docker-credential-helpers/releases/download/v$CREDENTIALS/$name-v$CREDENTIALS.darwin-$go_arch" \
        "$name-$CREDENTIALS-$arch" "${!sum}"
    install -m 755 "$cache/$name-$CREDENTIALS-$arch" "$dest/bin/$name"
fi
