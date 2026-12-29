# Silky MES

[Engine Wiki](../README.md) · Adapter ID: `silky`

## Game status

| Game or project | Status and evidence | What the test reached |
| --- | --- | --- |
| `kimaten_patch.exe` revision (profile `kimaten-patch-title`) | Ending | Title, opening, investigations, choices and nested scenarios through all six endings; slots, portrait viewer, CG, Scene and Music collections. |
| [Fuyukuru. - Winter winds, adieu? -](https://vndb.org/v30012) (Japanese, `fuyukuru-101`) | Ending | Windows x64 Release, [reviewed 1.01 installations](../../../crates/crysirror-silky/FUYUKURU.md). Paths `121` and `122` reach `FK035` and the credits. Paths `2` and `11` return to the title earlier through `FK004C`. |

Only reviewed revisions are supported. Each digit denotes the selected answer
at a successive choice. On path `122` the story calls `FK028A` and resumes
`FK028`. Gallery playback for Fuyukuru is still pending. The two games use
separate CrySirror save stores.

## Implementation and references

- [Adapter guide](../../../crates/crysirror-silky/README.md)
- [MES contract](../../../crates/crysirror-silky/ROOM_MES.md)
- [Implementation](../../../crates/crysirror-silky/src)
- [Installed-game detector](../../../crates/crysirror-launch/src/detect/silky.rs)
