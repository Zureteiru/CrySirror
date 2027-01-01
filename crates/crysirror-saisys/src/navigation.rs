// SPDX-License-Identifier: MPL-2.0
//! TForm::navigation. The second map sheet contains ten pairs of marker
//! frames, the 128×24 place labels and ten columns of seven hover frames.
use super::*;
use definitions::Definitions;
use registers::Registers;
use scene::Scene;

#[derive(Serialize, Deserialize)]
pub(super) struct Navigation {
    frames: [u8; 10],
    hover: Option<usize>,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            frames: [6; 10],
            hover: None,
        }
    }
}

impl Navigation {
    pub(super) fn valid(&self) -> bool {
        self.frames.iter().all(|&f| f <= 6) && self.hover.is_none_or(|i| i < 10)
    }
    // 0x406738: a selected place counts down to frame zero. Its
    // caption disappears immediately when the mouse leaves.
    pub(super) fn update(&mut self, hover: Option<usize>) -> bool {
        let mut dirty = self.hover != hover;
        self.hover = hover;
        for (i, frame) in self.frames.iter_mut().enumerate() {
            let f = if Some(i) == hover {
                frame.saturating_sub(1)
            } else {
                (*frame + 1).min(6)
            };
            dirty |= *frame != f;
            *frame = f;
        }
        dirty
    }
    pub(super) fn layers(
        &self,
        defs: &Definitions,
        r: &Registers,
        scene: &Scene,
        root: &str,
    ) -> Result<Vec<Value>> {
        let map = r.get("%マップ%")?;
        let sheet = format!("{root}/{}", defs.map_sheet(map, 1)?);
        let mut ops = Vec::new();
        for (i, (name, _, [l, t, right, bottom])) in defs.places_on(map).enumerate() {
            let id = 100 + i as u32;
            let x = l.midpoint(*right);
            let y = t.midpoint(*bottom);
            let n = i as i32;
            let row = i32::from(self.frames[i]);
            ops.push(hud::sprite(
                id,
                &sheet,
                [x.saturating_sub(32), y.saturating_sub(24)],
                [n * 64, 144 + row * 48, 64, 48],
            ));
            if Some(i) == self.hover {
                let label = 2 * n;
                ops.push(hud::sprite(
                    id + 10,
                    &sheet,
                    [x.saturating_sub(64), *bottom],
                    [(label / 4) * 128, 48 + (label % 4) * 24, 128, 24],
                ));
            }
            if let Some((_, mut marker)) = defs.event(name, scene.day, scene.minutes, r)? {
                // 0x4064D6 treats marker 99 as the tenth frame pair.
                if marker == 99 {
                    marker = 10;
                }
                ensure!((0..=10).contains(&marker), "invalid map marker {marker}");
                if marker > 0 {
                    ops.push(hud::sprite(
                        id + 20,
                        &sheet,
                        [*l, bottom.saturating_sub(32)],
                        [(2 * marker - 1) * 32, 0, 32, 48],
                    ));
                }
            }
        }
        Ok(ops)
    }
}
