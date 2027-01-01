# Light.vn

Integration mode is `adopt`. The adapter opens UTF-8 scenarios under the
configured script directory. The shared archive provider mounts VNDAT
members and resolves numbered MCDAT files through the installation's
`Data/_/0.mcdat` index. A lookup normalizes separators and letter case.
Directory listings preserve the indexed spelling. Ambiguous paths fail
when the bank is mounted. Play and unpack use the same logical paths for
scripts, plugin resources and media. A loose project can use the same
directory layout. `Config/settings.xml` supplies the entry point
and logical canvas. A project-local `Commands.xml` provides canonical names,
localized spellings, signatures, options and text markers. A declaration
describes syntax. An executable command also needs a matching handler in
the VM. Unknown commands and unsupported operands report the active
script and line. If the script explicitly disables `errorOnNoCommandMatch`,
unmatched names are recorded in diagnostics. Invalid operands for declared
commands still stop execution.

## Execution

Each client has a bounded worker for script and table loading. Bookmarks,
parameterized script calls, conditional branches, command chains, counted
commands and command macros retain their own control flow. A repeated
bookmark can be reached by falling through. An explicit jump to that
name reports an ambiguous target. A final pipe can terminate the line.
Bookmark arguments resolve in the caller before binding the parameters.
Quoted arguments remain literal. A local jump retains the bindings needed
to restore the caller on return. Jumps to a file or `current` evaluate
arguments before releasing outgoing locals. A final file jump also
unwinds the caller stack. A selected branch can schedule a quoted
command chain against the regular step budget. Skipped branches leave
interpolations unevaluated.
A selected branch can expand one command macro. Replacement text is
never recursively expanded. Each parallel script can execute one statement
per owner tick and consumes the shared
step budget. State loops select a bookmark using a prefix and the object's
current state, with one active invocation per owner. Nested asynchronous
platform and table operations in parallel scripts are rejected.
A foreground call can pause older jobs with `pauseLowerScripts`. It
releases the pause explicitly or by returning from the owning call.

Composite textures accept signed coordinate expressions per overlay.
`tweenEnd` stops the selected tracks at their current values and
`finishTweens` moves tracks to their endpoints. Both default to the current
screen space and accept `sameLevelScreenSpaces` and `allScreenSpaces`.
The same selectors apply to `inverse`, layer depth and media transport.
`clear allScreenSpaces` releases the full scene.

Variables can hold numbers, Unicode strings and references to lists and
maps. A list initialized with a nested container gets independent rows.
`eraseVars2` matches variable names by regular expression and preserves
system settings. New local bindings expire on return. Assignments to existing caller
variables remain visible. The bounded collection heap traces live references
between statements. Each client uses an independent MT19937 stream with
seed 5489 and preserves its cursor and state in snapshots. Exact sequences
may differ from the original. Calendar expressions sample the host civil
clock through a separate worker request. Desktop platform queries use the
Windows, macOS and Linux host profile with mouse and keyboard input, a
resizable window and an explicit exit. These queries report platform
capabilities independently of the current fullscreen mode.

## Host services

The host owns rendering, fonts, input, window presentation, movie decoding
and audio transport. Native object names refer to client-owned layers.
Position, rotation, size, opacity and modulation use shared motion tracks.
The VM translates native layer depth at 100 z units per layer. Nine-slice
geometry and composite textures use shared image partitions and retained
scene snapshots. Explicit bitmap masks use local snapshots and
destination alpha blending. The mask may move or scale independently of the target.
The adapter assumes untransformed target axes and a common coordinate
space. Automatic source-space masks require aligned bitmap origins.
Animation players keep independent cursors and may share an immutable
frame definition. Shared motion tracks drive repeated and reversing loops.
Relative zoom adds scale offsets to the current axes. Reversing loops sample
the same easing in both directions and finish at the start after an even
number of passes. Reversing loops round their total duration up to a whole
millisecond. An acceleration parameter accepts a number or the full
option string. Acceleration groups `a2` through `a19` use the shared
quadratic, cubic, quartic, back, elastic and bounce curves. The exact
curvatures can differ from the original.
Queued commands use the previous start time as their delay origin. The
presenter holds its completed frame for `allowRender false` and during
script or resource preparation under `scriptReadType 1`.

The shared font library loads named faces from `Fonts` and explicit
plugin paths on demand. Text and message windows use shared font
measurement and glyph placement. A positive fractional outline radius
rounds up to a whole pixel. Layer removal cascades through owned
children such as window skins. Buttons can use the alpha coverage of the
normal image to distinguish overlapping hit areas.
Dialogue tables load through client storage. Buttons, backlog controls,
key triggers, timers, variable observers and modal results dispatch script
actions on the owner thread. Voice sequences use bounded decimal filename
fields. Loop regions require the source clock of a prepared audio channel.
Named channels resolve bookmark parameters such as `BGM(_num)` before
playback and fades. A timed movie volume change uses the shared scalar
tween on the simulation clock. A new change starts at the current gain.
A movie layer acquires its surface after the first published frame and
detaches it before the resource is released. Movie chroma keys apply the
shared YUV distance filter to immutable decoded frames on the worker.
It retains at most one pending frame per decoder and publishes a separate
client surface. The similarity, edge width, spill and matte preview options
approximate the native shader. HSL tint uses shared colour conversion
and animates RGB multipliers. Relative RGB changes sample the existing
multipliers and clamp each colour channel.

