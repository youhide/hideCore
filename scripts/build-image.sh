#!/bin/sh
# Makes the image that Linux is built and checked in, from guest/Dockerfile, unless the one
# that is there was made from the same file. `docker build` alone would ask Docker Hub about
# its base images each time, and Docker Hub counts that: after too many it refuses.
set -eu
cd "$(dirname "$0")/.."
image=hidecore-guest-build
label=io.github.youhide.hidecore.dockerfile
made_from=$(git hash-object guest/Dockerfile)
there=$(docker image inspect --format "{{index .Config.Labels \"$label\"}}" "$image" 2>/dev/null || true)
[ "$there" = "$made_from" ] ||
  docker build -q --label "$label=$made_from" -t "$image" guest >/dev/null
