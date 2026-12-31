# Native ADV script adapters

Mode `adopt`. The PJADV player uses
client storage, a bounded script worker, CrySirror layer commands, input edges,
host audio preparation and VM snapshots. The launcher reads data files only.

```sh
cargo build --profile dev-release --locked -p crysirror-desktop --bin crysirror
target/dev-release/crysirror play "/path/to/game"
```

Left click, Enter or Space advances the message. Use Up and Down followed by
Enter for a PJADV choice, or click its row.

## Pajamas

`pajamas` reads PJADV SF0001 from loose files and GAMEDAT volumes. The launcher
looks for `scenario.dat` in a package and accepts `textdata.dat` or
`textdata.bin`, and `filename.dat` or `filename.bin`. Loose tables take
precedence. The filename table uses 32-byte fields. Playback includes branching,
choices, messages, simple picture placement and audio preparation. The adapter
also accepts the dlscenario/dltextdata/dlfilename table set. It uses a shared
message window and an 800 × 600 default canvas. The launcher selects
1280 × 720 for a packed PJGraphicDef directory with 5752-byte entries. Normal and background entries
in graphic.def map symbolic layer names to source files, atlas regions,
coordinates and initial opacity. Simple reveals, parallel motion and opacity
tracks, button groups with ANM2 hover states, message rectangles, film
playback, mixer controls and a subset of script preferences are implemented.
Scroll groups support rail and thumb registration, buttons, dragging, clipping and
variable writes. Registered speaker graphics, log selection, paging and voice replay are available. Continuous log composition, arbitrary BNM animation and extended
transition programs remain incomplete. A recognized archive does not establish the script version.

[Instruction details](../../docs/native-api/pajamas.md)


## Verification

Run the PJADV tests and the desktop harness from the repository root.
The harness uses Pillow and local ffmpeg for silent movie test patterns.

```sh
cargo test --profile dev-release --locked -p crysirror-adv-machines --features crysirror-image/clip --lib
python3 crates/crysirror-adv-machines/tests/replay.py target/dev-release/crysirror target/pj-replay --movie
```
