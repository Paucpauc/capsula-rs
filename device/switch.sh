#!/bin/sh
set -eu
base=/home/capsula-rs
case "$1" in
    player) name=S97micro_player.sh; entry=service ;;
    ui) name=S98micro_ui.sh; entry=main ;;
    agent) name=S99micro_agent.sh; entry=agent ;;
    *) exit 2 ;;
esac
dest=/etc/init.d/$name
old=$base/original/$name
has_python() {
    test -x /usr/bin/micropython && test -r "/home/microp/micro_$1/$entry.py"
}
replace() {
    cp "$1" "/etc/init.d/.$name.new"
    chmod 755 "/etc/init.d/.$name.new"
    mv "/etc/init.d/.$name.new" "$dest"
}
rollback() {
    "$dest" stop
    if [ -n "${recover:-}" ]; then
        touch "$base/$recover-python"
        replace "$base/service.sh"
    else
        replace "$old"
    fi
    "$dest" start
}
case "${2:-}" in
    python|rollback)
        has_python "$1" || { echo "MicroPython service unavailable" >&2; exit 1; } ;;
esac
if [ "${2:-}" = python ]; then
    recover=$1
    rollback
    exit
fi
if [ "${2:-}" = rollback ]; then
    test -s "$old"
    rollback
    exit
fi
test -x "$base/capsula-run"
test -s /home/micro_agent.syslog
sh -n "$base/service.sh"
if has_python "$1" && [ ! -e "$old" ]; then
    cp -p "$dest" "$old"
fi
"$dest" stop
recover=$1
if has_python "$1"; then
    trap 'rollback' EXIT
fi
rm -f "$base/$1-python"
replace "$base/service.sh"
"$dest" start
child=$(cat "/tmp/micro_$1.pid")
sleep 3
"$dest" status
test "$child" = "$(cat "/tmp/micro_$1.pid")"
grep -qx "capsula-$1" /proc/"$child"/comm
if [ "$1" = agent ]; then
    limit=15
    if [ -f /home/sherpa/start.sh ]; then limit=100; fi
    count=0
    until "$base/capsula-agent" --check; do
        count=$((count+1))
        [ "$count" -lt "$limit" ] || exit 1
        sleep 1
    done
    test "$child" = "$(cat /tmp/micro_agent.pid)"
else
    "$base/capsula-agent" --probe
fi
trap - EXIT
