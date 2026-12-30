#!/bin/sh
# Run inside an unpacked release on the speaker.
set -eu
cd "$(dirname "$0")"
sha256sum -c SHA256SUMS
test -s /home/micro_agent.syslog
for script in service.sh switch.sh memory.sh; do sh -n "$script"; done
./capsula-agent --probe
base=/home/capsula-rs
umask 077
mkdir -p "$base/original"
case "${1:-all}" in
    ui|player|agent) services=$1; test -x "$base/capsula-run" ;;
    all) services="ui player agent" ;;
    *) exit 2 ;;
esac
bins='capsula-run capsula-ui capsula-player capsula-agent'
if [ "$services" = agent ]; then bins=capsula-agent; fi
if [ "$services" = ui ] || [ "$services" = player ]; then
    bins=capsula-$services
    if [ ! -x "$base/capsula-agent" ]; then bins="$bins capsula-agent"; fi
fi
case " $bins " in *" capsula-agent "*) bins="$bins btoutput btoutput.LICENSE" ;; esac
for file in $bins service.sh switch.sh memory.sh; do
    cp "$file" "$base/.$file.new"
    case "$file" in capsula-*|btoutput) chmod 755 "$base/.$file.new" ;; esac
    mv "$base/.$file.new" "$base/$file"
done
for service in $services; do
    sh "$base/switch.sh" "$service"
    ./capsula-agent --probe
done
sh "$base/memory.sh"
