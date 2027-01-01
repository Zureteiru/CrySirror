// SPDX-License-Identifier: MPL-2.0
//! flow_cg and sound_cg follow the native Commands.xml argument order.
//! Only clocks, source images and level thresholds belong to this VM.
//! Presentation uses retained Layer snapshot paints and pre-gain mixer peaks.
use super::*;
use serde_json::Value as Json;
use std::collections::VecDeque;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Flow(BTreeMap<u32, PictureEffect>);

#[derive(Clone, Serialize, Deserialize)]
struct PictureEffect {
    base: Json,
    size: [u32; 2],
    effect: Effect,
    #[serde(skip)]
    dirty: bool,
}
#[derive(Clone, Serialize, Deserialize)]
enum Effect {
    Scroll {
        axis: usize,
        offset: f64,
        speed: f64,
        last: u64,
    },
    Meter {
        channel: String,
        interval: u64,
        next: u64,
        delay: u64,
        smooth: bool,
        levels: Vec<(u8, Json)>,
        #[serde(skip)]
        samples: VecDeque<(u64, u8)>,
        value: u8,
    },
}
impl Flow {
    pub(super) fn active(&self) -> bool {
        self.0
            .values()
            .any(|v| v.dirty || !matches!(v.effect, Effect::Scroll { speed: 0., .. }))
    }
    pub(super) fn remove(&mut self, id: u32) {
        self.0.remove(&id);
    }
    pub(super) fn frame(&mut self, id: u32, paint: &Json, size: [u32; 2]) {
        if let Some(p) = self.0.get_mut(&id) {
            p.size = size;
            p.base = paint.clone();
            p.dirty = true;
        }
    }
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(self.0.len() <= 1024, "Light.vn effect count");
        for (id, p) in &self.0 {
            ensure!((10..1034).contains(id), "invalid Light.vn effect layer");
            p.validate()?;
        }
        Ok(())
    }
}

impl PictureEffect {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.size.iter().all(|x| (1..=8192).contains(x)),
            "invalid Light.vn effect image size"
        );
        match &self.effect {
            Effect::Scroll {
                axis,
                offset,
                speed,
                ..
            } => ensure!(
                *axis < 2 && offset.is_finite() && speed.is_finite() && speed.abs() <= 1e7,
                "invalid Light.vn flow"
            ),
            Effect::Meter {
                channel,
                interval,
                delay,
                levels,
                ..
            } => {
                ensure!(
                    !channel.is_empty()
                        && channel.len() <= 256
                        && *interval <= 86400000
                        && *delay <= 60000
                        && levels.len() <= 128,
                    "invalid Light.vn sound picture"
                );
                let mut previous = 0;
                for (n, _) in levels {
                    ensure!(*n > previous && *n <= 128, "sound thresholds must increase");
                    previous = *n;
                }
            }
        }
        Ok(())
    }
    fn paint(&self) -> Json {
        let [width, height] = self.size;
        let rect = [0, 0, width, height];
        let layers = match &self.effect {
            Effect::Scroll { axis, offset, .. } => {
                let span = f64::from(self.size[*axis]);
                let shift = offset.rem_euclid(span);
                if shift == 0. {
                    return self.base.clone();
                }
                let part = |i, delta| {
                    let mut at = [0., 0.];
                    at[*axis] = delta;
                    json!({"id":i,"parent":(i==2).then_some(1),"order":[0,i],"rect":[at[0],at[1],width,height],"paint":self.base})
                };
                vec![part(1, shift - span), part(2, shift)]
            }
            Effect::Meter {
                levels,
                smooth,
                value,
                ..
            } => {
                let mut lower = (0, &self.base);
                for (threshold, paint) in levels {
                    if *threshold > *value {
                        if !smooth || lower.0 == *value {
                            return lower.1.clone();
                        }
                        let alpha =
                            u32::from(*value - lower.0) * 255 / u32::from(*threshold - lower.0);
                        return json!({"kind":"snapshot","size":self.size,"layers":[
                            {"id":1,"order":[0,1],"rect":rect,"paint":lower.1},
                            {"id":2,"parent":1,"order":[0,2],"rect":rect,"paint":paint,"opacity":alpha}
                        ]});
                    }
                    lower = (*threshold, paint);
                }
                return lower.1.clone();
            }
        };
        json!({"kind":"snapshot","size":self.size,"layers":layers})
    }
    fn update(&mut self, now: u64, peak: u8) -> bool {
        let mut dirty = std::mem::take(&mut self.dirty);
        match &mut self.effect {
            Effect::Scroll {
                axis,
                offset,
                speed,
                last,
            } => {
                let dt = now.saturating_sub(*last);
                *last = now;
                if *speed != 0. && dt > 0 {
                    *offset = (*offset + *speed * dt as f64 / 1000.)
                        .rem_euclid(f64::from(self.size[*axis]));
                    dirty = true;
                }
            }
            Effect::Meter {
                value,
                delay,
                samples,
                next,
                interval,
                ..
            } => {
                if *delay > 0 {
                    if samples.back().is_none_or(|s| s.0 < now) {
                        samples.push_back((now, peak));
                    }
                    while samples.len() > 4096
                        || samples
                            .get(1)
                            .is_some_and(|s| s.0.saturating_add(*delay) <= now)
                    {
                        samples.pop_front();
                    }
                }
                if now >= *next {
                    *next = now.saturating_add(*interval);
                    let level = if *delay == 0 {
                        peak
                    } else {
                        samples
                            .front()
                            .filter(|s| s.0.saturating_add(*delay) <= now)
                            .map_or(0, |s| s.1)
                    };
                    dirty |= level != *value;
                    *value = level;
                }
            }
        }
        dirty
    }
}

