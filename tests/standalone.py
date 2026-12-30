"""Exercise the first install in a temporary home without ARM hardware."""
from pathlib import Path
import subprocess
import tempfile


with tempfile.TemporaryDirectory() as tmp:
    home = Path(tmp).resolve()
    stage = home / "stage"
    stage.mkdir()
    subprocess.run(["tar", "-xf", "target/capsula-rs-full.tar", "-C", stage], check=True)
    subprocess.run(["shasum", "-a", "256", "-c", "SHA256SUMS"], cwd=stage, check=True)
    for path in stage.rglob("*.sh"):
        subprocess.run(["sh", "-n", path], check=True)
    for path in [*stage.glob("capsula-rs/capsula-*"), stage / "tinyasr/stream-warm",
                 *stage.glob("microp/*/bins/*.so"), stage / "microp/micro_hal/bins/btoutput"]:
        header = path.read_bytes()[:20]
        assert header[:6] == b"\x7fELF\x02\x01" and header[18:] == b"\xb7\x00", path

    # Stub device-specific preflight only. Keep the checksummed script intact.
    script = (stage / "first-install.sh").read_text()
    script = script[:script.index('test "$(id')] + script[script.index("paths="):]
    script = script.replace("/home/", f"{home}/").replace("sha256sum", "shasum -a 256")

    def install(ok):
        result = subprocess.run(["sh", "-c", script, "./first-install.sh"], cwd=stage,
                                capture_output=True, text=True)
        assert (result.returncode == 0) == ok, result
        return result.stderr

    existing = home / "a_settings.ini"
    existing.write_text("keep")
    assert "Already exists" in install(False)
    assert existing.read_text() == "keep" and not (home / "capsula-rs").exists()
    existing.unlink()
    config = stage / "a_settings.ini"
    data = config.read_bytes()
    config.write_bytes(data + b"bad")
    install(False)
    assert not (home / "capsula-rs").exists()
    config.write_bytes(data)
    install(True)
    assert (home / "tinyasr").stat().st_mode & 0o777 == 0o700
    assert (home / "tinyasr/streaming").exists()
    assert "Already exists" in install(False)
    print("Standalone install OK")
