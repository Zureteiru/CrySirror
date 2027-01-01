// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioPreparePhase, AudioRequest, HostServices, InputFrame,
        UNWRAPPED_TEXT_LAYOUT, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Assets = BTreeMap<String, String>;

fn default_tint() -> [u8; 3] {
    [255, 255, 255]
}

fn default_alpha() -> u8 {
    255
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Surface {
    #[serde(default)]
    image: String,
    #[serde(default)]
    color: [u8; 3],
    #[serde(default)]
    crop: Option<[i32; 4]>,
    #[serde(default = "default_tint")]
    tint: [u8; 3],
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            image: String::new(),
            color: [0, 0, 0],
            crop: None,
            tint: default_tint(),
        }
    }
}

impl Surface {
    fn image(name: String) -> Self {
        Self {
            image: name,
            ..Default::default()
        }
    }

    fn solid(rgb: u32) -> Self {
        Self {
            color: [
                ((rgb >> 16) & 0xff) as u8,
                ((rgb >> 8) & 0xff) as u8,
                (rgb & 0xff) as u8,
            ],
            ..Default::default()
        }
    }

    fn dim(&mut self, value: u32) {
        let keep = 255u8.saturating_sub((value & 0xff) as u8);
        self.tint = [keep, keep, keep];
    }

