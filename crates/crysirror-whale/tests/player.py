"""Run a self-authored Whale scenario through the desktop player."""
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import wave
import zlib


def solid():
    def chunk(tag, data):
        return (struct.pack(">I", len(data)) + tag + data
                + struct.pack(">I", zlib.crc32(tag + data)))

    header = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    pixels = (b"\0" + bytes([20, 80, 140]) * 2) * 2
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


SCENARIO = """*start
sp 0,"bg.png"
sp_wh 0,1280,720
sp_a 0,230
defsub show
show 7
SELECT "白,*white","黒,*black"
*white
【雪】「白い」
end
*black
【夜】「黒い」
end
*show
getParam %id
【空】「青い[n]空」
return
"""


def audio(play, root, game):
    # A single impulse gives an exact mixer peak at half gain.
    with wave.open(str(game / "click.wav"), "wb") as wav:
        wav.setparams((1, 2, 22050, 22050, "NONE", "NONE"))
        wav.writeframes(struct.pack("<h", 10000) + bytes(22049 * 2))
    (game / "script/0.txt").write_bytes(
        'sd_play 2,"click.wav",0\nsd_volume 2,50\n　確認\nsd_stop 2\nend'.encode("cp932"))
    result = json.loads(subprocess.check_output([
        *play, "--headless", "--frames", "45", "--data-dir", root / "state",
        "--capture", root / "audio.png",
    ]))
    mix = result["runtime"]["channel_audio"]
    assert mix["active"] == 1 and mix["rejected"] == 0
    assert abs(mix["peak"] - 5000 / 32768) < 0.00001, mix
    print("impulse", mix["peak"])



def extended(play, root, game):
    def write(name, source):
        (game / name).write_bytes(source.encode("cp932"))

    def check(label, scenario, frames=30000, presses=()):
        write("script/0.txt", scenario)
        track = root / "events.json"
        track.write_text(json.dumps(presses))
        result = json.loads(subprocess.check_output([
            *play, "--headless", "--no-audio", "--data-dir", root / "state",
            "--frames", str(frames), "--input-track", track,
            "--capture", root / (label + ".png"),
        ]))["runtime"]
        print(label, result["sessions"][0]["native"])
        assert result["sessions"][0]["yield"] == "WaitForInput", label
        return result["engine"]["layers"]["clients"]["1"]

    write("script/1.txt", """badLine
; first two lines must not execute
if %sum!=18
badSum
endif
setBtnRect 1,0,0,240,240
setBtnRect 2,300,0,240,240
eventWait %button
if %button!=2
badSelection
endif
clearBtn
sp_gxy 0,%x,%y
if %x!=240 || %y!=100
badTween
endif
【空】「完了」
end""")
    script = """newScriptInteger %sum,0
for %i,1,4
if %i==1
continue
endif
cal %sum,%sum+2*%i
next
sp 0,bg.png,0,0
sp_wh 0,100,120
sp_cut 1,bg.png,10,20,1,0,1,2
sp_b 1,1
sp_color 1,100,150,200
sp_giwh 1,%cw,%ch
if %cw!=1 || %ch!=2
badCrop
endif
sp_axy 0,240,100,100
sp_aa 0,180,100
sp_arz 0,90,100
sp_gray 0,1
fileJump 1.txt,3"""
    layers = check("jump", script, 30000, [
        {"frame": 21000, "pressed": ["down"]}, {"frame": 21100, "pressed": ["enter"]}])
    assert layers["1"]["rect"] == [240, 100, 100, 120], layers["1"]
    assert layers["2"]["uv"] == [0.5, 0, 1, 1]
    assert layers["2"]["blend"] == "add"
    assert layers["2"]["paint"]["tint"] == [100, 150, 200, 255]
    assert layers["1"]["opacity"] == 180
    assert abs(layers["1"]["transform"]["rotate"] - 1.570796) < 0.0001
    assert layers["10002"]["paint"]["text"] == "「完了」"
    write("logic.lua", "function twice(n) setScriptInteger(1,n*2) return n*2 end")
    write("logic.nut", "function more(a) {return getScriptInteger(1)+1;}")
    layers = check("guests", """newScriptInteger %n,6
loadLua logic.lua
funcLua %v,twice,%n
loadSqu logic.nut
funcSqu %out,more,%v
if %out!=13
badCallback
endif
　確認
end""")
    assert layers["10001"]["paint"]["text"] == "　確認"
    # A second player instance must rebind the saved source and sprites.
    slots = """newScriptInteger %flag,7
existSave 8,%exists
if %exists
setScriptInteger %flag,0
loadSave 8
badFallthrough
endif
sp 0,bg.png,21,33
sp_ax 0,121,1000
sleep 160
saveSave 8
sp_gxy 0,%partial,%dy
if %partial<=21 || %partial>=121
badPhase
endif
if %flag!=7
badRestore
endif
　復帰
end"""
    check("save", slots, 60000)
    slot, = (root / "state").rglob("slot-8.cry")
    original = slot.stat().st_mtime_ns
    layers = check("load", slots, 60000)
    assert slot.stat().st_mtime_ns == original
    assert layers["1"]["rect"][0] == 121
    assert layers["10001"]["paint"]["text"] == "　復帰"
    write("script/0.txt", """newScriptInteger %test,1
existSave 9,%exists
if %exists
loadSave 9
bad
endif
sd_play 3,click.wav,1
setMasterVolume 50
sd_volume 3,50
sd_panpot 3,0
sd_seekSample 3,10
saveSave 9
sd_status 3,%playing
if %playing!=1
badAudio
endif
　音
end""")
    for stage in ("audio-save", "audio-load"):
        proc = subprocess.check_output([
            *play, "--headless", "--frames", "12000", "--data-dir", root / "state",
            "--capture", root / (stage + ".png"),
        ])
        state = json.loads(proc)["runtime"]
        audio_info = state["channel_audio"]
        assert state["sessions"][0]["yield"] == "WaitForInput", state["sessions"][0]
        assert audio_info["active"] == 1 and not audio_info["rejected"], audio_info
        print(stage, state["sessions"][0]["native"])


