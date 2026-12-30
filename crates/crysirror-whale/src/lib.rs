// SPDX-License-Identifier: MPL-2.0
//! Whale line-scenario adapter.
#![forbid(unsafe_code)]
mod script;
pub use script::recognizes;

#[derive(serde::Deserialize, Clone)]
pub struct Config {
    /// Startup script under the asset root or a client-scoped DAT mount.
    pub entry: String,
    /// Logical coordinates for the scene and input.
    pub canvas: [u32; 2],
    /// Number of client-scoped DAT mounts, zero for loose scripts.
    #[serde(default)]
    pub volumes: usize,
}
mod bridge;
mod expr;
mod flow;
mod message;
mod save;
mod sound;
mod stage;
mod system;
use serde::{Deserialize, Serialize};
use stage::Sprite;
mod ui;
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, MediaPhase,
        MediaRequest, PcmBus, PreparedAudioChannels, buttons,
    },
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use flow::Flow;
use script::{Op, Script};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use ui::Layout;

pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("whale", Arc::new(Factory))
}
struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Whale requires native scripts");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        VfsPath::new(Mount::Asset, &config.entry)?;
        ensure!(
            config.volumes <= 64 && config.canvas.iter().all(|v| (240..=8192).contains(v)),
            "invalid Whale config"
        );
        Ok(Box::new(Player {
            id,
            state: State {
                entry: config.entry.clone(),
                layout: Layout {
                    width: config.canvas[0] as i32,
                    height: config.canvas[1] as i32,
                    ..Default::default()
                },
                ..Default::default()
            },
            pool: TaskPool::new("whale", 1, 2)?,
            config,
            last_host_tick: None,
            replacement: None,
            seek: None,
            job: None,
            script: None,
            guest: Default::default(),
            checkpoint: None,
            ops: vec![],
            audio: PreparedAudioChannels::new(id),
        }))
    }
}
#[derive(Serialize, Deserialize, Default)]
enum Wait {
    #[default]
    Boot,
    Run,
    Click,
    Message,
    Button(Option<String>),
    Select(usize, usize),
    Sleep(u64),
    Movie(String),
    End,
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    entry: String,
    checksum: u32,
    flow: Flow,
    wait: Wait,
    layout: Layout,
    line: usize,
    steps: u64,
    messages: u64,
    choices: u64,
    sprites: BTreeMap<u32, Sprite>,
    menu: stage::Menu,
    page: Option<script::Message>,
    log: std::collections::VecDeque<String>,
    clock: u64,
    auto_at: u64,
    reveal: Option<message::Reveal>,
    settings: BTreeMap<String, i32>,
    playing: BTreeMap<u32, sound::Voice>,
    gains: BTreeMap<u32, u8>,
    sounds: BTreeMap<u32, String>,
    #[serde(default)]
    files: Vec<String>,
    text: BTreeMap<i32, Vec<String>>,
}
struct Player {
    id: ClientId,
    config: Config,
    pool: TaskPool,
    script: Option<Arc<Script>>,
    job: Option<Task<Loaded>>,
    state: State,
    ops: Vec<Value>,
    audio: PreparedAudioChannels,
    replacement: Option<sound::Pending>,
    last_host_tick: Option<u64>,
    seek: Option<u64>,
    guest: bridge::Bridge,
    checkpoint: Option<Vec<u8>>,
}
enum Loaded {
    Script(String, Script, usize),
    Guest(bool, String),
    Saved(Box<State>, Script),
    Variable(String, String),
    Files(Vec<String>),
    Text(i32, Vec<String>),
    Written,
}
impl Player {
    fn flush(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if !self.ops.is_empty() {
            h.submit_engine(
                self.id,
                1,
                &serde_json::to_vec(&json!({"layers":self.ops}))?,
            )?;
            self.ops.clear();
        }
        Ok(())
    }
    fn path(&self, h: &mut dyn HostServices, name: &str) -> Result<VfsPath> {
        let loose = VfsPath::new(Mount::Asset, &name.replace('\\', "/"))?;
        let store = h.storage(self.id)?;
        if store.exists(&loose) {
            return Ok(loose);
        }
        for i in (0..self.config.volumes).rev() {
            let p = VfsPath::new(Mount::Asset, &format!("__whale/{i}/{}", loose.relative()))?;
            if store.exists(&p) {
                return Ok(p);
            }
        }
        bail!("missing Whale asset {name}")
    }
    fn command(&mut self, h: &mut dyn HostServices, cmd: &str, a: &[String]) -> Result<()> {
        let arg = |i: usize| {
            a.get(i)
                .map(String::as_str)
                .with_context(|| format!("{cmd} missing argument {}", i + 1))
        };
        let num = |i: usize| -> Result<i32> { Ok(arg(i)?.parse()?) };
        let xy = |i| -> Result<[i32; 2]> {
            let pair = [num(i)?, num(i + 1)?];
            ensure!(
                pair.iter().all(|v| (-32768..=32767).contains(v)),
                "position out of range"
            );
            Ok(pair)
        };
        match cmd {
            "end" => self.state.wait = Wait::End,
            "sleep" => {
                self.state.wait = Wait::Sleep(h.now_ms().saturating_add(u64::try_from(num(0)?)?))
            }

            "clearmess" | "clearmess2" => {
                self.state.page = None;
                self.state.layout.clear(&mut self.ops)
            }
            "setmesscreate" => {
                ensure!(a.len() == 4, "setMessCreate x,y,width,height");
                let size = xy(2)?;
                ensure!(size.iter().all(|n| *n > 0), "message panel size");
                self.state.layout.origin = Some(xy(0)?);
                self.state.layout.window = Some(size);
                self.state.redraw_page(&mut self.ops);
            }
            "setmessxy" => self.state.layout.origin = Some(xy(0)?),
            "setmesswh" => {
                let size = xy(0)?;
                ensure!(size.iter().all(|v| *v > 0), "invalid message size");
                self.state.layout.window = Some(size);
            }
            "draw" | "fresh" if a.is_empty() => self.flush(h)?,
            "sd" | "sd_play" | "sd_stop" | "sd_volume" | "sd_volume2" | "sd_pause" => {
                self.sound(h, cmd, a)?
            }
            "movie" if a.len() == 1 => {
                let asset = self.path(h, arg(0)?)?.relative().to_owned();
                let texture = h.media_request(
                    self.id,
                    MediaRequest::Play {
                        id: 1,
                        asset,
                        looping: false,
                        audio: true,
                        gain: 1.,
                    },
                )?;
                self.state.wait = Wait::Movie(texture.relative().to_owned());
            }
            _ => bail!("unsupported Whale command {cmd} ({} arguments)", a.len()),
        }
        Ok(())
    }
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        let audio_pending = (0..128).any(|ch| self.audio.is_pending(ch));
        if let Some(failure) = self.audio.poll(h)?.first() {
            bail!("Whale audio: {failure:?}")
        }
        if audio_pending && input.buttons_pressed == 0 && self.job.is_none() && self.seek.is_none()
        {
            return Ok(VmYield::BudgetExhausted);
        }
        if self.replacement.is_some() {
            self.poll_restore(h)?;
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(ticket) = self.seek {
            use crysirror_core::service::AudioPreparePhase;
            let info = h.audio_seek_preparation(self.id, ticket)?;
            if matches!(info.phase, AudioPreparePhase::Pending) {
                return Ok(VmYield::BudgetExhausted);
            }
            h.release_audio_seek(self.id, ticket)?;
            self.seek = None;
            ensure!(
                matches!(info.phase, AudioPreparePhase::Ready),
                "Whale seek failed: {:?}",
                info.error
            );
            return Ok(VmYield::BudgetExhausted);
        }
        let advance =
            input.buttons_pressed & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0;
        if let Some(task) = &mut self.job {
            // Suspend the local animation clock at a blocking script I/O instruction.
            self.last_host_tick = None;
            if let Some(item) = task.try_take()? {
                self.job = None;
                match item {
                    Loaded::Script(entry, s, n) => {
                        if n == 0 {
                            self.state.validate(&s, &self.config)?;
                        } else {
                            let pc = s.lines.partition_point(|l| l.number < n);
                            ensure!(pc < s.lines.len(), "fileJump line {n} outside {entry}");
                            self.state.flow.change_script(pc);
                            self.state.entry = entry;
                            self.state.checksum = s.checksum;
                            self.state.wait = Wait::Run;
                        }
                        self.script = Some(Arc::new(s));
                    }
                    Loaded::Guest(lua, src) => {
                        self.guest
                            .scoped(&mut self.state.flow, self.config.canvas, |vm| {
                                vm.run(lua, &src)
                            })?
                    }
                    Loaded::Variable(key, v) => self.state.flow.assign(&key, v)?,
                    Loaded::Files(names) => self.state.files = names,
                    Loaded::Text(id, lines) => self.state.replace_text(id, lines)?,
                    Loaded::Saved(state, script) => self.start_restore(h, state, script)?,
                    Loaded::Written => {}
                }
            }
            return Ok(VmYield::BudgetExhausted);
        }
        if self.script.is_none() {
            let line = if matches!(self.state.wait, Wait::Boot) {
                1
            } else {
                0
            };
            self.load_script(h, self.state.entry.clone(), line)?;
            return Ok(VmYield::BudgetExhausted);
        }
        // Logical time is serialized; loading a slot never charges time spent outside its scene.
        let now = h.now_ms();
        if let Some(previous) = self.last_host_tick.replace(now) {
            self.state.clock = self
                .state
                .clock
                .saturating_add(now.saturating_sub(previous));
        }
        self.animate(self.state.clock);
        match &mut self.state.wait {
            Wait::Message => {
                if self
                    .state
                    .revealing(self.state.clock, advance, &mut self.ops)
                    || !advance && !self.state.mode(self.state.clock)
                {
                    return Ok(VmYield::WaitForInput);
                }
                self.state.flow.after_message()?;
            }
            Wait::Button(out) => {
                let Some(id) = self.state.menu.handle(input) else {
                    return Ok(VmYield::WaitForInput);
                };
                if let Some(key) = out {
                    self.state.flow.assign(key, id.to_string())?
                }
            }
            Wait::Click if !advance => return Ok(VmYield::WaitForInput),
            Wait::Select(pc, focus) => {
                let s = self.script.as_ref().context("missing script")?;
                let Op::Select(items) = &s.lines[*pc].op else {
                    bail!("invalid choice position")
                };
                let old = *focus;
                if let Some(i) = self.state.layout.choose(items.len(), focus, input) {
                    self.state.page = None;
                    self.state.flow.jump(s.target(&items[i].label)?);
                    self.state.layout.clear(&mut self.ops);
                    self.state.choices += 1;
                } else {
                    if old != *focus {
                        self.state.layout.choices(items, *focus, &mut self.ops);
                    }
                    return Ok(VmYield::WaitForInput);
                }
            }
            Wait::Movie(texture) => {
                let info = h.media_info(self.id, 1)?;
                if !advance && matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing) {
                    if info.published_frames > 0 {
                        self.ops.push(ui::layer(
                            20000,
                            [0, 0, self.state.layout.width, self.state.layout.height],
                            json!({"kind":"image","asset":texture}),
                        ));
                    }
                    return Ok(VmYield::BudgetExhausted);
                }
                self.ops.push(json!({"op":"remove","id":20000}));
                self.flush(h)?;
                h.media_request(self.id, MediaRequest::Remove { id: 1 })?;
                self.state.wait = Wait::Run;
                ensure!(info.phase != MediaPhase::Failed, "Whale movie failed");
            }
            Wait::Sleep(t) if h.now_ms() < *t => return Ok(VmYield::WaitUntil(*t)),
            Wait::End => return Ok(VmYield::Halted),
            _ => {}
        }
        self.state.wait = Wait::Run;
        let s = self.script.clone().context("missing script")?;
        for _ in 0..budget.min(4096) {
            let pc = self.state.flow.pc;
            let Some(line) = s.lines.get(pc) else {
                ensure!(self.state.flow.depth() == 0, "unexpected EOF in subroutine");
                self.state.wait = Wait::End;
                break;
            };
            self.state.line = line.number;
            self.state.flow.pc += 1;
            self.state.steps += 1;
            match &line.op {
                Op::Select(items) => {
                    self.state.layout.choices(items, 0, &mut self.ops);
                    self.state.wait = Wait::Select(pc, 0);
                }
                Op::Message(msg) => {
                    if self.state.flow.before_message()? {
                        continue;
                    }
                    self.state.show(msg, self.state.clock, &mut self.ops);
                    self.state.messages += 1;
                    self.state.wait = Wait::Message;
                }
                Op::Command(cmd, args) => {
                    if !self.state.flow.execute(&s, cmd, args)? {
                        match cmd.as_str() {
                            "setbtn" | "setbtnrect" | "erasebtn" | "clearbtn" | "getbtn"
                            | "setbtnnow" | "getbtnnow" | "eventwait" => self.button(cmd, args)?,
                            "sp" => self.sprite(h, cmd, args)?,
                            _ if cmd.starts_with("sp_") => self.sprite(h, cmd, args)?,
                            _ if self.state.message_command(cmd, args, &mut self.ops)? => {}
                            _ if self.mixer(h, cmd, args)? => {}
                            _ if self.system(h, cmd, args, input)? => {}
                            _ => {
                                let resolved = self.state.flow.resolve(args)?;
                                self.command(h, cmd, &resolved)?;
                            }
                        }
                    }
                }
            }
            if self.seek.is_some() || self.job.is_some() || !matches!(self.state.wait, Wait::Run) {
                break;
            }
        }
        Ok(match self.state.wait {
            Wait::Select(..) | Wait::Click | Wait::Message | Wait::Button(_) => {
                VmYield::WaitForInput
            }
            Wait::Sleep(t) => VmYield::WaitUntil(t),
            Wait::End => {
                self.audio.shutdown(h)?;
                VmYield::Halted
            }
            _ => VmYield::BudgetExhausted,
        })
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "whale"
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.script.is_none()
            || self.job.is_some()
            || self.replacement.is_some()
            || self.seek.is_some()
            || (0..128).any(|i| self.audio.is_pending(i))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .and_then(|y| {
                self.flush(h)?;
                if matches!(y, VmYield::WaitForInput | VmYield::WaitUntil(_))
                    && (self.state.sprites.values().any(Sprite::moving)
                        || matches!(self.state.wait, Wait::Message)
                            && (self.state.automatic() || self.state.reveal.is_some()))
                {
                    return Ok(VmYield::BudgetExhausted);
                }
                Ok(y)
            })
            .map_err(|e| {
                if let Some(t) = self.seek.take() {
                    let _ = h.release_audio_seek(self.id, t);
                }
                let _ = self.audio.shutdown(h);
                if matches!(self.state.wait, Wait::Movie(_)) {
                    let _ = h.media_request(self.id, MediaRequest::Remove { id: 1 });
                }
                Error::Io(format!(
                    "Whale {} line {}: {e:#}",
                    self.state.entry, self.state.line
                ))
            })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        self.encode()
            .map_err(|e| Error::Io(format!("Whale save: {e:#}")))
    }
    fn restore(&mut self, bytes: &[u8]) -> crysirror_core::Result<()> {
        self.restore_state(bytes)
            .map_err(|e| Error::Io(format!("Whale restore: {e:#}")))
    }
    fn diagnostics(&self) -> Vec<u8> {
        json!({"entry":self.state.entry,"line":self.state.line,"steps":self.state.steps,"depth":self.state.flow.depth(),"messages":self.state.messages,"choices":self.state.choices,"sprites":self.state.sprites.len(),"animating":self.state.sprites.values().filter(|s|s.moving()).count(),"button":self.state.menu.focus,"script_pending":self.job.is_some()}).to_string().into_bytes()
    }
}

#[cfg(test)]
mod tests;
