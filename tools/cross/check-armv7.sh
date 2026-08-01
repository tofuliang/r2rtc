#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'usage: tools/cross/check-armv7.sh' >&2
    exit 2
fi

rust_version=1.96.0
cargo_zigbuild_version=0.23.0
zig_version=0.14.1
zig_checksum=39f3dc5e79c22088ce878edc821dedb4ca5a1cd9f5ef915e9b3cc3053e8faefa
target=armv7-unknown-linux-musleabihf
zig_archive_name=zig-aarch64-macos-0.14.1.tar.xz
build_timeout=${R2RTC_CROSS_BUILD_TIMEOUT_SECONDS:-1200}
rust_dist_primary=https://static.rust-lang.org
rust_dist_alternate=https://cloudfront-static.rust-lang.org

fail() {
    printf '{"status":"FAIL","gate":"armv7_cross_build","error":"%s"}\n' "$1"
    exit 1
}

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

case "$build_timeout" in
    ''|*[!0-9]*) fail "cross-build timeout must be a positive integer" ;;
esac
[ "$build_timeout" -gt 0 ] || fail "cross-build timeout must be a positive integer"

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
temp_dir=
target_preexisted=false

target_is_installed() {
    rustup target list --toolchain "$rust_version" | grep -q "^$target (installed)$"
}

install_target() {
    primary_log="$temp_dir/rustup-primary.log"
    alternate_log="$temp_dir/rustup-alternate.log"
    if env -u R2RTC_CROSS_CLEANUP_COMMAND -u R2RTC_CROSS_CLEANUP_STATE \
        RUSTUP_DIST_SERVER="$rust_dist_primary" RUSTUP_DOWNLOAD_TIMEOUT=180 \
        python3 "$project_root/tools/cross/run-with-deadline.py" 300 \
        rustup target add --toolchain "$rust_version" "$target" >"$primary_log" 2>&1; then
        /bin/cat "$primary_log" >&2
        return
    fi
    if env -u R2RTC_CROSS_CLEANUP_COMMAND -u R2RTC_CROSS_CLEANUP_STATE \
        RUSTUP_DIST_SERVER="$rust_dist_alternate" RUSTUP_DOWNLOAD_TIMEOUT=180 \
        python3 "$project_root/tools/cross/run-with-deadline.py" 300 \
        rustup target add --toolchain "$rust_version" "$target" >"$alternate_log" 2>&1; then
        /bin/cat "$alternate_log" >&2
        return
    fi
    python3 - "$primary_log" "$alternate_log" <<'PY'
import json
from pathlib import Path
import sys

print(json.dumps({
    "schema_version": 1,
    "status": "BLOCKED",
    "gate": "armv7_cross_build",
    "error": "official rust-std component retrieval failed",
    "target": "armv7-unknown-linux-musleabihf",
    "toolchain": "1.96.0",
    "attempts": [
        {"endpoint": "https://static.rust-lang.org", "stderr": Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace")[-4000:]},
        {"endpoint": "https://cloudfront-static.rust-lang.org", "stderr": Path(sys.argv[2]).read_text(encoding="utf-8", errors="replace")[-4000:]},
    ],
}, separators=(",", ":")))
PY
    exit 1
}

block_setup_for_test() {
    [ "${R2RTC_CROSS_TEST_BLOCK_PHASE:-}" = "$1" ] || return 0
    sleep 300 &
    setup_pid=$!
    printf '%s' "$setup_pid" >"${R2RTC_CROSS_TEST_DESCENDANT_FILE:?}"
    : >"${R2RTC_CROSS_TEST_READY_FILE:?}"
    wait "$setup_pid"
}

if [ "${R2RTC_CROSS_SUPERVISED:-0}" -ne 1 ]; then
    [ -f "$project_root/tools/cross/run-with-deadline.py" ] || fail "deadline supervisor is missing"
    [ -x "$project_root/tools/cross/cleanup-check-armv7.sh" ] || fail "cleanup owner is missing"
    state_file=$(mktemp "${TMPDIR:-/tmp}/r2rtc-armv7-state.XXXXXX")
    trap '/bin/rm -f "$state_file"' HUP INT TERM EXIT
    R2RTC_CROSS_CLEANUP_COMMAND="$project_root/tools/cross/cleanup-check-armv7.sh" \
        R2RTC_CROSS_CLEANUP_STATE="$state_file" \
        exec python3 "$project_root/tools/cross/run-with-deadline.py" "$build_timeout" \
        env R2RTC_CROSS_SUPERVISED=1 R2RTC_CROSS_STATE_FILE="$state_file" "$0"
fi

state_file=${R2RTC_CROSS_STATE_FILE:?}
temp_dir="${TMPDIR:-/tmp}/r2rtc-armv7-check.${state_file##*.}"
printf '%s\n' "$temp_dir" >"$state_file"
block_setup_for_test before-temp-dir
/bin/mkdir "$temp_dir"
block_setup_for_test after-temp-dir

if target_is_installed; then
    target_preexisted=true
else
    target_preexisted=false
fi
printf '%s\n%s\n' "$temp_dir" "$target_preexisted" >"$state_file"

[ "$(uname -s)" = "Darwin" ] || fail "ARMv7 cross-build requires macOS"
[ "$(uname -m)" = "arm64" ] || fail "ARMv7 cross-build requires macOS ARM64"
[ -x "$project_root/tools/vendor/check-crypto-provenance.sh" ] || fail "crypto provenance gate is missing"
[ -x "$project_root/tools/vendor/check-native-deps.sh" ] || fail "native dependency gate is missing"
[ -f "$project_root/tools/cross/inspect-armv7.py" ] || fail "ARMv7 inspector is missing"
[ -x "$project_root/tools/cross/fetch-zig-arm64-macos.sh" ] || fail "bounded Zig fetcher is missing"

rustc_output=$(rustc +"$rust_version" --version)
cargo_output=$(cargo +"$rust_version" --version)
case "$rustc_output" in "rustc $rust_version "*) ;; *) fail "rustc version mismatch" ;; esac
case "$cargo_output" in "cargo $rust_version "*) ;; *) fail "cargo version mismatch" ;; esac

