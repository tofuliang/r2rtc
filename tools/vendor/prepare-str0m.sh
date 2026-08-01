#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'usage: tools/vendor/prepare-str0m.sh' >&2
    exit 2
fi

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
archive="$project_root/vendor/upstream/str0m-0.21.0.crate"
provenance="$project_root/vendor/upstream/crates-io-provenance.json"
patch_file="$project_root/vendor/patches/str0m-no-implicit-rtx.patch"
vendor_root="$project_root/.vendor"
output="$vendor_root/str0m"

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

for required_path in "$archive" "$provenance" "$patch_file"; do
    if [ ! -f "$required_path" ]; then
        printf 'missing required str0m input: %s\n' "$required_path" >&2
        exit 1
    fi
done

checksums=$(python3 - "$provenance" <<'PY'
import json
from pathlib import Path
import sys

manifest = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
archive = manifest["str0m_archive"]
patch = manifest["str0m_patch"]
if archive["path"] != "vendor/upstream/str0m-0.21.0.crate":
    raise SystemExit("unexpected str0m archive path")
if patch["path"] != "vendor/patches/str0m-no-implicit-rtx.patch":
    raise SystemExit("unexpected str0m patch path")
print(archive["sha256"], patch["sha256"])
PY
)
set -- $checksums
[ "$#" -eq 2 ] || { printf '%s\n' 'invalid str0m provenance checksums' >&2; exit 1; }
expected_archive_checksum=$1
expected_patch_checksum=$2
archive_checksum=$(hash_file "$archive")
patch_checksum=$(hash_file "$patch_file")
if [ "$archive_checksum" != "$expected_archive_checksum" ]; then
    printf '%s\n' 'str0m archive checksum mismatch' >&2
    exit 1
fi
if [ "$patch_checksum" != "$expected_patch_checksum" ]; then
    printf '%s\n' 'str0m patch checksum mismatch' >&2
    exit 1
fi

mkdir -p "$vendor_root"
temporary=$(mktemp -d "$vendor_root/.str0m.XXXXXX")
trap 'rm -rf "$temporary"' EXIT HUP INT TERM

tar -xzf "$archive" -C "$temporary"
prepared="$temporary/str0m-0.21.0"
patch -s -d "$prepared" -p1 <"$patch_file"
rm -rf "$output"
mv "$prepared" "$output"

printf '{"status":"PREPARED","crate":"str0m","version":"0.21.0","path":".vendor/str0m"}\n'
