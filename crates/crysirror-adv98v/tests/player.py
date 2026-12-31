# SPDX-License-Identifier: MPL-2.0
"""Play a synthetic Adv98V installation through the desktop entry point."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def check(player, root):
    game = root / "game"
    folder = game / "Adv98V"
    folder.mkdir(parents=True)
    data = root / "data"
    boot = folder / "ADV98V.ini"
    # CHECK_FLAGS(1), then LOAD_FLAG(1) if the slot exists, or chain to the MES.
    boot.write_bytes(
        b"!Adv98V  Version 1.70.47\0"
        b'\xc7\x24\xbc\xa2\x0f\xea\xbf\x24\xa4\xb1"test.mes"\xa3\xff\xfe'
    )
    # FLAG[2] distinguishes the resume path from a restart. Only the resume
    # path can reach the two-option menu.
    (game / "TEST.MES").write_bytes(
        b"\xbc\xa2\x0c\x02\xad\x24\x24\xa2!Left\0\xa4!Right\0\xa3"
        b"\xa4!Enter to save\0\xab\x04\x02\xbe\x24\xab\xa3\xff\xfe"
    )
    command = [player, "play", game]
    probe = [*command, "--detect-only"]
    assert subprocess.run(probe, capture_output=True).returncode != 0
    (folder / "adv98v.OVL").write_bytes(b"MZ")
    plan = json.loads(subprocess.check_output(probe))
    assert plan["engine"] == "ADV98V" and plan["project"]["canvas"] == [640, 400]

    def play(*extra, frames=100):
        output = subprocess.check_output([
            *command, "--headless", "--no-audio", "--data-dir", data,
            "--frames", str(frames), *extra,
        ])
        session, = json.loads(output)["runtime"]["sessions"]
        assert session["engine"] == "adv98v"
        assert session["native"]["warnings"] == []
        return session["native"]

    track = root / "input.json"
    track.write_text(json.dumps([
        {"frame": 60, "pressed": ["enter"], "down": ["enter"]},
        {"frame": 61, "pressed": [], "down": []},
    ]))
    assert play("--input-track", track)["state"] == "WaitKey"
    slot, = data.rglob("FLAG1")
    record = slot.read_bytes()
    assert len(record) == 256 and record[255] == 255 and record[0] & 2
    assert record[154:163] == b"test.mes\0"
    assert not (game / "FLAG1").exists()
    resumed = play()
    assert resumed["state"] == "WaitMenu" and resumed["options"] == 2
    # Unencrypted R8 boot. This standalone clock pulse exercises the shared
    # register stream and both EXREG banks without including any game data.
    boot.write_bytes(
        b'!Adv98V  Version 1.75.63(R8)\0'
        b'\xc8"exreg.tcm"\x24'
        b'\xcd\x24"LOAD \'sysini.exr\'"'
        b'\xcd\x24"$33=$33+1"'
        b'\xcd\x24"L=$33:L\'=L:L=0:L=L\'"'
        b'\xcd\x24"SAVE \'sysini.exr\'"'
        b'\xd0"pulse.uso"\xd0\x24'
        b'\xb1"resume.mes"'
    )
    (game / "PULSE.USO").write_bytes(
        bytes([1, 0, 1, 0, 0, 0, 3]) + bytes(11) + bytes([0xb1, 8, 0xff])
    )
    (game / "RESUME.MES").write_bytes(b'\xbe\x25\xab')
    for n in (1, 2):
        # Leave time for the two queued atomic writes on a fast offline clock.
        state = play(frames=8000)
        assert state["state"] == "WaitKey"
        assert state["music"] == "pulse.uso"
        config, = data.rglob("SYSINI.EXR")
        raw = config.read_bytes()
        assert len(raw) == 2048 and raw[128 + 33] == raw[128 + 11] == n
        saved, = data.rglob("FLAG2")
        assert saved.read_bytes()[128 + 11] == n
    assert not (game / "SYSINI.EXR").exists()
    boot.write_bytes(b"!Unsupported version\0\xff\xfe")
    assert subprocess.run(probe, capture_output=True).returncode != 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    with tempfile.TemporaryDirectory() as directory:
        check(parser.parse_args().player.resolve(), Path(directory))
