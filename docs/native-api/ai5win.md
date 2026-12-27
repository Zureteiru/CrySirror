# elf AI5WIN developer reference

[All engines](README.md)

Mode: `adopt`.

## ABI and host contract

An archive `*.ARC` begins with the number of its entries. An entry has a name of 12 to 32 bytes, a size and a
place, each under a key that is constant in the file; the keys follow from the fact that the entries stand one
after the other. Six titles have an index of their own: see `Scheme` in `formats/archive.rs`. Scripts and data
are packed with LZSS, AIWIN packs them by bits.

A script is a row of statements. A statement is one byte and its values. A value is an expression in reverse
Polish order that ends with `FF`: up to `7F` a small number, `F1` and `F2` numbers of 16 and 32 bits, `80` and
above variables, `E0` to `F0` operators, `F3` to `F9` flags, words and longs. The numbers of the statements and
of some operators differ between seven kinds of code, `Code` in `profile.rs`:

| Code | Titles |
| --- | --- |
| `Classic` | YU-NO, SHANGRLIA |
| `Usual` | Isaku, Doukyuusei, Doukyuusei 2, Kakyuusei, Ai Shimai, Be-Yond, ELLE, Koihime, Yukinojou |
| `Marked` | Yukinojou 2, Refrain Blue: read marks, places for texts |
| `Stacked` | Hyakki: procedures that are put aside |
| `Subroutines` | Datsui Jan 2, the older Nonomura Byouin: arguments and subroutines |
| `Remake` | the remakes from 2003 on: choices in groups |
| `Aiwin` | AIWIN: drawing and sound are statements |

Variables are one block of memory with the name of the script, flags, 26 words, 26 longs and system variables
for the engine, then the data that scripts and pictures are loaded to. `Layout` in `profile.rs` has their places
for each title. A save is the first part of this block.

| Native area | CrySirror implementation | Return / completion |
| --- | --- | --- |
| Jumps, procedures, other scripts | `script.rs`, `aiwin.rs` | The next place. |
| Calls that wait | futures in `engine.rs`, polled once for each host step | The step ends; the call goes on in the next one. |
| Busy loops | 10,000 statements in one step | The step ends. |
| `System` 0 to 35: pointer, animation, saves, sound, files, colours, pictures, copies, input | `games/mod.rs` and the file of the title | At once, but for changes of the picture. |
| `Util`: what a title does alone | the file of the title | Long 18 or word 18 has the answer. |
| Letters | `FontLibrary` cells through `Io::glyph_wants` | The text goes on when the cells are there. |
| Animations | `anim.rs`, one step for each frame of the title | On their own; a script can wait for a slot. |
| Sounds | `PlayResident` | Waits end when the host reports the end. |

An operator that is not known stops with the script and its place. A call that is not known is reported once
and answers zero.

## Titles

| Title | What it does alone | Source implementation |
| --- | --- | --- |
| YU-NO, SHANGRLIA | columns of eight pixels, the map of the A.D.M.S. | `games/classic.rs`, `map.rs` |
| Isaku | a dungeon, a window over the picture | `games/isaku.rs`, `games/dungeon.rs` |
| Doukyuusei, Doukyuusei 2, Kakyuusei | towns, calendars, names, colours by the time of day | the files of their names |
| Ai Shimai to Yukinojou 2 | lists of saves, dungeons, notes | `games/modern.rs` |
| Refrain Blue | letters and a backlog of its own, waves, layers | `games/refrain_blue.rs` |
| Datsui Jan 2, Hyakki | layers, two pictures at once | `games/datsuijan2.rs` |
| The remakes | windows over the screen, settings, libraries of scripts | `games/remakes.rs` |
| AIWIN titles | menus, clocks, short films | `games/aiwin.rs` |

## YU-NO Windows utility switches

Both AI5WIN and AI5CHS dispatch these calls in the classic interpreter. Each
takes one numeric argument (zero disables, nonzero enables), without writing a
result register or changing the current frame. Neither is part of a FLAG save.

- `Util 100` (0x40a785) copies the green channel to all three components on
  palette load and on `System 9` palette application or fade.
- `Util 213` (0x40ab76) enables the menu wait. At a host poll the original
  event pump (0x4216e4) waits while the pointer is above the client area.
  Hosts that only supply the unknown position (-1, -1) keep running.

## YU-NO Windows area pointer

In AI5WIN.EXE and AI5CHS.EXE, `System 22` (0x4081f0) takes a mode and a
slot number from 0 to 8. Mode 0 registers the third argument as the callback
type and hides the slot. Modes 1 and 2 show and hide a registered slot.
Mode 3 requests a repaint of a visible slot. In modes 1 to 3 the low words
of the remaining arguments describe the invalidated rectangle (x, y, width,
height). CrySirror republishes the entire frame when the overlay changes.

`Util 101(x, y, style)` (0x40a79c) hides slot 0 at its old position, changes
the position and style, then shows and refreshes it. Coordinates are pixels
even when the script uses eight-pixel columns elsewhere. Repeating a position
waits for 32 ticks of the 15 ms timer (0x41c390). The initial position is
(16, 16) with style 0. The slots and position live outside FLAG saves.

Only callback type 0 draws (0x40ebb0, 0x40ec00). Its 32 by 32 tile comes
from surface 4, with palette index 8 transparent. Style 2 uses tile (0, 0).
Other styles select the row directly. For the column, 0x40ed70 finds the
first inclusive rectangle containing the pointer in the list at DATA plus
system long 6, without changing the script result. Add one to the high byte
of the area ID modulo 256. A miss (`ffff`) selects column 0. The overlay is
clipped to the 640 by 400 frame and leaves the script surfaces intact.

## Gaps

- `Util` 10 to 13, 31, 32, 41, 10000 and 11000 of Dragon Knight 4, its battles
- the game of tiles, the shop and the town of Datsui Jan 2 and 3
- `Util` 14 and 15 of Shuusaku, and the windows that its keys Space and F1 open
- `System` 3 of the two Yukinojou titles, their animations
- films in `STREAM.DAT`, `MOVIE.ARC` and as files
