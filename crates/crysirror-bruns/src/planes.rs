// SPDX-License-Identifier: MPL-2.0
//! Native cell slots, PLF / PLS part maps and the two screen faders.
//! Each part uses one image parent and an optional text child. Only allocated
//! slots own layer IDs. The shared scene samples every motion track.
use super::*;
use serde_json::Value as Json;
use vm::Value;

const LIMIT: usize = 512;

fn byte(n: i32) -> u8 {
    n.clamp(0, 255) as u8
}
fn ints<const N: usize>(a: &[Value]) -> Result<[i32; N]> {
    ensure!(
        a.len() >= N,
        "Bruns needs {N} plane arguments, got {}",
        a.len()
    );
    Ok(std::array::from_fn(|i| a[i].int()))
}
pub(crate) fn image(config: &Config, v: &Value, kind: &str) -> Result<String> {
    let path = match v {
        Value::Text(t) => t.clone(),
        Value::Int(n) if *n >= 0 => match kind {
            "parts" => config.settings.path("parts", "parts", "grpc", 4, "png", *n),
            "cellimage" => config
                .settings
                .path("cellimage", "image", "grp", 4, "png", *n),
            _ => config.settings.graphic(false, *n)?,
        },
        _ => bail!("negative Bruns {kind} image number"),
    };
    ensure!(path.len() <= 4096, "Bruns image path limit");
    Ok(VfsPath::new(Mount::Asset, &path.replace('\\', "/"))?
        .relative()
        .to_owned())
}

