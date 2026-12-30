"""End-to-end player control and reconnect tests with silent PCM on loopback."""
import io
import socket
import subprocess
import sys
import threading
import time
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

buf = io.BytesIO()
with wave.open(buf, 'wb') as f:
    f.setparams((1, 2, 16000, 0, 'NONE', ''))
    f.writeframes(bytes(64000))
wav = buf.getvalue()
requests = []
stall = threading.Event()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        offset = self.headers.get("Range")
        requests.append((self.path, offset, self.headers.get("If-Range")))
        if self.path == "/slow":
            stall.set()
            time.sleep(2)
            return
        if self.path == "/404":
            self.send_error(404)
            return
        data = wav
        code = 200
        if self.path == "/list.m3u":
            data = b"#EXTM3U\n#EXTINF:-1,Test Name\nfile.wav\n"
        elif self.path == "/list.pls":
            data = b"[playlist]\nFile1=file.wav\nTitle1=Test Name\n"
        elif self.path == "/radio":
            self.send_response(200)
            self.send_header("icy-metaint", "50000")
            self.end_headers()
            self.wfile.write(wav[:50000] + b"\x02" + b"StreamTitle='Test FM';".ljust(32,b"\0") + wav[50000:])
            return
        elif offset and self.path == "/resume":
            code = 206
            data = data[8000:]
        self.send_response(code)
        if code == 206:
            self.send_header("Content-Range", f"bytes 8000-{len(wav)-1}/{len(wav)}")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("ETag", '"test"')
        self.end_headers()
        if not offset and self.path in ("/resume", "/ignore"):
            data = data[:8000]
        self.wfile.write(data)


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = "http://127.0.0.1:%d/" % server.server_port
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.settimeout(1)


def cmd(command, expect="ok"):
    sock.sendto(command.encode(), ("127.0.0.1", 18767))
    reply = sock.recv(2048).decode()
    assert reply.startswith(expect + " "), (command, reply)
    return reply


def wait(state):
    until = time.monotonic() + 4
    while True:
        d = dict(v.split("=", 1) for v in cmd("status", "status").split() if "=" in v)
        if d["state"] == state:
            return d
        assert d["state"] != "error" and time.monotonic() < until, d
        time.sleep(.02)


with subprocess.Popen([sys.argv[1], "--simulate"], stdout=subprocess.PIPE) as player:
    try:
        assert b"PLAYER READY" in player.stdout.readline()
        assert cmd("ping") == "ok pong"
        wait("idle")
        cmd("play file:///bad", "err")
        for path in ("list.m3u", "list.pls"):
            cmd("prepare " + base + path)
            assert wait("ready")["title"] == "Test%20Name"
        cmd("release")
        wait("playing")
        cmd("pause")
        before = wait("suspended")["buffered_ms"]
        cmd("suspend 5000")
        cmd("resume", "err")
        assert wait("suspended")["buffered_ms"] == before
        cmd("continue")
        cmd("suspend 5000")
        assert wait("suspended")["mode"] == "file"
        cmd("resume")
        assert wait("idle")["finished"] == "1"
        cmd("prepare " + base + "resume")
        assert wait("ready")["rate"] == "16000"
        assert requests[-1] == ("/resume", "bytes=8000-", '"test"')
        for path, kind in (("ignore", "network"), ("404", "http")):
            cmd("play " + base + path)
            assert wait("error")["error_kind"] == kind
        cmd("play " + base + "radio")
        assert wait("playing")["title"] == "Test%20FM"
        time.sleep(.7)
        assert requests[-2:] == [("/radio", None, None)] * 2
        cmd("suspend 5000")
        assert wait("suspended")["mode"] == "reopen"
        cmd("resume")
        wait("playing")
        cmd("play " + base + "slow")
        assert stall.wait(1)
        cmd("stop")
        wait("idle")
        cmd("shutdown")
        assert player.wait(timeout=2) == 0
        print("Player UDP, playlists, pause, Range, ICY, cancellation OK")
    finally:
        player.kill()
        server.shutdown()
        server.server_close()
        sock.close()
