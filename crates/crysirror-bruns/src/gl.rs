// SPDX-License-Identifier: MPL-2.0
//! 52OKZ100 GL command lists. Picture numbers are global and identify their
//! owner even before commit. Retained drawing uses shared Layer operations.
use super::*;
use serde_json::Value as Json;
use vm::Value;

const MAX_LAYERS: usize = 128;
const MAX_DRAWS: usize = 256;
#[derive(Debug, Serialize, Deserialize)]
struct Picture {
    owner: i32,
    asset: String,
    size: [u32; 2],
    stream: Option<Stream>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Draw {
    cursor: Option<Cursor>,
    asset: String,
    rect: [i32; 4],
    size: [u32; 2],
    uv: Option<[f32; 4]>,
    color: [u8; 4],
}
impl Picture {
    fn draw(&self) -> Draw {
        Draw {
            cursor: None,
            asset: self.asset.clone(),
            rect: [0, 0, self.size[0] as i32, self.size[1] as i32],
            size: self.size,
            uv: None,
            color: [255; 4],
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Surface {
    clear: [u8; 4],
    draws: Vec<Draw>,
    mask: Option<String>,
    mask_enabled: bool,
    blend: i32,
    visible: bool,
    alpha: u8,
    pos: [i32; 2],
}
impl Default for Surface {
    fn default() -> Self {
        Self {
            clear: [0; 4],
            draws: vec![],
            mask: None,
            mask_enabled: false,
            blend: 0,
            visible: true,
            alpha: 255,
            pos: [0; 2],
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
struct Layer {
    id: u32,
    mode: i32,
    size: [u32; 2],
    order: i32,
    current: Surface,
    pending: Surface,
    linked: Option<i32>,
    live: usize,
}
impl Layer {
    fn withdraw(&mut self, out: &mut Vec<Json>) {
        for offset in (0..self.live).rev() {
            out.push(json!({"op":"remove","id":self.id+offset as u32}));
        }
        self.live = 0;
    }
    fn publish(&mut self, out: &mut Vec<Json>) -> Result<()> {
        let target = 1 + self.current.draws.len();
        for offset in (target..self.live).rev() {
            out.push(json!({"op":"remove","id":self.id+offset as u32}));
        }
        let s = &self.current;
        let [x, y] = s.pos;
        let [w, h] = self.size;
        let base = self.id;
        let order = [50, self.order];
        out.push(
            json!({"op":"put","layer":{"id":base,"rect":[x,y,w as i64,h as i64],"order":order,
            "visible":s.visible,"opacity":s.alpha,"paint":{"kind":"solid","color":s.clear}}}),
        );
        let mask = s
            .mask
            .as_ref()
            .filter(|_| s.mask_enabled)
            .map(|asset| json!({"asset":asset}));
        let blend = match s.blend {
            0 => "normal",
            1 => "add",
            2 => "subtract",
            3 => "multiply",
            4 => "screen",
            n => bail!("unsupported Bruns GL composition {n}"),
        };
        for (i, d) in s.draws.iter().enumerate() {
            let [r, g, b, a] = d.color;
            out.push(
                json!({"op":"put","layer":{"id":base+1+i as u32,"parent":base,
                "rect":d.rect,"order":order,"uv":d.uv,"blend":blend,"opacity":a,
                "filter":{"mask":mask,"multiply":[r as f32/255.,g as f32/255.,b as f32/255.]},
                "paint":{"kind":"image","asset":d.asset}}}),
            );
        }
        self.live = target;
        Ok(())
    }
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub(crate) struct Graphics {
    layers: BTreeMap<i32, Layer>,
    pictures: BTreeMap<i32, Picture>,
    waiting: Option<(u64, i32, Vec<i32>)>,
}
fn valid_path(p: &str) -> bool {
    p.len() <= 4096 && VfsPath::new(Mount::Asset, p).is_ok()
}
fn base_id(slot: usize) -> u32 {
    2000 + slot as u32 * (1 + MAX_DRAWS as u32)
}
fn valid_size(size: [u32; 2]) -> bool {
    size.iter().all(|n| (1..=65536).contains(n))
}
impl Graphics {
    pub fn modify_source(&self, kind: i32, index: i32) -> Result<Option<(i32, [u32; 2], Vec<u8>)>> {
        let Some(key) = self.resolve(kind, index) else {
            return Ok(None);
        };
        let source = &self.layers[&key];
        if source.mode != 2 {
            return Ok(None);
        }
        let mut l = Layer {
            id: source.id,
            mode: 2,
            size: source.size,
            order: source.order,
            current: source.pending.clone(),
            pending: Default::default(),
            linked: None,
            live: 0,
        };
        l.current.visible = true;
        l.current.pos = [0; 2];
        let mut out = Vec::new();
        l.publish(&mut out)?;
        Ok(Some((key, l.size, serde_json::to_vec(&out)?)))
    }
    pub fn replace_vram(&mut self, key: i32, path: String) -> Result<()> {
        let l = self.layers.get_mut(&key).context("missing Bruns VRAM")?;
        l.pending.clear = [0; 4];
        l.pending.draws = vec![Draw {
            cursor: None,
            asset: path,
            size: l.size,
            rect: [0, 0, l.size[0] as i32, l.size[1] as i32],
            uv: None,
            color: [255; 4],
        }];
        Ok(())
    }
    pub fn detached(&self, kind: i32, index: i32) -> Result<Option<([u32; 2], Vec<u8>)>> {
        let Some(key) = self.resolve(kind, index) else {
            return Ok(None);
        };
        let source = &self.layers[&key];
        let mut l = Layer {
            id: source.id,
            mode: source.mode,
            size: source.size,
            order: source.order,
            current: source.current.clone(),
            pending: Default::default(),
            linked: None,
            live: 0,
        };
        l.current.visible = true;
        l.current.pos = [0; 2];
        let mut out = Vec::new();
        l.publish(&mut out)?;
        Ok(Some((l.size, serde_json::to_vec(&out)?)))
    }
    pub fn valid(&self) -> bool {
        let mut ids = std::collections::BTreeSet::new();
        self.waiting.as_ref().is_none_or(|(_, m, keys)| {
            (1..=3).contains(m)
                && keys.len() <= MAX_LAYERS
                && keys.iter().all(|k| self.layers.contains_key(k))
        }) && self.layers.len() <= MAX_LAYERS
            && self.pictures.len() <= 1024
            && self.pictures.values().all(|p| {
                p.stream.as_ref().is_none_or(Stream::valid)
                    && valid_path(&p.asset)
                    && valid_size(p.size)
                    && self.layers.contains_key(&p.owner)
            })
            && self.layers.values().all(|l| {
                (1..=3).contains(&l.mode)
                    && ids.insert(l.id)
                    && valid_size(l.size)
                    && (0..MAX_LAYERS).any(|i| base_id(i) == l.id)
                    && (l.live == 0 || l.live == 1 + l.current.draws.len())
                    && l.linked.is_none_or(|k| self.layers.contains_key(&k))
                    && [&l.current, &l.pending].iter().all(|s| {
                        s.draws.len() <= MAX_DRAWS
                            && s.mask.as_deref().is_none_or(valid_path)
                            && s.draws.iter().all(|d| {
                                d.cursor.as_ref().is_none_or(|c| {
                                    self.pictures
                                        .get(&c.key)
                                        .and_then(|p| p.stream.as_ref())
                                        .is_some_and(|s| c.frame < s.frames.len())
                                }) && valid_path(&d.asset)
                                    && valid_size(d.size)
                                    && d.rect[2] > 0
                                    && d.rect[3] > 0
                            })
                    })
            })
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, id: ClientId, edge: u64) -> Result<bool> {
        self.animate(h, id)?;
        if let Some((until, mode, keys)) = &self.waiting {
            if h.now_ms() < *until
                && (*mode == 2
                    || edge & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) == 0)
            {
                return Ok(true);
            }
            let mut out = vec![];
            for k in keys {
                let l = self
                    .layers
                    .get_mut(k)
                    .context("invalid Bruns timed GL layer")?;
                out.push(json!({"op":"end_motion","id":l.id,"finish":false}));
                l.publish(&mut out)?;
            }
            visual::send(h, id, out)?;
            self.waiting = None;
        }
        Ok(false)
    }
    pub fn blocking(&self) -> bool {
        self.waiting.is_some()
    }
    pub fn withdraw(&mut self, out: &mut Vec<Json>) {
        for l in self.layers.values_mut() {
            l.withdraw(out);
        }
    }
    pub fn republish(&mut self, out: &mut Vec<Json>) -> Result<()> {
        for l in self.layers.values_mut().filter(|l| l.live > 0) {
            l.publish(out)?;
        }
        Ok(())
    }
    // RVA 0x3d7c0. Type 1 addresses a layer, type 2 maps a picture to its owner.
    fn resolve(&self, kind: i32, index: i32) -> Option<i32> {
        match kind {
            1 => self.layers.contains_key(&index).then_some(index),
            2 => self.pictures.get(&index).map(|p| p.owner),
            _ => None,
        }
    }
    fn edit(
        &mut self,
        key: i32,
        channel: i32,
        out: &mut Vec<Json>,
        change: impl Fn(&mut Surface),
    ) -> Result<()> {
        ensure!(
            (1..=3).contains(&channel),
            "invalid Bruns GL update channel {channel}"
        );
        let l = self
            .layers
            .get_mut(&key)
            .context("missing Bruns GL layer")?;
        if channel != 2 {
            change(&mut l.pending);
        }
        if channel != 1 {
            change(&mut l.current);
            l.publish(out)?;
        }
        Ok(())
    }
    fn execute(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        cfg: &Config,
        op: i32,
        args: &[Value],
        out: &mut Vec<Json>,
    ) -> Result<i32> {
        let required = arity(op, args)?;
        let v: Vec<_> = args.iter().take(required).map(Value::int).collect();
        if op == 1015 {
            self.withdraw(out);
            *self = Self::default();
            return Ok(0);
        }
        let first = v[0];
        let second = v.get(1).copied().unwrap_or_default();
        match op {
            1000 => {
                if first < 0 || self.layers.contains_key(&first) || !(1..=3).contains(&second) {
                    return Ok(-1);
                }
                let slot = (0..MAX_LAYERS)
                    .find(|n| self.layers.values().all(|l| l.id != base_id(*n)))
                    .context("Bruns GL layer limit")?;
                let size = std::array::from_fn(|i| {
                    if v[2 + i] <= 0 {
                        cfg.canvas[i]
                    } else {
                        v[2 + i] as u32
                    }
                });
                if !valid_size(size) {
                    return Ok(-1);
                }
                self.layers.insert(
                    first,
                    Layer {
                        id: base_id(slot),
                        mode: second,
                        size,
                        order: first,
                        current: Surface::default(),
                        pending: Surface::default(),
                        linked: None,
                        live: 0,
                    },
                );
            }
            1006 | 1007 | 1013 => {
                let offset = usize::from(op != 1007);
                let [kind, idx, fx, ms, mode] = std::array::from_fn(|i| v[i + offset]);
                let duration = planes::timing(ms, mode)?;
                let keys = if op != 1006 && kind == 1 && idx == -1 {
                    self.layers.keys().copied().collect::<Vec<_>>()
                } else if let Some(k) = self.resolve(kind, idx) {
                    vec![k]
                } else {
                    return Ok(-1);
                };
                for &k in &keys {
                    let l = self.layers.get_mut(&k).unwrap();
                    let old = l.current.pos;
                    match op {
                        1006 => {
                            let mask = v[7];
                            let mut target = if first == 2 {
                                l.current.clone()
                            } else {
                                l.pending.clone()
                            };
                            if mask & 1 != 0 {
                                target.visible = v[8] != 0;
                            }
                            if mask & 2 != 0 {
                                target.pos = [v[9], v[10]];
                            }
                            if mask & 4 != 0 {
                                ensure!(v[11] > 0 && v[12] > 0, "invalid Bruns GL extent");
                                for d in &mut target.draws {
                                    d.rect[2..].copy_from_slice(&v[11..13]);
                                }
                            }
                            if mask & 24 != 0 {
                                for d in &mut target.draws {
                                    let mut crop = d.uv.map_or(
                                        [0, 0, d.size[0] as i32, d.size[1] as i32],
                                        |[x, y, r, b]| {
                                            let [w, h] = d.size.map(|n| n as f32);
                                            [
                                                (x * w).round() as i32,
                                                (y * h).round() as i32,
                                                ((r - x) * w).round() as i32,
                                                ((b - y) * h).round() as i32,
                                            ]
                                        },
                                    );
                                    if mask & 8 != 0 {
                                        crop[..2].copy_from_slice(&v[13..15]);
                                    }
                                    if mask & 16 != 0 {
                                        crop[2..].copy_from_slice(&v[15..17]);
                                    }
                                    d.uv = visual::Picture::uv(crop, d.size)?;
                                }
                            }
                            if mask & 64 != 0 {
                                target.mask_enabled = v[18] != 0;
                            }
                            if mask & 2048 != 0 {
                                target.alpha = v[30].clamp(0, 255) as u8;
                            }
                            if first != 2 {
                                l.pending = target.clone();
                            }
                            if first != 1 {
                                l.current = target;
                                l.publish(out)?;
                                if duration > 0 && fx != 0 {
                                    for (i, prop) in ["x", "y"].iter().enumerate() {
                                        out.push(json!({"op":"begin_motion","id":l.id,"track":{"property":prop,"duration":duration,"from":old[i],"to":l.current.pos[i]}}));
                                    }
                                }
                            }
                        }
                        1007 => {
                            l.current = l.pending.clone();
                            l.publish(out)?;
                            if fx != 0 && duration > 0 {
                                out.push(json!({"op":"begin_motion","id":l.id,"track":{"property":"opacity","duration":duration,"from":0,"to":l.current.alpha}}));
                            }
                        }
                        _ => {
                            if duration > 0 {
                                ensure!(fx == 101, "unsupported Bruns GL effect {fx}");
                                if l.live == 0 {
                                    l.publish(out)?;
                                }
                                visual::special(
                                    out,
                                    l.id,
                                    cfg.canvas,
                                    fx,
                                    duration,
                                    [v[7], v[8], v[9]],
                                )?;
                            } else if l.live != 0 {
                                out.push(json!({"op":"end_motion","id":l.id,"finish":false}));
                                l.publish(out)?;
                            }
                        }
                    }
                }
                if duration != 0 && mode != 0 && (op != 1006 || first != 1) {
                    self.waiting = Some((h.now_ms().saturating_add(duration), mode, keys));
                }
            }
            1008 => {
                if !self.layers.contains_key(&first)
                    || second < 0
                    || self.pictures.contains_key(&second)
                    || v[3] != 1
                    || !(1..=2).contains(&v[4])
                {
                    return Ok(-1);
                }
                ensure!(self.pictures.len() < 1024, "Bruns GL picture limit");
                let asset =
                    planes::image(cfg, &args[2], if v[4] == 1 { "image" } else { "cellimage" })?;
                let size = h.image_size(id, &asset)?;
                ensure!(valid_size(size), "invalid Bruns GL picture dimensions");
                self.pictures.insert(
                    second,
                    Picture {
                        owner: first,
                        asset,
                        size,
                        stream: None,
                    },
                );
            }
            1009 => {
                if !self.pictures.contains_key(&first) {
                    return Ok(-1);
                }
                self.unlink(first);
            }
            1010 | 1011 => {
                let Some(p) = self.pictures.get(&second) else {
                    return Ok(-1);
                };
                let Some(stream) = &p.stream else {
                    return Ok(-1);
                };
                if op == 1010 && !(0..=3).contains(&v[2]) {
                    return Ok(-1);
                }
                let key = p.owner;
                let mut initial = p.draw();
                initial.sample_frame(&stream.frames[0], p.size)?;
                let layer = &self.layers[&key];
                for s in [&layer.pending, &layer.current] {
                    ensure!(
                        s.draws.len() < MAX_DRAWS
                            || s.draws
                                .iter()
                                .any(|d| d.cursor.as_ref().is_some_and(|c| c.key == second)),
                        "Bruns stream draw limit"
                    );
                }
                let now = h.now_ms();
                self.edit(key, first, out, |s| {
                    let index = s
                        .draws
                        .iter()
                        .position(|d| d.cursor.as_ref().is_some_and(|c| c.key == second));
                    let mut d = index
                        .map(|i| s.draws.remove(i))
                        .unwrap_or_else(|| initial.clone());
                    let mut c = d.cursor.take().unwrap_or(Cursor {
                        key: second,
                        frame: 0,
                        elapsed: 0,
                        repeat: false,
                        last: None,
                    });
                    if op == 1011 {
                        c.repeat = v[2] != 0;
                    } else {
                        if v[2] >= 2 {
                            d = initial.clone();
                            c.frame = 0;
                            c.elapsed = 0;
                        }
                        c.last = (v[2] & 1 != 0).then_some(now);
                    }
                    d.cursor = Some(c);
                    s.draws.insert(index.unwrap_or(s.draws.len()), d);
                })?;
            }
            1002..=1004 | 1016 => {
                let keys = if op == 1016 && second == 1 && v[2] == -1 {
                    self.layers.keys().copied().collect::<Vec<_>>()
                } else if let Some(k) = self.resolve(second, v[2]) {
                    vec![k]
                } else {
                    return Ok(-1);
                };
                for key in keys {
                    match op {
                        1002 => self.edit(key, first, out, |s| s.blend = v[3])?,
                        1003 => self.edit(key, first, out, |s| s.mask_enabled = v[3] != 0)?,
                        1004 => {
                            let Some(p) = self.pictures.get(&v[3]).filter(|p| p.owner == key)
                            else {
                                return Ok(-1);
                            };
                            let asset = p.asset.clone();
                            self.edit(key, first, out, |s| {
                                s.mask = Some(asset.clone());
                                s.mask_enabled = v[4] != 0;
                            })?;
                        }
                        _ => self.edit(key, first, out, |s| s.visible = v[3] != 0)?,
                    }
                }
            }
            1031 => {
                let Some(p) = self.pictures.get(&first) else {
                    return Ok(-1);
                };
                let l = self.layers.get_mut(&p.owner).unwrap();
                if l.mode != 2 {
                    return Ok(-1);
                }
                ensure!(
                    l.pending.draws.len() < MAX_DRAWS,
                    "Bruns VRAM operation limit"
                );
                let mut draw = p.draw();
                let crop = [v[1], v[2], v[3], v[4]];
                draw.uv = visual::Picture::uv(crop, p.size)?;
                draw.rect = [v[5], v[6], v[7], v[8]];
                ensure!(
                    draw.rect[2] > 0 && draw.rect[3] > 0,
                    "invalid Bruns VRAM destination"
                );
                draw.color = [v[11], v[12], v[13], v[14]].map(|n| n.clamp(0, 255) as u8);
                l.pending.draws.push(draw);
            }
            _ => {
                let Some(key) = self.resolve(first, second) else {
                    return Ok(-1);
                };
                let source = if matches!(op, 1021 | 1033) {
                    let Some(src) = self.resolve(v[2], v[3]) else {
                        return Ok(-1);
                    };
                    if key == src {
                        return Ok(-1);
                    }
                    Some((src, self.layers[&src].current.clone()))
                } else {
                    None
                };
                let l = self.layers.get_mut(&key).unwrap();
                match op {
                    1001 => {
                        l.current = l.pending.clone();
                        l.publish(out)?;
                        let copy = l.current.clone();
                        for child in self.layers.values_mut().filter(|l| l.linked == Some(key)) {
                            child.current = copy.clone();
                            child.publish(out)?;
                        }
                    }
                    1012 => {
                        l.order = v[2];
                        if l.live != 0 {
                            l.publish(out)?;
                        }
                    }
                    1014 => {
                        l.pending.draws.clear();
                        l.current.draws.clear();
                        l.pending.mask = None;
                        l.current.mask = None;
                        l.withdraw(out);
                        self.pictures.retain(|_, p| p.owner != key);
                        self.detach_released();
                    }
                    1020 => {
                        let Some(p) = self.pictures.get(&v[2]).filter(|p| p.owner == key) else {
                            return Ok(-1);
                        };
                        let mut d = p.draw();
                        if let Some(s) = &p.stream {
                            d.sample_frame(&s.frames[0], p.size)?;
                            d.cursor = Some(Cursor {
                                key: v[2],
                                frame: 0,
                                elapsed: 0,
                                repeat: false,
                                last: None,
                            });
                        }
                        l.pending.draws = vec![d];
                    }
                    1021 | 1033 => {
                        if op == 1033 && l.mode != 2 {
                            return Ok(-1);
                        }
                        let (src, s) = source.unwrap();
                        l.pending = s;
                        if op == 1021 {
                            l.linked = Some(src);
                        }
                    }
                    1022 => {
                        l.linked = None;
                        if v[2] != 0 {
                            l.pending.draws.clear();
                        }
                    }
                    1030 => {
                        if l.mode != 2 {
                            return Ok(-1);
                        }
                        l.pending.clear = [v[2], v[3], v[4], v[5]].map(|n| n.clamp(0, 255) as u8);
                        l.pending.draws.clear();
                    }
                    _ => unreachable!(),
                }
            }
        }
        Ok(0)
    }
    pub fn apply(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        cfg: &Config,
        op: i32,
        args: &[Value],
    ) -> Result<i32> {
        let mut out = vec![];
        let result = self.execute(h, id, cfg, op, args, &mut out)?;
        visual::send(h, id, out)?;
        Ok(result)
    }
}

pub fn arity(op: i32, args: &[Value]) -> Result<usize> {
    let required = match op {
        1000 | 1002 | 1003 | 1016 | 1021 | 1033 => 4,
        1001 | 1014 => 2,
        1004 | 1008 => 5,
        1006 => 31,
        1007 | 1013 => 15,
        1009 => 1,
        1010..=1012 | 1020 | 1022 => 3,
        1015 => 0,
        1030 => 6,
        1031 => 16,
        _ => bail!("unimplemented Bruns GL operation {op}"),
    };
    ensure!(
        args.len() >= required,
        "Bruns GL {op} needs {required} arguments"
    );
    Ok(required)
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Frame {
    pub asset: String,
    pub crop: [i32; 4],
    pub end: u64,
}
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Stream {
    frames: Vec<Frame>,
    start: usize,
}
impl Stream {
    pub fn new(frames: Vec<Frame>, start: usize) -> Result<Self> {
        let stream = Self { frames, start };
        ensure!(stream.valid(), "invalid Bruns animation");
        Ok(stream)
    }
    fn valid(&self) -> bool {
        self.start < self.frames.len()
            && self.frames.len() <= 8192
            && self.frames[0].end > 0
            && self.frames.windows(2).all(|w| w[0].end < w[1].end)
            && self.frames.iter().all(|f| valid_path(&f.asset))
    }
    fn sample(&self, cursor: &mut Cursor, now: u64) -> usize {
        let Some(t) = cursor.last.replace(now) else {
            return cursor.frame;
        };
        cursor.elapsed = cursor.elapsed.saturating_add(now.saturating_sub(t));
        let length = self.frames.last().unwrap().end;
        if cursor.elapsed >= length {
            if cursor.repeat {
                let offset = if self.start == 0 {
                    0
                } else {
                    self.frames[self.start - 1].end
                };
                cursor.elapsed = offset + (cursor.elapsed - length) % (length - offset);
            } else {
                cursor.elapsed = length - 1;
                cursor.last = None;
            }
        }
        self.frames.partition_point(|f| f.end <= cursor.elapsed)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Cursor {
    key: i32,
    frame: usize,
    elapsed: u64,
    repeat: bool,
    last: Option<u64>,
}
impl Draw {
    fn sample_frame(&mut self, frame: &Frame, size: [u32; 2]) -> Result<()> {
        self.asset = frame.asset.clone();
        self.size = size;
        self.uv = visual::Picture::uv(frame.crop, size)?;
        if self.uv.is_some() {
            self.rect[2..].copy_from_slice(&frame.crop[2..]);
        } else {
            self.rect[2..].copy_from_slice(&size.map(|v| v as i32));
        }
        Ok(())
    }
}
impl Graphics {
    pub fn attach(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        owner: i32,
        key: i32,
        s: Stream,
    ) -> Result<()> {
        ensure!(
            self.pictures
                .values()
                .filter_map(|p| p.stream.as_ref())
                .map(|v| v.frames.len())
                .sum::<usize>()
                + s.frames.len()
                <= 32768,
            "Bruns stream frame limit"
        );
        let frame = &s.frames[0];
        let size = h.image_size(id, &frame.asset)?;
        ensure!(valid_size(size), "invalid Bruns stream image size");
        visual::Picture::uv(frame.crop, size)?;
        self.pictures.insert(
            key,
            Picture {
                owner,
                asset: frame.asset.clone(),
                size,
                stream: Some(s),
            },
        );
        Ok(())
    }
    fn unlink(&mut self, key: i32) {
        self.pictures.remove(&key);
        self.detach_released();
    }
    fn detach_released(&mut self) {
        for l in self.layers.values_mut() {
            for draw in l.current.draws.iter_mut().chain(&mut l.pending.draws) {
                if draw
                    .cursor
                    .as_ref()
                    .is_some_and(|c| !self.pictures.contains_key(&c.key))
                {
                    draw.cursor = None;
                }
            }
        }
    }
    pub fn playing(&self) -> bool {
        self.layers.values().any(|l| {
            l.current
                .draws
                .iter()
                .any(|d| d.cursor.as_ref().is_some_and(|c| c.last.is_some()))
        })
    }
    fn animate(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let now = h.now_ms();
        let mut out = vec![];
        for layer in self.layers.values_mut() {
            let mut changed = false;
            for d in &mut layer.current.draws {
                let Some(c) = &mut d.cursor else { continue };
                if c.last.is_none() {
                    continue;
                }
                let stream = self
                    .pictures
                    .get(&c.key)
                    .and_then(|p| p.stream.as_ref())
                    .context("missing Bruns stream")?;
                let next = stream.sample(c, now);
                if next == c.frame {
                    continue;
                }
                c.frame = next;
                let frame = &stream.frames[next];
                let size = if frame.asset == d.asset {
                    d.size
                } else {
                    h.image_size(id, &frame.asset)?
                };
                ensure!(valid_size(size), "invalid Bruns stream image dimensions");
                d.sample_frame(frame, size)?;
                changed = true;
            }
            if changed && layer.live > 0 {
                layer.publish(&mut out)?;
            }
        }
        visual::send(h, id, out)
    }
}

impl Player {
    pub fn open_stream(&mut self, h: &mut dyn HostServices, args: &[Value]) -> Result<()> {
        let owner = args[0].int();
        let key = args[1].int();
        let g = &self.state.services.gl;
        if !g.layers.contains_key(&owner)
            || key < 0
            || g.pictures.contains_key(&key)
            || !(1..=2).contains(&args[4].int())
        {
            self.state.reflag = -1;
            return Ok(());
        }
        ensure!(g.pictures.len() < 1024, "Bruns GL picture limit");
        let path = match &args[2] {
            Value::Text(name) => name.replace('\\', "/"),
            Value::Int(n) => self.state.config.settings.stream_path(*n)?,
        };
        let path = VfsPath::new(Mount::Asset, &path)?;
        let fs = h.storage(self.id)?;
        self.stream_load = Some(self.pool()?.spawn(move |cancel| {
            let input = fs.open_asset(&path)?;
            let bytes = crysirror_resource::io::read_all_checked(input.as_ref(), 2 << 20, &|| {
                cancel.check()
            })?;
            Ok((owner, key, a3::stream(&bytes)?))
        })?);
        Ok(())
    }
}
