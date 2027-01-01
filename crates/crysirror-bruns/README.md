# Bruns A3 adapter

Mode **adopt**. The adapter owns A3 definitions, expression evaluation, calls,
waits and serializable script state. CrySirror owns asset access, task execution,
time, input, layers, text and audio output. Scene loading and parsing run on a
bounded worker. The owner polls the result and executes a statement budget.
Restoring a snapshot discards outstanding scene and clock tasks and reacquires
them from the current client. Pending media and animation opens, capture,
profile writes and native input sessions must complete before a snapshot or restore.

## Input

Automatic launch requires `libscr.dll`, `umut.dll` and a readable
`scene/bruns0000.bso` defining set 0. Launch detection and the asset mount
use the shared Bruns reader from `crysirror_formats_arc` for EENZ/EENC
resources, UM3 audio and loose files. The VM receives logical assets via
client-scoped storage. Playback requires no preliminary export.

The 52OKZ100 initializer at 0x20c40 selects system table entry 0 at 0x25440.
When the installation has both system scenes, initialization begins at 9010
and the title runs at 9000. A title command can start user scene 0, and
the outer user return at 0x20b91 goes back to the title. A standalone
project without those system scenes starts at its configured user scene.

The default canvas is 800 × 600. `Config` can select the scene directory,
scene, set and canvas. If `args.txt` names a sibling `.cfg` file, the
launcher reads its window, resource, constant, color, part and flow tables.
Native working-directory and search-path directives are ignored. The reader
accepts UTF-8, UTF-16 with a byte order mark and Windows-31J. Logical
configuration and scene limits are 1 MiB and 8 MiB respectively.

## Native contract

Addresses refer to RVAs in the 52OKZ100 profile of the PE32 `libscr.dll`.
The executable and DLLs provide reference data only. The adapter does not load
native code.

- Definition, statement and expression builders at 0x4530, 0x46e0 and 0x4a70
  construct 63 node kinds. IDs 2–3 are constants, 4–15 are statements and
  16–64 are operations on signed integers, strings, registers and variable
  banks. The send-string builder at 0x56a0 emits selector −1, a string or control
  and a mark.
- Fetch at 0x5f70 advances the statement PC before dispatch. The tables at
  0x649c and 0x7a68 determine statement and expression behavior. Set jumps
  take effect after the outer call returns. An outer return without a target
  resumes the suspended script, returns to the title or halts a standalone scene. Userfunc can select a system scene or resume user code.
- The selector table at 0x4dd70 contains 162 distinct IDs, including aliases.
  The call path at 0x4dd20 receives the selector separately from the argument
  vector. Each 40-byte APValue holds a type tag, an integer at offset 8 or a
  wide string at offset 12. A completed UFResult updates Reflag at 0x1fc3c.

## Userfunc coverage

| Selectors | Behavior |
| --- | --- |
| 1000–1004, 1006–1017 | Layer setup, composition, masks, motion, transitions, picture ownership, stream controls, ordering, visibility and capture |
| 1020–1022, 1030–1033 | Single-picture selection and links, VRAM clear, draw, color matrix and copy |
| 2000–2003 | Background image, animated source rectangle, crossfade, slide, expansion, color flash, shake and completion |
| 2010–2015 | Cell images, field masks, motion, finish and removal |
| 2026 | Default or explicit message window position |
| 2050–2051, 2053–2064, 2103, 2120–2121, 2123–2135 | Parts, submenu visibility, position, size, order, opacity, event bindings, frames, labels, colors and image substitution |
| 2070–2072, 2150–2152 | Two separate RGBA faders with optional blocking and skip |
| 2080–2081 | Exit and custom confirmation dialogs |
| 2031 | Up to eight masked options, including temporary string references and optional cancel |
| 2090–2092 | Movie playback with audio, skip policy, stop and gain control |
| −1, 2021–2023 | Text, visibility, temporary string references, clears, read marks and advance waits |
| 2020, 2024–2025, 2030, 2100–2102, 4311, 4315, 4501, 5002 | Shared native zero-result handler at 0x51330 |
| 3000–3002, 3010–3012, 3020–3024 | Music streams, effect and voice playback, gain, fades, per-speaker volume and sequential voice indices |
| 4000–4002 | Timed input and part-event waits, fader completion, frame yield and key-wait flags |
| 4100, 4110–4113, 4120–4121, 4130–4132 | Temporary strings, flags, saved strings, configuration constants and read history |
| 4200–4205 | Slot metadata, save, restore, comments and quick save/load |
| 4300–4301, 4310, 4312–4314, 4320–4321 | History, page separators, voice metadata and binding to parts |
| 4400–4401, 4410–4412, 4421, 4430 | Route points, checkpoints, system-mode load/reset and flow page icons |
| 4500 | Delete numbered adapter captures under the client save root |
| 5000–5001, 5003–5005 | UTF-16 length and comparison, concatenation, numeric and date formatting |
| 5100, 5200–5201 | Host time, random draws and seed |
| 6000–6007 | Exit, scene and mode events, profile flush and fullscreen |
| 7000–7001, 8000–8002 | Message boxes, editable text, cursor selection and pointer coordinates |
| 30001–30003 | Window foreground request, privilege query and client-relative directory input |

Numeric holes fail as undefined. Dispatch coverage describes the supported
operation families. Parameter combinations and original file formats have
separate constraints.

## State and compatibility

