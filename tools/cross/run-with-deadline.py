#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
# Run: python3 tools/cross/run-with-deadline.py <seconds> <command> [args...]

from dataclasses import dataclass
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from types import FrameType
from typing import Final, assert_never


POLL_SECONDS: Final = 0.05
TERMINATION_GRACE_SECONDS: Final = 3.0


@dataclass(frozen=True, slots=True)
class Invocation:
    timeout_seconds: int
    command: tuple[str, ...]


def parse_invocation(arguments: list[str]) -> Invocation:
    if len(arguments) < 2 or not arguments[0].isdigit() or int(arguments[0]) <= 0:
        print("usage: run-with-deadline.py <positive-seconds> <command> [args...]", file=sys.stderr)
        raise SystemExit(2)
    return Invocation(timeout_seconds=int(arguments[0]), command=tuple(arguments[1:]))


def stop_process_group(process: subprocess.Popen[bytes]) -> None:
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        process.wait()
        return
    except PermissionError:
        if process.poll() is not None:
            return
        raise
    try:
        process.wait(timeout=TERMINATION_GRACE_SECONDS)
    except subprocess.TimeoutExpired:
        pass
    else:
        return
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        process.wait()
        return
    except PermissionError:
        if process.poll() is not None:
            return
        raise
    process.wait()


def run_cleanup() -> bool:
    cleanup_command = os.environ.get("R2RTC_CROSS_CLEANUP_COMMAND")
    cleanup_state = os.environ.get("R2RTC_CROSS_CLEANUP_STATE")
    match (cleanup_command, cleanup_state):
        case (str() as command, str() as state):
            return subprocess.run([command, state], check=False).returncode == 0
        case (None, None):
            return True
        case (str(), None) | (None, str()):
            print(
                "cleanup ownership is incomplete",
                file=sys.stderr,
            )
            return False
        case unreachable:
            assert_never(unreachable)


def main() -> int:
    invocation = parse_invocation(sys.argv[1:])
    received_signal = 0

    def record_signal(signum: int, _frame: FrameType | None) -> None:
        nonlocal received_signal
        received_signal = signum

    for handled_signal in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(handled_signal, record_signal)

    deadline = time.monotonic() + invocation.timeout_seconds
    with tempfile.TemporaryFile() as child_stdout:
        process = subprocess.Popen(invocation.command, start_new_session=True, stdout=child_stdout)
        while process.poll() is None:
            if received_signal != 0:
                stop_process_group(process)
                cleanup_ok = run_cleanup()
                if not cleanup_ok:
                    print(json.dumps({"status": "FAIL", "gate": "armv7_cross_build", "error": "interrupted by signal", "signal": received_signal, "cleanup_status": "FAIL"}, separators=(",", ":")))
                return 130
            if time.monotonic() >= deadline:
                stop_process_group(process)
                cleanup_ok = run_cleanup()
                payload = {"status": "FAIL", "gate": "armv7_cross_build", "error": "cross-build timed out"}
                if not cleanup_ok:
                    payload["cleanup_status"] = "FAIL"
                print(json.dumps(payload, separators=(",", ":")))
                return 1
            time.sleep(POLL_SECONDS)
        child_status = process.wait()
        if not run_cleanup():
            child_stdout.seek(0)
            print(json.dumps({"status": "FAIL", "gate": "armv7_cross_build", "error": "cleanup failed after child exit", "child_status": child_status, "child_output": child_stdout.read().decode(errors="replace")[-4000:]}, separators=(",", ":")))
            return 1
        child_stdout.seek(0)
        sys.stdout.buffer.write(child_stdout.read())
        return child_status


if __name__ == "__main__":
    raise SystemExit(main())
