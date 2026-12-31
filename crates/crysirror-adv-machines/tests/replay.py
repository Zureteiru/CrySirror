# SPDX-License-Identifier: MPL-2.0
"""Build original test scenes directly in the PJADV and ADVScript2 formats and play them."""
import argparse
import io
import json
import os
import shutil
from pathlib import Path
import struct
import subprocess
import tempfile
import wave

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


def nekosdk(folder, scroll=False, streak=None):
    def node(key, nxt, speaker, text, opcode=5, args=()):
        data = words(key, 0, 0, opcode) + words(*args).ljust(128, bytes(1)) + words(nxt) + bytes(64)
        for value in ["", speaker, text] + [""]*30:
            raw = value.encode("cp932") + b"\0"
            data += words(len(raw)) + raw
        return data
    (folder / "script").mkdir(exist_ok=True)
    if streak is not None:
        # A pixel alternates on each axis. Horizontal smearing must leave
        # the green channel intact, vertical smearing the red channel.
        image = Image.new("RGB", (800, 600))
        if 6 <= streak <= 11 or streak in (38,39,40,54,55):
            image.putdata([(255*(x%2),255*(y%2),96) for y in range(600) for x in range(800)])
        else:
            image.paste((224, 64, 96), (0,0,800,600))
        image.save(folder / "grid.bmp")
        mask_name = ""
        if streak == 2:
            mask_name = "split.bmp"
            mask = Image.new("RGB", (800,600))
            mask.paste((255,255,255),(400,0,800,600))
            mask.save(folder / mask_name)
        nodes = [node(1,2,"grid.bmp","",10), node(2,3,"","",6),
                 node(3,4,"","",12,(32,64,96)), node(4,5,mask_name,"",9,(streak,2400)),
                 node(5,0,"","Stop.")]
        (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(len(nodes)) + b"".join(nodes))
        return
    if scroll:
        Image.new("RGB", (1280, 720), (120,120,120)).save(folder / "base.bmp")
        Image.new("RGB", (640, 90), (128,128,128)).save(folder / "light.bmp")
        Image.new("RGB", (90, 360), (128,128,128)).save(folder / "shade.bmp")
        # Move the background by its native slot. x=100 is now exposed.
        move = (0,110,0,100) + (0,)*12 + (1,)
        nodes = [node(1, 6, "base.bmp", "", 10),
                 node(6, 2, "", "", 18, move),
                 node(2, 3, "light.bmp", "", 90, (120,0,0,1000,1)),
                 node(3, 4, "shade.bmp", "", 91, (121,120,0,1000,2)),
                 node(4, 5, "", "", 9), node(5, 0, "", "Stop.")]
        (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(len(nodes)) + b"".join(nodes))
        return
    (folder / "script/test.bin").write_bytes(b"NEKOSDK_ADVSCRIPT2\0" + words(3) +
        node(90, 14, "", "Rain at noon.") + node(91, 0, "", "unreachable", 999) +
        node(14, 0, "Nao", "The sky is clear."))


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


