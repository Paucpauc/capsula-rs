"""Smoke test the native service on a separate local port."""
from pathlib import Path
from subprocess import Popen, run
import sys

root = Path(__file__).resolve().parents[1]
with Popen([sys.argv[1], "--simulate"], stdout=-1, text=True) as process:
    try:
        assert process.stdout.readline().strip() == "UI READY 127.0.0.1 18766"
        run([sys.executable, root / "tests/device/ui_test.py"], check=True, timeout=10)
    finally:
        process.terminate()
        process.wait(timeout=3)
