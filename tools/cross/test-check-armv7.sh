#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'usage: tools/cross/test-check-armv7.sh' >&2
    exit 2
fi

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
inspector="$project_root/tools/cross/inspect-armv7.py"
deadline_test="$project_root/tools/cross/test-run-with-deadline.py"
interruption_test="$project_root/tools/cross/test-check-armv7-interruptions.py"
temp_dir=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-armv7-inspector-test.XXXXXX")
trap '/bin/rm -rf "$temp_dir"' EXIT HUP INT TERM
failures=0

[ -f "$inspector" ] || {
    printf '%s\n' 'FAIL: inspector is missing' >&2
    exit 1
}
[ -f "$deadline_test" ] || {
    printf '%s\n' 'FAIL: deadline regression test is missing' >&2
    exit 1
}
[ -f "$interruption_test" ] || {
    printf '%s\n' 'FAIL: real interruption regression test is missing' >&2
    exit 1
}

python3 "$deadline_test"
python3 "$interruption_test"

python3 - "$temp_dir" <<'PY'
import json
from pathlib import Path
import struct
import sys

root = Path(sys.argv[1])
header = bytearray(52)
header[:16] = b"\x7fELF\x01\x01\x01" + bytes(9)
struct.pack_into("<HHIIIIIHHHHHH", header, 16, 2, 40, 1, 0, 0, 0, 0x05000400, 52, 32, 0, 0, 0, 0)
(root / "valid-armv7.elf").write_bytes(header)
(root / "oversized-armv7.elf").write_bytes(header + bytes(8 * 1024 * 1024))

glibc_header = bytearray(header)
struct.pack_into("<I", glibc_header, 28, 52)
struct.pack_into("<H", glibc_header, 44, 1)
dynamic = struct.pack("<IIIIIIII", 2, 84, 0, 0, 16, 16, 4, 4)
entries = struct.pack("<IIII", 1, 1, 0, 0)
(root / "glibc-armv7.elf").write_bytes(glibc_header + dynamic + entries + b"\0libc.so.6\0GLIBC_2.17\0")

valid_native = {
    "status": "PASS",
    "gate": "native_dependencies",
    "offline": True,
    "rust_crypto_backend": True,
    "all_crypto_pure_rust": False,
    "aws_lc_exception": "aws-lc-rs 1.17.3; aws-lc-sys 0.43.0 via locked str0m closure only",
    "native_links": [
        {"name": "aws-lc-rs", "version": "1.17.3", "links": "aws_lc_rs_1_17_3_sys"},
        {"name": "aws-lc-sys", "version": "0.43.0", "links": "aws_lc_0_43_0"},
    ],
    "direct_aws_lc_dependency": False,
    "second_crypto_provider": False,
    "native_media_dependency": False,
}
(root / "valid-native.json").write_text(json.dumps(valid_native), encoding="utf-8")
invalid_native = dict(valid_native)
invalid_native["native_links"] = [*valid_native["native_links"], {"name": "ring", "version": "0.17.14", "links": "ring_core"}]
(root / "invalid-native.json").write_text(json.dumps(invalid_native), encoding="utf-8")
compatibility_native = dict(valid_native)
compatibility_native["k2_compatibility_claimed"] = True
(root / "compatibility-native.json").write_text(json.dumps(compatibility_native), encoding="utf-8")
PY

expect_failure() {
    name=$1
    shift
    if "$@" >"$temp_dir/$name.out" 2>"$temp_dir/$name.err"; then
        printf 'FAIL: %s unexpectedly passed\n' "$name" >&2
        failures=$((failures + 1))
    else
        python3 - "$temp_dir/$name.out" <<'PY'
import json
from pathlib import Path
import sys

payload = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
if payload.get("status") != "FAIL":
    raise SystemExit("failure output is not machine-readable FAIL JSON")
PY
    fi
}

expect_success() {
    name=$1
    shift
    "$@" >"$temp_dir/$name.out" 2>"$temp_dir/$name.err"
    python3 - "$temp_dir/$name.out" <<'PY'
import json
from pathlib import Path
import sys

payload = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
if payload.get("status") != "PASS" or payload.get("valid") is not True:
    raise SystemExit("success output is not machine-readable PASS JSON")
PY
}

# Given a valid static ARMv7 ELF and exact native summary, when inspected, then it passes.
expect_success valid python3 "$inspector" "$temp_dir/valid-armv7.elf" "$temp_dir/valid-native.json"

# Given a macOS host executable, when inspected, then the inspector rejects it.
expect_failure host python3 "$inspector" /bin/ls "$temp_dir/valid-native.json"

# Given an ARM ELF with DT_NEEDED and GLIBC markers, when inspected, then it is rejected.
expect_failure glibc python3 "$inspector" "$temp_dir/glibc-armv7.elf" "$temp_dir/valid-native.json"

# Given an otherwise valid ARM ELF over 8 MiB, when inspected, then it is rejected.
expect_failure oversized python3 "$inspector" "$temp_dir/oversized-armv7.elf" "$temp_dir/valid-native.json"

# Given a valid ARM ELF and an extra native provider, when inspected, then the allowlist rejects it.
expect_failure allowlist python3 "$inspector" "$temp_dir/valid-armv7.elf" "$temp_dir/invalid-native.json"

# Given a valid ARM ELF and a device claim, when inspected, then the compatibility claim is rejected.
expect_failure compatibility python3 "$inspector" "$temp_dir/valid-armv7.elf" "$temp_dir/compatibility-native.json"

[ "$failures" -eq 0 ] || exit 1
printf '%s\n' 'PASS'
