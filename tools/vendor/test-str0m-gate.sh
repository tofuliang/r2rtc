#!/bin/sh
set -eu

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
test_root=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-str0m-gate-test.XXXXXX")
trap 'rm -rf "$test_root"' EXIT HUP INT TERM

new_fixture() {
    fixture=$1
    mkdir -p "$fixture"
    cp "$project_root/Cargo.toml" "$project_root/Cargo.lock" "$fixture/"
    cp -R "$project_root/src" "$project_root/tools" "$project_root/vendor" "$fixture/"
}

append_changed_file() (
    relative_path=$1
    pristine_root=$2
    fixture_root=$3
    pristine="$pristine_root/$relative_path"
    old_label="a/$relative_path"
    if [ ! -f "$pristine" ]; then
        pristine=/dev/null
        old_label=/dev/null
    fi
    modified="$fixture_root/.vendor/str0m/$relative_path"
    output="$fixture_root/vendor/patches/str0m-no-implicit-rtx.patch"
    diff -u --label "$old_label" --label "b/$relative_path" "$pristine" "$modified" >>"$output" ||
        [ "$?" -eq 1 ]
)

rebuild_patch() (
    fixture=$1
    include_extra_file=$2
    extract_dir="$fixture/.test-pristine"
    patch_file="$fixture/vendor/patches/str0m-no-implicit-rtx.patch"
    mkdir -p "$extract_dir"
    tar -xzf "$fixture/vendor/upstream/str0m-0.21.0.crate" -C "$extract_dir"
    pristine="$extract_dir/str0m-0.21.0"
    : >"$patch_file"
    append_changed_file src/change/sdp.rs "$pristine" "$fixture"
    if [ "$include_extra_file" = "yes" ]; then
        append_changed_file src/unapproved.rs "$pristine" "$fixture"
    fi
    rm -rf "$extract_dir"
)

expect_pass() {
    name=$1
    command=$2
    argument=$3
    if ! "$command" "$argument" >"$test_root/$name.log" 2>&1; then
        printf 'FAIL: expected pass: %s\n' "$name" >&2
        cat "$test_root/$name.log" >&2
        exit 1
    fi
}

expect_rejection() {
    name=$1
    command=$2
    argument=$3
    if "$command" "$argument" >"$test_root/$name.log" 2>&1; then
        printf 'FAIL: expected rejection: %s\n' "$name" >&2
        cat "$test_root/$name.log" >&2
        exit 1
    fi
}

test_legitimate_patch() {
    fixture="$test_root/legitimate"
    new_fixture "$fixture"
    "$fixture/tools/vendor/prepare-str0m.sh" >/dev/null
    expect_pass legitimate_vendor "$fixture/tools/vendor/check-str0m.sh" --expect-approved-patch
    expect_pass legitimate_provenance "$fixture/tools/vendor/check-crypto-provenance.sh" --offline
}

test_synchronized_mutation_is_rejected() {
    fixture="$test_root/synchronized-mutation"
    new_fixture "$fixture"
    "$fixture/tools/vendor/prepare-str0m.sh" >/dev/null
    printf '\n// unapproved semantic change\n' >>"$fixture/.vendor/str0m/src/change/sdp.rs"
    rebuild_patch "$fixture" no
    expect_rejection synchronized_vendor "$fixture/tools/vendor/check-str0m.sh" --expect-approved-patch
    expect_rejection synchronized_provenance "$fixture/tools/vendor/check-crypto-provenance.sh" --offline
}

test_extra_file_is_rejected() {
    fixture="$test_root/extra-file"
    new_fixture "$fixture"
    "$fixture/tools/vendor/prepare-str0m.sh" >/dev/null
    printf '%s\n' 'pub const UNAPPROVED: bool = true;' >"$fixture/.vendor/str0m/src/unapproved.rs"
    rebuild_patch "$fixture" yes
    expect_rejection extra_file "$fixture/tools/vendor/check-str0m.sh" --expect-approved-patch
}

test_invalid_patch_context_is_rejected() {
    fixture="$test_root/context-mismatch"
    new_fixture "$fixture"
    "$fixture/tools/vendor/prepare-str0m.sh" >/dev/null
    python3 - "$fixture/vendor/patches/str0m-no-implicit-rtx.patch" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
content = path.read_text(encoding="utf-8")
needle = "         let mut ssrcs = Vec::new();"
replacement = "         let mut missing = Vec::new();"
if content.count(needle) != 1:
    raise SystemExit("expected exactly one patch context line")
path.write_text(content.replace(needle, replacement), encoding="utf-8")
PY
    expect_rejection context_mismatch "$fixture/tools/vendor/check-str0m.sh" --expect-approved-patch
}

test_legitimate_patch
test_synchronized_mutation_is_rejected
test_extra_file_is_rejected
test_invalid_patch_context_is_rejected
printf '%s\n' 'PASS: str0m vendor gate adversarial tests'
