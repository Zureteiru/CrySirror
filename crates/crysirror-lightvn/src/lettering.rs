// SPDX-License-Identifier: MPL-2.0
//! Named message windows share host font metrics, glyph runs and reveal clocks.
use super::*;
use serde_json::Value as Json;
#[path = "backlog.rs"]
mod backlog;
pub(super) use backlog::TableTask;
use crysirror_core::service::{SimpleTextPlacement, TextMeasurement};
use std::collections::BTreeSet;

const WAIT_ICON: u32 = 6000;
#[derive(Clone, Serialize, Deserialize, Default)]
struct Reading {
    version: u8,
    auto: bool,
    skip: bool,
    read_only: bool,
    forced: bool,
    keep: bool,
    seen: BTreeSet<(String, usize)>,
    deadline: Option<u64>,
    page_break: bool,
    overflow_ignore: bool,
    was_read: bool,
}
impl Reading {
    fn normal(&mut self) {
        self.auto = false;
        self.skip = false;
        self.deadline = None;
    }
    fn mode(&self, seen: bool) -> (bool, bool) {
        let skip = self.skip && (!self.read_only || seen) && !self.forced;
        (skip, self.auto && !self.forced && !skip)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct WaitIcon {
    file: String,
    offset: [i32; 2],
    fixed: bool,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct Extra {
    vertical: bool,
    repeat: bool,
    auto_indent: Option<(String, i32)>,
    disallow_start: String,
    disallow_end: String,
    flow: u32,
    speed_var: Option<String>,
    alpha: Option<(u8, u64)>,
    gradient: Option<(u8, [u8; 4])>,
    read_color: Option<([u8; 4], Option<(u8, [u8; 4])>)>,
    offset: Option<[i32; 2]>,
    wait_icon: Option<WaitIcon>,
    ignore_overflow: bool,
    dim: Option<(usize, u8)>,
    read: bool,
    skip: bool,
    started: u64,
    initial: usize,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Lettering {
    pub labels: BTreeMap<String, Label>,
    pub active: Option<String>,
    defaults: Style,
    pub auto_wait: u8,
    auto_newline: bool,
    pub blank: bool,
    #[serde(default)]
    reading: Reading,
    #[serde(default)]
    tables: backlog::Tables,
    #[serde(default)]
    history: backlog::Backlog,
    #[serde(default)]
    icon_shown: bool,
    #[serde(default)]
    repeats: BTreeMap<String, u64>,
    #[serde(default)]
    fades: BTreeMap<String, (usize, u64, u64, u8)>,
    #[serde(default)]
    flows: BTreeMap<String, u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Label {
    window: bool,
    #[serde(default)]
    order: i32,
    rect: [i32; 4],
    pub content: String,
    style: Style,
}
#[derive(Clone, Serialize, Deserialize)]
struct Style {
    font: String,
    size: u16,
    colour: [u8; 4],
    bold: bool,
    italic: bool,
    outline: Option<(u8, [u8; 4])>,
    gap: [i32; 2],
    line: u16,
    indent: i32,
    align: u8,
    speed: u32,
    wrap: bool,
    #[serde(default)]
    extra: Extra,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            font: "default".into(),
            size: 24,
            colour: [255; 4],
            bold: false,
            italic: false,
            outline: None,
            gap: [0; 2],
            line: 0,
            indent: 0,
            align: 0,
            speed: 0,
            wrap: true,
            extra: Default::default(),
        }
    }
}
pub(super) fn colour(args: &[&str]) -> Result<[u8; 4]> {
    Ok(match args {
        [hex] if hex.starts_with('#') && hex.is_ascii() && matches!(hex.len(), 7 | 9) => {
            let value = u32::from_str_radix(&hex[1..], 16)?;
            (if hex.len() == 7 {
                value << 8 | 255
            } else {
                value
            })
            .to_be_bytes()
        }
        [r, g, b] | [r, g, b, _] => [
            r.parse()?,
            g.parse()?,
            b.parse()?,
            args.get(3).map(|a| a.parse()).transpose()?.unwrap_or(255),
        ],
        _ => bail!("expected RGB or RGBA colour"),
    })
}
impl Style {
    fn set(&mut self, op: &str, a: &[&str]) -> Result<()> {
        match (op, a) {
            ("textFont", [font]) => {
                ensure!(!font.is_empty() && font.len() <= 256, "invalid text font");
                self.font = font.to_string();
            }
            ("textSize", [size]) => {
                let size = size.parse()?;
                ensure!((1..=512).contains(&size), "text size");
                self.size = size;
            }
            ("textColour" | "textColourSkippable", _) => {
                let (base, gradient) = match a {
                    [first, stop, last] if stop.ends_with('%') => {
                        let percent = stop[..stop.len() - 1].parse::<u8>()?;
                        ensure!(percent <= 100, "Light.vn gradient stop");
                        (colour(&[first])?, Some((percent, colour(&[last])?)))
                    }
                    _ => (colour(a)?, None),
                };
                if op == "textColour" {
                    self.colour = base;
                    self.extra.gradient = gradient;
                } else {
                    self.extra.read_color = Some((base, gradient));
                }
            }
            ("textDir", [dir]) => {
                self.extra.vertical = match *dir {
                    "vertical" | "縦" | "竖" => true,
                    "horizontal" | "横" => false,
                    _ => bail!("text direction"),
                }
            }
            ("textReadAlpha", [alpha] | [alpha, _]) => {
                let ms = a.get(1).map(|v| v.parse()).transpose()?.unwrap_or_default();
                ensure!(ms <= 86400000, "read alpha duration");
                self.extra.alpha = Some((alpha.parse()?, ms));
            }
            ("textAutoIndent", [chars] | [chars, _]) => {
                self.extra.auto_indent = Some((
                    chars.to_string(),
                    a.get(1).map(|n| n.parse()).transpose()?.unwrap_or(0),
                ))
            }
            ("textDisallowStart", [chars]) => self.extra.disallow_start = chars.to_string(),
            ("textDisallowEnd", [chars]) => self.extra.disallow_end = chars.to_string(),
            ("textFlowEffect", [n]) => self.extra.flow = n.parse::<u32>()?.min(8192),
            ("textRepeat", [b]) => self.extra.repeat = b.parse()?,
            // The early releases give neither a place nor a radius.
            ("textWaitIcon", [file]) => return self.set(op, &[file, "0", "0"]),
            ("textShadow", ["1"]) => return self.set(op, &["1", "1", "0", "0", "0"]),
            ("textShadow", ["1", r, g, b]) => return self.set(op, &["1", "1", r, g, b]),
            ("textWaitIcon", [file, x, y] | ["0" | "1", file, x, y]) => {
                self.extra.wait_icon = if file.is_empty() {
                    None
                } else {
                    Some(WaitIcon {
                        file: file.to_string(),
                        offset: [x.parse()?, y.parse()?],
                        fixed: a.len() == 4 && a[0] == "1",
                    })
                };
            }

            ("textBold", [b]) => self.bold = b.parse()?,
            ("textItalic", [b]) => self.italic = b.parse()?,
            ("textWordWrap", [b]) => self.wrap = b.parse()?,
            ("textShadow", ["0"]) => {
                self.outline = None;
                self.extra.offset = None;
            }
            ("textShadow", ["1", radius, c @ ..]) => {
                // The shared glyph outline kernel has integer pixel radii.
                let radius = radius.parse::<f32>()?;
                ensure!((0.0..=16.0).contains(&radius), "outline radius");
                let radius = radius.ceil() as u8;
                let (color, offset) = match c {
                    [hex, x, y] if hex.starts_with('#') => {
                        (colour(&[hex])?, Some([x.parse()?, y.parse()?]))
                    }
                    [r, g, b, x, y] => (colour(&[r, g, b])?, Some([x.parse()?, y.parse()?])),
                    [r, g, b, a, x, y] => (colour(&[r, g, b, a])?, Some([x.parse()?, y.parse()?])),
                    _ => (colour(c)?, None),
                };
                ensure!(
                    offset.is_none_or(|xy: [i32; 2]| xy
                        .into_iter()
                        .all(|n| n.unsigned_abs() <= 1024)),
                    "text shadow offset"
                );
                self.extra.offset = offset;
                self.outline = Some((radius, color));
            }
            ("textLineSize", [size]) => self.line = size.parse()?,
            ("textExtraSpacing", [x, y]) => self.gap = [x.parse()?, y.parse()?],
            ("textIndent", [n]) => self.indent = n.parse()?,
            ("textSpeed", [n]) => {
                self.extra.speed_var = match *n {
                    "followSystem" | "設定反映" | "跟随系统" => {
                        Some("vn_sysTextSpeed".into())
                    }
                    "followSystemAuto" | "オート設定反映" | "跟随系统自动" => {
                        Some("vn_sysAutoSpeed".into())
                    }
                    _ => {
                        self.speed = n.parse()?;
                        ensure!(self.speed <= 86400000, "text speed");
                        None
                    }
                };
            }
            ("textAlignment", [s]) => {
                self.align = match *s {
                    "左" | "left" => 0,
                    "中央" | "middle" => 1,
                    "右" | "right" => 2,
                    _ => bail!("text alignment"),
                }
            }
            _ => bail!("unsupported {op} operands"),
        }
        Ok(())
    }

    /// Breaks each line at the width, between any two characters.
    fn fold(&self, m: &dyn TextMeasurement, s: &str, width: f32) -> Result<String> {
        let mut out = String::with_capacity(s.len() + 8);
        for (n, line) in s.split('\n').enumerate() {
            if n > 0 {
                out.push('\n');
            }
            let placed = m.position_simple(&self.font, self.size, line)?;
            if placed.len() != line.chars().count() {
                out.push_str(line);
                continue;
            }
            let end = m.measure_simple(&self.font, self.size.into(), line)?;
            let (mut start, mut count) = (0., 0);
            for (i, p) in placed.iter().enumerate() {
                let right = placed.get(i + 1).map_or(end.advance, |p| p.baseline[0]);
                let gaps = self.gap[0] as f32 * count as f32;
                if count > 0 && right - start + gaps > width {
                    out.push('\n');
                    (start, count) = (p.baseline[0], 0);
                }
                out.push(p.character);
                count += 1;
            }
        }
        Ok(out)
    }
    fn place(
        &self,
        m: &dyn TextMeasurement,
        s: &str,
        [w, height]: [i32; 2],
        window: bool,
    ) -> Result<Vec<SimpleTextPlacement>> {
        let bounds = [w as u32, height as u32];
        if self.wrap {
            return Ok(m.position_wrapped(&self.font, self.size, s, bounds)?);
        }
        // `textWordWrap false` keeps no words together. A text box still
        // breaks its lines at the border.
        let mut height = bounds[1];
        let folded;
        let s = if window {
            folded = self.fold(m, s, w as f32)?;
            height = height.max(folded.lines().count() as u32 * u32::from(self.size) * 2);
            &folded
        } else {
            s
        };
        Ok(if s.contains(['\n', '\r', '\t']) {
            let width = (4_000_000 / height.max(1)).clamp(bounds[0], 16384);
            m.position_wrapped(&self.font, self.size, s, [width, height])?
        } else {
            m.position_simple(&self.font, self.size, s)?
        })
    }

    fn paint(
        &self,
        h: &mut dyn HostServices,
        client: ClientId,
        s: &str,
        rect: [i32; 4],
        flow: bool,
        visible: usize,
    ) -> Result<Json> {
        ensure!(
            s.len() <= 65536 && (1..=512).contains(&self.size),
            "invalid Light.vn text run"
        );
        let (plain, marks) = ruby::split(s);
        let s = &*plain;
        let speed = if flow && !self.extra.skip {
            self.speed
        } else {
            0
        };
        let (color, gradient) = self
            .extra
            .read_color
            .filter(|_| self.extra.read)
            .unwrap_or((self.colour, self.extra.gradient));
        if s.is_empty()
            || (!self.bold
                && !self.italic
                && self.outline.is_none()
                && self.gap == [0, 0]
                && self.line == 0
                && self.align == 0
                && self.indent == 0
                && self.wrap
                && speed == 0
                && !self.extra.vertical
                && self.extra.auto_indent.is_none()
                && self.extra.disallow_end.is_empty()
                && self.extra.disallow_start.is_empty()
                && gradient.is_none()
                && self.extra.dim.is_none()
                && marks.is_empty())
        {
            return Ok(
                json!({"kind":"text","font":self.font,"size":self.size,"text":s,"color":color}),
            );
        }
        let vertical = self.extra.vertical;
        let [w, height] = if vertical {
            [rect[3], rect[2]]
        } else {
            [rect[2], rect[3]]
        };
        let measurement = h.text_measurement(client)?;
        let placed = self.place(&*measurement, s, [w, height], flow)?;
        ensure!(placed.len() <= 8192, "styled text limit");
        let mut rows = placed
            .chunk_by(|a, b| a.baseline[1] == b.baseline[1])
            .map(|r| r.to_vec())
            .collect::<Vec<_>>();
        // The host determines line breaks. Light.vn's two exception sets
        // then move prohibited punctuation across the resulting boundary.
        if !self.extra.disallow_end.is_empty() || !self.extra.disallow_start.is_empty() {
            for n in 1..rows.len() {
                let (before, after) = rows.split_at_mut(n);
                let (a, b) = (&mut before[n - 1], &mut after[0]);
                if a.len() > 1
                    && a.last()
                        .is_some_and(|p| self.extra.disallow_end.contains(p.character))
                {
                    b.insert(0, a.pop().unwrap());
                } else if b
                    .first()
                    .is_some_and(|p| self.extra.disallow_start.contains(p.character))
                {
                    a.push(b.remove(0));
                } else {
                    continue;
                }
                for line in [a, b] {
                    let body: String = line.iter().map(|p| p.character).collect();
                    *line = measurement.position_simple(&self.font, self.size, &body)?;
                }
            }
        }
        let shadow = self
            .extra
            .offset
            .zip(self.outline)
            .map(|(offset, (_, color))| json!({"offset":offset,"color":color}));
        let style = json!({"bold":self.bold,"italic":self.italic,"shadow":shadow,
            "outline":self.outline.map(|(radius,color)|json!({"radius":radius,"color":color,"kernel":"disk"})),
            "gradient":gradient.map(|(stop,end)|json!({"axis":"vertical","colors":[&color[..3],&end[..3]],"cell_size":(u32::from(self.size)*100/(100-u32::from(stop)).max(1)).max(1)}))});
        let auto_indent = if let Some((set, extra)) = &self.extra.auto_indent
            && let Some(first) = s.chars().next()
            && self.align == 0
            && set.contains(first)
        {
            measurement
                .measure_simple(&self.font, self.size.into(), &first.to_string())?
                .advance
                + *extra as f32
        } else {
            0.
        };
        let elapsed = h.now_ms().saturating_sub(self.extra.started);
        let mut glyphs = Vec::new();
        let (mut count, mut marks, mut left) = (0, marks.into_iter().peekable(), 0.);
        for (row, line) in rows.iter().enumerate() {
            let mut offset = self.indent as f32 + if row > 0 { auto_indent } else { 0. };
            if self.align != 0 {
                let text: String = line.iter().map(|p| p.character).collect();
                let extent = measurement.measure_simple(&self.font, self.size.into(), &text)?;
                let space = w as f32
                    - extent.advance
                    - self.gap[0] as f32 * line.len().saturating_sub(1) as f32;
                offset += if self.align == 1 { space / 2. } else { space };
            }
            for (i, p) in line.iter().enumerate() {
                let x = p.baseline[0] + offset + i as f32 * self.gap[0] as f32;
                let y = if self.line == 0
                    && self.extra.disallow_start.is_empty()
                    && self.extra.disallow_end.is_empty()
                {
                    p.baseline[1]
                } else {
                    placed[0].baseline[1]
                        + row as f32 * f32::from(if self.line == 0 { self.size } else { self.line })
                };
                let y = y + row as f32 * self.gap[1] as f32;
                let at = |x: f32, y: f32, size: f32| {
                    if vertical {
                        [height as f32 - y, x + size]
                    } else {
                        [x, y]
                    }
                };
                let size = f32::from(self.size);
                let baseline = at(x, y, size);
                let mut c = color;
                if let Some((limit, alpha)) = self.extra.dim
                    && glyphs.len() < limit
                {
                    c[3] = alpha;
                }
                if speed > 0 && self.extra.flow > 0 && glyphs.len() >= visible {
                    let t =
                        elapsed.saturating_sub((glyphs.len() - visible) as u64 * u64::from(speed));
                    let len = u64::from(speed) * u64::from(self.extra.flow);
                    c[3] = (u64::from(c[3]) * t.min(len) / len) as u8;
                }
                glyphs.push(
                    json!({"character":p.character,"baseline":baseline,"style":style,"color":c}),
                );
                // A reading stands over the middle of its base.
                if i == 0 || marks.peek().is_some_and(|m| m.base.start == count) {
                    left = x;
                }
                count += 1;
                if let Some(m) = marks.next_if(|m| m.base.end == count) {
                    let base = p.character.to_string();
                    let base = measurement.measure_simple(&self.font, size, &base)?;
                    let small = size / 2.;
                    let measure = |s: &str| measurement.measure_simple(&self.font, small, s);
                    let mut pen =
                        (left + x + base.advance - measure(&m.reading)?.advance).max(0.) / 2.;
                    let y = y - base.ascent.min(size);
                    for ch in m.reading.chars() {
                        glyphs.push(json!({"character":ch,"baseline":at(pen, y, small),
                            "size":small,"style":style,"color":c}));
                        pen += measure(ch.encode_utf8(&mut [0; 4]))?.advance;
                    }
                }
            }
        }
        let reveal=(speed>0).then(||json!({"interval_ms":speed,"initial_visible":visible.min(glyphs.len()),"elapsed_ms":elapsed}));
        Ok(
            json!({"kind":"glyph_run","font":self.font,"size":self.size,"color":color,"glyphs":glyphs,"reveal":reveal}),
        )
    }
}

impl Label {
    pub fn extent(&self, h: &mut dyn HostServices, id: ClientId) -> Result<[i32; 2]> {
        let metrics = h.text_measurement(id)?;
        let mut width = 0i32;
        let mut height = 0i32;
        for line in ruby::split(&self.content).0.lines() {
            let e = metrics.measure_simple(&self.style.font, self.style.size.into(), line)?;
            width = width.max(e.advance.ceil() as i32);
            height = height.saturating_add(e.line_height.ceil() as i32);
        }
        Ok(if self.style.extra.vertical {
            [height, width]
        } else {
            [width, height]
        })
    }
}

impl Lettering {
    pub fn read_mode(&self, name: &str) -> bool {
        if name == "vn_sysTextSkipOn" {
            self.reading.skip
        } else {
            self.reading.auto
        }
    }
    pub fn animated(&self) -> bool {
        self.reading.deadline.is_some()
            || !self.repeats.is_empty()
            || !self.fades.is_empty()
            || !self.flows.is_empty()
    }
    pub fn on_continue(&mut self) {
        if !self.reading.keep {
            self.reading.normal();
        }
    }
    pub fn clear_windows(&mut self, height: u32, ops: &mut Vec<Json>) {
        if self.icon_shown {
            ops.push(json!({"op":"remove","id":WAIT_ICON}));
        }
        self.history.clear_icons(ops);
        let mut clean = Self::new(height);
        clean.reading.seen = std::mem::take(&mut self.reading.seen);
        *self = clean;
    }
    pub(super) fn new(height: u32) -> Self {
        let mut s = Self::default();
        s.defaults.size = (height / 24).max(12) as u16;
        s
    }
    pub fn valid(&self, pictures: &BTreeMap<String, Picture>) -> bool {
        self.tables.valid()
            && self.history.valid()
            && self.reading.version <= 1
            && self.reading.seen.len() <= 65536
            && self.repeats.len() <= 1025
            && self.fades.len() <= 1025
            && self.flows.len() <= 1025
            && self
                .repeats
                .keys()
                .chain(self.flows.keys())
                .chain(self.fades.keys())
                .chain(self.tables.displayed.keys())
                .all(|k| k.is_empty() || self.labels.contains_key(k))
            && self
                .history
                .target
                .as_ref()
                .is_none_or(|k| self.labels.get(k).is_some_and(|l| l.window))
            && self
                .active
                .as_ref()
                .is_none_or(|k| self.labels.get(k).is_some_and(|l| l.window))
            && self.labels.iter().all(|(k, l)| {
                pictures.contains_key(k)
                    && l.content.len() <= 65536
                    && (1..=512).contains(&l.style.size)
            })
            && self.labels.values().map(|l| l.content.len()).sum::<usize>() <= 2 << 20
    }
    pub fn rename(&mut self, old: &str, new: &str) {
        fn rekey<T>(map: &mut BTreeMap<String, T>, from: &str, to: &str) {
            if let Some(v) = map.remove(from) {
                map.insert(to.into(), v);
            }
        }
        rekey(&mut self.labels, old, new);
        rekey(&mut self.tables.displayed, old, new);
        rekey(&mut self.repeats, old, new);
        rekey(&mut self.fades, old, new);
        rekey(&mut self.flows, old, new);
        for slot in [&mut self.active, &mut self.history.target] {
            if slot.as_deref() == Some(old) {
                *slot = Some(new.into());
            }
        }
    }
    pub fn remove(&mut self, name: &str) {
        self.labels.remove(name);
        self.tables.forget(Some(name));
        self.history.detach(name);
        self.repeats.remove(name);
        self.fades.remove(name);
        self.flows.remove(name);
        if self.active.as_deref() == Some(name) {
            self.active = None;
        }
    }
}

impl Player {
    fn label_text(&mut self, target: Option<&str>) -> Result<&mut String> {
        Ok(match target {
            Some(k) => {
                &mut self
                    .s
                    .letters
                    .labels
                    .get_mut(k)
                    .context("missing Light.vn text")?
                    .content
            }
            None => &mut self.s.text,
        })
    }
    fn style_mut(&mut self, key: &str) -> Result<&mut Style> {
        if key.is_empty() {
            Ok(&mut self.s.letters.defaults)
        } else {
            Ok(&mut self
                .s
                .letters
                .labels
                .get_mut(key)
                .context("missing Light.vn text label")?
                .style)
        }
    }
    fn reading_ms(&self, key: &str, fallback: u64) -> u64 {
        self.s
            .vars
            .get(key)
            .and_then(|v| v.num().ok())
            .map_or(fallback, |v| v.clamp(0., 86400000.) as u64)
    }
    fn schedule_text(&mut self, key: &str, now: u64, visible: usize, count: usize) -> Result<()> {
        let (skip, auto) = self.s.letters.reading.mode(self.s.letters.reading.was_read);
        let system = self.style_mut(key)?.extra.speed_var.clone();
        let delay = system.as_ref().map(|v| self.reading_ms(v, 30) as u32);
        let auto_wait = self.reading_ms("vn_sysAutoWait", 750);
        let style = self.style_mut(key)?;
        if let Some(ms) = delay {
            style.speed = ms;
        }
        style.extra.skip = skip;
        style.extra.started = now;
        style.extra.initial = visible;
        let speed = u64::from(style.speed);
        let remain = count.saturating_sub(visible) as u64;
        let flow = u64::from(style.extra.flow);
        let repeat = style.extra.repeat;
        let finish = now.saturating_add(speed.saturating_mul(remain + flow));
        let letters = &mut self.s.letters;
        letters.repeats.remove(key);
        letters.flows.remove(key);
        if !skip && count > 0 && speed > 0 {
            if repeat {
                letters.repeats.insert(
                    key.into(),
                    finish.saturating_add(if system.as_deref() == Some("vn_sysAutoSpeed") {
                        auto_wait
                    } else {
                        0
                    }),
                );
            }
            if flow != 0 {
                letters.flows.insert(key.into(), finish);
            }
        }
        if self.s.click {
            letters.reading.deadline = if skip {
                Some(now)
            } else if auto {
                Some(finish.saturating_add(auto_wait))
            } else {
                None
            };
        }
        Ok(())
    }
    fn wait_icon(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let target = self.s.letters.active.as_deref();
        let (style, rect, content, order) =
            if let Some(label) = target.and_then(|k| self.s.letters.labels.get(k)) {
                (
                    &label.style,
                    label.rect,
                    label.content.as_str(),
                    label.order,
                )
            } else {
                let [w, height] = self.c.canvas.map(|n| n as i32);
                (
                    &self.s.letters.defaults,
                    [w / 25, height * 7 / 10, w - 2 * w / 25, height / 4],
                    self.s.text.as_str(),
                    100001,
                )
            };
        let Some(icon) = style.extra.wait_icon.clone() else {
            return Ok(());
        };

        let [mut x, mut y] = [
            rect[0].saturating_add(icon.offset[0]),
            rect[1].saturating_add(icon.offset[1]),
        ];
        if !icon.fixed && !content.is_empty() {
            let measure = h.text_measurement(self.id)?;
            let (text, _) = ruby::split(content);
            let glyphs = style.place(&*measure, &text, [rect[2], rect[3]], true)?;
            if let Some(last) = glyphs.last() {
                let advance = measure
                    .measure_simple(&style.font, style.size.into(), &last.character.to_string())?
                    .advance;
                x = x.saturating_add((last.baseline[0] + advance) as i32);
                y = y.saturating_add(last.baseline[1] as i32);
            }
        }
        let (paint, [w, height]) =
            if let Some(pair) = self.animated_image(h, WAIT_ICON, &icon.file)? {
                pair
            } else {
                self.s.image(h, self.id, &icon.file)?
            };
        self.publish(h,json!([{"op":"put","layer":{"id":WAIT_ICON,"order":[order,WAIT_ICON],"rect":[x,y,w,height],"paint":paint}}]))?;
        self.s.letters.icon_shown = true;
        Ok(())
    }
    pub(super) fn poll_letters(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<()> {
        self.poll_history(h, input)?;
        let now = h.now_ms();
        let pressed = self.s.pressed & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT) != 0;
        if self.s.letters.reading.deadline.is_some_and(|t| t <= now) {
            self.s.click = false;
        }
        if !self.s.click || pressed {
            self.s.letters.reading.deadline = None;
            if self.s.letters.icon_shown {
                self.publish(h, json!([{"op":"remove","id":WAIT_ICON}]))?;
                self.s.animations.remove(WAIT_ICON);
                self.s.letters.icon_shown = false;
            }
        } else if !self.s.letters.icon_shown {
            self.wait_icon(h)?;
        }
        let mut refresh = BTreeSet::new();
        let fades = self.s.letters.fades.clone();
        for (key, (limit, start, duration, target)) in fades {
            let elapsed = now.saturating_sub(start).min(duration);
            let alpha = 255 - (u64::from(255 - target) * elapsed / duration.max(1)) as u8;
            self.style_mut(&key)?.extra.dim = Some((limit, alpha));
            if elapsed == duration {
                self.s.letters.fades.remove(&key);
            }
            refresh.insert(key);
        }
        self.s.letters.flows.retain(|key, end| {
            refresh.insert(key.clone());
            now < *end
        });
        let repeats = self.s.letters.repeats.clone();
        for (key, deadline) in repeats {
            if now < deadline {
                continue;
            }
            let count = self
                .label_text((!key.is_empty()).then_some(key.as_str()))?
                .chars()
                .count();
            let timer = self.s.letters.reading.deadline;
            self.schedule_text(&key, now, 0, count)?;
            self.s.letters.reading.deadline = timer;
            refresh.insert(key);
        }
        for key in refresh {
            let initial = self.style_mut(&key)?.extra.initial;
            self.refresh_label(h, (!key.is_empty()).then_some(key.as_str()), initial)?;
        }
        Ok(())
    }

    /// Whether a line has no command, as the further lines of a text block.
    pub(super) fn bare_text(&self, line: &str) -> bool {
        let mut words = line.split_whitespace();
        let Some(token) = words.next().and_then(|s| s.split('(').next()) else {
            return false;
        };
        let dict = self.dict.as_deref();
        // `絵0` is the hidden form of `絵`.
        let base = token.trim_end_matches(|c: char| c.is_ascii_digit());
        !token.is_ascii()
            && !token.starts_with(['~', '～', '.', '"', '-'])
            && !words.next().is_some_and(|s| s.ends_with('='))
            && [token, base].iter().all(|s| {
                dict.is_none_or(|d| d.resolve(s).is_none())
                    && script::command(dict, s) == *s
                    && script::motion_command(dict, s).is_none()
                    && self.s.macros.command_body(s).is_none()
            })
    }
    pub(super) fn line_text(
        &mut self,
        h: &mut dyn HostServices,
        line: &str,
        append: bool,
        newline: bool,
    ) -> Result<()> {
        self.s.text_run = true;
        let page_break = std::mem::take(&mut self.s.letters.reading.page_break);
        let append = append && !page_break;
        if !append && !page_break {
            self.end_voices(h, 0)?;
        }
        let line = line.replace("\\n", "\n");
        let (body, tail) = line
            .split_once("\\w")
            .map_or((line.as_str(), None), |(a, b)| (a, Some(b)));
        self.s.click = tail.is_some() || self.s.letters.auto_wait == 1;
        self.s.continuation = tail.filter(|s| !s.is_empty()).map(str::to_owned);
        let name = self.s.letters.active.clone();
        let key = name.as_deref().unwrap_or("");
        self.s.letters.tables.forget(name.as_deref());
        let mut content = if append {
            self.label_text(name.as_deref())?.clone()
        } else {
            String::new()
        };
        let existing = content.len();
        let visible = ruby::drawn(&content);
        if newline || (append && existing != 0 && self.s.letters.auto_newline) {
            content.push('\n');
        }
        ensure!(content.len() + body.len() <= 65536, "text limit");
        content.push_str(body);
        if let Some(l) = self.s.letters.labels.get(key)
            && l.window
            && !l.style.extra.ignore_overflow
            && !self.s.letters.reading.overflow_ignore
            && l.style.wrap
            && !content.is_empty()
        {
            let mut bounds = [l.rect[2] as u32, l.rect[3] as u32];
            if l.style.extra.vertical {
                bounds.swap(0, 1);
            }
            let available = match h.text_measurement(self.id) {
                Ok(m) => Some(
                    m.position_wrapped(
                        &l.style.font,
                        l.style.size,
                        &ruby::split(&content).0,
                        bounds,
                    )?
                    .len(),
                ),
                Err(crysirror_core::Error::Unsupported(_)) => None,
                Err(e) => return Err(e.into()),
            };
            if let Some(limit) = available
                && let Some(cut) = ruby::offset(&content, limit)
            {
                ensure!(
                    cut > 0 || existing > 0,
                    "Light.vn textbox cannot fit a character"
                );
                let mut rest = content.split_off(cut);
                if let Some((_, s)) = line.split_once("\\w") {
                    rest.push_str("\\w");
                    rest.push_str(s);
                }
                self.s.continuation = Some(rest);
                self.s.click = true;
                self.s.letters.reading.page_break = true;
            }
        }
        let now = h.now_ms();
        let count = ruby::drawn(&content);
        let reading = &mut self.s.letters.reading;
        let location = (self.s.at.file.clone(), self.s.at.pc);
        if !page_break {
            reading.was_read = reading.seen.contains(&location);
            if reading.seen.len() < 65536 {
                reading.seen.insert(location);
            }
        }
        let seen = reading.was_read;
        if reading.version == 0 && reading.read_only && !seen {
            reading.skip = false;
        }
        let style = self.style_mut(key)?;
        style.extra.read = seen;
        style.extra.dim = None;
        let dim = style.extra.alpha.filter(|_| visible > 0);
        self.s.letters.fades.remove(key);
        if let Some((alpha, duration)) = dim {
            if duration == 0 {
                self.style_mut(key)?.extra.dim = Some((visible, alpha));
            } else {
                self.s
                    .letters
                    .fades
                    .insert(key.into(), (visible, now, duration, alpha));
            }
        }
        let voice = self.s.sound.take_voice();
        self.s.letters.history.record(
            &content[existing.min(content.len())..],
            append || page_break,
            voice,
        );
        *self.label_text(name.as_deref())? = content;
        self.schedule_text(key, now, visible, count)?;
        self.refresh_label(h, name.as_deref(), visible)?;
        if self.s.click {
            self.text_rollback(h)?;
            self.wait_icon(h)?;
        }
        Ok(())
    }
    fn refresh_label(
        &mut self,
        h: &mut dyn HostServices,
        name: Option<&str>,
        visible: usize,
    ) -> Result<()> {
        if let Some(k) = name {
            let label = self.s.letters.labels.get(k).context("unknown text label")?;
            let id = self.s.pictures.get(k).context("missing label layer")?.id;
            let paint = label.style.paint(
                h,
                self.id,
                &label.content,
                label.rect,
                label.window,
                visible,
            )?;
            self.publish(h, json!([{"op":"set_paint","id":id,"paint":paint}]))
        } else {
            let [w, height] = self.c.canvas.map(|n| n as i32);
            let margin = w / 25;
            let rect = [margin, height * 7 / 10, w - 2 * margin, height / 4];
            let paint =
                self.s
                    .letters
                    .defaults
                    .paint(h, self.id, &self.s.text, rect, true, visible)?;
            self.s.text_visible = true;
            self.s.window_visible = true;
            self.publish(h,json!([
                {"op":"put","layer":{"id":1,"order":[100000,1],"rect":[0,height*2/3,w,height/3],"paint":{"kind":"solid","color":[0,0,0,184]}}},
                {"op":"put","layer":{"id":2,"order":[100001,2],"rect":rect,"paint":paint}}
            ]))
        }
    }
    pub(super) fn letter_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
        hidden: bool,
    ) -> Result<()> {
        if op.starts_with("textTable") {
            return self.table_command(h, op, a);
        }
        if op.starts_with("backlog") {
            return self.backlog_command(h, op, a);
        }
        match (op, a) {
            ("text" | "textbox", [name, x, y, z, tail @ ..]) => {
                let window = op == "textbox";
                let dictionary = self.dict.clone();
                let opt = |v: &str| {
                    dictionary
                        .as_ref()
                        .and_then(|d| d.option(v))
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.into())
                };
                let mut number = |v: &str| self.s.evaluate(h, self.id, dictionary.as_deref(), v);
                let (mut w, mut height, font, size, mut rest) = match (window, tail) {
                    (true, [w, hgt, font, size, rest @ ..]) => {
                        (number(w)?, number(hgt)?, font, size, rest)
                    }
                    (false, [font, size, rest @ ..]) => (
                        self.c.canvas[0] as i32,
                        self.c.canvas[1] as i32,
                        font,
                        size,
                        rest,
                    ),
                    _ => bail!("invalid {op} operands"),
                };
                let [x, y, order] = [number(x)?, number(y)?, number(z)?];
                // No size means up to the border of the screen.
                for (size, at, canvas) in [(&mut w, x, 0), (&mut height, y, 1)] {
                    if window && *size == 0 {
                        *size = (self.c.canvas[canvas] as i32 - at).max(1);
                    }
                }
                let mut style = self.s.letters.defaults.clone();
                // The early releases have no expression in parentheses.
                let plain = self.early();
                let mut operand = |value: &str| -> Result<String> {
                    if !plain && value.starts_with('(') && value.ends_with(')') {
                        expr::eval(value, &mut self.s, h, self.id, dictionary.as_deref())?.display()
                    } else {
                        Ok(value.to_string())
                    }
                };
                style.set("textFont", &[&operand(font)?])?;
                style.set("textSize", &[&operand(size)?])?;
                let mut record = false;
                if let Some(v) = rest.last() {
                    match opt(v).as_str() {
                        "inBacklog" | "バックログ登録" | "加入日志" => {
                            record = true;
                            rest = &rest[..rest.len() - 1];
                        }
                        "noBacklogAddition" | "バックログ登録禁止" | "禁止加入日志" =>
                        {
                            rest = &rest[..rest.len() - 1];
                        }
                        _ => {}
                    }
                }
                let (content, options) = if let Some((last, prefix)) = rest.split_last() {
                    if window
                        && matches!(
                            opt(last).as_str(),
                            "ignoreOverflow"
                                | "超過無視"
                                | "忽略溢出"
                                | "on_camera"
                                | "カメラ付着"
                                | "カメラ無視"
                                | "nocamera"
                                | "绑定视角"
                        )
                    {
                        ("", rest)
                    } else {
                        (*last, prefix)
                    }
                } else {
                    ensure!(window, "text requires content");
                    ("", rest)
                };
                let mut line_size = false;
                let mut aligned = false;
                for argument in options {
                    let option = opt(argument);
                    match option.as_str() {
                        "ignoreOverflow" | "超過無視" | "忽略溢出" if window => {
                            style.extra.ignore_overflow = true
                        }
                        "on_camera" | "カメラ付着" | "カメラ無視" | "nocamera" | "绑定视角" =>
                            {}
                        "horizontal" | "vertical" | "横" | "縦" | "竖" if !window => {
                            style.set("textDir", &[&option])?
                        }
                        "left" | "right" | "middle" | "左" | "右" | "中央" if !window => {
                            style.set("textAlignment", &[&option])?;
                            aligned = true;
                        }
                        _ if !window && !aligned && !line_size => {
                            style.set("textLineSize", &[argument])?;
                            line_size = true;
                        }
                        _ if !window => {
                            if style.extra.vertical {
                                height = argument.parse()?
                            } else {
                                w = argument.parse()?
                            }
                        }
                        _ => bail!("invalid textbox option {argument}"),
                    }
                }
                let content = operand(content)?.replace("\\n", "\n");
                ensure!(
                    (1..=65536).contains(&w)
                        && (1..=65536).contains(&height)
                        && content.len() <= 65536,
                    "invalid Light.vn text area"
                );
                let rect = [x, y, w, height];
                let id = self.s.layer_id(name)?;
                let count = content.chars().filter(|c| !c.is_control()).count();
                style.extra.started = h.now_ms();
                let paint = style.paint(h, self.id, &content, rect, window, 0)?;
                self.publish(h,json!([{"op":"put","layer":{"id":id,"order":[order,id],"transform":{"z":f64::from(order)*100.},"opacity":if hidden{0}else{255},"rect":rect,"paint":paint}}]))?;
                self.s.pictures.insert(name.to_string(), Picture { id });
                self.s.destroy_at.remove(&id);
                self.s.animations.remove(id);
                self.release_movie(h, id)?;
                self.s.effects.remove(id);
                self.s.letters.remove(name);
                self.s.parents.remove(&id);
                if record && !content.is_empty() {
                    self.s
                        .letters
                        .history
                        .record(&content, false, self.s.sound.take_voice());
                }
                self.s.letters.labels.insert(
                    name.to_string(),
                    Label {
                        window,
                        order,
                        rect,
                        style,
                        content,
                    },
                );
                if window {
                    self.s.letters.active = Some(name.to_string());
                }
                self.schedule_text(name, h.now_ms(), 0, count)?;
                ensure!(
                    self.s.letters.valid(&self.s.pictures),
                    "label storage limit"
                );
            }
            ("useTextbox", [name]) => {
                ensure!(
                    self.s.letters.labels.get(*name).is_some_and(|l| l.window),
                    "unknown textbox"
                );
                self.s.letters.active = Some(name.to_string());
            }
            ("textAutoWait", [n]) => {
                let mode = match *n {
                    "off" => 0,
                    "on" => 1,
                    n => n.parse()?,
                };
                ensure!(mode <= 2, "text wait mode");
                self.s.letters.auto_wait = mode;
            }
            ("textAutoNewline", [b]) => self.s.letters.auto_newline = b.parse()?,
            ("textOverflowAutoWait", [b]) => {
                self.s.letters.reading.overflow_ignore = !b.parse::<bool>()?
            }
            ("restoreReadOnContinue", [b]) => self.s.letters.reading.keep = !b.parse::<bool>()?,
            ("textReadNormal", []) => self.s.letters.reading.normal(),
            // One command of the early releases selects the mode. The same
            // mode again returns to normal reading.
            ("textProgress", ["0"]) => self.s.letters.reading.normal(),
            ("textProgress", [v @ ("1" | "2")]) => {
                let r = &self.s.letters.reading;
                let (op, on) = match *v {
                    "1" => ("textReadAuto", !r.auto),
                    _ => ("textReadSkip", !r.skip),
                };
                let value = if on { "true" } else { "false" };
                return self.letter_command(h, op, &[value], hidden);
            }
            ("textReadVersion", [v @ ("0" | "1")]) => {
                let r = &mut self.s.letters.reading;
                r.version = v.parse()?;
                if r.version == 0 && r.skip {
                    r.auto = false;
                }
            }
            ("textSkipMode", [v @ ("0" | "1")]) => self.s.letters.reading.read_only = *v == "1",
            ("textReadNormalForce" | "textReadAuto" | "textReadSkip", [value]) => {
                let on = value.parse::<bool>()?;
                let auto_wait = self.reading_ms("vn_sysAutoWait", 750);
                let r = &mut self.s.letters.reading;
                match op {
                    "textReadNormalForce" => r.forced = on,
                    "textReadSkip" => {
                        r.skip = on;
                        if r.version == 0 && on {
                            r.auto = false;
                        }
                    }
                    _ => {
                        r.auto = on;
                        if r.version == 0 && on {
                            r.skip = false;
                        }
                    }
                }
                let (skip, auto) = r.mode(r.was_read);
                r.deadline = if !self.s.click {
                    None
                } else if skip {
                    Some(h.now_ms())
                } else if auto {
                    Some(h.now_ms().saturating_add(auto_wait))
                } else {
                    None
                };
            }
            _ => {
                let mut selector = false;
                let names = if let Some(&first) = a.first() {
                    if self.s.letters.labels.contains_key(first) {
                        vec![first.to_owned()]
                    } else if (a.len() > 1 || matches!(op, "textClear" | "textRedisplay"))
                        && first.contains(['*', '[', '(', '|', '?'])
                    {
                        selector = true;
                        let pattern = objects::pattern_regex(first)?;
                        self.s
                            .letters
                            .labels
                            .keys()
                            .filter(|k| pattern.is_match(k))
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                // Empty save pages can have no matching labels. Check the
                // style operands without applying them to the active label.
                if selector && names.is_empty() {
                    return match (op, &a[1..]) {
                        ("textClear" | "textRedisplay", []) => Ok(()),
                        ("textPop", [n]) => {
                            n.parse::<usize>()?;
                            Ok(())
                        }
                        _ => self.s.letters.defaults.clone().set(op, &a[1..]),
                    };
                }
                if !names.is_empty()
                    || (a.len() == 2 && matches!(op, "textDisallowStart" | "textDisallowEnd"))
                {
                    for name in names {
                        self.apply_letter(h, op, Some(&name), &a[1..], true)?;
                    }
                } else {
                    let active = self.s.letters.active.clone();
                    self.apply_letter(h, op, active.as_deref(), a, false)?;
                }
            }
        }
        Ok(())
    }
    fn apply_letter(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        target: Option<&str>,
        a: &[&str],
        explicit: bool,
    ) -> Result<()> {
        let key = target.unwrap_or("");
        match (op, a) {
            ("textboxSkin", ["none"]) => {
                if let Some(skin) = self.s.pictures.remove(&format!("{key}_skin")) {
                    self.s.parents.remove(&skin.id);
                    self.s.animations.remove(skin.id);
                    self.publish(h, json!([{"op":"remove","id":skin.id}]))?;
                }
                return Ok(());
            }
            ("textboxSkin", [file, x, y, scales @ ..]) if scales.len() <= 2 => {
                let label = self
                    .s
                    .letters
                    .labels
                    .get(key)
                    .context("textboxSkin requires a textbox")?;
                ensure!(label.window, "textboxSkin requires a textbox");
                let order = label.order.saturating_sub(1);
                let parent = self.s.pictures.get(key).context("missing textbox")?.id;
                let name = format!("{key}_skin");
                let id = self.s.layer_id(&name)?;
                let (paint, [w, height]) = if let Some(pair) = self.animated_image(h, id, file)? {
                    pair
                } else {
                    self.s.image(h, self.id, file)?
                };
                let scale = |s: &str| -> Result<f64> {
                    let scale = if let Some(p) = s.strip_suffix('%') {
                        p.parse::<f64>()? / 100.
                    } else {
                        s.parse()?
                    };
                    ensure!(
                        scale.is_finite() && scale.abs() <= 1000.,
                        "textbox skin scale"
                    );
                    Ok(scale)
                };
                let sx = scales.first().map(|s| scale(s)).transpose()?.unwrap_or(1.);
                let sy = scales.get(1).map(|s| scale(s)).transpose()?.unwrap_or(sx);
                let [x, y] = [x.parse::<i32>()?, y.parse::<i32>()?];
                self.publish(h,json!([{"op":"put","layer":{"id":id,"parent":parent,"order":[order,id],"rect":[x,y,w,height],
                    "transform":{"z":-1.0,"scale_x":sx,"scale_y":sy},"paint":paint}}]))?;
                self.s.parents.insert(id, parent);
                self.s.pictures.insert(name, Picture { id });
                self.s.destroy_at.remove(&id);
                return Ok(());
            }
            ("textClear", []) => self.label_text(target)?.clear(),
            ("textPop", [count]) => {
                let text = self.label_text(target)?;
                let keep = text.chars().count().saturating_sub(count.parse()?);
                text.truncate(text.char_indices().nth(keep).map_or(text.len(), |p| p.0));
            }
            ("textRedisplay", []) => {}
            _ => {
                self.style_mut(key)?.set(op, a)?;
                if !explicit && !matches!(op, "textAlignment" | "textRepeat" | "textWaitIcon") {
                    return Ok(());
                }
            }
        }
        if matches!(op, "textClear" | "textPop") {
            self.s.letters.tables.forget(target);
        }
        let count = ruby::drawn(self.label_text(target)?);
        let visible = if matches!(op, "textRedisplay" | "textRepeat") {
            0
        } else {
            count
        };
        self.schedule_text(key, h.now_ms(), visible, count)?;
        self.refresh_label(h, target, visible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Result as Io,
        service::{FileSystem, SimpleTextPlacement, TextExtent, TextMeasurement},
        state::Command,
    };
    use crysirror_scene::layer::{LayerCommand, LayerSystem};

    #[derive(Default)]
    pub(super) struct Host {
        pub(super) now: u64,
        pub(super) ops: Json,
        scene: LayerSystem,
    }
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
    }
    struct Grid;
    impl TextMeasurement for Grid {
        fn measure_simple(&self, _: &str, size: f32, text: &str) -> Io<TextExtent> {
            Ok(TextExtent {
                advance: size * text.chars().count() as f32,
                line_height: size,
                ascent: size,
                descent: 0.,
            })
        }
        fn position_simple(&self, f: &str, n: u16, s: &str) -> Io<Vec<SimpleTextPlacement>> {
            self.position_wrapped(f, n, s, [u32::MAX, u32::MAX])
        }
        fn position_wrapped(
            &self,
            _: &str,
            size: u16,
            text: &str,
            bounds: [u32; 2],
        ) -> Io<Vec<SimpleTextPlacement>> {
            let step = u32::from(size);
            let (mut x, mut y) = (0, step);
            let mut out = vec![];
            for character in text.chars() {
                if character == '\n' || x + step > bounds[0] {
                    y += step;
                    x = 0;
                }
                if y > bounds[1] {
                    break;
                }
                if character != '\n' {
                    out.push(SimpleTextPlacement {
                        character,
                        baseline: [x as f32, y as f32],
                    });
                    x += step;
                }
            }
            Ok(out)
        }
    }
    impl HostServices for Host {
        fn text_measurement(&mut self, _: ClientId) -> Io<Arc<dyn TextMeasurement>> {
            Ok(Arc::new(Grid))
        }
        fn image_size(&mut self, _: ClientId, _: &str) -> Io<[u32; 2]> {
            Ok([8, 6])
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn submit_engine(&mut self, c: ClientId, schema: u32, data: &[u8]) -> Io<()> {
            assert_eq!(schema, 1);
            self.ops = serde_json::from_slice::<Json>(data).unwrap()["layers"].take();
            let commands: Vec<LayerCommand> = serde_json::from_value(self.ops.clone()).unwrap();
            self.scene.apply_batch(c, &commands).unwrap();
            Ok(())
        }
    }
    pub(super) fn player() -> Result<Player> {
        let id = ClientId(7);
        let c = Config {
            scripts: "Scripts".into(),
            entry: "test.txt".into(),
            commands: None,
            canvas: [640, 480],
        };
        Ok(Player {
            id,
            s: State::new(&c)?,
            c,
            dict: None,
            script: None,
            loading: None,
            table: None,
            pending: None,
            pool: TaskPool::new("text-test", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        })
    }
    #[test]
    fn text_window_evaluates_its_font_and_size() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.s.vars
            .insert("face".into(), expr::Value::Text("default".into()));
        p.execute(
            &mut h,
            "textbox story 8 12 5 120 60 (face) (10 + 4) on_camera",
        )?;
        let style = &p.s.letters.labels["story"].style;
        assert_eq!(style.font, "default");
        assert_eq!(style.size, 14);
        p.execute(&mut h, "textShadow story 1 0.5 #123456")?;
        assert_eq!(
            p.s.letters.labels["story"].style.outline,
            Some((1, [18, 52, 86, 255]))
        );
        assert!(p.execute(&mut h, "textShadow story 1 NaN #123456").is_err());
        Ok(())
    }
    #[test]
    fn named_vertical_text_skin_reveal_and_read_alpha() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.letter_command(
            &mut h,
            "textbox",
            &["story", "8", "12", "5", "120", "60", "default", "20"],
            false,
        )?;
        p.letter_command(
            &mut h,
            "textboxSkin",
            &["story", "frame.png", "-1", "3", "150%"],
            false,
        )?;
        assert_eq!(h.ops[0]["layer"]["parent"], p.s.pictures["story"].id);
        assert_eq!(h.ops[0]["layer"]["transform"]["scale_y"], 1.5);
        p.letter_command(&mut h, "textDir", &["vertical"], false)?;
        p.letter_command(&mut h, "textColour", &["#ffd000", "25%", "#ddaabb"], false)?;
        p.letter_command(
            &mut h,
            "textShadow",
            &["1", "2", "#000000", "1", "2"],
            false,
        )?;
        p.letter_command(&mut h, "textReadAlpha", &["120", "100"], false)?;
        p.letter_command(&mut h, "textSpeed", &["5"], false)?;
        p.letter_command(&mut h, "textFlowEffect", &["2"], false)?;
        p.line_text(&mut h, "abcd", false, false)?;
        let paint = &h.ops[0]["paint"];
        assert_eq!(paint["glyphs"][3]["baseline"], json!([80., 20.]));
        assert_eq!(paint["reveal"]["interval_ms"], 5);
        p.line_text(&mut h, "語", true, false)?;
        h.now = 100;
        p.poll_letters(&mut h, InputFrame::default())?;
        assert_eq!(h.ops[0]["paint"]["glyphs"][1]["color"][3], 120);
        assert_eq!(h.ops[0]["paint"]["glyphs"][4]["color"][3], 255);
        p.letter_command(&mut h, "textPop", &["1"], false)?;
        assert_eq!(p.s.letters.labels["story"].content, "abcd");
        assert!(p.s.letters.valid(&p.s.pictures));
        Ok(())
    }
    #[test]
    fn a_line_without_a_command_extends_the_text() -> Result<()> {
        let p = player()?;
        for text in ["を意味するのだ。\\w", "まるで 宝石みたい」", "……でも（笑）"]
        {
            assert!(p.bare_text(text), "{text}");
        }
        for line in [
            "",
            "背景 bg.png",
            "絵0 a b.png",
            "好感度 += 1",
            "~文字窓下段",
            "goto a",
        ] {
            assert!(!p.bare_text(line), "{line}");
        }
        Ok(())
    }
    #[test]
    fn a_text_box_breaks_lines_and_draws_readings() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        let args = ["msg", "2", "4", "9", "60", "0", "default", "20"];
        p.letter_command(&mut h, "textbox", &args, false)?;
        assert_eq!(p.s.letters.labels["msg"].rect[3], p.c.canvas[1] as i32 - 4);
        p.letter_command(&mut h, "textWordWrap", &["false"], false)?;
        p.line_text(&mut h, "甲[乙丙]<あいう>丁\\w", false, false)?;
        let drawn: Vec<(String, [f32; 2])> = h.ops[0]["paint"]["glyphs"]
            .as_array()
            .context("no glyph run")?
            .iter()
            .map(|g| {
                Ok((
                    serde_json::from_value(g["character"].clone())?,
                    serde_json::from_value(g["baseline"].clone())?,
                ))
            })
            .collect::<Result<_>>()?;
        let want = [
            ("甲", [0., 20.]),
            ("乙", [20., 20.]),
            ("丙", [40., 20.]),
            ("あ", [25., 0.]),
            ("い", [35., 0.]),
            ("う", [45., 0.]),
            ("丁", [0., 40.]),
        ];
        assert_eq!(drawn, want.map(|(s, at)| (s.to_string(), at)));
        // Short forms of the early releases.
        for (op, arg) in [
            ("textShadow", "1"),
            ("textWaitIcon", "next.png"),
            ("textAutoWait", "off"),
            ("textboxSkin", "none"),
        ] {
            p.letter_command(&mut h, op, &[arg], false)?;
        }
        Ok(())
    }
    #[test]
    fn overflow_keeps_page_wait_and_read_mode() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.letter_command(
            &mut h,
            "textbox",
            &["msg", "2", "4", "9", "40", "20", "default", "20"],
            false,
        )?;
        p.letter_command(
            &mut h,
            "textWaitIcon",
            &["1", "next.png", "11", "23"],
            false,
        )?;
        p.letter_command(&mut h, "textReadVersion", &["1"], false)?;
        p.letter_command(&mut h, "textReadAuto", &["true"], false)?;
        p.letter_command(&mut h, "textSkipMode", &["1"], false)?;
        p.letter_command(&mut h, "textReadSkip", &["true"], false)?;
        p.line_text(&mut h, "甲乙丙\\w丁", false, false)?;
        assert_eq!(p.s.letters.labels["msg"].content, "甲乙");
        assert_eq!(p.s.continuation.as_deref(), Some("丙\\w丁"));
        assert_eq!(h.ops[0]["layer"]["rect"], json!([13, 27, 8, 6]));
        assert_eq!(p.s.letters.reading.deadline, Some(750));
        h.now = 750;
        p.poll_letters(&mut h, InputFrame::default())?;
        assert!(!p.s.click);
        let next = p.s.continuation.take().unwrap();
        p.line_text(&mut h, &next, true, false)?;
        assert_eq!(p.s.letters.labels["msg"].content, "丙");
        assert_eq!(p.s.letters.reading.deadline, Some(1500));
        p.letter_command(&mut h, "textReadNormalForce", &["true"], false)?;
        assert!(p.s.letters.reading.deadline.is_none());
        p.letter_command(&mut h, "textReadNormalForce", &["false"], false)?;
        p.line_text(&mut h, "甲乙\\w", false, false)?;
        assert_eq!(p.s.letters.reading.deadline, Some(750));
        p.letter_command(&mut h, "textReadVersion", &["0"], false)?;
        assert!(!p.s.letters.reading.auto);
        Ok(())
    }
    #[test]
    fn forwarded_bookmark_operands_restore_shadows_after_a_local_jump() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.script = Some(Arc::new(Script::parse(
            "bookmark sub _name _n _literal _alias\nbookmark done".into(),
            None,
        )?));
        p.s.vars
            .insert("_name".into(), expr::Value::Text("alice".into()));
        p.s.vars.insert("_n".into(), expr::Value::Num(7.));
        p.s.vars
            .insert("別名".into(), expr::Value::Text("alice".into()));
        p.execute(&mut h, r#"script current sub _name _n "_name" 別名"#)?;
        assert!(p.ready(&mut h)?);
        assert_eq!(p.s.vars["_name"], expr::Value::Text("alice".into()));
        assert_eq!(p.s.vars["_n"], expr::Value::Num(7.));
        assert_eq!(p.s.vars["_alias"], p.s.vars["_name"]);
        assert_eq!(p.s.vars["_literal"], expr::Value::Text("_name".into()));
        p.execute(&mut h, "var _n = 9")?;
        p.execute(&mut h, "jump done")?;
        assert!(p.ready(&mut h)?);
        p.execute(&mut h, "script_fin")?;
        assert_eq!(p.s.vars["_n"], expr::Value::Num(7.));
        assert!(!p.s.vars.contains_key("_literal"));
        Ok(())
    }

    #[test]
    fn branch_keeps_locals_but_file_reentry_unwinds_them_after_argument_evaluation() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.script = Some(Arc::new(Script::parse(
            "bookmark one _a\nbookmark two _a\nbookmark three _b".into(),
            None,
        )?));
        p.s.vars.insert("_a".into(), expr::Value::Num(1.));
        for cmd in ["script current one 2", "jump two"] {
            p.execute(&mut h, cmd)?;
            assert!(p.ready(&mut h)?);
            assert_eq!(p.s.vars["_a"], expr::Value::Num(2.));
        }
        p.execute(&mut h, "jump two 3")?;
        assert!(p.ready(&mut h)?);
        p.execute(&mut h, "finaljump current three _a")?;
        assert!(p.ready(&mut h)?);
        assert_eq!(p.s.vars["_a"], expr::Value::Num(1.));
        assert_eq!(p.s.vars["_b"], expr::Value::Num(3.));
        assert!(p.s.stack.is_empty());
        Ok(())
    }

