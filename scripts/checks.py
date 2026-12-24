#!/usr/bin/env python3
"""Run independent checks side by side: scripts/checks.py 'cargo clippy -p a' 'cargo nextest run -p a'

Each argument is one shell command, run from the current directory. Its whole output goes to a log, so nothing needs a
rerun to be read. Exits 1 if any command fails. A run that uses cargo holds one of the machine's build slots
(core/scripts/artifacts.py slot) for all its commands.
"""
import contextlib
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ARTIFACTS = Path(__file__).resolve().parent.parent / "core/scripts/artifacts.py"
FAILED_LINES = 40


def stop(running):
    for process in running:
        if process.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)


def run(commands, logs):
    failed = 0
    printing = threading.Lock()
    running = []

    def one(process, command, log, started):
        nonlocal failed
        code = process.wait()
        lines = log.read_text(errors="replace").splitlines()
        last = next((line.strip() for line in reversed(lines) if line.strip()), "")
        with printing:
            print(f"{'ok' if code == 0 else f'FAILED ({code})'} {time.monotonic() - started:.0f}s  {command}\n  log: {log}")
            if code:
                failed += 1
                print("\n".join(f"  | {line}" for line in lines[-FAILED_LINES:]))
            elif last:
                print(f"  {last}")
            sys.stdout.flush()

    threads = []
    try:
        for n, command in enumerate(commands, 1):
            log = logs / f"{n}.log"
            with log.open("w") as out:
                process = subprocess.Popen(["bash", "-o", "pipefail", "-c", command], stdin=subprocess.DEVNULL, stdout=out,
                                           stderr=subprocess.STDOUT, start_new_session=True)
            running.append(process)
            threads.append(threading.Thread(target=one, args=(process, command, log, time.monotonic())))
            threads[-1].start()
        for thread in threads:
            thread.join()
    finally:
        stop(running)
    return failed


def main(commands):
    if not commands or commands[0] in ("-h", "--help"):
        print(__doc__)
        return 0 if commands else 2
    if "PLOYZ_BUILD_SLOT" not in os.environ and any(re.search(r"\bcargo\b", command) for command in commands):
        sys.stdout.flush()
        os.execv(sys.executable, [sys.executable, str(ARTIFACTS), "slot", sys.executable, __file__, *commands])
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    logs = Path(tempfile.mkdtemp(prefix="ployz-checks-"))
    failed = run(commands, logs)
    print(f"{len(commands) - failed} of {len(commands)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