def test_neko_transitions(player, output):
    for selector in range(56):
        root = output.resolve() / f"neko-transition-{selector}"
        game = root / "game"
        game.mkdir(parents=True, exist_ok=True)
        nekosdk(game, streak=selector)
        # Scattered incoming pieces start a full diagonal offscreen.
        # Check their landing in the second half, alongside the outgoing
        # versions at the corresponding phase of their flight.
        late = selector in (36,37)
        label = "second-half" if late else "first-half"
        capture = root / f"{label}.png"
        with tempfile.TemporaryDirectory(dir=root) as qa:
            result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                     "--data-dir", qa, "--frames", "110" if late else "34", "--capture", capture],
                capture_output=True, timeout=60,
                env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2"})
        (root / f"{label}.log").write_bytes(result.stderr + result.stdout)
        assert result.returncode == 0, result.stderr[-1000:]
        with Image.open(capture) as im:
            rgb = im.convert("RGB")
            assert rgb.size == (800,600), rgb.size
            if 41 <= selector <= 52:
                vertical = selector in (43,44,47,48,51,52)
                n = rgb.width if vertical else rgb.height
                strip = [rgb.getpixel((v,300) if vertical else (400,v))[0] for v in range(n)]
                assert max(strip) >= 222 and min(strip) < 219, (selector,min(strip),max(strip))
                if selector % 2:
                    assert abs(min(strip) - 32) <= 2
                else:
                    assert min(strip) > 34
                assert (strip[0] < 219) == (selector < 49)
                for v in range(0,n,17):
                    assert strip[v] == rgb.getpixel((v,130) if vertical else (130,v))[0]
                print("NekoSDK blind", selector, "red range", min(strip), max(strip))
                continue
            if selector in (0,2):
                halves=sorted(rgb.getpixel((x,165))[0] for x in (200,600))
                assert halves==([32,32] if selector==0 else [32,224]), (selector, halves)
                print("NekoSDK immediate/mask",selector,halves)
                continue
            if selector in (1,53):
                red=rgb.getchannel("R").getextrema()
                assert 34 < red[0] <= red[1] < 222, (selector,red)
                print("NekoSDK full-screen",selector,"red range",red)
                continue
            if selector in (3,4,5):
                colors = set(rgb.crop((0,0,96,96)).getchannel("R").tobytes())
                assert len(colors)==2 and min(colors)<=34 and max(colors)>=222, (selector,colors)
                if selector != 5:
                    assert rgb.crop((0,0,4,4)).tobytes()==rgb.crop((4,4,8,8)).tobytes()
                else:
                    assert len(set(rgb.crop((0,0,4,4)).getchannel("R").tobytes()))==1
                print("NekoSDK dissolve", selector, "old and new visible")
                continue
            if selector < 12 or 38 <= selector <= 40:
                for axis in (0,1):
                    line = [rgb.getpixel((v,300) if axis == 0 else (400,v))[axis] for v in range(600)]
                    changes = sum(a!=b for a,b in zip(line, line[1:]))
                    reduced = selector in ((6,7,10,11,38,40) if axis == 0 else (8,9,10,11,39,40))
                    if reduced and selector >= 38:
                        assert max(line)-min(line)<230, (selector,axis,changes)
                    else:
                        assert (changes < 160 if reduced else changes == 599), (selector,axis,changes)
                    if selector % 2:
                        assert 0 < min(line) and max(line) < 255, (selector,min(line),max(line))
                print("NekoSDK mosaic", selector, "axes and blend checked")
                continue
            if selector <= 17:
                red = rgb.getpixel((400,300))[0]
                assert 34 < red < 222, (selector,red)
                axis = 0 if selector <= 14 else 1
                def line(i):
                    return rgb.getpixel((0,i) if axis == 0 else (i,0))[0]
                assert len(set(line(i) for i in range(500)))>1
                assert all(line(i)==line(i+3) for i in range(0,500,4))
                print("NekoSDK wave",selector,"red at center",red)
                continue
            if 30 <= selector <= 37:
                red = rgb.getchannel("R")
                lo,hi = red.getextrema()
                assert hi-lo > 8, (selector,lo,hi)
                assert lo>=30 and hi<=226, (selector,lo,hi)
                print("NekoSDK triangles",selector,"red range",lo,hi)
                continue
            if 22 <= selector <= 29:
                edge, center = [rgb.getpixel(p)[0] for p in ((3,3),(400,300))]
                incoming = selector in (22,23,26,27)
                assert abs(edge-(224 if incoming else 32))<=2, (selector,edge,center)
                if selector % 2:
                    assert 34 < center < 222, (selector,center)
                else:
                    assert abs(center-(32 if incoming else 224))<=2, (selector,center)
                print("NekoSDK rotation",selector,"red edge/center",edge,center)
                continue
            if selector < 22:
                edge, center = [rgb.getpixel(p)[0] for p in ((3,3),(400,300))]
                print("NekoSDK zoom", selector, "red edge/center", edge,center)
                assert abs(edge - (224 if selector<20 else 32))<=2
                if selector % 2:
                    assert 34 < center < 222
                else:
                    assert abs(center - (32 if selector<20 else 224))<=2
                continue
            axis = selector - 54
            same = [0,0]
            for x in range(200,600,3):
                for y in range(160,440,5):
                    p = rgb.getpixel((x,y))
                    assert abs(p[2]-96)<3, p
                    for k in (0,1):
                        same[k] += int(p[k] > 127) == ((x,y)[k] % 2)
            print("NekoSDK transition", selector, "unchanged channels", same)
            assert same[axis]<5000 and same[1-axis]>7400, same


def test_neko_scroll(player, output):
    root = output.resolve() / "neko-scroll"
    game = root / "game"
    game.mkdir(parents=True, exist_ok=True)
    nekosdk(game, scroll=True)
    capture = root / "scroll.png"
    with tempfile.TemporaryDirectory(dir=root) as qa:
        result = subprocess.run([player.resolve(), "play", game, "--headless", "--no-audio",
                                 "--data-dir", qa, "--frames", "60", "--capture", capture],
            capture_output=True, timeout=60,
            env={**os.environ, "CRYSIRROR_OFFSCREEN_PACING_MS":"2"})
    (root / "scroll.log").write_bytes(result.stderr + result.stdout)
    assert result.returncode == 0, result.stderr[-1000:]
    with Image.open(capture) as im:
        rgb = im.convert("RGB")
        assert rgb.getpixel((100,180))[0] < 10
        base,add,sub,overlap = [rgb.getpixel(p)[0] for p in ((300,180),(300,30),(150,180),(150,30))]
        print("NekoSDK normal, add, subtract, overlap", base, add, sub, overlap)
        assert add > base + 10 and sub < base - 10 and abs(overlap - base) < 4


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
    test_neko_scroll(args.player, args.output)
    test_neko_transitions(args.player, args.output)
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

    for build in [pajamas, nekosdk]:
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
            assert state["lines"] == (0 if build == pajamas else 1) + int(bool(events))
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
        raw = bytearray((args.output / "nekosdk/game/script/test.bin").read_bytes())
        (game / "a.bin").write_bytes(raw)
        struct.pack_into("<I", raw, 19 + 4 + 12, 0xbeef)
        (game / "b.bin").write_bytes(raw)
        assert b"multiple ADV scripts" in probe(game).stderr
        assert probe(game / "a.bin").returncode == 0
        failure = probe(game / "b.bin")
        assert failure.returncode != 0 and b"unsupported ADVScript2 node opcode 0xbeef" in failure.stderr
        print("Unrelated files, ambiguous entry, explicit selection and unsupported opcode passed.")


if __name__ == "__main__":
    main()
