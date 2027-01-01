// SPDX-License-Identifier: MPL-2.0
//! TForm status and point controls. Sprite placement is engine policy,
//! texture sampling and compositing are shared layer operations.
use super::*;
use crysirror_core::service::ClientStorage;

#[derive(Default)]
pub(super) struct Hud {
    stars: Option<String>,
    points: Option<String>,
    table: Vec<(i32, i32)>,
}

pub(super) fn sprite(id: u32, path: &str, [x, y]: [i32; 2], [u, v, w, h]: [i32; 4]) -> Value {
    let mut op = image(id, path, None);
    op["layer"]["rect"] = json!([x, y, w, h]);
    op["layer"]["uv"] = json!([
        u as f32 / 640.,
        v as f32 / 480.,
        (u + w) as f32 / 640.,
        (v + h) as f32 / 480.
    ]);
    op
}

impl Hud {
    pub(super) fn open(storage: &dyn ClientStorage, root: &str) -> Result<Self> {
        let atlas = |name: &str| -> Result<Option<String>> {
            let path = format!("{root}/{name}");
            Ok(storage
                .metadata(Mount::Asset, &path)?
                .filter(|m| !m.is_directory)
                .map(|_| path))
        };
        Ok(Self {
            stars: atlas("spset01")?,
            points: atlas("spset02")?,
            table: Vec::new(),
        })
    }
    pub(super) fn has_points(&self) -> bool {
        self.points.is_some()
    }
    // 0x40CF6C and 0x40D230 consume a 30x10 grid. Each four-word
    // record starts with a sprite/flag index and an optional linked cell.
    pub(super) fn read_table(&mut self, exe: &[u8]) -> Result<()> {
        const ANCHOR: &[u8] = b"spset01\0spset02\0";
        let start = exe
            .windows(ANCHOR.len())
            .position(|b| b == ANCHOR)
            .and_then(|off| off.checked_sub(0x1329))
            .context("missing point table")?;
        let mut rows = Vec::with_capacity(300);
        for row in exe[start..start + 300 * 16].chunks_exact(16) {
            let index = i32::from_le_bytes(row[..4].try_into().unwrap());
            let link = i32::from_le_bytes(row[4..8].try_into().unwrap());
            ensure!(
                (-1..=73).contains(&index) && (-1..=299).contains(&link),
                "invalid point table"
            );
            rows.push((index, link));
        }
        self.table = rows;
        Ok(())
    }

    pub(super) fn animated(&self, scene: &scene::Scene) -> bool {
        !scene.window_off
            && (self.points.is_some()
                || scene.panel[1] && (scene.sprite.is_some() || self.stars.is_some()))
    }

    pub(super) fn draw(
        &self,
        scene: &scene::Scene,
        progress: Option<&progress::Progress>,
        charisma: i32,
        frame: u8,
        x: i32,
        hover: bool,
    ) -> Result<Vec<Value>> {
        let mut ops = Vec::new();
        if scene.window_off {
            return Ok(ops);
        }
        if scene.panel[1] {
            if let Some(asset) = scene.sprite.as_ref().or(self.stars.as_ref()) {
                let f = i32::from(frame & 15);
                for index in 0..charisma.clamp(0, 8) {
                    ops.push(sprite(
                        20 + index as u32,
                        asset,
                        [index * 32, 0],
                        [(f % 4) * 32, (f / 4) * 32, 32, 32],
                    ));
                }
            }
        }
        if let Some(asset) = &self.points {
            let open = scene.panel[3];
            ops.push(sprite(
                30,
                asset,
                [544, 352],
                [i32::from(hover) * 64, 408 + i32::from(open) * 16, 64, 16],
            ));
            if open {
                ensure!(
                    self.table.len() == 300,
                    "point panel requires the native table"
                );
                let left = 200i32.saturating_sub(x.saturating_mul(3)).min(64);
                for (i, &(index, link)) in self.table.iter().enumerate() {
                    if index < 0 {
                        continue;
                    }
                    let flag = if link >= 0 {
                        self.table[link as usize].0
                    } else {
                        index
                    };
                    if flag < 0 || !progress.is_some_and(|p| p.bit(flag as usize)) {
                        continue;
                    }
                    let y = 24
                        + (i as i32 % 10) * 48
                        + match index {
                            70 | 72 => 8,
                            71 | 73 => -16,
                            _ => 0,
                        };
                    let x = left + (i as i32 / 10) * 64;
                    if x >= 640 || x <= -64 {
                        continue;
                    }
                    let rect = match index {
                        70 | 71 => [(index - 70) * 64, 280, 64, 40],
                        72 | 73 => [(index - 72) * 64, 320, 64, 88],
                        _ => [(index % 10) * 64, (index / 10) * 40, 64, 40],
                    };
                    ops.push(sprite(100 + i as u32, asset, [x, y], rect));
                }
            }
        }
        Ok(ops)
    }
}

pub(super) fn hit(x: i32, y: i32) -> bool {
    x > 544 && x < 608 && y > 352 && y < 368
}

#[test]
fn point_grid_and_charisma_clamping() -> Result<()> {
    let mut table = vec![(-1, -1); 300];
    table[1] = (1, -1);
    table[2] = (73, 1);
    let hud = Hud {
        stars: Some("a".into()),
        points: Some("b".into()),
        table,
    };
    let mut scene = scene::Scene::default();
    scene.panel[1] = true;
    scene.panel[3] = true;
    let mut progress = progress::Progress::default();
    progress.op(&mut registers::Registers::default(), 103, &["1"])?;
    let ops = hud.draw(&scene, Some(&progress), 12, 15, 0, true)?;
    assert_eq!(ops.len(), 11);
    assert_eq!(ops[7]["layer"]["rect"], json!([224, 0, 32, 32]));
    assert_eq!(ops[8]["layer"]["rect"], json!([544, 352, 64, 16]));
    assert_eq!(ops[10]["layer"]["rect"], json!([64, 104, 64, 88]));
    assert!(!hit(544, 355) && hit(545, 355) && !hit(608, 368));
    assert!(hud.draw(&scene, Some(&progress), 0, 0, 500, false)?.len() == 1);
    Ok(())
}
