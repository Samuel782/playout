#!/bin/sh
# Genera clip e immagini di prova per il motore (solo macOS: usa gli encoder VideoToolbox).
# Uso: scripts/make-test-media.sh [cartella]   (default: testmedia/)
set -eu
OUT=${1:-testmedia}
mkdir -p "$OUT"

# Barre che scorrono + timecode: a occhio si vede subito se un frame salta.
src() { # $1=larghezza $2=altezza $3=fps $4=secondi
  echo "videotestsrc pattern=smpte horizontal-speed=8 num-buffers=$(($3 * $4)) \
    ! video/x-raw,width=$1,height=$2,framerate=$3/1 \
    ! timeoverlay time-mode=time-code font-desc=\"Sans 48\" halignment=center valignment=center"
}
audio() { # $1=secondi
  echo "audiotestsrc wave=sine freq=440 volume=0.2 num-buffers=$(($1 * 48000 / 1024)) \
    ! audio/x-raw,rate=48000,channels=2 ! avenc_aac ! mux."
}
make() { # $1=file $2=pipeline
  if [ -f "$OUT/$1" ]; then echo "c'è già: $1"; return; fi
  echo "creo $1"
  eval gst-launch-1.0 -q -e "$2" > /dev/null
}

for h in 1080 2160; do
  w=$((h / 9 * 16))
  make "h264_${h}p50.mp4" "$(src $w $h 50 8) ! vtenc_h264 bitrate=$((h * 20)) ! h264parse ! mp4mux name=mux ! filesink location=$OUT/h264_${h}p50.mp4 $(audio 8)"
  make "hevc_${h}p50.mp4" "$(src $w $h 50 8) ! vtenc_h265 bitrate=$((h * 12)) ! h265parse ! mp4mux name=mux ! filesink location=$OUT/hevc_${h}p50.mp4 $(audio 8)"
  make "prores_${h}p50.mov" "$(src $w $h 50 6) ! vtenc_prores ! video/x-prores,variant=standard ! qtmux name=mux ! filesink location=$OUT/prores_${h}p50.mov"
done
# 25p e 4:3: l'uscita deve ripetere i frame e mettere le bande.
make "h264_4x3_25p.mp4" "$(src 1440 1080 25 8) ! vtenc_h264 ! h264parse ! mp4mux name=mux ! filesink location=$OUT/h264_4x3_25p.mp4"
make "slide_4x3.png" "videotestsrc pattern=colors num-buffers=1 ! video/x-raw,width=1600,height=1200 ! pngenc ! filesink location=$OUT/slide_4x3.png"
make "foto_16x9.jpg" "videotestsrc pattern=pinwheel num-buffers=1 ! video/x-raw,width=3840,height=2160 ! jpegenc ! filesink location=$OUT/foto_16x9.jpg"
ls -lh "$OUT"
