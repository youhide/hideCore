#!/bin/sh
# Builds the app icons from assets/icons/hidecore.svg, as hideTerm's are made:
#   hidecore.icns  macOS, with the platform's margin around the tile;
#   hidecore.png   256 px, the tile filling the square (windows, Linux);
#   hidecore.ico   Windows, the tile filling the square, 16 to 256 px;
#   menu-bar.png   macOS's menu bar, 18 points at 2x, from menu-bar.svg;
#   site/tile-32.png   site/tile.svg, for browsers that take no SVG;
#   site/tile-180.png  the same, filling the square: iOS and chats round the
#                      corners themselves.
#
# site/tile.svg is site/logo.svg with a lighter tile: Safari puts a white plate behind an
# icon that it finds too dark for its tabs. After a change to an icon of the website give
# its file a new name, because browsers keep the old one.
# Rasterizes with librsvg and ImageMagick in a container; iconutil runs here.
set -eu
cd "$(dirname "$0")/.."
icons=assets/icons
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The same drawing, cropped to the tile, without the shadow that the crop would cut.
sed -e 's/viewBox="0 0 1024 1024"/viewBox="92 92 840 840"/' -e '/filter="url(#shadow)"/d' \
    $icons/hidecore.svg > "$work/full.svg"
cp $icons/hidecore.svg "$work/mac.svg"
cp $icons/menu-bar.svg site/tile.svg "$work/"
sed 's/ rx="[0-9.]*"/ rx="0"/' site/tile.svg > "$work/square.svg"

docker run --rm -v "$work:/w" debian:stable-slim sh -c '
  set -e
  apt-get update -qq >/dev/null && apt-get install -y -qq librsvg2-bin imagemagick >/dev/null
  cd /w && mkdir -p hidecore.iconset
  for s in 16 32 128 256 512; do
    rsvg-convert -w $s -h $s mac.svg -o hidecore.iconset/icon_${s}x${s}.png
    rsvg-convert -w $((s*2)) -h $((s*2)) mac.svg -o hidecore.iconset/icon_${s}x${s}@2x.png
  done
  rsvg-convert -w 256 -h 256 full.svg -o hidecore.png
  rsvg-convert -w 36 -h 36 menu-bar.svg -o menu-bar.png
  rsvg-convert -w 32 -h 32 tile.svg -o tile-32.png
  rsvg-convert -w 180 -h 180 square.svg -o tile-180.png
  for s in 16 24 32 48 64 128 256; do rsvg-convert -w $s -h $s full.svg -o ico-$s.png; done
  convert ico-16.png ico-24.png ico-32.png ico-48.png ico-64.png ico-128.png ico-256.png hidecore.ico
'
iconutil -c icns "$work/hidecore.iconset" -o $icons/hidecore.icns
cp "$work/hidecore.png" "$work/hidecore.ico" "$work/menu-bar.png" $icons/
cp "$work/tile-32.png" "$work/tile-180.png" site/
ls -l $icons site/tile-*
