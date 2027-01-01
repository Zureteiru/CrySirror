# Windows ISF dispatch

The 2001 x86 dispatcher at virtual address `0042D580` looks up each
unsigned opcode in the byte table at `0042E064` and indexes a table
of branch targets at `0042DDDC`. The addresses below identify the
dispatch arm and the handler it invokes. Addresses apply only to this
image. `00` stops inside its arm. `3C` shares the comparison handler
with `36` and supplies an extra mode. `F2` and `FF` share a callback
wait arm. `64`, `66` and `67` read operands before returning. `68`,
`BE` and `BF` clear the current record directly.

The other 95 byte values reach the default arm at `0042DDCD` in this
image. Newer layouts can reuse them. The adapter reports unexpected
opcodes even where the older dispatcher would advance the record.

The module column locates a route in the adapter. A route can support
only part of the handler's modes. A dash indicates no implemented
route. The launcher never uses these addresses as entry points.

| Opcode | Arm | Handler | Module |
| --- | --- | --- | --- |
| `00` | `0042D5F8` | inline | lib |
| `01` | `0042D601` | `0042E9F0` | machine |
| `02` | `0042D60D` | `0042EA30` | machine |
| `03` | `0042D627` | `0042EAB0` | machine |
| `04` | `0042D633` | `0042EB50` | machine |
| `05` | `0042D63F` | `0042EB70` | machine |
| `06` | `0042D658` | `0042EBF0` | machine |
| `07` | `0042D664` | `0042EC50` | machine |
| `08` | `0042D670` | `0042ECB0` | machine |
| `09` | `0042D68A` | `0042ED60` | — |
| `10` | `0042D696` | `0042EE00` | windows |
| `11` | `0042D6A2` | `0042EFD0` | windows |
| `12` | `0042D6AE` | `0042F070` | windows |
| `13` | `0042D6BA` | `0042F100` | windows |
| `14` | `0042D6C6` | `0042F2C0` | windows |
| `15` | `0042D6D2` | `0042F340` | windows |
| `16` | `0042D6E7` | `0042F420` | windows |
| `17` | `0042D6F3` | `0042F480` | windows |
| `18` | `0042D6FF` | `0042F4C0` | windows |
| `1A` | `0042D70B` | `0042F530` | windows |
| `1B` | `0042D717` | `0042F560` | windows |
| `20` | `0042D723` | `0042F590` | windows |
| `21` | `0042D72F` | `0042F600` | windows |
| `22` | `0042D73B` | `0042F660` | windows |
| `23` | `0042D747` | `0042F6C0` | windows |
| `24` | `0042D753` | `0042F760` | dialogs |
| `25` | `0042D75F` | `0042F7C0` | windows |
| `26` | `0042D773` | `0042F820` | windows |
| `27` | `0042D77F` | `0042F880` | windows |
| `28` | `0042D78B` | `0042F8C0` | windows |
| `29` | `0042D797` | `0042F920` | windows |
| `2A` | `0042D7A3` | `0042F480` | windows |
| `2B` | `0042D7AC` | `0042F960` | windows |
| `2C` | `0042D7BE` | `0042F9B0` | windows |
| `2D` | `0042D7D0` | `0042FA20` | windows |
| `2E` | `0042D7D9` | `0042FA50` | windows |
| `30` | `0042D7E2` | `0042FA90` | machine |
| `31` | `0042D7EB` | `0042FAE0` | machine |
| `32` | `0042D7F4` | `0042FB20` | machine |
| `33` | `0042D7FD` | `0042FB80` | machine |
| `34` | `0042D808` | `0042FBE0` | machine |
| `35` | `0042D811` | `0042FC30` | machine |
| `36` | `0042D822` | `0042FC80` | machine |
| `37` | `0042D84C` | `0042FD20` | services |
| `38` | `0042D855` | `00430240` | services |
| `39` | `0042D85E` | `004305A0` | services |
| `3A` | `0042D867` | `00430710` | services |
| `3B` | `0042D870` | `0042FB80` | machine |
| `3C` | `0042D87B` | `0042FC80` | machine |
| `40` | `0042D87F` | `004309C0` | machine |
| `41` | `0042D888` | `00430A10` | machine |
| `42` | `0042D891` | `00430A50` | machine |
| `43` | `0042D89A` | `00430A80` | machine |
| `44` | `0042D8A3` | `00430AB0` | machine |
| `45` | `0042D8AF` | `00430BC0` | machine |
| `46` | `0042D8BB` | `00430C60` | machine |
| `47` | `0042D8C7` | `00430CB0` | machine |
| `48` | `0042D8D3` | `00430DB0` | services |
| `49` | `0042D8DF` | `00431320` | services |
| `4A` | `0042D8EB` | `00431380` | services |
| `4B` | `0042D8F7` | `004315A0` | services |
| `4C` | `0042D903` | `00431730` | services |
| `50` | `0042D90F` | `00431780` | drawing |
| `51` | `0042D91B` | `004317E0` | drawing |
| `52` | `0042D927` | `00431820` | drawing |
| `53` | `0042D933` | `00431850` | drawing |
| `54` | `0042D93F` | `004318D0` | drawing |
| `55` | `0042D94B` | `00431940` | drawing |
| `56` | `0042D957` | `004319C0` | drawing |
| `57` | `0042D96C` | `00431A50` | drawing |
| `58` | `0042D978` | `00431D20` | drawing |
| `59` | `0042D984` | `00431DE0` | drawing |
| `5A` | `0042D990` | `00431E10` | drawing |
| `5B` | `0042D99C` | `00431E60` | drawing |
| `5C` | `0042D9B1` | `00431EC0` | animation |
| `5D` | `0042D9BD` | `00431F00` | animation |
| `5E` | `0042D9C9` | `00431F40` | services |
| `5F` | `0042D9D5` | `004321F0` | services |
| `60` | `0042D9E1` | `00432440` | drawing |
| `61` | `0042D9ED` | `004324D0` | drawing |
| `62` | `0042D9F9` | `00432600` | drawing |
| `63` | `0042DA05` | `00432730` | drawing |
| `64` | `0042DA11` | `00432790` | machine |
| `65` | `0042DA1D` | `004327B0` | animation |
| `66` | `0042DA29` | `00432860` | machine |
| `67` | `0042DA35` | `00432890` | machine |
| `68` | `0042DA41` | `00434C30` | machine |
| `69` | `0042DA4D` | `004328C0` | animation |
| `70` | `0042DA59` | `004328F0` | sound |
| `71` | `0042DA65` | `00432B90` | sound |
| `72` | `0042DA71` | `00432CC0` | sound |
| `73` | `0042DA7D` | `00432D30` | sound |
| `74` | `0042DA89` | `00432D80` | sound |
| `75` | `0042DA95` | `00432EB0` | sound |
| `76` | `0042DAA1` | `00433010` | sound |
| `77` | `0042DAAD` | `00433080` | sound |
| `79` | `0042DAB9` | `00433260` | sound |
| `7A` | `0042DAC5` | `004332C0` | sound |
| `7B` | `0042DAD1` | `004332F0` | sound |
| `7C` | `0042DADD` | `00433360` | sound |
| `7D` | `0042DAE9` | `00433480` | sound |
| `7E` | `0042DAF5` | `00433550` | sound |
| `80` | `0042DB01` | `00433610` | services |
| `81` | `0042DB0D` | `00433660` | services |
| `82` | `0042DB19` | `00433690` | services |
| `83` | `0042DB25` | `00433780` | services |
| `84` | `0042DB31` | `004337E0` | services |
| `85` | `0042DB3D` | `004338F0` | services |
| `86` | `0042DB49` | `00433990` | services |
| `87` | `0042DB55` | `004339B0` | services |
| `88` | `0042DB61` | `004339D0` | services |
| `89` | `0042DB6D` | `00433B20` | services |
| `8A` | `0042DB79` | `00433B50` | services |
| `8B` | `0042DB85` | `00433BC0` | services |
| `8C` | `0042DB91` | `00433BE0` | regions |
| `8F` | `0042DB9D` | `00433C80` | services |
| `90` | `0042DBA9` | `00433CB0` | sound |
| `91` | `0042DBB5` | `00433CF0` | sound |
| `92` | `0042DBC1` | `00433E10` | sound |
| `9F` | `0042DBCD` | `00433E50` | sound |
| `A0` | `0042DBD9` | `00433F90` | windows |
| `A1` | `0042DBE5` | `00433FC0` | windows |
| `A2` | `0042DBF1` | `00434070` | windows |
| `A3` | `0042DBFD` | `00434160` | services |
| `A4` | `0042DC09` | `004341D0` | services |
| `A5` | `0042DC15` | `00434210` | windows |
| `A6` | `0042DC21` | `00434290` | services |
| `A7` | `0042DC2D` | `00434300` | services |
| `AE` | `0042DC39` | `00434370` | windows |
| `AF` | `0042DC45` | `00434430` | windows |
| `B0` | `0042DC51` | `004344F0` | dialogs |
| `B1` | `0042DC5D` | `00434750` | dialogs |
| `B2` | `0042DC69` | `00434830` | capture |
| `B3` | `0042DC75` | `004349D0` | dialogs |
| `BE` | `0042DC81` | `00434C30` | machine |
| `BF` | `0042DC8D` | `00434C30` | machine |
| `D6` | `0042DC99` | `00434C40` | windows |
| `D7` | `0042DCAD` | `00434CE0` | sound |
| `E0` | `0042DCB9` | `00434D10` | menu |
| `E1` | `0042DCC5` | `00434E00` | menu |
| `E2` | `0042DCD1` | `00434E70` | menu |
| `E3` | `0042DCDD` | `00435000` | menu |
| `E4` | `0042DCE9` | `00435140` | menu |
| `E5` | `0042DCF5` | `00435350` | services |
| `E6` | `0042DD01` | `00435380` | services |
| `E7` | `0042DD0D` | `004353A0` | menu |
| `E8` | `0042DD19` | `00435430` | menu |
| `F0` | `0042DD25` | `004354C0` | machine |
| `F1` | `0042DD31` | `00435A40` | machine |
| `F2` | `0042DD3D` | `00435F80` | lib |
| `F3` | `0042DD49` | `00435A70` | services |
| `F4` | `0042DD55` | `00435C50` | services |
| `F5` | `0042DD61` | `00435C80` | services |
| `F7` | `0042DD6D` | `00435CB0` | services |
| `F8` | `0042DD79` | `00435CF0` | windows |
| `F9` | `0042DD85` | `00435D80` | windows |
| `FA` | `0042DD91` | `00435E10` | machine |
| `FB` | `0042DD9D` | `00435E30` | machine |
| `FC` | `0042DDA9` | `00435E50` | machine |
| `FD` | `0042DDB5` | `00435E90` | capture |
| `FF` | `0042DDC1` | `00435F80` | lib |

