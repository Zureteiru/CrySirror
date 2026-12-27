// SPDX-License-Identifier: MPL-2.0
use crate::GroundMap;
use anyhow::{Context, Result, ensure};
use glam::{Vec3, Vec3Swizzles};
use std::{sync::Arc, time::Duration};

/// A caller-directed walk over the native point-pair table. There is no
/// implicit AI or alternate path search. A new route replaces the old walk.
#[derive(Clone)]
pub(super) struct Walk {
    map: Arc<GroundMap>,
    from: usize,
    to: usize,
    segment: usize,
    along: f64,
    speed: f64,
}
impl Walk {
    pub fn new(map: Arc<GroundMap>, from: usize, to: usize, speed: f64) -> Result<Self> {
        ensure!(
            speed.is_finite() && speed > 0.,
            "invalid ILLUSION route speed"
        );
        map.route_distance(from, to)?
            .context("no recorded ILLUSION route")?;
        Ok(Self {
            map,
            from,
            to,
            speed,
            segment: 0,
            along: 0.,
        })
    }
    pub fn advance(&mut self, delta: Duration) -> Result<(Vec3, bool)> {
        let path = self
            .map
            .route(self.from, self.to)?
            .context("no recorded ILLUSION route")?;
        self.along += delta.as_secs_f64() * self.speed;
        ensure!(self.along.is_finite(), "ILLUSION travel overflow");
        while self.segment + 1 < path.len() {
            let a = self.map.nodes()[path[self.segment] as usize].position;
            let b = self.map.nodes()[path[self.segment + 1] as usize].position;
            let length = f64::from(a.xz().distance(b.xz()));
            if self.along < length {
                return Ok((a.lerp(b, (self.along / length) as f32), false));
            }
            self.along -= length;
            self.segment += 1;
        }
        Ok((self.map.nodes()[self.to].position, true))
    }
}
