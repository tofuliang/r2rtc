#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'usage: tools/package.sh' >&2
    exit 2
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cross_output="$root/dist/.armv7-cross-build"
output="$root/dist/r2rtc-armv7"
temporary=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-armv7-package.XXXXXX")
trap 'rm -rf "$temporary"' EXIT HUP INT TERM

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

"$root/tools/vendor/check-crypto-provenance.sh" --offline >"$temporary/crypto.json"
"$root/tools/vendor/check-native-deps.sh" --offline >"$temporary/native.json"

before="$temporary/before.txt"
for file in "$cross_output"/r2rtc.armv7.*; do
    [ -f "$file" ] && printf '%s\n' "$file"
done >"$before"

if ! "$root/tools/cross/check-armv7.sh" >"$temporary/cross.json" 2>"$temporary/cross.stderr"; then
    /bin/cat "$temporary/cross.json"
    /bin/cat "$temporary/cross.stderr" >&2
    exit 1
fi
artifact=$(python3 - "$temporary/cross.json" <<'PY'
import json
from pathlib import Path
import sys

for line in reversed(Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()):
    payload = json.loads(line)
    if payload.get("gate") == "armv7_cross_build" and payload.get("status") == "PASS":
        print(payload["elf"]["artifact_path"])
        raise SystemExit(0)
raise SystemExit("cross-build PASS result missing")
PY
)

[ -f "$artifact" ] || { printf '%s\n' 'cross-build artifact missing' >&2; exit 1; }
staging="$temporary/output/rootfs"
mkdir -p "$staging/usr/bin" "$staging/etc/init.d" "$staging/etc/r2rtc"
cp "$artifact" "$staging/usr/bin/r2rtc"
cp "$root/deploy/procd/r2rtc" "$staging/etc/init.d/r2rtc"
cp "$root/deploy/config.toml" "$staging/etc/r2rtc/config.toml"
chmod 0755 "$staging/usr/bin/r2rtc" "$staging/etc/init.d/r2rtc"
chmod 0600 "$staging/etc/r2rtc/config.toml"

manifest="$temporary/output/manifest.txt"
for relative in etc/init.d/r2rtc etc/r2rtc/config.toml usr/bin/r2rtc; do
    path="$staging/$relative"
    if [ "$(uname -s)" = Darwin ]; then
        mode=$(/usr/bin/stat -f '%Lp' "$path")
    else
        mode=$(stat -c '%a' "$path")
    fi
    printf '%s  %s  /%s\n' "$(hash_file "$path")" "$mode" "$relative"
done >"$manifest"

rm -rf "$output"
mkdir -p "$output"
cp -R "$temporary/output/." "$output/"
python3 "$root/tools/cross/inspect-armv7.py" \
    "$output/rootfs/usr/bin/r2rtc" "$temporary/native.json" >"$output/elf.json"

if ! grep -Fqx "$artifact" "$before"; then
    rm -f "$artifact"
fi
rmdir "$cross_output" 2>/dev/null || true

printf '{"status":"PASS","gate":"armv7_package","manifest_sha256":"%s","artifact_sha256":"%s"}\n' \
    "$(hash_file "$manifest")" "$(hash_file "$staging/usr/bin/r2rtc")"
