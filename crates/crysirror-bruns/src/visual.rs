// SPDX-License-Identifier: MPL-2.0
//! 52OKZ100 Userfunc visual commands. Shared layers own the transition,
//! host video publication controls the lifetime of the single movie surface.
use super::*;
use crysirror_core::{
    region_map::contains_rect,
    service::{MediaPhase, MediaRequest},
};
use serde_json::Value as Json;

use crysirror_image::progress_curve::{ProgressDirection, ProgressShape};
use vm::Value;
const ADVANCE: u64 = buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT;
const CANCEL: u64 = buttons::ESCAPE | buttons::MOUSE_RIGHT;
const FRONT: u32 = 10;
const BACK: u32 = 11;
const MOVIE: u32 = 12;

#[derive(Debug, Serialize, Deserialize)]
struct Item {
    slot: u8,
    label: String,
    // Native per-entry property supplied alongside the label vector.
    property: i32,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Menu {
    items: Vec<Item>,
    cancel: bool,
    focused: usize,
    pointer: Option<[i32; 2]>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    cancel_result: Option<i32>,
}
impl Menu {
    // The native handlers at 0x1d2a0 and 0x51780 construct event IDs
    // 0x100..0x107. Hidden slots never compact the returned value.
    fn rect(&self, index: usize, [width, height]: [u32; 2]) -> [i32; 4] {
        let x = (width / 16) as i32;
        let row = (height / 10).max(1) as i32;
        let top = (height as i32 - row * self.items.len() as i32) / 2;
        [
            x,
            top + row * index as i32,
            width as i32 - 2 * x,
            row - row / 8,
        ]
    }
    fn input(&mut self, p: [i32; 2], edge: u64, canvas: [u32; 2]) -> Option<i32> {
        if self.cancel && edge & CANCEL != 0 {
            return Some(self.cancel_result.unwrap_or(255));
        }
        let click = edge & buttons::MOUSE_LEFT != 0;
        if self.pointer != Some(p) || click {
            self.pointer = Some(p);
            let hit = (0..self.items.len())
                .find(|&i| contains_rect(self.rect(i, canvas).map(i64::from), p.map(i64::from)));
            if let Some(i) = hit {
                self.focused = i
            } else if click {
                return None;
            }
        }
        let n = self.items.len();
        if edge & buttons::UP != 0 {
            self.focused = (self.focused + n - 1) % n
        }
        if edge & buttons::DOWN != 0 {
            self.focused = (self.focused + 1) % n
        }
        (edge & ADVANCE != 0).then(|| self.items[self.focused].slot as i32)
    }
    fn layers(&self, canvas: [u32; 2], remove: bool) -> Vec<Json> {
        let mut out = Vec::new();
        if let Some(text) = &self.prompt {
            let [w, h] = canvas;
            if remove {
                out.push(json!({"op":"remove","id":39}));
                out.push(json!({"op":"remove","id":38}));
            } else {
                out.push(json!({"op":"put","layer":{"id":38,"rect":[0,0,w,h],
                    "order":[260,0],"paint":{"kind":"solid","color":[0,0,0,195]}}}));
                out.push(json!({"op":"put","layer":{"id":39,"rect":[w/16,h/12,w-w/8,h/4],
                    "order":[261,0],"paint":{"kind":"text","text":text,"size":h/24,"font":"default"}}}));
            }
        }
        let base = if self.prompt.is_some() { 262 } else { 200 };
        for (i, item) in self.items.iter().enumerate() {
            let id = 20 + i * 2;
            if remove {
                out.push(json!({"op":"remove","id":id+1}));
                out.push(json!({"op":"remove","id":id}));
                continue;
            }
            let rect = self.rect(i, canvas);
            let [x, y, w, h] = rect;
            let color = if self.focused == i {
                [61, 94, 146, 240]
            } else {
                [15, 21, 32, 212]
            };
            out.push(json!({"op":"put","layer":{"id":id,"rect":rect,"order":[base,id],"paint":{"kind":"solid","color":color}}}));
            out.push(json!({"op":"put","layer":{"id":id+1,"rect":[x+w/40,y+h/5,w-w/20,h-h/5],"order":[base+1,id],"paint":{"kind":"text","font":"default","size":(h/2).max(4),"text":item.label}}}));
        }
        out
    }
}

pub(crate) enum Command {
    Image {
        asset: Option<String>,
        crop: [i32; 4],
        effect: ImageEffect,
        ms: u64,
        mode: i32,
    },
    Finish,
    Clear,
    Effect([i32; 6]),
    Select(Menu),
    Movie(String, bool, f32),
    MovieGain(f32),
    StopMovie,
}
impl Command {
    // 101593a0 is shared by 2000, 2001 and 2002. The latched skip
    // (335) cuts mode 0/1 in user scenes. Modes 2/3 release the latch.
    pub fn apply_skip(&mut self, system: bool, skip: &mut bool) {
        if system || !*skip {
            return;
        }
        match self {
            Self::Image {
                effect,
                ms,
                mode: 0 | 1,
                ..
            } => {
                effect.kind = 0;
                *ms = 0;
            }
            Self::Effect([_, ms, 0 | 1, ..]) => *ms = 0,
            Self::Image { mode: 2 | 3, .. } | Self::Effect([_, _, 2 | 3, ..]) => *skip = false,
            _ => (),
        }
    }
}
pub(crate) fn command(
    config: &Config,
    svc: &userfunc::Services,
    id: i32,
    args: &[Value],
) -> Result<Command> {
    let arg = |i: usize| args.get(i).context("missing Bruns visual argument");
    let int = |i| arg(i).map(Value::int);
    let asset = |movie| -> Result<String> {
        let path = match arg(0)? {
            Value::Text(t) => t.clone(),
            Value::Int(k) if *k >= 0 => config.settings.graphic(movie, *k)?,
            _ => bail!("negative Bruns visual resource index"),
        };
        Ok(VfsPath::new(Mount::Asset, &path.replace('\\', "/"))?
            .relative()
            .to_owned())
    };
    Ok(match id {
        // 0x50550 and 0x50900 pass x,y,width,height to 0x5c0c0.
        2000 if matches!(args.first(), Some(Value::Int(-1))) => Command::Clear,
        2000 | 2002 => {
            let offset = usize::from(id == 2000);
            let crop = [
                int(offset)?,
                int(offset + 1)?,
                int(offset + 2)?,
                int(offset + 3)?,
            ];
            let (kind, ms, mode) = (
                int(offset + 4)?,
                int(offset + 5)?.max(0) as u64,
                int(offset + 6)?,
            );
            ensure!(
                ms <= 600_000 && (0..=3).contains(&mode),
                "invalid Bruns image timing"
            );
            // 101506bb and 10150999. The two entry points have different
            // trailing argument lists. Omitted integer slots read as zero.
            let opt = |i| args.get(i).map_or(0, Value::int);
            let direction = opt(8);
            let kind = match (id, kind) {
                _ if ms == 0 => 0,
                (2000, 21 | 23) if !matches!(direction, 2 | 4 | 6 | 8) => 0,
                (2000, 0 | 10 | 20..=23) | (2002, 0 | 201) => kind,
                _ => bail!("unsupported Bruns image effect {id}/{kind}"),
            };
            let effect = ImageEffect {
                kind,
                direction,
                curve: opt(8 + offset),
                blend: matches!(kind, 20 | 22) && opt(10) != 0,
            };
            let asset = if id == 2000 {
                Some(asset(false)?)
            } else {
                None
            };
            Command::Image {
                asset,
                crop,
                effect,
                ms: if kind == 0 { 0 } else { ms },
                mode,
            }
        }
        2001 => Command::Effect([int(0)?, int(1)?, int(2)?, int(3)?, int(4)?, int(5)?]),
        2003 => Command::Finish,
        2031 => {
            let mask = int(0)? as u8;
            ensure!(mask != 0, "empty Bruns selection");
            let mut items = Vec::new();
            for slot in 0..8 {
                if mask & (1 << slot) == 0 {
                    continue;
                }
                let label = svc.resolve(arg(1 + slot)?);
                ensure!(label.len() <= userfunc::MAX_MESSAGE, "Bruns label too long");
                items.push(Item {
                    slot: slot as u8,
                    label: label.to_owned(),
                    property: int(9 + slot)?,
                });
            }
            Command::Select(Menu {
                items,
                cancel: int(18)? == 1,
                focused: 0,
                pointer: None,
                prompt: None,
                cancel_result: None,
            })
        }
        2080 | 2081 | 7000 => {
            let (prompt, choices, cancel): (_, &[(u8, &str)], _) = if id == 7000 {
                let title = svc.resolve(arg(1)?);
                let body = svc.resolve(arg(0)?);
                let t = if title.is_empty() {
                    body.to_owned()
                } else {
                    format!("{title}\n{body}")
                };
                match int(2)? & 15 {
                    0 => (t, &[(1, "OK")], Some(1)),
                    1 => (t, &[(1, "OK"), (2, "Cancel")], Some(2)),
                    2 => (t, &[(3, "Abort"), (4, "Retry"), (5, "Ignore")], None),
                    3 => (t, &[(6, "Yes"), (7, "No"), (2, "Cancel")], Some(2)),
                    4 => (t, &[(6, "Yes"), (7, "No")], None),
                    5 => (t, &[(4, "Retry"), (2, "Cancel")], Some(2)),
                    6 => (
                        t,
                        &[(2, "Cancel"), (10, "Try again"), (11, "Continue")],
                        Some(2),
                    ),
                    n => bail!("unknown Bruns dialog type {n}"),
                }
            } else {
                let t = if id == 2080 {
                    "終了しますか？"
                } else {
                    svc.resolve(arg(0)?)
                };
                (t.to_owned(), &[(1, "Yes"), (0, "No")], Some(0))
            };
            ensure!(
                prompt.len() <= userfunc::MAX_MESSAGE,
                "Bruns prompt too long"
            );
            let focused = if id == 7000 {
                ((int(2)? >> 8) & 3) as usize
            } else {
                1
            };
            Command::Select(Menu {
                items: choices
                    .iter()
                    .map(|&(slot, label)| Item {
                        slot,
                        label: label.into(),
                        property: 0,
                    })
                    .collect(),
                cancel: cancel.is_some(),
                focused: focused.min(choices.len() - 1),
                pointer: None,
                prompt: Some(prompt),
                cancel_result: cancel,
            })
        }
        // Mode 2 disables the normal skip edge at 0x52e38.
        2090 => Command::Movie(
            asset(true)?,
            int(1)? != 2,
            sound::movie_gain(&svc.flags, 100),
        ),
        2091 => Command::StopMovie,
        2092 => Command::MovieGain(sound::movie_gain(&svc.flags, int(0)?)),
        _ => bail!("unknown Bruns visual command {id}"),
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Picture {
    asset: String,
    uv: Option<[f32; 4]>,
}
impl Picture {
    fn layer(&self, id: u32, [w, h]: [u32; 2]) -> Json {
        json!({"op":"put","layer":{"id":id,"visible":id!=BACK,"order":[0,id],"rect":[0,0,w,h],"paint":{"kind":"image","asset":self.asset},"uv":self.uv}})
    }
    pub(crate) fn uv(
        [x, y, w, h]: [i32; 4],
        [width, height]: [u32; 2],
    ) -> Result<Option<[f32; 4]>> {
        if x < 0 {
            return Ok(None);
        }
        ensure!(
            y >= 0 && w > 0 && h > 0 && width > 0 && height > 0,
            "invalid Bruns image crop"
        );
        let right = x.checked_add(w).context("Bruns crop overflow")?;
        let bottom = y.checked_add(h).context("Bruns crop overflow")?;
        ensure!(
            right as u32 <= width && bottom as u32 <= height,
            "Bruns crop outside image"
        );
        Ok(Some([
            x as f32 / width as f32,
            y as f32 / height as f32,
            right as f32 / width as f32,
            bottom as f32 / height as f32,
        ]))
    }
}
// 1015f210 / 1015f260 share the curve selector for geometry and tint.
fn shape(curve: i32) -> ProgressShape {
    match curve {
        1 | 2 => ProgressShape::Power {
            exponent: 3.,
            direction: if curve == 1 {
                ProgressDirection::Out
            } else {
                ProgressDirection::In
            },
        },
        _ => ProgressShape::Linear,
    }
}

pub(crate) struct ImageEffect {
    kind: i32,
    direction: i32,
    curve: i32,
    blend: bool,
}

impl ImageEffect {
    // 1015c170 builds the offscreen or collapsed endpoint. The old
    // rectangle travels towards the opposite edge on paired effects.
    fn tracks(&self, out: &mut Vec<Json>, canvas: [u32; 2], ms: u64, old: bool) {
        let id = if old { FRONT } else { BACK };
        let mut track = |property: &str, mut a: f32, mut b: f32| {
            if a == b {
                return;
            }
            if old {
                std::mem::swap(&mut a, &mut b);
            }
            out.push(json!({"op":"begin_motion","id":id,"track":{
                "property":property,"from":a,"to":b,"duration":ms,
                "easing":{"progress":{"shape":shape(self.curve)}}}}));
        };
        if self.kind == 10 || self.blend {
            track("opacity", 0., 255.);
        }
        if self.kind == 10 {
            return;
        }
        let vector = match self.direction {
            d @ 1..=9 => [(d - 1) % 3 - 1, 1 - (d - 1) / 3],
            _ => [0, 0],
        };
        for i in 0..2 {
            let sign = if old { -vector[i] } else { vector[i] };
            let extent = canvas[i] as f32;
            let pos = ["x", "y"][i];
            if self.kind <= 21 {
                track(pos, sign as f32 * extent, 0.);
            } else if sign != 0 || vector == [0, 0] {
                let start = match sign {
                    -1 => 0.,
                    1 => extent,
                    _ => (canvas[i] / 2) as f32,
                };
                track(pos, start, 0.);
                track(["scale_x", "scale_y"][i], 0., 1.);
            }
        }
    }
}

const FULL: [f32; 4] = [0., 0., 1., 1.];
#[derive(Debug, Serialize, Deserialize)]
struct CropMotion {
    from: [f32; 4],
    duration: u64,
    curve: i32,
}

#[derive(Debug, Serialize, Deserialize)]
struct Wait {
    #[serde(default)]
    overlay: bool,
    #[serde(default)]
    crop: Option<CropMotion>,
    #[serde(default)]
    color_layer: bool,
    until: u64,
    mode: i32,
    fade: bool,
}
#[derive(Debug, Serialize, Deserialize)]
struct Movie {
    surface: String,
    skip: bool,
    visible: bool,
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Presentation {
    picture: Option<Picture>,
    wait: Option<Wait>,
    menu: Option<Menu>,
    movie: Option<Movie>,
}
pub(crate) fn send(h: &mut dyn HostServices, id: ClientId, layers: Vec<Json>) -> Result<()> {
    if !layers.is_empty() {
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":layers}))?)?;
    }
    Ok(())
}
// Native FOFI (100) overlays a constant color. SHAKE (101) uses the
// numeric keypad vectors at 0x5d670. Let the shared easing curve sample it.
pub fn special(
    out: &mut Vec<Json>,
    id: u32,
    canvas: [u32; 2],
    kind: i32,
    ms: u64,
    [p, q, r]: [i32; 3],
) -> Result<()> {
    let ease = |cycles: f64| json!({"progress":{"shape":{"kind":"cosine","radians":cycles*std::f64::consts::TAU}}});
    match kind {
        100 => {
            let [w, h] = canvas;
            let color = [p.clamp(0, 255), q.clamp(0, 255), r.clamp(0, 255), 255];
            out.push(
                json!({"op":"put","layer":{"id":id+1,"parent":id,"order":[0,id+1],
                "rect":[0,0,w,h],"opacity":0,"paint":{"kind":"solid","color":color}}}),
            );
            out.push(json!({"op":"begin_motion","id":id+1,
                "track":{"property":"opacity","duration":ms,"from":0,"to":255,"easing":ease(1.)}}));
        }
        101 => {
            ensure!(
                (1..=9).contains(&p) && p != 5,
                "invalid Bruns shake direction {p}"
            );
            for (property, sign) in [("x", (p - 1) % 3 - 1), ("y", 1 - (p - 1) / 3)] {
                if sign != 0 {
                    out.push(json!({"op":"begin_motion","id":id,
                        "track":{"property":property,"duration":ms,"from":0,"to":sign*q.clamp(-65536,65536),"easing":ease(r.clamp(1,100) as f64)}}));
                }
            }
        }
        _ => bail!("unsupported Bruns image effect {kind}"),
    }
    Ok(())
}
impl Presentation {
    pub fn valid(&self) -> bool {
        self.menu.as_ref().is_none_or(|m| {
            m.items.len() <= 8
                && m.prompt
                    .as_ref()
                    .is_none_or(|t| t.len() <= userfunc::MAX_MESSAGE)
                && m.focused < m.items.len()
                && m.items.iter().all(|i| {
                    (i.slot < 8 || m.prompt.is_some() && i.slot <= 11)
                        && i.label.len() <= userfunc::MAX_MESSAGE
                })
        }) && self.wait.as_ref().is_none_or(|w| {
            (0..=3).contains(&w.mode)
                && self.picture.is_some()
                && w.crop.as_ref().is_none_or(|c| {
                    (1..=600_000).contains(&c.duration)
                        && c.from.iter().all(|v| (0.0..=1.0).contains(v))
                        && c.from[0] < c.from[2]
                        && c.from[1] < c.from[3]
                })
        }) && self
            .movie
            .as_ref()
            .is_none_or(|m| VfsPath::new(Mount::Asset, &m.surface).is_ok())
            && self
                .picture
                .as_ref()
                .is_none_or(|p| VfsPath::new(Mount::Asset, &p.asset).is_ok())
    }
    pub fn withdraw(&mut self, canvas: [u32; 2], out: &mut Vec<Json>) {
        out.extend(self.finish(canvas));
        if self.picture.is_some() {
            out.push(json!({"op":"remove","id":FRONT}));
        }
    }
    pub fn republish(&mut self, canvas: [u32; 2], out: &mut Vec<Json>) {
        self.wait = None;
        if let Some(pic) = &self.picture {
            out.push(pic.layer(FRONT, canvas));
        }
    }
    pub fn playing(&self) -> bool {
        self.wait.is_some()
    }
    pub fn blocking(&self) -> bool {
        self.menu.is_some()
            || self.movie.is_some()
            || self.wait.as_ref().is_some_and(|w| w.mode != 0)
    }
    fn finish(&mut self, canvas: [u32; 2]) -> Vec<Json> {
        let (Some(wait), Some(pic)) = (self.wait.take(), &self.picture) else {
            return Vec::new();
        };
        if wait.color_layer {
            return vec![json!({"op":"remove","id":BACK})];
        }
        let mut out = Vec::new();
        if wait.fade {
            out.push(json!({"op":"end_crossfade","id":FRONT}));
        }
        if wait.overlay || wait.fade {
            out.push(json!({"op":"remove","id":BACK}));
        }
        // Replacing the outgoing layer also retires its retained tracks.
        out.push(pic.layer(FRONT, canvas));
        out
    }
    fn stop_movie(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if let Some(m) = &self.movie {
            if m.visible {
                send(h, id, vec![json!({"op":"remove","id":MOVIE})])?;
            }
            h.media_request(id, MediaRequest::Remove { id: MOVIE })?;
            self.movie = None;
        }
        Ok(())
    }
    pub fn submit(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        command: Command,
        canvas: [u32; 2],
    ) -> Result<Option<VmYield>> {
        match command {
            Command::Image {
                asset,
                crop,
                effect,
                ms,
                mode,
            } => {
                let asset = asset
                    .or_else(|| self.picture.as_ref().map(|p| p.asset.clone()))
                    .context("Bruns crop without a background")?;
                let uv = if crop[0] < 0 {
                    None
                } else {
                    Picture::uv(crop, h.image_size(id, &asset)?)?
                };
                let pic = Picture { asset, uv };
                let mut layers = self.finish(canvas);
                let fade =
                    effect.kind == 10 && self.picture.is_some() && !matches!(effect.curve, 1 | 2);
                let overlay = !fade && matches!(effect.kind, 10 | 20..=23);
                let mut crop = None;
                if fade {
                    layers.push(pic.layer(BACK, canvas));
                    layers.push(
                        json!({"op":"begin_crossfade","id":FRONT,"source":BACK,"duration_ms":ms}),
                    );
                } else if overlay {
                    let mut layer = pic.layer(BACK, canvas);
                    layer["layer"]["visible"] = json!(true);
                    layers.push(layer);
                    effect.tracks(&mut layers, canvas, ms, false);
                    if matches!(effect.kind, 21 | 23) && self.picture.is_some() {
                        effect.tracks(&mut layers, canvas, ms, true);
                    }
                } else if effect.kind == 201 {
                    crop = Some(CropMotion {
                        from: self.picture.as_ref().and_then(|p| p.uv).unwrap_or(FULL),
                        duration: ms,
                        curve: effect.curve,
                    });
                } else {
                    layers.push(pic.layer(FRONT, canvas));
                }
                send(h, id, layers)?;
                self.picture = Some(pic);
                if ms > 0 {
                    self.wait = Some(Wait {
                        color_layer: false,
                        overlay,
                        crop,
                        until: h.now_ms().saturating_add(ms),
                        mode,
                        fade,
                    });
                    if mode != 0 {
                        return Ok(Some(VmYield::BudgetExhausted));
                    }
                }
            }
            Command::Effect([kind, ms, mode, p, q, r]) => {
                ensure!(self.picture.is_some(), "Bruns effect without background");
                let duration = planes::timing(ms, mode)?;
                let mut out = self.finish(canvas);
                if duration > 0 {
                    special(&mut out, FRONT, canvas, kind, duration, [p, q, r])?;
                    self.wait = Some(Wait {
                        color_layer: kind == 100,
                        overlay: false,
                        crop: None,
                        fade: false,
                        mode,
                        until: h.now_ms().saturating_add(duration),
                    });
                }
                send(h, id, out)?;
                if duration > 0 && mode != 0 {
                    return Ok(Some(VmYield::BudgetExhausted));
                }
            }
            Command::Finish => send(h, id, self.finish(canvas))?,
            Command::Clear => {
                let mut layers = vec![];
                self.withdraw(canvas, &mut layers);
                self.picture = None;
                send(h, id, layers)?;
            }
            Command::Select(menu) => {
                send(h, id, menu.layers(canvas, false))?;
                self.menu = Some(menu);
                return Ok(Some(VmYield::WaitForInput));
            }
            Command::Movie(asset, skip, gain) => {
                let surface = h.media_request(
                    id,
                    MediaRequest::Play {
                        id: MOVIE,
                        asset,
                        looping: false,
                        audio: true,
                        gain,
                    },
                )?;
                self.movie = Some(Movie {
                    surface: surface.relative().to_owned(),
                    skip,
                    visible: false,
                });
                return Ok(Some(VmYield::BudgetExhausted));
            }
            Command::MovieGain(gain) => {
                if self.movie.is_some() {
                    h.media_request(id, MediaRequest::SetGain { id: MOVIE, gain })?;
                }
            }
            Command::StopMovie => self.stop_movie(h, id)?,
        }
        Ok(None)
    }
    pub fn poll(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        input: InputFrame,
        edge: u64,
        canvas: [u32; 2],
        reflag: &mut i32,
    ) -> Result<Option<VmYield>> {
        if let Some(w) = &self.wait {
            if h.now_ms() >= w.until || matches!(w.mode, 1 | 3) && edge & ADVANCE != 0 {
                send(h, id, self.finish(canvas))?;
            } else {
                if let Some(c) = &w.crop {
                    let pic = self.picture.as_ref().context("missing Bruns crop source")?;
                    let to = pic.uv.unwrap_or(FULL);
                    let elapsed = c
                        .duration
                        .saturating_sub(w.until.saturating_sub(h.now_ms()));
                    let t = shape(c.curve).apply(elapsed as f64 / c.duration as f64) as f32;
                    let uv: [f32; 4] = std::array::from_fn(|i| c.from[i] + (to[i] - c.from[i]) * t);
                    let mut layer = pic.layer(FRONT, canvas);
                    layer["layer"]["uv"] = json!(uv);
                    send(h, id, vec![layer])?;
                }
                if w.mode != 0 {
                    return Ok(Some(VmYield::BudgetExhausted));
                }
            }
        }
        if let Some(menu) = &mut self.menu {
            let before = menu.focused;
            if let Some(answer) = menu.input([input.pointer_x, input.pointer_y], edge, canvas) {
                send(h, id, menu.layers(canvas, true))?;
                self.menu = None;
                *reflag = answer;
            } else {
                if before != menu.focused {
                    send(h, id, menu.layers(canvas, false))?
                }
                return Ok(Some(VmYield::WaitForInput));
            }
        }
        if let Some(m) = &mut self.movie {
            let info = h.media_info(id, MOVIE)?;
            if matches!(
                info.phase,
                MediaPhase::Ended | MediaPhase::Stopped | MediaPhase::Failed
            ) || m.skip && edge & (ADVANCE | CANCEL) != 0
            {
                self.stop_movie(h, id)?;
                ensure!(
                    info.phase != MediaPhase::Failed,
                    "Bruns movie decoding failed"
                );
            } else {
                if info.published_frames > 0 && !m.visible {
                    let [w, height] = canvas;
                    send(
                        h,
                        id,
                        vec![
                            json!({"op":"put","layer":{"id":MOVIE,"order":[300,MOVIE],"rect":[0,0,w,height],"paint":{"kind":"image","asset":m.surface}}}),
                        ],
                    )?;
                    m.visible = true;
                }
                return Ok(Some(VmYield::BudgetExhausted));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Result as Io,
        service::{FileSystem, MediaInfo},
    };
    const CLIENT: ClientId = ClientId(17);
    #[derive(Default)]
    struct Host {
        scene: crysirror_scene::layer::LayerSystem,
        now: u64,
        frames: u64,
        failed: bool,
        layers: Vec<Json>,
        ui: Vec<Json>,
        media: Vec<MediaRequest>,
    }
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
    }
    impl HostServices for Host {
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn submit(&mut self, _: ClientId, _: &[crysirror_core::state::Command]) -> Io<()> {
            unreachable!()
        }
        fn submit_engine(&mut self, id: ClientId, schema: u32, data: &[u8]) -> Io<()> {
            assert_eq!((id, schema), (CLIENT, 1));
            let batch: Json = serde_json::from_slice(data).unwrap();
            if let Some(ops) = batch.get("ui") {
                let _: Vec<crysirror_scene::ui::UiCommand> =
                    serde_json::from_value(ops.clone()).unwrap();
                self.ui.extend_from_slice(ops.as_array().unwrap());
                return Ok(());
            }
            let batch_ops: Vec<crysirror_scene::layer::LayerCommand> =
                serde_json::from_value(batch["layers"].clone()).unwrap();
            self.scene.apply_batch(id, &batch_ops).unwrap();
            self.layers
                .extend_from_slice(batch["layers"].as_array().unwrap());
            Ok(())
        }
        fn image_size(&mut self, id: ClientId, path: &str) -> Io<[u32; 2]> {
            assert_eq!((id, path), (CLIENT, "image/grp0200.png"));
            Ok([800, 600])
        }
        fn audio_playing(&self, id: ClientId, channel: u32) -> Io<bool> {
            assert_eq!(id, CLIENT);
            Ok(self.now <= (channel as u64) * 50)
        }
        fn media_request(&mut self, id: ClientId, r: MediaRequest) -> Io<VfsPath> {
            assert_eq!(id, CLIENT);
            self.media.push(r);
            VfsPath::new(Mount::Asset, "__surface/789")
        }
        fn media_info(&self, id: ClientId, movie: u32) -> Io<MediaInfo> {
            assert_eq!((id, movie), (CLIENT, MOVIE));
            Ok(MediaInfo {
                phase: if self.failed {
                    MediaPhase::Failed
                } else {
                    MediaPhase::Playing
                },
                position_ms: self.now,
                published_frames: self.frames,
                paused: false,
                frame_ms: 33,
                size: Some([640, 480]),
                duration_ms: None,
            })
        }
    }
    fn program(body: &str) -> Player {
        let mut p = Player::new(CLIENT, Config::from_settings("scene".into(), None).unwrap());
        let src = format!("(a3:define-set (0 0) {body})");
        p.scene = Some((0, a3::parse(src.as_bytes()).unwrap()));
        p
    }
    fn input(buttons_pressed: u64) -> InputFrame {
        InputFrame {
            buttons_down: 0,
            buttons_pressed,
            pointer_x: -1,
            pointer_y: -1,
        }
    }
    #[test]
    fn window_and_cursor_commands_use_host_schema() {
        let mut p = program(
            r#"
            (a3:call-user-func 6006 1)
            (a3:call-user-func 8000 0)
            (a3:call-user-func 8001 -1)
            (a3:call-user-func 30001)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(h.ui.len(), 6);
        assert_eq!(h.ui[0]["enabled"], true);
        assert_eq!(h.ui[1]["visible"], false);
        assert_eq!(h.ui[2]["cursor"]["shape"], "default");
        assert_eq!(h.ui[5]["foreground"], true);
    }
    #[test]
    fn stream_animation_uses_frame_timing_loops_and_resume() {
        let mut h = Host::default();
        let cfg=Config::from_settings("scene".into(),Some(br#"(:resource (:streamanime-basedir "anim") (:streamanime-basename "cut") (:streamanime-num-digits 3) (:streamanime-extension "cfg"))"#)).unwrap();
        assert_eq!(cfg.settings.stream_path(10).unwrap(), "anim/cut010.cfg");
        let mut g = gl::Graphics::default();
        let run = |g: &mut gl::Graphics, h: &mut Host, op: i32, args: &[i32]| {
            let v = args.iter().map(|n| vm::Value::Int(*n)).collect::<Vec<_>>();
            assert_eq!(g.apply(h, CLIENT, &cfg, op, &v).unwrap(), 0);
        };
        let stream = a3::stream(
            br#"((image-basename "image/grp") (image-num-digits 4)
            (image-extension "png") (loop-index 1)
            (piclist (((url 200) (rect 0 0 200 300) (waittime 20))
                      ((url 200) (rect 200 0 200 300) (waittime 30))
                      ((url "image/grp0200.png") (rect 400 0 200 300) (waittime 40)))))"#,
        )
        .unwrap();
        run(&mut g, &mut h, 1000, &[9, 1, 800, 600]);
        g.attach(&mut h, CLIENT, 9, 22, stream).unwrap();
        run(&mut g, &mut h, 1020, &[1, 9, 22]);
        run(&mut g, &mut h, 1011, &[1, 22, 1]);
        run(&mut g, &mut h, 1010, &[1, 22, 3]);
        assert!(!g.playing());
        run(&mut g, &mut h, 1001, &[1, 9]);
        assert!(g.playing());
        let left = |h: &Host| h.layers.last().unwrap()["layer"]["uv"][0].as_f64().unwrap();
        assert_eq!(left(&h), 0.);
        h.now = 50;
        g.poll(&mut h, CLIENT, 0).unwrap();
        assert_eq!(left(&h), 0.5);
        let bytes = serde_json::to_vec(&g).unwrap();
        let mut g: gl::Graphics = serde_json::from_slice(&bytes).unwrap();
        assert!(g.valid());
        h.now = 90 + 70 * 4000;
        g.poll(&mut h, CLIENT, 0).unwrap();
        assert_eq!(left(&h), 0.25);
        run(&mut g, &mut h, 1010, &[2, 22, 0]);
        assert!(!g.playing());
        h.now += 500;
        g.poll(&mut h, CLIENT, 0).unwrap();
        assert_eq!(left(&h), 0.25);
        run(&mut g, &mut h, 1010, &[2, 22, 1]);
        h.now += 30;
        g.poll(&mut h, CLIENT, 0).unwrap();
        assert_eq!(left(&h), 0.5);
        run(&mut g, &mut h, 1010, &[2, 22, 2]);
        assert_eq!(left(&h), 0.);
        run(&mut g, &mut h, 1011, &[2, 22, 0]);
        run(&mut g, &mut h, 1010, &[2, 22, 3]);
        h.now += 90;
        g.poll(&mut h, CLIENT, 0).unwrap();
        assert!(!g.playing());
        assert_eq!(left(&h), 0.5);
        run(&mut g, &mut h, 1009, &[22]);
        assert!(g.valid());
    }
    #[test]
    fn malformed_streams_are_rejected() {
        for bad in [
            r#"(piclist ((url "../bad.png") (waittime 3)))"#,
            r#"(loop-index 1)(piclist ((url "good.png") (waittime 1)))"#,
            r#"(piclist ((url "good.png")))"#,
            r#"(piclist ((url 14) (waittime 20)))"#,
        ] {
            assert!(a3::stream(bad.as_bytes()).is_err(), "{bad}");
        }
    }
    #[test]
    fn gl_pending_commit_alias_and_vram_commands() {
        let mut p = program(
            r#"
            (a3:call-user-func 1000 9 2 800 600)
            (a3:call-user-func 1008 9 22 200 1 1)
            (a3:call-user-func 1030 2 22 2 3 4 500)
            (a3:call-user-func 1031 22 200 150 400 300 20 10 160 90 0 0 255 255 255 128 0)
            (a3:call-user-func 1001 1 9)
            (a3:call-user-func 1016 2 2 22 0)
            (a3:call-user-func 1008 9 22 200 1 1)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(p.state.reflag, -1);
        assert!(p.state.read_marks.contains(&(1, 200)));
        assert_eq!(h.layers.len(), 4);
        assert_eq!(
            h.layers[0]["layer"]["paint"]["color"],
            json!([2, 3, 4, 255])
        );
        assert_eq!(h.layers[1]["layer"]["rect"], json!([20, 10, 160, 90]));
        assert_eq!(h.layers[1]["layer"]["uv"], json!([0.25, 0.25, 0.75, 0.75]));
        assert_eq!(h.layers[1]["layer"]["opacity"], 128);
        assert_eq!(h.layers[2]["layer"]["visible"], false);
        let copy: vm::State = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
        assert!(copy.valid());
        assert!(copy.services.gl.detached(2, 22).unwrap().is_some());
        assert!(copy.services.gl.detached(2, 9).unwrap().is_none());
    }
    #[test]
    fn configured_button_text_animation_and_title_start() {
        let cfg = Config::from_settings(
            "scene".into(),
            Some(
                br#"
            (:script (:initial-script 9000))
            (:parts
              (10 (type . button) (size . (100 50))
                (pic0 . ((url . "image/grp0200.png")(rect . (0 0 100 50))))
                (pic1 . ((url . "image/grp0200.png")(rect . (100 0 100 50)))))
              (11 (type . text) (fontsize . 24) (fontcolor . (1 2 3)) (string . "Play"))
              (12 (type . animation) (piclist . (
                ((url . "image/grp0200.png")(rect . (0 0 200 50))(waittime . 50))
                ((url . "image/grp0200.png")(rect . (200 0 200 50)))))) )
        "#,
            ),
        )
        .unwrap();
        let mut p = Player::new(CLIENT, cfg);
        assert!(p.state.profile.system);
        p.scene = Some((
            9000,
            a3::parse(
                br#"
          (a3:define-set (0 0)
            (a3:call-user-func 2123 0 10 1 10 10 44 255 1)
            (a3:call-user-func 2123 1 11 1 10 60 45 255 0)
            (a3:call-user-func 2123 2 12 1 10 80 46 255 0)
            (a3:call-user-func 2131 0 2 310)
            (a3:call-user-func 4000 4 -1 0)
            (a3:call-user-func 6002 0 0))
        "#,
            )
            .unwrap(),
        ));
        let mut h = Host::default();
        let mut cursor = input(0);
        cursor.pointer_x = 20;
        cursor.pointer_y = 20;
        p.tick(&mut h, cursor, 100).unwrap();
        assert_eq!(h.layers[0]["layer"]["order"], json!([220, 44]));
        assert_eq!(h.layers[0]["layer"]["opacity"], 255);
        assert_eq!(h.layers[2]["layer"]["paint"]["text"], "Play");
        assert_eq!(
            h.layers[2]["layer"]["paint"]["color"],
            json!([1, 2, 3, 255])
        );
        assert!(p.state.valid());
        h.now = 50;
        p.tick(&mut h, cursor, 100).unwrap();
        assert_eq!(h.layers[4]["layer"]["uv"][0], 0.25);
        h.now = 100;
        p.tick(&mut h, cursor, 100).unwrap();
        assert_eq!(h.layers[5]["layer"]["uv"][0], 0.125);
        assert_eq!(h.layers[6]["layer"]["uv"][0], 0.);
        cursor.buttons_pressed = buttons::MOUSE_LEFT;
        p.tick(&mut h, cursor, 1).unwrap();
        assert_eq!(p.state.frame.scene, 0);
        assert!(!p.state.profile.system);
    }
    #[test]
    fn system_menu_save_and_load_keep_user_continuation() {
        use vm::Value::{Int as I, Text as T};
        let mut p = program(
            r#"(a3:call-user-func 2021 1)
            (a3:send-string "Before" 20)(a3:send-string wait-w 21)
            (a3:send-string "After" 22)(a3:send-string wait-e 23)"#,
        );
        p.state.config.scene = 9010;
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        let before = p.state.frame.pc;
        p.tick(&mut h, input(buttons::MOUSE_RIGHT), 100).unwrap();
        assert_eq!(p.state.frame.scene, 9005);
        assert!(p.state.profile.system);
        p.profile_call(&mut h, 6003, &[I(2), I(0)]).unwrap();
        assert_eq!(p.state.frame.scene, 9006);
        p.profile_call(&mut h, 4201, &[I(1), I(1), I(5), T("first".into())])
            .unwrap();
        assert!(p.resume_user(&mut h).unwrap());
        assert_eq!(p.state.frame.pc, before);
        assert!(p.state.waiting);
        p.tick(&mut h, input(buttons::ENTER), 100).unwrap();
        assert_eq!(p.state.message, "BeforeAfter");
        p.enter_menu(9002).unwrap();
        p.profile_call(&mut h, 4202, &[I(1)]).unwrap();
        assert_eq!(p.state.frame.scene, 9002);
        assert_eq!(p.state.reflag, 1);
        p.profile_call(&mut h, 6002, &[I(-1), I(0)]).unwrap();
        assert_eq!(p.state.message, "Before");
        assert_eq!(p.state.frame.pc, before);
        assert!(!p.state.profile.system);
        assert!(p.state.valid());
    }
    #[test]
    fn message_controls_markup_and_diagnostics() {
        let mut p = program(
            r#"(a3:call-user-func 2021 1)
          (a3:send-string "$N[$BExample$K]" 1)
          (a3:send-string "Text#R$N" 1)
          (a3:send-string wait-w 2)"#,
        );
        p.state.config=Config::from_settings("scene".into(),Some(br##"
          (:parts (3 (type . image) (url . "#40,50,60") (size . (40 20))))
          (:message-window (window-position-x . 40)(window-position-y . 390)
            (window-width . 720)(window-height . 200)(window-bg-imageUrl . "image/grp0200.png")
            (ta-font-size . 28)(ta-offset-x . 10)(ta-offset-y . 32)
            (cp-0-offset-x . 90)(cp-0-offset-y . 0)(cp-0-parts . 3)(cp-0-event . "*cascade*0")
            (cp-c0-0-offset-x . 90)(cp-c0-0-offset-y . 20)(cp-c0-0-parts . 3)(cp-c0-0-event . "save"))
          "##)).unwrap();
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        assert_eq!(p.state.message, "[Example]Text\n");
        assert_eq!(h.layers[0]["layer"]["rect"], json!([40, 390, 720, 200]));
        assert_eq!(h.layers[1]["layer"]["paint"]["size"], 28);
        let data: Json = serde_json::from_slice(&p.diagnostics()).unwrap();
        assert_eq!(data["scene"], 0);
        assert_eq!(data["pc"], 4);
        assert_eq!(data["waiting"], true);
        assert_eq!(data["message_visible"], true);
        assert!(!data.to_string().contains("Example"));
        let mut click = input(buttons::MOUSE_LEFT);
        click.pointer_x = 131;
        click.pointer_y = 391;
        p.tick(&mut h, click, 100).unwrap();
        assert_eq!(p.state.services.cascade, Some(0));
        click.pointer_y = 411;
        p.tick(&mut h, click, 100).unwrap();
        assert_eq!(p.state.frame.scene, 9006);
        assert!(p.resume_user(&mut h).unwrap());
        assert!(p.state.waiting);
        assert_eq!(p.state.services.cascade, None);
    }
    #[test]
    fn solid_fill_button_separates_highlight_and_confirm() {
        let mut p = program(
            "(a3:call-user-func 2123 1 11 1 5 5 3 255)
            (a3:call-user-func 2131 1 1 100)
            (a3:call-user-func 2131 1 2 200)
            (a3:call-user-func 4000 4 -1 0)
            (a3:eval-noeffect (a3:assign-acc (a3:idref-reflag)))
            (a3:call-user-func 4000 4 -1 0)",
        );
        p.state.config = Config::from_settings(
            "scene".into(),
            Some(
                br##"(:parts
           (11 (type . button)(size . (100 100))
             (pic0 . ((url . "#12,34,56")))
             (pic1 . ((url . "#88,99,100")))))"##,
            ),
        )
        .unwrap();
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        assert_eq!(
            h.layers[0]["layer"]["paint"]["color"],
            json!([12, 34, 56, 255])
        );
        let mut event = input(0);
        event.pointer_x = 6;
        event.pointer_y = 6;
        p.tick(&mut h, event, 100).unwrap();
        assert_eq!(p.state.acc, 100);
        event.buttons_pressed = buttons::MOUSE_LEFT;
        p.tick(&mut h, event, 100).unwrap();
        assert_eq!(
            h.layers[1]["layer"]["paint"]["color"],
            json!([88, 99, 100, 255])
        );
        assert_eq!(p.state.reflag, 200);
        assert!(p.state.valid());
    }
    #[test]
    fn event_mask_waits_for_audio_completion() {
        for (mask, now, code) in [(1024, 1, 25), (2048, 51, 26), (3072, 51, 26)] {
            let mut h = Host::default();
            let mut p = program(&format!("(a3:call-user-func 4000 {mask} -1 0)"));
            p.tick(&mut h, input(0), 100).unwrap();
            assert!(matches!(
                p.tick(&mut h, input(0), 100).unwrap(),
                VmYield::BudgetExhausted
            ));
            h.now = now;
            assert!(matches!(
                p.tick(&mut h, input(0), 100).unwrap(),
                VmYield::Halted
            ));
            assert_eq!(p.state.reflag, code);
        }
    }
    #[test]
    fn raw_keyboard_and_pointer_records() {
        let mut p = program("(a3:call-user-func 4000 24576 -1 0)");
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        p.tick(&mut h, input(buttons::ENTER), 100).unwrap();
        assert_eq!(p.state.reflag, 0x10000 + 4 * 13 + 1);
        assert_eq!(
            packed_event(0x2000, 0, buttons::ENTER, false),
            Some(0x10000 + 4 * 13)
        );
        assert_eq!(
            packed_event(0x4000, buttons::MOUSE_RIGHT, 0, false),
            Some(0x26422)
        );
        assert_eq!(
            packed_event(0x4000, 0, buttons::MOUSE_RIGHT, false),
            Some(0x26421)
        );
        assert_eq!(
            packed_event(0x4000, buttons::WHEEL_UP, 0, false),
            Some(0x27008)
        );
        assert_eq!(packed_event(0x4000, 0, 0, true), Some(0x26404));
    }
    #[test]
    fn clear_background_and_windows_movie_path() {
        let mut p = program(
            r#"(a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
            (a3:call-user-func 2000 -1 -1 0 0 0 0 0 0)
            (a3:call-user-func 2090 "movie\intro.mpg" 0)"#,
        );
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        assert_eq!(h.layers[1], json!({"op":"remove","id":FRONT}));
        assert!(matches!(&h.media[0],MediaRequest::Play{asset,..} if asset=="movie/intro.mpg"));
    }
    #[test]
    fn part_event_is_payload_and_secondary_mouse_is_class_18() {
        let mut p = program(
            r#"
          (a3:call-user-func 2053 7 "image/grp0200.png" 1 3 4 200 9 1)
          (a3:call-user-func 2061 7 1 500)
          (a3:call-user-func 4000 4 -1 0)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::WaitForInput
        ));
        let mut click = input(buttons::MOUSE_LEFT);
        click.pointer_x = 20;
        click.pointer_y = 22;
        p.tick(&mut h, click, 100).unwrap();
        assert_eq!(p.state.reflag, 500);
        let mut p = program("(a3:call-user-func 4000 2 -1 0)");
        p.tick(&mut h, input(0), 100).unwrap();
        p.tick(&mut h, input(buttons::MOUSE_RIGHT), 100).unwrap();
        assert_eq!(p.state.reflag, 18);
    }
    #[test]
    fn background_flash_is_removed_and_nonblocking_fader_signals() {
        let mut p = program(
            r#"
            (a3:call-user-func 2000 200 -1 0 0 0 0 0 0 0 0 0)
            (a3:call-user-func 2001 100 300 1 5 7 9)
            (a3:call-user-func 2151 10 20 30 255 50 0)
            (a3:call-user-func 4000 32768 -1 0)"#,
        );
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        assert_eq!(
            h.layers[1]["layer"]["paint"]["color"],
            json!([5, 7, 9, 255])
        );
        p.tick(&mut h, input(ADVANCE), 100).unwrap();
        assert_eq!(h.layers[3], json!({"op":"remove","id":11}));
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::BudgetExhausted
        ));
        h.now = 51;
        p.tick(&mut h, input(0), 100).unwrap();
        assert_eq!(p.state.reflag, 42);
    }
    #[test]
    fn part_group_lifetimes_and_history_actions() {
        let mut p = program(
            r#"
          (a3:call-user-func 2023)
          (a3:call-user-func 2053 7 "image/grp0200.png" 1 3 4 200 9 1)
          (a3:call-user-func 2123 7 "image/grp0200.png" 1 8 4 100 4 0)
          (a3:call-user-func 2103 0)
          (a3:call-user-func 4301 "Example" 8 5 100)
          (a3:call-user-func 4320 0 1 7 8)
          (a3:call-user-func 2054 7 7)
          (a3:call-user-func 2103 1)
          (a3:call-user-func 2120)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(h.layers[0]["layer"]["rect"], json!([3, 4, 800, 600]));
        assert_eq!(h.layers[2]["layer"]["visible"], false);
        assert_eq!(h.layers[4]["layer"]["paint"]["text"], "Example");
        assert_eq!(h.layers[5], json!({"op":"remove","id":101}));
        assert_eq!(h.layers[6], json!({"op":"remove","id":100}));
        assert_eq!(h.layers[7]["layer"]["visible"], true);
        assert_eq!(h.layers[8], json!({"op":"remove","id":102}));
    }
    #[test]
    fn cell_pairs_fade_completion_and_snapshot() {
        let mut p = program(
            r#"
          (a3:call-user-func 2010 42 200 1 3 4 320 400 -1 0 0 0 200 9 0 0 0 0 0 0 0)
          (a3:call-user-func 2012 42 34 0 5 6 0 0 0 0 0 0 140 0 0 0 0 0 0)
          (a3:call-user-func 2071 10 255 0 100 100 2)
          (a3:call-user-func 2015)
          (a3:call-user-func 2070)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::BudgetExhausted
        ));
        assert_eq!(h.layers[1]["layer"]["rect"], json!([5, 6, 320, 400]));
        assert_eq!(h.layers[1]["layer"]["opacity"], 140);
        assert_eq!(h.layers[1]["layer"]["order"], json!([10, 9]));
        assert_eq!(h.layers[2]["layer"]["opacity"], 100);
        let restored: vm::State = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
        assert!(restored.valid());
        assert!(matches!(
            p.tick(&mut h, input(ADVANCE), 100).unwrap(),
            VmYield::BudgetExhausted
        ));
        h.now = 100;
        assert!(matches!(
            p.tick(&mut h, input(0), 100).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(h.layers.last().unwrap(), &json!({"op":"remove","id":40}));
    }
    #[test]
    fn modal_ids_and_pointer_packing() {
        let mut p = program(r#"(a3:call-user-func 7000 "Question" "Title" 3)"#);
        let mut h = Host::default();
        p.tick(&mut h, input(0), 100).unwrap();
        p.tick(&mut h, input(buttons::ESCAPE), 100).unwrap();
        assert_eq!(p.state.reflag, 2);
        let mut p = program("(a3:call-user-func 8002)");
        let mut mouse = input(0);
        mouse.pointer_x = 17;
        mouse.pointer_y = -8;
        p.tick(&mut h, mouse, 100).unwrap();
        assert_eq!(p.state.reflag, 0x11fff8);
    }
    #[test]
    fn selected_slot_preserves_original_number() {
        let mut p = program(
            r#"(a3:call-user-func 4100 21 "Fifth")
            (a3:call-user-func 2031 18 "" "Second" "" "" 21 "" "" "" 0 1 2 3 4 5 6 7 0 1)"#,
        );
        let mut h = Host::default();
        assert!(matches!(
            p.tick(&mut h, input(0), 10).unwrap(),
            VmYield::WaitForInput
        ));
        assert_eq!(h.layers.len(), 4);
        assert_eq!(h.layers[3]["layer"]["paint"]["text"], "Fifth");
        let mut saved: vm::State = serde_json::from_slice(&p.snapshot().unwrap()).unwrap();
        assert!(saved.valid());
        let menu = saved.visual.menu.as_mut().unwrap();
        assert_eq!(
            menu.input([120, 265], buttons::MOUSE_LEFT, [800, 600]),
            Some(1)
        );
        assert_eq!(menu.input([0, 0], buttons::ESCAPE, [800, 600]), Some(255));
        menu.cancel = false;
        assert_eq!(menu.input([0, 0], buttons::ESCAPE, [800, 600]), None);
        p.tick(&mut h, input(buttons::DOWN), 10).unwrap();
        assert!(matches!(
            p.tick(&mut h, input(buttons::ENTER), 10).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(p.state.reflag, 4);
        assert!(h.layers.iter().rev().take(4).all(|v| v["op"] == "remove"));
    }
    #[test]
    fn asynchronous_crop_keeps_ticking_while_script_waits_for_input() {
        let mut p = program(
            "(a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
            (a3:call-user-func 2002 200 150 400 300 201 400 0 0 0)
            (a3:call-user-func 4000 4 -1 0)",
        );
        let mut h = Host::default();
        for now in [0, 200] {
            h.now = now;
            assert_eq!(
                p.step(&mut h, input(0), 100).unwrap(),
                VmYield::BudgetExhausted
            );
        }
        assert_eq!(
            h.layers.last().unwrap()["layer"]["uv"],
            json!([0.125, 0.125, 0.875, 0.875])
        );
        h.now = 400;
        assert_eq!(
            p.step(&mut h, input(0), 100).unwrap(),
            VmYield::WaitForInput
        );
        assert_eq!(
            h.layers.last().unwrap()["layer"]["uv"],
            json!([0.25, 0.25, 0.75, 0.75])
        );
    }

    #[test]
    fn image_wait_modes_cut_or_cancel_user_skip_only() {
        for system in [false, true] {
            for mode in 0..=3 {
                let mut p = program(&format!(
                    r#"(a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
                    (a3:call-user-func 2000 "new.png" -1 0 0 0 20 400 {mode} 8 0 0)"#
                ));
                p.state.profile.system = system;
                p.state.services.skip = true;
                let mut h = Host::default();
                p.tick(&mut h, input(0), 2).unwrap();
                assert_eq!(p.state.visual.playing(), system || mode >= 2);
                assert_eq!(p.state.services.skip, system || mode < 2);
                assert_eq!(h.scene.get(CLIENT, BACK).is_some(), system || mode >= 2);
            }
        }
    }

    #[test]
    fn keypad_transitions_use_shared_tracks_and_retire_both_poses() {
        for kind in 20..=23 {
            for d in 0..=9 {
                let mut p = program(&format!(
                    r#"
                    (a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
                    (a3:call-user-func 2000 "new.png" -1 0 0 0 {kind} 400 1 {d} 1 0)
                    (a3:call-user-func 2003)"#
                ));
                let mut h = Host::default();
                p.tick(&mut h, input(0), 10).unwrap();
                let paired = kind % 2 == 1;
                if paired && !matches!(d, 2 | 4 | 6 | 8) {
                    assert!(h.scene.get(CLIENT, BACK).is_none());
                    assert!(!p.state.visual.blocking());
                    continue;
                }
                h.scene.tick(200);
                let old = h.scene.get(CLIENT, FRONT).unwrap();
                let new = h.scene.get(CLIENT, BACK).unwrap();
                assert!(new.visible);
                let [_, _, w, hgt] = new.rect;
                for (i, extent) in [w, hgt].into_iter().enumerate() {
                    let v = if d == 0 {
                        0
                    } else {
                        [(d - 1) % 3 - 1, 1 - (d - 1) / 3][i]
                    };
                    let scale = |l: &crysirror_scene::layer::LayerSpec| {
                        [l.transform.scale_x, l.transform.scale_y][i]
                    };
                    if kind <= 21 {
                        assert_eq!(new.rect[i], extent * v as f32 / 8.);
                        assert_eq!(
                            old.rect[i],
                            if paired {
                                -extent * v as f32 * 0.875
                            } else {
                                0.
                            }
                        );
                    } else if v != 0 || d == 0 || d == 5 {
                        assert_eq!(scale(new), 0.875);
                        assert_eq!(scale(old), if paired { 0.125 } else { 1. });
                        assert_eq!(new.rect[i], extent * (v + 1) as f32 / 16.);
                        if paired {
                            assert_eq!(old.rect[i], extent * (1 - v) as f32 * 0.4375);
                        }
                    } else {
                        assert_eq!(scale(new), 1.);
                    }
                }
                h.now = 200;
                p.tick(&mut h, input(buttons::ENTER), 10).unwrap();
                assert!(h.scene.get(CLIENT, BACK).is_none());
                assert_eq!(h.scene.get(CLIENT, FRONT).unwrap().rect, [0., 0., w, hgt]);
                assert_eq!(
                    h.layers.last().unwrap()["layer"]["paint"]["asset"],
                    "new.png"
                );
            }
        }
    }

    #[test]
    fn curved_fades_and_optional_slide_blends_retire_on_replacement() {
        for kind in [10, 20, 22] {
            let mut p = program(&format!(
                r#"
                (a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
                (a3:call-user-func 2000 "new.png" -1 0 0 0 {kind} 400 0 8 2 1)
                (a3:call-user-func 2000 "end.png" -1 0 0 0 0 0 0)"#
            ));
            let mut h = Host::default();
            p.tick(&mut h, input(0), 2).unwrap();
            assert!(!p.state.visual.blocking());
            h.scene.tick(200);
            assert_eq!(h.scene.get(CLIENT, BACK).unwrap().opacity, 31);
            p.tick(&mut h, input(0), 1).unwrap();
            assert!(h.scene.get(CLIENT, BACK).is_none());
            h.scene.tick(200);
            assert_eq!(h.scene.get(CLIENT, FRONT).unwrap().opacity, 255);
            assert_eq!(
                h.layers.last().unwrap()["layer"]["paint"]["asset"],
                "end.png"
            );
        }
    }

    #[test]
    fn crop_animation_uses_2002_curve_slot_and_restores_endpoint() {
        for (curve, progress) in [(0, 0.5), (1, 0.875), (2, 0.125), (3, 0.5)] {
            let mut p = program(&format!(
                "(a3:call-user-func 2000 200 -1 0 0 0 0 0 0)
                (a3:call-user-func 2002 200 150 400 300 201 400 2 1 {curve})
                (a3:call-user-func 2002 -1 0 0 0 201 400 2 0 0)"
            ));
            let mut h = Host::default();
            p.tick(&mut h, input(0), 10).unwrap();
            let saved = serde_json::to_vec(&p.state.visual).unwrap();
            p.state.visual = serde_json::from_slice(&saved).unwrap();
            assert!(p.state.visual.valid());
            h.now = 200;
            p.tick(&mut h, input(buttons::ENTER), 10).unwrap();
            let a = progress * 0.25;
            assert_eq!(
                h.layers.last().unwrap()["layer"]["uv"],
                json!([a, a, 1. - a, 1. - a])
            );
            h.now = 400;
            p.tick(&mut h, input(0), 10).unwrap();
            assert_eq!(
                h.layers.last().unwrap()["layer"]["uv"],
                json!([0.25, 0.25, 0.75, 0.75])
            );
            h.now = 800;
            p.tick(&mut h, input(0), 10).unwrap();
            assert!(h.layers.last().unwrap()["layer"]["uv"].is_null());
        }
    }

    #[test]
    fn crop_background_and_finish_transition() {
        let mut p = program(
            r#"(a3:call-user-func 2000 200 -1 0 0 0 0 0 0 0 0 0)
            (a3:call-user-func 2002 200 150 400 300 0 0 0 0 0)
            (a3:call-user-func 2000 "next.png" -1 0 0 0 10 300 2 0 0 0)
            (a3:call-user-func 2003)"#,
        );
        let mut h = Host::default();
        p.tick(&mut h, input(0), 10).unwrap();
        assert_eq!(h.layers[1]["layer"]["uv"], json!([0.25, 0.25, 0.75, 0.75]));
        assert_eq!(h.layers[3]["op"], "begin_crossfade");
        assert!(p.state.read_marks.contains(&(1, 200)));
        h.now = 100;
        p.tick(&mut h, input(ADVANCE), 10).unwrap();
        assert_eq!(h.layers.len(), 4);
        h.now = 301;
        assert!(matches!(
            p.tick(&mut h, input(0), 10).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(h.layers[4]["op"], "end_crossfade");
        assert_eq!(
            h.layers.last().unwrap()["layer"]["paint"]["asset"],
            "next.png"
        );
        assert!(Picture::uv([1, 0, i32::MAX, 10], [800, 600]).is_err());
    }
    #[test]
    fn movie_uses_host_surface_only_after_publication() {
        let mut h = Host::default();
        let mut p = program(r#"(a3:call-user-func 2090 "intro.mpg" 1) (a3:call-user-func 2091)"#);
        p.tick(&mut h, input(0), 10).unwrap();
        p.tick(&mut h, input(0), 10).unwrap();
        assert!(h.layers.is_empty());
        assert!(matches!(
            h.media[0],
            MediaRequest::Play {
                audio: true,
                looping: false,
                gain: 1.0,
                ..
            }
        ));
        h.frames = 1;
        p.tick(&mut h, input(0), 10).unwrap();
        assert_eq!(h.layers[0]["layer"]["paint"]["asset"], "__surface/789");
        assert!(matches!(
            p.tick(&mut h, input(ADVANCE), 10).unwrap(),
            VmYield::Halted
        ));
        assert_eq!(h.layers[1]["op"], "remove");
        assert!(matches!(h.media[1], MediaRequest::Remove { id: MOVIE }));
        assert_eq!(h.media.len(), 2);
    }
    #[test]
    fn movie_failure_releases_handle_even_in_unskippable_mode() {
        let mut p = program(r#"(a3:call-user-func 2090 "opening.wmv" 2)"#);
        let mut h = Host::default();
        p.tick(&mut h, input(0), 10).unwrap();
        p.tick(&mut h, input(ADVANCE), 10).unwrap();
        assert_eq!(h.media.len(), 1);
        h.failed = true;
        assert!(p.tick(&mut h, input(0), 10).is_err());
        assert!(matches!(h.media[1], MediaRequest::Remove { id: MOVIE }));
        assert!(h.layers.is_empty());
        assert!(
            program(r#"(a3:call-user-func 2090 "../opening.wmv" 2)"#)
                .tick(&mut h, input(0), 10)
                .is_err()
        );
    }
}
