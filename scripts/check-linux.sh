#!/bin/sh
# Runs clippy and the tests for Linux, in guest/Dockerfile's image: the guest
# agent is Linux-only, so the Mac's own checks never compile it. The app is
# left to CI: it needs graphics libraries that image has no other use for.
set -eu
cd "$(dirname "$0")/.."
docker build -q -t hidecore-guest-build guest >/dev/null
# Without what incremental builds and debuggers need, which would add gigabytes to
# the volume, on the computer's own disk.
# SYS_ADMIN is for the test that attacks a machine's mounts.
docker run --rm --cap-add SYS_ADMIN -v hidecore-guest-build:/build -v "$PWD:/src:ro" hidecore-guest-build sh -c '
  set -e
  cd /src
  export CARGO_TARGET_DIR=/build/target-linux
  export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
  cargo clippy --locked --workspace --exclude hidecore-ui --all-targets -- -D warnings
  cargo test --locked --workspace --exclude hidecore-ui -q
'
