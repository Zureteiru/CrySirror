# crysirror-illusion

Mode **adopt**. This crate owns ILLUSION legacy resource layouts and
native state transitions. The caller owns game and save capabilities,
performs bounded reads off the event thread and publishes a complete
resource only after parsing succeeds. No original executable is loaded.

A layout name identifies an observed binary representation. The same
title can contain several layouts. Player profiles and case-insensitive
file discovery live in [launch](../crysirror-launch/src/detect/illusion.rs).
A profile selects a compatible reader independently of the install name.

- [DirectX models](src/model.rs) select native ticks and looping for
  independent scene instances. The [shared reader](../crysirror-scene/src/milkshape/interchange/directx/clips.rs)
  resolves skeletal meshes, UVs, weights and separate animation sets. It
  accepts additional uncompressed .X motion for the same named frames.
  See Microsoft's [AnimationSet](https://learn.microsoft.com/windows/win32/direct3d9/animationset)
  and [AnimTicksPerSecond](https://learn.microsoft.com/windows/win32/direct3d9/animtickspersecond)
  templates. Without an explicit timebase, the caller must supply one.
- [Stage](src/stage.rs) accepts a camera bank, lens, clock rate and
  named actor and light bindings supplied by the caller. Each actor
  advances its own pose and optional route. Camera preset input runs only
  when editing is active. An immutable frame owns its shared scene and
  materials. `step_with` publishes state only after the host accepts the
  frame, so cancellation preserves the time, input cursor and route.
- [Native animation tracks](src/tracks.rs) read the 0302 exporter's
  per-line material and light keys plus texture control records. Targets
  retain their original name bytes.
- [Gmap10](src/gmap.rs) provides indexed geometry, triangle planes,
  nodes and pairwise navigation paths. It attaches static colliders to
  a client-owned CrySirror physics world and provides collision geometry
  for CrySirror primitive scenes. Native coordinates stay left-handed
  until the scene conversion.
- [Camera7](src/camera.rs) models independent preset banks, selection,
  edits and little-endian persistence. The host supplies the lens.
- [Settings12 and point groups](src/state.rs) preserve configuration
  words and expose XZ working coordinates.
- [Index128 and loose audio](src/lib.rs) validate external positions
  and open RIFF sources through CrySirror's shared audio decoder.

The 2004 x86 profile has native routines for these operations. A shared
script VM has not been established. The [engine wiki](../../docs/wiki/engines/illusion.md)
defines the boundary between readable resources and game execution.