## Secondary dispatch

* `09` appends `.EXE` and calls the process runner at `0042E590`.
  The player has no client-scoped external program launcher. It reports
  this request without running a binary.
* `10–14` configure window geometry, skins, icon atlases, colours and
  icon placement. `15` defines a rectangular choice and label. `16` and
  `17` activate and dismiss that group. The jump table at `004076B8`
  selects blocking, asynchronous, reset and query operations for `18`.
* `54` uses duration, page and RGB. A negative page selects a fade to
  the colour. A nonnegative page fades from that colour to the page.
  `61` stretches a source rectangle into a destination rectangle.
* `65` opens a GAN in the graphics bank. `5C` starts or resumes it,
  `5D` pauses it and `69` closes it. The secondary VM at `00402AC0`
  reads pairs of little-endian words at `0x10 + pc * 8` starting at
  instruction 1. Opcode 1 prepares a frame in the current buffer.
  Opcode 2 presents the buffer, swaps it and sets a delay in 1/24 s
  units. Opcode 3 stops, permanently for argument zero. Opcode 4
  plays an effect. Opcodes 5 through 14 branch when the unsigned
  level supplied by `5C` is at least the opcode minus five.
  The shared GAN decoder reads keyframes and delta runs against
  the previous contents of the selected buffer.
