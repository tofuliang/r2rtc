#!/bin/sh
set -eu

state_file=$1
rust_version=1.96.0
target=armv7-unknown-linux-musleabihf
temp_dir=
target_preexisted=

if [ -f "$state_file" ]; then
    {
        IFS= read -r temp_dir || :
        IFS= read -r target_preexisted || :
    } <"$state_file"
fi

target_is_installed() {
    rustup target list --toolchain "$rust_version" | grep -q "^$target (installed)$"
}

case "$target_preexisted" in
    true)
        target_is_installed || rustup target add --toolchain "$rust_version" "$target"
        ;;
    false)
        if target_is_installed; then
            rustup target remove --toolchain "$rust_version" "$target"
        fi
        ;;
    '')
        ;;
    *)
        exit 1
        ;;
esac

if [ -n "$temp_dir" ]; then
    /bin/rm -rf "$temp_dir"
fi
/bin/rm -f "$state_file"
