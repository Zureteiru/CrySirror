// SPDX-License-Identifier: MPL-2.0
//! CHANGE.exe 4286f1 / 428bc3 write ten 0x226-byte selection records.
//! The modal loop at 44d3b0 composites two Gra sources per enabled
//! record. 4297ca..429ba6 configure and query a separate Win32 edit box.
//! Only the presenter owns the host's IME queue and presentation leases.
use crate::vm::{Action, State};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    service::{
        HostServices, InputFrame, TextInputCompositionFont, TextInputSessionHandle,
        TextInputSessionSpec, buttons,
    },
    state::ClientId,
    vm::VmYield,
};
use encoding_rs::SHIFT_JIS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const COUNT: usize = 10;
const CHOICE: u32 = 15000;
const EDIT: u32 = 15040;

#[derive(Default, Serialize, Deserialize)]
struct Button {
    // Two Gra IDs, normal/focused position, source position, extent,
    // then font and normal/focused text offsets. Native stores WORDs.
    fields: [u16; 19],
    label: [String; 2],
    enabled: bool,
}
impl Button {
    fn pair(&self, index: usize) -> [i32; 2] {
        [self.fields[index].into(), self.fields[index + 1].into()]
    }
    fn inside(&self, [x, y]: [i32; 2]) -> bool {
        let [left, top] = self.pair(2);
        let [w, h] = self.pair(10);
        left < x && x < left + w && top < y && y < top + h
    }
    fn draw(&self, state: &State, index: usize, focused: bool, ops: &mut Vec<Value>) -> Result<()> {
        let side = usize::from(focused);
        let [x, y] = self.pair(2 + 2 * side);
        let [sx, sy] = self.pair(6 + 2 * side);
        let [w, h] = self.pair(10 + 2 * side);
        let [dx, dy] = self.pair(15 + 2 * side);
        let plane = crate::scene::slot(self.fields[side].into())?;
        let (path, [sw, sh]) = state
            .scene
            .source(plane)
            .with_context(|| format!("EAGLS menu source {plane} is not an image"))?;
        ensure!(
            w > 0 && h > 0 && (sx + w) as u32 <= sw && (sy + h) as u32 <= sh,
            "invalid EAGLS menu region"
        );
        let uv = [
            sx as f32 / sw as f32,
            sy as f32 / sh as f32,
            (sx + w) as f32 / sw as f32,
            (sy + h) as f32 / sh as f32,
        ];
        let layer = CHOICE + 2 * index as u32;
        ops.push(json!({"op":"put","layer":{"id":layer,"order":[20,layer],"rect":[x,y,w,h],"uv":uv,"paint":{"kind":"image","asset":path}}}));
        let color = if focused { 255 } else { 150 };
        let size = state
            .scene
            .fonts
            .get(&i32::from(self.fields[14]))
            .map_or(24, |v| v[0].clamp(1, 256));
        ops.push(json!({"op":"put","layer":{"id":layer+1,"order":[21,layer],
            "rect":[x+dx,y+dy,(w-dx).max(1),(h-dy).max(1)],"paint":{"kind":"text","text":self.label[side],"font":"default","size":size,
            "color":[color,color,color,255]}}}));
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
struct Selection {
    dest: String,
    save: bool,
    entry: i32,
    exit: i32,
    mode: i32,
    focus: Option<usize>,
    preset_deadline: Option<u64>,
    pointer: [i32; 2],
}
#[derive(Serialize, Deserialize)]
struct Edit {
    rect: [i32; 4],
    colors: [[u8; 3]; 3],
    height: i32,
    weight: i32,
    limit: usize,
    initial: String,
}
impl Edit {
    fn spec(&self) -> TextInputSessionSpec {
        TextInputSessionSpec {
            capture: true,
            // The Win32 edit uses a Shift-JIS LOGFONT at 408230.
            composition_font: Some(TextInputCompositionFont {
                family: "ＭＳ ゴシック".into(),
                height: self.height,
                weight: self.weight,
                charset: 128,
            }),
            cursor_area: Some(self.rect),
            max_committed_bytes: 4096,
            ..Default::default()
        }
    }
}
// 42decd opens dialog resource 151. Its 295 x 50 dialog-unit template
// has exactly one EDIT (0x437) and one default pushbutton (IDOK).
struct Prompt {
    dest: String,
    prior: Option<Edit>,
    prior_text: String,
    panel: [i32; 4],
    confirm: [i32; 4],
}
impl Prompt {
    fn draw(&self, ops: &mut Vec<Value>) {
        let [x, y, w, h] = self.confirm;
        ops.push(
            json!({"op":"put","layer":{"id":EDIT+2,"order":[21,99],"rect":self.panel,
            "paint":{"kind":"solid","color":[238,238,238,255]}}}),
        );
        ops.push(
            json!({"op":"put","layer":{"id":EDIT+3,"order":[22,2],"rect":self.confirm,
            "paint":{"kind":"solid","color":[58,86,124,255]}}}),
        );
        ops.push(json!({"op":"put","layer":{"id":EDIT+4,"order":[22,3],"rect":[x+w/3,y+h/7,w-w/3,h],
            "paint":{"kind":"text","font":"default","size":(h*2/3).max(1),"text":"OK","color":[255,255,255,255]}}}));
    }
    fn clicked(&self, input: InputFrame, edge: u64) -> bool {
        edge & buttons::MOUSE_LEFT != 0
            && crysirror_core::region_map::contains_rect(
                self.confirm.map(i64::from),
                [input.pointer_x.into(), input.pointer_y.into()],
            )
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Controls {
    buttons: [Button; COUNT],
    selection: Option<Selection>,
    #[serde(skip)]
    prompt: Option<Prompt>,
    #[serde(skip)]
    album: Option<bool>,
    #[serde(skip)]
    gallery: Option<Gallery>,
    edit: Option<Edit>,
    active: bool,
    text: String,
}
fn encoded_len(text: &str) -> Result<usize> {
    let (bytes, _, invalid) = SHIFT_JIS.encode(text);
    ensure!(!invalid && !text.contains('\0'), "invalid EAGLS CP932 text");
    Ok(bytes.len())
}
impl Controls {
    pub fn validate(&self) -> Result<()> {
        for b in &self.buttons {
            for label in &b.label {
                ensure!(encoded_len(label)? < 255, "EAGLS choice label overflow")
            }
        }
        if let Some(s) = &self.selection {
            ensure!(
                !self.active
                    && self.buttons.iter().any(|b| b.enabled)
                    && s.focus.is_none_or(|i| i < COUNT && self.buttons[i].enabled)
                    && s.dest.len() <= 4096,
                "invalid EAGLS selection"
            );
        }
        ensure!(
            !self.active || self.edit.is_some(),
            "missing EAGLS edit configuration"
        );
        ensure!(
            encoded_len(&self.text)? <= 254,
            "invalid EAGLS input buffer"
        );
        if let Some(e) = &self.edit {
            e.spec().validate()?;
            ensure!(
                e.limit <= 4095
                    && encoded_len(&e.initial)? < 4096
                    && (1..=4096).contains(&e.height),
                "invalid EAGLS edit box"
            );
        }
        Ok(())
    }
    fn finish_edit(&mut self) {
        // 407fdc gets up to 254 bytes, then clears a name made up only
        // of ASCII spaces and/or CP932 ideographic spaces.
        if self.text.chars().all(|c| matches!(c, ' ' | '　')) {
            self.text.clear();
        }
        self.active = false;
    }
    fn append(&mut self, committed: &str) {
        let Some(e) = &self.edit else { return };
        let max = if self.prompt.is_some() {
            4095
        } else if e.limit == 0 {
            254
        } else {
            e.limit.min(254)
        };
        let mut used = encoded_len(&self.text).unwrap_or(max);
        for ch in committed.chars() {
            if ch.is_control() {
                continue;
            }
            let Ok(len) = encoded_len(ch.encode_utf8(&mut [0; 4])) else {
                continue;
            };
            if used + len > max {
                break;
            }
            self.text.push(ch);
            used += len;
        }
    }
    fn update_selection(&mut self, input: InputFrame, edge: u64) -> Option<usize> {
        let s = self.selection.as_mut()?;
        let p = [input.pointer_x, input.pointer_y];
        let mouse = edge & buttons::MOUSE_LEFT != 0;
        if p != s.pointer || mouse {
            s.pointer = p;
            s.focus = self.buttons.iter().position(|b| b.enabled && b.inside(p));
        }
        // 44e105 and 44e168 scan only to the end of the table.
        // An unavailable next option leaves the current index selected.
        let next = if edge & buttons::UP != 0 {
            (0..s.focus.unwrap_or(COUNT))
                .rev()
                .find(|i| self.buttons[*i].enabled)
        } else if edge & buttons::DOWN != 0 {
            (s.focus.map_or(0, |i| i + 1)..COUNT).find(|i| self.buttons[*i].enabled)
        } else {
            None
        };
        s.focus = next.or(s.focus);
        if mouse || edge & (buttons::ENTER | buttons::SPACE) != 0 {
            return s.focus;
        }
        None
    }
}

impl State {
    pub(super) fn controls(
        &mut self,
        id: u16,
        a: &[String],
        now: u64,
        input: InputFrame,
    ) -> Result<Action> {
        let valid = match id {
            70 => a.len() == 20,
            71 => a.len() == 4,
            72 => matches!(a.len(), 5 | 6),
            90 | 94 | 130..=132 => a.len() <= 1,
            91 => a.len() == 17,
            172 => a.len() == 2,
            92 | 93 => a.len() == 1,
            _ => false,
        };
        ensure!(valid, "invalid EAGLS control {id} arity {}", a.len());
        let alternate = matches!(id, 131 | 132) && self.uses_combo();
        let r = &mut self.regs;
        let st = &mut self.controls;
        let n = |i: usize| r.int(&a[i]);
        match id {
            70 | 71 => {
                let index = n(0)? as usize;
                let row = st
                    .buttons
                    .get_mut(index)
                    .context("invalid EAGLS option index")?;
                if id == 70 {
                    let mut fields = [0u16; 19];
                    for (i, v) in fields.iter_mut().enumerate() {
                        *v = n(1 + i)? as u16;
                    }
                    row.fields = fields;
                } else {
                    let labels = [r.string(&a[1])?, r.string(&a[2])?];
                    for s in &labels {
                        ensure!(encoded_len(s)? < 255, "EAGLS option text too long")
                    }
                    row.enabled = n(3)? == 1;
                    row.label = labels;
                }
            }
            72 => {
                ensure!(
                    st.selection.is_none() && !st.active,
                    "nested EAGLS modal controls"
                );
                ensure!(
                    st.buttons.iter().any(|b| b.enabled),
                    "empty EAGLS selection"
                );
                let initial = n(4)?;
                let focus = if initial == -1 {
                    None
                } else {
                    ensure!(
                        st.buttons.get(initial as usize).is_some_and(|b| b.enabled),
                        "EAGLS initial choice unavailable"
                    );
                    Some(initial as usize)
                };
                let mode = if a.len() == 6 { n(5)? } else { 0 };
                ensure!(
                    (0..=2).contains(&mode),
                    "unsupported EAGLS selection mode {mode}"
                );
                st.selection = Some(Selection {
                    dest: a[0].clone(),
                    save: n(1)? != 0,
                    entry: n(2)?,
                    exit: n(3)?,
                    mode,
                    // 44df56..44e100 displays a forced selection before
                    // returning its index. A negative value uses live input.
                    preset_deadline: focus.map(|_| now.saturating_add(500)),
                    focus: focus.or_else(|| {
                        st.buttons
                            .iter()
                            .position(|b| b.enabled && b.inside([input.pointer_x, input.pointer_y]))
                    }),
                    pointer: [input.pointer_x, input.pointer_y],
                });
                return Ok(Action::Controls);
            }
            90 => {
                ensure!(
                    !st.active && st.selection.is_none(),
                    "nested EAGLS edit box"
                );
                let e = st
                    .edit
                    .as_ref()
                    .context("EAGLS EditBoxStart before configuration")?;
                let bytes = SHIFT_JIS.encode(&e.initial).0;
                let mut end = 254.min(bytes.len());
                st.text = loop {
                    if let Some(text) =
                        SHIFT_JIS.decode_without_bom_handling_and_without_replacement(&bytes[..end])
                    {
                        break text.into_owned();
                    }
                    end = end.checked_sub(1).context("invalid EAGLS initial name")?;
                };
                st.active = true;
                return Ok(Action::Controls);
            }
            91 => {
                ensure!(!st.active, "reconfigure active EAGLS edit box");
                let (x, y) = (n(0)?, n(1)?);
                let w = n(2)?.checked_sub(x).context("invalid EAGLS edit width")?;
                let h = n(3)?.checked_sub(y).context("invalid EAGLS edit height")?;
                let rgb = |i: usize| -> Result<[u8; 3]> {
                    Ok([n(i)? as u8, n(i + 1)? as u8, n(i + 2)? as u8])
                };
                let e = Edit {
                    rect: [x, y, w, h],
                    colors: [rgb(4)?, rgb(7)?, rgb(10)?],
                    height: n(13)?,
                    weight: n(14)?,
                    initial: r.string(&a[15])?,
                    limit: usize::try_from(n(16)?)?,
                };
                e.spec().validate()?;
                ensure!(
                    (1..=4096).contains(&e.height)
                        && e.limit < 4096
                        && encoded_len(&e.initial)? < 4096,
                    "invalid EAGLS edit parameters"
                );
                st.edit = Some(e);
            }
            92 => r.put(&a[0], i32::from(st.active))?,
            93 => {
                ensure!(!st.active, "EAGLS EditBoxGetItem while active");
                let key = r.string(&a[0])?;
                r.write(&key, st.text.clone())?;
            }
            94 => {
                st.finish_edit();
                return Ok(Action::Controls);
            }
            172 => {
                ensure!(
                    !st.active && st.selection.is_none(),
                    "nested EAGLS text prompt"
                );
                let initial = r.string(&a[0])?;
                ensure!(
                    encoded_len(&initial)? < 4096,
                    "EAGLS prompt string exceeds dialog buffer"
                );
                let dest = r.string(&a[1])?;
                ensure!(
                    r.exists(&dest),
                    "undeclared EAGLS prompt destination {dest}"
                );
                let [_, _, sw, sh] = self.scene.screen;
                let unit = if sw >= 590 && sh >= 100 { 2 } else { 1 };
                let (x, y) = (
                    (sw.max(295 * unit) - 295 * unit) / 2,
                    (sh.max(50 * unit) - 50 * unit) / 2,
                );
                let rect = |l: i32, t: i32, w: i32, h: i32| {
                    [x + l * unit, y + t * unit, w * unit, h * unit]
                };
                st.prompt = Some(Prompt {
                    dest,
                    prior: st.edit.take(),
                    prior_text: std::mem::take(&mut st.text),
                    panel: rect(0, 0, 295, 50),
                    confirm: rect(122, 29, 50, 14),
                });
                st.edit = Some(Edit {
                    rect: rect(7, 7, 281, 14),
                    height: 10 * unit,
                    weight: 400,
                    limit: 4095,
                    colors: [[255; 3], [0; 3], [255; 3]],
                    initial: String::new(),
                });
                st.text = initial;
                st.active = true;
                return Ok(Action::Controls);
            }
            130 => {
                let mode = if a.is_empty() { 0 } else { n(0)? };
                ensure!(
                    !st.active
                        && st.album.is_none()
                        && st.selection.is_none()
                        && st.gallery.is_none(),
                    "EAGLS nested gallery"
                );
                st.album = Some(mode == 2);
                return Ok(Action::Controls);
            }
            131 | 132 => {
                ensure!(
                    !st.active
                        && st.album.is_none()
                        && st.selection.is_none()
                        && st.gallery.is_none(),
                    "EAGLS nested gallery"
                );
                let kind = if id == 131 {
                    Kind::Pictures
                } else if alternate && !a.is_empty() && n(0)? == 1 {
                    Kind::Movies
                } else {
                    Kind::Replay
                };
                let mut g = Gallery {
                    kind,
                    alternate,
                    index: 0,
                };
                if kind == Kind::Replay {
                    let previous = r.int(":SceneFlg")?.max(1) as usize - 1;
                    if previous < g.pages().len() {
                        g.index = previous
                    }
                }
                st.gallery = Some(g);
                return Ok(Action::Controls);
            }
            _ => unreachable!(),
        }
        Ok(Action::Run)
    }
}

#[derive(Default)]
pub(crate) struct Presenter {
    music: Option<Music>,
    highlight: Highlight,
    page: Option<Page>,
    handle: Option<TextInputSessionHandle>,
    preedit: String,
    drawn: Vec<u32>,
    previous: u64,
}
fn submit(
    host: &mut dyn HostServices,
    client: ClientId,
    ops: Vec<Value>,
) -> crysirror_core::Result<()> {
    if !ops.is_empty() {
        let data = serde_json::to_vec(&json!({"layers":ops}))
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))?;
        host.submit_engine(client, 1, &data)?;
    }
    Ok(())
}
impl Presenter {
    pub fn gallery_active(&self) -> bool {
        self.music.is_some() || self.page.is_some()
    }
    pub fn editing(&self) -> bool {
        self.handle.is_some()
    }
    pub fn shutdown(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
    ) -> crysirror_core::Result<()> {
        self.highlight.clear(host, client)?;
        if let Some(h) = self.handle {
            host.release_text_input_session(client, h)?;
            self.handle = None;
        }
        let ops = self
            .drawn
            .iter()
            .rev()
            .map(|id| json!({"op":"remove","id":id}))
            .collect();
        submit(host, client, ops)?;
        self.drawn.clear();
        if let Some(music) = &mut self.music {
            while let Some(key) = music.keys.last() {
                host.release_image_resource(client, key)?;
                music.keys.pop();
            }
        }
        self.music = None;
        if let Some(page) = &mut self.page {
            while let Some(key) = page.published.last() {
                host.release_image_resource(client, key)?;
                page.published.pop();
            }
        }
        self.page = None;
        self.preedit.clear();
        Ok(())
    }
    fn show(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
        ops: Vec<Value>,
    ) -> Result<()> {
        let ids = ops
            .iter()
            .map(|op| op["layer"]["id"].as_u64().unwrap() as u32)
            .collect();
        submit(host, client, ops)?;
        self.drawn = ids;
        Ok(())
    }
    pub fn poll(
        &mut self,
        state: &mut State,
        host: &mut dyn HostServices,
        client: ClientId,
        input: InputFrame,
    ) -> Result<Option<VmYield>> {
        let edge = input.buttons_pressed | (input.buttons_down & !self.previous);
        self.previous = input.buttons_down;
        if state.controls.active {
            let mut redraw = false;
            if let Some(handle) = self.handle {
                let text = host.take_text_input_committed(client, handle)?;
                let info = host.text_input_session_info(client, handle)?;
                ensure!(info.handle == handle, "EAGLS text session mismatch");
                if self.preedit != *info.preedit {
                    redraw = true;
                    self.preedit = (*info.preedit).clone()
                }
                if !text.is_empty() {
                    state.controls.append(&text);
                    redraw = true
                }
                if self.preedit.is_empty() && edge & buttons::BACKSPACE != 0 {
                    state.controls.text.pop();
                    redraw = true
                }
                if self.preedit.is_empty()
                    && (edge & buttons::ENTER != 0
                        || state
                            .controls
                            .prompt
                            .as_ref()
                            .is_some_and(|p| p.clicked(input, edge)))
                {
                    self.shutdown(host, client)?;
                    if let Some(prompt) = state.controls.prompt.take() {
                        // WM_CLOSE reads the edit buffer, then 427aab resolves
                        // the destination name and assigns the typed register.
                        let result = std::mem::replace(&mut state.controls.text, prompt.prior_text);
                        state.controls.edit = prompt.prior;
                        state.controls.active = false;
                        state.regs.write(&prompt.dest, result)?;
                    } else {
                        state.controls.finish_edit();
                    }
                    return Ok(None);
                }
            } else {
                let spec = state
                    .controls
                    .edit
                    .as_ref()
                    .context("missing EAGLS edit state")?
                    .spec();
                self.handle = Some(host.open_text_input_session(client, spec)?);
                redraw = true;
            }
            if redraw {
                let e = state
                    .controls
                    .edit
                    .as_ref()
                    .context("missing EAGLS edit state")?;
                let [x, y, w, h] = e.rect;
                let [r, g, b] = e.colors[0];
                let [tr, tg, tb] = e.colors[1];
                let text = format!("{}{}", state.controls.text, self.preedit);
                let mut ops = vec![
                    json!({"op":"put","layer":{"id":EDIT,"order":[22,0],"rect":e.rect,"paint":{"kind":"solid","color":[r,g,b,255]}}}),
                    json!({"op":"put","layer":{"id":EDIT+1,"order":[22,1],"rect":[x+1,y,w,h],"paint":{"kind":"text","font":"default","size":e.height,"color":[tr,tg,tb,255],"text":text}}}),
                ];
                if let Some(p) = &state.controls.prompt {
                    p.draw(&mut ops);
                }
                self.show(host, client, ops)?;
            }
            if state.controls.prompt.is_some() {
                return Ok(Some(VmYield::BudgetExhausted));
            }
            // The edit window is modeless. Events 92/93 and script-driven
            // close must remain runnable while the presenter owns input.
            return Ok(None);
        }
        if self.handle.is_some() {
            self.shutdown(host, client)?;
        }
        if let Some(selection) = state.controls.selection.as_ref() {
            let first = self.drawn.is_empty();
            let previous = selection.focus;
            if first && state.regs.int(":MouseAutoMoveFlg")? == 1 {
                let [x, y] = state.scene.menu_cursor;
                host.warp_pointer(client, x, y)?;
            }
            let answer = if first {
                None
            } else if let Some(until) = selection.preset_deadline {
                if host.now_ms() < until && state.regs.int(":SkipFlg")? != 1 {
                    return Ok(Some(VmYield::WaitUntil(until)));
                }
                selection.focus
            } else {
                state.controls.update_selection(input, edge)
            };
            if let Some(answer) = answer {
                // 44e92a clears skip, auto and super-skip on completion.
                for key in [":SkipFlg", ":AutoFlg", ":SuperSkipFlg"] {
                    state.regs.put(key, 0)?;
                }
                if state.controls.selection.as_ref().unwrap().save {
                    state.set_quick(true)?;
                }
                let selection = state.controls.selection.take().unwrap();
                state.regs.put(&selection.dest, answer as i32)?;
                self.shutdown(host, client)?;
                return Ok(None);
            }
            let focused = state.controls.selection.as_ref().unwrap().focus;
            if first || focused != previous {
                let mut ops = Vec::new();
                for (i, b) in state.controls.buttons.iter().enumerate() {
                    if b.enabled {
                        b.draw(state, i, focused == Some(i), &mut ops)?
                    }
                }
                self.show(host, client, ops)?;
            }
            return Ok(Some(VmYield::BudgetExhausted));
        }
        if !self.drawn.is_empty() {
            self.shutdown(host, client)?;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Result as Io,
        path::VfsPath,
        service::{FileSystem, TextInputFontOutcome, TextInputSessionInfo},
    };
    use std::sync::Arc;

    #[derive(Default)]
    struct Host {
        committed: String,
        preedit: String,
        opened: Option<TextInputSessionSpec>,
        ops: Vec<Value>,
    }
    const CLIENT: ClientId = ClientId(3);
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
            0
        }
        fn submit(&mut self, _: ClientId, _: &[crysirror_core::state::Command]) -> Io<()> {
            unreachable!()
        }
        fn submit_engine(&mut self, id: ClientId, schema: u32, bytes: &[u8]) -> Io<()> {
            assert_eq!((id, schema), (CLIENT, 1));
            let batch: Value = serde_json::from_slice(bytes).unwrap();
            self.ops
                .extend_from_slice(batch["layers"].as_array().unwrap());
            Ok(())
        }
        fn open_text_input_session(
            &mut self,
            client: ClientId,
            spec: TextInputSessionSpec,
        ) -> Io<TextInputSessionHandle> {
            assert_eq!(client, CLIENT);
            assert!(spec.capture && spec.ime_allowed);
            assert!(self.opened.replace(spec).is_none());
            Ok(TextInputSessionHandle {
                serial: 11,
                client,
                owner: 5,
            })
        }
        fn text_input_session_info(
            &self,
            id: ClientId,
            handle: TextInputSessionHandle,
        ) -> Io<TextInputSessionInfo> {
            assert_eq!(handle.client, id);
            Ok(TextInputSessionInfo {
                handle,
                spec: self.opened.clone().unwrap(),
                revision: 0,
                presented_revision: 0,
                committed: Arc::default(),
                preedit: Arc::new(self.preedit.clone()),
                preedit_cursor: None,
                focused: true,
                platform_ime_enabled: None,
                font_outcome: TextInputFontOutcome::NotRequested,
            })
        }
        fn take_text_input_committed(
            &mut self,
            id: ClientId,
            handle: TextInputSessionHandle,
        ) -> Io<Arc<String>> {
            assert_eq!(handle.client, id);
            Ok(Arc::new(std::mem::take(&mut self.committed)))
        }
        fn release_text_input_session(
            &mut self,
            id: ClientId,
            handle: TextInputSessionHandle,
        ) -> Io<()> {
            assert_eq!(handle.client, id);
            assert!(self.opened.take().is_some());
            Ok(())
        }
    }
    fn op(s: &mut State, id: u16, args: &str) -> Result<Action> {
        let fields = if args.is_empty() {
            Vec::new()
        } else {
            args.split(',').map(String::from).collect()
        };
        s.controls(id, &fields, 0, InputFrame::default())
    }
    fn choice() -> Result<State> {
        let mut s = State::new("Main.dat".into());
        s.regs.declare("_answer", 0)?;
        s.scene
            .picture(3, "choices".into(), "CG/choices.bmp".into(), [400, 80])?;
        op(
            &mut s,
            70,
            "2,3,3,15,60,22,55,0,0,200,40,200,40,200,40,0,6,5,4,3",
        )?;
        op(&mut s, 71, "2,\"A\",\"B\",1")?;
        Ok(s)
    }
    #[test]
    fn native_choice_hit_box_highlight_and_selection_snapshot() -> Result<()> {
        let mut s = choice()?;
        let mut presenter = Presenter::default();
        let mut h = Host::default();
        let mut input = InputFrame::default();
        assert_eq!(op(&mut s, 72, "_answer,1,0,1,-1")?, Action::Controls);
        assert!(presenter.poll(&mut s, &mut h, CLIENT, input)?.is_some());
        assert_eq!(h.ops[0]["layer"]["rect"], json!([15, 60, 200, 40]));
        assert_eq!(h.ops[1]["layer"]["paint"]["text"], "A");
        input.pointer_y = 75;
        input.pointer_x = 15;
        input.buttons_pressed = buttons::MOUSE_LEFT;
        assert!(presenter.poll(&mut s, &mut h, CLIENT, input)?.is_some());
        input.pointer_x += 1;
        input.buttons_pressed = 0;
        presenter.poll(&mut s, &mut h, CLIENT, input)?;
        assert_eq!(h.ops[2]["layer"]["uv"], json!([0.5, 0.5, 1.0, 1.0]));
        assert_eq!(h.ops[3]["layer"]["paint"]["text"], "B");
        input.buttons_pressed = buttons::MOUSE_LEFT;
        assert!(presenter.poll(&mut s, &mut h, CLIENT, input)?.is_none());
        assert_eq!(s.regs.int("_answer")?, 2);
        assert!(s.quick.is_some());
        assert_eq!(h.ops.last().unwrap()["op"], "remove");
        Ok(())
    }
    #[test]
    fn forced_selection_uses_deadline_or_skip() -> Result<()> {
        let mut s = choice()?;
        op(&mut s, 72, "_answer,0,1,1,2")?;
        let mut p = Presenter::default();
        let mut h = Host::default();
        let i = InputFrame::default();
        p.poll(&mut s, &mut h, CLIENT, i)?;
        assert!(matches!(
            p.poll(&mut s, &mut h, CLIENT, i)?,
            Some(VmYield::WaitUntil(500))
        ));
        s.regs.put(":SkipFlg", 1)?;
        assert!(p.poll(&mut s, &mut h, CLIENT, i)?.is_none());
        assert_eq!(s.regs.int("_answer")?, 2);
        assert_eq!(s.regs.int(":SkipFlg")?, 0);
        Ok(())
    }
    #[test]
    fn keyboard_selection_skips_disabled_records() -> Result<()> {
        let mut s = choice()?;
        op(&mut s, 71, "3,\"disabled\",\"disabled\",2")?;
        op(&mut s, 71, "7,\"B\",\"B\",1")?;
        op(&mut s, 72, "_answer,0,1,0,-1,2")?;
        s.controls.validate()?;
        let i = InputFrame::default();
        assert_eq!(s.controls.update_selection(i, buttons::DOWN), None);
        assert_eq!(s.controls.update_selection(i, buttons::DOWN), None);
        assert_eq!(s.controls.update_selection(i, buttons::ENTER), Some(7));
        assert_eq!(
            s.controls
                .update_selection(i, buttons::DOWN | buttons::ENTER),
            Some(7)
        );
        assert_eq!(
            s.controls.update_selection(i, buttons::UP | buttons::ENTER),
            Some(2)
        );
        Ok(())
    }
    #[test]
    fn edit_session_ime_limits_close_and_indirect_read() -> Result<()> {
        let mut s = State::new("name.dat".into());
        s.regs.declare("_editing", 0)?;
        s.regs.declare("_name", 1)?;
        op(
            &mut s,
            91,
            "10,20,245,62,0,0,0,255,255,255,0,0,0,24,500,\"AB\",5",
        )?;
        op(&mut s, 90, "")?;
        let mut p = Presenter::default();
        let mut h = Host::default();
        let mut i = InputFrame::default();
        assert!(p.poll(&mut s, &mut h, CLIENT, i)?.is_none());
        assert!(p.editing());
        assert_eq!(
            h.opened.as_ref().unwrap().cursor_area,
            Some([10, 20, 235, 42])
        );
        op(&mut s, 92, "_editing")?;
        assert_eq!(s.regs.int("_editing")?, 1);
        assert!(op(&mut s, 93, "\"_name\"").is_err());
        i.buttons_pressed = buttons::BACKSPACE;
        p.poll(&mut s, &mut h, CLIENT, i)?;
        h.preedit = "か".into();
        i.buttons_pressed = buttons::ENTER;
        p.poll(&mut s, &mut h, CLIENT, i)?;
        assert!(p.editing());
        assert_eq!(s.controls.text, "A");
        h.preedit.clear();
        h.committed = "仮名extra".into();
        p.poll(&mut s, &mut h, CLIENT, i)?;
        assert!(!p.editing());
        assert!(h.opened.is_none());
        op(&mut s, 92, "_editing")?;
        assert_eq!(s.regs.int("_editing")?, 0);
        op(&mut s, 93, "\"_name\"")?;
        assert_eq!(s.regs.string("_name")?, "A仮名");
        op(
            &mut s,
            91,
            "10,20,245,62,0,0,0,255,255,255,0,0,0,24,500,\"　 \",10",
        )?;
        op(&mut s, 90, "")?;
        p.poll(&mut s, &mut h, CLIENT, InputFrame::default())?;
        op(&mut s, 94, "")?;
        p.poll(&mut s, &mut h, CLIENT, InputFrame::default())?;
        op(&mut s, 93, "\":NameSuffix\"")?;
        assert_eq!(s.regs.string(":NameSuffix")?, "");
        assert!(!p.editing());
        Ok(())
    }
    #[test]
    fn modal_text_waits_for_confirm_and_restores_edit_state() -> Result<()> {
        let mut s = State::new("prompt.dat".into());
        s.regs.declare("_name", 1)?;
        s.regs.declare("_target", 1)?;
        s.regs.write("_target", "_name".to_string())?;
        s.controls.text = "old".into();
        let mut h = Host::default();
        let mut p = Presenter::default();
        let i = InputFrame::default();
        for mouse in [false, true] {
            assert_eq!(op(&mut s, 172, "\"test\",_target")?, Action::Controls);
            assert!(p.poll(&mut s, &mut h, CLIENT, i)?.is_some());
            let [x, y, _, _] = s.controls.prompt.as_ref().unwrap().confirm;
            h.committed = "! ".into();
            let confirm = if mouse {
                InputFrame {
                    pointer_x: x + 1,
                    pointer_y: y + 1,
                    buttons_pressed: buttons::MOUSE_LEFT,
                    ..i
                }
            } else {
                InputFrame {
                    buttons_pressed: buttons::ENTER,
                    ..i
                }
            };
            assert!(p.poll(&mut s, &mut h, CLIENT, confirm)?.is_none());
            assert_eq!(s.regs.string("_name")?, "test! ");
            assert_eq!(s.controls.text, "old");
            assert!(!p.editing());
        }
        assert!(op(&mut s, 172, &format!("\"{}\",_target", "x".repeat(4096))).is_err());
        Ok(())
    }
    #[test]
    fn highlight_keeps_the_playing_track_and_excludes_background() {
        for labels in [[0, 0], [0, 10], [10, 10], [120, 13]] {
            let mask = Highlight::lookup(labels);
            assert_eq!(mask.len(), 256);
            for (i, &alpha) in mask.iter().enumerate() {
                assert_eq!(
                    alpha,
                    if i > 0 && labels.contains(&(i as u8)) {
                        255
                    } else {
                        0
                    }
                );
            }
        }
    }
    #[test]
    fn album_volume_uses_native_button_coordinates() -> Result<()> {
        for (alternate, x, y) in [(false, 513, 658), (true, 560, 616)] {
            let mut p = Playback {
                alternate,
                x,
                ..Default::default()
            };
            assert!(p.contains_knob(x - 8, y));
            assert!(!p.contains_knob(x + 8, y));
            assert!(!p.contains_knob(x, y + 32));
            assert_eq!(p.gain(false), 0.);
            assert_eq!(p.press(160, false, 18)?, Transport::Gain);
            assert_eq!(p.x, x);
            p.x += 287;
            assert_eq!(p.gain(false), 1.);
            assert_eq!(p.press(170, false, 18)?, Transport::Gain);
            assert_eq!(p.x, x + 287);
        }
        Ok(())
    }
    #[test]
    fn native_album_tables_and_different_track_counts() -> Result<()> {
        for end in [18, 22] {
            let mut s = State::new("Main.dat".into());
            assert_eq!(op(&mut s, 130, "")?, Action::Controls);
            assert_eq!(s.controls.album, Some(false));
            assert!(op(&mut s, 130, "2").is_err());
            let mut p = Playback {
                last: 10,
                x: 800,
                ..Default::default()
            };
            assert_eq!(p.press(110, false, end)?, Transport::Idle);
            assert_eq!(p.press(10, false, end)?, Transport::Play(1));
            assert_eq!(p.press(110, false, end)?, Transport::Play(end - 9));
            assert_eq!(p.press(140, false, end)?, Transport::Play(1));
            assert_eq!(p.press(120, false, end)?, Transport::Stop);
            assert_eq!(p.press(120, false, end)?, Transport::Play(1));
            assert_eq!(p.press(170, false, end)?, Transport::Gain);
            assert_eq!(p.gain(false), 1.);
            assert_eq!(p.press(200, false, end)?, Transport::Idle);
            assert!(p.dragging);
            assert_eq!(p.press(150, false, end)?, Transport::Close);
            assert!(p.press(end + 1, false, end).is_err());
        }
        let mut s = State::new("Main.dat".into());
        assert_eq!(op(&mut s, 130, "2")?, Action::Controls);
        assert_eq!(s.controls.album, Some(true));
        let mut p = Playback {
            last: 10,
            x: 328,
            ..Default::default()
        };
        assert_eq!(p.press(10, true, 19)?, Transport::Play(11));
        assert_eq!(p.press(11, true, 19)?, Transport::Play(2));
        assert_eq!(p.press(19, true, 19)?, Transport::Play(10));
        assert_eq!(p.press(160, true, 19)?, Transport::Gain);
        assert_eq!(p.gain(true), 0.);
        assert_eq!(p.press(120, true, 19)?, Transport::Stop);
        assert_eq!(p.press(120, true, 19)?, Transport::Idle);
        Ok(())
    }
    #[test]
    fn native_gallery_register_existence_and_page_wrap() -> Result<()> {
        for (alternate, kind, expected) in [
            (false, Kind::Pictures, 112),
            (true, Kind::Pictures, 124),
            (false, Kind::Replay, 72),
            (true, Kind::Replay, 95),
            (true, Kind::Movies, 18),
        ] {
            let mut s = State::new("Title.dat".into());
            if alternate {
                s.regs.declare("_Combo", 0)?;
            }
            let command = if kind == Kind::Pictures { 131 } else { 132 };
            let arg = if kind == Kind::Movies { "1" } else { "" };
            assert_eq!(op(&mut s, command, arg)?, Action::Controls);
            let mut g = s.controls.gallery.unwrap();
            assert_eq!(g.turn(30), Some(g.pages().len() - 1));
            let mut count = 0;
            for (page, row) in g.pages().iter().enumerate() {
                g.index = page;
                assert_eq!(g.turn(11 + page as u8), Some(page));
                assert_eq!(g.turn(35), Some((page + 1) % g.pages().len()));
                assert!(row.split_ascii_whitespace().count() <= 16);
                for (slot, stem) in row.split_ascii_whitespace().enumerate() {
                    assert!(g.item(&s, slot).is_none());
                    let flag = match (kind, alternate) {
                        (Kind::Replay, true) => format!("@Reco_{stem}"),
                        (Kind::Replay, false) => format!("@reco_sc_{stem}"),
                        _ => format!("@{stem}"),
                    };
                    s.regs.declare(&flag, 0)?;
                    assert!(g.item(&s, slot).is_some());
                    count += 1;
                }
            }
            assert_eq!(count, expected);
        }
        Ok(())
    }
    #[test]
    fn replay_targets_and_partial_variant_flags() -> Result<()> {
        let mut s = State::new("Main.dat".into());
        s.regs.put(":SceneFlg", 3)?;
        op(&mut s, 132, "")?;
        let g = s.controls.gallery.unwrap();
        assert_eq!(g.index, 2);
        s.regs.declare("@reco_sc_c12b", 0)?;
        assert_eq!(g.item(&s, 9), None);
        assert_eq!(
            g.item(&s, 10),
            Some(Item::Replay("sc_c12.dat".into(), "start_b".into()))
        );
        let g = Gallery {
            kind: Kind::Pictures,
            index: 0,
            alternate: false,
        };
        s.regs.declare("@a01r2", 0)?;
        s.regs.declare("@a01r13", 0)?;
        assert_eq!(
            g.item(&s, 3),
            Some(Item::Pictures(vec!["a01r2".into(), "a01r13".into()]))
        );
        let g = Gallery {
            kind: Kind::Replay,
            index: 0,
            alternate: true,
        };
        s.regs.declare("@reco_a03", 0)?;
        assert_eq!(
            g.item(&s, 2),
            Some(Item::Replay("sc_a03_sc.dat".into(), "Reco_a03".into()))
        );
        Ok(())
    }
    #[test]
    fn bad_control_fields_are_errors() -> Result<()> {
        let mut s = choice()?;
        for (id, args) in [
            (70, "2,3"),
            (71, "10,\"unused\",\"unused\",1"),
            (72, "_answer,0,0,0,10"),
            (90, ""),
            (91, "2,1,1,1,1,1,1,1,1,1,1,1,1,24,0,\"\",10"),
            (130, "2,1"),
            (131, "1,2"),
            (132, "0,0"),
        ] {
            assert!(op(&mut s, id, args).is_err(), "{id}({args})")
        }
        Ok(())
    }
}

impl crate::Player {
    pub(super) fn controls_step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<Option<VmYield>> {
        if let Some(g) = self.state.controls.gallery {
            return self.gallery_step(host, input, g);
        }
        if let Some(second) = self.state.controls.album {
            return self.music_step(host, input, second);
        }
        self.presenter
            .poll(&mut self.state, host, self.client, input)
    }
}

// 42b295 selects 4361f0 or 437400. The former copies the native
// BGMMode label plane with Gra flag 0x20 (414c7c) before making the
// visible image opaque. The latter samples a separate BGMMode2M.
use crysirror_core::{
    image_processing::{ImageInput, ImageJob, ImageProcessState, ImageResource},
    path::{Mount, VfsPath},
    region_map::{RegionMap, RegionMapQuery, RegionMapState},
};
use crysirror_tasks::Task;
use std::sync::Arc;

// The native button map is an index plane, including non-contiguous
// labels. Build the highlight from the same plane as hit testing.
// Keep only one outstanding lookup and one published image per panel.
#[derive(Default)]
struct Highlight {
    labels: [u8; 2],
    job: Option<ImageJob>,
    visible: Option<String>,
}
const HIGHLIGHT: u32 = 15072;
impl Highlight {
    fn clear(&mut self, host: &mut dyn HostServices, id: ClientId) -> crysirror_core::Result<()> {
        if let Some(key) = &self.visible {
            submit(host, id, vec![json!({"op":"remove","id":HIGHLIGHT})])?;
            host.release_image_resource(id, key)?;
        }
        *self = Self::default();
        Ok(())
    }
    fn lookup(labels: [u8; 2]) -> Vec<u8> {
        let mut table = vec![0u8; 256];
        for label in labels.into_iter().filter(|v| *v != 0) {
            table[usize::from(label)] = 255;
        }
        table
    }
    fn update(
        &mut self,
        host: &mut dyn HostServices,
        id: ClientId,
        source: &Arc<dyn ImageResource>,
        asset: &str,
        labels: [u8; 2],
    ) -> Result<bool> {
        if labels != self.labels {
            self.clear(host, id)?;
            if labels == [0, 0] {
                return Ok(false);
            }
            let effect = json!([{"kind":"channel_lookup","channel":3,"write_mask":15,"table":Self::lookup(labels)}]);
            self.job = Some(host.image_metadata(id)?.begin_process(
                ImageInput::Resource(source.clone()),
                serde_json::to_vec(&effect)?.into(),
            )?);
            self.labels = labels;
        }
        let Some(job) = &mut self.job else {
            return Ok(false);
        };
        let size = source.size();
        let Some(image) = loaded(job, id, size)? else {
            return Ok(true);
        };
        let [w, h] = size.map(|v| v as i32);
        let path = host
            .publish_image_resource(id, 0x6202, image)?
            .path
            .relative()
            .to_owned();
        let mut upper = album_layer(HIGHLIGHT, asset, size, [0, 0, w, h], [0, 0]);
        upper["layer"]["filter"]["mask"] = json!({"asset":path,"channel":"red"});
        if let Err(err) = submit(host, id, vec![upper]) {
            host.release_image_resource(id, &path)?;
            return Err(err.into());
        }
        self.visible = Some(path);
        self.job = None;
        Ok(false)
    }
}

const ALBUM: u32 = 15060;
struct Music {
    stage: AlbumStage,
    keys: Vec<String>,
}
enum AlbumStage {
    Find(Task<[String; 3]>),
    Decode(ImageJob, [String; 3]),
    Labels(Task<(Arc<dyn ImageResource>, u8)>, [String; 3]),
    Map(Box<dyn RegionMapQuery>, [String; 3]),
    Paint(ImageJob, Hits, [String; 3]),
    Ready(Deck),
}
enum Hits {
    Alpha(Arc<dyn ImageResource>, u8),
    Separate(RegionMap),
}
impl Hits {
    fn at(&self, id: ClientId, x: i32, y: i32) -> Result<u8> {
        if x <= 0 || y <= 0 {
            return Ok(0);
        }
        match self {
            Self::Alpha(source, _) => {
                ensure!(source.client() == id, "EAGLS album owner");
                Ok(source.pixel_at([x as u32, y as u32])?.map_or(0, |v| v[3]))
            }
            Self::Separate(map) => Ok(u8::try_from(map.get(id.0, [x.into(), y.into()])?)?),
        }
    }
}
#[derive(Debug, PartialEq)]
enum Transport {
    Idle,
    Play(u8),
    Stop,
    Close,
    Gain,
}
#[derive(Default)]
struct Playback {
    alternate: bool,
    knob_active: bool,
    track: Option<u8>,
    last: u8,
    dragging: bool,
    x: i32,
}
impl Playback {
    // Native slider extents differ across the two layouts (436f37,
    // 436f55). The thumb uses the same 16x32 sprite at different Y.
    fn limits(&self, second: bool) -> [i32; 2] {
        if second {
            [328, 623]
        } else if self.alternate {
            [560, 847]
        } else {
            [513, 800]
        }
    }
    fn top(&self) -> i32 {
        if self.alternate { 616 } else { 658 }
    }
    fn contains_knob(&self, x: i32, y: i32) -> bool {
        (self.x - 8..self.x + 8).contains(&x) && (self.top()..self.top() + 32).contains(&y)
    }
    fn gain(&self, second: bool) -> f32 {
        let [l, r] = self.limits(second);
        ((self.x - l) as f32 * 100. / (r - l) as f32)
            .round()
            .clamp(0., 100.)
            / 100.
    }
    // Jump tables 43731c and 438234 use inclusive button identifiers.
    fn press(&mut self, id: u8, second: bool, end: u8) -> Result<Transport> {
        let [l, r] = self.limits(second);
        let next = match id {
            10..=24 => {
                ensure!(id <= end, "EAGLS missing track for BGMMode label {id}");
                id
            }
            110 if self.track.is_some() => {
                if self.last == 10 {
                    if second { 10 } else { end }
                } else {
                    self.last - 1
                }
            }
            140 if self.track.is_some() => {
                if second || self.last == end {
                    10
                } else {
                    self.last + 1
                }
            }
            120 if self.track.take().is_some() => return Ok(Transport::Stop),
            120 if !second => self.last,
            150 => return Ok(Transport::Close),
            160 | 170 => {
                self.x = (self.x + if id == 160 { -1 } else { 1 }).clamp(l, r);
                return Ok(Transport::Gain);
            }
            180 | 200 if id == 180 || !second => {
                self.dragging = true;
                return Ok(Transport::Idle);
            }
            _ => return Ok(Transport::Idle),
        };
        self.track = Some(next);
        self.last = next;
        Ok(Transport::Play(if second && next == 10 {
            11
        } else {
            next - 9
        }))
    }
}
struct Deck {
    focus: String,
    hits: Hits,
    slider: String,
    playback: Playback,
}
fn loaded(
    job: &mut ImageJob,
    id: ClientId,
    size: [u32; 2],
) -> Result<Option<Arc<dyn ImageResource>>> {
    match job.poll()? {
        ImageProcessState::Pending => Ok(None),
        ImageProcessState::Ready(im) => {
            ensure!(
                im.client() == id && im.size() == size,
                "invalid EAGLS music image"
            );
            Ok(Some(im))
        }
        ImageProcessState::Failed(e) => bail!("EAGLS music artwork: {e}"),
    }
}
fn opaque_album(host: &mut dyn HostServices, id: ClientId, input: ImageInput) -> Result<ImageJob> {
    let effect =
        json!([{"kind":"channel_lookup","channel":3,"write_mask":8,"table":vec![255u8;256]}]);
    Ok(host
        .image_metadata(id)?
        .begin_process(input, serde_json::to_vec(&effect)?.into())?)
}
fn album_layer(id: u32, key: &str, [w, h]: [u32; 2], rect: [i32; 4], source: [i32; 2]) -> Value {
    let [x, y] = source;
    let uv = [
        x as f32 / w as f32,
        y as f32 / h as f32,
        (x + rect[2]) as f32 / w as f32,
        (y + rect[3]) as f32 / h as f32,
    ];
    json!({"op":"put","layer":{"id":id,"order":[22,id],"rect":rect,"uv":uv,"paint":{"kind":"image","asset":key}}})
}
impl crate::Player {
    fn music_step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        second: bool,
    ) -> Result<Option<VmYield>> {
        let id = self.client;
        let size = self.config.canvas;
        let [w, h] = size.map(|x| x as i32);
        let wait = Ok(Some(VmYield::BudgetExhausted));
        let edge = input.buttons_pressed | (input.buttons_down & !self.presenter.previous);
        self.presenter.previous = input.buttons_down;
        let Some(music) = self.presenter.music.as_mut() else {
            self.presenter.shutdown(host, id)?;
            let files = host.storage(id)?;
            let task = self.pool.spawn(move |cancel| {
                cancel.check()?;
                let dir = files
                    .list(Mount::Asset, "")?
                    .into_iter()
                    .find(|s| s.eq_ignore_ascii_case("CG"))
                    .context("missing EAGLS CG folder")?;
                let names = files.list(Mount::Asset, &dir)?;
                let path = |base: &str| -> Result<String> {
                    cancel.check()?;
                    let name = ["bmp", "gr"]
                        .into_iter()
                        .find_map(|ext| {
                            let key = format!("{base}.{ext}");
                            names.iter().find(|s| s.eq_ignore_ascii_case(&key))
                        })
                        .with_context(|| format!("missing EAGLS album asset {base}"))?;
                    crate::file_name(name)?;
                    Ok(format!("{dir}/{name}"))
                };
                Ok(if second {
                    [path("BGMMode2")?, path("BGMMode2C")?, path("BGMMode2M")?]
                } else {
                    [path("BGMMode")?, path("BGMModeC")?, path("BGMModeP")?]
                })
            })?;
            self.presenter.music = Some(Music {
                stage: AlbumStage::Find(task),
                keys: Vec::new(),
            });
            return wait;
        };
        let source = |path: &String| ImageInput::Asset {
            path: path.clone(),
            size,
            fingerprint: None,
        };
        let stage = &mut music.stage;
        match stage {
            AlbumStage::Find(task) => {
                if let Some(paths) = task.poll_owner()? {
                    let images = host.image_metadata(id)?;
                    // Indexed BMP uses palette indices. The GR codec
                    // exposes the native label bytes through alpha.
                    *stage = if second && paths[2].to_ascii_lowercase().ends_with(".bmp") {
                        AlbumStage::Map(
                            images
                                .begin_region_map(&VfsPath::new(Mount::Asset, &paths[2])?, None)?,
                            paths,
                        )
                    } else {
                        AlbumStage::Decode(
                            images.begin_process(
                                source(&paths[if second { 2 } else { 0 }]),
                                Arc::from(&b"[]"[..]),
                            )?,
                            paths,
                        )
                    }
                }
            }
            AlbumStage::Decode(job, paths) => {
                if let Some(image) = loaded(job, id, size)? {
                    *stage = AlbumStage::Labels(
                        self.pool.spawn(move |cancel| {
                            cancel.check()?;
                            let labels = image.alpha_region([0, 0, size[0], size[1]])?;
                            let mut seen = [false; 256];
                            for row in labels.chunks_exact(size[0] as usize) {
                                cancel.check()?;
                                for &b in row {
                                    seen[b as usize] = true
                                }
                            }
                            let end = (10..=24)
                                .rev()
                                .find(|i| seen[*i])
                                .context("missing BGMMode track labels")?;
                            ensure!(
                                end <= if second { 19 } else { 22 }
                                    && seen[10..=end].iter().all(|v| *v)
                                    && seen[150],
                                "unknown BGMMode label layout"
                            );
                            Ok((image, end as u8))
                        })?,
                        paths.clone(),
                    )
                }
            }
            AlbumStage::Labels(task, paths) => {
                if let Some((image, last)) = task.poll_owner()? {
                    *stage = AlbumStage::Paint(
                        opaque_album(
                            host,
                            id,
                            if second {
                                source(&paths[0])
                            } else {
                                ImageInput::Resource(image.clone())
                            },
                        )?,
                        Hits::Alpha(image, last),
                        paths.clone(),
                    );
                }
            }
            AlbumStage::Map(query, paths) => match query.poll()? {
                RegionMapState::Pending => {}
                RegionMapState::Failed(e) => return Err(e.into()),
                RegionMapState::Ready(map) => {
                    ensure!(
                        map.size() == size && map.client() == id.0,
                        "invalid BGMMode2M"
                    );
                    *stage = AlbumStage::Paint(
                        opaque_album(host, id, source(&paths[0]))?,
                        Hits::Separate(map),
                        paths.clone(),
                    );
                }
            },
            AlbumStage::Paint(job, hits, paths) => {
                if let Some(image) = loaded(job, id, size)? {
                    let key = host
                        .publish_image_resource(id, 0x6200, image)?
                        .path
                        .relative()
                        .to_owned();
                    music.keys.push(key);
                    let hits = match hits {
                        Hits::Alpha(a, n) => Hits::Alpha(a.clone(), *n),
                        Hits::Separate(map) => Hits::Separate(map.clone()),
                    };
                    let slider = paths[if second { 1 } else { 2 }].clone();
                    let mut playback = Playback {
                        alternate: self.state.uses_combo(),
                        last: 10,
                        ..Default::default()
                    };
                    playback.x = playback.limits(second)[1];
                    *stage = AlbumStage::Ready(Deck {
                        focus: paths[1].clone(),
                        hits,
                        slider,
                        playback,
                    });
                    self.audio.stop(host, 0, 0.)?;
                    self.audio.stop(host, 1, 0.)?;
                }
            }
            AlbumStage::Ready(deck) => {
                let p = &mut deck.playback;
                let end = match deck.hits {
                    Hits::Alpha(_, n) => n,
                    Hits::Separate(_) => 19,
                };
                let x = input.pointer_x;
                let y = input.pointer_y;
                let label = if !second && p.contains_knob(x, y) {
                    200
                } else {
                    deck.hits.at(id, x, y)?
                };
                // Both music dialogs poll the secondary mouse button
                // after processing the active transport (4371e3,438110).
                let mut action = if edge & buttons::MOUSE_RIGHT != 0 {
                    Transport::Close
                } else if edge & buttons::MOUSE_LEFT != 0 {
                    p.press(label, second, end)?
                } else {
                    Transport::Idle
                };
                if p.dragging {
                    if input.buttons_down & buttons::MOUSE_LEFT == 0 {
                        p.dragging = false;
                    } else if action == Transport::Idle {
                        let [l, r] = p.limits(second);
                        p.x = x.clamp(l, r);
                        action = Transport::Gain;
                    }
                }
                let highlight_pending = if let Hits::Alpha(labels, _) = &deck.hits {
                    let hover = match label {
                        10..=24 | 110 | 120 | 140 | 150 | 160 | 170 => label,
                        _ => 0,
                    };
                    self.presenter.highlight.update(
                        host,
                        id,
                        labels,
                        &deck.focus,
                        [hover, p.track.unwrap_or_default()],
                    )?
                } else {
                    false
                };
                let gain = p.gain(second);
                let first = self.presenter.drawn.is_empty();
                let knob_active = label == 200 || p.dragging;
                if first || action == Transport::Gain || p.knob_active != knob_active {
                    p.knob_active = knob_active;
                    let mut ops = vec![album_layer(
                        ALBUM,
                        &music.keys[0],
                        size,
                        [0, 0, w, h],
                        [0, 0],
                    )];
                    if second {
                        let n = p.x - 328;
                        if n > 0 {
                            ops.push(album_layer(
                                ALBUM + 1,
                                &deck.slider,
                                size,
                                [328, 562, n, 13],
                                [328, 562],
                            ))
                        }
                    } else {
                        ops.push(album_layer(
                            ALBUM + 1,
                            &deck.slider,
                            size,
                            [p.x - 8, p.top(), 16, 32],
                            [if knob_active { 16 } else { 0 }, 40],
                        ));
                    }
                    if second && p.x == 328 && self.presenter.drawn.contains(&(ALBUM + 1)) {
                        submit(host, id, vec![json!({"op":"remove","id":ALBUM+1})])?;
                    }
                    self.presenter.show(host, id, ops)?;
                }
                match action {
                    Transport::Idle if highlight_pending => return wait,
                    Transport::Idle => return Ok(Some(VmYield::WaitForInput)),
                    Transport::Gain => {
                        for ch in [0, 1] {
                            self.audio.gain(host, ch, gain, 0.)?;
                        }
                    }
                    Transport::Stop => self.audio.stop(host, 0, 0.)?,
                    Transport::Close => {
                        self.audio.stop(host, 0, 0.)?;
                        self.presenter.shutdown(host, id)?;
                        self.state.controls.album = None;
                        return Ok(None);
                    }
                    Transport::Play(n) => {
                        let sound = crate::wave::Wave::Play {
                            channel: 0,
                            name: format!("bgm{n:02}"),
                            repeat: true,
                            fade: false,
                        };
                        sound.submit(
                            host,
                            &mut self.audio,
                            self.waves.as_ref().context("missing EAGLS Wave catalog")?,
                            0,
                        )?;
                        self.audio.gain(host, 0, gain, 0.)?;
                    }
                }
            }
        }
        wait
    }
}

