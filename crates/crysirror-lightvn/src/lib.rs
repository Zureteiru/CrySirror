// SPDX-License-Identifier: MPL-2.0
//! Light.vn native script execution. See the linked command references in README.
mod animation;
mod camera;
mod choice;
mod clock;
mod collision;
pub mod commands;
mod dummy;
mod effects;
mod events;
mod expr;
mod flow;
mod fonts;
mod lettering;
mod macros;
mod objects;
mod parallel;
mod particles;
mod platform;
mod ruby;
mod save;
mod script;
mod shaders;
mod sound;
mod three_d;
mod tiles;
mod timeline;
mod trackbar;
mod tracks;
mod values;
mod video;
use anyhow::{Context, Result, bail, ensure};
use commands::Dictionary;
use crysirror_core::{
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, PcmBus,
        PreparedAudioChannels, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use script::{Script, command};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    /// Scenario folder relative to the installation.
    pub scripts: String,
    /// UTF-8 initial script relative to the scenario folder.
    pub entry: String,
    /// Optional project-local command dictionary.
    pub commands: Option<String>,
    /// Native logical width and height.
    pub canvas: [u32; 2],
}

struct Factory;
pub fn register(r: &mut AdapterRegistry) -> Result<()> {
    r.register("lightvn", Arc::new(Factory))
}
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Light.vn requires a native script");
        let c: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            c.canvas.iter().all(|&n| (64..=8192).contains(&n)),
            "invalid Light.vn canvas"
        );
        let s = State::new(&c)?;
        Ok(Box::new(Player {
            id,
            c,
            s,
            dict: None,
            script: None,
            loading: None,
            table: None,
            pending: None,
            pool: TaskPool::new("lightvn", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        }))
    }
}
fn path(root: &str, leaf: &str) -> Result<String> {
    let leaf = leaf.replace('\\', "/");
    let file = if let Some(relative) = leaf.strip_prefix('/') {
        relative.to_owned()
    } else {
        format!("{root}/{leaf}")
    };
    ensure!(
        VfsPath::new(Mount::Asset, &file)?.relative() == file,
        "invalid path {file}"
    );
    Ok(file)
}
#[derive(Clone, Serialize, Deserialize)]
struct Repeat {
    index: i32,
    end: i32,
    command: String,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
enum EntryMode {
    #[default]
    Normal,
    Branch,
    Replace,
    Final,
}

#[derive(Clone, Serialize, Deserialize)]
struct Location {
    #[serde(default)]
    entry_mode: EntryMode,
    #[serde(default)]
    pause_through: Option<u32>,
    #[serde(default)]
    chain: Option<String>,
    #[serde(default)]
    params: Vec<String>,
    #[serde(default)]
    shadows: BTreeMap<String, expr::Value>,
    #[serde(default)]
    fixed: bool,
    locals: std::collections::BTreeSet<String>,
    repeats: Vec<Repeat>,
    condition: Option<bool>,
    file: String,
    pc: usize,
    label: Option<String>,
    disable_macros: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Picture {
    id: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct State {
    #[serde(skip)]
    expression_depth: u8,
    #[serde(default)]
    parents: BTreeMap<u32, u32>,
    #[serde(default)]
    saves: save::Saves,
    #[serde(default)]
    saves_background: bool,
    #[serde(skip)]
    local_time: Option<crysirror_core::service::CivilTime>,
    at: Location,
    parallel: parallel::Scripts,
    macros: macros::Macros,
    events: events::Events,
    #[serde(default)]
    spaces: Vec<(String, bool)>,
    dialog: bool,
    yes_action: Option<String>,
    stack: Vec<Location>,
    text: String,
    window_visible: bool,
    text_visible: bool,
    destroy_at: BTreeMap<u32, u64>,
    letters: lettering::Lettering,
    continuation: Option<String>,
    /// The last script line was text, so a line without a command extends it.
    #[serde(default)]
    text_run: bool,
    choices: choice::Choices,
    vars: BTreeMap<String, expr::Value>,
    heap: values::Heap,
    wait: Option<u64>,
    click: bool,
    down: u64,
    #[serde(default)]
    pressed: u64,
    #[serde(default)]
    random: expr::Random,
    halted: bool,
    textures: BTreeMap<String, objects::Rectangle>,
    pictures: BTreeMap<String, Picture>,
    effects: effects::Effects,
    animations: animation::Animations,
    videos: BTreeMap<u32, video::Video>,
    wait_video: Option<bool>,
    display: platform::Display,
    tracks: tracks::Tracks,
    #[serde(default)]
    timeline: timeline::Timeline,
    #[serde(default)]
    render_held: bool,
    #[serde(default)]
    tiles: tiles::Tiles,
    #[serde(default)]
    particles: particles::Particles,
    #[serde(default)]
    camera: camera::Camera,
    #[serde(default)]
    tolerate_unknown: bool,
    #[serde(default)]
    last_unmatched: Option<String>,
    #[serde(default)]
    last_breakpoint: Option<usize>,
    #[serde(default)]
    flow: flow::Flow,
    #[serde(default)]
    three_d: three_d::Scene,
    #[serde(default)]
    shaders: shaders::Shaders,
    #[serde(default)]
    collision: collision::Collisions,
    #[serde(default)]
    trackbars: trackbar::Trackbars,
    sound: sound::Audio,
    channels: BTreeMap<String, u32>,
}
impl State {
    fn layer_id(&self, name: &str) -> Result<u32> {
        ensure!(!name.is_empty() && name.len() <= 256, "invalid object name");
        if let Some(p) = self.pictures.get(name) {
            return Ok(p.id);
        }
        let used: std::collections::BTreeSet<_> = self.pictures.values().map(|p| p.id).collect();
        (10..1034)
            .find(|id| !used.contains(id))
            .context("picture limit")
    }
    fn new(c: &Config) -> Result<Self> {
        Ok(Self {
            expression_depth: 0,
            parents: Default::default(),
            saves: Default::default(),
            saves_background: false,
            local_time: None,
            parallel: Default::default(),
            macros: Default::default(),
            events: Default::default(),
            spaces: vec![],
            dialog: false,
            yes_action: None,
            at: Location {
                entry_mode: EntryMode::Normal,
                pause_through: None,
                chain: None,
                params: vec![],
                shadows: Default::default(),
                fixed: false,
                locals: Default::default(),
                repeats: vec![],
                condition: None,
                disable_macros: false,
                file: path(&c.scripts, &c.entry)?,
                pc: 0,
                label: None,
            },
            stack: vec![],
            text: String::new(),
            window_visible: false,
            text_visible: false,
            destroy_at: Default::default(),
            letters: lettering::Lettering::new(c.canvas[1]),
            continuation: None,
            text_run: false,
            choices: Default::default(),
            vars: BTreeMap::new(),
            heap: Default::default(),
            wait: None,
            click: false,
            down: 0,
            pressed: 0,
            random: Default::default(),
            halted: false,
            textures: Default::default(),
            pictures: BTreeMap::new(),
            effects: Default::default(),
            animations: Default::default(),
            videos: Default::default(),
            wait_video: None,
            display: platform::Display::new(c.canvas),
            tracks: Default::default(),
            timeline: Default::default(),
            render_held: false,
            trackbars: Default::default(),
            tiles: Default::default(),
            particles: Default::default(),
            camera: Default::default(),
            tolerate_unknown: false,
            last_unmatched: None,
            last_breakpoint: None,
            flow: Default::default(),
            three_d: Default::default(),
            shaders: Default::default(),
            collision: Default::default(),
            sound: Default::default(),
            channels: BTreeMap::new(),
        })
    }
    fn input(&mut self, f: InputFrame, now: u64) -> Option<VmYield> {
        if self.halted {
            return Some(VmYield::Halted);
        }
        let press = self.pressed;
        self.down = f.buttons_down;
        if self.events.blocked {
            return Some(VmYield::WaitForInput);
        }
        if self.click {
            if press & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT) == 0 {
                return Some(VmYield::WaitForInput);
            }
            self.click = false;
        }
        if let Some(t) = self.wait {
            if now < t {
                return Some(VmYield::WaitUntil(t));
            }
            self.wait = None;
        }
        None
    }
}
struct Player {
    id: ClientId,
    c: Config,
    s: State,
    dict: Option<Arc<Dictionary>>,
    script: Option<Arc<Script>>,
    loading: Option<Task<(Script, Option<Arc<Dictionary>>)>>,
    table: Option<lettering::TableTask>,
    pending: Option<platform::Pending>,
    pool: TaskPool,
    audio: PreparedAudioChannels,
}
impl Player {
    fn ready(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if self.script.is_none() {
            if let Some(job) = self.loading.as_mut() {
                let Some((code, dict)) = job.poll_owner()? else {
                    return Ok(false);
                };
                self.script = Some(Arc::new(code));
                self.dict = dict;
                self.loading = None;
            } else {
                let fs = h.storage(self.id)?;
                let file = self.s.at.file.clone();
                let xml = self.c.commands.clone();
                let mut dict = self.dict.clone();
                self.loading = Some(self.pool.spawn(move |token| {
                    let read = |name: &str| -> Result<Vec<u8>> {
                        token.check()?;
                        let asset = fs.open_asset(&VfsPath::new(Mount::Asset, name)?)?;
                        crysirror_resource::io::read_all_checked(asset.as_ref(), 16 << 20, &|| {
                            token.check()
                        })
                    };
                    if dict.is_none()
                        && let Some(name) = xml
                    {
                        dict = Some(Arc::new(Dictionary::parse(&read(&name)?)?));
                    }
                    let code = Script::parse(String::from_utf8(read(&file)?)?, dict.as_deref())?;
                    Ok((code, dict))
                })?);
                return Ok(false);
            }
        }
        let mode = std::mem::take(&mut self.s.at.entry_mode);
        let formals = if let Some(label) = self.s.at.label.take() {
            let script = self.script.as_ref().unwrap();
            self.s.at.pc = script.bookmark(&label)?;
            if mode == EntryMode::Branch && self.s.at.params.is_empty() {
                return Ok(true);
            }
            script.parameters.get(&label).cloned().unwrap_or_default()
        } else if mode == EntryMode::Normal {
            return Ok(true);
        } else {
            Vec::new()
        };
        let supplied = std::mem::take(&mut self.s.at.params);
        ensure!(supplied.len() <= formals.len(), "extra bookmark arguments");
        let mut values = vec![];
        for arg in &supplied {
            values.push(
                if let Some(literal) = arg.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    expr::Value::Text(literal.to_owned())
                } else if let Some(actual) = self.s.vars.get(arg) {
                    // All actuals are read in the caller's scope before a
                    // formal with the same name can shadow its value.
                    actual.clone()
                } else if arg.starts_with('(')
                    || arg.parse::<f64>().is_ok()
                    || matches!(arg.as_str(), "true" | "false" | "undefined")
                {
                    expr::eval(arg, &mut self.s, h, self.id, self.dict.as_deref())?
                } else {
                    expr::Value::Text(arg.clone())
                },
            );
        }
        // Evaluate arguments before discarding the outgoing script.
        // A file target resets locals even if the file is already loaded.
        if matches!(mode, EntryMode::Replace | EntryMode::Final) {
            self.s.leave_scope();
            if mode == EntryMode::Final {
                while let Some(mut caller) = self.s.stack.pop() {
                    std::mem::swap(&mut self.s.at, &mut caller);
                    self.s.leave_scope();
                    self.s.at = caller;
                }
            }
        }
        // The early releases compare an absent argument with `''`.
        let absent = if self.early() {
            expr::Value::Text(String::new())
        } else {
            expr::Value::Undefined
        };
        for (name, v) in formals
            .into_iter()
            .zip(values.into_iter().chain(std::iter::repeat(absent)))
        {
            let old = self.s.vars.insert(name.clone(), v);
            if self.s.at.locals.insert(name.clone())
                && let Some(old) = old
            {
                self.s.at.shadows.insert(name, old);
            }
        }
        Ok(true)
    }
    fn publish(&self, h: &mut dyn HostServices, layers: serde_json::Value) -> Result<()> {
        h.submit_engine(self.id, 1, &serde_json::to_vec(&json!({"layers":layers}))?)?;
        Ok(())
    }
    fn expire(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut ops = vec![];
        let now = h.now_ms();
        self.s.choices.expire(now, &mut ops, &mut self.s.animations);
        let mut removed = self
            .s
            .destroy_at
            .iter()
            .filter_map(|(&id, &due)| (due <= now).then_some(id))
            .collect::<std::collections::BTreeSet<_>>();
        // LayerSystem removes the complete subtree in one command.
        if !removed.is_empty() {
            loop {
                let before = removed.len();
                for (&child, parent) in &self.s.parents {
                    if removed.contains(parent) {
                        removed.insert(child);
                    }
                }
                if removed.len() == before {
                    break;
                }
            }
        }
        self.s.pictures.retain(|name, p| {
            if removed.contains(&p.id) {
                self.s.destroy_at.remove(&p.id);
                self.s.letters.remove(name);
                self.s.trackbars.remove(p.id);
                self.s.flow.remove(p.id);
                self.s.camera.remove(p.id);
                self.s.particles.retire(p.id, &mut self.s.animations);
                self.s.tiles.remove(p.id);
                self.s.timeline.remove(p.id);
                self.s.tracks.remove(p.id);
                self.s.animations.remove(p.id);
                self.s.effects.remove(p.id);
                self.s.shaders.remove(p.id);
                self.s.parallel.remove(p.id);
                if let Some(action) = self.s.tracks.destroy.remove(&p.id) {
                    self.s.events.queue.push_back(action);
                }
                if !self
                    .s
                    .parents
                    .get(&p.id)
                    .is_some_and(|id| removed.contains(id))
                {
                    ops.push(json!({"op":"remove","id":p.id}));
                }
                return false;
            }
            true
        });
        self.s.parents.retain(|id, _| !removed.contains(id));
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
            let expired = self
                .s
                .videos
                .keys()
                .copied()
                .filter(|&id| !self.s.pictures.values().any(|p| p.id == id))
                .collect::<Vec<_>>();
            for id in expired {
                self.release_movie(h, id)?;
            }
        }
        Ok(())
    }
    fn clear(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.clear_three_d(h)?;
        let mut ops = vec![];
        for p in self.s.pictures.values() {
            if self.s.parents.contains_key(&p.id) {
                continue;
            }
            ops.push(json!({"op":"remove","id":p.id}));
        }
        if self.s.window_visible {
            ops.push(json!({"op":"remove","id":1}));
        }
        if self.s.text_visible {
            ops.push(json!({"op":"remove","id":2}));
        }
        self.s.choices.remove_layers(&mut ops);
        self.s.letters.clear_windows(self.c.canvas[1], &mut ops);
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        self.audio.shutdown(h)?;
        for id in self.s.videos.keys().copied().collect::<Vec<_>>() {
            self.release_movie(h, id)?;
        }
        self.s.wait_video = None;
        self.s.pictures.clear();
        self.s.parents.clear();
        self.s.animations = Default::default();
        self.s.effects = Default::default();
        self.s.shaders = Default::default();
        self.s.parallel = Default::default();
        self.s.destroy_at.clear();
        self.s.channels.clear();
        self.s.sound = Default::default();
        self.s.textures.clear();
        self.s.timeline = Default::default();
        self.s.tracks = Default::default();
        self.s.trackbars = Default::default();
        self.s.macros = Default::default();
        self.s.events.clear_scene();
        self.s.flow = Default::default();
        self.s.camera = Default::default();
        self.s.particles = Default::default();
        self.s.collision = Default::default();
        self.s.tiles = Default::default();
        self.s.choices = Default::default();
        self.s.spaces.clear();
        self.s.text.clear();
        self.s.window_visible = false;
        self.s.text_visible = false;
        Ok(())
    }
    fn picture(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
        hidden: bool,
        synchronous: bool,
    ) -> Result<()> {
        let name = *a.first().context("missing image name")?;
        let dictionary = self.dict.clone();
        let dict = dictionary.as_deref();
        let mut ops = Vec::new();
        let mut duration = 0u64;
        let mut expanded;
        let value;
        let a = if matches!(op, "bg" | "cg" | "image")
            && let Some(file) = a.get(1)
            && file.starts_with('(')
            && file.ends_with(')')
        {
            value = expr::eval(file, &mut self.s, h, self.id, dict)?.display()?;
            expanded = a.to_vec();
            expanded[1] = &value;
            &expanded[..]
        } else {
            a
        };
        if matches!(op, "bg" | "cg" | "empty") {
            let (a, view) = camera::options(a, self.s.at.fixed);
            ensure!((2..=5).contains(&a.len()), "unsupported {op} operands");
            let id = self.s.layer_id(name)?;
            self.s.camera.bind(id, view);
            let (paint, [w, height], coords) = if op == "empty" {
                self.s.animations.remove(id);
                ensure!(a.len() == 4, "empty object coordinates");
                (json!({"kind":"group"}), [1, 1], &a[1..])
            } else {
                let (paint, size) = if let Some(pair) = self.animated_image(h, id, a[1])? {
                    pair
                } else {
                    self.s.image(h, self.id, a[1])?
                };
                (paint, size, &a[2..])
            };
            let mut coord = [0, 0, if op == "bg" { 0 } else { 1 }];
            for (s, d) in coords.iter().zip(&mut coord) {
                *d = self.s.evaluate(h, self.id, dict, s)?;
            }
            self.s.letters.remove(name);
            self.s.trackbars.remove(id);
            self.s.flow.remove(id);
            self.replace_maker(h, id)?;
            self.s.parents.remove(&id);
            self.s.destroy_at.remove(&id);
            ops.push(json!({"op":"put","layer":{"id":id,"order":[coord[2],id],"rect":[coord[0],coord[1],w,height],"opacity":if hidden{0}else{255},"transform":{"z":f64::from(coord[2])*100.},"paint":paint}}));
            self.s.effects.remove(id);
            self.s.shaders.remove(id);
            self.s.tracks.remove(id);
            self.s.effects.prepare(h, self.id, &mut ops[0]["layer"])?;
            self.s
                .shaders
                .prepare(&mut ops[0]["layer"], &self.s.spaces, h.now_ms())?;
            self.s.pictures.insert(name.into(), Picture { id });
        } else {
            let id = self
                .s
                .pictures
                .get(name)
                .with_context(|| format!("missing picture {name}"))?
                .id;
            match (op, &a[1..]) {
                ("image", [file] | [file, _]) => {
                    if let Some(ms) = a.get(2) {
                        duration = u64::try_from(self.s.evaluate(h, self.id, dict, ms)?)?;
                    }
                    let (paint, _) = if let Some(pair) = self.animated_image(h, id, file)? {
                        pair
                    } else {
                        self.s.image(h, self.id, file)?
                    };
                    ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
                    if duration > 0 {
                        ops.push(json!({"op":"transition","transition":{"effect":{"kind":"crossfade"},"duration_ms":duration}}));
                    }
                }
                _ => {
                    (duration, ops) = self.motion(h, id, op, &a[1..])?;
                    if ops
                        .iter()
                        .any(|o| matches!(o["track"]["property"].as_str(), Some("x" | "y")))
                    {
                        self.s.tracks.observe(h, self.id, id, duration)?;
                    }
                    match command(self.dict.as_deref(), op) {
                        "fadeout" => {
                            self.s
                                .destroy_at
                                .insert(id, h.now_ms().saturating_add(duration));
                        }
                        "fadein" => {
                            self.s.destroy_at.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
        self.publish(h, serde_json::Value::Array(ops))?;
        if matches!(op, "empty" | "cg" | "bg" | "image") {
            self.release_movie(h, self.s.pictures[name].id)?;
        }
        self.expire(h)?;
        if synchronous && duration > 0 {
            self.s.wait = Some(h.now_ms().saturating_add(duration));
        }
        Ok(())
    }
    fn motion_loop(
        &mut self,
        h: &mut dyn HostServices,
        mode: &str,
        count: i32,
        cmd: &str,
        args: &[&str],
    ) -> Result<()> {
        ensure!(
            script::motion_command(self.dict.as_deref(), cmd).is_some(),
            "unknown loop command {cmd}"
        );
        let (names, values) = self.motion_operands(args)?;
        let mode = mode.parse::<u8>()?;
        ensure!(mode <= 2, "invalid motion loop mode");
        let mut batch = vec![];
        for name in names {
            let id = self
                .s
                .pictures
                .get(&name)
                .context("loop target needs a layer")?
                .id;
            let parts = if mode != 2 {
                1
            } else if count < 0 {
                2
            } else {
                count as u32
            };
            let (ms, mut ops) = self.motion_segments(h, id, cmd, values, parts)?;
            ensure!(
                ms > 0 && ops.iter().all(|v| v["op"] == "begin_motion"),
                "expected a timed loop motion"
            );
            for o in &mut ops {
                let spec = &mut o["track"];
                if mode == 1 {
                    spec["repeat"] = json!(if count < 0 { -1 } else { count - 1 });
                }
                if mode == 2 {
                    use crysirror_scene::{easing::Side, layer::Easing};
                    let (curve, side) =
                        match serde_json::from_value::<Easing>(spec["easing"].clone())? {
                            Easing::Linear => (None, Side::In),
                            Easing::Penner { curve, side } => (Some(curve), side),
                            _ => bail!("unsupported reversal curve"),
                        };
                    spec["easing"] = json!(Easing::PingPong {
                        segments: parts,
                        curve,
                        side
                    });
                    spec["repeat"] = json!(if count < 0 { -1 } else { 0 });
                }
            }
            batch.extend(ops);
        }
        if !batch.is_empty() {
            self.publish(h, json!(batch))?;
        }
        Ok(())
    }
    fn motion_operands<'a>(
        &self,
        args: &'a [&'a str],
    ) -> Result<(std::collections::BTreeSet<String>, &'a [&'a str])> {
        let mut tail = args;
        let mut names = std::collections::BTreeSet::new();
        loop {
            let (target, rest) = tail.split_first().context("missing motion target")?;
            for name in target.split(',').filter(|s| !s.is_empty()) {
                let name = sound::key(name);
                let pattern = if matches!(name, "全部" | "all") {
                    ".*"
                } else {
                    name
                };
                names.extend(self.s.names(pattern)?);
            }
            tail = rest;
            if !target.ends_with(',') {
                break;
            }
        }
        let (tail, scope) = objects::ScreenScope::split(tail, self.dict.as_deref());
        names.retain(|name| {
            self.s.sound.in_scope(name, &self.s.spaces, scope)
                && self
                    .s
                    .pictures
                    .get(name)
                    .is_none_or(|p| self.s.shaders.in_scope(p.id, &self.s.spaces, scope))
        });
        Ok((names, tail))
    }
    fn motion_targets(
        &mut self,
        h: &mut dyn HostServices,
        token: &str,
        args: &[&str],
        sync: bool,
    ) -> Result<()> {
        let dict = self.dict.clone();
        let op = command(dict.as_deref(), token);
        let (names, mut tail) = self.motion_operands(args)?;
        let mut rule = None;
        if matches!(op, "fadein" | "fadeout")
            && let [ms, options @ ..] = tail
            && let Some(index) = options
                .iter()
                .position(|s| s.contains('.') && !s.starts_with('('))
        {
            ensure!(
                index <= 1 && options.len() <= index + 2,
                "invalid masked fade operands"
            );
            let ms = u64::try_from(self.s.evaluate(h, self.id, dict.as_deref(), ms)?)?;
            let easing = if index == 1 {
                self.motion_easing(h, options[0])?
            } else {
                crysirror_scene::layer::Easing::Linear
            };
            let file = options[index];
            let rest = &options[index + 1..];
            let asset = path("Images", file)?;
            h.image_size(self.id, &asset)?;
            let fade = rest
                .first()
                .map(|v| v.parse::<f32>())
                .transpose()?
                .unwrap_or(0.);
            ensure!(fade.is_finite() && fade >= 0., "invalid fade mask feather");
            rule = Some((ms, asset, fade.round().min(8.) as u8, easing));
            tail = &[];
        }
        for name in names {
            if let Some(ids) = self.s.choices.targets(&name) {
                let mut updates = vec![];
                let mut ms = 0;
                for id in ids {
                    let (duration, ops) = self.motion(h, id, token, tail)?;
                    ms = duration;
                    updates.extend(ops);
                }
                let opacity = updates.iter().find_map(|cmd| {
                    let track = &cmd["track"];
                    (track["property"] == "opacity")
                        .then(|| track["to"].as_f64())
                        .flatten()
                });
                self.publish(h, json!(updates))?;
                let until = h.now_ms().saturating_add(ms);
                if matches!(op, "fadein" | "fadeout") {
                    self.s.choices.fade(
                        &name,
                        if op == "fadein" { 255 } else { 0 },
                        (op == "fadeout").then_some(until),
                    );
                } else if let Some(alpha) = opacity {
                    self.s.choices.fade(&name, alpha.round() as u8, None);
                }
                if sync && ms > 0 {
                    self.s.wait = Some(until);
                }
            } else if self.s.pictures.contains_key(&name) {
                let mut a = vec![name.as_str()];
                a.extend_from_slice(tail);
                self.picture(h, token, &a, false, sync)?;
            } else if let Some(&ch) = self.s.channels.get(&name)
                && matches!(op, "fadeout" | "fadein")
            {
                let ms = tail
                    .first()
                    .map(|s| s.parse::<u32>())
                    .transpose()?
                    .unwrap_or(0);
                if op == "fadeout" {
                    self.s.sound.detach(&name);
                    self.audio.stop(h, ch, ms as f32)?;
                } else {
                    self.audio
                        .gain(h, ch, self.s.set_sound_level(&name, 1.), ms as f32)?;
                }
                if sync && ms > 0 {
                    self.s.wait = Some(h.now_ms().saturating_add(ms.into()));
                }
            }
        }
        if let Some((ms, asset, fade, easing)) = rule
            && ms != 0
        {
            self.publish(h,json!([{"op":"transition","transition":{"effect":{"kind":"mask","asset":asset,"fade":fade},"duration_ms":ms,"easing":easing}}]))?;
            if sync {
                self.s.wait = Some(h.now_ms().saturating_add(ms));
            }
        }
        self.expire(h)
    }
    fn execute(&mut self, h: &mut dyn HostServices, line: &str) -> Result<()> {
        self.dispatch(h, line)?;
        self.flush_saves(h)
    }
    fn dispatch(&mut self, h: &mut dyn HostServices, line: &str) -> Result<()> {
        self.s.collect_heap(false)?;
        let source = line;
        let quoted = script::double_quotes(line);
        let line = &*quoted;
        let expanded;
        let mut allow_nested = false;
        let line = if self.s.at.disable_macros {
            line
        } else {
            expanded = self.s.macros.expand(line, self.dict.as_deref())?;
            allow_nested = matches!(&expanded, std::borrow::Cow::Borrowed(_));
            expanded.trim()
        };
        if self.request_slots(h, line, source)? {
            return Ok(());
        }
        if line.contains("vn_saveinfo") {
            self.fill_slot_page()?;
        }
        if self.s.local_time.is_none()
            && line
                .match_indices("lvTimeNow")
                .any(|(i, token)| line[i + token.len()..].trim_start().starts_with('('))
        {
            self.pending = Some(platform::Pending::Clock(clock::Sample::start(
                h, self.id, source,
            )?));
            return Ok(());
        }
        let line = if let Some((first, later)) = script::chain(line) {
            ensure!(
                !first.is_empty() && later.len() <= 65536,
                "invalid command chain"
            );
            // A final pipe may terminate the physical line, including before
            // a full-width space or a trailing comment.
            if !later.is_empty() {
                self.s.at.chain = Some(later.to_owned());
            }
            first
        } else {
            line
        };
        let previous_condition = self.s.at.condition.take();
        if line.is_empty() {
            if self.s.letters.auto_wait == 2 && !self.s.letters.blank {
                self.s.click = true;
            }
            self.s.letters.blank = true;
            if self.s.click {
                self.text_rollback(h)?;
            }
            return Ok(());
        }
        self.s.letters.blank = false;
        // An untaken arm can mention locals created only in that arm.
        // Do not interpolate it or evaluate any of its calls.
        let first = line
            .trim_start_matches(['~', '～'])
            .split_whitespace()
            .next()
            .unwrap_or("");
        let dictionary = self.dict.clone();
        let control = command(dictionary.as_deref(), first);
        if previous_condition == Some(true) && matches!(control, "elseif" | "else") {
            self.s.at.condition = (control == "elseif").then_some(true);
            self.s.at.chain = None;
            return Ok(());
        }
        if control == "else"
            && previous_condition == Some(false)
            && let Some((_, body)) = line.split_once(char::is_whitespace)
            && let [only] = script::tokens(body)?.as_slice()
            && script::quoted(body, only)
            && self.branch_chain(only)?
        {
            return Ok(());
        }
        // Definitions contain a template. Its expressions execute at the
        // call site, including the quotes inside a function argument.
        if let Some((cmd, tail)) = line
            .trim_start_matches(['~', '～'])
            .split_once(char::is_whitespace)
            && matches!(
                command(self.dict.as_deref(), cmd),
                "commandMacro" | "stringMacro" | "macro"
            )
            && let Some((key, body)) = tail.trim_start().split_once(char::is_whitespace)
            && !key.contains("{{")
            && body.trim().starts_with('"')
            && body.trim().ends_with('"')
            && body.trim().len() >= 2
        {
            let body = body.trim();
            return self.s.macros.define(
                command(self.dict.as_deref(), cmd),
                key.trim_matches('"'),
                &body[1..body.len() - 1].replace("\\\"", "\""),
            );
        }
        // Select first so optional parameters used only on the other arm
        // cannot cause a failed conversion or a second side effect.
        let line = if line.contains("{{")
            && let Some((_, body)) = line.split_once(char::is_whitespace)
            && (control == "if" || (control == "elseif" && previous_condition == Some(false)))
        {
            let args = script::tokens(body)?;
            if let Some(condition) = args.first()
                && condition.starts_with('(')
                && !condition.contains("{{")
            {
                let pass = self
                    .s
                    .evaluate(h, self.id, self.dict.as_deref(), condition)?
                    != 0;
                let commands = body.trim_start()[condition.len()..].trim_start();
                let alt = args.iter().skip(1).find(|s| {
                    !script::quoted(body, s) && command(self.dict.as_deref(), s) == "else"
                });
                let (yes, no) = if let Some(alt) = alt {
                    let offset = alt.as_ptr() as usize - commands.as_ptr() as usize;
                    (
                        &commands[..offset],
                        commands[offset + alt.len()..].trim_start(),
                    )
                } else {
                    (commands, "")
                };
                self.s.at.condition = alt.is_none().then_some(pass);
                let chosen = if pass { yes } else { no };
                if chosen.is_empty() {
                    self.s.at.chain = None;
                    return Ok(());
                }
                if let [group] = script::tokens(chosen)?.as_slice()
                    && script::quoted(chosen, group)
                    && self.branch_chain(group)?
                {
                    return Ok(());
                }
                chosen
            } else {
                line
            }
        } else {
            line
        };
        let mut expanded_vars = String::new();
        let mut rest = line;
        let mut count = 0;
        while let Some((head, tail)) = rest.split_once("{{") {
            ensure!(count < 32, "expression expansion limit");
            let (source, next) = tail.split_once("}}").context("unterminated expression")?;
            expanded_vars.push_str(head);
            expanded_vars.push_str(
                &expr::eval(source, &mut self.s, h, self.id, self.dict.as_deref())?.display()?,
            );
            ensure!(
                expanded_vars.len() + next.len() <= 65536,
                "expanded line limit"
            );
            rest = next;
            count += 1;
        }
        let line = if count == 0 {
            line
        } else {
            expanded_vars.push_str(rest);
            expanded_vars.as_str()
        };
        if line.ends_with("\\w") && line.starts_with(['」', '。', '』']) {
            return self.line_text(h, line, true, false);
        }
        if line == "\\w" {
            self.s.click = true;
            self.text_rollback(h)?;
            return Ok(());
        }
        if let Some(t) = line.strip_prefix('"') {
            return self.line_text(h, t, false, false);
        }
        if let Some(t) = line.strip_prefix("-\"") {
            return self.line_text(h, t, true, false);
        }
        let line = line.trim_start_matches(['~', '～']);
        if self.expression_statement(h, line)? {
            return Ok(());
        }
        if line.starts_with('(') && line.ends_with(')') {
            expr::eval(line, &mut self.s, h, self.id, self.dict.as_deref())?;
            return Ok(());
        }
        let synchronous = line.starts_with('.');
        let line = if let Some(rest) = line.strip_prefix('.') {
            let token = rest.split_whitespace().next().unwrap_or("");
            let dict = self.dict.as_deref();
            if !matches!(
                command(dict, token),
                "wait"
                    | "volume"
                    | "image"
                    | "varChange"
                    | "varChange2"
                    | "speedx"
                    | "speedy"
                    | "speedz"
                    | "accelerationx"
                    | "accelerationy"
                    | "accelerationz"
            ) && script::motion_command(dict, token).is_none()
            {
                return self.line_text(h, rest, true, true);
            }
            rest
        } else {
            line
        };
        let words = script::tokens(line)?;
        let mut parts = words.as_slice();
        let dict = dictionary.as_deref();
        // Only a selected branch is a command position. Keep operands as
        // token slices so embedded spaces survive; never re-expand a macro.
        let body = std::cell::OnceCell::new();
        let branch = std::cell::OnceCell::new();
        let media_values = std::cell::OnceCell::new();
        let media_refs = std::cell::OnceCell::new();
        while let Some((token, args)) = parts.split_first() {
            if allow_nested
                && parts.len() < words.len()
                && let Some(expansion) = self.s.macros.command_body(token)
            {
                allow_nested = false;
                let mut replacement = script::tokens(body.get_or_init(|| expansion))?;
                ensure!(
                    replacement.len() + args.len() <= 256,
                    "nested command limit"
                );
                replacement.extend_from_slice(args);
                parts = branch.get_or_init(|| replacement);
                continue;
            }
            let token = token.trim_start_matches(['~', '～']);
            let synchronous = synchronous || token.starts_with('.');
            let token = &token.trim_start_matches('.');
            let hidden = matches!(
                *token,
                "絵0"
                    | "背景0"
                    | "cg0"
                    | "bg0"
                    | "文字0"
                    | "文字窓0"
                    | "個体0"
                    | "empty0"
                    | "text0"
                    | "textbox0"
                    | "trackbar0"
                    | "トラックバー0"
                    | "button0"
                    | "ボタン0"
                    | "bgm0"
                    | "voice0"
                    | "soundEffect0"
                    | "bgvoice0"
                    | "autoVoice0"
                    | "効果音0"
                    | "背景音0"
                    | "ボイス0"
                    | "背景ボイス0"
                    | "自動ボイス0"
                    | "動画0"
                    | "model0"
                    | "モデル0"
                    | "light0"
                    | "ライト0"
                    | "sky0"
                    | "空0"
                    | "movie0"
                    | "syncSound0"
                    | "ninecg0"
                    | "九絵0"
                    | "mask0"
                    | "マスク0"
            );
            let op = command(
                dict,
                if hidden {
                    token.trim_end_matches('0')
                } else {
                    token
                },
            );
            let args = if let Some(values) = self.s.media_args(h, self.id, dict, op, args)? {
                let values = media_values.get_or_init(|| values);
                media_refs
                    .get_or_init(|| values.iter().map(String::as_str).collect::<Vec<_>>())
                    .as_slice()
            } else {
                args
            };
            if self.tile_command(h, op, args)? {
                break;
            }
            if self.particle_command(h, op, args, hidden)? {
                break;
            }
            if self.three_d_command(h, op, args, hidden)? {
                break;
            }
            if self.collision_command(h, op, args)? {
                break;
            }
            match (op, args) {
                ("screenshot" | "deleteglobalinfo", _) => self.system_file(h, op, args)?,
                ("syncSound" | "logAmplitude", _) => self.extra_sound(h, op, args, hidden)?,
                ("sound_cg" | "flow_cg" | "flow_cg_set", _) => {
                    self.flow_command(h, op, args, hidden)?
                }
                ("createDummyCG", _) => self.dummy_cg(h, args)?,
                ("shaderEffect" | "shaderEffectAuto", _) => {
                    self.shader_command(h, op, args, synchronous)?
                }
                ("open", [url]) => {
                    let request = crysirror_core::service::DesktopRequest::OpenUrl {
                        url: (*url).to_owned(),
                    };
                    request.validate()?;
                    self.pending = Some(platform::Pending::Open(
                        h.begin_desktop_request(self.id, request)?,
                    ));
                }
                // Standalone games continue past editor-only breakpoints.
                ("breakpoint", []) => self.s.last_breakpoint = Some(self.s.at.pc),
                ("errorOnNoCommandMatch", [value]) => {
                    self.s.tolerate_unknown = match *value {
                        "true" | "1" => false,
                        "false" | "0" => true,
                        _ => bail!("invalid errorOnNoCommandMatch flag"),
                    };
                }

                (
                    "button" | "setButtonGroup" | "touchableRes" | "onTouchStart" | "onTouchExit"
                    | "touchStateForce" | "touchArea" | "touchAreaScreen" | "touchAlpha"
                    | "highlight_if" | "touchFilterRange" | "btnsAllActive" | "btnsOnlyActive"
                    | "btnsActiveStack" | "btnAliveRegion",
                    _,
                ) => self.button(h, op, args, hidden)?,
                ("scriptReadType", ["0" | "1"]) => self.s.display.freeze_read = args[0] == "1",
                ("allowRender", [v]) => self.s.render_held = !v.parse::<bool>()?,
                ("tweenListAdd", _) => self.schedule(h, args)?,
                (
                    "wait",
                    [
                        "animation_finish" | "アニメ終了" | "tween_finish" | "演出終了"
                        | "obj_destroy" | "個体消滅",
                        _,
                        ..,
                    ],
                ) => self.target_wait(h, args)?,
                ("trackbar", _) => self.trackbar(h, args, hidden)?,
                ("wait", [kind] | [kind, _])
                    if matches!(*kind, "ボタン選択" | "buttonSelect")
                        || dict.and_then(|d| d.option(kind)) == Some("buttonSelect") =>
                {
                    self.button(h, op, args, hidden)?
                }
                ("elseif", _) if previous_condition.context("elseif without if")? => {
                    self.s.at.condition = Some(true);
                    self.s.at.chain = None;
                    break;
                }
                ("else", _) => {
                    if previous_condition.context("else without if")? {
                        self.s.at.chain = None;
                        break;
                    }
                    parts = args;
                    continue;
                }
                ("loop", [mode, commands @ ..]) => {
                    let (count, body) = if let Some((first, rest)) = commands.split_first()
                        && let Some(text) = first.strip_prefix('x')
                    {
                        let n = self.s.evaluate(h, self.id, dict, text)?;
                        ensure!((1..=65536).contains(&n), "invalid loop count");
                        (n, rest)
                    } else {
                        (-1, commands)
                    };
                    let (cmd, operands) = body.split_first().context("missing loop body")?;
                    self.motion_loop(h, mode, count, cmd, operands)?;
                }
                ("forRun", [start, end, body]) => {
                    let index = self.s.evaluate(h, self.id, dict, start)?;
                    let end = self.s.evaluate(h, self.id, dict, end)?;
                    ensure!(
                        index <= end
                            && i64::from(end) - i64::from(index) < 65536
                            && body.len() <= 4096
                            && self.s.at.repeats.len() < 16,
                        "invalid forRun bounds"
                    );
                    self.s.at.repeats.push(Repeat {
                        index,
                        end,
                        command: (*body).into(),
                    });
                }
                ("if" | "elseif", _) => {
                    parts = script::branch(&mut self.s, h, self.id, dict, args)?;
                    if parts.is_empty() {
                        self.s.at.chain = None;
                    } else if let [only] = parts
                        && script::quoted(line, only)
                        && self.branch_chain(only)?
                    {
                        return Ok(());
                    }
                    continue;
                }
                ("parallel_script" | "stateLoop" | "state" | "pauseLowerScripts", _) => {
                    self.parallel_control(op, args)?
                }
                ("var" | "datavar" | "temp_globalvar" | "globalvar" | "systemvar", [_, ..]) => {
                    self.assign_scoped(h, op, args)?
                }
                ("saveGlobalVars" | "saveSystemVars", _) => self.save_persistent(h, op, args)?,
                (
                    "varChecker" | "varChange" | "varChange2" | "speedx" | "speedy" | "speedz"
                    | "accelerationx" | "accelerationy" | "accelerationz" | "onDestroy",
                    _,
                ) => self.track_control(h, op, args, synchronous)?,

                _ if op == "btnText"
                    || op == "useTextbox"
                    || op == "restoreReadOnContinue"
                    || op.starts_with("backlog")
                    || (op.starts_with("text") && !op.starts_with("texture")) =>
                {
                    self.text_with_font(h, op, args, hidden)?
                }
                (
                    "screen"
                    | "setTitleSuffix"
                    | "clearRGB"
                    | "windowClearRGB"
                    | "mouseCursor"
                    | "mouseCursorAutoHide"
                    | "preLoad"
                    | "releaseUnusedMemory"
                    | "releaseUnusedMemoryAutoBound",
                    _,
                ) => self.platform(h, op, args)?,
                (
                    "animation" | "animationEx" | "animationSheet" | "animationPause"
                    | "animationPlay",
                    _,
                ) => self.animation_control(h, op, args)?,
                (
                    "ninecg"
                    | "textureCreate"
                    | "mask"
                    | "applyMask"
                    | "applyMask2"
                    | "autoApplyMask"
                    | "autoApplyMask2"
                    | "imageQuality"
                    | "imageDefaultQuality"
                    | "screenIn"
                    | "screenOut",
                    _,
                ) => self.effect(h, op, args, hidden, synchronous)?,
                (
                    "save" | "load" | "savedelete" | "quickSave" | "quickLoad"
                    | "waitSaveDataFetch" | "saveTextMethod" | "noSaveRange" | "noSaveSSRange"
                    | "savedataPage",
                    _,
                ) => self.save_control(h, op, args)?,
                (
                    "rollback"
                    | "rollback_point"
                    | "rollback_points_clear"
                    | "rollback_points_max"
                    | "rollback_point_AutoAdd",
                    _,
                ) => self.rollback_control(h, op, args)?,
                ("clear", []) => self.clear(h)?,
                ("clear", [_])
                    if matches!(
                        objects::ScreenScope::split(args, self.dict.as_deref()),
                        ([], objects::ScreenScope::All)
                    ) =>
                {
                    self.clear(h)?
                }
                ("delayedDestroy", [name, ms]) => {
                    let id = self.s.pictures.get(*name).context("missing picture")?.id;
                    let duration = u64::try_from(self.s.evaluate(h, self.id, dict, ms)?)?;
                    self.s
                        .destroy_at
                        .insert(id, h.now_ms().saturating_add(duration));
                    self.expire(h)?;
                }
                ("bookmark", [_, ..]) => {}
                (
                    "screenSpaceStart" | "screenSpaceOverwrite" | "screenSpaceFin",
                    [name, options @ ..],
                ) => {
                    let release = match options {
                        [] => false,
                        ["原点回帰時解除" | "releaseOnReturnToMain" | "freeOnReturnToMain"] => {
                            true
                        }
                        _ => bail!("screen space options"),
                    };
                    ensure!(
                        !name.is_empty() && name.len() <= 256,
                        "invalid screen space"
                    );
                    match op {
                        "screenSpaceStart" => {
                            ensure!(self.s.spaces.len() < 64, "screen space limit");
                            self.s.spaces.push((name.to_string(), release));
                        }
                        "screenSpaceOverwrite" => {
                            self.s.spaces.last_mut().context("no screen space")?.0 =
                                name.to_string()
                        }
                        _ => {
                            ensure!(
                                self.s.spaces.last().is_some_and(|(n, _)| n == name),
                                "mismatched screen space"
                            );
                            self.s.spaces.pop();
                        }
                    }
                    self.s
                        .choices
                        .use_space(self.s.spaces.last().map_or("", |v| v.0.as_str()));
                }
                ("event", _) => self.s.events.control(op, args, h.now_ms())?,
                ("setDialogScript", [file]) => {
                    self.s.events.dialog_script = Some(path(&self.c.scripts, file)?)
                }
                ("autoOnCamera", [v]) => self.s.at.fixed = v.parse()?,
                (
                    "cameraReset"
                    | "cameraFollow"
                    | "cameraFollow3D"
                    | "cameraRangeX"
                    | "cameraRangeY"
                    | "cameraRangeR"
                    | "cameraRangeReset"
                    | "camera_mode"
                    | "direction"
                    | "lookAt"
                    | "objectDepthTest"
                    | "objectSortByCameraZ"
                    | "renderFilterObj",
                    _,
                ) => self.camera_command(h, op, args)?,
                ("dialog", [message, rest @ ..]) if self.s.events.dialog_script.is_some() => {
                    let file = format!("/{}", self.s.events.dialog_script.as_deref().unwrap());
                    self.s
                        .vars
                        .insert("vn_msg_str".into(), expr::Value::Text(message.to_string()));
                    self.s.yes_action = if rest.is_empty() {
                        None
                    } else {
                        Some(events::action(rest)?)
                    };
                    self.jump("script", &[&file], "")?;
                }
                ("dialogResult", ["yes" | "no"]) => {
                    self.s.vars.remove("vn_msg_str");
                    if let Some(cmd) = self.s.yes_action.take()
                        && args[0] == "yes"
                    {
                        self.s.events.queue.push_front(cmd);
                    }
                    self.s.events.blocked = false;
                }
                ("macro" | "commandMacro" | "stringMacro", [source, body]) => self
                    .s
                    .macros
                    .define(op, source, &body.replace("\\\"", "\""))?,
                ("macroApply", [mode]) => self.s.at.disable_macros = !mode.parse::<bool>()?,
                ("eraseVars" | "eraseVars2", [_, ..]) => {
                    self.s.erase_vars(args, op == "eraseVars2")?
                }
                ("clearVars", _) => self.clear_scoped(h, args)?,
                ("clearVarContents", [name]) => self
                    .s
                    .heap
                    .clear(self.s.vars.get(*name).context("missing collection")?)?,
                ("endGame", []) => self.s.halted = true,
                ("nameChange", [name, new]) => {
                    ensure!(
                        !new.is_empty() && !self.s.pictures.contains_key(*new),
                        "invalid picture name {new}"
                    );
                    let picture = self
                        .s
                        .pictures
                        .remove(*name)
                        .context("missing picture to rename")?;
                    self.s.pictures.insert((*new).into(), picture);
                    self.s.letters.rename(name, new);
                }
                ("SystemLog", [message]) => {
                    h.append_log(self.id, message)?;
                }
                ("SystemError" | "SystemMessage", [message])
                | ("SystemDialog", [message] | [message, _])
                | ("dialog", [message, ..]) => {
                    let yes_no = op == "dialog";
                    let title = if op == "SystemDialog" {
                        args.get(1).copied().unwrap_or(op)
                    } else {
                        op
                    };
                    let choices = if yes_no {
                        json!([{"id":1,"label":"Yes"},{"id":2,"label":"No"}])
                    } else {
                        json!([{"id":1,"label":"OK"}])
                    };
                    let payload = json!({"ui":[{"op":"open_dialog","dialog":{
                        "id":1,"title":title,"message":message,"buttons":choices,
                        "default":1,"cancel":if yes_no{2}else{1},"font":"default","text_size":20
                    }}]});
                    self.s.yes_action = if yes_no && args.len() > 1 {
                        Some(events::action(&args[1..])?)
                    } else {
                        None
                    };
                    h.submit_engine(self.id, 1, &serde_json::to_vec(&payload)?)?;
                    self.s.dialog = true;
                }
                ("bgm" | "soundEffect", [name, file, tail @ ..]) if file.starts_with('(') => {
                    let file = expr::eval(file, &mut self.s, h, self.id, dict)?.display()?;
                    let mut argv = vec![*name, file.as_str()];
                    argv.extend_from_slice(tail);
                    self.sound(h, op, &argv, hidden)?;
                }
                ("movie" | "setMovie" | "movieFinishType" | "movieChromakey", _) => {
                    self.movie(h, op, args, hidden)?
                }
                ("play" | "pause", [_, ..]) => {
                    let (names, tail) = self.motion_operands(args)?;
                    ensure!(tail.is_empty(), "invalid media targets");
                    for name in names {
                        if let Some(&ch) = self.s.channels.get(&name)
                            && (self.audio.is_pending(ch)
                                || h.audio_info(self.id, ch)?
                                    .is_some_and(|info| info.source_playing))
                        {
                            self.audio.pause(h, ch, op == "pause", 0.)?;
                        }
                        if self
                            .s
                            .pictures
                            .get(&name)
                            .and_then(|p| self.s.videos.get(&p.id))
                            .is_some_and(video::Video::active)
                        {
                            self.movie(h, op, &[&name], false)?;
                        }
                    }
                }
                ("volume", [name, ..]) if self.s.has_movie(name) => {
                    self.movie(h, op, args, false)?;
                    if synchronous && let Some(duration) = args.get(2) {
                        self.s.wait = Some(h.now_ms().saturating_add(duration.parse()?));
                    }
                }
                (
                    "wait",
                    ["動画終了" | "movieEnd" | "movieFin"]
                    | [
                        "動画終了" | "movieEnd" | "movieFin",
                        "干渉可能" | "interruptible" | "userCanEnd",
                    ],
                ) => {
                    self.s.wait_video = Some(args.len() == 2);
                    if !self.s.video_waiting() {
                        self.s.wait_video = None;
                    }
                }
                ("volume", [_, _] | [_, _, _]) => {
                    let key = sound::key(args[0]);
                    let ch = *self
                        .s
                        .channels
                        .get(key)
                        .with_context(|| format!("missing channel {key}"))?;
                    let percent = args[1]
                        .strip_suffix('%')
                        .context("expected percent")?
                        .parse::<u32>()?;
                    let duration = args
                        .get(2)
                        .map(|s| s.parse::<u32>())
                        .transpose()?
                        .unwrap_or_default();
                    self.audio.gain(
                        h,
                        ch,
                        self.s.set_sound_level(key, percent as f32 / 100.),
                        duration as f32,
                    )?;
                    if synchronous && duration > 0 {
                        self.s.wait = Some(h.now_ms().saturating_add(duration.into()));
                    }
                }
                (
                    "keyDown" | "keyUp" | "keyPress" | "keyTriggerReset" | "keyTriggersActive"
                    | "inputLock" | "scriptPrevent" | "scriptAllow" | "scriptAllowAll" | "timer"
                    | "timerEnd",
                    _,
                ) => self.s.events.control(op, args, h.now_ms())?,
                ("continueRead", _) => {
                    self.s.letters.on_continue();
                    if !self.s.events.blocked
                        && (self.s.click
                            || self.s.wait.is_some()
                            || self.s.wait_video == Some(true))
                    {
                        if self.s.wait_video == Some(true) {
                            self.interrupt_movies(h)?;
                        }
                        self.s.click = false;
                        self.s.wait = None;
                        if !args.is_empty() {
                            parts = args;
                            continue;
                        }
                    }
                }
                ("checkScriptIndex", [n]) => ensure!(
                    self.s.stack.len() == n.parse::<usize>()?,
                    "unexpected script index"
                ),
                ("wait", ["続行禁止" | "一般進入防止" | "noContinue" | "preventContinueRead"]) => {
                    self.s.events.blocked = true
                }
                ("wait", []) => self.s.click = true,
                ("wait", [ms]) => {
                    let ms = self.s.evaluate(h, self.id, dict, ms)?;
                    self.s.wait = Some(h.now_ms().saturating_add(u64::try_from(ms)?));
                }
                ("script_fin" | "script_fin_return_to_main", []) => {
                    if self.s.parallel.in_job() && self.s.stack.is_empty() {
                        self.s.parallel.done = true;
                        break;
                    }
                    if op == "script_fin_return_to_main" {
                        while self.s.stack.len() > 1 {
                            self.s.leave_scope();
                            self.s.at = self.s.stack.pop().unwrap();
                        }
                    }
                    if let Some(loc) = self.s.stack.pop() {
                        self.s.leave_scope();
                        if loc.file != self.s.at.file {
                            self.script = None;
                        }
                        self.s.at = loc;
                    }
                }
                ("srcScriptJump", [index, _, ..]) => {
                    let index = index.parse::<usize>()?;
                    ensure!(index <= self.s.stack.len(), "bad script index");
                    if index < self.s.stack.len() {
                        self.s.at = self.s.stack[index].clone();
                        self.s.stack.truncate(index);
                        self.script = None;
                        self.loading = None;
                    }
                    self.jump("jump", &args[1..], line)?;
                }
                ("jump" | "finaljump" | "script", [_, ..]) => {
                    self.jump(op, args, line)?;
                }
                // The early releases read no second command from a line.
                ("fadeout" | "fadein", [name, next, ..])
                    if next.starts_with(['~', '～']) && self.early() =>
                {
                    return self.dispatch(h, &format!("~{op} {name}"));
                }
                ("fadeout" | "fadein", ["バックログ" | "backlog"]) => self.letter_command(
                    h,
                    if op == "fadein" {
                        "backlogShow"
                    } else {
                        "backlogHide"
                    },
                    &[],
                    false,
                )?,
                ("fadeout" | "fadein", [name] | [name, _])
                    if self.s.channels.contains_key(sound::key(name)) =>
                {
                    let key = sound::key(name);
                    let channel = self.s.channels[key];
                    let ms = args
                        .get(1)
                        .map(|v| v.parse::<u32>())
                        .transpose()?
                        .unwrap_or_default();
                    if op == "fadeout" {
                        self.s.sound.detach(key);
                        self.audio.stop(h, channel, ms as f32)?;
                    } else {
                        self.audio
                            .gain(h, channel, self.s.set_sound_level(key, 1.), ms as f32)?;
                    }
                    if synchronous && ms > 0 {
                        self.s.wait = Some(h.now_ms().saturating_add(ms.into()));
                    }
                }
                (
                    "bgm" | "voice" | "soundEffect" | "bgvoice" | "voiceReplay" | "setAutoVoice"
                    | "autoVoice" | "bgmAutoContinue" | "voicePlayType" | "loopRegion"
                    | "soundChecker",
                    _,
                ) => self.sound(h, op, args, hidden)?,
                (
                    "parentChild" | "textureCreateRect" | "origin" | "blendMode" | "inverse"
                    | "layer" | "layer2" | "tweenEnd" | "finishTweens",
                    _,
                ) => self.object_control(h, op, args)?,
                ("bg" | "cg" | "image" | "empty", _) => {
                    self.picture(h, op, args, hidden, synchronous)?
                }
                _ if script::motion_command(dict, token).is_some() => {
                    self.motion_targets(h, token, args, synchronous)?
                }
                // An explicit game setting applies only to unmatched tokens.
                // A known command with an unsupported signature is still an error.
                _ if self.s.tolerate_unknown
                    && dict.is_some_and(|d| d.resolve(token).is_none())
                    && op == *token =>
                {
                    ensure!(op.len() <= 256, "unexpected command length");
                    self.s.last_unmatched = Some(op.to_owned());
                }
                _ => bail!("unsupported Light.vn command or operands {op}"),
            }
            break;
        }
        Ok(())
    }
    // Only a literal command group on a selected branch may schedule
    // its contents. Run it through the normal budgeted statement loop.
    fn branch_chain(&mut self, body: &str) -> Result<bool> {
        if script::chain(body).is_none() {
            return Ok(false);
        }
        ensure!(body.len() <= 65536, "command chain limit");
        let mut next = body.to_owned();
        if let Some(tail) = &self.s.at.chain {
            ensure!(next.len() + tail.len() + 3 <= 65536, "command chain limit");
            next.push_str(" | ");
            next.push_str(tail);
        }
        self.s.at.chain = Some(next);
        Ok(true)
    }
    fn jump(&mut self, op: &str, args: &[&str], line: &str) -> Result<()> {
        let [target, ..] = args else {
            bail!("jump operands")
        };
        let local = matches!(*target, "現在" | "current");
        let bookmark = !local && op != "script" && !target.to_ascii_lowercase().ends_with(".txt");
        let file = if local || bookmark {
            self.s.at.file.clone()
        } else {
            path(&self.c.scripts, target)?
        };
        let label = if bookmark {
            Some(target.to_string())
        } else {
            args.get(1).map(|s| s.to_string())
        };
        if op == "script" {
            if !self.s.events.allows(&file) {
                return Ok(());
            }
            ensure!(self.s.stack.len() < 128, "script recursion limit");
            self.s.stack.push(self.s.at.clone());
        } else if op == "finaljump" {
            if bookmark {
                self.s.stack.clear();
            }
            self.s.spaces.clear();
            self.s.choices.use_space("");
        }
        self.s.click = false;
        self.s.wait = None;
        self.s.events.blocked = false;
        self.s.wait_video = None;
        self.s.continuation = None;
        self.s.choices.resume();
        if file != self.s.at.file {
            self.script = None;
            self.loading = None;
        }
        let locals = if op == "script" {
            Default::default()
        } else {
            std::mem::take(&mut self.s.at.locals)
        };
        self.s.at = Location {
            pause_through: if bookmark {
                self.s.at.pause_through
            } else {
                None
            },
            entry_mode: match op {
                "script" => EntryMode::Normal,
                _ if bookmark => EntryMode::Branch,
                "finaljump" => EntryMode::Final,
                _ => EntryMode::Replace,
            },
            chain: None,
            params: args
                .iter()
                .skip(if bookmark { 1 } else { 2 })
                .map(|v| {
                    if script::quoted(line, v) {
                        format!(r#""{v}""#)
                    } else {
                        v.to_string()
                    }
                })
                .collect(),
            shadows: if op == "script" {
                Default::default()
            } else {
                std::mem::take(&mut self.s.at.shadows)
            },
            fixed: bookmark && self.s.at.fixed,
            locals,
            repeats: vec![],
            condition: None,
            file,
            label,
            pc: 0,
            disable_macros: bookmark && self.s.at.disable_macros,
        };
        Ok(())
    }
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        if !self.poll_platform(h, input)? {
            return Ok(VmYield::BudgetExhausted);
        }
        if !self.ensure_persistent(h)? {
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(failed) = self.audio.poll(h)?.first() {
            bail!("Light.vn audio {failed:?}")
        }
        self.expire(h)?;
        self.poll_tracks(h)?;
        self.poll_shaders(h)?;
        self.poll_masks(h)?;
        self.poll_sound(h)?;
        self.poll_movies(h)?;
        if self.s.animations.active()
            && self.dict.is_none()
            && self.c.commands.is_some()
            && !self.ready(h)?
        {
            return Ok(VmYield::BudgetExhausted);
        }
        self.poll_animations(h)?;
        self.poll_timeline(h)?;
        self.poll_flow(h)?;
        self.tile_step(h)?;
        self.poll_camera(h)?;
        self.camera_three_d(h)?;
        self.collision_step(h)?;
        self.poll_particles(h)?;
        if !self.poll_table(h)? {
            return Ok(VmYield::BudgetExhausted);
        }
        self.s.pressed = input.buttons_pressed | (input.buttons_down & !self.s.down);
        self.poll_letters(h, input)?;
        if self.s.dialog {
            let bytes =
                h.query_engine(self.id, crysirror_core::service::EngineQuery::DialogEvents)?;
            ensure!(bytes.len() <= 65536, "dialog event size");
            let events: Vec<serde_json::Value> = serde_json::from_slice(&bytes)?;
            let Some(event) = events.iter().find(|e| {
                e["kind"] == "dialog_result"
                    && e["widget"]["owner"] == self.id.0
                    && e["widget"]["id"] == 1
            }) else {
                return Ok(VmYield::WaitForInput);
            };
            if let Some(action) = self.s.yes_action.take()
                && event["value"].as_f64() == Some(1.)
            {
                self.s.events.queue.push_front(action);
            }
            self.s.dialog = false;
            if let Some(action) = self.s.saves.confirm.take()
                && event["value"].as_f64() == Some(1.)
            {
                self.apply_slot(h, action)?;
                return Ok(VmYield::BudgetExhausted);
            }
        } else {
            self.poll_trackbars(h, input)?;
            self.poll_buttons(h, input)?;
        }
        let mut budget = budget;
        if self.s.parallel.active() {
            self.poll_parallel(h, &mut budget)?;
            if self.s.halted {
                return Ok(VmYield::Halted);
            }
            if self.s.dialog {
                return Ok(VmYield::WaitForInput);
            }
            if self.s.parallel.paused() {
                return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
            }
        }
        self.s.events.sample(
            h.now_ms(),
            input.buttons_down,
            self.s.pressed,
            self.s.down & !input.buttons_down,
        )?;
        self.s.down = input.buttons_down;
        while budget > 0 && !self.s.events.queue.is_empty() {
            budget -= 1;
            let action = self.s.events.queue.pop_front().unwrap();
            self.execute(h, &action)?;
            if self.pending.is_some() || self.table.is_some() {
                return Ok(VmYield::BudgetExhausted);
            }
            if self.s.halted {
                return Ok(VmYield::Halted);
            }
            if self.s.dialog {
                return Ok(VmYield::WaitForInput);
            }
        }
        if !self.s.events.queue.is_empty() {
            return Ok(VmYield::BudgetExhausted);
        }
        if self.s.video_waiting() {
            return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
        }
        if self.s.timeline.waiting() {
            return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
        }
        if self.s.choices.waiting() {
            return Ok(self.s.events.wake(VmYield::WaitForInput));
        }
        if let Some(y) = self.s.input(input, h.now_ms()) {
            return Ok(self.s.events.wake(y));
        }
        if let Some(t) = self.s.continuation.take() {
            self.line_text(h, &t, true, false)?;
            if self.s.dialog || self.s.click || self.s.events.blocked || self.s.choices.waiting() {
                return Ok(self.s.events.wake(VmYield::WaitForInput));
            }
        }
        for _ in 0..budget {
            if !self.ready(h)? {
                return Ok(VmYield::BudgetExhausted);
            }
            let code = self.script.clone().unwrap();
            // Count each iteration against the per-step instruction budget.
            // A caller retains its loop cursor while a nested script waits.
            let expanded;
            let chain = self.s.at.chain.take();
            let line = if let Some(chain) = &chain {
                chain.as_str()
            } else if let Some(repeat) = self.s.at.repeats.last_mut() {
                expanded = repeat.command.replace("{}", &repeat.index.to_string());
                if repeat.index == repeat.end {
                    self.s.at.repeats.pop();
                } else {
                    repeat.index += 1;
                }
                &expanded
            } else if let Some(line) = code.line(self.s.at.pc) {
                self.s.at.pc += 1;
                line
            } else {
                if let Some(caller) = self.s.stack.pop() {
                    self.s.leave_scope();
                    if caller.file != self.s.at.file {
                        self.script = None;
                    }
                    self.s.at = caller;
                    continue;
                }
                if self.s.parallel.active() {
                    return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
                }
                self.s.halted = true;
                return Ok(VmYield::Halted);
            };
            let branch = chain.as_ref().and(self.s.at.condition);
            let position = self.s.at.pc;
            if std::mem::take(&mut self.s.text_run) && self.bare_text(line) {
                self.execute(h, &format!("-\"{line}"))?;
            } else {
                self.execute(h, line)?;
            }
            if self.s.at.pc == position && self.s.at.condition.is_none() {
                self.s.at.condition = branch;
            }
            if self.s.timeline.waiting() {
                return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
            }
            if self.s.video_waiting() {
                return Ok(VmYield::WaitUntil(h.now_ms().saturating_add(16)));
            }
            if self.pending.is_some() || self.table.is_some() {
                return Ok(VmYield::BudgetExhausted);
            }
            if self.s.dialog || self.s.click || self.s.events.blocked || self.s.choices.waiting() {
                return Ok(self.s.events.wake(VmYield::WaitForInput));
            }
            if let Some(t) = self.s.wait {
                return Ok(self.s.events.wake(VmYield::WaitUntil(t)));
            }
            if self.s.halted {
                return Ok(VmYield::Halted);
            }
        }
        Ok(VmYield::BudgetExhausted)
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "lightvn"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn diagnostics(&self) -> Vec<u8> {
        json!({
            "script": self.s.at.file,
            "line": self.s.at.pc,
            "call_depth": self.s.stack.len(),
            "waiting_for_input": self.s.click,
            "deadline": self.s.wait,
            "layers": self.s.pictures.len(),
            "movies": self.s.videos.len(),
            "pending": self.preparation_pending(),
            "last_breakpoint":self.s.last_breakpoint,
            "unmatched_command": self.s.last_unmatched,
        })
        .to_string()
        .into_bytes()
    }
    fn presentation_pending(&self) -> bool {
        !self.s.dialog
            && !self.s.click
            && !self.s.events.blocked
            && !self.s.choices.waiting()
            && (self.s.render_held
                || (self.s.display.freeze_read
                    && (self.pending.is_some() || self.loading.is_some() || self.table.is_some())))
    }
    fn preparation_pending(&self) -> bool {
        // A detached capture needs a frame from the presenter. Blocking
        // the startup loop here would prevent the first frame from arriving.
        if matches!(
            &self.pending,
            Some(platform::Pending::Slots(
                save::Pending::Capture(..) | save::Pending::Screenshot(..)
            ))
        ) {
            return false;
        }
        self.pending.is_some()
            || self.table.is_some()
            || !self.s.halted
                && !self.s.dialog
                && !self.s.choices.waiting()
                && !self.s.click
                && self.s.wait.is_none()
                && self.script.is_none()
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        let mut result = self.tick(h, input, budget);
        if self.s.videos.values().any(video::Video::active)
            || self.s.parallel.active()
            || self.s.letters.animated()
            || self.s.animations.active()
            || self.s.particles.active()
            || self.s.shaders.active()
            || self.s.flow.active()
            || self.s.camera.active()
            || self.s.timeline.active()
            || self.s.display.active()
            || self.s.tracks.active()
            || self.s.sound.checking()
        {
            // A pending checker or continuously changing script value must
            // still receive owner ticks while a page is waiting for input.
            let next = h.now_ms().saturating_add(16);
            if let Ok(wait) = &mut result {
                match wait {
                    VmYield::WaitForInput => *wait = VmYield::WaitUntil(next),
                    VmYield::WaitUntil(t) => *t = (*t).min(next),
                    _ => {}
                }
            }
        }
        if result.is_err() || matches!(result, Ok(VmYield::Halted)) {
            self.audio.shutdown(h)?;
        }
        result.map_err(|e| {
            crysirror_core::Error::Io(format!("{}:{}: {e:#}", self.s.at.file, self.s.at.pc))
        })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        if self.pending.is_some() || self.table.is_some() || self.s.saves.confirm.is_some() {
            return Err(crysirror_core::Error::Invalid("pending Light.vn resource"));
        }
        serde_json::to_vec(&(&self.c, &self.s)).map_err(|_| crysirror_core::Error::CorruptSnapshot)
    }
    fn restore(&mut self, bytes: &[u8]) -> crysirror_core::Result<()> {
        let (config, mut s): (Config, State) =
            serde_json::from_slice(bytes).map_err(|_| crysirror_core::Error::CorruptSnapshot)?;
        if config != self.c
            || s.macros.restore().is_err()
            || !s.choices.valid()
            || !s.events.valid()
            || s.spaces.len() > 64
            || s.spaces.iter().any(|v| v.0.len() > 256)
            || s.stack.len() > 128
            || s.videos.len() > 16
            || s.videos
                .iter()
                .any(|(&id, v)| !v.valid(id) || !s.pictures.values().any(|p| p.id == id))
            || s.display.canvas != self.c.canvas
            || !s.parallel.valid(&self.c.scripts)
            || !s.saves.valid()
            || !s.effects.valid()
            || !s.animations.valid(&s.particles)
            || s.tiles.validate().is_err()
            || !s.particles.valid(&s.pictures)
            || !s.camera.valid()
            || s.last_unmatched.as_ref().is_some_and(|v| v.len() > 256)
            || s.flow.validate().is_err()
            || s.three_d.validate().is_err()
            || s.shaders.validate().is_err()
            || s.collision.validate().is_err()
            || !s.timeline.valid()
            || !s.tracks.valid()
            || !s.trackbars.valid(&s.pictures)
            || !s.sound.valid()
            || s.channels.len() > 256
            || s.channels
                .iter()
                .any(|(key, &ch)| key.len() > 256 || ch >= 256)
            || s.channels
                .values()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != s.channels.len()
            || !s.letters.valid(&s.pictures)
            || s.textures.len() > 256
            || s.pictures.len() > 1024
            || s.parents.len() > s.pictures.len()
            || s.parents.iter().any(|(c, p)| {
                c == p
                    || !s.pictures.values().any(|v| v.id == *c)
                    || !s.pictures.values().any(|v| v.id == *p)
            })
            || s.destroy_at.len() > s.pictures.len()
            || s.destroy_at
                .keys()
                .any(|id| !s.pictures.values().any(|p| p.id == *id))
            || s.pictures.values().any(|p| !(10..1034).contains(&p.id))
            || s.pictures
                .values()
                .map(|p| p.id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != s.pictures.len()
            || s.vars.len() > 4096
            || s.collect_heap(true).is_err()
            || s.stack.iter().chain([&s.at]).any(|p| {
                p.locals.len() > 4096
                    || p.params.len() > 64
                    || p.chain.as_ref().is_some_and(|v| v.len() > 65536)
                    || p.shadows.len() > 64
                    || p.repeats.len() > 16
                    || p.repeats.iter().any(|r| {
                        r.index > r.end
                            || i64::from(r.end) - i64::from(r.index) >= 65536
                            || r.command.len() > 4096
                    })
                    || (!p.file.starts_with(&format!("{}/", self.c.scripts))
                        && !p.file.starts_with("Plugins/"))
                    || VfsPath::new(Mount::Asset, &p.file).is_err()
            })
        {
            return Err(crysirror_core::Error::SnapshotMismatch(
                "Light.vn project or state",
            ));
        }
        if let Some(job) = self.loading.take() {
            job.cancel();
        }
        self.pending = None;
        self.table = None;
        self.audio = PreparedAudioChannels::from_replacement(self.id, s.channels.values().copied());
        self.script = None;
        s.display.fonts = std::mem::take(&mut self.s.display.fonts);
        self.s = s;
        Ok(())
    }
}
