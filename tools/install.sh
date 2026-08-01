#!/bin/sh
set -eu

if [ "$#" -ne 2 ]; then
    printf '%s\n' 'usage: tools/install.sh PACKAGE_ROOT DESTINATION_ROOT' >&2
    exit 2
fi

package=$1
destination=$2
case "$destination" in
    /*) ;;
    *) printf '%s\n' 'destination root must be absolute' >&2; exit 2 ;;
esac
case "/$destination/" in
    */../*|*/./*) printf '%s\n' 'destination root must be normalized' >&2; exit 2 ;;
esac
[ -d "$package" ] || { printf '%s\n' 'package root is missing' >&2; exit 1; }
[ ! -L "$destination" ] || { printf '%s\n' 'destination root must not be a symlink' >&2; exit 1; }

for relative in usr/bin/r2rtc etc/init.d/r2rtc; do
    source_path="$package/$relative"
    target_path="$destination/$relative"
    [ -f "$source_path" ] || { printf 'package file missing: %s\n' "$relative" >&2; exit 1; }
    [ ! -L "$target_path" ] || { printf 'unsafe target symlink: %s\n' "$relative" >&2; exit 1; }
    if [ -e "$target_path" ] && ! cmp -s "$source_path" "$target_path"; then
        printf 'conflicting installed file: %s\n' "$relative" >&2
        exit 1
    fi
done

mkdir -p "$destination/usr/bin" "$destination/etc/init.d" "$destination/etc/r2rtc"
cp "$package/usr/bin/r2rtc" "$destination/usr/bin/r2rtc"
cp "$package/etc/init.d/r2rtc" "$destination/etc/init.d/r2rtc"
chmod 0755 "$destination/usr/bin/r2rtc" "$destination/etc/init.d/r2rtc"

if [ ! -e "$destination/etc/r2rtc/config.toml" ]; then
    cp "$package/etc/r2rtc/config.toml" "$destination/etc/r2rtc/config.toml"
    chmod 0600 "$destination/etc/r2rtc/config.toml"
fi