    fn cropped(&self, rect: [i32; 4]) -> Self {
        let mut out = self.clone();
        if rect[2] > 0 && rect[3] > 0 {
            let (ox, oy) = self.crop.map(|c| (c[0], c[1])).unwrap_or((0, 0));
            out.crop = Some([ox + rect[0], oy + rect[1], rect[2], rect[3]]);
        }
        out
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Pan {
    slot: u8,
    easing: u8,
    from: [i32; 2],
    to: [i32; 2],
    ms: u32,
    start: u64,
    #[serde(default)]
    active: bool,
}

impl Pan {
    fn at(&self, now: u64) -> [i32; 2] {
        if self.ms == 0 {
            return self.to;
        }
        let elapsed = now.saturating_sub(self.start).min(self.ms as u64);
        let t = elapsed as f64 / self.ms as f64;
        let k = match self.easing {
            1 => (t * std::f64::consts::FRAC_PI_2).sin(),
            2 => 1.0 - (t * std::f64::consts::FRAC_PI_2).cos(),
            _ => t,
        };
        [
            self.from[0] + ((self.to[0] - self.from[0]) as f64 * k).round() as i32,
            self.from[1] + ((self.to[1] - self.from[1]) as f64 * k).round() as i32,
        ]
    }

    fn finished(&self, now: u64) -> bool {
        self.ms == 0 || now.saturating_sub(self.start) >= self.ms as u64
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Motion {
    from: [i32; 8],
    to: [i32; 8],
    ms: u32,
    start: u64,
    #[serde(default)]
    active: bool,
    #[serde(default = "default_alpha")]
    alpha_from: u8,
    #[serde(default = "default_alpha")]
    alpha_to: u8,
    #[serde(default)]
    alpha_ms: u32,
    #[serde(default)]
    alpha_start: u64,
    #[serde(default)]
    alpha_active: bool,
}

impl Motion {
    fn at(&self, now: u64) -> [i32; 8] {
        let elapsed = now.saturating_sub(self.start).min(self.ms as u64) as i64;
        if self.ms == 0 {
            return self.from;
        }
        std::array::from_fn(|i| {
            self.from[i] + ((self.to[i] - self.from[i]) as i64 * elapsed / self.ms as i64) as i32
        })
    }

    fn alpha_at(&self, now: u64) -> u8 {
        if self.alpha_ms == 0 {
            return self.alpha_from;
        }
        let elapsed = now.saturating_sub(self.alpha_start).min(self.alpha_ms as u64) as i64;
        let delta = (self.alpha_to as i64 - self.alpha_from as i64) * elapsed / self.alpha_ms as i64;
        (self.alpha_from as i64 + delta).clamp(0, 255) as u8
    }

    fn is_animating(&self) -> bool {
        self.active || self.alpha_active
    }

    fn settle(&mut self, now: u64) {
        if self.active && (self.ms == 0 || now.saturating_sub(self.start) >= self.ms as u64) {
            self.from = self.to;
            self.ms = 0;
            self.active = false;
        }
        if self.alpha_active
            && (self.alpha_ms == 0 || now.saturating_sub(self.alpha_start) >= self.alpha_ms as u64)
        {
            self.alpha_from = self.alpha_to;
            self.alpha_ms = 0;
            self.alpha_active = false;
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    script: String,
    pc: usize,
    flags: BTreeMap<u32, u32>,
    visited: BTreeSet<(u8, u8)>,
    choices: Vec<(String, u32)>,
    #[serde(default)]
    choice_id: u8,
    selected: usize,
    #[serde(default)]
    surfaces: BTreeMap<u8, Surface>,
    #[serde(default)]
    pan: Option<Pan>,
    #[serde(default)]
    track_images: BTreeMap<u8, String>,
    cast: BTreeMap<u8, String>,
    actors: BTreeMap<u8, (i32, i32, u8)>,
    speaker: String,
    line: String,
    #[serde(default)]
    caption_pos: Option<[i32; 2]>,
    history: Vec<String>,
    music: String,
    #[serde(default)]
    se: String,
    waiting: bool,
    marker: u32,
    scene: u8,
    chapter: u8,
    variant: u8,
    window: u8,
    overlay: bool,
    sequence: bool,
    clock: u64,
    tracks: BTreeMap<u8, Motion>,
    effect: u8,
    caption: bool,
}

impl State {
    fn finish_pan(&mut self) {
        if let Some(pan) = self.pan.take()
            && let Some(src) = self.surfaces.get(&pan.slot).cloned()
        {
            self.surfaces
                .insert(0, src.cropped([pan.to[0], pan.to[1], 800, 600]));
        }
    }

    fn clear_scene_overlays(&mut self) {
        self.tracks.clear();
        self.track_images.clear();
        self.actors.clear();
        self.pan = None;
    }
}

struct Vm {
    client: ClientId,
    assets: Assets,
    faces: BTreeMap<String, [i32; 4]>,
    state: State,
    loaded: String,
    data: Vec<u8>,
    live: BTreeSet<u32>,
    previous: BTreeMap<u32, Value>,
    dirty: bool,
    until: u64,
    back: usize,
    pending: Vec<u64>,
    fade: Option<(u64, u64, [u8; 3])>,
}

fn crop_uv(crop: [i32; 4], sw: f32, sh: f32) -> Option<[f32; 4]> {
    if sw <= 0.0 || sh <= 0.0 || crop[2] <= 0 || crop[3] <= 0 {
        return None;
    }
    let u0 = (crop[0] as f32 / sw).clamp(0.0, 1.0);
    let v0 = (crop[1] as f32 / sh).clamp(0.0, 1.0);
    let u1 = ((crop[0] + crop[2]) as f32 / sw).clamp(0.0, 1.0);
    let v1 = ((crop[1] + crop[3]) as f32 / sh).clamp(0.0, 1.0);
    if u1 <= u0 || v1 <= v0 {
        return None;
    }
    Some([u0, v0, u1, v1])
}

impl Vm {
    fn asset(&self, bank: &str, file: &str) -> Result<String> {
        let key = format!("{bank}/{file}").to_ascii_lowercase();
        self.assets
            .get(&key)
            .cloned()
            .with_context(|| format!("PACKDAT missing {key}"))
    }

    fn load_script(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let name = &self.state.script;
        if *name == self.loaded {
            return Ok(());
        }
        let path = self.asset("script", name)?;
        let source = h
            .storage(self.client)?
            .open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
        self.data = crysirror_resource::read_all(source.as_ref(), 8388608)?;
        self.loaded = name.clone();
        Ok(())
    }

    fn audio(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        file: &str,
        looping: bool,
        ms: u32,
    ) -> Result<()> {
        let request = if file.is_empty() {
            AudioRequest::Stop {
                channel,
                fade_ms: ms as f32,
            }
        } else {
            let bank = match channel {
                1 => "bgm",
                2 => "voice",
                _ => "se",
            };
            let path = match self.asset(bank, &format!("{file}.ogg")) {
                Ok(path) => path,
                Err(_) if channel == 2 => return Ok(()),
                Err(e) => return Err(e),
            };
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path: VfsPath::new(Mount::Asset, &path)?,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    looping,
                    fade_ms: ms as f32,
                    ..Default::default()
                },
            }
        };
        if file.is_empty() {
            h.submit_audio(self.client, request)?;
        } else {
            self.pending.push(h.begin_audio(self.client, request)?);
        }
        Ok(())
    }

    fn draw(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        let mut ops = Vec::new();
        let mut ids = BTreeSet::new();
        let mut put = |id: u32, rect: [i32; 4], paint: Value| {
            ids.insert(id);
            ops.push(
                json!({"op":"put","layer":{"id":id,"order":[id,0],"rect":rect,"paint":paint}}),
            )
        };
        let image = |asset: String, tint: [u8; 4]| {
            json!({"kind":"image","asset":asset,"tint":tint})
        };
        let solid = |rgb: [u8; 3], alpha: u8| {
            json!({"kind":"solid","color":[rgb[0],rgb[1],rgb[2],alpha]})
        };
        let text = |line: &str| {
            json!({"kind":"text","text":line,"font":"default","size":22,"color":[255,255,255,255],"layout":UNWRAPPED_TEXT_LAYOUT})
        };

        let title = self.state.script.is_empty();
        let mut crops = BTreeMap::new();
        put(
            1,
            [0, 0, 800, 600],
            if title {
                image(
                    self.asset("system", "title_bg_trial.bmp")?,
                    [255, 255, 255, 255],
                )
            } else {
                solid([0, 0, 0], 255)
            },
        );

        let mut finish_pan = false;
        if !title {
            let active_surface = if let Some(pan) = &self.state.pan {
                let pos = pan.at(now);
                finish_pan = pan.finished(now);
                self.state
                    .surfaces
                    .get(&pan.slot)
                    .map(|surf| surf.cropped([pos[0], pos[1], 800, 600]))
            } else {
                self.state
                    .surfaces
                    .get(&0)
                    .or_else(|| self.state.surfaces.get(&1))
                    .cloned()
            };

            if let Some(surf) = active_surface {
                if !surf.image.is_empty() {
                    let path = self.asset("bmp", &surf.image)?;
                    if let Some(crop) = surf.crop {
                        let [sw, sh] = h.image_size(self.client, &path)?.map(|v| v as f32);
                        if let Some(uv) = crop_uv(crop, sw, sh) {
                            crops.insert(2, uv);
                        }
                    }
                    put(
                        2,
                        [0, 0, 800, 600],
                        image(path, [surf.tint[0], surf.tint[1], surf.tint[2], 255]),
                    );
                } else {
                    put(2, [0, 0, 800, 600], solid(surf.color, 255));
                }
            }

            for (&track, file) in &self.state.track_images {
                if file.is_empty() {
                    continue;
                }
                let Ok(path) = self.asset("bmp", file) else {
                    continue;
                };
                let id = 3 + track as u32;
                let mut rect = [0, 0, 800, 600];
                let mut alpha = 255u8;
                if let Some(motion) = self.state.tracks.get(&track) {
                    let [x, y, w, height, u, v, cw, ch] = motion.at(now);
                    alpha = motion.alpha_at(now);
                    if w <= 0 || height <= 0 || cw <= 0 || ch <= 0 || alpha == 0 {
                        continue;
                    }
                    let [sw, sh] = h.image_size(self.client, &path)?.map(|v| v as f32);
                    rect = [x, y, w, height];
                    if let Some(uv) = crop_uv([u, v, cw, ch], sw, sh) {
                        crops.insert(id, uv);
                    }
                }
                put(id, rect, image(path, [255, 255, 255, alpha]));
            }

            for (&slot, &(cx, dy, face)) in &self.state.actors {
                let file = self
                    .state
                    .cast
                    .get(&slot)
                    .context("unbound character")?
                    .to_ascii_lowercase();
                let path = self.asset("chara", &file)?;
                let [w, height] = h.image_size(self.client, &path)?.map(|n| n as i32);
                let x = cx - w / 2;
                let y = 600 - height + dy;
                let id = 10 + slot as u32 * 2;
                put(id, [x, y, w, height], image(path, [255, 255, 255, 255]));
                if let Some(&[ox, oy, fw, fh]) = self.faces.get(&file) {
                    let sheet = self.asset("chara", &file.replace(".bmp", "f.bmp"))?;
                    let [sw, sh] = h.image_size(self.client, &sheet)?.map(|n| n as i32);
                    let u = face as i32 % 5 * fw;
                    let v = face as i32 / 5 * fh;
                    ensure!(
                        u + fw <= sw && v + fh <= sh,
                        "invalid face {face} in {sheet}"
                    );
                    crops.insert(
                        id + 1,
                        [
                            u as f32 / sw as f32,
                            v as f32 / sh as f32,
                            (u + fw) as f32 / sw as f32,
                            (v + fh) as f32 / sh as f32,
                        ],
                    );
                    put(
                        id + 1,
                        [x + ox, y + oy, fw, fh],
                        image(sheet, [255, 255, 255, 255]),
                    );
                }
            }
        }

        if title {
            put(300, [290, 460, 220, 52], solid([0, 0, 0], 205));
            put(301, [325, 471, 200, 36], text("New Game"));
        } else if !self.state.choices.is_empty() {
            for (i, (label, _)) in self.state.choices.iter().enumerate() {
                let y = 160 + i as i32 * 48;
                put(
                    300 + 2 * i as u32,
                    [100, y, 600, 46],
                    solid([0, 0, 0], if i == self.state.selected { 240 } else { 160 }),
                );
                put(301 + 2 * i as u32, [120, y + 7, 560, 36], text(label));
            }
        } else if !self.state.line.is_empty() || self.back > 0 {
            let line = if self.back > 0 {
                &self.state.history[self.state.history.len() - self.back]
            } else {
                &self.state.line
            };
            if self.back == 0
                && let Some([cx, cy]) = self.state.caption_pos
            {
                let x = cx.clamp(12, 680);
                let y = cy.clamp(12, 520);
                let rows = format_lines(line, 33);
                let count = rows.len().min(6) as i32;
                let w = (788 - x).max(100);
                put(
                    300,
                    [x - 8, y - 6, w + 8, (count * 28 + 12).max(36)],
                    solid([0, 0, 0], 140),
                );
                for (i, row) in rows.into_iter().take(6).enumerate() {
                    put(301 + i as u32, [x, y + 28 * i as i32, w, 32], text(&row));
                }
            } else {
                put(300, [12, 400, 776, 190], solid([0, 0, 0], 185));
                for (i, row) in format_lines(line, 33).into_iter().take(6).enumerate() {
                    put(
                        301 + i as u32,
                        [32, 410 + 28 * i as i32, 740, 32],
                        text(&row),
                    );
                }
            }
        }

        if let Some((start, end, rgb)) = self.fade {
            if now < end {
                put(
                    500,
                    [0, 0, 800, 600],
                    solid(rgb, ((end - now) * 255 / (end - start).max(1)) as u8),
                )
            } else {
                self.fade = None
            }
        }

        for op in &mut ops {
            if let Some(id) = op["layer"]["id"].as_u64()
                && let Some(uv) = crops.get(&(id as u32))
            {
                op["layer"]["uv"] = json!(uv);
            }
        }
        ops.retain(|op| {
            let Some(id) = op["layer"]["id"].as_u64().map(|id| id as u32) else {
                return true;
            };
            if self.previous.get(&id) == Some(op) {
                return false;
            }
            self.previous.insert(id, op.clone());
            true
        });
        for id in self.live.difference(&ids) {
            self.previous.remove(id);
            ops.push(json!({"op":"remove","id":id}));
        }
        if !ops.is_empty() {
            h.submit_engine(
                self.client,
                1,
                &serde_json::to_vec(&json!({"layers":ops,"ui":[]}))?,
            )?;
        }
        self.live = ids;
        self.dirty = false;
        if finish_pan {
            self.state.finish_pan();
        }
        for motion in self.state.tracks.values_mut() {
            motion.settle(now);
        }
        Ok(())
    }

    fn run(&mut self, h: &mut dyn HostServices, input: InputFrame, budget: u32) -> Result<VmYield> {
        let now = h.now_ms();
        for ticket in std::mem::take(&mut self.pending) {
            let result = h.audio_preparation(self.client, ticket)?;
            match result.phase {
                AudioPreparePhase::Pending => self.pending.push(ticket),
                AudioPreparePhase::Ready => h.release_audio(self.client, ticket)?,
                AudioPreparePhase::Failed => {
                    h.release_audio(self.client, ticket)?;
                    bail!("PACKDAT audio: {:?}", result.error)
                }
            }
        }
        let keys = input.buttons_pressed;
        let click = keys & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0;
        let wait = VmYield::WaitUntil(now + 16);
        let slot = VfsPath::new(Mount::Save, "packdat.json")?;
        if keys & buttons::F9 != 0 {
            match h.storage(self.client)?.read(&slot) {
                Ok(bytes) => {
                    self.restore(&bytes)?;
                    self.audio(h, 1, &self.state.music.clone(), true, 0)?;
                    let se = self.state.se.clone();
                    self.audio(h, 3, &se, !se.is_empty(), 0)?;
                }
                Err(Error::NotFound) => {}
                Err(e) => return Err(e.into()),
            }
        } else if keys & buttons::F5 != 0 && self.state.waiting {
            h.storage(self.client)?
                .write_atomic(&slot, &self.snapshot()?)?;
        }
        if self.dirty
            || self.fade.is_some()
            || self.state.pan.is_some()
            || self.state.tracks.values().any(Motion::is_animating)
        {
            self.draw(h)?;
        }
        if self.state.script.is_empty() {
            if !click {
                return Ok(wait);
            }
            self.state.script = "start.s".into();
        }
        if self.until > now && !click {
            return Ok(wait);
        }
        if click {
            self.fade = None;
            self.until = 0;
            if self.state.pan.is_some() {
                self.state.finish_pan();
                self.dirty = true;
            }
        }
        if self.state.waiting {
            self.load_script(h)?;
            if keys & buttons::WHEEL_UP != 0 {
                self.back = (self.back + 1).min(self.state.history.len());
                self.draw(h)?;
                return Ok(wait);
            }
            if self.back > 0 {
                if click || keys & buttons::WHEEL_DOWN != 0 {
                    self.back -= 1;
                    self.draw(h)?
                }
                return Ok(wait);
            }
            let s = &mut self.state;
            if !s.choices.is_empty() {
                if keys & buttons::UP != 0 {
                    s.selected = s.selected.saturating_sub(1);
                    self.dirty = true
                }
                if keys & buttons::DOWN != 0 {
                    s.selected = (s.selected + 1).min(s.choices.len() - 1);
                    self.dirty = true
                }
                if keys & buttons::MOUSE_LEFT != 0 && input.pointer_y >= 160 {
                    let i = ((input.pointer_y - 160) / 48) as usize;
                    if i < s.choices.len() {
                        s.selected = i
                    }
                }
                if !click {
                    return Ok(wait);
                }
                s.pc = target(&s.script, &self.data, s.choices[s.selected].1)?;
                s.visited.insert((s.choice_id, s.selected as u8));
                s.choices.clear()
            } else if !click {
                return Ok(wait);
            }
            self.state.waiting = false;
            self.state.line.clear();
            self.state.caption_pos = None;
        }
        for _ in 0..budget {
            self.load_script(h)?;
            let s = &mut self.state;
            let pc = s.pc;
            let r = read(&s.script, &self.data, pc)?;
            s.pc = r.next;
            match r.op {
                0 => {
                    if r.text.starts_with('♯')
                        || r.text.starts_with('#')
                        || r.text.starts_with('\u{ff03}')
                        || r.text.contains('【') && r.text.ends_with('】')
                    {
                        s.speaker = r
                            .text
                            .trim_start_matches(['#', '\u{266f}', '\u{ff03}'])
                            .to_owned();
                        continue;
                    }
                    s.caption_pos = None;
                    s.line = if s.speaker.is_empty() {
                        r.text
                    } else {
                        format!("{}  {}", std::mem::take(&mut s.speaker), r.text)
                    };
                    s.history.push(s.line.clone());
                    if s.history.len() > 256 {
                        s.history.remove(0);
                    }
                    s.waiting = true;
                }
                55 => {
                    s.caption_pos = Some([
                        (r.value & 0xffff) as i16 as i32,
                        (r.value >> 16) as i16 as i32,
                    ]);
                    s.line = r.text;
                    s.history.push(s.line.clone());
                    if s.history.len() > 256 {
                        s.history.remove(0);
                    }
                    s.waiting = true;
                }
                1 => return Ok(VmYield::Halted),
                2 => {
                    s.script = r.text;
                    s.pc = 0;
                }
                3 => {
                    s.scene = r.a;
                    self.until = now + 1;
                }
                4 | 5 => {
                    let flag = s
                        .flags
                        .entry(u16::from_le_bytes([r.a, r.b]) as u32)
                        .or_default();
                    *flag = if r.op == 4 {
                        r.value
                    } else {
                        flag.wrapping_add(r.value)
                    };
                }
                6..=11 => {
                    if condition(
                        r.op,
                        s.flags.get(&r.value).copied().unwrap_or(0) as i32,
                        r.compare,
                    ) {
                        s.pc = target(&s.script, &self.data, r.jump)?;
                    }
                }
                12 => s.marker = r.value,
                13 => s.pc = target(&s.script, &self.data, r.value)?,
                14 => self.until = now + r.value as u64,
                15 | 16 => {
                    s.clear_scene_overlays();
                    s.surfaces.insert(r.a, Surface::image(r.text));
                    if r.a == 0 {
                        self.dirty = true;
                    }
                }
                17 => s.actors.clear(),
                18 => {
                    s.cast.insert(r.a, r.text);
                }
                19 => {
                    s.actors.insert(
                        r.a,
                        (r.value as i16 as i32, (r.value >> 16) as i16 as i32, r.b),
                    );
                }
                20 | 21 => {
                    let prev = s.surfaces.get(&0).cloned();
                    if let Some(base) = s.surfaces.get(&1).cloned() {
                        s.surfaces.insert(0, base);
                    }
                    s.pan = None;
                    self.until = now + r.value as u64;
                    if r.value > 0 && prev != s.surfaces.get(&0).cloned() {
                        let rgb = prev
                            .as_ref()
                            .filter(|p| p.image.is_empty())
                            .map(|p| p.color)
                            .unwrap_or([0, 0, 0]);
                        self.fade = Some((now, self.until, rgb));
                    }
                }
                22 => {
                    s.clear_scene_overlays();
                    s.surfaces.insert(r.a, Surface::solid(r.value));
                    if r.a == 0 {
                        self.dirty = true;
                    }
                }
                23 => {
                    if let Some(surf) = s.surfaces.get_mut(&1) {
                        surf.dim(r.value);
                    }
                }
                24 => {
                    ensure!(
                        s.surfaces.contains_key(&r.a),
                        "{} at {pc:#x}: command {:#04x} missing surface {}",
                        s.script,
                        r.op,
                        r.a
                    );
                    s.pan = Some(Pan {
                        slot: r.a,
                        easing: r.b,
                        from: [r.rects[0], r.rects[1]],
                        to: [r.rects[2], r.rects[3]],
                        ms: r.duration,
                        start: now,
                        active: true,
                    });
                    self.until = now + r.duration as u64;
                    self.dirty = true;
                }
                25 => {
                    let src = s
                        .surfaces
                        .get(&r.b)
                        .cloned()
                        .with_context(|| {
                            format!(
                                "{} at {pc:#x}: command {:#04x} missing surface {}",
                                s.script, r.op, r.b
                            )
                        })?;
                    let blitted = src.cropped([r.rects[2], r.rects[3], r.rects[4], r.rects[5]]);
                    s.surfaces.insert(r.a, blitted);
                    if r.a == 0 {
                        s.pan = None;
                        self.dirty = true;
                    }
                }
                26 => {
                    s.surfaces.insert(r.a, Surface::default());
                }
                27 => {
                    ensure!(!s.choices.is_empty(), "empty PACKDAT choice");
                    s.choice_id = r.a;
                    s.waiting = true;
                }
                28 => {
                    s.choices.clear();
                    s.selected = 0;
                }
                29 => s.choices.push((r.text, r.value)),
                34 => {
                    s.music = r.text.clone();
                    self.audio(h, 1, &r.text, true, 0)?
                }
                35 | 36 => {
                    s.music.clear();
                    self.audio(h, 1, "", false, r.value)?
                }
                37 => {
                    s.music = r.text.clone();
                    self.audio(h, 1, &r.text, true, r.value)?
                }
                39 => self.audio(h, 2, &r.text, false, 0)?,
                40 => {
                    let looping = r.a != 0;
                    s.se = if looping { r.text.clone() } else { String::new() };
                    self.audio(h, 3, &r.text, looping, 0)?
                }
                41 | 42 => {
                    s.se.clear();
                    self.audio(h, 3, "", false, r.value)?
                }
                43 => {
                    let looping = r.a != 0;
                    s.se = if looping { r.text.clone() } else { String::new() };
                    self.audio(h, 3, &r.text, looping, r.value)?
                }
                44 => s.chapter = r.b,
                45 => s.effect = r.b,
                46 => s.effect = 0,
                52 => {
                    if s.visited.contains(&(r.a, r.b)) {
                        s.pc = target(&s.script, &self.data, r.value)?
                    }
                }
                53 => {
                    s.track_images.insert(r.a, r.text);
                    self.dirty = true;
                }
                54 => {
                    let track = s.tracks.entry(r.a).or_default();
                    track.to = r.rects;
                    track.ms = r.duration;
                    track.start = now;
                    track.active = r.duration > 0;
                    if r.duration == 0 {
                        track.from = r.rects;
                    }
                    self.dirty = true;
                }
                56 => s.overlay = r.b != 0,
                57 => s.window = r.a,
                58 => {
                    s.track_images.clear();
                    s.tracks.clear();
                    self.dirty = true;
                }
                59 => {
                    let alpha = r.duration.min(255) as u8;
                    s.tracks.insert(
                        r.a,
                        Motion {
                            from: r.rects,
                            to: r.rects,
                            alpha_from: alpha,
                            alpha_to: alpha,
                            ..Default::default()
                        },
                    );
                    self.dirty = true;
                }
                60 => {
                    let track = s.tracks.entry(r.a).or_default();
                    let (from, to) = if r.b == 1 { (255, 0) } else { (0, 255) };
                    track.alpha_from = from;
                    track.alpha_to = to;
                    track.alpha_ms = r.value;
                    track.alpha_start = now;
                    track.alpha_active = r.value > 0;
                    if r.value == 0 {
                        track.alpha_from = to;
                    }
                    self.dirty = true;
                }
                61 => self.until = now + r.value as u64,
                62 => self.until = s.clock.saturating_add(r.value as u64),
                63 => {
                    s.sequence = true;
                    s.clock = now;
                }
                64 => s.clock = now,
                65 => {
                    s.sequence = false;
                    for m in s.tracks.values_mut() {
                        m.from = m.to;
                        m.ms = 0;
                        m.active = false;
                        m.alpha_from = m.alpha_to;
                        m.alpha_ms = 0;
                        m.alpha_active = false;
                    }
                    self.dirty = true;
                }
                67 => {
                    ensure!(
                        s.cast.contains_key(&r.a),
                        "{} at {pc:#x}: command {:#04x} needs character {}",
                        s.script,
                        r.op,
                        r.a
                    );
                    s.actors.entry(r.a).or_insert((400, 0, r.b)).2 = r.b;
                    self.until = now + r.value as u64;
                }
                68 => {
                    s.effect = r.b;
                    self.until = now + r.value as u64;
                }
                69 => s.caption = true,
                70 => s.caption = false,
                71 => {
                    s.caption = false;
                    s.variant = r.a.saturating_sub(1);
                }
                _ => bail!("{} at {pc:#x}: unsupported command {:#04x}", s.script, r.op),
            }
            if self.state.waiting || self.until > now {
                self.draw(h)?;
                return Ok(wait);
            }
        }
        Ok(VmYield::BudgetExhausted)
    }
}

impl VmAdapter for Vm {
    fn engine_id(&self) -> &'static str {
        "packdat"
    }
    fn snapshot_schema(&self) -> u32 {
        2
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.run(h, input, budget)
            .map_err(|e| Error::Io(format!("{e:#}")))
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        serde_json::to_vec(&self.state).map_err(|e| Error::Io(e.to_string()))
    }
    fn restore(&mut self, b: &[u8]) -> crysirror_core::Result<()> {
        let s: State = serde_json::from_slice(b).map_err(|e| Error::Io(e.to_string()))?;
        if !s.choices.is_empty() && s.selected >= s.choices.len() {
            return Err(Error::Invalid("PACKDAT choice"));
        }
        self.state = s;
        self.loaded.clear();
        self.data.clear();
        self.dirty = true;
        self.until = 0;
        self.fade = None;
        self.back = 0;
        Ok(())
    }
    fn diagnostics(&self) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"script":self.state.script,"pc":self.state.pc,"marker":self.state.marker}),
        )
        .unwrap_or_default()
    }
}

