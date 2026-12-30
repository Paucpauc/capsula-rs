#!/bin/sh
# Run from a private staging directory on the /home filesystem.
set -eu
cd "$(dirname "$0")"
umask 077
test "$(id -u)" = 0
test "$(uname -m)" = aarch64
test -x /usr/bin/pactl
test -x /usr/bin/pacat
if pgrep -x voice-agent >/dev/null 2>&1; then
    echo "Stop voice-agent before installing" >&2
    exit 1
fi
paths='capsula-rs microp tinyasr a_settings.ini micro_agent.syslog'
for file in $paths; do
    if [ -e "/home/$file" ] || [ -L "/home/$file" ]; then
        echo "Already exists: /home/$file. Fresh installs only." >&2
        exit 1
    fi
done
sha256sum -c SHA256SUMS
chmod 700 capsula-rs tinyasr
chmod 755 capsula-rs/capsula-* tinyasr/stream-warm microp/micro_hal/bins/btoutput
touch tinyasr/streaming
for file in $paths; do
    mv "$file" "/home/$file"
done
echo 'Installed. Start with: sh /home/capsula-rs/stack.sh start'