* `8C` derives a label plane from a captured page. The ninth operand
  chooses between retaining old labels and clearing zero pixels.
* `24` allocates a name bank, `B0` edits a slot, `B1` copies between
  slots and `B3` opens a modal message. The two tables at `00434BF0`
  and `00434C08` map button groups and dialog outcomes.
* `F0` switches the named ISF, GGD, SE, MID, VOICE or WMSC bank
  for selectors 0 through 5. Other selectors switch DATA.
* `FD` sends a page export request to the `0592` receiver at
  `00428A30`. `B2` reads a wallpaper from the WALL directory.
* `FF` returns without releasing the current operation. The scheduler
  at `0042D510` checks the clock only for `F2`. The adapter keeps
  `FF` parked across ordinary input and timer ticks.


* `2B` uses the text command table at `00407FDC` with controls
  `00–0A`. `FF` enters a zero-terminated compact text run.
* `37` and `3A` write and compare system switches. The latter maps
  keys `00–0F` through `00430974`. Window status comes from
  `0043E890`. The read/skip bits are separate from window visibility.
* `47` compares two values. Selectors `00–05` are equal, less, less
  or equal, greater, greater or equal, and unequal. The following byte
  selects a branch, assignment, continuation or terminator.
* `57` maps modes `01–1D` via `00431CF4` and `00431CD8`.
  Modes `14` and `15` use an extra opacity value. Timed effects
  `0F–12` read two extra values and `1C–1D` read four. The shared
  compositor currently approximates several effect families by a fade.
