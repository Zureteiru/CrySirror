// SPDX-License-Identifier: MPL-2.0
//! LikeC progress, slots and the modal save/load grid. Call roles compared
//! against Victoire_iOS 351e21a2ff22fbb849ad56d6afbbfdbac88e363f (LCSE 1.0,
//! crates/lcse10_core/src/vm.rs). The two Windows scripts supply different
//! numbers of cells and return their ordinal, not the displayed slot number.
//! The on-disk records are CrySirror data, not original Windows save files.
use super::*;
use crate::{cpu::Address, dispatch::submit};
use Operand::{Bool, Int, Ref};
use crysirror_core::service::{ClientStorage, EngineQuery};
use crysirror_tasks::Cancellation;
use std::collections::{BTreeMap, BTreeSet};

const PANEL: u32 = 0x6800;
const LIMIT: usize = 2 << 20;
const GLOBAL: &str = "crysirror-likec-global-v1.json";
const BANK: u32 = 9 << 16;

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(super) struct Data {
    loaded: bool,
    #[serde(default)]
    label: String,
    ready: bool,
    thumbnail: Option<[u32; 2]>,
    seen: BTreeSet<u32>,
    menu: Option<Menu>,
    selection: Option<(Address, bool)>,
}
impl Data {
    // RCSL formats a month/day string immediately before showing the
    // slot selector. Store the caption with the selected slot, separately
    // from the suspended main script.
    pub(super) fn save_label(&mut self, label: String) -> Result<()> {
        ensure!(
            self.thumbnail.is_some() && valid_label(&label) && !label.is_empty(),
            "invalid SNX slot caption"
        );
        self.label = label;
        Ok(())
    }
    pub(super) fn ready(&self) -> bool {
        self.ready
    }
    pub(super) fn busy(&self) -> bool {
        self.menu.is_some() || self.selection.is_some()
    }
    pub(super) fn mark_read(&mut self, id: u32) {
        if id < 65536 {
            self.seen.insert(id);
        }
    }
    pub(super) fn read(&self, id: u32) -> bool {
        self.seen.contains(&id)
    }
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.seen.last().is_none_or(|i| *i < 65536),
            "invalid SNX read flag"
        );
        ensure!(valid_label(&self.label), "invalid SNX slot caption");
        if let Some(size) = self.thumbnail {
            check_size(size)?;
        }
        if let Some(m) = &self.menu {
            m.validate()?;
        }
        if let Some((out, _)) = self.selection {
            ensure!(self.menu.is_some(), "missing SNX save menu");
            out.numeric()?;
        }
        Ok(())
    }
}

