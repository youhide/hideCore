#!/bin/sh
# Builds the website's pictures of the app, from what scripts/pictures.sh drew:
#   site/assets/*.webp         every one;
#   site/assets/projects.png   one of them, which chats show for a shared link.
# Its icons are made with the app's: scripts/build-icons.sh.
#
# Usage: scripts/build-site-images.sh FOLDER, where scripts/pictures.sh put them.
# Needs cwebp.
set -eu
folder=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

mkdir -p site/assets
# Without loss they are the smaller ones, too: flat colors and text.
# Each takes a while on one processor, and so they are made side by side.
printf '%s\n' projects projects-light containers container run images \
    volumes builds pods machines activity settings |
    xargs -P 4 -I{} cwebp -quiet -lossless -z 9 "$folder/{}.png" -o "site/assets/{}.webp"
# Some chats take no WebP, and none a large file.
sips --resampleWidth 1200 "$folder/projects.png" --out site/assets/projects.png >/dev/null
ls -l site/assets