* `58` passes the page index, RGB, rectangle and mode to `0043CA40`.
  The page index is reduced modulo 128. The branch at `0043CA97`
  selects plain fill for zero and `00405090` otherwise. The latter
  supplies `005A0049` (PATINVERT) to BitBlt at `0040513D`.
* `85` selects polling or blocking input by bit 1. The polling handler
  at `00426A80` distinguishes cancellation, clicks outside the selected
  region and confirmation. `88` supplies two sets of directional links.
  `8F` resets the 64 link records independently of hit rectangles.

* `7C–7E` obtain a playback cursor in milliseconds. The PCM handler at
  `00410870` converts byte position using the average bytes per second.
  The adapter converts decoded source frames using the source rate.
  A flag receives whether that integer cursor is nonzero.

## Later layout

The [ViLE command names](https://github.com/VienDesuPorting/ikuradroid/blob/b14f4e10a639fbb8d6932151d4ef6aeaa29d607f/app/src/main/jni/vile/ikura/iopcodes.h)
and [dispatcher](https://github.com/VienDesuPorting/ikuradroid/blob/b14f4e10a639fbb8d6932151d4ef6aeaa29d607f/app/src/main/jni/vile/ikura/ikuradecoder.cpp)
provide an independent reference for `78` voice selection before `77`,
`8D` click waits, `DA` voice registration counts and inline text controls.
The `YUKI` layout carries the same line index in control `08`, a prior
`A7` query and mode 1 of `8D`. An inline `11` selects a `25` name,
`13` starts a voice clip and `01 00` supplies RGB before the text.

In the classic 2001 dispatch, `EF` maps through 0042E153 to 0042DDCD.
It clears the opcode latch and advances by the record length at 0042D82F
without reading voice registrations.

The later command table identifies `EF` as an extension without a published
handler. The voice layout is inferred from three independent structures.
The help screen has five individual voice switches and two collective ones.
`D7` defines five single prefixes followed by two sets of seven aliases.
Those nineteen prefixes identify the inline `13` voice files. The startup
record following the voice and name tables carries exactly `07`, `5`, `2`.
Only that layout with matching registrations activates the `E6` voice
controls. Other layouts produce an error at the record location.
