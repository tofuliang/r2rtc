#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
# Run: python3 tools/cross/test-check-armv7-interruptions.py

from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time
from typing import Final


CHECK_SCRIPT: Final = Path(__file__).with_name("check-armv7.sh")
TARGET: Final = "armv7-unknown-linux-musleabihf"
TOOLCHAIN: Final = "1.96.0"


@dataclass(frozen=True, slots=True)
class ToolState:
    target_installed: bool
    cargo_zigbuild: str | None
    zig: str | None


def read_tool_state() -> ToolState:
    target_list = subprocess.run(
        ["rustup", "target", "list", "--toolchain", TOOLCHAIN],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return ToolState(
        target_installed=f"{TARGET} (installed)" in target_list.splitlines(),
        cargo_zigbuild=shutil.which("cargo-zigbuild"),
        zig=shutil.which("zig"),
    )


def wait_for(path: Path) -> None:
    deadline = time.monotonic() + 5
    while not path.exists():
        if time.monotonic() >= deadline:
            raise AssertionError(f"timed out waiting for {path}")
        time.sleep(0.01)


def assert_process_gone(process_id: int) -> None:
    try:
        os.kill(process_id, 0)
    except ProcessLookupError:
        return
    raise AssertionError(f"setup descendant {process_id} remains")


def assert_clean(temp_root: Path, initial_state: ToolState, descendant_file: Path) -> None:
    assert tuple(temp_root.glob("r2rtc-armv7-check.*")) == (temp_root / "r2rtc-armv7-check.preexisting",)
    assert_process_gone(int(descendant_file.read_text(encoding="utf-8")))
    assert read_tool_state() == initial_state


def run_signal_case(temp_root: Path, phase: str, sent_signal: signal.Signals) -> None:
    ready_file = temp_root / f"{phase}-{sent_signal.name}.ready"
    descendant_file = temp_root / f"{phase}-{sent_signal.name}.pid"
    initial_state = read_tool_state()
    environment = {
        **os.environ,
        "TMPDIR": str(temp_root),
        "R2RTC_CROSS_BUILD_TIMEOUT_SECONDS": "30",
        "R2RTC_CROSS_TEST_BLOCK_PHASE": phase,
        "R2RTC_CROSS_TEST_READY_FILE": str(ready_file),
        "R2RTC_CROSS_TEST_DESCENDANT_FILE": str(descendant_file),
    }
    process = subprocess.Popen(
        [str(CHECK_SCRIPT)],
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    wait_for(ready_file)

    process.send_signal(sent_signal)
    process.communicate(timeout=5)

    assert process.returncode == 130
    assert_clean(temp_root, initial_state, descendant_file)


def run_timeout_case(temp_root: Path, phase: str) -> None:
    ready_file = temp_root / f"{phase}-timeout.ready"
    descendant_file = temp_root / f"{phase}-timeout.pid"
    initial_state = read_tool_state()
    environment = {
        **os.environ,
        "TMPDIR": str(temp_root),
        "R2RTC_CROSS_BUILD_TIMEOUT_SECONDS": "1",
        "R2RTC_CROSS_TEST_BLOCK_PHASE": phase,
        "R2RTC_CROSS_TEST_READY_FILE": str(ready_file),
        "R2RTC_CROSS_TEST_DESCENDANT_FILE": str(descendant_file),
    }

    result = subprocess.run(
        [str(CHECK_SCRIPT)],
        env=environment,
        check=False,
        capture_output=True,
        text=True,
        timeout=5,
    )

    assert result.returncode == 1
    assert '"error":"cross-build timed out"' in result.stdout
    assert_clean(temp_root, initial_state, descendant_file)


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="r2rtc-armv7-interruption-test.") as raw_temp_root:
        temp_root = Path(raw_temp_root)
        stale_dir = temp_root / "r2rtc-armv7-check.preexisting"
        stale_dir.mkdir()
        (stale_dir / "owned-by-another-run").write_text("preserve", encoding="utf-8")
        for phase in ("before-temp-dir", "after-temp-dir"):
            run_timeout_case(temp_root, phase)
            for sent_signal in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
                run_signal_case(temp_root, phase, sent_signal)
        assert (stale_dir / "owned-by-another-run").read_text(encoding="utf-8") == "preserve"
    print("PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
