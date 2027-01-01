// SPDX-License-Identifier: MPL-2.0
//! Command 37, 413490 (10 ms trail updates) and 413400 (expiry).
//! Keep the script-specific cursor trail in VM time. All primitive drawing,
//! alpha and additive blending use the shared scene service.
use anyhow::{Result, ensure};
use crysirror_core::{
    service::{HostServices, InputFrame},
    state::ClientId,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
const BASE: usize = 16000;
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Trail {
    count: usize,
    life: i32,
    spread: i32,
    color: usize,
    at: [i32; 2],
    clock: u64,
    seed: u32,
    points: Vec<Point>,
}
#[derive(Serialize, Deserialize)]
struct Point {
    pos: [f32; 2],
    velocity: [f32; 2],
    life: i32,
}
impl Trail {
    pub fn active(&self) -> bool {
        self.count != 0
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.count <= 256 && self.points.len() <= self.count && self.color < 3,
            "EAGLS cursor trail limit"
        );
        if self.active() {
            ensure!(
                (1..=65535).contains(&self.life) && (1..=65535).contains(&self.spread),
                "invalid EAGLS trail lifetime"
            );
        }
        Ok(())
    }
    pub fn configure(
        &mut self,
        [on, count, life, spread, kind]: [i32; 5],
        now: u64,
        input: InputFrame,
    ) -> Result<()> {
        let next = if on == 0 {
            Self::default()
        } else {
            Self {
                count: count as usize,
                life,
                spread,
                color: kind as usize,
                clock: now,
                at: [input.pointer_x, input.pointer_y],
                seed: now as u32,
                ..Self::default()
            }
        };
        next.validate()?;
        *self = next;
        Ok(())
    }
    fn rand(&mut self, n: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(214013).wrapping_add(2531011);
        (((self.seed >> 16) & 0x7fff) % n) as i32
    }
    fn update(&mut self, now: u64, at: [i32; 2]) -> bool {
        let ticks = now.saturating_sub(self.clock) / 10;
        if ticks == 0 || !self.active() {
            return false;
        }
        self.clock = now - now.saturating_sub(self.clock) % 10;
        let delta = (ticks.min(65536)) as f32;
        let dirty = !self.points.is_empty();
        self.points.retain_mut(|p| {
            p.life -= 3 * delta as i32;
            p.pos[0] += delta * p.velocity[0];
            p.pos[1] -= delta * p.velocity[1];
            p.life > 0 && p.pos[0] >= 0. && p.pos[1] >= 0.
        });
        let distance = at[0]
            .abs_diff(self.at[0])
            .saturating_add(at[1].abs_diff(self.at[1]));
        self.at = at;
        if distance != 0 {
            for _ in 0..if distance > 21 { 4 } else { 1 } {
                if self.points.len() >= self.count {
                    break;
                }
                let life = self.life + self.rand(self.spread as u32);
                let velocity = [(self.rand(5) - 2) as f32 * 0.5, (self.rand(4) - 2) as f32];
                self.points.push(Point {
                    pos: at.map(|v| v as f32),
                    velocity,
                    life,
                });
            }
        }
        dirty || !self.points.is_empty()
    }
    pub fn tick(
        &mut self,
        h: &mut dyn HostServices,
        c: ClientId,
        input: InputFrame,
        shown: &mut usize,
    ) -> Result<()> {
        if !self.update(h.now_ms(), [input.pointer_x, input.pointer_y])
            && *shown == self.points.len()
        {
            return Ok(());
        }
        let mut ops = vec![];
        let color = [
            [255, 170, 170, 255],
            [170, 255, 170, 255],
            [170, 170, 255, 255],
        ][self.color];
        for (i, p) in self.points.iter().enumerate() {
            let opacity = if p.life > 20 { 255 } else { p.life * 6 };
            ops.push(json!({"op":"put","layer":{"id":BASE+i,"order":[98,i],"rect":[p.pos[0],p.pos[1],7,14],"blend":"add","opacity":opacity,"paint":{"kind":"solid","color":color}}}));
        }
        for i in self.points.len()..*shown {
            ops.push(json!({"op":"remove","id":BASE+i}));
        }
        if !ops.is_empty() {
            h.submit_engine(c, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        }
        *shown = self.points.len();
        Ok(())
    }
}
#[test]
fn cursor_lifetime_and_mode() -> Result<()> {
    let mut t = Trail::default();
    t.configure([1, 2, 9, 1, 1], 0, InputFrame::default())?;
    assert!(!t.update(9, [50, 0]));
    assert!(t.update(10, [50, 0]));
    assert_eq!(t.points.len(), 2);
    assert!(t.update(40, [50, 0]));
    assert_eq!(t.points.len(), 0);
    assert!(
        t.configure([1, 3, 4, 0, 2], 0, InputFrame::default())
            .is_err()
    );
    t.configure([0; 5], 51, InputFrame::default())?;
    assert!(!t.active());
    Ok(())
}

// 455190 uses the same major-axis walk as command 26. Elapsed VM time
// advances the walk, allowing the owner to keep polling audio and movies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Warp {
    start: u64,
    interval: u64,
    step: i32,
    path: [i32; 4],
}
impl Warp {
    pub fn new(start: u64, [x, y]: [i32; 2], [u, v, ms, step]: [i32; 4]) -> Result<Self> {
        ensure!(
            ms >= 0 && step > 0,
            "invalid EAGLS pointer warp interval or stride"
        );
        Ok(Self {
            start,
            interval: ms as u64,
            step,
            path: [x, y, u, v],
        })
    }
    pub fn position(&self, now: u64) -> ([i32; 2], bool) {
        let [x, y, u, v] = self.path;
        let Some(frame) = now.saturating_sub(self.start).checked_div(self.interval) else {
            return ([u, v], true);
        };
        let n = frame.saturating_add(1).saturating_mul(self.step as u64);
        if n >= u64::from(x.abs_diff(u).max(y.abs_diff(v))) || n > i32::MAX as u64 {
            return ([u, v], true);
        }
        let [x, y, _] = crate::coordinates::line([x, y, u, v, n as i32]);
        ([x, y], false)
    }
}
#[test]
fn pointer_crosses_the_major_axis_in_scaled_steps() -> Result<()> {
    let w = Warp::new(50, [0, 0], [100, 50, 5, 20])?;
    assert_eq!(w.position(50), ([20, 10], false));
    assert_eq!(w.position(59), ([40, 20], false));
    assert_eq!(w.position(70), ([100, 50], true));
    Ok(())
}
