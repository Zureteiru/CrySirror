# SPDX-License-Identifier: MPL-2.0
"""Build original test scenes directly in PJADV archives and play them."""
import argparse
import io
import wave
import json
import os
import shutil
from pathlib import Path
import struct
import subprocess
import tempfile

from PIL import Image


def words(*values):
    return struct.pack(f"<{len(values)}I", *values)


def pajamas(folder):
    table = b"PJADV_TF0001" + words(3) + b"River\0Bridge\0I crossed the bridge.\0"
    # First option loops. The second leads to the only spoken line.
    script = b"PJADV_SF0001" + bytes(20) + words(
        0x80010102, 1, 0x01010101, 0x01010203, 16, 40, 0x01010203, 22, 72,
        0x01010301, 0x80000307, 2, 0, 29, 0, 0x30000, 0)
    files = b"PJADV_FL0001" + words(2) + b"sky.epa".ljust(32, b"\0") + b"line.wav".ljust(32, b"\0")
    sky = b"EP\0\0" + words(1, 2, 1) + bytes([6, 10, 50, 20, 60, 30, 70])
    buf = io.BytesIO()
    with wave.open(buf, "wb") as stream:
        stream.setparams((1, 2, 22050, 0, "NONE", "PCM"))
        stream.writeframes(b"\0\0"*2205)
    parts = {"SCENARIO.DAT": script, "textdata.dat": table, "filename.dat": files,
             "SKY.EPA": sky, "line.wav": buf.getvalue()}
    index = payload = b""
    entries = [*parts.items(), ("SKY.EPA", sky)]
    for _, item in entries:
        index += words(len(payload), len(item))
        payload += item
    (folder / "archive.dat").write_bytes(b"GAMEDAT PAC2" + words(len(entries)) +
        b"".join(name.encode().ljust(32, b"\0") for name, _ in entries) + index + payload)


