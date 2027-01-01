// SPDX-License-Identifier: MPL-2.0
//! Light.vn button groups retain actions until the script waits for selection.
use super::*;
use crysirror_core::region_map::contains_rect;

#[derive(Clone, Serialize, Deserialize)]
struct Button {
    #[serde(default)]
    coverage: Option<Arc<[u8]>>,
    #[serde(default)]
    sounds: [String; 2],
    #[serde(default)]
    highlight: Option<String>,
    #[serde(default)]
    remove_at: Option<u64>,
    #[serde(default)]
    space: String,
    name: String,
    rect: [i32; 4],
    order: i32,
    images: [String; 3],
    action: String,
    has_label: bool,
    hit: [i32; 4],
    forced: Option<usize>,
    enter: Option<String>,
    exit: Option<String>,
    condition: Option<String>,
    threshold: u8,
    opacity: u8,
    /// The name does not match the top of the active stack.
    #[serde(default)]
    inactive: bool,
    /// The script that made the button.
    #[serde(default)]
    script: String,
}
impl Button {
    fn contains(&self, xy: [i32; 2]) -> bool {
        if !contains_rect(self.hit.map(i64::from), xy.map(i64::from)) {
            return false;
        }
        let Some(bits) = self.coverage.as_ref() else {
            return true;
        };
        let [x, y, w, height] = self.rect;
        let (px, py) = (xy[0].saturating_sub(x), xy[1].saturating_sub(y));
        if !(0..w).contains(&px) || !(0..height).contains(&py) {
            return false;
        }
        let index = py as usize * w as usize + px as usize;
        bits.get(index / 8)
            .is_some_and(|v| v & (1 << (index % 8)) != 0)
    }
    fn layer(index: usize) -> u32 {
        4000 + index as u32 * 2
    }
    fn paint(&self, state: usize) -> serde_json::Value {
        json!({"kind":"image","asset":self.images[state],"tint":[255,255,255,255]})
    }
}
const ACTIVE_LIMIT: usize = 256;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Choices {
    pub(super) skin: Option<[String; 3]>,
    #[serde(default)]
    sounds: [String; 2],
    #[serde(default)]
    highlight: Option<String>,
    #[serde(default)]
    space: String,
    buttons: Vec<Button>,
    group: Option<String>,
    /// Name patterns. Only buttons that match the last one react.
    #[serde(default)]
    active: Vec<String>,
    /// Scripts that turn off the buttons of all others while they run, with
    /// their depth in the call stack.
    #[serde(default)]
    regions: Vec<(usize, String)>,
    waiting: bool,
    top_only: bool,
    focus: Option<usize>,
    last_pointer: Option<[i32; 2]>,
}
impl Choices {
    pub(super) fn set_mask(
        &mut self,
        index: usize,
        resource: &dyn crysirror_core::image_processing::ImageResource,
    ) -> Result<()> {
        let b = self.buttons.get_mut(index).context("stale button mask")?;
        let [w, h] = resource.size();
        ensure!([w as i32, h as i32] == b.rect[2..], "button mask size");
        let alpha = resource.alpha_region([0, 0, w, h])?;
        let bits = alpha
            .chunks(8)
            .map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .fold(0u8, |v, (idx, a)| v | (u8::from(*a > 0) << idx))
            })
            .collect::<Vec<_>>();
        b.coverage = Some(Arc::from(bits));
        self.last_pointer = None;
        Ok(())
    }
    pub(super) fn use_space(&mut self, space: &str) {
        self.space = space.to_owned();
        self.focus = None;
        self.last_pointer = None;
    }
    pub(super) fn expire(
        &mut self,
        now: u64,
        ops: &mut Vec<serde_json::Value>,
        animations: &mut animation::Animations,
    ) {
        for (i, b) in self.buttons.iter_mut().enumerate() {
            if b.remove_at.is_some_and(|t| t <= now) {
                let id = Button::layer(i);
                animations.remove(id);
                ops.push(json!({"op":"remove","id":id}));
                if b.has_label {
                    ops.push(json!({"op":"remove","id":id+1}));
                }
                b.has_label = false;
                b.name.clear();
                b.condition = None;
                b.remove_at = None;
                if self.focus == Some(i) {
                    self.focus = None;
                }
            }
        }
    }
    pub(super) fn targets(&self, name: &str) -> Option<Vec<u32>> {
        let (i, b) = self
            .buttons
            .iter()
            .enumerate()
            .find(|(_, b)| b.name == name)?;
        let id = Button::layer(i);
        Some((id..=id + u32::from(b.has_label)).collect())
    }
    pub(super) fn fade(&mut self, name: &str, opacity: u8, deadline: Option<u64>) {
        if let Some(b) = self.buttons.iter_mut().find(|b| b.name == name) {
            b.opacity = opacity;
            b.remove_at = deadline;
        }
    }
    pub(super) fn remove_layers(&self, ops: &mut Vec<serde_json::Value>) {
        for (i, button) in self.buttons.iter().enumerate() {
            if button.name.is_empty() {
                continue;
            }
            let id = Button::layer(i);
            ops.push(json!({"op":"remove","id":id}));
            if button.has_label {
                ops.push(json!({"op":"remove","id":id+1}));
            }
        }
    }
    pub(super) fn layer_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.buttons
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.name.is_empty())
            .flat_map(|(i, b)| Button::layer(i)..=Button::layer(i) + u32::from(b.has_label))
    }
    pub(super) fn names(&self) -> impl Iterator<Item = &String> {
        self.buttons
            .iter()
            .filter(|b| !b.name.is_empty())
            .map(|b| &b.name)
    }
    pub(super) fn contains(&self, name: &str) -> bool {
        self.buttons.iter().any(|b| b.name == name)
    }
    pub fn valid(&self) -> bool {
        self.buttons.len() <= 256
            && self.active.len() <= ACTIVE_LIMIT
            && self
                .buttons
                .iter()
                .all(|b| b.forced.is_none_or(|i| i <= 2) && b.action.len() <= 4096)
            && self.focus.is_none_or(|i| i < self.buttons.len())
    }
    pub fn resume(&mut self) {
        self.waiting = false;
    }
    pub fn waiting(&self) -> bool {
        self.waiting
    }
    fn refresh_active(&mut self) -> Result<()> {
        let top = self.active.last();
        let re = top.map(|s| objects::pattern_regex(s)).transpose()?;
        for b in &mut self.buttons {
            b.inactive = re.as_ref().is_some_and(|re| !re.is_match(&b.name));
        }
        Ok(())
    }
    fn eligible(&self) -> Vec<usize> {
        self.buttons
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                !b.name.is_empty()
                    && !b.inactive
                    && self.regions.last().is_none_or(|(_, s)| b.script == *s)
                    && b.space == self.space
                    && b.remove_at.is_none()
                    && b.opacity >= b.threshold
                    && self.group.as_ref().is_none_or(|s| b.name.starts_with(s))
            })
            .map(|(i, _)| i)
            .collect()
    }
    pub fn handle(
        &mut self,
        f: InputFrame,
        pressed: u64,
    ) -> Result<(Vec<serde_json::Value>, Vec<String>)> {
        let indices = self.eligible();
        let mut actions = Vec::new();
        if indices.is_empty() {
            self.focus = None;
            return Ok((vec![], actions));
        }
        let xy = [f.pointer_x, f.pointer_y];
        let mouse = pressed & buttons::MOUSE_LEFT != 0;
        if self.focus.is_some_and(|i| !indices.contains(&i)) {
            self.focus = None;
            self.last_pointer = None;
        }
        let before = self.focus;
        if self.last_pointer != Some(xy) || mouse {
            self.last_pointer = Some(xy);
            self.focus = indices
                .iter()
                .copied()
                .filter(|&i| self.buttons[i].contains(xy))
                .max_by_key(|&i| (self.buttons[i].order, i));
        }
        if pressed & (buttons::UP | buttons::LEFT | buttons::DOWN | buttons::RIGHT) != 0 {
            let reverse = pressed & (buttons::UP | buttons::LEFT) != 0;
            let idx = self
                .focus
                .and_then(|i| indices.iter().position(|&n| n == i));
            self.focus = Some(
                indices[match (idx, reverse) {
                    (None, true) => indices.len() - 1,
                    (None, false) => 0,
                    (Some(i), true) => (i + indices.len() - 1) % indices.len(),
                    (Some(i), false) => (i + 1) % indices.len(),
                }],
            );
        }
        let mut ops = Vec::new();
        if before != self.focus {
            for (i, state) in [(before, 0), (self.focus, 1)] {
                if let Some(index) = i {
                    let b = &self.buttons[index];
                    if let Some(cmd) = if state == 1 { &b.enter } else { &b.exit } {
                        actions.push(cmd.clone());
                    }
                    if b.forced.is_none() && b.condition.is_none() {
                        ops.push(json!({"op":"set_paint","id":Button::layer(index),"paint":b.paint(state)}));
                    }
                }
            }
        }
        if let Some(index) = self.focus
            && (mouse || pressed & (buttons::ENTER | buttons::SPACE) != 0)
        {
            self.waiting = false;
            for i in indices {
                let b = &self.buttons[i];
                if i != index && (self.top_only || !mouse || !b.contains(xy)) {
                    continue;
                }
                if !b.action.is_empty() {
                    actions.push(b.action.clone());
                }
                if b.forced.is_none() && b.condition.is_none() {
                    ops.push(json!({"op":"set_paint","id":Button::layer(i),"paint":b.paint(2)}));
                }
            }
        }
        Ok((ops, actions))
    }
}

