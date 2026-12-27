# ILLUSION legacy 3D engines

[Engine Wiki](../README.md) · [Native formats and state](../../../crates/crysirror-illusion/README.md)

## Discovery

Use `crysirror play <directory-or-executable> --detect-only`. The
[detector](../../../crates/crysirror-launch/src/detect/illusion.rs)
runs after existing engines, including [Unity](unity.md). It looks for
a 32-bit x86 player with an ILLUSION registry path and native ground-map
and camera references, together with a validated ground map or paired
external index. The executable is read as data. Different executable
names, pack stems and numbers of packs are allowed. The 2004 AI2 registry
profile identifies Jinkou Shoujo 2. Other matching players report
`legacy-x86` without asserting compatibility with another title.

## Resource layouts

| Layout | Meaning |
| --- | --- |
| `gmap-10` | Up to ten indexed collision mesh parts, triangle planes, 27-byte navigation nodes, recorded routes and lengths. A missing path stays unreachable. Route cost uses the XZ plane. |
| `camera-7` | A bank of up to 20 seven-float camera presets. Camera selection wraps and each bank retains its own cursor. |
| `index-128` | A table of 128 little-endian positions and 128 corresponding 512-byte blocks. The first position is 20. Occupancy and pack bounds are validated. Slot counts do not give resource counts. |
| `points-5x50` | Five groups of three-component points with trailing used counts. |
| `settings-12` | Twelve little-endian configuration words. Unidentified options retain their original values. |

The preset editor consumes CrySirror input press edges. S appends the
current pose, F inserts at the cursor, R applies a preset and advances,
D removes the last applied preset and W rewinds. These bindings apply
only to the editor phase. Collision submission skips zero-area triangles
without renumbering entries in the original meshes.

The player references DirectX `.X` files with the `xof 0302txt 0032`
header. The shared reader supports uncompressed text and binary 0302/0303
geometry, UVs, rigid transforms, skinning, matrix and TRS keys. The host
can advance independent animation sets on the same rig. Clip time uses
the declared tick rate or an explicit rate supplied by the caller.
Discovery reports loose `.X` meshes in the data folder, native tracks in
the 0302 text export layout and bounded WAVE sources. The host does not
play audio during detection.

## Scene playback

[Stage](../../../crates/crysirror-illusion/src/stage.rs) consumes an
explicit camera preset, native tick rate, named geometry, selected
animation tracks, lights and textures supplied by its caller. Frame
updates combine camera input, stored-route movement, skeletal motion,
material and lighting keys, and atlas selection. The caller controls
walking speed and camera editing mode. Pausing freezes these updates.
The shared renderer receives a scene and a matching material list.

Linear interpolation of native material and light colour keys and
row-major atlas coordinates are compatibility choices. Manual, loop and
one-shot tracks select cells within the supplied image. Native positions
are converted to the shared scene basis at the rendering boundary.

## Known gaps

Ground maps provide collision surfaces. The original visible meshes and
animation files are unavailable as loose data. Texture randomization, scrolling
and raster mode are not applied. Their control values and unidentified
light fields remain available for inspection. Bindings between native
object names and image files require a caller. Camera pose conversion
has no reference-frame comparison. The pack contents and
external index payloads remain opaque. Native navigation and camera
routines are present in the x86 executable. There is no verified common
script VM, game lifecycle, interactive game input or progression save
adapter yet. Detection reports `playable: false` and ordinary play stops
before creating state.
