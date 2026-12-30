#!/bin/sh
set -eu
mkdir -p "$1"
cd "$1"
silence() {
    ffmpeg -nostdin -hide_banner -loglevel error -y -f lavfi -i anullsrc=r=44100:cl=stereo -t 2 "$@"
}
silence -c:a pcm_s16le test.wav
silence -c:a libmp3lame test.mp3
silence -c:a aac -f adts test.aac
silence -c:a flac test.flac
silence -c:a vorbis -strict experimental test.ogg
silence -c:a libopus test.opus
silence -c:a aac -f mpegts test.ts
printf '#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\ntest.ts\n#EXT-X-ENDLIST\n' > test.m3u8