Runtime snapshots retain logical script state, collection aliases, input
edges, timers and playback policies. Restoring drops pending reads and
reacquires scenarios against the same configuration.

## Scene and media commands

Orthogonal Tiled maps accept embedded tilesets and integer cell arrays.
Tile walking and collision callbacks use the owner's simulation clock.
Collision queries use the shared physics library. Compressed tile data,
flipped tiles, external tilesets and automatic separation under nested
parents require more native layout information.

Camera following uses a smoothed world-space target. Ordinary sprites use
depth ordering. Per-pixel depth tests require a projected mesh with a
compatible material. The 3D path accepts glTF and GLB models, point lights
and six sky faces. Lighting on flat images and camera attachment on 3D
models are outside this path.

Particle makers keep their range settings and random stream in the VM.
Live children restart on slot restore. The default emission cadence is
one spawn per poll. `sound_cg` uses the source channel’s current peak or
its retained history. Future peaks are unavailable. Synchronized tracks
are realigned when their clocks differ by more than 80 ms.

`shaderEffect` and `shaderEffectAuto` select fixed grayscale, inversion,
sepia, blur and pixelation profiles. The host receives shared filters
or predefined shader programs. An unknown program or a conflict with
an existing mask produces a script error.

`open` sends HTTP and HTTPS requests through the host desktop provider.
Local programs and arbitrary OS paths are unsupported. In standalone play,
`breakpoint` records the line in VM diagnostics. `createDummyCG` renders
the supplied labels into a detached canvas and writes PNG files beneath
`DummyCG` in the client save directory. Screenshots use `Screenshots`
in the same directory.

## Scenario save slots

Scenario commands store a CrySirror-specific JSON catalog named
`lightvn-slots-v1.json` in the client's save mount. Original Light.vn
save files remain separate and are incompatible. The worker reads the
catalog on demand and commits edits by atomic replacement. A pending
write, thumbnail or confirmation blocks runtime snapshots. The catalog
holds up to 256 entries numbered 0 to 65535 within 32 MiB. Quick saves
use slot 0. Slots retain the current animation frame, elapsed time within it and
the source frame of each active audio channel. Loading uses the current mix
and restores pause and loop settings. Followers synchronise to their parent
on the next tick. Movies reopen from their logical paths at the saved
position. Held frames use the final picture timestamp and a paused decoder.
The layer remains empty until the decoder publishes a frame. A thumbnail
can include a frozen movie frame unless chroma keying is active. Saving
requires completed audio preparation and no active parallel scripts,
variable or velocity tracks or pending layer removals.

A load restores the script location, saved layers and `datavar` bindings.
`lvSaveInfo` exposes `text`, `script` and `line`. When the script sets
`vn_save_time_format`, the host samples local civil time for `date`.
Saved scalar variables can be read and edited by slot.
`noSaveRange` excludes matching layers and descendants, buttons, named
variable observers, timers and audio channels from the saved state.
`noSaveSSRange` applies to preview capture only. When the host supports
detached capture, image commands can read the preview at the virtual path
returned by `lvSaveImagePath`.

Manual rollback points and automatic text-wait points use the same
stationary scene capture and variable policy. History stays in memory and
in runtime snapshots. Each point excludes earlier history. Oldest points
expire at the script-selected limit or the host ceiling of 4096 points
and 32 MiB of serialized history.

Global and system variables use separate versioned client save files.
Version 1 stored booleans as numbers. An explicit boolean default guarded
by an undefined check restores the type while preserving the saved value.
Numeric counters keep their type.
Packaged settings are read-only. Temporary global bindings live in memory
and remain independent of the selected slot.

The expression bridge accepts individual function statements. Full Lua
programs and arbitrary shader programs require separate execution
capabilities. Project commands depend on definitions from the installed
scripts. Masked fades and image swaps use the shared scene transition,
which can also affect another layer changing in the same frame.

## References

- [Command notation and acceleration groups](https://wikiwiki.jp/lightvn/command)
- [Scenario statements and control flow](https://wikiwiki.jp/lightvn/beginnerGP)
- [Variables](https://wikiwiki.jp/lightvn/commands/var) and [functions](https://wikiwiki.jp/lightvn/funcs)
- [Interaction commands](https://wikiwiki.jp/lightvn/commands/UI)
