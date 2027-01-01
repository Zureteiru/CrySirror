// SPDX-License-Identifier: MPL-2.0
//! LikeC button descriptors. The host owns pointer routing, focus, hit tests
//! and atlas rendering. Activated buttons call the named script on a worker.
use super::*;
use crate::dispatch::submit;
use Operand::{Bool, Int, Object, Str};
use crysirror_core::service::EngineQuery;
use serde_json::Value;
pub(super) const ROOT: u32 = 0x7000;
const ADVANCE: usize = 128;

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(super) struct Sounds {
    pub(super) hover: Option<(u32, String)>,
    pub(super) click: Option<(u32, String)>,
}
impl Sounds {
    pub(super) fn parse(view: strings::View<'_>, args: &[Operand]) -> Result<Self> {
        let [hover, Str(a), click, Str(b)] = args else {
            bail!("invalid SNX menu sounds")
        };
        let cue = |n: Operand, offset| -> Result<Option<(u32, String)>> {
            let channel = n.int()?;
            if channel == u32::MAX {
                return Ok(None);
            }
            ensure!(channel < 64, "SNX UI audio channel outside range");
            Ok(Some((
                channel,
                dispatch::asset(view, offset)?.relative().into(),
            )))
        };
        Ok(Self {
            hover: cue(*hover, *a)?,
            click: cue(*click, *b)?,
        })
    }
}

pub(super) fn cell(v: &[Operand]) -> Result<([u32; 6], bool)> {
    let [x, y, sx, sy, w, h, Bool(active)] = v else {
        bail!("invalid SNX menu geometry")
    };
    Ok((
        [x.int()?, y.int()?, sx.int()?, sy.int()?, w.int()?, h.int()?],
        *active,
    ))
}

