#!/bin/sh
set -eu

if [ "$#" -ne 0 ]; then
    printf '%s\n' 'usage: tools/test-package.sh' >&2
    exit 2
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
package="$root/dist/r2rtc-armv7/rootfs"
temporary=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-armv7-package-test.XXXXXX")
trap 'rm -rf "$temporary"' EXIT HUP INT TERM

fail() {
    printf 'FAIL: %s\n' "$1" >&2
    exit 1
}

[ ! -d "$root/dist/.armv7-cross-build" ] || fail 'empty cross-build output directory remained'

expect_reject() {
    label=$1
    shift
    if "$@" >"$temporary/$label.stdout" 2>"$temporary/$label.stderr"; then
        fail "$label unexpectedly passed"
    fi
}

if R2RTC_CROSS_BUILD_TIMEOUT_SECONDS=invalid "$root/tools/package.sh" \
    >"$temporary/package-failure.stdout" 2>"$temporary/package-failure.stderr"; then
    fail 'package accepted an invalid cross-build timeout'
fi
if ! grep -Fq 'cross-build timeout must be a positive integer' \
    "$temporary/package-failure.stdout" "$temporary/package-failure.stderr"; then
    fail 'package hid the cross-build failure reason'
fi

native="$temporary/native.json"
"$root/tools/vendor/check-native-deps.sh" --offline >"$native"
python3 "$root/tools/cross/inspect-armv7.py" "$package/usr/bin/r2rtc" "$native" >"$temporary/elf.json"

cp /bin/sh "$temporary/host"
cp "$package/usr/bin/r2rtc" "$temporary/oversized"
dd if=/dev/zero bs=1 count=1 seek=8388608 of="$temporary/oversized" conv=notrunc 2>/dev/null
cp "$package/usr/bin/r2rtc" "$temporary/glibc"
printf 'GLIBC_2.17' >>"$temporary/glibc"
expect_reject host-elf python3 "$root/tools/cross/inspect-armv7.py" "$temporary/host" "$native"
expect_reject oversized python3 "$root/tools/cross/inspect-armv7.py" "$temporary/oversized" "$native"
expect_reject glibc python3 "$root/tools/cross/inspect-armv7.py" "$temporary/glibc" "$native"

service="$package/etc/init.d/r2rtc"
grep -Eq '^USE_PROCD=1$' "$service" || fail 'USE_PROCD missing'
grep -Eq 'procd_set_param command /usr/bin/r2rtc$' "$service" || fail 'fixed binary path missing'
grep -Eq 'procd_set_param stdout 1$' "$service" || fail 'stdout logging missing'
grep -Eq 'procd_set_param stderr 1$' "$service" || fail 'stderr logging missing'
grep -Eq 'procd_set_param respawn 3600 5 5$' "$service" || fail 'bounded respawn missing'
grep -Eq 'procd_set_param term_timeout 3$' "$service" || fail 'TERM timeout missing'

destination="$temporary/root"
mkdir -p "$destination"
"$root/tools/install.sh" "$package" "$destination"
printf '%s\n' 'owner-config-preserved' >"$destination/etc/r2rtc/config.toml"
"$root/tools/install.sh" "$package" "$destination"
grep -Fqx 'owner-config-preserved' "$destination/etc/r2rtc/config.toml" || fail 'config was overwritten'

duplicate="$temporary/duplicate-root"
mkdir -p "$duplicate/usr/bin"
printf '%s\n' 'not-r2rtc' >"$duplicate/usr/bin/r2rtc"
expect_reject duplicate-install "$root/tools/install.sh" "$package" "$duplicate"
malformed="$temporary/malformed-package"
mkdir -p "$malformed/usr/bin"
cp "$package/usr/bin/r2rtc" "$malformed/usr/bin/r2rtc"
expect_reject malformed-package "$root/tools/install.sh" "$malformed" "$temporary/malformed-root"
mkdir -p "$temporary/real-root"
ln -s "$temporary/real-root" "$temporary/root-link"
expect_reject symlink-root "$root/tools/install.sh" "$package" "$temporary/root-link"
expect_reject relative-root "$root/tools/install.sh" "$package" relative
expect_reject traversal-root "$root/tools/install.sh" "$package" "$temporary/../unsafe"

"$root/tools/uninstall.sh" "$destination"
"$root/tools/uninstall.sh" "$destination"
[ ! -e "$destination/usr/bin/r2rtc" ] || fail 'binary remained after uninstall'
[ ! -e "$destination/etc/init.d/r2rtc" ] || fail 'service remained after uninstall'
grep -Fqx 'owner-config-preserved' "$destination/etc/r2rtc/config.toml" || fail 'uninstall removed config'

expected="$temporary/expected-manifest.txt"
for relative in etc/init.d/r2rtc etc/r2rtc/config.toml usr/bin/r2rtc; do
    path="$package/$relative"
    if command -v sha256sum >/dev/null 2>&1; then
        hash=$(sha256sum "$path" | cut -d ' ' -f 1)
    else
        hash=$(shasum -a 256 "$path" | cut -d ' ' -f 1)
    fi
    if [ "$(uname -s)" = Darwin ]; then
        mode=$(/usr/bin/stat -f '%Lp' "$path")
    else
        mode=$(stat -c '%a' "$path")
    fi
    printf '%s  %s  /%s\n' "$hash" "$mode" "$relative"
done >"$expected"
cmp -s "$expected" "$root/dist/r2rtc-armv7/manifest.txt" || fail 'manifest is not deterministic'

printf '%s\n' PASS