fn valid_label(label: &str) -> bool {
    label.len() <= 512 && !label.chars().any(char::is_control)
}
fn check_size(size: [u32; 2]) -> Result<()> {
    ensure!(
        size.into_iter().all(|x| (1..=8192).contains(&x)),
        "invalid SNX thumbnail size"
    );
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
struct Global {
    values: BTreeMap<u32, u32>,
    seen: BTreeSet<u32>,
}
impl Global {
    fn capture(s: &State) -> Self {
        Self {
            values: s
                .regs
                .0
                .range(BANK..BANK + 65536)
                .map(|(&k, &v)| (k - BANK, v))
                .collect(),
            seen: s.progress.seen.clone(),
        }
    }
    fn trim(&mut self, dimensions: [u32; 2]) -> Result<()> {
        ensure!(
            self.values.len() <= 16384 && self.seen.len() <= 65536,
            "SNX progress capacity"
        );
        self.values.retain(|&i, v| i < dimensions[0] && *v != 0);
        self.seen.retain(|i| *i < dimensions[1]);
        Ok(())
    }
    fn install(self, s: &mut State) -> Result<()> {
        let mut regs = s.regs.clone();
        regs.0.retain(|k, _| *k >> 16 != 9);
        for (i, v) in self.values {
            regs.store(Address { bank: 9, index: i }, Int(v))?;
        }
        s.regs = regs;
        s.progress.seen = self.seen;
        s.progress.loaded = true;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Slot {
    #[serde(default)]
    label: String,
    config: Config,
    fingerprint: [u8; 32],
    state: State,
}
fn path(slot: u32) -> Result<VfsPath> {
    ensure!(slot < 100, "SNX slot {slot} out of range");
    Ok(VfsPath::new(
        Mount::Save,
        &format!("crysirror-likec-slot-{slot:02}-v1.json"),
    )?)
}

fn exists(fs: &dyn ClientStorage, file: &VfsPath) -> Result<bool> {
    let Some(info) = fs.metadata(file.mount(), file.relative())? else {
        return Ok(false);
    };
    ensure!(
        !info.is_directory && info.size.is_some_and(|n| n <= LIMIT as u64),
        "invalid SNX save size"
    );
    Ok(true)
}
fn read<T: serde::de::DeserializeOwned>(fs: &dyn ClientStorage, file: &VfsPath) -> Result<T> {
    let bytes = fs.read(file)?;
    ensure!(bytes.len() <= LIMIT, "oversize SNX save");
    Ok(serde_json::from_slice(&bytes)?)
}
fn write<T: Serialize>(
    fs: &dyn ClientStorage,
    file: &VfsPath,
    record: &T,
    cancel: &Cancellation,
) -> Result<()> {
    let bytes = serde_json::to_vec(record)?;
    ensure!(bytes.len() <= LIMIT, "SNX save capacity");
    cancel.check()?;
    fs.write_atomic(file, &bytes)?;
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Cell {
    rect: [i32; 4],
    source: [u32; 2],
    slot: Option<u32>,
    enabled: bool,
    occupied: bool,
    #[serde(default)]
    label: String,
}
impl Cell {
    fn parse(a: &[Operand]) -> Result<Self> {
        let [Bool(slot), x, y, sx, sy, w, h, index, Bool(enabled)] = *a else {
            bail!("invalid SNX save item")
        };
        let index = index.int()?;
        ensure!(
            slot || index == u32::MAX,
            "invalid SNX save navigation item"
        );
        let item = Self {
            rect: [
                x.int()? as i32,
                y.int()? as i32,
                w.int()? as i32,
                h.int()? as i32,
            ],
            source: [sx.int()?, sy.int()?],
            slot: slot.then_some(index),
            enabled,
            occupied: false,
            label: String::new(),
        };
        item.validate()?;
        Ok(item)
    }
    fn validate(&self) -> Result<()> {
        ensure!(valid_label(&self.label), "invalid SNX cell caption");
        let [x, y, w, h] = self.rect;
        ensure!(
            x.unsigned_abs() <= 65536
                && y.unsigned_abs() <= 65536
                && (1..=65536).contains(&w)
                && (1..=65536).contains(&h)
                && self.slot.is_none_or(|n| n < 100),
            "invalid SNX slot geometry"
        );
        Ok(())
    }
    fn selectable(&self, save: bool) -> bool {
        self.enabled && (save || self.slot.is_none() || self.occupied)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Menu {
    window: u32,
    atlas: u32,
    save: bool,
    sounds: hud::Sounds,
    hover: Option<usize>,
    cells: Vec<Cell>,
}
impl Menu {
    fn parse(s: &State, script: &Script) -> Result<Self> {
        let a = &s.stack;
        let [
            window,
            mode,
            _,
            _,
            _,
            _,
            atlas,
            x,
            y,
            w,
            h,
            items @ ..,
            Int(count),
        ] = a.as_slice()
        else {
            bail!("invalid SNX save menu header")
        };
        let sounds = hud::Sounds::parse(s.strings.view(script), &a[2..6])?;
        ensure!(
            *count as usize == a.len() - 1 && items.len() % 9 == 0,
            "SNX save menu length"
        );
        for v in [x, y, w, h] {
            v.int()?;
        }
        let save = match mode {
            Bool(v) => *v,
            Ref(addr) => match s.regs.get(*addr)? {
                Bool(v) => v,
                _ => bail!("SNX save mode must be a flag"),
            },
            _ => bail!("invalid SNX save mode"),
        };
        let menu = Self {
            window: window.int()?,
            atlas: atlas.int()?,
            save,
            sounds,
            hover: None,
            cells: items
                .chunks_exact(9)
                .map(Cell::parse)
                .collect::<Result<_>>()?,
        };
        menu.validate()?;
        Ok(menu)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.window < 256 && self.atlas < 512 && (1..=112).contains(&self.cells.len()),
            "invalid SNX save grid"
        );
        ensure!(
            self.hover.is_none_or(|i| i < self.cells.len()),
            "invalid SNX slot hover"
        );
        for (channel, asset) in [&self.sounds.hover, &self.sounds.click]
            .into_iter()
            .flatten()
        {
            ensure!(
                *channel < 64 && VfsPath::new(Mount::Asset, asset)?.relative() == asset,
                "SNX slot cue"
            );
        }
        for item in &self.cells {
            item.validate()?;
        }
        Ok(())
    }
    fn scan(mut self, fs: &dyn ClientStorage, cancel: &Cancellation) -> Result<Self> {
        for item in &mut self.cells {
            cancel.check()?;
            if let Some(n) = item.slot {
                let file = path(n)?;
                item.occupied = exists(fs, &file)?;
                item.label.clear();
                if item.occupied {
                    #[derive(Deserialize)]
                    struct Caption {
                        #[serde(default)]
                        label: String,
                    }
                    let caption: Caption = read(fs, &file)?;
                    ensure!(valid_label(&caption.label), "invalid SNX slot caption");
                    item.label = caption.label;
                }
            }
        }
        Ok(self)
    }
    fn remove(&self, ui: &mut Vec<serde_json::Value>, layers: &mut Vec<serde_json::Value>) {
        ui.push(json!({"op":"remove","id":PANEL}));
        for i in 0..self.cells.len() {
            layers.push(json!({"op":"remove","id":PANEL+1+i as u32}));
        }
    }
    fn choose(&self, events: &[u8], owner: ClientId) -> Result<Option<u32>> {
        ensure!(events.len() <= 65536, "oversized SNX slot event");
        for e in serde_json::from_slice::<Vec<serde_json::Value>>(events)? {
            if e["kind"] != "activate" || e["widget"]["owner"] != owner.0 {
                continue;
            }
            let Some(i) = e["widget"]["id"]
                .as_u64()
                .and_then(|id| id.checked_sub(u64::from(PANEL + 1)))
                .and_then(|i| usize::try_from(i).ok())
            else {
                continue;
            };
            if self.cells.get(i).is_some_and(|v| v.selectable(self.save)) {
                return Ok(Some(i as u32));
            }
        }
        Ok(None)
    }
}

enum Completed {
    Boot(Global, bool),
    Save,
    Load(Box<State>, Script),
    Title(String),
    Display(Menu),
}

#[derive(Default)]
pub(super) struct Progress {
    job: Option<(Task<Completed>, TaskPool)>,
}
impl Progress {
    pub(super) fn pending(&self) -> bool {
        self.job.is_some()
    }
    fn start(
        &mut self,
        f: impl FnOnce(Cancellation) -> Result<Completed> + Send + 'static,
    ) -> Result<()> {
        ensure!(!self.pending(), "SNX save operation pending");
        let pool = TaskPool::new("lcse-progress", 1, 1)?;
        let task = pool.spawn(f)?;
        self.job = Some((task, pool));
        Ok(())
    }
}

fn advance(s: &mut State, script: &Script) {
    s.stack.clear();
    s.pc += 1;
    s.discard_result(script);
}

impl Vm {
    fn display_menu(&mut self, h: &mut dyn HostServices, next: Option<Menu>) -> Result<()> {
        let mut ui = vec![];
        let mut layers = vec![];
        if let Some(old) = &self.state.progress.menu {
            old.remove(&mut ui, &mut layers);
        }
        if let Some(m) = &next {
            let [w, hgt] = self.config.canvas;
            let (_, style) = self.state.text_slots.style(&[Int(m.window)])?;
            let family = style
                .and_then(|s| s.font.as_deref())
                .or(self.state.font.as_deref());
            let font = if let Some(name) = family {
                h.font_library(self.id)?
                    .resolve_alias(name)?
                    .unwrap_or_else(|| "default".into())
            } else {
                "default".into()
            };
            let color = style.and_then(|s| s.color).unwrap_or([255; 4]);
            ui.push(json!({"op":"put","widget":{"id":PANEL,"rect":[0,0,w,hgt],
                  "kind":"panel","interaction_only":true,"modal":true}}));
            for (i, item) in m.cells.iter().enumerate() {
                let id = PANEL + 1 + i as u32;
                let rect = item.rect;
                let active = item.selectable(m.save);
                if let Some(slot) = item.slot {
                    let size = style
                        .and_then(|s| s.size)
                        .unwrap_or((rect[3] * 2 / 3).clamp(8, 32) as u32);
                    let status = if !item.occupied {
                        "—"
                    } else if item.label.is_empty() {
                        "●"
                    } else {
                        &item.label
                    };
                    layers.push(json!({"op":"put","layer":{"id":id,"order":[3,id],"rect":rect,
                       "opacity":if active {255}else{155},
                       "paint":{"kind":"text","font":font,"size":size,"color":color,"text":format!("{slot:02}  {status}")}}}));
                    if active {
                        ui.push(
                            json!({"op":"put","widget":{"id":id,"parent":PANEL,"kind":"button",
                          "interaction_only":true,"activate_on_press":true,"rect":rect}}),
                        );
                    }
                } else {
                    let [x, y, w, height] = rect.map(|v| v as u32);
                    let [sx, sy] = item.source;
                    let (layer, widget) = self.state.graphics.sprite(
                        m.atlas,
                        [x, y, sx, sy, w, height],
                        id,
                        Some(PANEL),
                        active,
                        m.hover == Some(i),
                    )?;
                    layers.push(layer);
                    if active {
                        ui.push(widget);
                    }
                }
            }
        }
        if !ui.is_empty() {
            submit(h, self.id, json!({"ui":ui,"layers":layers}))?;
        }
        self.state.progress.menu = next;
        self.state.progress.selection = None;
        Ok(())
    }

    pub(super) fn progress_call(&mut self, h: &mut dyn HostServices, op: u32) -> Result<VmYield> {
        let script = self.script.as_ref().context("SNX save without script")?;
        let args = self.state.stack.as_slice();
        match (op, args) {
            (91 | 126, []) => {
                let fs = h.storage(self.id)?;
                let sizes = script
                    .memory
                    .as_ref()
                    .map_or([65536; 2], |m| [m.sizes[6], m.sizes[7]]);
                let mut global = Global::capture(&self.state);
                // Earlier INIT scripts call 91 without a leading 126.
                let load = op == 126 || !self.state.progress.loaded;
                self.progress.start(move |token| {
                    token.check()?;
                    let file = VfsPath::new(Mount::Save, GLOBAL)?;
                    if load && exists(fs.as_ref(), &file)? {
                        global = read(fs.as_ref(), &file)?;
                    }
                    global.trim(sizes)?;
                    if op == 91 {
                        write(fs.as_ref(), &file, &global, &token)?;
                    }
                    Ok(Completed::Boot(global, op == 91))
                })?;
            }
            (92, []) => {
                let fs = h.storage(self.id)?;
                let global = Global::capture(&self.state);
                let entry = self.config.entry.clone();
                self.progress.start(move |token| {
                    token.check()?;
                    let root = entry.rsplit_once('/').map_or("", |(dir, _)| dir);
                    let list = fs.list(Mount::Asset, root)?;
                    let leaf = ["_TITLE.SNX", "TITLE.SNX"]
                        .iter()
                        .find_map(|name| list.iter().find(|p| p.eq_ignore_ascii_case(name)))
                        .context("missing SNX title entry")?;
                    let next = if root.is_empty() {
                        leaf.clone()
                    } else {
                        format!("{root}/{leaf}")
                    };
                    write(
                        fs.as_ref(),
                        &VfsPath::new(Mount::Save, GLOBAL)?,
                        &global,
                        &token,
                    )?;
                    Ok(Completed::Title(next))
                })?;
            }
            (94, [w, height]) => {
                let size = [w.int()?, height.int()?];
                check_size(size)?;
                self.state.progress.thumbnail = Some(size);
            }
            (95, [n]) => {
                let file = path(n.int()?)?;
                let fs = h.storage(self.id)?;
                let config = self.config.clone();
                let global = Global::capture(&self.state);
                let label = self.state.progress.label.clone();
                let (mut state, known) = if let Some(main) = &self.rclick {
                    ((**main).clone(), self.rclick_fingerprint)
                } else {
                    let mut s = self.state.clone();
                    advance(&mut s, script);
                    (s, Some(script.fingerprint))
                };
                state.progress.menu = None;
                state.progress.selection = None;
                state.held = 0;
                state.check_limits()?;
                self.progress.start(move |token| {
                    token.check()?;
                    let fingerprint = if let Some(f) = known {
                        f
                    } else {
                        let name = state.active.as_ref().unwrap_or(&config.entry);
                        let main = transfer::load(fs.as_ref(), name.clone(), &token)?;
                        state.validate(&main)?;
                        main.fingerprint
                    };
                    write(
                        fs.as_ref(),
                        &VfsPath::new(Mount::Save, GLOBAL)?,
                        &global,
                        &token,
                    )?;
                    write(
                        fs.as_ref(),
                        &file,
                        &Slot {
                            label,
                            config,
                            fingerprint,
                            state,
                        },
                        &token,
                    )?;
                    Ok(Completed::Save)
                })?;
            }
            (96, [n]) => {
                let file = path(n.int()?)?;
                let fs = h.storage(self.id)?;
                let expected = self.config.clone();
                let global = Global::capture(&self.state);
                self.progress.start(move |token| {
                    token.check()?;
                    ensure!(exists(fs.as_ref(), &file)?, "missing SNX save slot");
                    let Slot {
                        label: _,
                        config,
                        fingerprint,
                        mut state,
                    } = read(fs.as_ref(), &file)?;
                    ensure!(
                        config == expected
                            && state.progress.menu.is_none()
                            && state.progress.selection.is_none(),
                        "incompatible SNX save"
                    );
                    state.check_limits()?;
                    let name = state.active.as_ref().unwrap_or(&config.entry);
                    let script = transfer::load(fs.as_ref(), name.clone(), &token)?;
                    ensure!(
                        fingerprint == script.fingerprint,
                        "SNX save script mismatch"
                    );
                    global.install(&mut state)?;
                    state.validate(&script)?;
                    Ok(Completed::Load(Box::new(state), script))
                })?;
            }
            (97, _) | (100, _) => {
                let menu = if op == 97 {
                    Menu::parse(&self.state, script)?
                } else {
                    let [index, item @ ..] = args else {
                        bail!("missing SNX save index")
                    };
                    let mut menu = self
                        .state
                        .progress
                        .menu
                        .clone()
                        .context("SNX slot update without grid")?;
                    *menu
                        .cells
                        .get_mut(index.int()? as usize)
                        .context("SNX save index out of range")? = Cell::parse(item)?;
                    menu
                };
                let fs = h.storage(self.id)?;
                self.progress
                    .start(move |token| Ok(Completed::Display(menu.scan(fs.as_ref(), &token)?)))?;
            }
            (98, [] | [Bool(_)]) => self.display_menu(h, None)?,
            (99, [Ref(out), Bool(cancel)]) => {
                out.numeric()?;
                self.state.regs.can_write(*out)?;
                ensure!(
                    self.state.progress.menu.is_some(),
                    "SNX slot selection without grid"
                );
                self.state.progress.selection = Some((*out, *cancel));
            }
            _ => bail!("invalid SYS {op} progress operands"),
        }
        if !self.progress.pending() {
            advance(&mut self.state, self.script.as_ref().unwrap());
        }
        Ok(if op == 99 {
            VmYield::WaitForInput
        } else {
            VmYield::BudgetExhausted
        })
    }

    pub(super) fn poll_progress(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<Option<VmYield>> {
        if let Some((job, _)) = &mut self.progress.job {
            let polled = job.poll_owner();
            if matches!(polled, Ok(None)) {
                return Ok(Some(VmYield::BudgetExhausted));
            }
            self.progress.job = None;
            match polled?.context("missing SNX storage receipt")? {
                Completed::Boot(global, ready) => {
                    global.install(&mut self.state)?;
                    self.state.progress.ready = ready;
                }
                Completed::Display(menu) => self.display_menu(h, Some(menu))?,
                Completed::Save => {}
                Completed::Load(state, script) => {
                    self.display_menu(h, None)?;
                    self.clear_stage(h)?;
                    self.audio.shutdown(h)?;
                    self.state = *state;
                    self.script = Some(script);
                    self.rclick = None;
                    self.rclick_fingerprint = None;
                    self.restore_stage(h)?;
                    self.resume_loops(h)?;
                    return Ok(Some(VmYield::BudgetExhausted));
                }
                Completed::Title(name) => {
                    self.display_menu(h, None)?;
                    self.reset_title(h)?;
                    self.state.wait = Wait::None;
                    self.state.fade_end = None;
                    self.transfer = Some(Transfer::Enter { name, call: false });
                    return Ok(Some(VmYield::BudgetExhausted));
                }
            }
            advance(
                &mut self.state,
                self.script.as_ref().context("missing SNX save caller")?,
            );
        }
        if let Some((out, cancel)) = self.state.progress.selection {
            let pressed = input.buttons_pressed | (input.buttons_down & !self.state.held);
            self.state.held = input.buttons_down;
            let selected = if cancel && pressed & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0 {
                Some(u32::MAX)
            } else {
                let menu = self
                    .state
                    .progress
                    .menu
                    .as_ref()
                    .context("missing SNX selection grid")?;
                menu.choose(
                    &h.query_engine(self.id, EngineQuery::UiSubtreeEvents(PANEL))?,
                    self.id,
                )?
            };
            let menu = self
                .state
                .progress
                .menu
                .as_ref()
                .context("missing SNX save selection")?;
            let Some(index) = selected else {
                if menu.sounds.hover.is_some() || menu.cells.iter().any(|cell| cell.slot.is_none())
                {
                    let mut hovered = None;
                    for (i, _) in menu
                        .cells
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| v.selectable(menu.save))
                    {
                        let state = h.query_engine(
                            self.id,
                            EngineQuery::UiInteraction(PANEL + 1 + i as u32),
                        )?;
                        ensure!(state.len() <= 65536, "SNX hover event limit");
                        if serde_json::from_slice::<serde_json::Value>(&state)?["hovered"] == true {
                            hovered = Some(i);
                            break;
                        }
                    }
                    if hovered != menu.hover {
                        let mut layers = Vec::new();
                        for i in [menu.hover, hovered].into_iter().flatten() {
                            let item = &menu.cells[i];
                            if item.slot.is_some() {
                                continue;
                            }
                            let [x, y, w, height] = item.rect.map(|v| v as u32);
                            let [sx, sy] = item.source;
                            layers.push(
                                self.state
                                    .graphics
                                    .sprite(
                                        menu.atlas,
                                        [x, y, sx, sy, w, height],
                                        PANEL + 1 + i as u32,
                                        Some(PANEL),
                                        item.selectable(menu.save),
                                        hovered == Some(i),
                                    )?
                                    .0,
                            );
                        }
                        if !layers.is_empty() {
                            submit(h, self.id, json!({"layers":layers}))?;
                        }
                        self.ui_sound(h, hovered.and_then(|_| menu.sounds.hover.clone()))?;
                        self.state.progress.menu.as_mut().unwrap().hover = hovered;
                    }
                }
                return Ok(Some(if self.audio_pending() {
                    VmYield::BudgetExhausted
                } else {
                    VmYield::WaitForInput
                }));
            };
            if index != u32::MAX {
                self.ui_sound(h, menu.sounds.click.clone())?;
            }
            self.state.regs.store(out, Int(index))?;
            self.state.progress.selection = None;
            if self.audio_pending() {
                return Ok(Some(VmYield::BudgetExhausted));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operand::Str;
    use crysirror_core::{Result as Io, service::FileSystem, state::Command};

    fn program(rows: &[[u32; 3]]) -> Vec<u8> {
        let mut bytes = (rows.len() as u32).to_le_bytes().to_vec();
        bytes.extend(10u32.to_le_bytes());
        for i in rows.iter().flatten() {
            bytes.extend(i.to_le_bytes());
        }
        bytes.extend(6u32.to_le_bytes());
        bytes.extend(b"dummy\0");
        bytes
    }

    #[test]
    fn save_grid_uses_item_ordinals_and_separate_slot_numbers() -> Result<()> {
        let script = Script::read(program(&[[13, 97, 0]]), &Cancellation::default())?;
        let mut state = State::default();
        let flag = Address { bank: 4, index: 8 };
        state.regs.store(flag, Bool(true))?;
        state.stack = vec![
            Int(2),
            Ref(flag),
            Int(u32::MAX),
            Str(0),
            Int(u32::MAX),
            Str(0),
            Int(6),
            Int(0),
            Int(0),
            Int(60),
            Int(40),
            Bool(true),
            Int(12),
            Int(13),
            Int(0),
            Int(0),
            Int(270),
            Int(24),
            Int(43),
            Bool(true),
            Bool(false),
            Int(500),
            Int(510),
            Int(100),
            Int(300),
            Int(32),
            Int(24),
            Int(u32::MAX),
            Bool(false),
            Int(29),
        ];
        let mut menu = Menu::parse(&state, &script)?;
        assert_eq!(menu.cells[0].slot, Some(43));
        let events = serde_json::to_vec(&json!([
            {"kind":"activate","widget":{"id":PANEL+1,"owner":2}},
            {"kind":"activate","widget":{"id":PANEL+2,"owner":1}},
            {"kind":"activate","widget":{"id":PANEL+1,"owner":1}}
        ]))?;
        assert_eq!(menu.choose(&events, ClientId(1))?, Some(0));
        menu.save = false;
        assert_eq!(menu.choose(&events, ClientId(1))?, None);
        menu.cells[0].occupied = true;
        assert_eq!(menu.choose(&events, ClientId(1))?, Some(0));
        *state.stack.last_mut().unwrap() = Int(28);
        assert!(Menu::parse(&state, &script).is_err());
        assert!(path(100).is_err());
        Ok(())
    }

    struct Host(Arc<dyn ClientStorage>);
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
    }
    impl HostServices for Host {
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            0
        }
        fn storage(&mut self, _: ClientId) -> Io<Arc<dyn ClientStorage>> {
            Ok(self.0.clone())
        }
        fn submit_engine(&mut self, _: ClientId, schema: u32, _: &[u8]) -> Io<()> {
            assert_eq!(schema, 1);
            Ok(())
        }
    }
    fn finish(vm: &mut Vm, h: &mut Host) -> Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while vm.progress.pending() {
            vm.poll_progress(h, InputFrame::default())?;
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        Ok(())
    }
    #[test]
    fn owner_commits_slot_after_worker_and_preserves_current_global_bank() -> Result<()> {
        let bytes = program(&[
            [13, 126, 0],
            [13, 91, 0],
            [13, 94, 0],
            [13, 95, 0],
            [12, 0, 0],
            [13, 96, 0],
            [0, 0, 0],
        ]);
        let assets = tempfile::tempdir()?;
        let saves = tempfile::tempdir()?;
        std::fs::write(assets.path().join("INIT.SNX"), &bytes)?;
        let mut disk = crysirror_runtime::vfs::DiskVfs::new(assets.path(), saves.path())?;
        let id = ClientId(8);
        disk.register(id, ENGINE_ID, "progress")?;
        let mut host = Host(disk.storage(id)?);
        let config = Config {
            entry: "INIT.SNX".into(),
            canvas: [640, 480],
        };
        let mut vm = Vm::new(id, config.clone())?;
        vm.script = Some(Script::read(bytes.clone(), &Cancellation::default())?);
        let local = Address { bank: 3, index: 1 };
        let common = Address { bank: 9, index: 2 };
        vm.progress_call(&mut host, 126)?;
        finish(&mut vm, &mut host)?;
        vm.state.regs.store(local, Int(12))?;
        vm.state.regs.store(common, Int(72))?;
        vm.state.progress.mark_read(42);
        vm.progress_call(&mut host, 91)?;
        finish(&mut vm, &mut host)?;
        assert!(vm.state.progress.ready);
        vm.state.stack = vec![Int(128), Int(96)];
        vm.progress_call(&mut host, 94)?;
        vm.state.progress.save_label("Day 01".into())?;
        vm.state.stack = vec![Int(7)];
        vm.progress_call(&mut host, 95)?;
        assert_eq!(vm.state.pc, 3);
        assert!(vm.snapshot().is_err());
        finish(&mut vm, &mut host)?;
        assert_eq!(vm.state.pc, 4);
        assert_eq!(vm.state.stack, vec![Operand::Discard]);
        let slot: Slot = read(host.0.as_ref(), &path(7)?)?;
        assert_eq!(slot.label, "Day 01");
        vm.state.regs.store(local, Int(56))?;
        vm.state.regs.store(common, Int(89))?;
        vm.state.progress.mark_read(43);
        vm.state.pc = 5;
        vm.state.stack = vec![Int(7)];
        vm.progress_call(&mut host, 96)?;
        finish(&mut vm, &mut host)?;
        assert_eq!(vm.state.pc, 4);
        assert_eq!(vm.state.regs.get(local)?, Int(12));
        assert_eq!(vm.state.regs.get(common)?, Int(89));
        assert!(vm.state.progress.read(43));
        assert_eq!(vm.state.progress.thumbnail, Some([128, 96]));
        let mut restarted = Vm::new(id, config)?;
        restarted.script = Some(Script::read(bytes, &Cancellation::default())?);
        restarted.progress_call(&mut host, 126)?;
        finish(&mut restarted, &mut host)?;
        assert_eq!(restarted.state.regs.get(local)?, Int(0));
        assert_eq!(restarted.state.regs.get(common)?, Int(72));
        assert!(restarted.state.progress.read(42));
        assert!(!restarted.state.progress.read(43));
        // A bad slot must not replace the current script or consume the load operands.
        host.0.write_atomic(&path(7)?, b"{corrupt")?;
        restarted.state.pc = 5;
        restarted.state.stack = vec![Int(7)];
        restarted.progress_call(&mut host, 96)?;
        assert!(finish(&mut restarted, &mut host).is_err());
        assert_eq!(restarted.state.pc, 5);
        assert_eq!(restarted.state.stack, vec![Int(7)]);
        assert_eq!(restarted.state.regs.get(common)?, Int(72));
        Ok(())
    }
    #[test]
    fn modal_save_grid_cancel_update_close_and_title_transfer() -> Result<()> {
        let bytes = program(&[
            [13, 97, 0],
            [13, 99, 0],
            [13, 100, 0],
            [13, 98, 0],
            [13, 92, 0],
            [0, 0, 0],
        ]);
        let assets = tempfile::tempdir()?;
        let saves = tempfile::tempdir()?;
        std::fs::write(assets.path().join("TITLE.SNX"), program(&[[0, 0, 0]]))?;
        let mut disk = crysirror_runtime::vfs::DiskVfs::new(assets.path(), saves.path())?;
        let id = ClientId(8);
        disk.register(id, ENGINE_ID, "menu")?;
        let mut host = Host(disk.storage(id)?);
        let mut p = Vm::new(
            id,
            Config {
                entry: "INIT.SNX".into(),
                canvas: [640, 480],
            },
        )?;
        p.script = Some(Script::read(bytes, &Cancellation::default())?);
        p.state.stack = vec![
            Int(2),
            Bool(true),
            Int(u32::MAX),
            Str(0),
            Int(u32::MAX),
            Str(0),
            Int(0),
            Int(0),
            Int(0),
            Int(20),
            Int(20),
            Bool(true),
            Int(15),
            Int(50),
            Int(0),
            Int(0),
            Int(200),
            Int(30),
            Int(43),
            Bool(true),
            Int(20),
        ];
        p.progress_call(&mut host, 97)?;
        finish(&mut p, &mut host)?;
        assert!(p.state.progress.busy());
        let out = Address { bank: 3, index: 4 };
        p.state.stack = vec![Ref(out), Bool(true)];
        assert_eq!(p.progress_call(&mut host, 99)?, VmYield::WaitForInput);
        let escape = InputFrame {
            buttons_pressed: buttons::MOUSE_RIGHT,
            ..Default::default()
        };
        p.poll_progress(&mut host, escape)?;
        assert_eq!(p.state.regs.get(out)?, Int(u32::MAX));
        p.state.stack = vec![
            Int(0),
            Bool(true),
            Int(20),
            Int(15),
            Int(0),
            Int(0),
            Int(200),
            Int(28),
            Int(16),
            Bool(true),
        ];
        p.progress_call(&mut host, 100)?;
        finish(&mut p, &mut host)?;
        assert_eq!(
            p.state.progress.menu.as_ref().unwrap().cells[0].slot,
            Some(16)
        );
        p.progress_call(&mut host, 98)?;
        assert!(!p.state.progress.busy());
        p.progress_call(&mut host, 92)?;
        finish(&mut p, &mut host)?;
        assert!(matches!(&p.transfer,Some(Transfer::Enter{name,call:false}) if name=="TITLE.SNX"));
        Ok(())
    }
}