impl Player {
    pub(super) fn poll_buttons(&mut self, h: &mut dyn HostServices, f: InputFrame) -> Result<()> {
        let depth = self.s.stack.len();
        self.s.choices.regions.retain(|(d, _)| *d <= depth);
        if self.s.events.locked || self.s.choices.buttons.is_empty() {
            return Ok(());
        }
        let mut styles = vec![];
        for i in 0..self.s.choices.buttons.len() {
            let b = &self.s.choices.buttons[i];
            if b.forced.is_some() {
                continue;
            }
            if let Some(condition) = b.condition.clone() {
                let on = self
                    .s
                    .evaluate(h, self.id, self.dict.as_deref(), &condition)?
                    != 0;
                let b = &self.s.choices.buttons[i];
                let paint = match &b.highlight {
                    Some(file) if on => json!({"kind":"image","asset":file}),
                    _ => b.paint(usize::from(on || self.s.choices.focus == Some(i))),
                };
                styles.push(json!({"op":"set_paint","id":Button::layer(i),"paint":paint}));
            }
        }
        let before = self.s.choices.focus;
        let (ops, actions) = self.s.choices.handle(f, self.s.pressed)?;
        if let Some(index) = self.s.choices.focus {
            let click =
                self.s.pressed & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0;
            let cue = self.s.choices.buttons[index].sounds[usize::from(click)].clone();
            if !cue.is_empty() && (click || before != Some(index)) {
                let name = format!(
                    "vn_{}_{}Sound",
                    self.s.choices.buttons[index].name,
                    if click { "clicked" } else { "touched" }
                );
                self.sound(h, "soundEffect", &[&name, &cue], false)?;
            }
        }
        styles.extend(ops);
        for op in &mut styles {
            if let Some(asset) = op["paint"]["asset"]
                .as_str()
                .and_then(|s| s.strip_prefix("Images/"))
                && let Some(id) = op["id"].as_u64()
                && let Some((paint, _)) = self.animated_image(h, id as u32, asset)?
            {
                op["paint"] = paint;
            }
        }
        if !styles.is_empty() {
            self.publish(h, json!(styles))?;
        }
        self.s.events.queue.extend(actions);
        Ok(())
    }
    pub(super) fn button(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        hidden: bool,
    ) -> Result<()> {
        // Capture string-valued command and condition arguments while
        // their defining script is still in scope.
        let captured = |arg: &str| -> Option<&str> {
            let key = arg.strip_prefix('(')?.strip_suffix(')')?.trim();
            match self.s.vars.get(key)? {
                expr::Value::Text(s) => Some(s.as_str()),
                _ => None,
            }
        };
        let panel = &mut self.s.choices;
        let skin = |v: &[&str]| -> Result<[String; 3]> {
            Ok([
                path("Images", v[0])?,
                path("Images", v[1])?,
                path("Images", v[2])?,
            ])
        };
        match (op, args) {
            ("touchableRes", [_, _, _, tail @ ..]) if tail.len() <= 3 => {
                panel.sounds = [
                    tail.first().copied().unwrap_or("").to_string(),
                    tail.get(1).copied().unwrap_or("").to_string(),
                ];
                panel.highlight = tail
                    .get(2)
                    .filter(|v| !v.is_empty())
                    .map(|v| path("Images", v))
                    .transpose()?;
                panel.skin = Some(skin(args)?);
            }
            ("touchFilterRange", [mode]) => {
                panel.top_only = match *mode {
                    "1" => true,
                    "0" => false,
                    _ => bail!("touch order"),
                }
            }
            (
                "onTouchStart" | "onTouchExit" | "touchStateForce" | "touchArea"
                | "touchAreaScreen" | "touchAlpha" | "highlight_if",
                [name, rest @ ..],
            ) => {
                let re = objects::pattern_regex(name)?;
                let mut ops = vec![];
                let mut found = false;
                for (i, b) in panel
                    .buttons
                    .iter_mut()
                    .enumerate()
                    .filter(|(_, b)| !b.name.is_empty() && re.is_match(&b.name))
                {
                    found = true;
                    match (op, rest) {
                        ("onTouchStart", _) => b.enter = Some(events::action(rest)?),
                        ("onTouchExit", _) => b.exit = Some(events::action(rest)?),
                        ("highlight_if", [condition]) => {
                            b.condition = Some(captured(condition).unwrap_or(condition).to_string())
                        }
                        ("touchAlpha", [alpha]) => b.threshold = alpha.parse()?,
                        ("touchArea" | "touchAreaScreen", [x, y, w, h]) => {
                            let mut hit: [i32; 4] =
                                [x.parse()?, y.parse()?, w.parse()?, h.parse()?];
                            ensure!(hit[2] > 0 && hit[3] > 0, "invalid touch area");
                            if op == "touchArea" {
                                for (p, base) in hit[..2].iter_mut().zip(b.rect) {
                                    *p = p.checked_add(base).context("area overflow")?;
                                }
                            }
                            b.hit = hit;
                        }
                        ("touchStateForce", [state]) => {
                            b.forced = if *state == "false" {
                                None
                            } else {
                                let index = state.parse::<usize>()?;
                                ensure!(index < 3, "invalid touch state");
                                Some(index)
                            };
                            let state = b.forced.unwrap_or(usize::from(panel.focus == Some(i)));
                            ops.push(json!({"op":"set_paint","id":Button::layer(i),"paint":b.paint(state)}));
                        }
                        _ => bail!("invalid {op} arguments"),
                    }
                }
                ensure!(found, "unknown touch target {name}");
                if !ops.is_empty() {
                    self.publish(h, json!(ops))?;
                }
            }
            ("button", [name, rest @ ..]) => {
                let (images, rest) = if rest
                    .first()
                    .is_some_and(|s| s.starts_with('(') || s.parse::<i32>().is_ok())
                {
                    (
                        panel.skin.clone().context("button needs touchableRes")?,
                        rest,
                    )
                } else {
                    ensure!(rest.len() >= 3, "missing button images");
                    (skin(rest)?, &rest[3..])
                };
                let [x, y, layer, body @ ..] = rest else {
                    bail!("invalid button definition")
                };
                let pixels = body
                    .iter()
                    .take(2)
                    .any(|v| matches!(*v, "透明無視" | "ignoreTrans"));
                let mut body = body;
                while matches!(
                    body.first(),
                    Some(
                        &("カメラ付着"
                            | "カメラ無視"
                            | "nocamera"
                            | "on_camera"
                            | "透明無視"
                            | "ignoreTrans")
                    )
                ) {
                    body = &body[1..];
                }
                let action = match body {
                    [] => String::new(),
                    [arg] => events::action(&[captured(arg).unwrap_or(arg)])?,
                    _ => events::action(body)?,
                };
                let [w, height] = h
                    .image_size(self.id, &images[0])
                    .with_context(|| format!("button skin {}", images[0]))?;
                let mut number = |s: &str| self.s.evaluate(h, self.id, self.dict.as_deref(), s);
                let rect = [
                    number(x)?,
                    number(y)?,
                    i32::try_from(w)?,
                    i32::try_from(height)?,
                ];
                let order = number(layer)?;
                let panel = &mut self.s.choices;
                let b = Button {
                    coverage: None,
                    name: name.to_string(),
                    sounds: panel.sounds.clone(),
                    highlight: panel.highlight.clone(),
                    remove_at: None,
                    space: panel.space.clone(),
                    rect,
                    order,
                    images,
                    action,
                    has_label: false,
                    hit: rect,
                    forced: None,
                    enter: None,
                    exit: None,
                    condition: None,
                    threshold: 255,
                    opacity: if hidden { 0 } else { 255 },
                    inactive: false,
                    script: self.s.at.file.clone(),
                };
                let index = panel
                    .buttons
                    .iter()
                    .position(|item| item.name == *name)
                    .or_else(|| panel.buttons.iter().position(|b| b.name.is_empty()))
                    .unwrap_or(panel.buttons.len());
                ensure!(index < 256, "button count limit");
                if pixels {
                    let area = u64::from(w) * u64::from(height);
                    ensure!(
                        area <= 4_000_000
                            && panel
                                .buttons
                                .iter()
                                .filter_map(|b| b.coverage.as_ref())
                                .map(|p| p.len())
                                .sum::<usize>()
                                + (area as usize).div_ceil(8)
                                <= 4 << 20,
                        "button mask budget"
                    );
                    let asset = crysirror_core::image_processing::ImageInput::Asset {
                        path: b.images[0].clone(),
                        size: [w, height],
                        fingerprint: None,
                    };
                    self.pending = Some(platform::Pending::Button(
                        index,
                        h.image_metadata(self.id)?
                            .begin_process(asset, Arc::from(&b"[]"[..]))?,
                    ));
                }
                let id = Button::layer(index);
                let mut ops = vec![
                    json!({"op":"put","layer":{"id":id,"order":[order,id],"rect":rect,"opacity":b.opacity,"paint":b.paint(0)}}),
                ];
                if index == panel.buttons.len() {
                    panel.buttons.push(b)
                } else {
                    if panel.buttons[index].has_label {
                        ops.push(json!({"op":"remove","id":id+1}));
                    }
                    panel.buttons[index] = b;
                }
                if !panel.active.is_empty() {
                    panel.refresh_active()?;
                }
                self.s.animations.remove(id);
                self.publish(h, json!(ops))?;
            }
            ("btnText", [name, font, size, tail @ ..]) => {
                let (i, b) = panel
                    .buttons
                    .iter_mut()
                    .enumerate()
                    .find(|(_, b)| b.name == *name)
                    .context("unknown button")?;
                let (dx, dy, text) = match tail {
                    [text] => (0, 0, text),
                    [x, y, text] => (x.parse::<i32>()?, y.parse::<i32>()?, text),
                    _ => bail!("button text operands"),
                };
                let id = Button::layer(i) + 1;
                let size = size.parse::<u16>()?;
                ensure!((1..=512).contains(&size), "button text size");
                let [x, y, w, height] = b.rect;
                let metrics =
                    h.text_measurement(self.id)?
                        .measure_simple(font, f32::from(size), text)?;
                let advance = metrics.advance.round() as i32;
                let line = metrics.line_height.round() as i32;
                let rect = [
                    x.saturating_add(dx)
                        .saturating_add(w.saturating_sub(advance) / 2),
                    y.saturating_add(dy)
                        .saturating_add(height.saturating_sub(line) / 2),
                    w.max(advance),
                    height.max(line),
                ];
                let order = b.order;
                b.has_label = true;
                self.publish(h,json!([{"op":"put","layer":{"id":id,"order":[order,id],"rect":rect,"paint":{"kind":"text","font":font,"size":size,"text":text,"color":[255,255,255,255]}}}]))?;
            }
            ("btnAliveRegion", []) => {
                let region = (self.s.stack.len(), self.s.at.file.clone());
                panel.regions.retain(|(depth, _)| *depth < region.0);
                panel.regions.push(region);
            }
            ("btnsAllActive", []) | ("btnsActiveStack", ["clear"]) => {
                panel.active.clear();
                panel.refresh_active()?;
            }
            ("btnsActiveStack", ["pop"]) => {
                panel.active.pop();
                panel.refresh_active()?;
            }
            ("btnsOnlyActive", [name]) | ("btnsActiveStack", ["push" | "overwrite", name]) => {
                match (op, args[0]) {
                    ("btnsOnlyActive", _) => panel.active.clear(),
                    (_, "overwrite") => drop(panel.active.pop()),
                    _ => {}
                }
                ensure!(panel.active.len() < ACTIVE_LIMIT, "active button stack");
                panel.active.push(name.to_string());
                panel.refresh_active()?;
            }
            ("setButtonGroup", [prefix]) => {
                panel.group = Some(prefix.to_string());
                panel.focus = None;
                panel.last_pointer = None;
            }
            ("wait", [_, group @ ..]) => {
                // Without a group, every button ends the wait.
                if let [prefix] = group {
                    ensure!(
                        panel.group.as_deref() == Some(*prefix),
                        "unknown button group"
                    );
                }
                ensure!(!panel.eligible().is_empty(), "no button to wait for");
                panel.waiting = true;
            }
            _ => bail!("unsupported button arguments for {op}"),
        }
        Ok(())
    }
}

