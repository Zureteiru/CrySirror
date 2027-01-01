// SPDX-License-Identifier: MPL-2.0
//! TForm state 5 (logo) and 8 (three title panels). The panel selects a
//! rectangle in the second atlas, not a separate button file.
use super::*;

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Logo,
    Menu,
    Load,
    Extra,
    Album,
    Play,
    Quit,
}
impl Page {
    // 0x4377F5..0x437A7B, with item IDs based at 0xd8.
    fn rect(self, index: u8) -> Option<[i32; 4]> {
        let i = i32::from(index);
        let (x, row) = match self {
            Page::Menu | Page::Extra if i < 4 => (336, i),
            Page::Load if i < 4 => (40, i),
            Page::Load if i < 9 => (336, i - 4),
            _ => return None,
        };
        Some([x, 160 + 56 * row, 272, 56])
    }
    fn hit(self, x: i32, y: i32, slots: u8) -> Option<u8> {
        (0..9).find(|&i| {
            // An empty original save slot has no active hit target.
            if self == Page::Load && i != 8 && slots & (1 << i) == 0 {
                return false;
            }
            self.rect(i)
                .is_some_and(|[l, t, w, h]| x >= l && x < l + w && y >= t && y < t + h)
        })
    }
    fn stem(self) -> &'static str {
        match self {
            Self::Logo => "blogo",
            Self::Menu => "bmenu",
            Self::Load => "bload",
            Self::Extra => "bomake",
            _ => unreachable!(),
        }
    }
}

impl Player {
    // 0x416edc probes eight web<n>.dat files. A separate companion
    // .stk contains the return stack and does not determine availability.
    pub(super) fn scan_slots(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let storage = h.storage(self.id)?;
        let mut slots = 0;
        for i in 0..8 {
            let name = format!("web{i}.dat");
            if storage
                .metadata(Mount::Save, slots::path(i)?.relative())?
                .is_some_and(|m| !m.is_directory)
                || storage
                    .metadata(Mount::Save, &name)?
                    .is_some_and(|m| !m.is_directory)
            {
                slots |= 1 << i;
            }
        }
        self.state.slots = slots;
        Ok(())
    }

    pub(super) fn title(
        &mut self,
        h: &mut dyn HostServices,
        f: InputFrame,
        keys: u64,
    ) -> Result<VmYield> {
        let now = h.now_ms();
        let since = *self.state.clock.get_or_insert(now);
        let click = keys & buttons::MOUSE_LEFT != 0;
        let mut page = self.state.page;
        let mut target = None;
        let mut hover = page.hit(f.pointer_x, f.pointer_y, self.state.slots);
        if page == Page::Logo {
            // 0x434ff3 tests elapsed milliseconds strictly greater than 7000.
            if now.saturating_sub(since) > 7000 || click {
                page = Page::Menu;
            }
        } else if click && hover.is_some() {
            self.sound(h, false, "wmk1030.wav", false)?;
            page = match (page, hover.unwrap()) {
                (Page::Menu, 0) => Page::Play,
                (Page::Menu, 1) => Page::Load,
                (Page::Menu, 2) => Page::Extra,
                (Page::Menu, 3) => Page::Quit,
                (Page::Load, n @ 0..=7) => {
                    self.load_slot(h, n)?;
                    return Ok(VmYield::BudgetExhausted);
                }
                (Page::Load, 8) | (Page::Extra, 3) => Page::Menu,
                (Page::Extra, 0) => {
                    self.open_album(h)?;
                    return Ok(VmYield::BudgetExhausted);
                }
                (Page::Extra, n @ 1..=2) => {
                    target = Some(
                        if n == 1 {
                            "システム：ＢＧＭ鑑賞"
                        } else {
                            "システム：Ｈシーン鑑賞"
                        }
                        .to_owned(),
                    );
                    Page::Play
                }
                _ => page,
            }
        } else if now.saturating_sub(since) > 74000 {
            // State 7 runs the optional opening. Missing opening returns to 5.
            if h.storage(self.id)?
                .metadata(
                    Mount::Asset,
                    &format!("{}/opening.{}", self.cfg.scenarios, self.cfg.extension),
                )?
                .is_some()
            {
                bail!("unsupported SaiSys opening track")
            }
            page = Page::Logo;
        }
        if self.state.page != page {
            self.state.clock = Some(now);
            self.state.page = page;
            hover = None;
            self.state.hover = None;
            if matches!(page, Page::Play | Page::Quit) {
                self.audio.shutdown(h)?;
                self.layers(h, vec![])?;
                self.shown = None;
                self.state.script = Default::default();
                self.state.script.target = target;
                self.program = None;
                return Ok(if page == Page::Quit {
                    VmYield::Halted
                } else {
                    VmYield::BudgetExhausted
                });
            }
        }
        let entering = self.shown.is_none_or(|(before, _)| before != page);
        if entering {
            if page == Page::Load {
                self.scan_slots(h)?;
            }
            if page == Page::Logo {
                self.sound(h, true, "mmklogo.mid", false)?;
            } else if page == Page::Menu && self.shown.is_none_or(|(prev, _)| prev == Page::Logo) {
                self.sound(h, true, "mmkmenu.mid", true)?;
            }
        } else if hover.is_some() && !click && hover != self.state.hover {
            self.sound(h, false, "wmk1020.wav", false)?;
        }
        self.state.hover = hover;
        if self.shown != Some((page, hover)) {
            let base = format!("{}/{}", self.cfg.graphics, page.stem());
            let mut ops = Vec::new();
            ops.push(image(
                1,
                &if page == Page::Logo {
                    base.clone()
                } else {
                    format!("{base}0")
                },
                None,
            ));
            if let Some(rect) = hover.and_then(|n| page.rect(n)) {
                ops.push(image(2, &format!("{base}1"), Some(rect)));
            }
            self.layers(h, ops)?;
            self.shown = Some((page, hover));
        }
        Ok(VmYield::BudgetExhausted)
    }
}

#[test]
fn native_hit_regions() {
    assert_eq!(Page::Menu.hit(336, 160, 0), Some(0));
    assert_eq!(Page::Menu.hit(607, 215, 0), Some(0));
    assert_eq!(Page::Menu.hit(608, 215, 0), None);
    assert_eq!(Page::Menu.hit(336, 216, 0), Some(1));
    assert_eq!(Page::Extra.hit(510, 380, 0), Some(3));
    assert_eq!(Page::Load.hit(510, 410, 0), Some(8));
    assert_eq!(Page::Load.hit(90, 170, 0), None);
    assert_eq!(Page::Load.hit(90, 170, 1), Some(0));
    assert_eq!(Page::Load.hit(380, 330, 128), Some(7));
}
