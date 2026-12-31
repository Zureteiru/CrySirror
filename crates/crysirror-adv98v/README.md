# ADV98V

Mode `adopt`. This workspace adapter extends the agy port for the IDES
PC-9801 Adv98V 1.70.47 and 1.75.63(R8) INI/MES formats. It executes the
scenario bytecode. DOS programs and native extensions never run on the host.

## Starting a game

Keep one complete disk set in a folder. Supported inputs are Anex86 FDI,
single-disk D88 and raw HDM/XDF FAT12 images. A loose installation needs
`ADV98V/ADV98V.INI` and `ADV98V/ADV98V.OVL`. For IDES installers the loader
uses `INSTALL.DAT` to locate numbered HH volumes and the matching INI/OVL
pair. The original media remain read-only.

Run `./target/dev-release/crysirror play <folder>`. Use the mouse for
hotspots and icon menus. Arrow keys and Enter operate text menus.
Right-click or Escape cancels when the scenario allows it.

## Runtime boundary

The shared PC-98 library reads disks, stored and LH5 installation entries,
GPC/GPA graphics and USDdrv tracks. A loader worker prepares the files.
The VM owns script state, font and menu policy, virtual display pages,
palette changes and animation scheduling. A worker converts music and
effects into timed register writes. CrySirror provides the 640×400 image,
text rendering, input, OPNA synthesis, channel mixer and client storage.

FLAG slots use 256-byte records. A full restore enters the stored scenario.
R8 stores extended variables and strings in a 2 KiB SYSINI.EXR, with
NAME.DEF and EXSL records handled separately. The adapter queues atomic
writes in issue order.

## Limitations

TCM support covers specific DOS extensions and command forms. Some R8
name-entry, list and credits routines are not implemented. Effects, cursors,
FM/SSG timbres and interrupt timing can differ from PC-98 hardware. Loading
new save files back in DOS and complete game routes remain unverified.

Run `python3 crates/crysirror-adv98v/tests/player.py target/dev-release/crysirror`
to exercise both profiles without commercial files.
