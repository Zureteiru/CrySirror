// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_scene::layer::Easing;

#[derive(Serialize, Deserialize)]
struct Track {
    start: u64,
    duration: u32,
    from: i32,
    to: i32,
    curve: Easing,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Sprite {
    asset: String,
    original: [i32; 2],
    source: [i32; 4],
    blend: i32,
    tint: [u8; 3],
    // Native scalar channels x, y, width, height, alpha, rx, ry, rz, layer.
    pose: [i32; 9],
    tracks: BTreeMap<usize, Track>,
    gray: bool,
    negative: bool,
    pivot: [i32; 2],
}
fn check(k: usize, n: i32) -> Result<()> {
    ensure!(
        match k {
            0 | 1 => (-32768..=32767).contains(&n),
            2 | 3 => (1..=32767).contains(&n),
            4 => (0..=255).contains(&n),
            5..=7 => true,
            8 => (-9999..=9999).contains(&n),
            _ => false,
        },
        "invalid sprite channel {k}: {n}"
    );
    Ok(())
}
impl Sprite {
    pub fn probe(&self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        ensure!(
            h.image_size(id, &self.asset)? == self.original.map(|v| v as u32),
            "saved image dimensions changed"
        );
        Ok(())
    }
    pub fn moving(&self) -> bool {
        !self.tracks.is_empty()
    }
    pub fn validate(&self) -> Result<()> {
        VfsPath::new(Mount::Asset, &self.asset)?;
        let [x, y, w, h] = self.source;
        ensure!(
            x >= 0
                && y >= 0
                && w > 0
                && h > 0
                && x.checked_add(w).is_some_and(|x| x <= self.original[0])
                && y.checked_add(h).is_some_and(|y| y <= self.original[1])
                && (0..=4).contains(&self.blend),
            "invalid sprite source or blend"
        );
        for (k, &v) in self.pose.iter().enumerate() {
            check(k, v)?
        }
        for (&k, t) in &self.tracks {
            check(k, t.from)?;
            check(k, t.to)?;
            ensure!(
                t.duration > 0
                    && matches!(
                        t.curve,
                        Easing::Linear | Easing::EaseIn | Easing::EaseOut | Easing::Smooth
                    ),
                "invalid track"
            )
        }
        Ok(())
    }
    fn rect(&self) -> [i32; 4] {
        [self.pose[0], self.pose[1], self.pose[2], self.pose[3]]
    }
    pub fn draw(&self, id: u32) -> Value {
        let mut op = ui::layer(
            id + 1,
            self.rect(),
            json!({"kind":"image","asset":self.asset}),
        );
        let l = &mut op["layer"];
        let [x, y, w, h] = self.source;
        if self.source != [0, 0, self.original[0], self.original[1]] {
            let [iw, ih] = self.original.map(|n| n as f32);
            l["uv"] = json!([
                x as f32 / iw,
                y as f32 / ih,
                (x + w) as f32 / iw,
                (y + h) as f32 / ih
            ]);
        }
        l["blend"] =
            json!(["normal", "add", "subtract", "multiply", "screen"][self.blend as usize]);
        l["paint"]["tint"] = json!([self.tint[0], self.tint[1], self.tint[2], 255]);
        l["opacity"] = json!(self.pose[4]);
        l["order"] = json!([self.pose[8], id]);
        let rad = |i: usize| (self.pose[i] as f32).to_radians();
        if self.pose[5..8] != [0; 3] {
            l["transform"] = json!({"rotate_x":rad(5),"rotate_y":rad(6),"rotate":rad(7),"pivot_x":self.pivot[0],"pivot_y":self.pivot[1]});
        }
        if self.gray || self.negative {
            l["filter"] = json!({"mono":u8::from(self.gray),"invert":u8::from(self.negative)})
        }
        op
    }
}
impl Player {
    pub fn animate(&mut self, now: u64) {
        for (&id, s) in &mut self.state.sprites {
            if s.tracks.is_empty() {
                continue;
            }
            let prev = s.pose;
            s.tracks.retain(|&k, t| {
                let elapsed = now.saturating_sub(t.start);
                if elapsed >= u64::from(t.duration) {
                    s.pose[k] = t.to;
                    return false;
                }
                let f = t.curve.apply_f64(elapsed as f64 / f64::from(t.duration));
                s.pose[k] =
                    (f64::from(t.from) + (f64::from(t.to) - f64::from(t.from)) * f).round() as i32;
                true
            });

            if s.pose != prev {
                self.ops.push(s.draw(id))
            }
        }
    }
    pub fn sprite(&mut self, h: &mut dyn HostServices, cmd: &str, a: &[String]) -> Result<()> {
        let num = |i: usize| {
            self.state
                .flow
                .eval(a.get(i).context("missing sprite argument")?)
        };
        let id = u32::try_from(num(0)?)?;
        ensure!(id < 8192, "sprite id limit");
        if matches!(cmd, "sp" | "sp_cut") {
            let cut = cmd == "sp_cut";
            ensure!(
                if cut {
                    a.len() == 8
                } else {
                    matches!(a.len(), 2 | 4 | 5)
                },
                "invalid {cmd} argument count"
            );
            let asset = self.state.flow.value(&a[1])?;
            if asset.is_empty() {
                if self.state.sprites.remove(&id).is_some() {
                    self.ops.push(json!({"op":"remove","id":id+1}));
                }
                return Ok(());
            }
            let asset = self.path(h, asset)?.relative().to_owned();
            let [w, height] = h.image_size(self.id, &asset)?;
            let (x, y) = if a.len() > 2 {
                (num(2)?, num(3)?)
            } else {
                (0, 0)
            };
            let alpha = if a.len() == 5 { num(4)? } else { 255 };
            let original = [w.try_into()?, height.try_into()?];
            let source = if cut {
                [num(4)?, num(5)?, num(6)?, num(7)?]
            } else {
                [0, 0, original[0], original[1]]
            };
            let s = Sprite {
                source,
                blend: 0,
                tint: [255; 3],
                asset,
                original,
                pose: [x, y, source[2], source[3], alpha, 0, 0, 0, id as i32 + 1],
                tracks: BTreeMap::new(),
                gray: false,
                negative: false,
                pivot: [0, 0],
            };
            s.validate()?;
            self.ops.push(s.draw(id));
            self.state.sprites.insert(id, s);
            return Ok(());
        }
        if cmd == "sp_exist" {
            return self.state.flow.assign(
                a.get(1).context("sp_exist output")?,
                u8::from(self.state.sprites.contains_key(&id)).to_string(),
            );
        }
        let s = self
            .state
            .sprites
            .get_mut(&id)
            .with_context(|| format!("undefined sprite {id}"))?;
        let query: &[i32] = match cmd {
            "sp_gxy" => &s.pose[..2],
            "sp_gwh" => &s.pose[2..4],
            "sp_ga" => &s.pose[4..5],
            "sp_grz" => &s.pose[7..8],
            "sp_gl" => &s.pose[8..],
            "sp_gowh" => &s.original,
            "sp_gixy" => &s.source[..2],
            "sp_giwh" => &s.source[2..],
            "sp_gb" => std::slice::from_ref(&s.blend),
            _ => &[],
        };
        if !query.is_empty() {
            ensure!(a.len() == query.len() + 1, "{cmd} output count");
            for (key, v) in a[1..].iter().zip(query) {
                self.state.flow.assign(key, v.to_string())?
            }
            return Ok(());
        }
        match cmd {
            "sp_b" => {
                let b = num(1)?;
                ensure!((0..=4).contains(&b), "unknown sprite blend {b}");
                s.blend = b
            }
            "sp_color" => {
                s.tint = [
                    num(1)?.try_into()?,
                    num(2)?.try_into()?,
                    num(3)?.try_into()?,
                ]
            }
            "sp_gray" => s.gray = num(1)? != 0,
            "sp_neg" => s.negative = num(1)? != 0,
            "sp_cxy" => s.pivot = [num(1)?, num(2)?],
            _ => {
                let prop = cmd.strip_prefix("sp_").context("invalid sprite command")?;
                let animated = prop != "a" && prop.starts_with('a');
                let channels: &[usize] = match if animated { &prop[1..] } else { prop } {
                    "x" => &[0],
                    "y" => &[1],
                    "xy" => &[0, 1],
                    "xya" => &[0, 1, 4],
                    "w" => &[2],
                    "h" => &[3],
                    "wh" => &[2, 3],
                    "a" => &[4],
                    "rx" => &[5],
                    "ry" => &[6],
                    "rz" => &[7],
                    "rxyz" => &[5, 6, 7],
                    "l" => &[8],
                    _ => bail!("unsupported Whale command {cmd}"),
                };
                let base = channels.len() + 1;
                ensure!(
                    if animated {
                        (base + 1..=base + 3).contains(&a.len())
                    } else {
                        a.len() == base
                    },
                    "invalid {cmd} operands"
                );
                let duration = if animated {
                    u32::try_from(num(base)?)?
                } else {
                    0
                };
                let curve = match if a.len() > base + 1 {
                    num(base + 1)?
                } else {
                    0
                } {
                    0 => Easing::Linear,
                    1 => Easing::EaseIn,
                    2 => Easing::EaseOut,
                    3 => Easing::Smooth,
                    _ => bail!("unknown {cmd} easing"),
                };
                let delay = if a.len() > base + 2 {
                    u64::try_from(num(base + 2)?)?
                } else {
                    0
                };
                ensure!(delay == 0 || duration != 0, "delayed zero-duration track");
                for (i, &k) in channels.iter().enumerate() {
                    let to = num(i + 1)?;
                    check(k, to)?;
                    if duration == 0 {
                        s.tracks.remove(&k);
                        s.pose[k] = to
                    } else {
                        s.tracks.insert(
                            k,
                            Track {
                                start: self.state.clock.saturating_add(delay),
                                duration,
                                from: s.pose[k],
                                to,
                                curve,
                            },
                        );
                    }
                }
            }
        }
        self.ops.push(s.draw(id));
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Menu {
    rects: BTreeMap<i32, [i32; 4]>,
    pub focus: Option<i32>,
    last: Option<[i32; 2]>,
}
impl Menu {
    pub fn handle(&mut self, input: InputFrame) -> Option<i32> {
        let key = input.buttons_pressed;
        if key & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            return Some(-1);
        }
        let pos = [input.pointer_x, input.pointer_y];
        if self.last != Some(pos) || key & buttons::MOUSE_LEFT != 0 {
            self.last = Some(pos);
            let hit = self
                .rects
                .iter()
                .rev()
                .find(|(_, r)| {
                    (r[0]..r[0].saturating_add(r[2])).contains(&pos[0])
                        && (r[1]..r[1].saturating_add(r[3])).contains(&pos[1])
                })
                .map(|(&id, _)| id);
            if hit.is_some() || key & buttons::MOUSE_LEFT != 0 {
                self.focus = hit
            }
            if key & buttons::MOUSE_LEFT != 0 {
                return hit;
            }
        }
        let ids: Vec<_> = self.rects.keys().copied().collect();
        if ids.is_empty() {
            return (key & (buttons::ENTER | buttons::SPACE) != 0).then_some(0);
        }
        let mut idx = ids.iter().position(|&i| Some(i) == self.focus).unwrap_or(0);
        if key & (buttons::UP | buttons::LEFT) != 0 {
            idx = (idx + ids.len() - 1) % ids.len()
        }
        if key & (buttons::DOWN | buttons::RIGHT) != 0 {
            idx = (idx + 1) % ids.len()
        }
        self.focus = Some(ids[idx]);
        if key & (buttons::ENTER | buttons::SPACE) != 0 {
            self.focus
        } else {
            None
        }
    }
}
impl Player {
    pub fn button(&mut self, cmd: &str, a: &[String]) -> Result<()> {
        let m = &mut self.state.menu;
        let f = &mut self.state.flow;
        let num = |i: usize| f.eval(a.get(i).context("missing button argument")?);
        match cmd {
            "clearbtn" => *m = Menu::default(),
            "getbtnnow" => f.assign(
                a.first().context("getBtnNow output")?,
                m.focus.unwrap_or(-1).to_string(),
            )?,
            "setbtnnow" => {
                let id = num(0)?;
                ensure!(m.rects.contains_key(&id), "unknown button");
                m.focus = Some(id)
            }
            "getbtn" => {
                let id = num(0)?;
                f.assign(
                    a.get(1).context("getBtn output")?,
                    i32::from(m.focus == Some(id)).to_string(),
                )?
            }
            "erasebtn" => {
                let id = num(0)?;
                m.rects.remove(&id);
                if m.focus == Some(id) {
                    m.focus = None
                }
            }
            "eventwait" => {
                self.state.wait = if a.is_empty() && m.rects.is_empty() {
                    Wait::Click
                } else {
                    Wait::Button(a.first().cloned())
                }
            }
            _ => {
                let (id, rect) = if cmd == "setbtnrect" {
                    (num(0)?, [num(1)?, num(2)?, num(3)?, num(4)?])
                } else {
                    let sprite = self
                        .state
                        .sprites
                        .get(&u32::try_from(num(0)?)?)
                        .context("missing button sprite")?;
                    (num(1)?, sprite.rect())
                };
                ensure!(
                    id >= 0
                        && rect[2] > 0
                        && rect[3] > 0
                        && (m.rects.len() < 4096 || m.rects.contains_key(&id)),
                    "invalid button"
                );
                m.rects.insert(id, rect);
                m.focus.get_or_insert(id);
            }
        }
        Ok(())
    }
}
