#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    printf '%s\n' 'usage: tools/uninstall.sh DESTINATION_ROOT' >&2
    exit 2
fi

destination=$1
case "$destination" in
    /*) ;;
    *) printf '%s\n' 'destination root must be absolute' >&2; exit 2 ;;
esac
case "/$destination/" in
    */../*|*/./*) printf '%s\n' 'destination root must be normalized' >&2; exit 2 ;;
esac
[ ! -L "$destination" ] || { printf '%s\n' 'destination root must not be a symlink' >&2; exit 1; }

rm -f "$destination/usr/bin/r2rtc" "$destination/etc/init.d/r2rtc"