def run(player, root):
    game = root / "game"
    (game / "script").mkdir(parents=True)
    (game / "script/0.txt").write_bytes(SCENARIO.encode("cp932"))
    (game / "bg.png").write_bytes(solid())
    play = [player, "play", game]
    plan = json.loads(subprocess.check_output([*play, "--detect-only"]))
    assert plan["engine"] == "Whale"
    for name, presses, text, count in [
        ("boot", [], "「青い\n空」", 0),
        ("keys", [{"frame": 3, "pressed": ["enter"]},
                  {"frame": 5, "pressed": ["down"]},
                  {"frame": 7, "pressed": ["enter"]}], "「黒い」", 1),
        ("click", [{"frame": 3, "pressed": ["space"]},
                   {"frame": 6, "pressed": ["mouse_left"], "pointer": [640, 330]}],
         "「白い」", 1),
    ]:
        track = root / "input.json"
        track.write_text(json.dumps(presses))
        capture = root / (name + ".png")
        result = json.loads(subprocess.check_output([
            *play, "--headless", "--no-audio", "--data-dir", root / "state",
            "--frames", "12", "--input-track", track, "--capture", capture,
        ]))
        state = result["runtime"]
        vm = state["sessions"][0]
        assert vm["engine"] == "whale" and vm["yield"] == "WaitForInput"
        assert vm["native"]["choices"] == count
        assert vm["native"]["depth"] == 1 - count
        layers = state["engine"]["layers"]["clients"]["1"]
        assert layers["10002"]["paint"]["text"] == text
        assert layers["1"]["opacity"] == 230
        assert layers["1"]["rect"] == [0, 0, 1280, 720]
        assert capture.read_bytes().startswith(b"\x89PNG")
        print(name, vm["native"])
    assert len({p.read_bytes() for p in root.glob("*.png")}) == 3
    audio(play, root, game)
    extended(play, root, game)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        run(sys.argv[1], Path(temp))