// CG page records use a stride of 20 (438310 / 438380). 438eb5
// and 438fcb query variable existence, including zero-valued flags.
// Scene records are parallel 64-byte flag, file and label arrays
// (439c20 / 439db0). Empty tail entries have no corresponding action.
const CG: [&str; 7] = [
    "pr01 pr02 pr03 a01 a02 a03 g01 a04 a05 a06 g02 a07 a08 a09 a10 a11",
    "a12 a13 a14 g03 a15 a16 a17 a18 a19 a20 a21 b01 b02 b03 b04 b05",
    "b06 b07 b08 b09 b10 b11 b12 b13 b14 b15 b16 b17 b18 b19 b20 b21",
    "b22 b23 b24 b25 c01 c02 c03 c04 c05 c06 c07 c08 c09 c10 c11 c12",
    "c13 c14 c15 c16 g04 c17 c18 c19 c20 c21 c22 d01 d02 d03 d04 d05",
    "d06 d07 d08 d09 d10 d11 d12 d13 d14 d15 d16 d17 d18 d19 d20 d21",
    "g05 g06 g07 g08 g09 g10 g11 g12 g13 g14 g15 g16 g17 g18 g19 g20",
];
const ALT_CG: [&str; 8] = [
    "a01 a02 a03 a04 a06 a07 a08 a09 a10 a11 a12 a13 a14 a15 a16 a17",
    "b01 b02 b03 b04 b05 b06 b07 b08 b09 b10 b11 b12 b13 b14 b15 c01",
    "c02 c03 c04 c05 c06 c07 c08 c09 c10 c11 c12 c13 c14 c15 c16 d01",
    "d02 d03 d04 d05 d06 d07 d08 d09 d10 d11 d12 d13 d14 d15 d16 d17",
    "e04 e05 e06 e07 e08 e10 e11 e12 e01 e02 e09 e13 f01 f02 f03 f04",
    "f05 f06 f07 f08 f09 f10 f11 f12 f13 f14 f15 f16 f17 a05 g01 g02",
    "g03 e03 g04 g05 g06 g07 g08 g09 g10 g11 g12 g13 g14 g15 g16 g17",
    "g18 g19 g20 g21 g22 g23 g25 h01 h02 z01 z02 z03",
];
const REPLAY: [&str; 5] = [
    "pr a01r g01 a02r a03r a04r g02 a05r a07 a08 a09 a10 a11r g03 a13",
    "a14 b01 b02r b03r b05r b06r b07r b10r3 b11 b12 b13 b14 c01 c02 c03r",
    "c04r c05r c06r c07r c08r c09 c10 g04 c11 c12a c12b c14 d01 d02r",
    "d03r d04r d05r d06 d07 d10 d11 d12ra d12rb d13 d14a d14b g05 g06",
    "g07 g08 g09 g10 g11 g12 g13 g14 g15 g16 g17 g18 g19 g20",
];
const ALT_REPLAY: [&str; 6] = [
    "a01 a02 a03 a04 a05 a06 a07 a08 a09 a10_1 a10_2 a10_3 b01 b02 b03_1 b03_2",
    "b04 b05 b06 b07 b08 b09 b10 c01 c02 c03 c04 c05 c06 c07 c09 c10",
    "c11 d01 d02 d03 d04 d05 d06 d07 d08 d09 d10 d11 d12 d13 e04 e05",
    "e06 e07 e10 e11_1 e11_2 e01 e02 e08 e11_3 f01 f02 f03 f04 f05 f06 f07",
    "f08_1 f08_2 f09 f10_1 f10_2 a03_2 g01 g02 g03 e03 g04 g05 g06 g07 g08 g09",
    "g10 g11 g12 g13 g14 g15 g16 g17 g18_1 g18_2 g19 g20 g21 g22_1 g22_3",
];
const MOVIES: [&str; 2] = [
    "a12 a16 b12 c15 d13 d15 e06 e12r2 e12 f09 g05 g19",
    "a10 b13 c08 d11 e07 f02",
];
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Pictures,
    Replay,
    Movies,
}
#[derive(Clone, Copy)]
struct Gallery {
    kind: Kind,
    alternate: bool,
    index: usize,
}
#[derive(Debug, PartialEq)]
enum Item {
    Pictures(Vec<String>),
    Replay(String, String),
    Movie(String),
}
impl Gallery {
    fn pages(self) -> &'static [&'static str] {
        match (self.kind, self.alternate) {
            (Kind::Pictures, false) => &CG,
            (Kind::Pictures, true) => &ALT_CG,
            (Kind::Replay, false) => &REPLAY,
            (Kind::Replay, true) => &ALT_REPLAY,
            (Kind::Movies, _) => &MOVIES,
        }
    }
    fn item(self, state: &State, index: usize) -> Option<Item> {
        let stem = self.pages()[self.index]
            .split_ascii_whitespace()
            .nth(index)?;
        let known = |key: &str| state.regs.exists(&format!("@{key}"));
        match self.kind {
            Kind::Pictures => {
                let variants = (0..if self.alternate { 12 } else { 14 })
                    .map(|n| {
                        if n == 0 {
                            stem.to_owned()
                        } else {
                            format!("{stem}r{n}")
                        }
                    })
                    .filter(|k| known(k))
                    .collect::<Vec<_>>();
                (!variants.is_empty()).then_some(Item::Pictures(variants))
            }
            Kind::Replay if self.alternate => {
                let label = format!("Reco_{stem}");
                let special = matches!(stem, "a03" | "b03_1" | "b03_2" | "d06" | "f03" | "e03");
                let file = format!("sc_{}{}.dat", &stem[..3], if special { "_sc" } else { "" });
                known(&label).then_some(Item::Replay(file, label))
            }
            Kind::Replay => {
                let (base, label) =
                    if matches!(stem, "c12a" | "c12b" | "d12ra" | "d12rb" | "d14a" | "d14b") {
                        let (head, tail) = stem.split_at(stem.len() - 1);
                        (head, format!("start_{tail}"))
                    } else {
                        (stem, "start".to_owned())
                    };
                known(&format!("reco_sc_{stem}"))
                    .then_some(Item::Replay(format!("sc_{base}.dat"), label))
            }
            Kind::Movies => known(stem).then_some(Item::Movie(format!("{stem}.mpg"))),
        }
    }
    fn names(self) -> [String; 4] {
        let n = self.index + 1;
        let (page, mask) = match self.kind {
            Kind::Pictures => (format!("CGMode1-{n}"), "CGModeMask".to_owned()),
            Kind::Replay => (format!("SCMode1-{n}"), "SCModeMask".to_owned()),
            Kind::Movies => (format!("ANIMODE{n}"), format!("ANIMODE{n}M")),
        };
        [mask, format!("{page}C"), format!("{page}S"), page]
    }
    fn turn(self, code: u8) -> Option<usize> {
        let n = self.pages().len();
        match code {
            11..=29 if usize::from(code - 11) < n => Some(usize::from(code - 11)),
            30 => Some((self.index + n - 1) % n),
            35 => Some((self.index + 1) % n),
            _ => None,
        }
    }
}