fn direction(token: &str) -> Option<usize> {
    match token {
        "縦" | "vertical" | "竖" => Some(1),
        "横" | "horizontal" => Some(0),
        _ => None,
    }
}

impl Player {
    pub(super) fn flow_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
        hidden: bool,
    ) -> Result<()> {
        let (a, view) = camera::options(a, self.s.at.fixed);
        let dict = self.dict.clone();
        let now = h.now_ms();
        if op == "flow_cg_set" {
            let [name, speed, tail @ ..] = a else {
                bail!("missing flow update")
            };
            let new_axis = match tail {
                [] => None,
                [token] => Some(direction(token).context("invalid flow direction")?),
                _ => bail!("invalid flow update"),
            };
            let rate = expr::eval(speed, &mut self.s, h, self.id, dict.as_deref())?.num()?;
            ensure!(rate.is_finite() && rate.abs() <= 1e7, "invalid flow rate");
            let id = self
                .s
                .pictures
                .get(*name)
                .context("missing flow picture")?
                .id;
            let pic = self.s.flow.0.get_mut(&id).context("not a flow picture")?;
            ensure!(
                matches!(pic.effect, Effect::Scroll { .. }),
                "expected scroll picture"
            );
            pic.update(now, 0);
            if let Effect::Scroll { axis, speed, .. } = &mut pic.effect {
                *speed = rate;
                if let Some(n) = new_axis {
                    *axis = n;
                }
            }
            pic.dirty = true;
            return self.poll_flow(h);
        }
        let [name, file, x, y, z, args @ ..] = a else {
            bail!("missing Light.vn picture operands")
        };
        let id = self.s.layer_id(name)?;
        let mut num = |v: &str| self.s.evaluate(h, self.id, dict.as_deref(), v);
        let (x, y, z) = (num(x)?, num(y)?, num(z)?);
        let effect = match (op, args) {
            ("flow_cg", [speed, tail @ ..]) => {
                let (axis, tail) = match tail {
                    [token, rest @ ..] if direction(token).is_some() => {
                        (direction(token).unwrap(), rest)
                    }
                    _ => (0, tail),
                };
                let offset = match tail {
                    [] => 0,
                    [n] => num(n)?,
                    _ => bail!("invalid flow options"),
                };
                let speed = expr::eval(speed, &mut self.s, h, self.id, dict.as_deref())?.num()?;
                Effect::Scroll {
                    axis,
                    offset: f64::from(offset),
                    speed,
                    last: now,
                }
            }
            ("sound_cg", [channel, interval, tail @ ..]) => {
                let interval = u64::try_from(num(interval)?)?;
                let (smooth, tail) = match tail {
                    [mode @ ("0" | "1"), rest @ ..]
                        if rest.len() >= 2 && rest[0].parse::<u8>().is_ok() =>
                    {
                        (*mode == "1", rest)
                    }
                    _ => (true, tail),
                };
                let (tail, delay) = if tail.len() % 2 != 0 {
                    let (offset, args) = tail.split_last().unwrap();
                    let offset = num(offset)?;
                    ensure!(offset <= 0, "sound_cg future source samples unavailable");
                    (args, u64::from(offset.unsigned_abs()))
                } else {
                    (tail, 0)
                };
                ensure!(tail.len() <= 256, "sound picture threshold limit");
                let mut levels = vec![];
                for pair in tail.chunks_exact(2) {
                    let threshold =
                        u8::try_from(self.s.evaluate(h, self.id, dict.as_deref(), pair[0])?)?;
                    let (paint, _) = self.s.image(h, self.id, pair[1])?;
                    levels.push((threshold, paint));
                }
                Effect::Meter {
                    channel: sound::key(channel).into(),
                    interval,
                    next: now,
                    delay,
                    smooth,
                    levels,
                    samples: VecDeque::new(),
                    value: 0,
                }
            }
            _ => bail!("invalid {op} operands"),
        };
        let (base, size) = if let Some(pair) = self.animated_image(h, id, file)? {
            pair
        } else {
            self.s.image(h, self.id, file)?
        };
        let p = PictureEffect {
            base,
            size,
            effect,
            dirty: false,
        };
        p.validate()?;
        let [w, height] = size;
        self.replace_maker(h, id)?;
        self.release_movie(h, id)?;
        self.s.camera.bind(id, view);
        self.publish(
            h,
            json!([{"op":"put","layer":{"id":id,"order":[z,id],"transform":{"z":f64::from(z)*100.},
          "rect":[x,y,w,height],"opacity":if hidden{0}else{255},"paint":p.paint()}}]),
        )?;
        self.s.letters.remove(name);
        self.s.trackbars.remove(id);
        self.s.parents.remove(&id);
        self.s.destroy_at.remove(&id);
        self.s.effects.remove(id);
        self.s.tracks.remove(id);
        self.s.pictures.insert(name.to_string(), Picture { id });
        self.s.flow.0.insert(id, p);
        self.poll_flow(h)
    }
    pub(super) fn poll_flow(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut layers = vec![];
        let now = h.now_ms();
        for (&id, p) in &mut self.s.flow.0 {
            let mut peak = 0;
            if let Effect::Meter {
                channel,
                delay,
                next,
                ..
            } = &p.effect
                && (*delay > 0 || now >= *next)
                && let Some(&ch) = self.s.channels.get(channel)
                && !self.audio.is_pending(ch)
                && let Some(info) = h.audio_info(self.id, ch)?
                && info.source_playing
                && !info.paused
            {
                peak = (info.source_peak.clamp(0., 1.) * 128.).round() as u8;
            }
            if p.update(now, peak) {
                layers.push(json!({"op":"set_paint","id":id,"paint":p.paint()}));
            }
        }
        if !layers.is_empty() {
            self.publish(h, json!(layers))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_scene::layer::{LayerCommand, LayerSystem};
    fn image(file: &str) -> Json {
        json!({"kind":"image","asset":file,"tint":[255,255,255,255]})
    }
    fn validate_layer(paint: Json) -> Result<()> {
        let mut scene = LayerSystem::default();
        let cmd: LayerCommand = serde_json::from_value(
            json!({"op":"put","layer":{"id":11,"order":[1,11],"rect":[0,0,100,20],"paint":paint}}),
        )?;
        scene.apply_batch(ClientId(1), &[cmd])?;
        Ok(())
    }
    #[test]
    fn scrolling_snapshot_and_clock() -> Result<()> {
        let mut p = PictureEffect {
            base: image("base.png"),
            size: [100, 20],
            dirty: false,
            effect: Effect::Scroll {
                axis: 0,
                offset: 5.,
                speed: -20.,
                last: 0,
            },
        };
        p.validate()?;
        assert!(p.update(500, 0));
        let paint = p.paint();
        assert_eq!(paint["layers"][1]["rect"][0], 95.);
        validate_layer(paint)?;
        let mut f = Flow::default();
        f.0.insert(11, p);
        f.frame(11, &image("next.png"), [100, 20]);
        assert!(f.0.get_mut(&11).unwrap().update(500, 0));
        assert_eq!(f.0[&11].paint()["layers"][1]["paint"]["asset"], "next.png");
        Ok(())
    }
    #[test]
    fn audio_threshold_interpolation_delay_and_reset() -> Result<()> {
        let mut p = PictureEffect {
            base: image("base.png"),
            size: [100, 20],
            dirty: false,
            effect: Effect::Meter {
                channel: "line".into(),
                interval: 100,
                delay: 100,
                next: 0,
                smooth: true,
                levels: vec![(60, image("open.png"))],
                value: 0,
                samples: VecDeque::new(),
            },
        };
        p.validate()?;
        assert!(!p.update(0, 30));
        assert!(p.update(100, 90));
        assert_eq!(p.paint()["layers"][1]["opacity"], 127);
        validate_layer(p.paint())?;
        assert!(p.update(200, 0));
        assert_eq!(p.paint()["asset"], "open.png");
        assert!(p.update(300, 0));
        assert_eq!(p.paint()["asset"], "base.png");
        Ok(())
    }
}
