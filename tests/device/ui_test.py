"""Device UDP smoke test. Use 'live' only with the speaker idle."""
import socket
import sys
import time

live = "live" in sys.argv
port = 8766 if live else 18766
addr = socket.getaddrinfo("127.0.0.1", port, socket.AF_INET, socket.SOCK_DGRAM)[0][-1]
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.settimeout(2)

def send(cmd):
    sock.sendto(cmd.encode(), addr)

def status():
    send("status")
    reply = sock.recv(2048).decode()
    assert reply.startswith("status "), reply
    return dict(item.split("=", 1) for item in reply.split()[1:])

def check(**expected):
    state = status()
    for name, value in expected.items():
        assert state[name] == value, (name, value, state)
    return state

initial = status()
print("start", initial["mode"], initial["bright"], initial["auto"])
if live:
    assert initial["mode"] == "base" and initial["overlay"] == "none", initial
try:
    if not live:
        send("auto on")
        check(auto="on", effective="48/18")
        send("bright 999 42")
        send("mode nonexistent")
        send("global 0" + " " * 256)
        check(mode="base", bright="80/30/60")
        for mode in "bt_mode netlost apmode muted wake asr think search speak error music base".split():
            send("mode " + mode)
            check(mode=mode)
    send("auto off")
    send("global 40")
    send("bright 60 20")
    send("dither on")
    check(effective="24/8", dither="on")
    send("face smile 350")
    time.sleep(0.08)
    check(overlay="face")
    send("overlay volume 37 500")
    time.sleep(0.08)
    check(overlay="volume")
    if live:
        values = []
        for i in range(30):
            with open("/sys/class/leds/clock-led%d/brightness" % (i+1)) as f:
                values.append(int(f.read()))
        # " 37 " on the physical 30-channel controller.
        assert [i for i, v in enumerate(values) if v] == [0,2,7,18,19,20,25,26], values
        assert max(values) == 36, values
        print("physical segments OK")
    send("overlay date 160")
    check(overlay="date")
    time.sleep(0.22)
    check(overlay="none")
    send("mode think 160")
    send("sync think")
    check(mode="think", persistent="base")
    time.sleep(0.23)
    check(mode="base")
    send("timer 75")
    time.sleep(0.12)
    send("timer 0")
    print("protocol OK")
    if live:
        send("mode speak 4000")
        for _ in range(25):
            time.sleep(0.1)
            info = status()
            if info["spec_ready"] == "on":
                break
        print("spectrum", info["spec_state"], info["spec_ready"], info["spec_bands"],info["spec_error"])
        assert info["spec_ready"] == "on", info
finally:
    send("mode " + initial["mode"])
    send("timer 0")
    send("dither " + initial["dither"])
    brightness = initial["bright"].split("/")
    send("bright " + brightness[0] + " " + brightness[1])
    send("global " + (brightness[2] if initial["auto"] == "off" else "100"))
    send("auto " + initial["auto"])
    sock.close()