type Artwork = std::collections::BTreeMap<String, String>;
struct Page {
    published: Vec<String>,
    stage: PageStage,
}
enum PageStage {
    Find(Task<Artwork>),
    Mask(Artwork, ImageJob),
    Reveal(Artwork, Arc<dyn ImageResource>, ImageJob),
    Browse(Artwork, Arc<dyn ImageResource>),
    Load(Task<Vec<Picture>>),
    View(Vec<Picture>),
    Movie,
}
struct Picture {
    path: String,
    size: [u32; 2],
    offset: [i32; 2],
    previous: Option<[i32; 2]>,
}
const GALLERY: u32 = 15070;
impl Picture {
    // HENSIN-PKP 4398e8 chooses the horizontal axis first. Down/up
    // motion cannot displace a horizontal panorama.
    fn scroll(&mut self, canvas: [u32; 2], input: InputFrame) -> bool {
        let axis = usize::from(self.size[0] <= canvas[0]);
        let delta = self.size[axis].saturating_sub(canvas[axis]);
        if delta == 0 {
            return false;
        }
        let at = [input.pointer_x, input.pointer_y];
        if input.buttons_down & buttons::MOUSE_LEFT != 0 {
            if let Some(old) = self.previous.replace(at) {
                self.offset[axis] = self.offset[axis]
                    .saturating_add(old[axis].saturating_sub(at[axis]))
                    .clamp(0, delta as i32);
            }
        } else {
            self.previous = None
        }
        true
    }
    fn layer(&self, canvas: [u32; 2]) -> Value {
        let [w, h] = [0, 1].map(|i| self.size[i].min(canvas[i]) as i32);
        album_layer(
            GALLERY + 3,
            &self.path,
            self.size,
            [0, 0, w, h],
            self.offset,
        )
    }
}
fn artwork<'a>(files: &'a Artwork, key: &str) -> Result<&'a String> {
    files
        .get(&key.to_ascii_lowercase())
        .with_context(|| format!("missing EAGLS gallery asset {key}"))
}
impl crate::Player {
    fn gallery_step(
        &mut self,
        host: &mut dyn HostServices,
        input: InputFrame,
        g: Gallery,
    ) -> Result<Option<VmYield>> {
        use crate::movie::Movie;
        use crysirror_core::service::MediaPhase;
        let id = self.client;
        let size = self.config.canvas;
        let [w, h] = size.map(|x| x as i32);
        let rect = [0, 0, w, h];
        let edge = input.buttons_pressed | (input.buttons_down & !self.presenter.previous);
        self.presenter.previous = input.buttons_down;
        let wait = Ok(Some(VmYield::BudgetExhausted));
        let Some(page) = &mut self.presenter.page else {
            self.presenter.shutdown(host, id)?;
            let storage = host.storage(id)?;
            let task = self.pool.spawn(move |cancel| {
                cancel.check()?;
                let dir = storage
                    .list(Mount::Asset, "")?
                    .into_iter()
                    .find(|s| s.eq_ignore_ascii_case("CG"))
                    .context("missing EAGLS CG folder")?;
                let mut files = Artwork::new();
                let mut total = 0usize;
                for file in storage.list(Mount::Asset, &dir)? {
                    cancel.check()?;
                    let Some((stem, ext)) = file.rsplit_once('.') else {
                        continue;
                    };
                    let bmp = ext.eq_ignore_ascii_case("bmp");
                    if !bmp && !ext.eq_ignore_ascii_case("gr") {
                        continue;
                    }
                    crate::file_name(&file)?;
                    total = total.saturating_add(80 + file.len() * 2);
                    ensure!(total <= 8 << 20, "EAGLS CG catalog too large");
                    let key = stem.to_ascii_lowercase();
                    if bmp || !files.contains_key(&key) {
                        files.insert(key, format!("{dir}/{file}"));
                    }
                }
                Ok(files)
            })?;
            self.presenter.page = Some(Page {
                published: vec![],
                stage: PageStage::Find(task),
            });
            return wait;
        };
        let [mask, normal, focus, base] = g.names();
        match &mut page.stage {
            PageStage::Find(task) => {
                if let Some(files) = task.poll_owner()? {
                    let path = artwork(&files, &mask)?.clone();
                    let job = host.image_metadata(id)?.begin_process(
                        ImageInput::Asset {
                            path,
                            size,
                            fingerprint: None,
                        },
                        Arc::from(&b"[]"[..]),
                    )?;
                    page.stage = PageStage::Mask(files, job);
                }
            }
            PageStage::Mask(files, job) => {
                if let Some(labels) = loaded(job, id, size)? {
                    let mut table = vec![0u8; 256];
                    table[11 + g.index] = 255;
                    for i in 0..16 {
                        if g.item(&self.state, i).is_some() {
                            table[70 + i] = 255;
                        }
                    }
                    let effect = json!([{"kind":"channel_lookup","channel":3,"write_mask":15,"table":table}]);
                    let job = host.image_metadata(id)?.begin_process(
                        ImageInput::Resource(labels.clone()),
                        serde_json::to_vec(&effect)?.into(),
                    )?;
                    page.stage = PageStage::Reveal(std::mem::take(files), labels, job);
                }
            }
            PageStage::Reveal(files, labels, job) => {
                if let Some(resource) = loaded(job, id, size)? {
                    let key = host
                        .publish_image_resource(id, 0x6201, resource)?
                        .path
                        .relative()
                        .to_owned();
                    page.published.push(key.clone());
                    let mut upper =
                        album_layer(GALLERY + 1, artwork(files, &normal)?, size, rect, [0, 0]);
                    upper["layer"]["filter"]["mask"] = json!({"asset":key,"channel":"red"});
                    let _ = artwork(files, &focus)?;
                    let ops = vec![
                        album_layer(GALLERY, artwork(files, &base)?, size, rect, [0, 0]),
                        upper,
                    ];
                    page.stage = PageStage::Browse(std::mem::take(files), labels.clone());
                    self.presenter.show(host, id, ops)?;
                }
            }
            PageStage::Browse(files, labels) => {
                let code = if input.pointer_x <= 0 || input.pointer_y <= 0 {
                    0
                } else {
                    labels
                        .pixel_at([input.pointer_x as u32, input.pointer_y as u32])?
                        .map_or(0, |v| v[3])
                };
                if edge & buttons::MOUSE_LEFT == 0 && edge & buttons::MOUSE_RIGHT == 0 {
                    let hover = if g.turn(code).is_some()
                        || code == 45
                        || ((70..86).contains(&code)
                            && g.item(&self.state, usize::from(code - 70)).is_some())
                    {
                        code
                    } else {
                        0
                    };
                    if self.presenter.highlight.update(
                        host,
                        id,
                        labels,
                        artwork(files, &focus)?,
                        [hover, 0],
                    )? {
                        return wait;
                    }
                    return Ok(Some(VmYield::WaitForInput));
                }
                // The native browser also exits on 454e00 (4399d1).
                if code == 45 || edge & buttons::MOUSE_RIGHT != 0 {
                    self.presenter.shutdown(host, id)?;
                    self.state.controls.gallery = None;
                    if g.kind == Kind::Replay {
                        self.state.regs.put(":SceneFlg", 0)?;
                    }
                    return Ok(None);
                }
                if let Some(index) = g.turn(code) {
                    if index != g.index {
                        self.presenter.shutdown(host, id)?;
                        self.state.controls.gallery = Some(Gallery { index, ..g });
                    }
                    return wait;
                }
                if !(70..86).contains(&code) {
                    return wait;
                }
                match g.item(&self.state, usize::from(code - 70)) {
                    None => return Ok(Some(VmYield::WaitForInput)),
                    Some(Item::Replay(file, label)) => {
                        self.leave_event(host)?;
                        self.state.regs.put(":SceneFlg", g.index as i32 + 1)?;
                        self.state.return_to(&file, &label, size);
                        self.present(host)?;
                    }
                    Some(Item::Pictures(variants)) => {
                        self.presenter.highlight.clear(host, id)?;
                        let paths = variants
                            .iter()
                            .rev()
                            .map(|name| artwork(files, name).cloned())
                            .collect::<Result<Vec<_>>>()?;
                        let images = host.image_metadata(id)?;
                        page.stage = PageStage::Load(self.pool.spawn(move |cancel| {
                            paths
                                .into_iter()
                                .map(|path| {
                                    cancel.check()?;
                                    let size = images.size(&path)?;
                                    ensure!(
                                        size.into_iter().all(|v| (1..=16384).contains(&v)),
                                        "invalid EAGLS gallery image size"
                                    );
                                    Ok(Picture {
                                        path,
                                        size,
                                        offset: [0, 0],
                                        previous: None,
                                    })
                                })
                                .collect::<Result<Vec<_>>>()
                        })?);
                    }
                    Some(Item::Movie(name)) => {
                        let slot = 0;
                        self.presenter.shutdown(host, id)?;
                        self.presenter.page = Some(Page {
                            published: vec![],
                            stage: PageStage::Movie,
                        });
                        for m in [
                            Movie::Open {
                                slot,
                                name,
                                rect,
                                volume: 10000,
                                plane: None,
                            },
                            Movie::Control(slot, 1, false),
                        ] {
                            if self.movies.detach(&mut self.state.scene, Some(&m)) {
                                self.present(host)?;
                            }
                            self.movies.apply(host, id, &mut self.state.regs, m)?;
                        }
                    }
                }
            }
            PageStage::Load(task) => {
                if let Some(pictures) = task.poll_owner()? {
                    let layer = pictures
                        .last()
                        .context("empty EAGLS variation list")?
                        .layer(size);
                    page.stage = PageStage::View(pictures);
                    submit(host, id, vec![layer])?;
                    self.presenter.drawn.push(GALLERY + 3);
                }
            }
            PageStage::View(pictures) => {
                let pic = pictures.last_mut().context("empty EAGLS gallery view")?;
                let old = pic.offset;
                let scroll = pic.scroll(size, input);
                if edge & (buttons::MOUSE_RIGHT | buttons::ENTER) != 0
                    || (!scroll && edge & buttons::MOUSE_LEFT != 0)
                {
                    pictures.pop();
                    if let Some(pic) = pictures.last() {
                        submit(host, id, vec![pic.layer(size)])?;
                    } else {
                        self.presenter.shutdown(host, id)?;
                    }
                } else if pic.offset != old {
                    submit(host, id, vec![pic.layer(size)])?;
                } else {
                    return Ok(Some(VmYield::WaitForInput));
                }
            }
            PageStage::Movie => {
                if edge & (buttons::MOUSE_RIGHT | buttons::MOUSE_LEFT | buttons::ENTER) != 0
                    || matches!(
                        host.media_info(id, 1)?.phase,
                        MediaPhase::Ended | MediaPhase::Stopped
                    )
                {
                    self.movies
                        .apply(host, id, &mut self.state.regs, Movie::Close(0))?;
                    self.presenter.shutdown(host, id)?;
                }
            }
        }
        wait
    }
}
