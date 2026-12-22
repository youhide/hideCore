#!/bin/sh
# Builds the website's pictures:
#   site/assets/*.webp         the app's own, from what scripts/pictures.sh drew;
#   site/assets/projects.png   one of them, which chats show for a shared link;
#   site/tab-32.png            site/tab.svg, for browsers that take no SVG;
#   site/touch-180.png         the same, filling the square.
#
# site/tab.svg is site/icon.svg with a lighter tile: Safari puts a white plate behind an
# icon that it finds too dark for its tabs. After a change to an icon give its file a new
# name, because browsers keep the old one.
#
# Usage: scripts/build-site-images.sh [FOLDER], where scripts/pictures.sh put them.
# Without it, only the icons.
# Needs cwebp and Google Chrome (CHROME: another place for it).
set -eu
folder=${1:+$(cd "$1" && pwd)}
cd "$(dirname "$0")/.."
chrome="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT

if [ -n "$folder" ]; then
    mkdir -p site/assets
    for name in projects projects-light containers container images volumes machines activity settings; do
        cwebp -quiet -q 88 -alpha_q 100 "$folder/$name.png" -o "site/assets/$name.webp"
    done
    # Some chats take no WebP, and none a large file.
    sips --resampleWidth 1200 "$folder/projects.png" --out site/assets/projects.png >/dev/null
fi

# Usage: icon FILE SIZE, with the drawing on stdin. Chrome draws a small window wrong, so
# the icon is cut out of the middle of a large one.
icon() {
    cat > "$work/icon.svg"
    at=$(((600 - $2) / 2))
    printf '<!doctype html><img src="icon.svg" style="position:fixed;left:%spx;top:%spx;width:%spx">' \
        $at $at "$2" > "$work/icon.html"
    "$chrome" --headless=new --user-data-dir="$work/chrome" --hide-scrollbars \
        --default-background-color=00000000 --window-size=600,600 \
        --screenshot="$work/icon.png" "file://$work/icon.html" 2>/dev/null
    sips --cropToHeightWidth "$2" "$2" "$work/icon.png" --out "site/$1" >/dev/null
}
icon tab-32.png 32 < site/tab.svg
# iOS and chats round the corners themselves.
sed 's/ rx="[0-9.]*"/ rx="0"/' site/tab.svg | icon touch-180.png 180
ls -l site/*.png site/assets
