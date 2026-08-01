#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
# Run: python3 tools/cross/test-run-with-deadline.py

from pathlib import Path
import importlib.util
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from types import ModuleType
from unittest.mock import patch


SUPERVISOR = Path(__file__).with_name("run-with-deadline.py")


def wait_for(path: Path) -> None:
    deadline = time.monotonic() + 5
    while not path.exists():
        if time.monotonic() >= deadline:
            raise AssertionError(f"timed out waiting for {path}")
        time.sleep(0.01)


def assert_gone(process_id: int) -> None:
    try:
        os.kill(process_id, 0)
    except ProcessLookupError:
        return
    raise AssertionError(f"process {process_id} remains")


def load_supervisor() -> ModuleType:
    spec = importlib.util.spec_from_file_location("run_with_deadline", SUPERVISOR)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def test_term_exit_does_not_attempt_kill_race() -> None:
    # Given a process that exits during the TERM grace period and an EPERM race on a later kill.
    supervisor = load_supervisor()
    process = subprocess.Popen(["/bin/sh", "-c", "trap 'exit 0' TERM; while :; do sleep 1; done"], start_new_session=True)
    real_killpg = os.killpg
    signals: list[int] = []

    def killpg_with_eperm(process_group: int, sent_signal: int) -> None:
        signals.append(sent_signal)
        if sent_signal == signal.SIGKILL:
            raise PermissionError("simulated process-group reuse race")
        real_killpg(process_group, sent_signal)

    # When the supervisor stops the process group.
    with patch.object(supervisor.os, "killpg", side_effect=killpg_with_eperm):
        supervisor.stop_process_group(process)

    # Then TERM is sufficient and no race-prone SIGKILL is attempted.
    assert signals == [signal.SIGTERM]
    assert process.returncode is not None


def test_eperm_after_process_exit_is_a_benign_race() -> None:
    # Given an already-reaped child whose former process group now reports EPERM.
    supervisor = load_supervisor()
    process = subprocess.Popen(["/usr/bin/true"], start_new_session=True)
    process.wait()

    # When shutdown observes the process-group reuse race.
    with patch.object(supervisor.os, "killpg", side_effect=PermissionError("simulated process-group reuse race")):
        supervisor.stop_process_group(process)

    # Then the original completed result remains intact.
    assert process.returncode == 0


def test_cleanup_failure_replaces_child_success(temp_dir: Path) -> None:
    # Given a successful child and a cleanup owner that reports failure.
    cleanup = temp_dir / "cleanup-fails.sh"
    cleanup.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    cleanup.chmod(0o700)
    environment = {
        **os.environ,
        "R2RTC_CROSS_CLEANUP_COMMAND": str(cleanup),
        "R2RTC_CROSS_CLEANUP_STATE": str(temp_dir / "state"),
    }

    # When the supervisor completes the child and runs cleanup.
    result = subprocess.run(
        [sys.executable, str(SUPERVISOR), "5", "/bin/sh", "-c", "printf '{\"status\":\"PASS\"}\\n'"],
        env=environment,
        check=False,
        capture_output=True,
        text=True,
    )

    # Then the machine result truthfully reports cleanup failure, not PASS.
    assert result.returncode == 1
    assert json.loads(result.stdout) == {
        "status": "FAIL",
        "gate": "armv7_cross_build",
        "error": "cleanup failed after child exit",
        "child_status": 0,
        "child_output": '{"status":"PASS"}\n',
    }


def test_timeout_preserves_primary_error_when_cleanup_fails(temp_dir: Path) -> None:
    # Given a timed-out child and a cleanup owner that reports failure.
    cleanup = temp_dir / "timeout-cleanup-fails.sh"
    cleanup.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    cleanup.chmod(0o700)
    environment = {
        **os.environ,
        "R2RTC_CROSS_CLEANUP_COMMAND": str(cleanup),
        "R2RTC_CROSS_CLEANUP_STATE": str(temp_dir / "timeout-state"),
    }

    # When the single deadline expires.
    result = subprocess.run(
        [sys.executable, str(SUPERVISOR), "1", "/bin/sh", "-c", "sleep 300"],
        env=environment,
        check=False,
        capture_output=True,
        text=True,
    )

    # Then timeout remains the primary machine error and cleanup failure is explicit.
    assert result.returncode == 1
    assert json.loads(result.stdout) == {
        "status": "FAIL",
        "gate": "armv7_cross_build",
        "error": "cross-build timed out",
        "cleanup_status": "FAIL",
    }


def test_timeout_kills_descendants(temp_dir: Path) -> None:
    ready = temp_dir / "timeout-ready"
    descendant = temp_dir / "timeout-descendant"
    command = (
        'sleep 300 & child=$!; printf "%s" "$child" >"$2"; '
        'touch "$1"; wait "$child"'
    )

    started = time.monotonic()
    result = subprocess.run(
        [sys.executable, str(SUPERVISOR), "1", "/bin/sh", "-c", command, "sh", str(ready), str(descendant)],
        check=False,
        capture_output=True,
        text=True,
    )

    assert result.returncode == 1
    assert time.monotonic() - started < 5
    assert '"error":"cross-build timed out"' in result.stdout
    assert_gone(int(descendant.read_text(encoding="utf-8")))


def test_signal_forwards_to_process_group(temp_dir: Path, sent_signal: signal.Signals) -> None:
    ready = temp_dir / f"signal-{sent_signal.name}-ready"
    descendant = temp_dir / f"signal-{sent_signal.name}-descendant"
    command = (
        'trap "exit 130" HUP INT TERM; sleep 300 & child=$!; '
        'printf "%s" "$child" >"$2"; touch "$1"; wait "$child"'
    )
    process = subprocess.Popen(
        [sys.executable, str(SUPERVISOR), "30", "/bin/sh", "-c", command, "sh", str(ready), str(descendant)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    wait_for(ready)

    process.send_signal(sent_signal)
    process.communicate(timeout=5)

    assert process.returncode == 130
    assert_gone(int(descendant.read_text(encoding="utf-8")))


def test_repeated_signal_does_not_leak_descendants(temp_dir: Path) -> None:
    ready = temp_dir / "repeated-signal-ready"
    descendant = temp_dir / "repeated-signal-descendant"
    command = 'sleep 300 & child=$!; printf "%s" "$child" >"$2"; touch "$1"; wait "$child"'
    process = subprocess.Popen(
        [sys.executable, str(SUPERVISOR), "30", "/bin/sh", "-c", command, "sh", str(ready), str(descendant)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    wait_for(ready)

    process.send_signal(signal.SIGTERM)
    process.send_signal(signal.SIGTERM)
    process.communicate(timeout=5)

    assert process.returncode == 130
    assert_gone(int(descendant.read_text(encoding="utf-8")))


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="r2rtc-deadline-test.") as raw_temp_dir:
        temp_dir = Path(raw_temp_dir)
        test_term_exit_does_not_attempt_kill_race()
        test_eperm_after_process_exit_is_a_benign_race()
        test_cleanup_failure_replaces_child_success(temp_dir)
        test_timeout_preserves_primary_error_when_cleanup_fails(temp_dir)
        test_timeout_kills_descendants(temp_dir)
        for sent_signal in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            test_signal_forwards_to_process_group(temp_dir, sent_signal)
        test_repeated_signal_does_not_leak_descendants(temp_dir)
    print("PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
