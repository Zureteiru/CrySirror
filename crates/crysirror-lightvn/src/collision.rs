// SPDX-License-Identifier: MPL-2.0
//! Light.vn Config/Commands.xml, Physics (both installed profiles). Callback
//! arguments follow the Japanese descriptions in group order. Tile contacts
//! use discrete walk-area indices. Geometry comes from shared shape queries.
use super::*;
use crysirror_physics::{Pose, Shape, ShapeQuery};
const LIMIT: usize = 4096;
#[derive(Clone, Serialize, Deserialize)]
enum Kind {
    Rect([f32; 2], bool),
    Sphere(f32),
    Tile,
}
#[derive(Clone, Serialize, Deserialize)]
struct Collider {
    group: String,
    parent: Option<String>,
    offset: [f32; 3],
    kind: Kind,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum When {
    Start,
    Cont,
    Exit,
    Face(Vec<[i32; 2]>),
}
#[derive(Clone, Serialize, Deserialize)]
struct Rule {
    a: String,
    b: String,
    when: When,
    action: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Pair {
    a: String,
    b: String,
    xyz: [f32; 9],
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Collisions {
    paused: bool,
    allowance: f32,
    filter: Option<(String, f32)>,
    bodies: BTreeMap<String, Collider>,
    rules: Vec<Rule>,
    previous: Vec<Pair>,
}
fn valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.contains(['"', '\n', '\r', '\0'])
}
fn finite(x: f32) -> bool {
    x.is_finite() && x.abs() <= 1e7
}
impl Collider {
    fn validate(&self) -> Result<()> {
        ensure!(
            valid(&self.group)
                && self.parent.as_deref().is_none_or(valid)
                && self.offset.iter().copied().all(finite),
            "invalid Light.vn collider"
        );
        ensure!(
            match self.kind {
                Kind::Rect(sz, _) => sz.into_iter().all(|n| finite(n) && n > 0.),
                Kind::Sphere(r) => finite(r) && r > 0.,
                Kind::Tile => true,
            },
            "invalid Light.vn collider size"
        );
        Ok(())
    }
}
impl Collisions {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.bodies.len() <= LIMIT
                && self.previous.len() <= LIMIT
                && self.rules.len() <= 256
                && finite(self.allowance)
                && self.allowance >= 0.,
            "Light.vn collider state limit"
        );
        if let Some((n, d)) = &self.filter {
            ensure!(
                valid(n) && finite(*d) && *d >= 0.,
                "invalid Light.vn collision filter"
            )
        }
        for (name, c) in &self.bodies {
            ensure!(valid(name), "invalid collider name");
            c.validate()?;
        }
        for r in &self.rules {
            ensure!(
                valid(&r.a) && valid(&r.b) && !r.action.is_empty() && r.action.len() <= 4096,
                "invalid collision handler"
            );
            if let When::Face(d) = &r.when {
                ensure!(
                    d.len() <= 4 && d.iter().all(|v| matches!(v, [1 | -1, 0] | [0, 1 | -1])),
                    "invalid facing check"
                )
            }
        }
        for p in &self.previous {
            ensure!(
                p.a != p.b
                    && self.bodies.contains_key(&p.a)
                    && self.bodies.contains_key(&p.b)
                    && p.xyz.iter().all(|n| n.is_finite()),
                "invalid collision pair"
            )
        }
        Ok(())
    }
    fn insert(&mut self, name: String, c: Collider) -> Result<()> {
        ensure!(
            valid(&name) && (self.bodies.len() < LIMIT || self.bodies.contains_key(&name)),
            "invalid collider name or limit"
        );
        c.validate()?;
        self.previous.retain(|p| p.a != name && p.b != name);
        self.bodies.insert(name, c);
        Ok(())
    }
    fn retain_pairs(&mut self) {
        self.previous
            .retain(|p| self.bodies.contains_key(&p.a) && self.bodies.contains_key(&p.b));
    }
    fn rule(&mut self, op: &str, args: &[&str]) -> Result<()> {
        let [a, b, tail @ ..] = args else {
            bail!("missing collision groups")
        };
        ensure!(
            valid(a) && valid(b) && self.rules.len() < 256,
            "invalid collision group or rule limit"
        );
        let mut tail = tail;
        let when = match op {
            "onCollisionStart" => When::Start,
            "onCollisionCont" => When::Cont,
            "onCollisionExit" => When::Exit,
            "onFaceCollision" => {
                let mut dirs = vec![];
                while let Some((token, rest)) = tail.split_first() {
                    let d = match *token {
                        "left" | "左" => [-1, 0],
                        "right" | "右" => [1, 0],
                        "up" | "上" => [0, -1],
                        "down" | "下" => [0, 1],
                        _ => break,
                    };
                    if !dirs.contains(&d) {
                        dirs.push(d)
                    }
                    tail = rest;
                }
                When::Face(dirs)
            }
            _ => bail!("unknown collision handler"),
        };
        self.rules.push(Rule {
            a: a.to_string(),
            b: b.to_string(),
            when,
            action: events::action(tail)?,
        });
        Ok(())
    }
}
struct Sample {
    center: [f32; 3],
    facing: Option<[i32; 2]>,
    planar: bool,
    query: Option<ShapeQuery>,
}
impl Sample {
    fn new(c: &Collider, center: [f32; 3], facing: Option<[i32; 2]>) -> Result<Self> {
        let mut position = center;
        let shape = match c.kind {
            // Rectangles are screen-space. Extrude through the depth axis so
            // decorative layer ordering does not separate their footprints.
            Kind::Rect([w, h], _) => {
                position[2] = 0.;
                Some(Shape::Cuboid {
                    half_extents: [w / 2., h / 2., 1e7].into(),
                })
            }
            Kind::Sphere(radius) => Some(Shape::Ball { radius }),
            Kind::Tile => None,
        };
        let query = shape
            .map(|s| ShapeQuery::new(&s, Pose::at(position.into())))
            .transpose()?;
        Ok(Self {
            center,
            query,
            facing,
            planar: matches!(c.kind, Kind::Rect(..)),
        })
    }
    fn contact(&self, b: &Self) -> Result<Option<[f32; 3]>> {
        match (&self.query, &b.query) {
            (None, None) => Ok((self.center == b.center).then_some([1., 1., 0.])),
            (Some(x), Some(y)) if x.intersects(y)? => {
                let (lo, hi) = x.bounds();
                let (lo2, hi2) = y.bounds();
                let mut dim = (hi.min(hi2) - lo.max(lo2)).to_array();
                if self.planar || b.planar {
                    dim[2] = 0.;
                }
                Ok(Some(dim))
            }
            _ => Ok(None),
        }
    }
}
impl Collisions {
    fn callbacks(
        &mut self,
        samples: &BTreeMap<String, Sample>,
        remaining: usize,
    ) -> Result<Vec<String>> {
        let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in samples.keys() {
            groups
                .entry(&self.bodies[name].group)
                .or_default()
                .push(name);
        }
        let mut queue = vec![];
        let prior: BTreeMap<_, _> = self
            .previous
            .iter()
            .map(|p| ((p.a.as_str(), p.b.as_str()), p.xyz))
            .collect();
        let mut current = BTreeMap::new();
        let mut budget = 0;
        for r in &self.rules {
            for &a in groups.get(r.a.as_str()).into_iter().flatten() {
                for &b in groups.get(r.b.as_str()).into_iter().flatten() {
                    if a == b || (r.a == r.b && a > b) {
                        continue;
                    }
                    budget += 1;
                    ensure!(budget <= 262144, "Light.vn collision check budget");
                    let (x, y) = (&samples[a], &samples[b]);
                    let mut line = format!("{} \"{a}\" \"{b}\"", r.action);
                    if let When::Face(dirs) = &r.when {
                        let Some(dir) = y.facing else { continue };
                        if x.query.is_some()
                            || y.query.is_some()
                            || (!dirs.is_empty() && !dirs.contains(&dir))
                            || dir == [0, 0]
                            || !(0..2).all(|i| x.center[i] == y.center[i] + dir[i] as f32)
                        {
                            continue;
                        }
                    } else {
                        let dim = x.contact(y)?;
                        let was = prior.contains_key(&(a, b));
                        let mut fields = [0.; 9];
                        fields[..3].copy_from_slice(&x.center);
                        fields[3..6].copy_from_slice(&y.center);
                        if let Some(size) = dim {
                            fields[6..].copy_from_slice(&size);
                            current.insert((a, b), fields);
                            ensure!(current.len() <= LIMIT, "Light.vn touching pair limit");
                        }
                        if !matches!(
                            (&r.when, was, dim.is_some()),
                            (When::Start, false, true)
                                | (When::Cont, true, true)
                                | (When::Exit, true, false)
                        ) {
                            continue;
                        }
                        for v in fields {
                            line.push_str(&format!(" {v}"))
                        }
                    }
                    ensure!(
                        queue.len() < remaining && line.len() <= 4096,
                        "Light.vn collision event limit"
                    );
                    queue.push(line);
                }
            }
        }
        self.previous = current
            .into_iter()
            .map(|((a, b), xyz)| Pair {
                a: a.into(),
                b: b.into(),
                xyz,
            })
            .collect();
        Ok(queue)
    }
}
impl Player {
    pub(super) fn collision_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<bool> {
        let mut number = |v: &str| -> Result<f32> {
            Ok(self.s.evaluate(h, self.id, self.dict.as_deref(), v)? as f32)
        };
        match (op, args) {
            ("runPhysics", [v]) => {
                self.s.collision.paused = match *v {
                    "false" | "0" => true,
                    "true" | "1" => false,
                    _ => bail!("invalid physics switch"),
                }
            }
            ("entryAllowance" | "intersectAllowance", [v]) => {
                let n = number(v)?;
                ensure!(finite(n) && n >= 0., "invalid entry allowance");
                self.s.collision.allowance = n;
            }
            ("collisionFilterObj", [name, v]) => {
                let n = number(v)?;
                ensure!(
                    valid(name) && finite(n) && n >= 0.,
                    "invalid collision filter"
                );
                self.s.collision.filter = Some((name.to_string(), n));
            }
            ("clearChildColliders", [name]) => {
                self.s
                    .collision
                    .bodies
                    .retain(|_, c| c.parent.as_deref() != Some(*name));
                self.s.collision.retain_pairs();
            }
            ("clearCollisionChecks", []) => {
                self.s.collision.rules.clear();
                self.s.collision.previous.clear();
            }
            ("removeCollisionChecks", [a, b]) => {
                let c = &mut self.s.collision;
                c.rules.retain(|r| r.a != *a || r.b != *b);
                c.previous
                    .retain(|p| c.bodies[&p.a].group != *a || c.bodies[&p.b].group != *b);
            }
            ("onCollisionStart" | "onCollisionCont" | "onCollisionExit" | "onFaceCollision", _) => {
                self.s.collision.rule(op, args)?
            }
            ("colliderRect" | "addColliderRect" | "addColliderSphere", [target, tail @ ..]) => {
                let attached = op != "colliderRect";
                let prevent = tail
                    .last()
                    .is_some_and(|v| matches!(*v, "preventEntry" | "侵入禁止" | "禁止进入"));
                let args = if prevent {
                    &tail[..tail.len() - 1]
                } else {
                    tail
                };
                ensure!(
                    args.len() >= 4 && !(prevent && op == "addColliderSphere"),
                    "invalid collider arguments"
                );
                let (prefix, values) = args.split_at(args.len() - 4);
                let mut name = if attached {
                    format!("{target}_collider")
                } else {
                    target.to_string()
                };
                let group = match prefix {
                    [] => name.clone(),
                    [g] => g.to_string(),
                    [n, g] if attached => {
                        name = n.to_string();
                        g.to_string()
                    }
                    _ => bail!("invalid collider prefix"),
                };
                let [x, y, u, v] = [
                    number(values[0])?,
                    number(values[1])?,
                    number(values[2])?,
                    number(values[3])?,
                ];
                let (z, kind) = if op == "addColliderSphere" {
                    (u * 100., Kind::Sphere(v))
                } else {
                    (0., Kind::Rect([u, v], prevent))
                };
                ensure!(
                    !attached || self.s.pictures.contains_key(*target),
                    "unknown collider parent {target}"
                );
                self.s.collision.insert(
                    name,
                    Collider {
                        group,
                        parent: attached.then(|| target.to_string()),
                        offset: [x, y, z],
                        kind,
                    },
                )?;
            }
            ("colliderTile", [name, rest @ ..]) => {
                let (group, x, y) = match rest {
                    [x, y] => (*name, x, y),
                    [g, x, y] => (*g, x, y),
                    _ => bail!("invalid colliderTile"),
                };
                let offset = [number(x)?, number(y)?, 0.];
                self.s.collision.insert(
                    name.to_string(),
                    Collider {
                        parent: None,
                        group: group.into(),
                        offset,
                        kind: Kind::Tile,
                    },
                )?;
            }
            ("addColliderTile", [target, rest @ ..]) => {
                ensure!(
                    rest.len() <= 1 && self.s.tiles.position(target).is_some(),
                    "invalid tile collider target"
                );
                self.s.collision.insert(
                    format!("{target}_collider"),
                    Collider {
                        parent: Some(target.to_string()),
                        group: rest.first().unwrap_or(target).to_string(),
                        offset: [0.; 3],
                        kind: Kind::Tile,
                    },
                )?;
            }
            ("addColliderTileLayer", [layer, g]) => {
                let l = self
                    .s
                    .tiles
                    .layer(layer)
                    .context("unknown collision tile layer")?;
                ensure!(
                    valid(g)
                        && g.len() + 22 <= 256
                        && l.size[0] > 0
                        && self.s.collision.bodies.len()
                            + l.data.iter().filter(|v| **v != 0).count()
                            <= LIMIT,
                    "invalid collision tile layer or limit"
                );
                for (i, _) in l.data.iter().enumerate().filter(|(_, v)| **v != 0) {
                    let x = i as u32 % l.size[0];
                    let y = i as u32 / l.size[0];
                    self.s.collision.insert(
                        format!("{g}_{x}_{y}"),
                        Collider {
                            group: g.to_string(),
                            parent: None,
                            offset: [x as f32, y as f32, 0.],
                            kind: Kind::Tile,
                        },
                    )?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub(super) fn collision_step(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let c = &mut self.s.collision;
        if c.paused || c.bodies.is_empty() {
            return Ok(());
        }
        c.bodies.retain(|_, b| {
            b.parent.as_ref().is_none_or(|p| match b.kind {
                Kind::Tile => self.s.tiles.position(p).is_some(),
                _ => self.s.pictures.contains_key(p),
            })
        });
        c.retain_pairs();
        let mut samples = BTreeMap::new();
        let origin = if let Some((name, d)) = &c.filter {
            let id = self
                .s
                .pictures
                .get(name)
                .context("unknown collision filter object")?
                .id;
            Some((objects::transform(h, self.id, id, None)?, *d as f64))
        } else {
            None
        };
        let mut solids = vec![];
        for (name, b) in &c.bodies {
            let mut center = b.offset;
            let mut facing = None;
            if matches!(b.kind, Kind::Tile) {
                if let Some(p) = &b.parent {
                    let [x, y] = self
                        .s
                        .tiles
                        .position(p)
                        .context("missing walk area object")?;
                    center = [x as f32, y as f32, 0.];
                    facing = self.s.tiles.facing(p);
                }
            } else {
                let base = if let Some(p) = &b.parent {
                    let base = objects::transform(h, self.id, self.s.pictures[p].id, None)?;
                    for i in 0..3 {
                        center[i] += base[i] as f32;
                    }
                    base
                } else {
                    center.map(f64::from)
                };
                if let Some((o, d)) = origin
                    && (o[0] - base[0]).hypot(o[1] - base[1]) > d
                {
                    continue;
                }
            }
            if matches!(b.kind, Kind::Rect(_, true)) {
                solids.push(name.as_str());
            }
            samples.insert(name.clone(), Sample::new(b, center, facing)?);
        }
        let mut corrections: BTreeMap<u32, [f32; 4]> = BTreeMap::new();
        ensure!(solids.len() <= 512, "Light.vn solid pair budget");
        for (i, a) in solids.iter().enumerate() {
            for b in &solids[i + 1..] {
                let (mut a, mut b) = (*a, *b);
                if c.bodies[a].parent.is_none() {
                    std::mem::swap(&mut a, &mut b);
                }
                let Some(p) = &c.bodies[a].parent else {
                    continue;
                };
                if c.bodies[b].parent.as_ref() == Some(p) {
                    continue;
                }
                let q = samples[a].query.as_ref().context("missing rectangle")?;
                let other = samples[b].query.as_ref().context("missing rectangle")?;
                if let Some((normal, depth)) = q.separation(other)?
                    && depth > c.allowance
                {
                    let id = self.s.pictures[p].id;
                    let rect = match corrections.entry(id) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e) => {
                            let l = objects::read(h, self.id, id)?;
                            ensure!(l.parent.is_none(), "cannot separate nested collider parent");
                            e.insert(l.rect)
                        }
                    };
                    let delta = normal * (depth - c.allowance);
                    rect[0] += delta.x;
                    rect[1] += delta.y;
                }
            }
        }
        let queue = c.callbacks(&samples, 512usize.saturating_sub(self.s.events.queue.len()))?;
        if !corrections.is_empty() {
            let cmds = corrections
                .into_iter()
                .map(|(id, rect)| json!({"op":"set_rect","id":id,"rect":rect}))
                .collect::<Vec<_>>();
            self.publish(h, json!(cmds))?;
        }
        self.s.events.queue.extend(queue);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scene(kinds: [Kind; 2]) -> Result<(Collisions, BTreeMap<String, Sample>)> {
        let mut c = Collisions::default();
        let mut samples = BTreeMap::new();
        for (i, k) in kinds.into_iter().enumerate() {
            let name = ["target", "viewer"][i];
            let center = [i as f32, 0., 0.];
            let b = Collider {
                group: name.into(),
                parent: None,
                offset: center,
                kind: k,
            };
            samples.insert(name.into(), Sample::new(&b, center, Some([-1, 0]))?);
            c.insert(name.into(), b)?;
        }
        Ok((c, samples))
    }
    #[test]
    fn group_order_enter_stay_exit_survives_restore() -> Result<()> {
        let (mut c, mut samples) = scene([Kind::Rect([4., 4.], false), Kind::Sphere(1.)])?;
        for (name, cmd) in [
            ("onCollisionStart", "enter"),
            ("onCollisionCont", "stay"),
            ("onCollisionExit", "exit"),
        ] {
            c.rule(name, &["viewer", "target", cmd])?;
        }
        assert!(c.callbacks(&samples, 0).is_err());
        assert!(c.previous.is_empty());
        assert_eq!(
            c.callbacks(&samples, 5)?,
            vec!["enter \"viewer\" \"target\" 1 0 0 0 0 0 2 2 0"]
        );
        let mut c: Collisions = serde_json::from_slice(&serde_json::to_vec(&c)?)?;
        c.validate()?;
        assert!(c.callbacks(&samples, 5)?[0].starts_with("stay "));
        samples.insert(
            "viewer".into(),
            Sample::new(&c.bodies["viewer"], [10., 0., 0.], None)?,
        );
        assert_eq!(
            c.callbacks(&samples, 5)?,
            vec!["exit \"viewer\" \"target\" 10 0 0 0 0 0 0 0 0"]
        );
        assert!(c.callbacks(&samples, 5)?.is_empty());
        Ok(())
    }
    #[test]
    fn tile_facing_is_ordered_and_uses_viewer_direction() -> Result<()> {
        let (mut c, mut samples) = scene([Kind::Tile, Kind::Tile])?;
        c.rule(
            "onFaceCollision",
            &["target", "viewer", "左", "script", "test.txt"],
        )?;
        assert_eq!(
            c.callbacks(&samples, 1)?,
            vec!["script test.txt \"target\" \"viewer\""]
        );
        samples.get_mut("viewer").unwrap().facing = Some([1, 0]);
        assert!(c.callbacks(&samples, 1)?.is_empty());
        Ok(())
    }
    #[test]
    fn spheres_use_depth_and_invalid_sizes_fail() -> Result<()> {
        let (c, samples) = scene([Kind::Sphere(1.), Kind::Sphere(1.)])?;
        let z = Sample::new(&c.bodies["viewer"], [0., 0., 10.], None)?;
        assert!(samples["target"].contact(&z)?.is_none());
        assert!(scene([Kind::Sphere(0.), Kind::Tile]).is_err());
        Ok(())
    }
}