#[derive(Debug, Serialize, Deserialize)]
struct Sprite {
    id: u32,
    asset: String,
    size: [u32; 2],
    rect: [i32; 4],
    crop: [i32; 4],
    visible: bool,
    opacity: u8,
    order: i32,
    key_order: i32,
    enabled: bool,
    events: [i32; 5],
    label: String,
    colors: BTreeMap<i32, [u8; 4]>,
    frame: i32,
    part: Option<i32>,
    font: Option<i32>,
    fill: Option<[u8; 4]>,
    #[serde(default)]
    touch: Vec<[i32; 4]>,
    since: u64,
    animating: bool,
}
impl Sprite {
    fn new(id: u32, asset: String, size: [u32; 2]) -> Result<Self> {
        ensure!(
            size.iter().all(|n| (1..=65536).contains(n)),
            "invalid Bruns plane size"
        );
        Ok(Self {
            id,
            asset,
            size,
            rect: [0, 0, size[0] as i32, size[1] as i32],
            crop: [-1; 4],
            visible: true,
            opacity: 255,
            order: 0,
            key_order: 0,
            enabled: true,
            events: [0; 5],
            label: String::new(),
            colors: BTreeMap::new(),
            frame: 0,
            part: None,
            font: None,
            fill: None,
            touch: Vec::new(),
            since: 0,
            animating: false,
        })
    }
    fn contains(&self, point: [i64; 2]) -> bool {
        if self.touch.is_empty() {
            return crysirror_core::region_map::contains_rect(self.rect.map(i64::from), point);
        }
        let local = [
            point[0] - i64::from(self.rect[0]),
            point[1] - i64::from(self.rect[1]),
        ];
        self.touch
            .iter()
            .any(|r| crysirror_core::region_map::contains_rect(r.map(i64::from), local))
    }
    fn remove(&self, out: &mut Vec<Json>) {
        if !self.label.is_empty() {
            out.push(json!({"op":"remove","id":self.id+1}));
        }
        out.push(json!({"op":"remove","id":self.id}));
    }
    fn put(&self, group: usize, hidden: bool, out: &mut Vec<Json>) -> Result<()> {
        let [_, _, w, h] = self.rect;
        ensure!(w > 0 && h > 0, "invalid Bruns sprite extent");
        let uv = visual::Picture::uv(self.crop, self.size)?;
        let major = [10, 110, 220, 105][group];
        let paint = if let Some(color) = self.fill {
            json!({"kind":"solid","color":color})
        } else if self.font.is_some() {
            json!({"kind":"solid","color":[0,0,0,0]})
        } else {
            json!({"kind":"image","asset":self.asset})
        };
        out.push(json!({"op":"put","layer":{"id":self.id,"rect":self.rect,
            "order":[major,self.order],"visible":self.visible && !hidden,"opacity":self.opacity,
            "uv":uv,"paint":paint}}));
        if !self.label.is_empty() {
            let color = self
                .colors
                .get(&0)
                .or_else(|| self.colors.get(&-1))
                .copied()
                .unwrap_or([255; 4]);
            out.push(json!({"op":"put","layer":{"id":self.id+1,"parent":self.id,
                "rect":[0,0,w,h],"order":[major+1,self.order],
                "paint":{"kind":"text","text":self.label,"font":"default",
                "size":self.font.unwrap_or(h.clamp(8,28)),"color":color}}}));
        }
        Ok(())
    }
    fn set_label(&mut self, text: &str, out: &mut Vec<Json>) -> Result<()> {
        ensure!(text.len() <= 8192, "Bruns part label limit");
        if text.is_empty() && !self.label.is_empty() {
            out.push(json!({"op":"remove","id":self.id+1}));
        }
        self.label = text.to_owned();
        Ok(())
    }
    // 0x34820 writes changed register pairs and substitutes the saved values
    // back into the call for every bit that wasn't selected.
    fn update_cell(&mut self, mask: i32, p: &[i32]) {
        if mask & 1 != 0 {
            self.visible = p[0] != 0;
        }
        if mask & 2 != 0 {
            self.rect[..2].copy_from_slice(&p[1..3]);
        }
        if mask & 4 != 0 {
            for i in 0..2 {
                self.rect[i + 2] = if p[3 + i] > 0 {
                    p[3 + i]
                } else {
                    self.size[i] as i32
                };
            }
        }
        if mask & 8 != 0 {
            self.crop[..2].copy_from_slice(&p[5..7]);
        }
        if mask & 16 != 0 {
            self.crop[2..].copy_from_slice(&p[7..9]);
        }
        if mask & 32 != 0 {
            self.opacity = byte(p[9]);
        }
        if mask & 64 != 0 {
            self.order = p[10];
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Planes {
    groups: [BTreeMap<i32, Sprite>; 4],
    submenu_hidden: bool,
    faders: [Option<[u8; 4]>; 2],
    #[serde(default)]
    finished: [u64; 2],
    #[serde(default)]
    hover: Option<(usize, i32)>,
    wait: Option<(u32, u64, i32)>,
}
fn track(out: &mut Vec<Json>, id: u32, prop: &str, from: f32, to: f32, duration: u64) {
    if from != to && duration > 0 {
        out.push(json!({"op":"begin_motion","id":id,
            "track":{"property":prop,"from":from,"to":to,"duration":duration}}));
    }
}
impl Planes {
    // The event class for a part is 17. 0x569c0 returns the event's
    // decimal payload rather than the class number.
    pub fn event(&mut self, mask: i32, input: InputFrame, edge: u64, now: u64) -> Option<i32> {
        if mask & 0x100 != 0 && now >= self.finished[0] {
            return Some(28);
        }
        if mask & 0x8000 != 0 && now >= self.finished[1] {
            return Some(42);
        }
        if mask & 4 == 0 {
            return None;
        }
        let p = [i64::from(input.pointer_x), i64::from(input.pointer_y)];
        let mut hit = None;
        for group in (1..=2).rev() {
            if group == 2 && self.submenu_hidden {
                continue;
            }
            let eligible = |s: &&Sprite| s.visible && s.enabled && s.events.iter().any(|n| *n != 0);
            let slots = &self.groups[group];
            hit = slots
                .iter()
                .filter(|(_, s)| eligible(s) && s.contains(p))
                .max_by_key(|(_, s)| (s.order, s.id))
                .map(|(&slot, _)| (group, slot));
            if hit.is_none() && edge & (buttons::ENTER | buttons::SPACE) != 0 {
                hit = slots
                    .iter()
                    .filter(|(_, s)| eligible(s) && s.key_order >= 0)
                    .min_by_key(|(_, s)| (s.key_order, s.id))
                    .map(|(&slot, _)| (group, slot));
            }
            if hit.is_some() {
                break;
            }
        }
        let old = std::mem::replace(&mut self.hover, hit);
        let get = |(group, k): (usize, i32), index: usize| {
            self.groups
                .get(group)?
                .get(&k)
                .map(|s| s.events[index])
                .filter(|v| *v != 0)
        };
        if let Some(k) = hit {
            if edge & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0 {
                return get(k, 1).or_else(|| get(k, 0));
            }
            if edge & buttons::MOUSE_RIGHT != 0 {
                return get(k, 4);
            }
        }
        if old != hit {
            return old
                .and_then(|k| get(k, 3))
                .or_else(|| hit.and_then(|k| get(k, 2).or_else(|| get(k, 0))));
        }
        None
    }
    pub fn valid(&self) -> bool {
        let mut ids = std::collections::BTreeSet::new();
        self.groups.iter().all(|g| {
            g.len() <= LIMIT
                && g.values().all(|s| {
                    (100..100 + 2 * LIMIT as u32).contains(&s.id)
                        && s.id % 2 == 0
                        && ids.insert(s.id)
                        && s.asset.len() <= 4096
                        && ((s.fill.is_some() || s.font.is_some_and(|n| (1..=512).contains(&n)))
                            && s.asset.is_empty()
                            || VfsPath::new(Mount::Asset, &s.asset).is_ok())
                        && s.touch.len() <= 256
                        && s.label.len() <= 8192
                        && s.colors.len() <= 64
                        && s.size.iter().all(|n| (1..=65536).contains(n))
                        && s.rect[2] > 0
                        && s.rect[3] > 0
                        && visual::Picture::uv(s.crop, s.size).is_ok()
                })
        }) && self.wait.is_none_or(|(id, _, mode)| {
            (ids.contains(&id)
                || (40..42).contains(&id) && self.faders[(id - 40) as usize].is_some())
                && (1..=3).contains(&mode)
        })
    }
    pub fn withdraw(&self, out: &mut Vec<Json>) {
        for g in &self.groups {
            for s in g.values() {
                s.remove(out);
            }
        }
        for (i, f) in self.faders.iter().enumerate() {
            if f.is_some() {
                out.push(json!({"op":"remove","id":40+i}));
            }
        }
    }
    pub fn republish(&mut self, canvas: [u32; 2], out: &mut Vec<Json>) -> Result<()> {
        for (group, g) in self.groups.iter().enumerate() {
            for s in g.values() {
                s.put(group, group == 2 && self.submenu_hidden, out)?;
            }
        }
        for (i, f) in self.faders.into_iter().enumerate() {
            if let Some(c) = f {
                let mut a = c.map(|n| Value::Int(i32::from(n))).to_vec();
                a.extend([Value::Int(0), Value::Int(0)]);
                self.fade(if i == 0 { 2071 } else { 2151 }, &a, canvas, 0, out)?;
            }
        }
        Ok(())
    }
    pub fn blocking(&self) -> bool {
        self.wait.is_some()
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, id: ClientId, edge: u64) -> Result<bool> {
        if let Some((layer, until, mode)) = self.wait {
            if h.now_ms() < until
                && (mode == 2
                    || edge & (buttons::ENTER | buttons::MOUSE_LEFT | buttons::SPACE) == 0)
            {
                return Ok(true);
            }
            visual::send(
                h,
                id,
                vec![json!({"op":"end_motion","id":layer,"finish":true})],
            )?;
            if (40..=41).contains(&layer) {
                self.finished[(layer - 40) as usize] = h.now_ms();
            }
            self.wait = None;
        }
        Ok(false)
    }
    pub fn flow_point(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        cfg: &Config,
        point: i32,
        params: [i32; 8],
    ) -> Result<()> {
        let p = &cfg.settings.points[&point];
        let [_, ox, oy, _, _, base, _, events] = params;
        let x =
            p.x.checked_mul(48)
                .and_then(|n| ox.checked_add(n))
                .context("flow X overflow")?;
        let y =
            p.y.checked_mul(48)
                .and_then(|n| oy.checked_add(n))
                .context("flow Y overflow")?;
        let slot = point
            .checked_mul(2)
            .and_then(|n| base.checked_add(n))
            .context("flow part overflow")?;
        let event = point
            .checked_mul(4)
            .and_then(|n| events.checked_add(n))
            .context("flow event overflow")?;
        let resource = cfg
            .settings
            .flags
            .get(&(100 + p.kind.clamp(1, 5) - 1))
            .copied()
            .unwrap_or(p.image);
        for i in 0..2 {
            let id = slot.checked_add(i).context("flow slot limit")?;
            let a = [id, resource, 1 - i, x, y, 128 - i, 255, 0].map(Value::Int);
            self.apply(h, client, cfg, 2123, &a)?;
        }
        for kind in 1..=2 {
            self.apply(
                h,
                client,
                cfg,
                2131,
                &[slot, kind, event.wrapping_add(2 - kind)].map(Value::Int),
            )?;
        }
        Ok(())
    }
    pub fn history(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        op: i32,
        [first, count, text, voice]: [i32; 4],
        backlog: &[(String, [i32; 3])],
    ) -> Result<()> {
        ensure!((0..=512).contains(&count), "Bruns history page too large");
        let mut out = Vec::new();
        let group = if op == 4320 { 1 } else { 2 };
        let parts = &mut self.groups[group];
        let hidden = group == 2 && self.submenu_hidden;
        for i in 0..count {
            let line = backlog.get(first.wrapping_add(i) as usize);
            if let Some(s) = parts.get_mut(&text.wrapping_add(i)) {
                s.set_label(line.map_or("", |l| l.0.as_str()), &mut out)?;
                s.put(group, hidden, &mut out)?;
            }
            if let Some(s) = parts.get_mut(&voice.wrapping_add(i)) {
                s.visible = line.is_some_and(|l| l.1[0] >= 0);
                s.put(group, hidden, &mut out)?;
            }
        }
        visual::send(h, id, out)
    }
    fn allocate(&self) -> Result<u32> {
        let mut occupied = [false; LIMIT];
        for s in self.groups.iter().flat_map(|g| g.values()) {
            occupied[((s.id - 100) / 2) as usize] = true;
        }
        Ok(100
            + 2 * occupied
                .iter()
                .position(|n| !*n)
                .context("Bruns plane limit")? as u32)
    }
    fn fade(
        &mut self,
        op: i32,
        args: &[Value],
        canvas: [u32; 2],
        now: u64,
        out: &mut Vec<Json>,
    ) -> Result<()> {
        let channel = usize::from(op >= 2150);
        let id = 40 + channel as u32;
        let f = &mut self.faders[channel];
        self.finished[channel] = now;
        match op % 10 {
            0 => {
                if f.take().is_some() {
                    out.push(json!({"op":"remove","id":id}));
                }
            }
            1 => {
                let [r, g, b, a, ms, mode] = ints(args)?;
                let duration = timing(ms, mode)?;
                self.finished[channel] = now.saturating_add(duration);
                let target = [r, g, b, a].map(byte);
                let old = f.replace(target).unwrap_or_default();
                let [w, h] = canvas;
                out.push(json!({"op":"put","layer":{"id":id,"rect":[0,0,w,h],
                    "order":[if channel==0 {150}else{250},0],"opacity":target[3],
                    "paint":{"kind":"solid","color":[255,255,255,255]},
                    "filter":{"multiply":[target[0] as f32/255.,target[1] as f32/255.,target[2] as f32/255.]}}}));
                for (i, name) in ["multiply_red", "multiply_green", "multiply_blue", "opacity"]
                    .iter()
                    .enumerate()
                {
                    let scale = if i == 3 { 1. } else { 255. };
                    track(
                        out,
                        id,
                        name,
                        old[i] as f32 / scale,
                        target[i] as f32 / scale,
                        duration,
                    );
                }
                if duration > 0 && mode != 0 {
                    self.wait = Some((id, now.saturating_add(duration), mode));
                }
            }
            _ => {
                if f.is_some() {
                    out.push(json!({"op":"end_motion","id":id,"finish":true}));
                }
            }
        }
        Ok(())
    }
    pub fn apply(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        cfg: &Config,
        op: i32,
        args: &[Value],
    ) -> Result<i32> {
        let mut out = vec![];
        match op {
            2070..=2072 | 2150..=2152 => self.fade(op, args, cfg.canvas, h.now_ms(), &mut out)?,
            2103 => {
                self.submenu_hidden = ints::<1>(args)?[0] == 0;
                for s in self.groups[2].values() {
                    s.put(2, self.submenu_hidden, &mut out)?;
                }
            }
            _ => {
                let group = if op >= 2120 {
                    2
                } else if op >= 2050 {
                    1
                } else {
                    0
                };
                let code = if group == 2 { op - 70 } else { op };
                let hidden = group == 2 && self.submenu_hidden;
                let slot = if matches!(code, 2015 | 2050) {
                    0
                } else {
                    ints::<1>(args)?[0]
                };
                if matches!(code, 2014 | 2015 | 2050 | 2054) {
                    let end = if code == 2054 {
                        ints::<2>(args)?[1].max(slot)
                    } else {
                        slot
                    };
                    self.groups[group].retain(|k, s| {
                        if matches!(code, 2015 | 2050) || (slot..=end).contains(k) {
                            s.remove(&mut out);
                            false
                        } else {
                            true
                        }
                    });
                } else if code == 2051 {
                    for (&k, s) in &mut self.groups[group] {
                        if slot < 0 || k == slot {
                            s.events = [0; 5];
                        }
                    }
                } else {
                    if matches!(code, 2010 | 2053) {
                        let value = args.get(1).context("missing Bruns image")?;
                        let id = if let Some(old) = self.groups[group].get(&slot) {
                            old.remove(&mut out);
                            old.id
                        } else {
                            self.allocate()?
                        };
                        let sprite = if group != 0
                            && let Value::Int(n) = value
                            && let Some(def) = cfg.settings.parts.get(n)
                        {
                            Sprite::configured(id, *n, def, cfg, h, client)?
                        } else {
                            let asset =
                                image(cfg, value, if group == 0 { "cellimage" } else { "parts" })?;
                            let size = h.image_size(client, &asset)?;
                            Sprite::new(id, asset, size)?
                        };
                        self.groups[group].insert(slot, sprite);
                    }
                    let Some(s) = self.groups[group].get_mut(&slot) else {
                        return Ok(0);
                    };
                    let old = (s.rect, s.opacity);
                    let mut motion = None;
                    match code {
                        2010 | 2012 => {
                            let v = ints::<16>(args)?;
                            s.update_cell(if code == 2010 { 127 } else { v[1] }, &v[2..13]);
                            motion = Some((v[13], timing(v[14], v[15])?, v[15]));
                        }
                        2011 => {
                            // 0x5ed80 only logs diagnostics for FOFI/SHAKE.
                            let [_, _, ms, mode, _] = ints(args)?;
                            motion = Some((0, timing(ms, mode)?, mode));
                        }
                        2013 => {
                            out.push(json!({"op":"end_motion","id":s.id,"finish":true}));
                            return visual::send(h, client, out).map(|_| 0);
                        }
                        2053 => {
                            // 0x53070 reads seven APValues. Only the primary
                            // part handler (0x522f0) saves the eighth field.
                            let [_, _, show, x, y, z, alpha] = ints(args)?;
                            let key = if group == 1 { ints::<8>(args)?[7] } else { 0 };
                            s.visible = show != 0;
                            s.rect[0] = x;
                            s.rect[1] = y;
                            s.opacity = byte(alpha);
                            s.order = z;
                            s.key_order = key;
                        }
                        2055 => s.visible = ints::<2>(args)?[1] != 0,
                        2056 => s.rect[..2].copy_from_slice(&ints::<3>(args)?[1..]),
                        2057 => s.rect[2..].copy_from_slice(&ints::<3>(args)?[1..]),
                        2058 => s.order = ints::<2>(args)?[1],
                        2059 => s.opacity = byte(ints::<2>(args)?[1]),
                        2060 => {
                            s.enabled = ints::<2>(args)?[1] != 0;
                            if let Some(a3::PartContent::Button(pics)) = s
                                .part
                                .and_then(|n| cfg.settings.parts.get(&n))
                                .map(|p| &p.content)
                            {
                                let state = if !s.enabled && pics.contains_key(&3) {
                                    3
                                } else {
                                    0
                                };
                                s.part_frame(
                                    h,
                                    client,
                                    cfg,
                                    pics.get(&state).context("missing Bruns button state")?,
                                )?;
                                s.frame = state as i32;
                            } else {
                                return Ok(0);
                            }
                        }
                        2061 => {
                            let [_, event, value] = ints(args)?;
                            ensure!((1..=5).contains(&event), "invalid Bruns part event {event}");
                            s.events[(event - 1) as usize] = value;
                            return Ok(0);
                        }
                        2062 => {
                            let frame = ints::<2>(args)?[1].max(0);
                            // Loose horizontal frame strips. Invalid codes select frame zero.
                            let [_, _, w, height] = s.rect;
                            let x = frame.checked_mul(w).filter(|x| *x <= s.size[0] as i32 - w);
                            s.frame = if x.is_some() { frame } else { 0 };
                            if w <= s.size[0] as i32 && height <= s.size[1] as i32 {
                                s.crop = [x.unwrap_or(0), 0, w, height];
                            }
                        }
                        2063 => {
                            let Some(Value::Text(t)) = args.get(1) else {
                                bail!("missing Bruns part label")
                            };
                            s.set_label(t, &mut out)?;
                        }
                        2064 => {
                            let [_, key, index, r, g, b, a] = ints(args)?;

                            ensure!(
                                s.colors.len() < 64 || s.colors.contains_key(&key),
                                "Bruns part palette limit"
                            );
                            let rgba = cfg
                                .settings
                                .colors
                                .get(&index)
                                .copied()
                                .unwrap_or_else(|| [r, g, b, a].map(byte));
                            s.colors.insert(key, rgba);
                        }
                        2065 => {
                            let [_, _, _, kind, _, x, y, w, height] = ints(args)?;
                            let asset = image(
                                cfg,
                                &args[1],
                                match kind {
                                    // The table at 0x53a34 aliases 1 and 5.
                                    1 | 5 => "parts",
                                    3 => "image",
                                    4 => "cellimage",
                                    _ => bail!("unsupported Bruns submenu resource {kind}"),
                                },
                            )?;
                            s.size = h.image_size(client, &asset)?;
                            s.asset = asset;
                            s.animating = false;
                            s.part = None;
                            s.font = None;
                            s.fill = None;
                            s.touch.clear();
                            s.crop = [x, y, w, height];
                        }
                        _ => bail!("unknown Bruns plane operation {op}"),
                    }
                    s.put(group, hidden, &mut out)?;
                    if let Some((kind, ms, mode)) = motion
                        && ms > 0
                    {
                        if kind != 0 {
                            for (i, name) in ["x", "y"].iter().enumerate() {
                                track(&mut out, s.id, name, old.0[i] as f32, s.rect[i] as f32, ms);
                            }
                            track(
                                &mut out,
                                s.id,
                                "opacity",
                                if code == 2010 { 0. } else { old.1 as f32 },
                                s.opacity as f32,
                                ms,
                            );
                        }
                        if mode != 0 {
                            self.wait = Some((s.id, h.now_ms().saturating_add(ms), mode));
                        }
                    }
                }
            }
        }
        visual::send(h, client, out)?;
        Ok(0)
    }
}
pub(crate) fn timing(ms: i32, mode: i32) -> Result<u64> {
    ensure!(
        ms <= 600000 && (0..=3).contains(&mode),
        "invalid Bruns plane timing"
    );
    Ok(ms.max(0) as u64)
}

impl Sprite {
    fn part_frame(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        cfg: &Config,
        pic: &a3::PartPic,
    ) -> Result<()> {
        if let Value::Text(name) = &pic.url
            && let Some(rgb) = name.strip_prefix('#')
        {
            let mut components = rgb.split(',');
            let mut color = [255; 4];
            for c in &mut color[..3] {
                *c = components
                    .next()
                    .context("short Bruns part color")?
                    .trim()
                    .parse()?;
            }
            if let Some(alpha) = components.next() {
                color[3] = alpha.trim().parse()?;
            }
            ensure!(components.next().is_none(), "invalid Bruns part color");
            self.fill = Some(color);
            self.asset.clear();
            self.size = [1, 1];
            self.crop = [-1; 4];
            return Ok(());
        }
        self.fill = None;
        let asset = image(cfg, &pic.url, "parts")?;
        if self.asset != asset {
            self.size = h.image_size(id, &asset)?;
            ensure!(
                self.size.iter().all(|n| (1..=65536).contains(n)),
                "invalid Bruns part frame size"
            );
            self.asset = asset;
        }
        self.crop = pic.crop;
        Ok(())
    }
    fn configured(
        id: u32,
        number: i32,
        def: &a3::Part,
        cfg: &Config,
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<Self> {
        use a3::PartContent::*;
        let mut s = Self::new(id, String::new(), [1, 1])?;
        s.part = Some(number);
        s.since = h.now_ms();
        let pic = match &def.content {
            Image(pic) => Some(pic),
            Button(pics) => Some(pics.get(&0).context("missing Bruns button normal state")?),
            Animation { frames, .. } => {
                s.animating = true;
                Some(frames.first().context("empty Bruns animation")?)
            }
            Text { size, text, color } => {
                ensure!(
                    text.len() <= 8192 && (1..=512).contains(size),
                    "invalid Bruns label"
                );
                s.label = text.clone();
                s.font = Some(*size);
                s.colors.insert(0, *color);
                s.rect[2..].copy_from_slice(&[cfg.canvas[0] as i32, *size * 2]);
                None
            }
            TouchMap(regions) => {
                let rects = regions.as_ref().with_context(|| {
                    format!("non-rectangular or multi-event Bruns touchmap {number}")
                })?;
                ensure!(rects.len() <= 256, "Bruns touchmap limit");
                s.touch = rects.clone();
                s.fill = Some([0; 4]);
                None
            }
        };
        if let Some(pic) = pic {
            s.part_frame(h, client, cfg, pic)?;
            let extent = if s.crop[0] < 0 {
                s.size.map(|v| v as i32)
            } else {
                [s.crop[2], s.crop[3]]
            };
            s.rect[2..].copy_from_slice(&extent);
        }
        if let Some(size) = def.size {
            s.rect[2..].copy_from_slice(&size);
        }
        Ok(s)
    }
}
impl Planes {
    pub fn playing(&self) -> bool {
        self.groups.iter().flatten().any(|(_, s)| s.animating)
    }
    pub fn animate(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        cfg: &Config,
        input: InputFrame,
    ) -> Result<()> {
        use a3::PartContent::*;
        let now = h.now_ms();
        let mut out = vec![];
        for (group, parts) in self.groups.iter_mut().enumerate().skip(1) {
            let hidden = group == 2 && self.submenu_hidden;
            if hidden {
                continue;
            }
            for (&slot, s) in parts.iter_mut() {
                let Some(part) = s.part.and_then(|n| cfg.settings.parts.get(&n)) else {
                    continue;
                };
                if !s.visible {
                    continue;
                }
                let (index, pic) = match &part.content {
                    Button(pics) => {
                        let index = if !s.enabled {
                            3
                        } else if self.hover == Some((group, slot)) {
                            if input.buttons_down & buttons::MOUSE_LEFT != 0 {
                                2
                            } else {
                                1
                            }
                        } else {
                            0
                        };
                        let (key, pic) = pics
                            .get_key_value(&index)
                            .or_else(|| pics.get_key_value(&0))
                            .context("missing Bruns button frame")?;
                        (*key, pic)
                    }
                    Animation { frames, repeat } if s.animating => {
                        let duration = frames.last().context("missing Bruns animation")?.end;
                        ensure!(duration > 0, "empty Bruns animation duration");
                        let mut elapsed = now.saturating_sub(s.since);
                        if *repeat {
                            elapsed %= duration;
                        } else if elapsed >= duration {
                            s.animating = false;
                            elapsed = duration - 1;
                        }
                        let index = frames.partition_point(|f| f.end <= elapsed);
                        (
                            index,
                            frames
                                .get(index)
                                .context("invalid Bruns animation schedule")?,
                        )
                    }
                    _ => continue,
                };
                if s.frame != index as i32 {
                    s.part_frame(h, id, cfg, pic)?;
                    s.frame = index as i32;
                    s.put(group, hidden, &mut out)?;
                }
            }
        }
        visual::send(h, id, out)
    }
}

impl Planes {
    // Controls have a separate slot namespace. Clear-parts never removes the
    // message window's own controls, and event 17 never consumes their input.
    pub fn controls(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        cfg: &Config,
        visible: Option<([i32; 2], Option<i32>)>,
        flags: [u32; 4],
        out: &mut Vec<Json>,
    ) -> Result<()> {
        let Some(window) = &cfg.settings.message else {
            return Ok(());
        };
        self.groups[3].retain(|&k, s| {
            if visible.is_some_and(|(_, menu)| {
                window
                    .controls
                    .get(k as usize)
                    .is_some_and(|c| c.cascade.is_none() || c.cascade == menu)
            }) {
                true
            } else {
                s.remove(out);
                false
            }
        });
        let Some(([x, y], menu)) = visible else {
            return Ok(());
        };
        for (i, c) in window.controls.iter().enumerate() {
            if c.cascade.is_some() && c.cascade != menu {
                continue;
            }
            let Some(part) = cfg.settings.parts.get(&c.part) else {
                continue;
            };
            let allocated = if let Some(s) = self.groups[3].get(&(i as i32)) {
                s.id
            } else {
                self.allocate()?
            };
            let sprite = match self.groups[3].entry(i as i32) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(Sprite::configured(allocated, c.part, part, cfg, h, id)?)
                }
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
            };
            // 0x1be10 sets the indexed bit before 0x18bf0 updates all
            // controls bound to its event, including those on cascades.
            let event = match c.event.as_str() {
                "skipmsg" => Some(1),
                "save" => Some(2),
                "load" => Some(3),
                "config" => Some(4),
                "quit" => Some(6),
                "restart" => Some(7),
                "flowmode" => Some(9),
                "backlog" => Some(10),
                "automsg" => Some(11),
                "qsave" => Some(14),
                "qload" => Some(15),
                "erasewin" => Some(29),
                _ => None,
            };
            sprite.enabled =
                event.is_none_or(|code: usize| flags[code / 32] & (1 << (code % 32)) != 0);
            sprite.rect[0] = x.saturating_add(c.pos[0]);
            sprite.rect[1] = y.saturating_add(c.pos[1]);
            sprite.order = i as i32;
            sprite.put(3, false, out)?;
        }
        Ok(())
    }
    pub fn control_hit(&mut self, input: InputFrame) -> Option<usize> {
        let hit = self.groups[3]
            .iter()
            .rev()
            .find(|(_, s)| {
                s.enabled && s.contains([i64::from(input.pointer_x), i64::from(input.pointer_y)])
            })
            .map(|(&i, _)| i);
        self.hover = hit.map(|k| (3, k));
        hit.map(|k| k as usize)
    }
}
