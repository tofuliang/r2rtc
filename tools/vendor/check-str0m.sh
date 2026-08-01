#!/bin/sh
set -eu

usage() {
    printf '%s\n' 'usage: tools/vendor/check-str0m.sh --expect-pristine|--expect-approved-patch' >&2
}

if [ "$#" -ne 1 ]; then
    usage
    exit 2
fi
mode=$1
if [ "$mode" != "--expect-pristine" ] && [ "$mode" != "--expect-approved-patch" ]; then
    usage
    exit 2
fi

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
archive="$project_root/vendor/upstream/str0m-0.21.0.crate"
provenance="$project_root/vendor/upstream/crates-io-provenance.json"
vendor_tree="$project_root/.vendor/str0m"
patch_file="$project_root/vendor/patches/str0m-no-implicit-rtx.patch"

for required_path in "$archive" "$provenance" "$vendor_tree" "$patch_file"; do
    if [ ! -e "$required_path" ]; then
        printf 'missing required vendor artifact: %s\n' "$required_path" >&2
        exit 1
    fi
done

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

checksums=$(python3 - "$provenance" <<'PY'
import json
from pathlib import Path
import sys

manifest = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
print(manifest["str0m_archive"]["sha256"], manifest["str0m_patch"]["sha256"])
PY
)
set -- $checksums
[ "$#" -eq 2 ] || { printf '%s\n' 'invalid str0m provenance checksums' >&2; exit 1; }
expected_checksum=$1
expected_patch_checksum=$2
actual_checksum=$(hash_file "$archive")
if [ "$actual_checksum" != "$expected_checksum" ]; then
    printf 'archive checksum mismatch: expected %s, got %s\n' \
        "$expected_checksum" "$actual_checksum" >&2
    exit 1
fi

if [ "$mode" = "--expect-approved-patch" ]; then
    if [ ! -f "$patch_file" ]; then
        printf '%s\n' 'missing approved str0m patch' >&2
        exit 1
    fi
    actual_patch_checksum=$(hash_file "$patch_file")
    if [ "$actual_patch_checksum" != "$expected_patch_checksum" ]; then
        printf 'approved patch checksum mismatch: expected %s, got %s\n' \
            "$expected_patch_checksum" "$actual_patch_checksum" >&2
        exit 1
    fi
fi

temp_dir=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-str0m.XXXXXX")
trap 'rm -rf "$temp_dir"' EXIT HUP INT TERM
tar -xzf "$archive" -C "$temp_dir"
pristine_tree="$temp_dir/str0m-0.21.0"

expected_paths="$temp_dir/expected-paths"
cat >"$expected_paths" <<'EOF'
src/change/sdp.rs
EOF

pristine_files="$temp_dir/pristine-files"
vendor_files="$temp_dir/vendor-files"
(CDPATH= cd -- "$pristine_tree" && find . -type f -print | LC_ALL=C sort) >"$pristine_files"
(CDPATH= cd -- "$vendor_tree" && find . -type f -print | LC_ALL=C sort) >"$vendor_files"
if ! cmp -s "$pristine_files" "$vendor_files"; then
    printf '%s\n' '.vendor/str0m file inventory differs from the official archive' >&2
    exit 1
fi

changed_paths="$temp_dir/changed-paths"
: >"$changed_paths"
while IFS= read -r relative_path; do
    if ! cmp -s "$pristine_tree/$relative_path" "$vendor_tree/$relative_path"; then
        printf '%s\n' "${relative_path#./}" >>"$changed_paths"
    fi
done <"$pristine_files"
if [ "$mode" = "--expect-approved-patch" ]; then
    if ! cmp -s "$expected_paths" "$changed_paths"; then
        printf '%s\n' '.vendor/str0m changed paths differ from the fixed seam allowlist' >&2
        exit 1
    fi

    patch_paths="$temp_dir/patch-paths"
    awk '$1 == "+++" { sub(/^b\//, "", $2); print $2 }' "$patch_file" | LC_ALL=C sort >"$patch_paths"
    if ! cmp -s "$expected_paths" "$patch_paths"; then
        printf '%s\n' 'approved patch paths differ from the fixed seam allowlist' >&2
        exit 1
    fi
elif [ -s "$changed_paths" ]; then
    printf '%s\n' '.vendor/str0m is not pristine' >&2
    exit 1
fi


status=PRISTINE
if [ "$mode" = "--expect-approved-patch" ]; then
    patch -s -d "$pristine_tree" -p1 < "$patch_file"
    status=APPROVED_PATCH
fi

if ! diff -qr "$pristine_tree" "$vendor_tree" >&2; then
    printf '%s\n' '.vendor/str0m differs from the independently reconstructed expected tree' >&2
    exit 1
fi

file_count=$(find "$vendor_tree" -type f | wc -l | tr -d ' ')
printf '{"status":"%s","crate":"str0m","version":"0.21.0","archive_sha256":"%s","files":%s}\n' \
    "$status" "$actual_checksum" "$file_count"
