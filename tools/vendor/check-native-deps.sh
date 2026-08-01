#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "$1" != "--offline" ]; then
    printf '%s\n' 'usage: tools/vendor/check-native-deps.sh --offline' >&2
    exit 2
fi

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
temp_dir=$(mktemp -d "${TMPDIR:-/tmp}/r2rtc-native-deps.XXXXXX")
trap 'rm -rf "$temp_dir"' EXIT HUP INT TERM
metadata="$temp_dir/metadata.json"

if ! python3 - "$project_root/Cargo.toml" <<'PY'
import json
from pathlib import Path
import sys
import tomllib

manifest = tomllib.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
forbidden = {
    "aws-lc-rs", "aws-lc-sys", "ring", "openssl", "openssl-sys",
    "str0m-openssl", "boring", "boring-sys", "native-tls",
}
for section in ("dependencies", "dev-dependencies", "build-dependencies"):
    direct = set(manifest.get(section, {})) & forbidden
    if direct:
        print(json.dumps({
            "status": "FAIL",
            "gate": "native_dependencies",
            "error": f"forbidden direct project dependency in [{section}]: {sorted(direct)}",
        }, separators=(",", ":")))
        raise SystemExit(1)
PY
then
    exit 1
fi

if ! cargo +1.96.0 metadata --locked --offline --format-version 1 >"$metadata"; then
    printf '%s\n' '{"status":"FAIL","gate":"native_dependencies","error":"locked offline cargo metadata failed"}'
    exit 1
fi

python3 - "$metadata" <<'PY'
import json
from pathlib import Path
import re
import sys

metadata = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
packages = metadata["packages"]
resolve = metadata["resolve"]
by_id = {package["id"]: package for package in packages}
nodes = {node["id"]: node for node in resolve["nodes"]}

def fail(message: str) -> None:
    print(json.dumps({"status": "FAIL", "gate": "native_dependencies", "error": message}, separators=(",", ":")))
    raise SystemExit(1)

def matches(name: str, version: str) -> list[dict]:
    return [package for package in packages if package["name"] == name and package["version"] == version]

def reachable(start: str, blocked: str | None = None) -> set[str]:
    seen: set[str] = set()
    pending = [start]
    while pending:
        current = pending.pop()
        if current == blocked or current in seen:
            continue
        seen.add(current)
        pending.extend(nodes[current]["dependencies"])
    return seen

expected_links = {
    ("openssl-sys", "0.9.117", "openssl"),
}
actual_links = {
    (package["name"], package["version"], package["links"])
    for package in packages
    if package["links"] is not None
}
if actual_links != expected_links:
    fail(f"packages[].links differs from fixed allowlist: {sorted(actual_links)}")

for name, version in (
    ("str0m-openssl", "0.5.0"),
    ("openssl", "0.10.81"),
    ("openssl-sys", "0.9.117"),
    ("openssl-src", "300.6.1+3.6.3"),
):
    if len(matches(name, version)) != 1:
        fail(f"expected exactly one {name} {version}")
    if len([package for package in packages if package["name"] == name]) != 1:
        fail(f"second {name} version detected")

root_id = resolve["root"]
if root_id is None or by_id[root_id]["name"] != "r2rtc":
    fail("metadata root is not r2rtc")
root_dependencies = set(nodes[root_id]["dependencies"])
direct_names = {by_id[dependency]["name"] for dependency in root_dependencies}
if direct_names & {"openssl", "openssl-sys", "str0m-openssl"}:
    fail("r2rtc has a forbidden direct OpenSSL dependency")

str0m_packages = matches("str0m", "0.21.0")
if len(str0m_packages) != 1 or str0m_packages[0]["source"] is not None:
    fail("str0m 0.21.0 is not the unique vendored path package")
str0m_id = str0m_packages[0]["id"]
if str0m_id not in root_dependencies:
    fail("r2rtc does not depend directly on locked str0m")

openssl_sys_id = matches("openssl-sys", "0.9.117")[0]["id"]
full_reach = reachable(root_id)
if openssl_sys_id not in full_reach:
    fail("approved vendored OpenSSL closure is not active")
without_str0m = reachable(root_id, blocked=str0m_id)
if openssl_sys_id in without_str0m:
    fail("OpenSSL is reachable outside the locked str0m closure")

forbidden_crypto = re.compile(
    r"^(ring|aws-lc-rs|aws-lc-sys|boring|boring-sys|boringssl|native-tls|"
    r"libressl|libressl-sys|mbedtls|mbedtls-sys|sodiumoxide|libsodium-sys|"
    r"wolfssl|wolfssl-sys)$"
)
forbidden_media = re.compile(
    r"(ffmpeg|gstreamer|libdatachannel|opencv|x264|x265|dav1d|libav|webrtc-sys)",
    re.IGNORECASE,
)
for package in packages:
    if forbidden_crypto.search(package["name"]):
        fail(f"forbidden second crypto provider: {package['name']} {package['version']}")
    if forbidden_media.search(package["name"]):
        fail(f"forbidden native media dependency: {package['name']} {package['version']}")

helper_names = {"cc", "cmake", "dunce", "fs_extra", "pkg-config"}
without_openssl_sys = reachable(root_id, blocked=openssl_sys_id)
for package in packages:
    if package["name"] in helper_names and package["id"] in without_openssl_sys:
        fail(f"native build helper is reachable outside openssl-sys: {package['name']}")

print(json.dumps({
    "status": "PASS",
    "gate": "native_dependencies",
    "offline": True,
    "dtls_backend": "vendored_openssl",
    "all_crypto_pure_rust": False,
    "openssl_exception": "str0m-openssl 0.5.0; openssl 0.10.81; openssl-sys 0.9.117; openssl-src 300.6.1+3.6.3 via locked str0m closure only",
    "native_links": [
        {"name": name, "version": version, "links": links}
        for name, version, links in sorted(actual_links)
    ],
    "direct_openssl_dependency": False,
    "second_crypto_provider": False,
    "native_media_dependency": False,
}, separators=(",", ":")))
PY
