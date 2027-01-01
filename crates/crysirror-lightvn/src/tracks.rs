// SPDX-License-Identifier: MPL-2.0
//! Native variable tweens and per-object velocity controls. Time and scalar
//! interpolation are shared. Light.vn expresses velocity in pixels per second.
use super::*;
use crysirror_scene::animation::ScalarTween;

#[derive(Clone, Serialize, Deserialize)]
struct Check {
    source: String,
    prior: String,
    action: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Tracks {
    checks: BTreeMap<String, Check>,
    changes: BTreeMap<String, ScalarTween>,
    pub destroy: BTreeMap<u32, String>,
    rates: BTreeMap<u32, Rate>,
    watch: BTreeMap<u32, ([f64; 2], u64)>,
    delta: BTreeMap<u32, [f64; 2]>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Rate {
    sample: u64,
    velocity: [f32; 3],
    acceleration: [f32; 3],
    ramps: [Option<ScalarTween>; 6],
}
fn position(h: &mut dyn HostServices, client: ClientId, id: u32) -> Result<[f64; 2]> {
    let layer: serde_json::Value = serde_json::from_slice(
        &h.query_engine(client, crysirror_core::service::EngineQuery::Layer(id))?,
    )?;
    ensure!(layer["id"] == id, "missing movement sample");
    Ok([
        layer["rect"][0].as_f64().context("missing x")?,
        layer["rect"][1].as_f64().context("missing y")?,
    ])
}
impl Tracks {
    pub(super) fn omit_from_slot(&mut self, re: &objects::NamePattern) {
        self.checks.retain(|name, _| !re.is_match(name));
    }
    pub fn observe(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        id: u32,
        duration: u64,
    ) -> Result<()> {
        let end = h.now_ms().saturating_add(duration);
        if let Some((_, due)) = self.watch.get_mut(&id) {
            *due = (*due).max(end);
        } else {
            self.watch.insert(id, (position(h, client, id)?, end));
        }
        Ok(())
    }
    pub fn delta(&self, id: u32, axis: usize) -> f64 {
        self.delta.get(&id).map_or(0., |xy| xy[axis])
    }

    pub fn valid(&self) -> bool {
        self.delta.len() <= 1024
            && self.watch.len() <= 1024
            && self.checks.len() <= 128
            && self.changes.len() <= 256
            && self.destroy.len() <= 1024
            && self.rates.len() <= 1024
            && self.rates.values().all(|v| {
                v.velocity
                    .iter()
                    .chain(&v.acceleration)
                    .all(|n| n.is_finite())
                    && v.ramps.iter().flatten().all(|r| r.validate().is_ok())
            })
            && self.changes.values().all(|track| track.validate().is_ok())
    }
    pub fn speed(&self, id: u32, axis: usize) -> f64 {
        self.rates.get(&id).map_or(0., |r| r.velocity[axis].into())
    }
    pub fn remove(&mut self, id: u32) {
        self.rates.remove(&id);
        self.watch.remove(&id);
        self.delta.remove(&id);
    }
    pub fn active(&self) -> bool {
        !self.changes.is_empty() || !self.rates.is_empty()
    }
    pub fn exists(&self, name: &str) -> bool {
        self.checks.contains_key(name)
    }
    pub fn forget(&mut self, name: &str) {
        self.changes.remove(name);
    }
    pub fn clear_vars(&mut self) {
        self.changes.clear();
        self.checks.clear();
    }
}
fn curve(from: f32, to: f32, now: u64, ms: Option<&str>) -> Result<ScalarTween> {
    let duration = match ms {
        None => 0,
        Some(s) if s.ends_with("ups") => {
            let ups = s.trim_end_matches("ups").parse::<f32>()?;
            ensure!(ups > 0. && ups.is_finite(), "nonpositive motion speed");
            ((to - from).abs() * 1000. / ups).round() as u64
        }
        Some(s) => s.parse()?,
    };
    ensure!(duration <= 86400000, "motion duration");
    ScalarTween::new(from, to, now, duration, Default::default())
}
impl Player {
    pub(super) fn track_control(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        synchronous: bool,
    ) -> Result<()> {
        let now = h.now_ms();
        let dict = self.dict.as_deref();
        let duration = match (op, args) {
            ("varChecker", [name, source, body @ ..]) => {
                let prior = expr::eval(source, &mut self.s, h, self.id, dict)?.display()?;
                let action = events::action(body)?;
                ensure!(
                    source.len() <= 2048 && prior.len() <= 4096,
                    "checker expression limit"
                );
                self.s.tracks.checks.insert(
                    name.to_string(),
                    Check {
                        source: source.to_string(),
                        action,
                        prior,
                    },
                );
                0
            }
            ("onDestroy", [name, body @ ..]) => {
                let id = self.s.pictures.get(*name).context("missing object")?.id;
                self.s.tracks.destroy.insert(id, events::action(body)?);
                0
            }
            ("varChange" | "varChange2", [name, n] | [name, n, _]) => {
                let from = self
                    .s
                    .vars
                    .get(*name)
                    .context("unknown changing variable")?
                    .num()? as f32;
                let mut to = expr::eval(n, &mut self.s, h, self.id, dict)?.num()? as f32;
                if op == "varChange2" {
                    to += from;
                }
                let tween = curve(from, to, now, args.get(2).copied())?;
                self.s.tracks.changes.remove(*name);
                if tween.duration_ms == 0 {
                    self.s
                        .vars
                        .insert(name.to_string(), expr::Value::Num(to.into()));
                } else {
                    self.s.tracks.changes.insert(name.to_string(), tween);
                }
                tween.duration_ms
            }
            (
                "speedx" | "speedy" | "speedz" | "accelerationx" | "accelerationy"
                | "accelerationz",
                [name, n] | [name, n, _],
            ) => {
                let id = self.s.pictures.get(*name).context("missing object")?.id;
                let to = expr::eval(n, &mut self.s, h, self.id, dict)?.num()? as f32;
                let axis = if op.ends_with('x') {
                    0
                } else if op.ends_with('y') {
                    1
                } else {
                    2
                };
                let r = self.s.tracks.rates.entry(id).or_insert(Rate {
                    sample: now,
                    velocity: [0.; 3],
                    acceleration: [0.; 3],
                    ramps: [None; 6],
                });
                let accel = op.starts_with("acceleration");
                let v = if accel {
                    &mut r.acceleration[axis]
                } else {
                    &mut r.velocity[axis]
                };
                let tween = curve(*v, to, now, args.get(2).copied())?;
                *v = tween.sample(now);
                r.ramps[axis + usize::from(accel) * 3] = (tween.duration_ms > 0).then_some(tween);
                tween.duration_ms
            }
            _ => bail!("unsupported {op} operands"),
        };
        ensure!(self.s.tracks.valid(), "Light.vn motion budget");
        if synchronous && duration > 0 {
            self.s.wait = Some(now.saturating_add(duration));
        }
        Ok(())
    }
    pub(super) fn poll_tracks(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        self.s.tracks.delta.clear();
        for (&id, (last, _)) in &mut self.s.tracks.watch {
            let next = position(h, self.id, id)?;
            self.s
                .tracks
                .delta
                .insert(id, [next[0] - last[0], next[1] - last[1]]);
            *last = next;
        }
        self.s.tracks.watch.retain(|_, (_, until)| *until > now);
        self.s.tracks.changes.retain(|name, tween| {
            self.s
                .vars
                .insert(name.to_owned(), expr::Value::Num(tween.sample(now).into()));
            now < tween.started_ms.saturating_add(tween.duration_ms)
        });
        let mut ops = Vec::new();
        for (&id, r) in &mut self.s.tracks.rates {
            let dt = now.saturating_sub(r.sample) as f32 / 1000.;
            if dt == 0. {
                continue;
            }
            let before = r.velocity;
            let old_accel = r.acceleration;
            for (i, track) in r.ramps.iter_mut().enumerate() {
                if let Some(t) = track {
                    let v = t.sample(now);
                    if i < 3 {
                        r.velocity[i] = v;
                    } else {
                        r.acceleration[i - 3] = v;
                    }
                    if now >= t.started_ms.saturating_add(t.duration_ms) {
                        *track = None;
                    }
                }
            }
            let layer = objects::read(h, self.id, id)?;
            let base = [layer.rect[0], layer.rect[1], layer.transform.z];
            for (axis, prop) in ["x", "y", "z"].into_iter().enumerate() {
                r.velocity[axis] += (old_accel[axis] + r.acceleration[axis]) * dt * 0.5;
                let displacement = (before[axis] + r.velocity[axis]) * dt * 0.5;
                if axis < 2 {
                    self.s.tracks.delta.entry(id).or_default()[axis] += f64::from(displacement);
                }
                if displacement != 0. {
                    let to = base[axis] + displacement;
                    ensure!(to.is_finite(), "motion overflow");
                    ops.push(json!({"op":"begin_motion","id":id,"track":{"property":prop,"to":to,"duration":0}}));
                }
            }
            r.sample = now;
        }
        self.s.tracks.rates.retain(|_, r| {
            r.ramps.iter().any(Option::is_some)
                || r.velocity != [0.; 3]
                || r.acceleration != [0.; 3]
        });
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        let mut checks = std::mem::take(&mut self.s.tracks.checks);
        for check in checks.values_mut() {
            let current = expr::eval(&check.source, &mut self.s, h, self.id, self.dict.as_deref())?
                .display()?;
            if current != check.prior {
                ensure!(
                    current.len() <= 4096
                        && check.action.matches("{}").count() * current.len() + check.action.len()
                            <= 4096,
                    "checker expansion limit"
                );
                self.s
                    .events
                    .queue
                    .push_back(check.action.replace("{}", &current));
                check.prior = current;
            }
        }
        self.s.tracks.checks = checks;
        Ok(())
    }
}
#[test]
fn tween_speeds_use_scenario_units() -> Result<()> {
    let t = curve(20., -5., 100, Some("50ups"))?;
    assert_eq!(t.duration_ms, 500);
    assert_eq!(t.sample(300), 10.);
    assert_eq!(t.sample(600), -5.);
    assert!(curve(0., 1., 0, Some("0ups")).is_err());
    Ok(())
}
