#!/bin/sh
# Install under the existing S97/S98/S99 names.
# BusyBox rcS sources .sh files in a subshell with the current path in i.
script=$0
case "$script" in
    */S9?micro_*.sh|S9?micro_*.sh) ;;
    *) script=${i:-$0} ;;
esac
case "${script##*/}" in
    S97micro_player.sh) name=micro_player; entry=service; heap=16M ;;
    S98micro_ui.sh) name=micro_ui; entry=main; heap=8M ;;
    S99micro_agent.sh) name=micro_agent; entry=agent; heap=24M ;;
    *) echo "Unknown service name" >&2; exit 2 ;;
esac
runner=/home/capsula-rs/capsula-run
ui=/home/capsula-rs/capsula-ui
player=/home/capsula-rs/capsula-player
prog=/home/microp/$name/$entry.py
agent=/home/capsula-rs/capsula-agent
pidfile=/tmp/$name.pid
supfile=/tmp/${name}_supervisor.pid
export TMPDIR=/tmp MICROPYPATH=/home/microp:/usr/lib/micropython:.frozen PYTHONUNBUFFERED=1

matches() {
    case "$1" in ''|*[!0-9]*|0|1) return 1;; esac
    [ -r "/proc/$1/cmdline" ] && tr '\000' '\n' <"/proc/$1/cmdline" | grep -Fxq "$2"
}

supervised() {
    sup=$(cat "$supfile" 2>/dev/null)
    matches "$sup" "$runner" && matches "$sup" "$name"
}

running() {
    child=$(cat "$pidfile" 2>/dev/null)
    if [ "$name" = micro_ui ] && matches "$child" "$ui"; then return 0; fi
    if [ "$name" = micro_player ] && matches "$child" "$player"; then return 0; fi
    if [ "$name" = micro_agent ] && matches "$child" "$agent"; then return 0; fi
    matches "$child" "$prog" && matches "$child" /usr/bin/micropython
}

status() {
    if supervised && running; then
        echo "$name supervisor=$sup child=$child"
        return 0
    fi
    echo "$name unavailable" >&2
    return 1
}

stop() {
    if supervised; then
        kill "$sup" 2>/dev/null
        i=0
        while supervised && [ "$i" -lt 10 ]; do
            sleep 0.5
            i=$((i+1))
        done
        if supervised; then echo "$name supervisor still running" >&2; return 1; fi
    fi
    if running; then
        kill "$child" 2>/dev/null
        sleep 1
        if running; then echo "$name child still running" >&2; return 1; fi
    fi
    rm -f "$pidfile" "$supfile"
}

start() {
    if supervised; then status; return $?; fi
    if running || [ ! -x "$runner" ]; then return 1; fi
    if [ "$name" = micro_ui ] && [ ! -e /home/capsula-rs/ui-python ]; then
        [ -x "$ui" ] || return 1
        set -- "$ui"
    elif [ "$name" = micro_player ] && [ ! -e /home/capsula-rs/player-python ]; then
        [ -x "$player" ] || return 1
        set -- "$player"
    elif [ "$name" = micro_agent ] && [ ! -e /home/capsula-rs/agent-python ]; then
        [ -x "$agent" ] || return 1
        set -- "$agent"
    else
        [ -r "$prog" ] || return 1
        set -- /usr/bin/micropython -X "heapsize=$heap" "$prog"
    fi
    if [ "$name" = micro_agent ] && pgrep -x voice-agent >/dev/null 2>&1; then return 1; fi
    dest=$(cat /home/micro_agent.syslog 2>/dev/null)
    CAPSULA_RELOAD_LOG=1 "$runner" "$name" "$dest" "$@" </dev/null >/dev/null 2>&1 &
    echo "$!" >"$supfile"
    i=0
    while [ "$i" -lt 15 ]; do
        sleep 0.5
        if running; then status; return $?; fi
        supervised || break
        i=$((i+1))
    done
    stop
    return 1
}

case "$1" in
    start) start ;;
    stop) stop ;;
    status) status ;;
    restart) stop && start ;;
    *) echo "Usage: $0 {start|stop|status|restart}" >&2; exit 2 ;;
esac
