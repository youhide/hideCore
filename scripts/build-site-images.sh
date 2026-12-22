#!/bin/sh
# Builds the website's pictures:
#   site/assets/*.webp         the app's own, from what scripts/pictures.sh drew;
#   site/assets/projects.png   one of them, which chats show for a shared link;
#   site/apple-touch-icon.png  180 px, site/icon.svg filling the square.
#
# Usage: scripts/build-site-images.sh FOLDER, where scripts/pictures.sh put them.
# Needs cwebp and Google Chrome (CHROME: another place for it).
set -eu
folder=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT

mkdir -p site/assets
for name in projects projects-light containers container images volumes machines activity settings; do
    cwebp -quiet -q 88 -alpha_q 100 "$folder/$name.png" -o "site/assets/$name.webp"
done
# Some chats take no WebP, and none a large file.
sips --resampleWidth 1200 "$folder/projects.png" --out site/assets/projects.png >/dev/null

# iOS and chats round the corners themselves: the tile goes past the picture's edges.
cat > "$work/icon.html" <<HTML
<!doctype html><style>body{margin:0;overflow:hidden;background:linear-gradient(#363949,#1f2029) no-repeat 0 0/180px 180px}
img{display:block;width:200px;height:200px;margin:-10px}</style><img src="icon.svg">
HTML
cp site/icon.svg "$work/"
"$chrome" --headless=new --user-data-dir="$work/chrome" --hide-scrollbars \
    --window-size=180,180 --screenshot="$PWD/site/apple-touch-icon.png" \
    "file://$work/icon.html" 2>/dev/null
ls -l site/assets site/apple-touch-icon.png
