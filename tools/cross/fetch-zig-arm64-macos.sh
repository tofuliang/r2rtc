#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    printf '%s\n' 'usage: fetch-zig-arm64-macos.sh <destination>' >&2
    exit 2
fi

destination=$1
url=https://ziglang.org/download/0.14.1/zig-aarch64-macos-0.14.1.tar.xz
archive_bytes=45903552
part_bytes=5737944
pids=
index=0

cleanup() {
    /bin/rm -f "$destination".part.*
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM

while [ "$index" -lt 8 ]; do
    start=$((index * part_bytes))
    end=$((start + part_bytes - 1))
    [ "$end" -lt "$archive_bytes" ] || end=$((archive_bytes - 1))
    curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
        --connect-timeout 30 --max-time 600 --range "$start-$end" \
        "$url" --output "$destination.part.$index" &
    pids="$pids $!"
    index=$((index + 1))
done

download_ok=true
for pid in $pids; do
    if ! wait "$pid"; then
        download_ok=false
    fi
done

if [ "$download_ok" = false ]; then
    printf '%s\n' '{"schema_version":1,"status":"BLOCKED","gate":"armv7_cross_build","error":"official Zig distribution retrieval failed","endpoint":"https://ziglang.org/download/0.14.1/zig-aarch64-macos-0.14.1.tar.xz"}'
    exit 1
fi

/bin/cat "$destination.part.0" "$destination.part.1" "$destination.part.2" "$destination.part.3" \
    "$destination.part.4" "$destination.part.5" "$destination.part.6" "$destination.part.7" >"$destination"
