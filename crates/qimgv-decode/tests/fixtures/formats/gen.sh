#!/bin/sh
# Regenerates the M7 format corpus: 64x48 solid red stills and 3-frame 100 ms animations.
set -e
cd "$(dirname "$0")"
magick -size 64x48 xc:'#ff0000' red.png
for f in webp bmp tga ico qoi ppm; do magick red.png red.$f; done
# Truecolor: the image crate does not decode palette TIFFs (a recorded gap versus Qt).
magick red.png -type TrueColor -depth 8 red.tiff
avifenc -q 90 -s 8 red.png red.avif >/dev/null
heif-enc -q 90 red.png -o red.heic >/dev/null
cjxl -q 95 red.png red.jxl >/dev/null 2>&1
cat > red.svg <<'SVG'
<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48"><rect width="64" height="48" fill="#ff0000"/></svg>
SVG
magick -delay 10 -size 64x48 xc:'#ff0000' xc:'#00ff00' xc:'#0000ff' -loop 0 anim.gif
magick -delay 10 -size 64x48 xc:'#ff0000' xc:'#00ff00' xc:'#0000ff' -loop 0 -define webp:lossless=true anim.webp
ffmpeg -loglevel error -y -i anim.gif -plays 0 -f apng anim.apng
cjxl anim.apng anim.jxl >/dev/null 2>&1
rm red.png
