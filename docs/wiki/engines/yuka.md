# Yuka System

[Engine Wiki](../README.md) · Adapter ID `yuka`

Open the installed directory containing `data01.ykc` and its companion
volumes. Keep the original file names. Mouse and keyboard input use the
logical screen size from the game's configuration.

```sh
crysirror play "/path/to/game" --detect-only
crysirror play "/path/to/game"
```

## Game status

| Windows edition | Scope |
| --- | --- |
| あかね色に染まる坂 (feng, 2007) | 800×600, YKC001 and YKS001. Title, menus, dialogue, history and transitions. |
| ストロベリーノーツ (HOOKSOFT, 2011) | 1024×576, YKC001 and YKS001. Title, settings, dialogue, selections, history, saving, loading, going back to the last selection and the opening movie. |
| 星空へ架かる橋 AA (feng, 2012) | 1280×960, YKC001 and YKS001. Title, menus, dialogue, history and transitions. |

## Known gaps

The [adapter](../../../crates/crysirror-yuka/README.md) handles every command
the three executables register. Commands that none of these games use follow
the original program's code and have had less testing against it.

- Original save files are not imported, and generic snapshots are unsupported.
- There is no disc audio; the `CD*` commands answer as an empty drive.
- The games' MS Gothic and MS Mincho faces are replaced by the host's font.
  Half-width characters are fitted to the original cells.
- Titles after 2012 and other script revisions are unverified, as is playback
  on Windows, Linux, mobile, web, Vita and Switch.