if crypto_json=$("$project_root/tools/vendor/check-crypto-provenance.sh" --offline); then :; else printf '%s\n' "$crypto_json"; exit 1; fi
if native_json=$("$project_root/tools/vendor/check-native-deps.sh" --offline); then :; else printf '%s\n' "$native_json"; exit 1; fi
printf '%s\n' "$crypto_json" >"$temp_dir/crypto.json"
printf '%s\n' "$native_json" >"$temp_dir/native.json"
if allowlist_json=$(python3 "$project_root/tools/cross/inspect-armv7.py" --native-only "$temp_dir/native.json"); then :; else printf '%s\n' "$allowlist_json"; exit 1; fi

CARGO_TERM_COLOR=never cargo +"$rust_version" tree --locked --offline -e normal,build >"$temp_dir/tree.txt"
CARGO_TERM_COLOR=never cargo +"$rust_version" tree --locked --offline -e normal,build -i str0m-openssl@0.5.0 >"$temp_dir/str0m-openssl.txt"
CARGO_TERM_COLOR=never cargo +"$rust_version" tree --locked --offline -e normal,build -i openssl-sys@0.9.117 >"$temp_dir/openssl-sys.txt"

if [ "$target_preexisted" = false ]; then
    install_target
fi

archive="$temp_dir/$zig_archive_name"
"$project_root/tools/cross/fetch-zig-arm64-macos.sh" "$archive"
[ "$(hash_file "$archive")" = "$zig_checksum" ] || fail "Zig archive checksum mismatch"
tar -xf "$archive" -C "$temp_dir"
zig="$temp_dir/zig-aarch64-macos-$zig_version/zig"
[ "$($zig version)" = "$zig_version" ] || fail "Zig version mismatch"

tool_root="$temp_dir/cargo-tools"
install_home="$temp_dir/cargo-home"
CARGO_HOME="$install_home" cargo +"$rust_version" install --locked \
    --version "$cargo_zigbuild_version" --root "$tool_root" cargo-zigbuild >&2
cargo_zigbuild="$tool_root/bin/cargo-zigbuild"
[ "$($cargo_zigbuild --version)" = "cargo-zigbuild $cargo_zigbuild_version" ] || fail "cargo-zigbuild version mismatch"

target_dir="$temp_dir/target"
env -u LDFLAGS -u PKG_CONFIG_PATH \
    PATH="$tool_root/bin:$PATH" \
    CARGO_ZIGBUILD_ZIG_PATH="$zig" \
    CARGO_ZIGBUILD_CACHE_DIR="$temp_dir/zigbuild-cache" \
    CARGO_TARGET_DIR="$target_dir" \
    CARGO_TERM_COLOR=never \
    CARGO_BUILD_JOBS=4 \
    cargo +"$rust_version" zigbuild --locked --offline --release --target "$target" >&2 || fail "cross-build failed"

