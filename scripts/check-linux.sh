#!/bin/sh
# Runs clippy and the tests for Linux, in guest/Dockerfile's image: the guest
# agent is Linux-only, so the Mac's own checks never compile it. The app is
# left to CI: it needs graphics libraries that image has no other use for.
set -eu
cd "$(dirname "$0")/.."
scripts/build-image.sh
# Without what incremental builds and debuggers need, which would add gigabytes to
# the volume, on the computer's own disk.
# SYS_ADMIN is for the test that attacks a machine's mounts, SYS_PTRACE for the one that looks at what
# another user's process has left.
docker run --rm --cap-add SYS_ADMIN --cap-add SYS_PTRACE -v hidecore-guest-build:/build -v "$PWD:/src:ro" hidecore-guest-build sh -c '
  set -e
  cd /src
  export CARGO_TARGET_DIR=/build/target-linux
  export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
  # On a disk as machines have it: on the overlayfs of a container, nobody can make the files that
  # say in an overlayfs that one is gone.
  TMPDIR=$(mktemp -d -p /build)
  # Tests that become another user go through it.
  chmod 755 $TMPDIR
  export TMPDIR
  trap "rm -rf $TMPDIR" EXIT
  cargo clippy --locked --workspace --exclude hidecore-ui --all-targets -- -D warnings
  # By itself: its window has all in the same build look for the system Wayland library, which the
  # image does not have.
  cargo test --locked --workspace --exclude hidecore-ui --exclude hidecore-computer -q
  cargo test --locked -p hidecore-computer -q
'
