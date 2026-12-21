#!/bin/sh
# Runs clippy and the tests for Linux, in guest/Dockerfile's image: the guest
# agent is Linux-only, so the Mac's own checks never compile it.
set -eu
cd "$(dirname "$0")/.."
docker build -q -t hidecore-guest-build guest >/dev/null
docker run --rm -v hidecore-guest-build:/build -v "$PWD:/src:ro" hidecore-guest-build sh -c '
  set -e
  cd /src
  export CARGO_TARGET_DIR=/build/target-linux
  cargo clippy --locked --workspace --all-targets -- -D warnings
  cargo test --locked --workspace -q
'
