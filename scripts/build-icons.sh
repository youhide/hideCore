#!/bin/sh
# Builds the app icons from assets/icons/hidecore.svg, as hideTerm's are made:
#   hidecore.icns  macOS, with the platform's margin around the tile;
#   hidecore.png   256 px, the tile filling the square (windows, Linux);
#   hidecore.ico   Windows, the tile filling the square, 16 to 256 px;
#   menu-bar.png   macOS's menu bar, 18 points at 2x, from menu-bar.svg.
# Rasterizes with librsvg and ImageMagick in a container; iconutil runs here.
set -eu
cd "$(dirname "$0")/.."
icons=assets/icons
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The same drawing, cropped to the tile (plus room for its shadow).
sed 's/viewBox="0 0 1024 1024"/viewBox="92 92 840 840"/' $icons/hidecore.svg > "$work/full.svg"
cp $icons/hidecore.svg "$work/mac.svg"
cp $icons/menu-bar.svg "$work/"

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
  for s in 16 24 32 48 64 128 256; do rsvg-convert -w $s -h $s full.svg -o ico-$s.png; done
  convert ico-16.png ico-24.png ico-32.png ico-48.png ico-64.png ico-128.png ico-256.png hidecore.ico
'
iconutil -c icns "$work/hidecore.iconset" -o $icons/hidecore.icns
cp "$work/hidecore.png" "$work/hidecore.ico" "$work/menu-bar.png" $icons/
ls -l $icons
