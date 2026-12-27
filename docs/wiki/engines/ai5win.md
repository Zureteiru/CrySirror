# elf AI5WIN and AIWIN

[Engine Wiki](../README.md) · Adapter ID: `ai5win`

The engines of elf's games for Windows from 1997 to 2005. Later AI6WIN titles use a different interpreter.

The game folder has `MES.ARC` or `MES.DAT` (scripts), `BG.ARC` (pictures) and `DATA.ARC`, as a rule with
`AI5WIN.INI`. All files belong in one folder; disc images are not read. Use `--nls gbk` or `utf8` when a
translated release shows wrong letters.

## Game status

"Described" marks the titles whose own rules
are described by a public player, "common" those that go by the rules of the closest title.

| Game | Title in the settings | Rules |
| --- | --- | --- |
| この世の果てで恋を唄う少女YU-NO | `yuno` | described |
| YU-NO (English) | `yuno-eng` | described |
| SHANGRLIA | `shangrlia` | described |
| SHANGRLIA 2 | `shangrlia2` | described |
| 遺作 | `isaku` | described |
| 同級生 (Windows 95) | `doukyuusei` | described |
| 同級生 (2008) | `doukyuusei-2008` | described |
| 同級生2 and its download edition | `doukyuusei2` | described |
| 下級生 | `kakyuusei` | described |
| 下級生2 | `kakyuusei2` | described; its AI6WIN edition is another program |
| 愛姉妹 | `aishimai` | described |
| Be-Yond | `beyond` | described |
| elf オールスターズ脱衣雀 | `allstars` | common |
| elf オールスターズ脱衣雀2 | `datsuijan2` | story only |
| 脱衣雀3 | `datsuijan3` | story only |
| ELLE | `elle` | described |
| 恋姫 | `koihime` | described |
| あしたの雪之丞 | `yukinojou` | described, without animations |
| あしたの雪之丞2 | `yukinojou2` | described, without animations |
| リフレインブルー | `refrain-blue` | described |
| 百鬼 | `hyakki` | described |
| 臭作 | `shuusaku` | described |
| 鬼作 | `kisaku` | described |
| 鬼作, animated edition | `kisaku-anim` | common |
| 禿作 | `hagesaku` | described |
| 河原崎家の一族 | `kawarazakike` | described |
| 野々村病院の人々 | `nonomura` | described |
| 野々村病院の人々 (remake) | `nonomura-2008` | described |
| ドラゴンナイト4 | `dragon-knight4` | without battles, so it cannot be finished |
| 花と蛇 | `hanatohebi` | described |
| らいむいろ戦奇譚 | `raimuiro-senkitan` | described |
| らいむいろ流奇譚X | `raimuiro-ryuukitan-x` | described |
| ワーズワース, 盗作 and all others | `unknown-gp4`, `-gp8`, `-g16`, `-g24`, `-aiwin` | common |

The YU-NO voice edition runs the Japanese scripts when both launchers name
the same `vMES.ARC` and the translation requires `AI5CHS.DLL` and `mes_chs.bin`.
The player does not load Windows DLLs. Translated script archives can use GBK.

At startup, select the first line (`このディスプレイはカラー表示`) for colour.
Press Enter during the opening to skip ahead. Choose `最初から始める` for a
new game, select a save area and click `OK` to keep the default name.

Films are skipped except for the short ones in *Shuusaku*. *Shuusaku* lacks its timetable, its list of
things and its gallery of scenes. The remakes, *Kisaku* and *Kawarazaki-ke* ask for choices, names and saves on
plain pages. The right-click menu of *Isaku* is not there; its keys are Space, S, L and Tab.

## Implementation and references

- [Adapter guide](../../../crates/crysirror-ai5win/README.md)
- [Developer reference](../../native-api/ai5win.md)
- [Implementation](../../../crates/crysirror-ai5win/src)
- [Installed-game detector](../../../crates/crysirror-launch/src/detect/ai5win.rs)