#[test]
fn hit_test_only_the_selected_group() -> Result<()> {
    let sample = |name: &str, order| Button {
        coverage: None,
        name: name.into(),
        sounds: Default::default(),
        highlight: None,
        remove_at: None,
        space: String::new(),
        rect: [2, 2, 10, 10],
        order,
        images: Default::default(),
        action: format!("jump {name}"),
        has_label: false,
        hit: [2, 2, 10, 10],
        forced: None,
        enter: None,
        exit: None,
        condition: None,
        threshold: 255,
        opacity: 255,
        inactive: false,
        script: String::new(),
    };
    let mut p = Choices {
        buttons: vec![sample("a1", 0), sample("b", 2), sample("a2", 1)],
        waiting: true,
        top_only: true,
        group: Some("a".into()),
        ..Default::default()
    };
    let mut f = InputFrame {
        pointer_x: 12,
        pointer_y: 2,
        ..Default::default()
    };
    assert!(p.handle(f, buttons::MOUSE_LEFT)?.1.is_empty());
    f.pointer_x = 11;
    assert_eq!(p.handle(f, buttons::MOUSE_LEFT)?.1, ["jump a2"]);
    p.group = None;
    p.waiting = true;
    assert!(p.valid());
    assert_eq!(p.handle(f, buttons::MOUSE_LEFT)?.1, ["jump b"]);
    assert!(!p.waiting());
    p.group = Some("a".into());
    for (pattern, action) in [("(?!)", None), ("(?!a2).*", Some("jump a1")), ("b", None)] {
        p.active = vec![pattern.into()];
        p.refresh_active()?;
        assert_eq!(
            p.handle(f, buttons::MOUSE_LEFT)?.1.first().map(|s| &**s),
            action
        );
    }
    Ok(())
}
