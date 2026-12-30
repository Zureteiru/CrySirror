# Whale

Mode: **adopt**. The adapter interprets Whale line scripts. CrySirror owns the
asset namespace, DAT reader, scene layers, text shaping, input and media workers.
No Windows executable or plugin runs. The adapter does not write to the game
directory. Native save layout is unverified.

## Script profile

The text grammar follows the third-party parser in VNTranslationTools
(`VNTextPatch.Shared/Scripts/WhaleScript.cs`, commit
`36fbe909d02f2e9bb187443e03e2df595f56bfec`). The interpreter indexes
logical instructions and keeps physical line numbers for error messages.
The full native dispatch table is still unknown.

## Installation and resources

Start with `crysirror play <directory>`. The installed layout requires
`script.dat`, `arc0.dat`, the plugin set and a THOR opening movie. The
launcher uses the dimensions of `mv/OP_L.dat` or `mv/OP.dat` as a provisional
canvas. Each volume gets its own client-relative mount.

The shared `whale/dat` reader accepts optional inputs at the selected game
root. The host reads `whale-files.txt` as UTF-8 with one asset path per line.
A matching UTF-8 `whale.lst` takes precedence over this list. Its first line
holds the edition title, followed by asset paths or `unk:` plus a 16-digit
hexadecimal ID for an explicitly unidentified entry. Only listed unidentified
entries can be omitted from the mount. The host supplies the CP932 title to
the client-scoped provider unless the user supplies raw `whale.key` material.
The detection plan contains only the companion path. An incompatible index
or missing required profile stops launch before the first script instruction. The 2021 Waga Himegimi ni Eikan o
package has an unsupported script index under the current DAT profile.

Loose scenarios use `script/0.txt` with CP932 or BOM-marked UTF-8. A loose
scenario with no THOR opening defaults to 1280 × 720. Names resolve through
the host asset root and then descending mounted volume priority. Decoding and
I/O are shared with the rest of the player. THOR uses a 44-byte header, an
optional bounded Vorbis stream, and a separate Theora stream.

## Scenario execution

The 2016 and 2021 Windows builds contain names for the scenario commands
and register separate Lua and Squirrel callbacks. In the 2021 build,
`fileJump` reads a string and a positive integer, then subtracts one from
the integer. This adapter interprets that value as a physical source line.
It indexes the first executable record at or after the requested line.
Blank lines, comments and labels count toward source positions. A successful
jump keeps variables and replaces the script-local call and loop stacks.
Within one file the PC counts executable records. Errors report the file
and physical line.

The following forms describe the adapter's operand conventions. The
registration names alone do not establish parity with a particular edition.

- `defsub`, `undefsub`, `gosub`, `getParam`, `goto` and `return` use a bounded
  stack. Integer expressions use signed 32-bit operations and short-circuit
  logical operators. Blocks accept `if`, `elseif`, `else`, `endif` or braces.
  `for counter,first,last[,step]` uses inclusive bounds with `next`, `break`
  and `continue`. CP932 byte offsets apply to `mid`.
- `【speaker,tag,...】`, `[n]`, single-message `CS` and `MS.HS` records and
  `SELECT "caption,*label"` use host layers. `preMessGosub` runs before
  a page, `sufMessGosub` after dismissal. The first advance during timed
  reveal completes the page. Auto and skip stop at choices. `setBtnRect`
  and sprite buttons support pointer hits, directional focus, confirmation
  and cancellation. `eventWait %result` returns the button ID or -1.
- `sp_cut id,asset,x,y,sx,sy,w,h` selects a source rectangle. Position,
  size, opacity, Euler angles and layer order have independent scalar tracks.
  Animated forms such as `sp_axy id,x,y,ms[,curve[,delay]]` use the shared
  scene easing curves. The VM suspends the local animation clock while
  waiting for a blocking file operation. Blend numbering and optional track
  arguments are provisional.
- The shared audio owner handles playback, gain, pause, panning and seek.
  Group gain and mute apply to pending and active voices. `movie <asset>`
  is a CrySirror extension for the host media path.
- `loadLua` and `loadSqu` read source files. `execLua` and `execSqu` evaluate
  source in the corresponding session. `funcLua` and `funcSqu` accept an
  optional output variable, a global name and scalar arguments. Both
  interpreters expose script-variable access and canvas dimensions. They
  receive no OS handles or native library loader.

## Save scope

Framework snapshots store logical state, including call frames, selections,
message timing, variables and sprite tracks. A restored VM reopens the
installed scenario during preparation and checks its checksum before it
executes. Script slots use the save mount under `whale/slot-<number>.cry`.
The worker checks the slot payload and scenario before installing the
candidate. `pushSave` holds one in-memory checkpoint. Slot captions, write
protection, existence and deletion apply only to CrySirror slots.
`saveText` also writes under the save mount.

Windows slot import and export remain unverified. Active guest heaps and
movie playback cannot be snapshotted. Voice and portrait selection from
message tags, native movie and effect subcommands, the complete guest API,
game-specific menu layouts and the full dispatch tables across editions
remain unresolved. Unknown commands fail with source context.