    #[test]
    fn regex_erasure_keeps_system_settings_and_unrelated_bindings() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for cmd in [
            "systemvar vn_sysTest = 1",
            "temp_globalvar tgvOne = 4",
            "temp_globalvar tgvTwo = 6",
            "var keep = 8",
            "eraseVars2 tgv.*, vn_.*",
        ] {
            p.execute(&mut h, cmd)?;
        }
        assert!(!p.s.vars.contains_key("tgvOne") && !p.s.vars.contains_key("tgvTwo"));
        assert_eq!(p.s.vars["keep"], expr::Value::Num(8.));
        assert_eq!(p.s.vars["vn_sysTest"], expr::Value::Num(1.));
        Ok(())
    }
    #[test]
    fn forwarded_acceleration_applies_to_motion_and_masked_fade() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "cg black black.png")?;
        p.execute(&mut h, r#"var curve = "a3""#)?;
        p.execute(&mut h, "zoom black 120% 50 a(curve)")?;
        let curve = serde_json::to_value(script::acceleration(3)?)?;
        assert_eq!(h.ops[0]["track"]["easing"], curve);
        p.execute(&mut h, ".fadeout black 1500 a(curve) rule.png")?;
        assert_eq!(h.ops[0]["transition"]["easing"], curve);
        assert_eq!(p.s.wait, Some(1500));
        Ok(())
    }
    #[test]
    fn only_the_owner_can_resume_suspended_callers() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "script current")?;
        p.execute(&mut h, "pauseLowerScripts true")?;
        p.execute(&mut h, "script current")?;
        assert!(p.execute(&mut h, "pauseLowerScripts false").is_err());
        p.execute(&mut h, "script_fin")?;
        assert!(p.s.at.pause_through.is_some());
        p.execute(&mut h, "script_fin")?;
        assert!(p.s.at.pause_through.is_none());
        Ok(())
    }
    #[test]
    fn only_selected_quoted_chains_are_scheduled() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, r#"if (false) "var k = {{missing}} | wait 2""#)?;
        assert!(p.s.at.chain.is_none());
        p.execute(&mut h, r#"if (true) "var k = {{1}} | wait 2" | wait 4"#)?;
        assert_eq!(
            p.s.at.chain.as_deref(),
            Some("var k = {{1}} | wait 2 | wait 4")
        );
        Ok(())
    }

    #[test]
    fn selected_arm_skips_unbound_interpolation_in_later_arms() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "if (true) var selected = 7")?;
        p.execute(&mut h, "elseif ({{missing}}) var selected = 9")?;
        p.execute(&mut h, "else var selected = {{absent}}")?;
        assert_eq!(p.s.vars["selected"], expr::Value::Num(7.));
        assert!(p.s.at.condition.is_none());
        Ok(())
    }

    #[test]
    fn composite_offsets_accept_expressions_and_preserve_signed_coordinates() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "var offset = 3")?;
        p.execute(&mut h, r#"var saved = "{{offset}}""#)?;
        p.execute(
            &mut h,
            "if (saved == offset) textureCreate overlay back.png eye.png (offset - 5) (offset + 1)",
        )?;
        let (paint, size) = p.s.effects.lookup("overlay").unwrap();
        assert_eq!(size, [8, 6]);
        assert_eq!(paint["layers"][1]["rect"][0].as_f64(), Some(-2.));
        assert_eq!(paint["layers"][1]["rect"][1].as_f64(), Some(4.));
        assert!(
            p.execute(&mut h, "textureCreate overlay back.png eye.png (1 / 2) 3")
                .is_err()
        );
        assert_eq!(p.s.effects.lookup("overlay").unwrap().0, paint);
        Ok(())
    }

    #[test]
    fn finish_tweens_honors_current_sibling_and_global_spaces() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for line in [
            "empty root 0 0 0",
            "screenSpaceStart a",
            "empty first 0 0 0",
            "screenSpaceOverwrite b",
            "empty second 0 0 0",
        ] {
            p.execute(&mut h, line)?;
        }
        p.execute(&mut h, "finishTweens")?;
        assert_eq!(
            h.ops,
            json!([{"op":"end_motion","id":p.s.pictures["second"].id,"finish":true}])
        );
        p.execute(&mut h, "finishTweens 同階層画面領域")?;
        assert_eq!(h.ops.as_array().unwrap().len(), 2);
        p.execute(&mut h, "finishTweens allScreenSpaces")?;
        assert_eq!(h.ops.as_array().unwrap().len(), 3);
        p.execute(&mut h, "tweenEnd root, first 全画面領域")?;
        assert_eq!(h.ops.as_array().unwrap().len(), 2);
        assert_eq!(h.ops[0]["finish"], false);
        assert!(p.execute(&mut h, "finishTweens invalid").is_err());
        Ok(())
    }
}
