// SPDX-License-Identifier: MPL-2.0
//! Light.vn particleMaker. The maker is an ordinary group. Birth and expiry
//! are VM events, all interpolation and drawing belong to the shared scene.
use super::*;
use serde_json::Value as Json;

const BASE: u32 = 100_000;
const SLOTS: u32 = 1024;
const ACCELERATED: u32 = 2_000_000;

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Particles {
    makers: BTreeMap<u32, Maker>,
    random: expr::Random,
}
#[derive(Clone, Serialize, Deserialize)]
struct Maker {
    clip: Option<String>,
    space: Vec<String>,
    paint: Json,
    size: [u32; 2],
    life: [i32; 2],
    count: u32,
    expires: BTreeMap<u32, u64>,
    next: u64,
    ranges: BTreeMap<String, Vec<i32>>,
}
impl Particles {
    // Portable slots keep named scene objects only. Runtime snapshots retain
    // the full scene, including transient child layers and active tracks.
    pub(super) fn restart(&mut self, animations: &mut animation::Animations) {
        for (&id, m) in &mut self.makers {
            m.release(id, animations);
            m.expires.clear();
            m.next = 0;
        }
    }

    pub(super) fn owns_animation(&self, id: u32) -> bool {
        let Some(offset) = (id % ACCELERATED).checked_sub(BASE) else {
            return false;
        };
        id < 2 * ACCELERATED
            && self
                .makers
                .get(&(offset / SLOTS))
                .is_some_and(|m| m.clip.is_some() && m.expires.contains_key(&(offset % SLOTS)))
    }
    pub(super) fn retire(&mut self, id: u32, animations: &mut animation::Animations) {
        if let Some(m) = self.makers.remove(&id) {
            m.release(id, animations);
        }
    }
    pub(super) fn active(&self) -> bool {
        !self.makers.is_empty()
    }
    pub(super) fn valid(&self, pictures: &BTreeMap<String, Picture>) -> bool {
        self.makers.iter().all(|(&id, m)| {
            (10..1034).contains(&id)
                && pictures.values().any(|p| p.id == id)
                && m.clip
                    .as_ref()
                    .is_none_or(|name| !name.is_empty() && name.len() <= 256)
                && m.space.len() <= 64
                && m.space.iter().all(|k| k.len() <= 256)
                && (1..=SLOTS).contains(&m.count)
                && m.expires.keys().all(|slot| *slot < m.count)
                && m.life[0] >= 0
                && m.life[1] >= m.life[0]
                && m.life[1] > 0
                && m.ranges.iter().all(|(key, values)| check(key, values))
        })
    }
}
fn check(op: &str, v: &[i32]) -> bool {
    if op == "acceleration" {
        return v.len() == 3;
    }
    let shape = match op {
        "rotationRange" | "endRotationRange" => v.len() == 2,
        "spawnDelayRange" => v.len() == 2 && v[0] >= 0,
        "velocityRange" | "positionRange" => v.len() == 6,
        "zoomRange" | "endZoomRange" => matches!(v.len(), 2 | 4 | 6),
        "RGBARange" | "endRGBARange" => v.len() == 8 && v.iter().all(|c| (0..=255).contains(c)),
        _ => false,
    };
    shape && v.iter().zip(&v[v.len() / 2..]).all(|(a, b)| a <= b)
}
impl Player {
    pub(super) fn replace_maker(&mut self, h: &mut dyn HostServices, id: u32) -> Result<()> {
        if let Some(old) = self.s.particles.makers.remove(&id) {
            old.release(id, &mut self.s.animations);
            let ids = old
                .expires
                .keys()
                .map(|slot| json!({"op":"remove","id":BASE+SLOTS*id+slot}))
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                self.publish(h, Json::Array(ids))?;
            }
        }
        Ok(())
    }
    pub(super) fn particle_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        hidden: bool,
    ) -> Result<bool> {
        if op == "particleMaker" {
            let [name, file, x, y, r, lo, hi, count] = args else {
                bail!("particleMaker operands")
            };
            let clip = self.s.animations.registered(file).then(|| file.to_string());
            let (paint, size) = if clip.is_some() {
                (Json::Null, [0; 2])
            } else {
                self.s.image(h, self.id, file)?
            };
            let mut eval = |v: &str| self.s.evaluate(h, self.id, self.dict.as_deref(), v);
            let life = [eval(lo)?, eval(hi)?];
            let count = u32::try_from(eval(count)?)?;
            ensure!(
                (1..=SLOTS).contains(&count) && life[0] >= 0 && life[1] >= life[0] && life[1] > 0,
                "particleMaker lifetime or capacity"
            );
            self.picture(h, "empty", &[name, x, y, r], hidden, false)?;
            let id = self.s.pictures[*name].id;
            self.s.particles.makers.insert(
                id,
                Maker {
                    clip,
                    space: self.s.spaces.iter().map(|(k, _)| k.clone()).collect(),
                    paint,
                    size,
                    life,
                    count,
                    expires: Default::default(),
                    next: h.now_ms(),
                    ranges: Default::default(),
                },
            );
            return Ok(true);
        }
        if !matches!(
            op,
            "spawnDelayRange"
                | "positionRange"
                | "rotationRange"
                | "endRotationRange"
                | "zoomRange"
                | "endZoomRange"
                | "velocityRange"
                | "acceleration"
                | "RGBARange"
                | "endRGBARange"
        ) {
            return Ok(false);
        }
        let [target, values @ ..] = args else {
            bail!("{op} missing maker")
        };
        let (values, scope) = match values.split_last() {
            Some((last, rest))
                if matches!(*last, "全画面領域" | "全屏区域" | "allScreenSpaces") =>
            {
                (rest, "all")
            }
            Some((last, rest))
                if matches!(
                    *last,
                    "同階層画面領域" | "同层级屏幕区域" | "sameLevelScreenSpaces"
                ) =>
            {
                (rest, "siblings")
            }
            _ => (values, "current"),
        };
        let current: Vec<_> = self.s.spaces.iter().map(|(n, _)| n.clone()).collect();
        let mut v = Vec::new();
        for n in values {
            let n = if matches!(op, "zoomRange" | "endZoomRange") {
                n.trim_end_matches('%')
            } else {
                n
            };
            v.push(self.s.evaluate(h, self.id, self.dict.as_deref(), n)?);
        }
        ensure!(check(op, &v), "invalid {op} bounds");
        let mut found = false;
        for name in self.s.names(target)? {
            if let Some(m) = self
                .s
                .pictures
                .get(&name)
                .and_then(|p| self.s.particles.makers.get_mut(&p.id))
            {
                if scope == "current" && m.space != current {
                    continue;
                }
                if scope == "siblings"
                    && (m.space.len() != current.len()
                        || m.space.get(..m.space.len().saturating_sub(1))
                            != current.get(..current.len().saturating_sub(1)))
                {
                    continue;
                }
                m.configure(op, v.clone());
                found = true;
            }
        }
        ensure!(found, "unknown particleMaker {target}");
        Ok(true)
    }
    pub(super) fn poll_particles(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if !self.s.particles.active() {
            return Ok(());
        }
        let mut makers = std::mem::take(&mut self.s.particles.makers);
        let result = self.poll_makers(h, &mut makers);
        self.s.particles.makers = makers;
        result
    }
    fn poll_makers(
        &mut self,
        h: &mut dyn HostServices,
        makers: &mut BTreeMap<u32, Maker>,
    ) -> Result<()> {
        let now = h.now_ms();
        let mut ops = Vec::new();
        for (&id, m) in makers {
            let base = BASE + SLOTS * id;
            m.expires.retain(|&slot, expires| {
                if *expires > now {
                    return true;
                }
                if m.clip.is_some() {
                    self.s.animations.remove(base + slot);
                    self.s.animations.remove(base + slot + ACCELERATED);
                }
                ops.push(json!({"op":"remove","id":base+slot}));
                false
            });
            if now < m.next {
                continue;
            }
            let Some(slot) = (0..m.count).find(|slot| !m.expires.contains_key(slot)) else {
                continue;
            };
            let random = &mut self.s.particles.random;
            let duration = random.range(m.life[0], m.life[1])? as u64;
            let v = m
                .ranges
                .get("spawnDelayRange")
                .map(Vec::as_slice)
                .unwrap_or(&[0, 0]);
            m.next = now.saturating_add(random.range(v[0], v[1])? as u64);
            if duration == 0 {
                continue;
            }
            m.expires.insert(slot, now.saturating_add(duration));
            let child = base + slot;
            if let Some(name) = &m.clip {
                (m.paint, m.size) = self
                    .animated_image(h, m.sprite(child), name)?
                    .context("particle animation no longer registered")?;
            }
            m.birth(id, child, duration, &mut self.s.particles.random, &mut ops)?;
        }
        if !ops.is_empty() {
            self.publish(h, Json::Array(ops))?;
        }
        Ok(())
    }
}
impl Maker {
    fn sprite(&self, child: u32) -> u32 {
        if self.ranges.contains_key("acceleration") {
            child + ACCELERATED
        } else {
            child
        }
    }
    fn release(&self, id: u32, animations: &mut animation::Animations) {
        if self.clip.is_some() {
            for slot in self.expires.keys() {
                let child = BASE + SLOTS * id + slot;
                animations.remove(child);
                animations.remove(child + ACCELERATED);
            }
        }
    }
    // A start-range command sets both endpoints. Subsequent end commands
    // override the second endpoint only (Commands.xml, 拡大範囲).
    fn configure(&mut self, op: &str, v: Vec<i32>) {
        match op {
            "zoomRange" => {
                self.ranges.remove("endZoomRange");
            }
            "rotationRange" => {
                self.ranges.remove("endRotationRange");
            }
            "RGBARange" => {
                self.ranges.remove("endRGBARange");
            }
            _ => (),
        }
        self.ranges.insert(op.into(), v);
    }
    fn sample<const N: usize>(
        &self,
        key: &str,
        default: [f64; N],
        rng: &mut expr::Random,
    ) -> Result<[f64; N]> {
        let Some(v) = self.ranges.get(key) else {
            return Ok(default);
        };
        let n = v.len() / 2;
        let mut out = default;
        for i in 0..n {
            out[i] = rng.range(v[i], v[i + n])?.into();
        }
        if N == 3 && n == 1 {
            out = [out[0]; N];
        }
        if N == 3 && n == 2 {
            out[2] = 100.;
        }
        Ok(out)
    }
    fn birth(
        &self,
        parent: u32,
        child: u32,
        ms: u64,
        rng: &mut expr::Random,
        ops: &mut Vec<Json>,
    ) -> Result<()> {
        let pos = self.sample("positionRange", [0.; 3], rng)?;
        let vel = self.sample("velocityRange", [0.; 3], rng)?;
        let [angle] = self.sample("rotationRange", [0.], rng)?;
        let [end] = self.sample("endRotationRange", [angle], rng)?;
        let zoom = self.sample("zoomRange", [100.; 3], rng)?;
        let end_zoom = self.sample("endZoomRange", zoom, rng)?;
        let rgba = self.sample("RGBARange", [255.; 4], rng)?;
        let end_rgba = self.sample("endRGBARange", rgba, rng)?;
        let dt = ms as f64 / 1000.;
        let [w, height] = self.size;

        // Separate linear and quadratic translation on parent and child.
        // This preserves velocity reversals without per-frame VM sampling.
        let sprite = if self.ranges.contains_key("acceleration") {
            ops.push(json!({"op":"put","layer":{"id":child,"parent":parent,"order":[0,child],"rect":[0,0,1,1],"paint":{"kind":"group"}}}));
            child + ACCELERATED
        } else {
            child
        };
        let owner = if child == sprite { parent } else { child };
        ops.push(json!({"op":"put","layer":{"id":sprite,"parent":owner,"order":[0,sprite],"rect":[0,0,w,height],"paint":self.paint}}));
        let mut motion = |id: u32,
                          property: &str,
                          from: f64,
                          to: f64,
                          default: f64,
                          easing: &str| {
            if from == default && to == default {
                return;
            }
            let duration = if from == to { 0 } else { ms };
            ops.push(json!({"op":"begin_motion","id":id,"track":{"property":property,"from":from,"to":to,"duration":duration,"easing":easing}}));
        };
        for (i, key) in ["x", "y", "z"].into_iter().enumerate() {
            let factor = if i == 2 { 100. } else { 1. };
            motion(
                child,
                key,
                pos[i] * factor,
                (pos[i] + dt * vel[i]) * factor,
                0.,
                "linear",
            );
            if let Some(acc) = self.ranges.get("acceleration") {
                motion(
                    sprite,
                    key,
                    0.,
                    0.5 * f64::from(acc[i]) * dt * dt * factor,
                    0.,
                    "ease_in",
                );
            }
        }
        motion(
            sprite,
            "rotation_z",
            angle.to_radians(),
            end.to_radians(),
            0.,
            "linear",
        );
        for (i, key) in ["scale_x", "scale_y", "scale_z"].into_iter().enumerate() {
            motion(
                sprite,
                key,
                zoom[i] / 100.,
                end_zoom[i] / 100.,
                1.,
                "linear",
            );
        }
        for (i, key) in ["multiply_red", "multiply_green", "multiply_blue", "opacity"]
            .into_iter()
            .enumerate()
        {
            let divisor = if i == 3 { 1. } else { 255. };
            motion(
                sprite,
                key,
                rgba[i] / divisor,
                end_rgba[i] / divisor,
                255. / divisor,
                "linear",
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn maker() -> Maker {
        Maker {
            clip: None,
            space: vec![],
            paint: json!({"kind":"image","asset":"Images/particle.png","tint":[255,255,255,255]}),
            size: [20, 20],
            life: [500, 2000],
            count: 5,
            expires: Default::default(),
            next: 0,
            ranges: Default::default(),
        }
    }
    #[test]
    fn particle_birth_uses_shared_tracks() -> Result<()> {
        let mut m = maker();
        m.configure("positionRange", vec![1, 2, 3, 1, 2, 3]);
        m.configure("velocityRange", vec![-2, 3, 1, -2, 3, 1]);
        m.configure("acceleration", vec![1, 0, 0]);
        m.configure("zoomRange", vec![50, 50]);
        m.configure("endZoomRange", vec![100, 200, 100, 200]);
        m.configure("endRotationRange", vec![90, 90]);
        m.configure("RGBARange", vec![255, 0, 255, 255, 255, 0, 255, 255]);
        m.configure("endRGBARange", vec![255, 255, 255, 0, 255, 255, 255, 0]);
        let mut ops = vec![];
        m.birth(10, 152000, 2000, &mut expr::Random::default(), &mut ops)?;
        let mut scene = crysirror_scene::layer::LayerSystem::default();
        ops.insert(0,json!({"op":"put","layer":{"id":10,"order":[1,10],"rect":[0,0,1,1],"paint":{"kind":"group"}}}));
        let parsed: Vec<crysirror_scene::layer::LayerCommand> = serde_json::from_value(json!(ops))?;
        scene.apply_batch(ClientId(3), &parsed)?;
        let track = |id: u32, key: &str| {
            ops.iter()
                .find(|op| op["id"] == id && op["track"]["property"] == key)
                .unwrap()["track"]
                .clone()
        };
        assert_eq!(track(152000, "x")["to"], -3.);
        assert_eq!(track(152000, "z")["to"], 500.);
        assert_eq!(track(2152000, "x")["to"], 2.);
        assert_eq!(track(2152000, "x")["easing"], "ease_in");
        assert_eq!(track(2152000, "scale_y")["to"], 2.);
        assert_eq!(track(2152000, "opacity")["to"], 0.);
        assert_eq!(track(2152000, "multiply_green")["from"], 0.);
        assert_eq!(
            track(2152000, "rotation_z")["to"],
            std::f64::consts::FRAC_PI_2
        );
        Ok(())
    }
    #[test]
    fn particle_snapshot_and_range_validation() -> Result<()> {
        let mut m = maker();
        m.configure("endZoomRange", vec![0, 100]);
        m.configure("zoomRange", vec![30, 150]);
        assert!(!m.ranges.contains_key("endZoomRange"));
        assert!(!check("spawnDelayRange", &[10, 0]));
        assert!(!check("RGBARange", &[256; 8]));
        assert!(!check("velocityRange", &[0; 5]));
        let mut s = Particles::default();
        s.makers.insert(10, m);
        let mut copy: Particles = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        let mut a = vec![];
        let mut b = vec![];
        s.makers[&10].birth(10, 152000, 160, &mut s.random, &mut a)?;
        copy.makers[&10].birth(10, 152000, 160, &mut copy.random, &mut b)?;
        assert_eq!(a, b);
        Ok(())
    }
}