pub(super) struct Event(pub(super) usize);
pub(super) fn event(
    h: &mut dyn HostServices,
    id: ClientId,
    root: u32,
    active: impl Fn(usize) -> bool,
) -> Result<Option<Event>> {
    let data = h.query_engine(id, EngineQuery::UiSubtreeEvents(root))?;
    ensure!(data.len() <= 65536, "SNX event size");
    for e in serde_json::from_slice::<Vec<Value>>(&data)? {
        if e["kind"] != "activate" || e["widget"]["owner"] != id.0 {
            continue;
        }
        let Some(i) = e["widget"]["id"]
            .as_u64()
            .and_then(|v| v.checked_sub((root + 1) as u64))
            .and_then(|v| usize::try_from(v).ok())
        else {
            continue;
        };
        if active(i) {
            return Ok(Some(Event(i)));
        }
    }
    Ok(None)
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
struct Button {
    visible: bool,
    enabled: bool,
    rect: [u32; 6],
    script: String,
    sounds: Sounds,
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(super) struct Hud {
    atlas: Option<u32>,
    buttons: Vec<Button>,
    erase: Option<u32>,
    backlog: Option<u32>,
    hover: Option<u32>,
}
impl Hud {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(self.buttons.len() <= 128, "SNX button limit");
        for b in &self.buttons {
            if !b.script.is_empty() {
                transfer::checked(&b.script)?;
            }
            ensure!(
                !b.visible || !b.script.is_empty(),
                "SNX visible button without callback"
            );
        }
        for i in [self.erase, self.backlog].into_iter().flatten() {
            ensure!(
                (i as usize) < self.buttons.len(),
                "SNX bound control missing"
            );
        }
        Ok(())
    }
    pub(super) fn reset(&mut self) {
        for b in &mut self.buttons {
            b.visible = false;
            b.enabled = false;
        }
        self.hover = None;
    }
    pub(super) fn present(&self) -> bool {
        self.shown().next().is_some()
    }
    fn shown(&self) -> impl Iterator<Item = (usize, &Button)> {
        self.buttons.iter().enumerate().filter(|(_, b)| b.visible)
    }
    pub(super) fn clear(&self, layers: &mut Vec<Value>, ui: &mut Vec<Value>) {
        if self.shown().next().is_none() {
            return;
        }
        ui.push(json!({"op":"remove","id":ROOT}));
        layers.extend(
            self.shown()
                .map(|(i, _)| json!({"op":"remove","id":ROOT+1+i as u32})),
        );
    }
    pub(super) fn restore(
        &self,
        g: &graphics::Graphics,
        canvas: [u32; 2],
        layers: &mut Vec<Value>,
        ui: &mut Vec<Value>,
    ) -> Result<()> {
        if self.shown().next().is_none() {
            return Ok(());
        }
        let atlas = self.atlas.context("missing SNX HUD atlas")?;
        // Once the UI owns the buttons it also owns the clear part of the
        // message surface. Give it a lower-priority activation target so a
        // click there is queued with the other actions for this client.
        ui.push(json!({"op":"put","widget":{
            "id":ROOT,"rect":[0,0,canvas[0],canvas[1]],"kind":"panel",
            "interaction_only":true,"keyboard_focusable":false
        }}));
        ui.push(json!({"op":"put","widget":{
            "id":ROOT+1+ADVANCE as u32,"parent":ROOT,"rect":[0,0,canvas[0],canvas[1]],
            "kind":"button","interaction_only":true,"activate_on_press":true,"z":-1
        }}));
        for (i, b) in self.shown() {
            let (layer, mut widget) = g.sprite(
                atlas,
                b.rect,
                ROOT + 1 + i as u32,
                Some(ROOT),
                b.enabled,
                self.hover == Some(i as u32),
            )?;
            widget["widget"]["keyboard_focusable"] = json!(false);
            widget["widget"]["keyboard_activation"] = json!(false);
            layers.push(layer);
            ui.push(widget);
        }
        Ok(())
    }
    fn configure(&mut self, op: u32, args: &[Operand], s: strings::View<'_>) -> Result<()> {
        let [Object(i) | Int(i), tail @ ..] = args else {
            bail!("SNX button index")
        };
        match (op, tail) {
            (54, []) => {
                ensure!((1..=128).contains(i), "SNX button count");
                *self = Self {
                    buttons: vec![Button::default(); *i as usize],
                    ..Self::default()
                };
                return Ok(());
            }
            (55, []) => {
                self.atlas = Some(*i);
                return Ok(());
            }
            _ => {}
        }
        let button = self
            .buttons
            .get_mut(*i as usize)
            .context("SNX button outside range")?;
        match (op, tail) {
            (56, [Bool(on)]) => button.visible = *on,
            (57, [Bool(on)]) => button.enabled = *on,
            (58, [x, y, sx, sy, w, h, Str(name), extra @ ..]) if matches!(extra, [] | [Int(0)]) => {
                button.rect = [x.int()?, y.int()?, sx.int()?, sy.int()?, w.int()?, h.int()?];
                button.script = transfer::name(s.text(*name)?)?;
            }
            (59, args) => button.sounds = Sounds::parse(s, args)?,
            (87, []) => self.erase = Some(*i),
            (88, []) => self.backlog = Some(*i),
            _ => bail!("unsupported SNX button SYS {op} operands"),
        }
        self.validate()
    }
}
impl Vm {
    pub(super) fn install_hud(&mut self, h: &mut dyn HostServices, new: Hud) -> Result<()> {
        let mut layers = Vec::new();
        let mut ui = Vec::new();
        if self.state.dialogue.hidden {
            self.state.hud = new;
            return Ok(());
        }
        self.state.hud.clear(&mut layers, &mut ui);
        new.restore(
            &self.state.graphics,
            self.config.canvas,
            &mut layers,
            &mut ui,
        )?;
        if !layers.is_empty() {
            submit(h, self.id, json!({"layers":layers,"ui":ui}))?;
        }
        self.state.hud = new;
        Ok(())
    }
    pub(super) fn hud_call(&mut self, h: &mut dyn HostServices, op: u32) -> Result<()> {
        let mut new = self.state.hud.clone();
        new.configure(
            op,
            &self.state.stack,
            self.state.strings.view(self.script.as_ref().unwrap()),
        )?;
        self.install_hud(h, new)
    }
    pub(super) fn ui_sound(
        &mut self,
        h: &mut dyn HostServices,
        cue: Option<(u32, String)>,
    ) -> Result<()> {
        if let Some((slot, name)) = cue {
            self.playback(
                h,
                Some(slot),
                VfsPath::new(Mount::Asset, &name)?,
                false,
                false,
            )?;
        }
        Ok(())
    }
    pub(super) fn poll_hud(&mut self, h: &mut dyn HostServices, pressed: &mut u64) -> Result<bool> {
        if self.state.dialogue.hidden || self.state.hud.shown().next().is_none() {
            return Ok(false);
        }
        let hud = &self.state.hud;
        if let Some(Event(i)) = event(h, self.id, ROOT, |i| {
            i == ADVANCE || hud.buttons.get(i).is_some_and(|b| b.visible && b.enabled)
        })? {
            if i == ADVANCE {
                *pressed |= buttons::MOUSE_LEFT;
                return Ok(false);
            }
            let b = &hud.buttons[i];
            let name = b.script.clone();
            let cue = b.sounds.click.clone();
            self.ui_sound(h, cue)?;
            self.interrupt(name, false)?;
            return Ok(true);
        }
        let mut hover = None;
        for (i, _) in hud.shown().filter(|(_, b)| b.enabled) {
            let state = h.query_engine(self.id, EngineQuery::UiInteraction(ROOT + 1 + i as u32))?;
            if serde_json::from_slice::<Value>(&state)?["hovered"] == true {
                hover = Some(i as u32);
                break;
            }
        }
        if hover != hud.hover {
            let cue = hover.and_then(|i| hud.buttons[i as usize].sounds.hover.clone());
            let atlas = hud.atlas.context("missing SNX HUD atlas")?;
            let mut layers = Vec::new();
            for i in [hud.hover, hover].into_iter().flatten() {
                if let Some(b) = hud.buttons.get(i as usize).filter(|b| b.visible) {
                    layers.push(
                        self.state
                            .graphics
                            .sprite(
                                atlas,
                                b.rect,
                                ROOT + 1 + i,
                                Some(ROOT),
                                b.enabled,
                                hover == Some(i),
                            )?
                            .0,
                    );
                }
            }
            if !layers.is_empty() {
                submit(h, self.id, json!({"layers":layers}))?;
            }
            self.ui_sound(h, cue)?;
            self.state.hud.hover = hover;
        }
        Ok(false)
    }
}
impl Hud {
    pub(super) fn shortcut(&self, erase: bool) -> Option<String> {
        let i = if erase { self.erase } else { self.backlog }?;
        let b = self.buttons.get(i as usize)?;
        (b.enabled && b.visible).then(|| b.script.clone())
    }
}
