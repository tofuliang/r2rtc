#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "$1" != "--offline" ]; then
    printf '%s\n' 'usage: tools/vendor/check-crypto-provenance.sh --offline' >&2
    exit 2
fi

project_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)

"$project_root/tools/vendor/prepare-str0m.sh" >/dev/null
"$project_root/tools/vendor/check-str0m.sh" --expect-approved-patch >/dev/null

python3 - "$project_root" <<'PY'
import json
import os
from pathlib import Path
import sys
import tomllib

root = Path(sys.argv[1])
registry = "registry+https://github.com/rust-lang/crates.io-index"
approved = [
    ("str0m", "0.21.0", "fed3d9290b349b6da18fd640d81a950e4b256dba80e36982be61ae6ef98fb025"),
    ("str0m-proto", "0.6.0", "c99c3d805532aebd04585ba54e97e958c382759fb8f52256e289a49233f7e05b"),
    ("str0m-openssl", "0.5.0", "dcdf445983145434702fb35a17ce81f922023ed23950542c6d8d88a4709acda7"),
    ("dimpl", "0.7.2", "ba6aa42b0c64c3e5311a2afad224b32db1ee129d21c63daaaf8ea747b846cdbc"),
    ("openssl", "0.10.81", "77823a27f0babb03091cb9ed9ef80af3b39dbc82f97e8fa530374b7dafd87a45"),
    ("openssl-sys", "0.9.117", "b47e7e6bb2c38cd930d25a23b40fa52e068c10e85f3e03a7f5ba5aaca5713695"),
    ("openssl-src", "300.6.1+3.6.3", "46eb8fb9fb3b61ce1c0f8a026c4c1a0714d3a9e138e7fbde78753ce2babc3846"),
    ("openssl-macros", "0.1.1", "a948666b637a0f465e8564c73e89d4dde00d72d4d473cc972f390fc3dcee7d9c"),
    ("foreign-types", "0.3.2", "f6f339eb8adc052cd2ca78910fda869aefa38d22d5cb648e6485e4d3fc06f3b1"),
    ("foreign-types-shared", "0.1.1", "00b0228411908ca8685dba7fc2cdd70ec9990a6e753e89b6ac91a84c40fbaf4b"),
    ("vcpkg", "0.2.15", "accd4ea62f7bb7a82fe23066fb0957d48ef677f6eeb8215f372f52e48bb32426"),
]

def fail(message: str) -> None:
    print(json.dumps({"status": "FAIL", "gate": "crypto_provenance", "error": message}, separators=(",", ":")))
    raise SystemExit(1)

manifest_path = root / "vendor/upstream/crates-io-provenance.json"
try:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
except (OSError, json.JSONDecodeError) as error:
    fail(f"invalid provenance manifest: {error}")

expected_manifest = {
    "schema_version": 1,
    "registry_source": registry,
    "str0m_archive": {
        "path": "vendor/upstream/str0m-0.21.0.crate",
        "sha256": approved[0][2],
    },
    "str0m_patch": {
        "path": "vendor/patches/str0m-no-implicit-rtx.patch",
        "sha256": "09c466812eec0c2aef87f31e5353bd070c25b98606c740db895879fa25b3b86c",
    },
    "crates": [
        {"name": name, "version": version, "checksum": checksum}
        for name, version, checksum in approved
    ],
}
if manifest != expected_manifest:
    fail("provenance manifest differs from approved dependency inputs")

try:
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
except (OSError, tomllib.TOMLDecodeError) as error:
    fail(f"invalid Cargo manifest or lockfile: {error}")

str0m = cargo.get("dependencies", {}).get("str0m")
if str0m != {"version": "=0.21.0", "default-features": False, "features": ["openssl", "vendored"]}:
    fail("Cargo.toml str0m dependency is not the approved vendored OpenSSL configuration")
patch = cargo.get("patch", {}).get("crates-io", {}).get("str0m")
if patch != {"path": ".vendor/str0m"}:
    fail("Cargo.toml must patch str0m only to .vendor/str0m")
for section in ("dependencies", "dev-dependencies", "build-dependencies"):
    direct = cargo.get(section, {})
    forbidden_direct = {"aws-lc-rs", "aws-lc-sys", "openssl", "openssl-sys", "str0m-openssl"}
    if direct.keys() & forbidden_direct:
        fail(f"direct crypto project dependency in [{section}]")

packages = lock.get("package", [])
for name, version, checksum in approved:
    matches = [item for item in packages if item.get("name") == name]
    if len(matches) != 1 or matches[0].get("version") != version:
        fail(f"Cargo.lock must contain exactly {name} {version}")
    package = matches[0]
    if name == "str0m":
        if "source" in package or "checksum" in package:
            fail("patched str0m lock entry must be path-sourced")
    elif package.get("source") != registry or package.get("checksum") != checksum:
        fail(f"Cargo.lock source/checksum mismatch for {name} {version}")

archive_spec = manifest["str0m_archive"]
patch_spec = manifest["str0m_patch"]
archive = root / archive_spec["path"]
patch_path = root / patch_spec["path"]
import hashlib
try:
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    actual_patch = hashlib.sha256(patch_path.read_bytes()).hexdigest()
except OSError as error:
    fail(f"missing str0m archive or patch: {error}")
if actual != archive_spec["sha256"]:
    fail("str0m archive differs from approved checksum")
if actual_patch != patch_spec["sha256"]:
    fail("str0m patch differs from approved checksum")

for source in (root / "src").rglob("*.rs"):
    if "set_dtls_cert" in source.read_text(encoding="utf-8"):
        fail(f"production set_dtls_cert token found in {source.relative_to(root)}")

secret_suffixes = {".pem", ".key", ".crt", ".der", ".p12", ".pfx"}
excluded = {".git", ".vendor", "dist", "target", "vendor"}
for current, directories, files in os.walk(root):
    directories[:] = [item for item in directories if item not in excluded]
    for filename in files:
        if Path(filename).suffix.lower() in secret_suffixes:
            fail(f"forbidden certificate/private-key artifact: {Path(current, filename).relative_to(root)}")

print(json.dumps({
    "status": "PASS",
    "gate": "crypto_provenance",
    "offline": True,
    "approved_crates": len(approved),
    "str0m_archive_sha256": actual,
    "vendor_state": "approved_patch",
    "approved_patch_state": "no_implicit_rtx",
    "automatic_dtls_certificates": True,
    "dtls_backend": "vendored_openssl",
    "legacy_cbc_compatibility": True,
}, separators=(",", ":")))
PY
