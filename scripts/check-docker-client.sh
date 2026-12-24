#!/bin/sh
# Runs the client's tests against a real Docker engine, in guest/Dockerfile's
# image with the guest's own Docker, and the tests of the agent that need root.
# They need minutes, so neither check-linux.sh nor CI runs them. Run them after
# changing hidecore-client, or how the agent copies volumes.
#
# Usage: scripts/check-docker-client.sh [TEST…]   (a name, or part of one)
set -eu
cd "$(dirname "$0")/.."
. guest/versions
. scripts/docker-cli.versions
scripts/build-image.sh
docker run --rm --init --privileged -v hidecore-guest-build:/build -v "$PWD:/src:ro" -v /var/lib/docker \
  -e COMPOSE="$COMPOSE" -e BUILDX="$BUILDX" -e DOCKER="$DOCKER" -e SUM="$DOCKER_SHA256_x86_64" hidecore-guest-build sh -c '
  set -e
  tarball=/build/docker-$DOCKER-x86_64.tgz
  [ -f "$tarball" ] || curl -sSfL -o "$tarball" \
    "https://download.docker.com/linux/static/stable/x86_64/docker-$DOCKER.tgz"
  echo "$SUM  $tarball" | sha256sum -c - >/dev/null
  tar -xzf "$tarball" -C /usr/local/bin --strip-components=1
  # The versions of Compose and Buildx that the app has, for Linux, against
  # the checksums their releases publish.
  mkdir -p /build/docker-plugins /usr/local/lib/docker/cli-plugins
  cd /build/docker-plugins
  github=https://github.com/docker
  [ -f "compose-$COMPOSE.sum" ] || curl -sSfL -o docker-compose-linux-x86_64 \
    "$github/compose/releases/download/v$COMPOSE/docker-compose-linux-x86_64" \
    -o "compose-$COMPOSE.sum" \
    "$github/compose/releases/download/v$COMPOSE/docker-compose-linux-x86_64.sha256"
  [ -f "buildx-$BUILDX.sum" ] || curl -sSfL -o "buildx-v$BUILDX.linux-amd64" \
    "$github/buildx/releases/download/v$BUILDX/buildx-v$BUILDX.linux-amd64" \
    -o "buildx-$BUILDX.sum" "$github/buildx/releases/download/v$BUILDX/checksums.txt"
  sha256sum -c "compose-$COMPOSE.sum" >/dev/null
  grep "buildx-v$BUILDX.linux-amd64\$" "buildx-$BUILDX.sum" | sha256sum -c - >/dev/null
  install -m 755 docker-compose-linux-x86_64 /usr/local/lib/docker/cli-plugins/docker-compose
  install -m 755 "buildx-v$BUILDX.linux-amd64" /usr/local/lib/docker/cli-plugins/docker-buildx
  # A cgroup with processes of its own can give none to containers.
  mkdir /sys/fs/cgroup/tests
  for process in $(cat /sys/fs/cgroup/cgroup.procs); do
    echo "$process" > /sys/fs/cgroup/tests/cgroup.procs 2>/dev/null || true
  done
  sed "s/^/+/; s/ / +/g" /sys/fs/cgroup/cgroup.controllers > /sys/fs/cgroup/cgroup.subtree_control
  cd /src
  export CARGO_TARGET_DIR=/build/target-linux TMPDIR=/var/lib/docker
  # As in check-linux.sh, with which it shares the folder.
  export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
  export RUST_BACKTRACE=1
  # For the tests of other computers. The image, which builds the guest, does not need it.
  apt-get update -qq && apt-get install -qq -y --no-install-recommends openssh-server >/dev/null
  exec timeout 1500 cargo test --locked --no-fail-fast -p hidecore-client \
    -p hidecore-guest --lib --tests -- --ignored "$@"
' sh "$@"
