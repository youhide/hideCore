#!/usr/bin/env bash
# Draws the pictures of the app for the website: runs two example projects, two
# machines and an example in Kubernetes in the running hideCore, lets the app draw itself, and takes all of it away.
#
# Usage: scripts/pictures.sh FOLDER
#   FOLDER: where the pictures go.
# It needs kubectl, and a hideCore with nothing else in it: whatever is there would be in the
# pictures. CARGO_TARGET_DIR moves target/, as it does for cargo.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$1"
folder=$(cd "$1" && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
hidecore=$target/debug/hideCore.app/Contents/MacOS/hidecore
export DOCKER_HOST=unix://$HOME/.hidecore/run/docker.sock

"$hidecore" start
if [[ -n $(docker ps --all --quiet) ]]; then
    echo "there are containers in this hideCore already" >&2
    exit 1
fi
# Not from the repository: on another disk macOS would ask for a permission first.
work=/tmp/hidecore-pictures
cp -R "$root/scripts/pictures" "$work"
clean() {
    local project name
    for project in shop blog; do
        docker compose --file "$work/$project/compose.yaml" \
            down --volumes --rmi all --timeout 1 || true
    done
    for name in ubuntu fedora; do "$hidecore" machine delete "$name" --yes || true; done
    "$hidecore" kubernetes off --delete --yes || true
    rm -r "$work"
}
trap clean EXIT

for project in shop blog; do
    docker compose --file "$work/$project/compose.yaml" up --detach --build
done
# A folder of its own: the settings' are the home folder, with the user's name in it.
for name in ubuntu fedora; do
    "$hidecore" machine create "$name" --share "$work/shop" --keep-running
done

"$hidecore" kubernetes on
kubernetes() { kubectl --context hidecore --namespace shop "$@"; }
kubernetes create namespace shop
kubernetes apply --filename "$work/cluster/shop.yaml"
for what in deployment/web deployment/cache statefulset/db; do
    kubernetes rollout status "$what" --timeout 5m
done

cargo build --manifest-path "$root/Cargo.toml" -p hidecore-ui --features pictures
HIDECORE_PICTURES=$folder "$target/debug/hidecore-ui"