- Slots, quick saves, flags, saved strings, read history and checkpoints use
  the adapter-specific `bruns-a3-profile.json` under the client save root.
  Loading a slot restores the script stack and retained presentation while
  preserving current system variables. Original save files are incompatible.
  Older adapter profiles without message layout and touch rectangles inherit
  those settings when the remaining saved configuration matches the game.
  Restoring generated image generations requires the same host resources.
- Route points use `spMap` coordinates, page, type, image number and labels.
  The adapter stores one checkpoint per point and draws visited icons.
  Branch duplication, connection routing and full title navigation policies
  are not modeled. Unrecognized system events report an error.
- Window visibility, fullscreen, foreground and CUR/ANI requests use host UI
  services. A text prompt accepts a client-relative asset directory. The VM
  runs with ordinary client permissions. Dates use the current host UTC
  offset, which may differ at a historical daylight-saving boundary.
- Event masks 1 and 2 return 16 and 18 for the primary and secondary buttons.
  Mask 4 returns a part event number. Masks 0x100 and 0x8000 report fader
  completion. Masks 0x2000 and 0x4000 return packed virtual keys or pointer
  events (0x56a40 and 0x56a70). Masks 0x400 and 0x800 check effect and voice
  completion. Other sources require more native mappings. During user skip,
  Userfunc 4000 mode 1 bypasses the wait and mode 3 clears skip before
  waiting. Other modes can return 16 for either button mask. Userfunc 4002
  enables or disables controls bound to the selected event. Choice UI uses
  default styling.
  Both advance controls wait for confirmation.

Audio playback passes client-relative names to the shared audio preparation
worker. For numeric references the adapter reads the resource patterns from
configuration and defaults to 52OKZ100 directory and number conventions.
Standalone scenes default to full volume until flags are
assigned. The audio decoder receives the logical stream from the asset mount.
Snapshots keep gain and voice index state, but do not seek active tracks.

## Presentation

GL picture IDs resolve through their owner (0x3d7c0). Pending drawing and
published layers are distinct. VRAM filters 1 and 2 use the matrices from
0x16810 through the shared color-matrix implementation. Captures use the
host framebuffer or an isolated Layer command batch. Script-facing capture
files are adapter-owned PNGs. Complex motion and mask effects and exact
transition timing remain outside this contract.

Stream pictures (1008, type 2) load StreamAnimeConfig on a
worker. Numeric references use the configured `:streamanime-` resource
pattern. The reader at 0x2a4d9 defines the basename, digits, extension,
loop index and `piclist` entries. Frame URLs may be literal asset paths or
numbered images. Each frame supplies a `waittime` and optional source
rectangle. Selectors 1010 and 1011 set playback and looping on the staged
or published surface. Snapshots retain frame positions and hold times.
The adapter accepts up to 8192 frames per list and 32768 per GL context.
Frame images must be readable by the host image service.

The cell update mask at 0x34820 selects visibility, position, size, texture
origin, texture extent, opacity and depth independently. Loose part images
use horizontal frame strips and a text child. Configured parts resolve
separate image URLs and source rectangles, text size and color, four button
states and timed animation frames. Missing animation durations inherit the
previous hold time. Hit testing uses the displayed rectangle. Non-rectangular and multi-event touch
maps, timed message window movement and per-option styling
are not reproduced. The two fader channels use shared RGB and opacity tracks.

The message window follows the configured background, text area, font size
and control positions. Configured buttons can open cascades, erase the window
and select skip or automatic advance. Automatic advance uses a three-second
hold. Explicit `#R` breaks reach the shared text layout. Palette changes in
the text stream are consumed and displayed in the default text color.

During a user text wait, a secondary click or Escape opens the system popup
at 9005. Saves taken through the popup record the suspended user continuation.
The system load menu stages the selected continuation until 6002 requests
a resume. A missing optional system intro movie returns −1 to the script.

The background handlers at 0x50550 and 0x50900 use source pixel coordinates.
A negative left edge selects the entire image. Image references default to
`image/grpNNNN.png`. Userfunc 2000 takes the asset, crop, effect, duration,
wait mode, keypad direction, curve and blend flag. Effects 10, 20 and 22
fade, slide or expand the incoming layer. The last flag adds a fade to 20
and 22. Effects 21 and 23 also move or shrink the outgoing layer towards
the opposite edge. They cut immediately for directions other than 2, 4,
6 and 8. Userfunc 2002 effect 201 interpolates the current image's crop
and reads the curve from argument 9 (one-based). Curves 1 and 2 use cubic
ease-out and ease-in. Other values use linear interpolation. Finishing
or replacing an effect commits its target and retires the temporary layer.
In user scenes, latched skip cuts image effects in modes 0 and 1. Modes
2 and 3 release the latch. Nonblocking effects keep advancing during
script input waits.

Userfunc 2031 reads a bit mask, eight labels, eight properties and a cancel
switch. The event handler at 0x51780 returns the original slot index (0–7) or
255 on permitted cancellation. The menu retains the per-slot properties in
snapshots. Navigation uses the keyboard or the shared rectangle hit test.

The movie service owns a single client-scoped handle. The adapter waits for
the first published picture before showing the returned surface, removes the
layer before retiring that handle, and reports decoder failure. Mode 2 disables
skipping. Numeric movie identifiers require configured basename, digit count
and extension. Literal asset paths use the normal client asset root. Playback
depends on the host decoder and the client asset mount. Media position belongs
to the host and is not reconstructed by the VM snapshot.