def test_pj_playlist(player, output):
    """Exercise the nonmodal graphic layer via the real desktop media service."""
    root = output.resolve() / "pj-playlist"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    clips = bytearray(32 + 104 * 3)
    clips[:13] = b"PJADVLISTFILE"
    clips[20:24] = words(3)
    for i, color in enumerate(["blue", "red", "yellow"]):
        name = f"{i}.mpg"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        f"color={color}:s=320x240:r=25:d=3", "-c:v", "mpeg1video",
                        "-f", "mpeg", "-y", game / name], check=True, timeout=30)
        row = 32 + 104 * i
        clips[row:row+len(name)] = name.encode()
        clips[row+64:row+68] = words(0xffffffff)
    (game / "clips.lst").write_bytes(clips)
    (game / "screen.def").write_text("layer=v_none\nsrclist=clips.lst\nxpos=14\nypos=16\n")
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"screen".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0The end.\0")
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(
        0x04000004, 6, 1, 0, 0x01000502, 1000,
        0x04060304, 6, 1, 0, 0x01000502, 1000,
        0x04060103, 6, 0, 0x80000406, 0, 16, 20, 0x30000, 0))
    for frame, expected in [(35, (0,0,1)), (95, (1,0,0)), (155, (1,1,0))]:
        capture = root / f"{frame}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", str(frame), "--capture", capture],
                                    env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"3"},
                                    capture_output=True, timeout=45)
        capture.with_suffix(".log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-900:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        state = report["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as im:
            rgb = im.getpixel((100,100))[:3]
        assert all(abs(v - 255 * ref) < 28 for v,ref in zip(rgb,expected)), (frame,rgb,state)
        assert state["lines"] == int(frame == 155), state
    print("PJADV movie layer, indexed jump, advance and concurrent dialogue passed.")


def test_movie(player, output):
    """Use a generated color field. This exercises the real movie decoder."""
    path = output.resolve() / "pj-movie"
    game = path / "game"
    game.mkdir(parents=True, exist_ok=True)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                    "color=blue:s=320x240:r=25:d=1", "-c:v", "mpeg1video",
                    "-f", "mpeg", "-y", game / "test.mpg"], check=True, timeout=30)
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(
        0x05030002, 1, 0x05030101, 0x80000406, 0, 16, 20, 0x30000, 0))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0The end.\0")
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"test.mpg".ljust(32, b"\0"))
    for frame in [24, 160]:
        capture = path / f"{frame}.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", path / "qa", "--frames", str(frame), "--capture", capture],
                                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "3"},
                                capture_output=True, timeout=45)
        (path / f"{frame}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-900:]
        report = json.loads(result.stdout.splitlines()[-1])
        assert not report["window_created"] and not report["audio_emitted"]
        state = report["runtime"]["sessions"][0]["native"]
        with Image.open(capture) as image:
            r, g, b = image.convert("RGB").getpixel((400, 300))
        if frame == 24:
            assert b > 220 and r < 20 and g < 20 and state["lines"] == 0
        else:
            assert b < 20 and state["waiting"] and state["lines"] == 1
    print("PJADV movie pixels and return to dialogue passed.")


def test_mark_blits(player, output):
    root = output.resolve() / "pj-blit"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"wait".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0Test.\0")
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
        words(0x80020302, 1, 0x80000307, 0, 16, 20, 1, 0, 0))
    (game / "graphic.def").write_text("[wait]\nxpos=110\nypos=130\nanime=tile.anm\n")
    palette = [(172, 19, 27), (15, 181, 56), (22, 51, 227)]
    tile = Image.new("RGB", (48, 48), palette[0])
    for i in [1, 2]:
        tile.paste(palette[i], (0, 16*i, 16, 16*i+16))
    tile.save(game / "atlas.png")
    code = words(24, 3, 0,0,48,16,0,0, 41, 3, 16,0,16,16,0,16,9,
                 42, 3, 32,0,16,16,0,32,9, 5, 20000, 0)
    (game / "tile.anm").write_bytes(b"ANM1" + words(1,48,48+len(code)) +
        b"\x03atlas.png".ljust(32,b"\0") + code)
    capture = root / "mark.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
            "--frames", "100", "--capture", capture, "--data-dir", qa],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
    (root / "mark.log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-500:]
    with Image.open(capture) as image:
        pixels = [image.convert("RGB").getpixel((118 + 16*i, 138)) for i in range(3)]
        assert pixels == palette, pixels
    print("PJADV retained mark blits through the image service passed.")


def test_picture_children(player, output):
    root = output.resolve() / "pj-children"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"base".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
        words(0x04000004, 1, 1, 0, 0x01000502, 20000))
    (game / "graphic.def").write_text(
        "[base]\ntype=normal\nsrc=base.png\nxpos=100\nypos=100\nanime=base.anm\n"
        "[leaf]\ntype=normal\nsrc=green.png\nxpos=200\nypos=100\nalpha=0\nanime=leaf.anm\n")
    base = (183, 43, 26)
    leaf = (23, 185, 55)
    Image.new("RGB", (36, 36), base).save(game / "base.png")
    Image.new("RGB", (36, 36), leaf).save(game / "green.png")
    fade = words(12, 255, 170, 0)
    (game / "leaf.anm").write_bytes(b"ANM1" + words(0, 16, 16 + len(fade)) + fade)
    for op, end, expected in [(15, 0, [base, leaf]), (28, 22, [base, (0, 0, 0)]),
                              (15, 19, [(0, 0, 0)] * 2)]:
        code = words(op, 1, 0, 5, 170, end, 0)
        (game / "base.anm").write_bytes(b"ANM1" + words(1, 48, 48 + len(code)) +
            b"\x11leaf".ljust(32, b"\0") + code)
        capture = root / f"{op}-{end}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
        (root / f"{op}-{end}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0 and b"static graphic only" not in result.stderr, result.stderr[-500:]
        with Image.open(capture) as image:
            pixels = [image.convert("RGB").getpixel((x, 112)) for x in (114, 214)]
            assert pixels == expected, (op, end, pixels)
    print("PJADV graphic attachment, independent fade, child and owner release passed.")


def test_speaker(player, output):
    root = output.resolve() / "speaker"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(2) +
        b"label".ljust(32, b"\0") + b"avatar".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(2) + b"Bob\0Test.\0")
    colors = [(250, 54, 76), (34, 190, 88)]
    tiles = Image.new("RGB", (64, 32))
    directory = bytearray(b"PJGraphicDef" + words(2))
    for i, name in enumerate([b"label", b"avatar"]):
        tiles.paste(colors[i], (32*i, 0, 32*(i+1), 32))
        record = bytearray(5752)
        struct.pack_into("<32s32s", record, 68, name, b"sheet.png")
        struct.pack_into("<ff", record, 5620, 100+200*i, 120)
        struct.pack_into("<4i", record, 5704, 32*i, 0, 32, 32)
        directory.extend(record)
    tiles.save(game / "sheet.png")
    (game / "graphic.bin").write_bytes(directory)
    with tempfile.TemporaryDirectory(dir=root) as qa:
        for phase, op in [("both", []), ("removed", [0x06010202, 16])]:
            (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) +
                words(0x06010001, 0x06010106, 16, 1, 0, 2, 0, *op, 0x80000307, 0, 16, 20, 1, 0, 0))
            capture = root / f"{phase}.png"
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
            (root / f"{phase}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-500:]
            assert json.loads(result.stdout.splitlines()[-1])["runtime"]["sessions"][0]["native"]["waiting"]
            with Image.open(capture) as image:
                pixels = [image.convert("RGB").getpixel((x, 128)) for x in (110, 310)]
                assert pixels == (colors if not op else [(0, 0, 0)] * 2), (phase, pixels)
    print("PJADV speaker registration, name and portrait atlas, and removal passed.")


def test_capture(player, output):
    root = output.resolve() / "group-capture"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"tiles.tga".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    tiles = Image.new("RGBA", (800, 600), (190, 51, 23, 255))
    tiles.paste((12, 36, 127, 255), (400, 0, 800, 600))
    tiles.save(game / "tiles.tga")
    code = words(0x01030903, 80, 60, 0x04000004, 901, 1, 0,
                 0x04040207, 2, 901, 0, 0, 200, 600,
                 0x04040905, 2, 901, 400, 0, 0x04040404, 2, 0, 0, 0x04040a03, 2, 901,
                 0x04000b03, 0, 6, 0x04040004, 7, 80, 60, 0x04040c02, 7,
                 0x04041003, 7, 12, 0x01000502, 10000)
    (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + code)
    with tempfile.TemporaryDirectory(dir=root) as qa:
        capture = root / "merged.png"
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
            "--frames", "150", "--capture", capture, "--data-dir", qa],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
        (root / "capture.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-500:]
        data = next(Path(qa).rglob("thumb012.gra")).read_bytes()
        assert data[:16] == b"THUM" + words(0, 80, 60)
        reduced = Image.frombytes("RGBA", (80, 60), data[16:], "raw", "BGRA")
        with Image.open(capture) as full:
            for image in (full.convert("RGB"), reduced.convert("RGB")):
                for x in (1, 3, 5, 7):
                    actual = image.getpixel((image.width * x // 8, image.height // 2))
                    expected = tiles.getpixel((500 if x == 1 else 100 * x, 300))[:3]
                    assert max(abs(a - b) for a, b in zip(actual, expected)) <= 1, (actual, expected)
    print("PJADV group composition and scaled object writeback passed.")


def test_thumbnail(player, output):
    root = output.resolve() / "thumb"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    (game / "filename.dat").write_bytes(b"PJADV_FL0001" + words(1) + b"source.tga".ljust(32, b"\0"))
    (game / "textdata.dat").write_bytes(b"PJADV_TF0001" + words(0))
    Image.new("RGBA", (32, 32), (190, 51, 23, 255)).save(game / "source.tga")
    with tempfile.TemporaryDirectory(dir=root) as qa:
        for phase, code in [
            ("write", [0x01030903, 32, 32, 0x01031204, 2012, 10, 0,
                       0x04040103, 5, 1, 0x04040a03, 5, 2012, 0x04040302, 5,
                       0x01031103, 2012, 10, 0x04000102, 2012]),
            ("read", [0x01031204, 2012, 10, 1]),
        ]:
            (game / "scenario.dat").write_bytes(b"PJADV_SF0001" + bytes(20) + words(*code, 0x01000502, 10000))
            capture = root / f"{phase}.png"
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "100", "--capture", capture, "--data-dir", qa],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"}, capture_output=True, timeout=60)
            (root / f"{phase}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-500:]
            if phase == "write":
                saved = list(Path(qa).rglob("thumb010.gra"))
                assert len(saved) == 1, saved
                assert saved[0].read_bytes() == b"THUM" + words(0, 32, 32) + bytes([23, 51, 190, 255]) * 1024
            else:
                with Image.open(capture) as image:
                    assert image.convert("RGB").getpixel((10, 10)) == (190, 51, 23)
    print("PJADV THUM save and separate-process readback passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--movie", action="store_true", help="Exercise PJADV movies with local ffmpeg")
    args = parser.parse_args()
    test_speaker(args.player, args.output)
    test_picture_children(args.player, args.output)
    test_mark_blits(args.player, args.output)
    test_thumbnail(args.player, args.output)
    test_capture(args.player, args.output)
    if args.movie:
        if not shutil.which("ffmpeg"):
            parser.error("--movie requires ffmpeg")
        test_movie(args.player, args.output)
        test_pj_playlist(args.player, args.output)
    def probe(entry):
        result = subprocess.run([args.player.resolve(), "play", entry, "--headless", "--no-audio",
            "--frames", "30", "--data-dir", args.output.resolve() / "negative-qa"],
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"},
            capture_output=True, timeout=30)
        return result

    for build in [pajamas]:
        root = args.output.resolve() / build.__name__
        game = root / "game"
        game.mkdir(parents=True, exist_ok=True)
        build(game)
        images = []
        for name, events in [("before", []), ("after", [{"frame": 30, "pressed": ["mouse_left"], "pointer": [400, 318]}])]:
            track = root / f"{name}.json"
            track.write_text(json.dumps(events))
            capture = root / f"{name}.png"
            result = subprocess.run([args.player.resolve(), "play", game, "--headless", "--no-audio",
                "--frames", "65", "--input-track", track, "--capture", capture, "--data-dir", root / "qa"],
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS": "1"},
                capture_output=True, timeout=90)
            (root / f"{name}.log").write_bytes(result.stderr + result.stdout)
            assert result.returncode == 0, result.stderr[-900:]
            report = json.loads(result.stdout.splitlines()[-1])
            assert not report["window_created"] and not report["audio_emitted"]
            state = report["runtime"]["sessions"][0]["native"]
            print(build.__name__, name, state, flush=True)
            assert state["lines"] == int(bool(events))
            assert state["waiting"] or state["choosing"]
            with Image.open(capture) as image:
                image = image.convert("RGB")
                assert image.size == (800, 600) and max(image.getextrema()[0]) > 180
                if build == pajamas:
                    r,g,b = image.getpixel((25,25))
                    assert r > g > b > 0, (r,g,b)
                images.append(image.tobytes())
        assert images[0] != images[1]

    with tempfile.TemporaryDirectory(dir=args.output.resolve()) as temp:
        game = Path(temp)
        bad = bytearray((args.output / "pajamas/game/archive.dat").read_bytes())
        bad[-1] ^= 1
        (game / "archive.dat").write_bytes(bad)
        failure = probe(game)
        assert failure.returncode != 0, failure.stdout

    # A common extension or conventional filename must not claim the project.
    with tempfile.TemporaryDirectory(dir=args.output.resolve()) as temp:
        game = Path(temp)
        for filename in ("script.bin", "scenario.dat", "sys4ini.bin"):
            (game / filename).write_bytes(b"unrelated file")
        assert b"no supported game engine" in probe(game).stderr

if __name__ == "__main__":
    main()
