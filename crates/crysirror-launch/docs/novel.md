# Native scenario installations

The launcher reads the installation through the selected asset root. It never
runs the publisher's launcher. A launch plan requires a matching native adapter
and an entry point. A recognized package for which the script cannot be opened
returns a separate recognition report with `playable: false`. That report can
still select the resource export worker.

| Adapter | Launch contract | Resource export |
| --- | --- | --- |
| [Ikura GDL](../../crysirror-ikura/README.md) | Startup settings and a validated ISF entry | DRS and SM2MPX10 members with decoded ISF records, GGA and older GGD image conversion |
| [Light.vn](../../crysirror-lightvn/README.md) | BasketNovel settings with a loose, VNDAT or indexed MCDAT initial script | Original member paths from the VNDAT directory or MCDAT index |
| [Bruns](../../crysirror-bruns/README.md) | A3 bootstrap and configured system entry read through the installation provider | Loose scenes, images, configuration and Ogg audio, with EENC, EENZ and UM3 wrappers removed |
| [Marble](../../crysirror-marble/README.md) | Loose or packaged MAIN scenario and matching command table | Decrypted scenarios, PRS graphics and audio from MBL volumes |
| [SaiSys](../../crysirror-saisys/README.md) | TScenario executable vocabulary and matching graphics and script roots | Extensionless PNG and BMP resources, scenarios, MIDI and waveform audio |
| [EAGLS](../../crysirror-eagls/README.md) | Loose or packaged boot event and its label directory | Decrypted events, GR pictures and audio from PAK volumes, loose sounds and movies |
| [LC-Script Engine](../../crysirror-lcscript/README.md) | Loose or mounted INIT.SNX with a valid record table | Decrypted SNX scripts, pictures and audio from LST volumes |

Use `crysirror play --detect-only GAME` to inspect a profile and
`crysirror unpack --list GAME` to inspect export scopes and warnings.
A profile does not guarantee that all instructions in a scenario can run.
The adapter guides describe supported operands and service boundaries.

The export worker opens bounded source ranges on demand. Archive names and
resource paths are relative to client storage. Original export preserves the
bytes stored in each resource. Container encryption and the per-file wrappers
listed above are removed when a member is opened. PNG export converts pictures.

For Light.vn, `UseCompressedRes="false"` selects loose scripts. Otherwise
the launcher checks stored VNDAT directories under `Data` or the MCDAT
index at `Data/_/0.mcdat` before opening `Scripts/<InitialScript>`.
Resource lookup accepts either slash direction and ignores case. The index
keeps the original spelling for listings and export. Ambiguous names fail
during mounting. Numbered resources open on demand from the same client’s
installation. When the name index is missing or invalid, the export worker
can still list the numbered files.

For Bruns the launcher reads the configured A3 entry and the player opens
scenes, images and audio through the same resource reader. Each client’s
overlay reads only its underlying installation. It never resolves a
resource through its own mount or redirects writes to the installation.
