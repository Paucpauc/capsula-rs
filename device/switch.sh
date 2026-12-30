#!/bin/sh
set -eu
base=/home/capsula-rs
case "$1" in
    player) name=S97micro_player.sh ;;
    ui) name=S98micro_ui.sh ;;
    agent) name=S99micro_agent.sh ;;
    *) exit 2 ;;
esac
dest=/etc/init.d/$name
old=$base/original/$name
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
if [ ! -e "$old" ]; then
    cp -p "$dest" "$old"
fi
"$dest" stop
recover=$1
trap 'rollback' EXIT
rm -f "$base/$1-python"
replace "$base/service.sh"
"$dest" start
child=$(cat "/tmp/micro_$1.pid")
sleep 3
"$dest" status
test "$child" = "$(cat "/tmp/micro_$1.pid")"
grep -qx "capsula-$1" /proc/"$child"/comm
if [ "$1" = agent ]; then
    count=0
    until "$base/capsula-agent" --check; do
        count=$((count+1))
        [ "$count" -lt 15 ] || exit 1
        sleep 1
    done
    test "$child" = "$(cat /tmp/micro_agent.pid)"
else
    "$base/capsula-agent" --probe
fi
trap - EXIT
