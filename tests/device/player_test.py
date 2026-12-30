"""Check local silent fixtures on the speaker, using two MicroPython processes."""
import socket
import sys
import time

formats = ('wav', 'mp3', 'aac', 'flac', 'ogg', 'opus', 'ts', 'm3u8')

def address(port, kind):
    return socket.getaddrinfo("127.0.0.1", port, socket.AF_INET, kind)[0][-1]

def serve():
    listener = socket.socket(2, 1)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(address(18768, 1))
    listener.listen(4)
    while True:
        conn, _ = listener.accept()
        try:
            request = conn.recv(4096).split()
            if len(request) < 2:
                continue
            path = request[1].decode()[1:]
            if path not in ["test." + ext for ext in formats]:
                continue
            with open(path, "rb") as f:
                n = f.seek(0, 2)
                f.seek(0)
                conn.write(("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % n).encode())
                while True:
                    block = f.read(4096)
                    if not block:
                        break
                    conn.write(block)
        except OSError:
            pass
        finally:
            conn.close()

if "serve" in sys.argv:
    serve()

s = socket.socket(2, 2)
s.settimeout(2)
dest = address(8767 if "live" in sys.argv else 18767, 2)

def command(cmd):
    s.sendto(cmd.encode(), dest)
    reply = s.recv(2048).decode()
    if cmd == "status":
        return dict(w.split("=", 1) for w in reply.split() if "=" in w)
    assert reply.startswith("ok "), reply

def wait(state):
    for _ in range(150):
        d = command("status")
        if d["state"] in (state, "error"):
            return d
        time.sleep_ms(40)
    raise RuntimeError(d["state"])

assert command("status")["state"] == "idle"
failed = []
for ext in formats:
    command("prepare http://127.0.0.1:18768/test." + ext)
    d = wait("ready")
    if d["state"] == "error":
        print(ext, d["error_kind"], d["error"])
        failed.append(ext)
        command("stop")
        continue
    assert d["channels"] == "2" and d["rate"] == ("48000" if ext == "opus" else "44100"), ext
    command("release")
    wait("playing")
    start = time.ticks_ms()
    command("pause")
    assert command("status")["state"] == "suspended"
    command("continue")
    d = wait("idle")
    elapsed = time.ticks_diff(time.ticks_ms(), start)
    print(ext, d["state"], d["finished"], elapsed)
    if d["finished"] != "1" or not 1700 <= elapsed <= 3000:
        failed.append(ext)
    command("stop")
assert not failed, failed
