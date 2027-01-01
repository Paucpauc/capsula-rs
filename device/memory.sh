#!/bin/sh
total=0
report() {
    [ -r "/proc/$1/smaps" ] || return 0
    size=0
    for v in $(grep '^Pss:' "/proc/$1/smaps" | tr -s ' ' | cut -d' ' -f2); do
        size=$((size + v))
    done
    total=$((total + size))
    echo "$2 $1 $(cat /proc/$1/comm) $size KiB"
}
for f in /tmp/micro_agent*.pid /tmp/micro_player*.pid /tmp/micro_ui*.pid; do
    [ -f "$f" ] && report "$(cat "$f")" "$f"
done
echo "Services PSS $total KiB"
for path in /proc/[0-9]*/exe; do
    case "$(readlink "$path")" in
        */sherpa/stream)
            pid=${path#/proc/}
            report "${pid%/exe}" Sherpa ;;
        */tinyasr/stream|*/tinyasr/stream-warm|*/tinyasr/context)
            pid=${path#/proc/}
            report "${pid%/exe}" TinyASR ;;
    esac
done
echo "Total PSS $total KiB"
grep MemAvailable /proc/meminfo
