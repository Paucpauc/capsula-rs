"""Exercise real child lifecycle and UDP on loopback, without using the speaker."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

binary = sys.argv[1]
with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
    udp.bind(("127.0.0.1", 0))
    udp.settimeout(5)
    url = f"udp://127.0.0.1:{udp.getsockname()[1]}"
    for tag in ("micro_agent", "micro_ui", "micro_player"):
        pidfile = Path(tmp, tag + ".pid")
        proc = subprocess.Popen([binary, tag, url, "/bin/sh", "-c",
                                 'echo звук; echo error >&2; exit 3'],
                                env=dict(os.environ, TMPDIR=tmp))
        try:
            def receive(role, prefix):
                payload = udp.recv(2048).decode()
                header = f"<134>1 - capsula-mini {role} - - - "
                assert payload.startswith(header + prefix), payload
                return payload[len(header):]
            first = receive(tag + "_sup", "started pid=")
            receive(tag, "звук")
            receive(tag, "error")
            receive(tag + "_sup", "stopped pid=")
            receive(tag + "_sup", "restarting in 1s")
            assert receive(tag + "_sup", "started pid=") != first
        finally:
            proc.terminate()
            assert proc.wait(timeout=5) == 0
            assert not pidfile.exists()
        udp.setblocking(False)
        while True:
            try:
                udp.recv(2048, socket.MSG_DONTWAIT)
            except (BlockingIOError, TimeoutError):
                break
        udp.settimeout(5)
        print(tag, "ok")
