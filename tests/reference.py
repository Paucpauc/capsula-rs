"""Generate physical LED frame vectors from the original renderer without hardware."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "capsula/src"))
from micro_ui import effects, ring, faces
from micro_hal import hal_ring, lib_display

def emit(name, phase, frame):
    print(name, phase, bytes(frame).hex())

for name, config in ring.MODES.items():
    for phase in range(512):
        data = None
        effect = config["effect"]
        if effect == "spectrum":
            if phase < 256:
                effect = config["fallback"]
            else:
                data = [(phase + 17*i) % 256 for i in range(6)]
        colors = effects.frame(effect, 12, phase, config, data)
        emit(name, phase, hal_ring.build_frame(colors))

lib_display.brightness(80)
for name in faces.face_names():
    emit("face", name, lib_display.frame_masks(faces.face_masks(name), colon=faces.FACE_COLON))
for v in range(101):
    emit("volume", v, lib_display.frame(f"{v:3d} ", colon=False))
for h in range(24):
    for m in range(60):
        emit("time", h*60+m, lib_display.frame(f"{h:02d}{m:02d}"))
