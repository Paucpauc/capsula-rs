#!/bin/sh
# Start the same services without installing BusyBox init scripts.
set -eu
base=/home/capsula-rs
service() {
    i="/home/capsula-rs/$1" sh "$base/service.sh" "$2"
}
player=S97micro_player.sh
ui=S98micro_ui.sh
agent=S99micro_agent.sh
case "${1:-}" in
    start)
        service "$player" start
        service "$ui" start
        service "$agent" start
        attempts=0
        until "$base/capsula-agent" --check; do
            attempts=$((attempts+1))
            [ "$attempts" -lt 20 ] || exit 1
            sleep 1
        done ;;
    stop)
        service "$agent" stop
        service "$ui" stop
        service "$player" stop ;;
    status)
        service "$player" status
        service "$ui" status
        service "$agent" status
        "$base/capsula-agent" --check ;;
    *) echo "Usage: sh stack.sh start|stop|status" >&2; exit 2 ;;
esac