built="$target_dir/$target/release/r2rtc"
[ -f "$built" ] || fail "cross-build did not produce r2rtc"
artifact="$temp_dir/r2rtc.armv7.stripped"
"$zig" objcopy --strip-all "$built" "$artifact"
if elf_json=$(python3 "$project_root/tools/cross/inspect-armv7.py" "$artifact" "$temp_dir/native.json"); then :; else printf '%s\n' "$elf_json"; exit 1; fi
artifact_hash=$(hash_file "$artifact")
artifact_dir="$project_root/dist/.armv7-cross-build"
/bin/mkdir -p "$artifact_dir"
preserved_artifact="$artifact_dir/r2rtc.armv7.$artifact_hash"
/bin/cp "$artifact" "$preserved_artifact"
if elf_json=$(python3 "$project_root/tools/cross/inspect-armv7.py" "$preserved_artifact" "$temp_dir/native.json"); then :; else printf '%s\n' "$elf_json"; exit 1; fi

cargo_lock_hash=$(hash_file "$project_root/Cargo.lock")
provenance_hash=$(hash_file "$project_root/vendor/upstream/crates-io-provenance.json")
tree_hash=$(hash_file "$temp_dir/tree.txt")
str0m_openssl_tree_hash=$(hash_file "$temp_dir/str0m-openssl.txt")
openssl_sys_tree_hash=$(hash_file "$temp_dir/openssl-sys.txt")
zig_executable_hash=$(hash_file "$zig")
cargo_zigbuild_hash=$(hash_file "$cargo_zigbuild")

CRYPTO_JSON="$crypto_json" NATIVE_JSON="$native_json" ELF_JSON="$elf_json" \
RUSTC_OUTPUT="$rustc_output" CARGO_OUTPUT="$cargo_output" \
TARGET_PREEXISTED="$target_preexisted" CARGO_LOCK_HASH="$cargo_lock_hash" \
PROVENANCE_HASH="$provenance_hash" TREE_HASH="$tree_hash" STR0M_OPENSSL_TREE_HASH="$str0m_openssl_tree_hash" \
OPENSSL_SYS_TREE_HASH="$openssl_sys_tree_hash" ZIG_EXECUTABLE_HASH="$zig_executable_hash" \
CARGO_ZIGBUILD_HASH="$cargo_zigbuild_hash" python3 - <<'PY'
import json
import os

print(json.dumps({
    "schema_version": 1,
    "status": "PASS",
    "gate": "armv7_cross_build",
    "toolchain": {
        "rust": "1.96.0",
        "rustc_output": os.environ["RUSTC_OUTPUT"],
        "cargo_output": os.environ["CARGO_OUTPUT"],
        "cargo_zigbuild": "0.23.0",
        "cargo_zigbuild_executable_sha256": os.environ["CARGO_ZIGBUILD_HASH"],
        "zig": "0.14.1",
        "zig_archive_sha256": "39f3dc5e79c22088ce878edc821dedb4ca5a1cd9f5ef915e9b3cc3053e8faefa",
        "zig_executable_sha256": os.environ["ZIG_EXECUTABLE_HASH"],
    },
    "target": "armv7-unknown-linux-musleabihf",
    "elf": json.loads(os.environ["ELF_JSON"]),
    "native_dependency_summary": json.loads(os.environ["NATIVE_JSON"]),
    "crypto_provenance_summary": json.loads(os.environ["CRYPTO_JSON"]),
    "input_hashes": {
        "cargo_lock_sha256": os.environ["CARGO_LOCK_HASH"],
        "provenance_sha256": os.environ["PROVENANCE_HASH"],
    },
    "cargo_tree_allowlist": {
        "status": "PASS",
        "normal_build_sha256": os.environ["TREE_HASH"],
        "str0m_openssl_inverse_sha256": os.environ["STR0M_OPENSSL_TREE_HASH"],
        "openssl_sys_inverse_sha256": os.environ["OPENSSL_SYS_TREE_HASH"],
    },
    "cleanup": {
        "temporary_state_removed": True,
        "downloaded_tools_removed": True,
        "rust_target_restored": True,
        "target_preexisted": os.environ["TARGET_PREEXISTED"] == "true",
        "artifact_preserved": True,
        "background_processes_remaining": False,
    },
}, separators=(",", ":")))
PY
