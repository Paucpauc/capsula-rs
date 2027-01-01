#!/bin/sh
# The agent creates its private runtime directory before launching us.
set -eu
umask 077
cache=/tmp/capsula-asr
for lib in libonnxruntime.so libsherpa-onnx-c-api.so; do
    if [ ! -s "$cache/$lib" ] || [ "$lib.xz" -nt "$cache/$lib" ]; then
        xzcat "$lib.xz" > "$cache/$lib.new"
        mv "$cache/$lib.new" "$cache/$lib"
    fi
done
export LD_LIBRARY_PATH="$cache"
exec ./stream "$1"