pub fn register(registry: &mut crysirror_runtime::AdapterRegistry) -> Result<()> {
    registry.register("packdat", Arc::new(Factory))
}

struct Factory;
impl crysirror_runtime::runtime::VmFactory for Factory {
    fn create(
        &self,
        client: ClientId,
        spec: &crysirror_runtime::model::ClientSpec,
    ) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "unexpected PACKDAT program");
        Ok(Box::new(Vm {
            client,
            faces: serde_json::from_value(spec.config["faces"].clone())?,
            assets: serde_json::from_value(spec.config["assets"].clone())?,
            state: State::default(),
            loaded: String::new(),
            data: vec![],
            live: BTreeSet::new(),
            previous: BTreeMap::new(),
            dirty: true,
            until: 0,
            back: 0,
            pending: vec![],
            fade: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_clamps_to_endpoints_and_fades_alpha() {
        let mut motion = Motion {
            from: [100; 8],
            to: [-10; 8],
            ms: 20,
            start: 5,
            active: true,
            alpha_from: 0,
            alpha_to: 255,
            alpha_ms: 20,
            alpha_start: 5,
            alpha_active: true,
        };
        assert_eq!(motion.at(0), [100; 8]);
        assert_eq!(motion.at(15), [45; 8]);
        assert_eq!(motion.at(26), [-10; 8]);
        assert_eq!(motion.alpha_at(5), 0);
        assert_eq!(motion.alpha_at(15), 127);
        assert_eq!(motion.alpha_at(26), 255);
        motion.settle(26);
        assert!(!motion.is_animating());
        assert_eq!(motion.from, [-10; 8]);
        assert_eq!(motion.alpha_from, 255);
    }

    #[test]
    fn pan_and_surface_crop_dim() {
        let pan = Pan {
            slot: 2,
            easing: 0,
            from: [500, 500],
            to: [0, 0],
            ms: 1000,
            start: 100,
            active: true,
        };
        assert_eq!(pan.at(100), [500, 500]);
        assert_eq!(pan.at(600), [250, 250]);
        assert_eq!(pan.at(1200), [0, 0]);
        assert!(pan.finished(1100));

        let ease = Pan {
            easing: 1,
            ..pan.clone()
        };
        assert!(ease.at(600)[0] < 250);

        let mut s = Surface::image("e007.bmp".into());
        s.dim(200);
        assert_eq!(s.tint, [55, 55, 55]);
        let c = s.cropped([500, 500, 800, 600]);
        assert_eq!(c.crop, Some([500, 500, 800, 600]));
        assert_eq!(
            crop_uv(c.crop.unwrap(), 1300.0, 1100.0),
            Some([500.0 / 1300.0, 500.0 / 1100.0, 1.0, 1.0])
        );
        assert_eq!(Surface::solid(0xff0000).color, [255, 0, 0]);
    }

    #[test]
    fn save_preserves_choice_surfaces_and_audio() -> Result<()> {
        let mut s = State {
            script: "a.s".into(),
            pc: 32,
            waiting: true,
            choices: vec![("A".into(), 44), ("B".into(), 66)],
            choice_id: 7,
            selected: 1,
            music: "ama01".into(),
            se: "se018".into(),
            caption_pos: Some([200, 420]),
            ..Default::default()
        };
        s.flags.insert(5, 0xffff_ffff);
        s.visited.insert((7, 1));
        s.surfaces.insert(
            0,
            Surface::image("e007.bmp".into()).cropped([500, 500, 800, 600]),
        );
        s.track_images.insert(2, "f040b.bmp".into());
        let restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert_eq!(restored.choices[restored.selected].1, 66);
        assert_eq!(restored.choice_id, 7);
        assert_eq!(restored.flags[&5], u32::MAX);
        assert!(restored.visited.contains(&(7, 1)));
        assert_eq!(restored.surfaces[&0].crop, Some([500, 500, 800, 600]));
        assert_eq!(restored.track_images[&2], "f040b.bmp");
        assert_eq!(restored.se, "se018");
        assert_eq!(restored.caption_pos, Some([200, 420]));
        Ok(())
    }
}
