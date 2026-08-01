#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
# Run: python3 tools/cross/inspect-armv7.py <artifact> <native-summary.json>

from dataclasses import asdict, dataclass
import hashlib
import json
from pathlib import Path
import struct
import sys
from typing import Final, assert_never


EXPECTED_OPENSSL_EXCEPTION: Final = (
    "str0m-openssl 0.5.0; openssl 0.10.81; openssl-sys 0.9.117; "
    "openssl-src 300.6.1+3.6.3 via locked str0m closure only"
)
EXPECTED_NATIVE_LINKS: Final = (
    {"name": "openssl-sys", "version": "0.9.117", "links": "openssl"},
)
MAX_ARTIFACT_BYTES: Final = 8 * 1024 * 1024


@dataclass(frozen=True, slots=True)
class InspectionError(Exception):
    message: str

    def __str__(self) -> str:
        return self.message


@dataclass(frozen=True, slots=True)
class ElfFacts:
    valid: bool
    artifact_path: str
    artifact_bytes: int
    artifact_sha256: str
    elf_class: str
    endianness: str
    machine: str
    eabi_version: int
    elf_flags_hex: str
    hard_float: bool
    static_linkage: bool
    pt_interp: bool
    dt_needed: tuple[str, ...]
    glibc_references: tuple[str, ...]


def reject(message: str) -> None:
    raise InspectionError(message=message)


def read_native_summary(path: Path) -> None:
    summary = json.loads(path.read_text(encoding="utf-8"))
    match summary:
        case dict() as fields:
            required = {
                "status": "PASS",
                "gate": "native_dependencies",
                "offline": True,
                "dtls_backend": "vendored_openssl",
                "all_crypto_pure_rust": False,
                "openssl_exception": EXPECTED_OPENSSL_EXCEPTION,
                "direct_openssl_dependency": False,
                "second_crypto_provider": False,
                "native_media_dependency": False,
            }
            if any(fields.get(key) != value for key, value in required.items()):
                reject("native dependency summary does not match the locked gate")
            match fields.get("native_links"):
                case list() as links:
                    if tuple(links) != EXPECTED_NATIVE_LINKS:
                        reject("native links differ from the exact AWS-LC allowlist")
                case None | bool() | int() | float() | str() | dict():
                    reject("native links are not a JSON array")
                case unreachable:
                    assert_never(unreachable)
            if fields.get("compatibility_claimed") is True or fields.get("k2_compatibility_claimed") is True:
                reject("device compatibility claims are forbidden")
        case None | bool() | int() | float() | str() | list():
            reject("native dependency summary is not a JSON object")
        case unreachable:
            assert_never(unreachable)


def unpack(data: bytes, format_string: str, offset: int) -> tuple[int, ...]:
    return struct.unpack_from(format_string, data, offset)


def inspect_elf(path: Path) -> ElfFacts:
    data = path.read_bytes()
    if len(data) > MAX_ARTIFACT_BYTES:
        reject("artifact exceeds 8 MiB")
    if len(data) < 52 or data[:7] != b"\x7fELF\x01\x01\x01":
        reject("artifact is not little-endian ELF32")
    if unpack(data, "<H", 18)[0] != 40:
        reject("ELF machine is not ARM")

    flags = unpack(data, "<I", 36)[0]
    if flags & 0xFF000000 != 0x05000000:
        reject("ELF is not EABI5")
    if flags & 0x00000400 == 0:
        reject("ELF does not declare hard-float ABI")

    program_offset = unpack(data, "<I", 28)[0]
    program_size = unpack(data, "<H", 42)[0]
    program_count = unpack(data, "<H", 44)[0]
    if program_count > 0 and program_size < 32:
        reject("ELF program header size is invalid")

    program_headers: list[tuple[int, ...]] = []
    for index in range(program_count):
        offset = program_offset + index * program_size
        if offset + 32 > len(data):
            reject("ELF program header exceeds artifact bounds")
        program_headers.append(unpack(data, "<IIIIIIII", offset))

    pt_interp = any(header[0] == 3 for header in program_headers)
    dynamic_ranges = [(header[1], header[4]) for header in program_headers if header[0] == 2]
    dynamic_tags: list[int] = []
    for offset, size in dynamic_ranges:
        if offset + size > len(data) or size % 8 != 0:
            reject("ELF dynamic table exceeds artifact bounds")
        dynamic_tags.extend(unpack(data, "<I", entry)[0] for entry in range(offset, offset + size, 8))

    needed_count = dynamic_tags.count(1)
    references = tuple(
        marker.decode("ascii")
        for marker in (b"GLIBC_", b"libc.so")
        if marker in data
    )
    if pt_interp:
        reject("PT_INTERP is present")
    if needed_count > 0:
        reject("DT_NEEDED is present")
    if references:
        reject("GLIBC or libc reference is present")

    return ElfFacts(
        valid=True,
        artifact_path=str(path.resolve()),
        artifact_bytes=len(data),
        artifact_sha256=hashlib.sha256(data).hexdigest(),
        elf_class="ELF32",
        endianness="little",
        machine="ARM",
        eabi_version=5,
        elf_flags_hex=f"0x{flags:08x}",
        hard_float=True,
        static_linkage=True,
        pt_interp=False,
        dt_needed=(),
        glibc_references=(),
    )


def emit(payload: dict[str, str | bool | int | tuple[str, ...]]) -> None:
    print(json.dumps(payload, separators=(",", ":")))


def main() -> int:
    try:
        if sys.argv[1:2] == ["--native-only"] and len(sys.argv) == 3:
            read_native_summary(Path(sys.argv[2]))
            emit({"status": "PASS", "gate": "armv7_native_allowlist"})
            return 0
        if len(sys.argv) != 3:
            print("usage: inspect-armv7.py <artifact> <native-summary.json>", file=sys.stderr)
            return 2
        read_native_summary(Path(sys.argv[2]))
        facts = inspect_elf(Path(sys.argv[1]))
        emit({"status": "PASS", "gate": "armv7_elf_inspection", **asdict(facts)})
        return 0
    except (InspectionError, OSError, json.JSONDecodeError, struct.error) as error:
        emit({"status": "FAIL", "gate": "armv7_elf_inspection", "error": str(error)})
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
