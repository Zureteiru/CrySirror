// SPDX-License-Identifier: MPL-2.0
//! Bruns A3 statement interpreter and Userfunc adapter.
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    Error,
    path::{Mount, VfsPath},
    service::{HostServices, InputFrame, buttons},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Task, TaskPool};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
mod a3;
pub use a3::entry_available;
mod capture;
mod desktop;
mod gl;
mod planes;
mod profile;
mod sound;
mod userfunc;
mod visual;
mod vm;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    /// Client-relative directory containing brunsNNNN.bso scene files.
    pub directory: String,
    /// Initial program number.
    pub scene: i32,
    /// Initial a3:define-set number.
    pub set: i32,
    /// Logical screen dimensions from the application's window configuration.
    pub canvas: [u32; 2],
    #[serde(default)]
    settings: a3::Settings,
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Bruns requires a native A3 scene");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            config.canvas.iter().all(|n| (64..=8192).contains(n))
                && config.scene >= 0
                && config.set >= 0,
            "invalid Bruns configuration"
        );
        VfsPath::new(Mount::Asset, &config.directory)?;
        Ok(Box::new(Player::new(id, config)))
    }
}
pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("bruns", Arc::new(Factory))
}

struct Player {
    desktop: desktop::Desktop,
    capture: Option<capture::Capture>,
    stream_load: Option<Task<(i32, i32, gl::Stream)>>,
    movie_check: Option<Task<Option<visual::Command>>>,
    id: ClientId,
    state: vm::State,
    scene: Option<(i32, a3::Program)>,
    pool: Option<TaskPool>,
    pending: Option<Task<(a3::Program, Option<profile::SaveData>)>>,
    profile_loaded: bool,
    writing: Option<Box<dyn crysirror_core::service::StorageWrite>>,
    clock: Option<Box<dyn crysirror_core::service::CivilTimeQuery>>,
    audio: crysirror_core::service::PreparedAudioChannels,
    preparing: Option<u32>,
    reset_audio: bool,
}
// Native classes 40 and 41 return packed key and pointer records
// (0x56a40, 0x56a70). Wheel units are 120 per notch before division by ten.
fn packed_event(mask: i32, edge: u64, released: u64, moved: bool) -> Option<i32> {
    if mask & 0x2000 != 0 {
        for (bits, kind) in [(edge, 1), (released, 0)] {
            if bits != 0
                && let Some(key) = (8..=0x7b)
                    .find(|&vk| buttons::windows_virtual_key(vk).is_some_and(|b| bits & b != 0))
            {
                return Some(0x10000 + (key as i32) * 4 + kind);
            }
        }
    }
    if mask & 0x4000 != 0 {
        for (bits, kind) in [(edge, 2), (released, 1)] {
            for (button, which) in [(buttons::MOUSE_LEFT, 1), (buttons::MOUSE_RIGHT, 2)] {
                if bits & button != 0 {
                    return Some((0x264 << 8) + (which << 4) + kind);
                }
            }
        }
        let wheel = if edge & buttons::WHEEL_UP != 0 {
            12
        } else if edge & buttons::WHEEL_DOWN != 0 {
            -12
        } else {
            0
        };
        if wheel != 0 {
            return Some(((0x264 + wheel) << 8) + 8);
        }
        if moved {
            return Some((0x264 << 8) + 4);
        }
    }
    None
}

impl Player {
    fn new(id: ClientId, config: Config) -> Self {
        let mut state = vm::State::new(config);
        state.profile.system = matches!(state.config.scene, 9000 | 9010);
        Self {
            desktop: Default::default(),
            capture: None,
            stream_load: None,
            id,
            state,
            movie_check: None,
            scene: None,
            pool: None,
            pending: None,
            profile_loaded: false,
            writing: None,
            clock: None,
            audio: crysirror_core::service::PreparedAudioChannels::new(id),
            preparing: None,
            reset_audio: false,
        }
    }
    fn ready(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let n = self.state.frame.scene;
        if self.scene.as_ref().is_some_and(|v| v.0 == n) {
            return Ok(true);
        }
        self.scene = None;
        if let Some(task) = &mut self.pending {
            let Some((program, profile)) = task.poll_owner()? else {
                return Ok(false);
            };
            if let Some(data) = profile {
                data.install(&mut self.state)?;
            }
            self.profile_loaded = true;
            self.scene = Some((n, program));
            self.pending = None;
            return Ok(true);
        }
        let fs = h.storage(self.id)?;
        let path = VfsPath::new(
            Mount::Asset,
            &format!("{}/bruns{n:04}.bso", self.state.config.directory),
        )?;
        if self.pool.is_none() {
            self.pool = Some(TaskPool::new("bruns-scene", 1, 2)?);
        }
        let load = (!self.profile_loaded).then(|| self.state.config.clone());
        self.pending = Some(self.pool.as_ref().unwrap().spawn(move |cancel| {
            let reader = fs.open_asset(&path)?;
            let bytes =
                crysirror_resource::io::read_all_checked(reader.as_ref(), a3::MAX_SOURCE, &|| {
                    cancel.check()
                })?;
            let program = a3::parse(&bytes)?;
            let profile = if let Some(config) = load {
                profile::SaveData::load(fs.as_ref(), &config, &|| cancel.check())?
            } else {
                None
            };
            Ok((program, profile))
        })?);
        Ok(false)
    }
    fn message(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let [w, height] = self.state.config.canvas;
        let cfg = &self.state.config;
        let window = cfg.settings.message.as_ref();
        let svc = &mut self.state.services;
        let show = !svc.hidden && !svc.erased && !self.state.message.is_empty();
        let mut layers = vec![];
        let [x, y, bw, bh] = window.map(|m| m.rect).unwrap_or([
            0,
            (height * 2 / 3) as i32,
            w as i32,
            (height / 3) as i32,
        ]);
        let [x, y] = svc.window.unwrap_or([x, y]);
        if show {
            let margin = w as i32 / 32;
            let size = window.map_or((height as i32 / 26).max(8), |m| m.font);
            let [dx, dy, tw, th] = window
                .map_or([margin, size / 2, bw - margin * 2, bh - size / 2], |m| {
                    m.text
                });
            let paint = window.and_then(|m| m.background.as_ref()).map_or_else(
                || json!({"kind":"solid","color":[0,0,0,200]}),
                |asset| json!({"kind":"image","asset":asset}),
            );
            layers.push(json!({"op":"put","layer":{"id":1,"order":[100,1],"rect":[x,y,bw,bh],"paint":paint}}));
            layers.push(json!({"op":"put","layer":{"id":2,"order":[101,2],"rect":[x.saturating_add(dx),y.saturating_add(dy),tw,th],
                "paint":{"kind":"text","text":self.state.message,"size":size,"font":"default","color":[255,255,255,255]}}}));
        } else if svc.message_live {
            layers.extend([json!({"op":"remove","id":2}), json!({"op":"remove","id":1})]);
            svc.cascade = None;
        }
        svc.planes.controls(
            h,
            self.id,
            cfg,
            show.then_some(([x, y], svc.cascade)),
            svc.keywait,
            &mut layers,
        )?;
        visual::send(h, self.id, layers)?;
        svc.message_live = show;
        Ok(())
    }
    fn text_input(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        edge: u64,
    ) -> Result<Option<VmYield>> {
        let svc = &mut self.state.services;
        let confirm = edge & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0;
        if svc.erased {
            if confirm || edge & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0 {
                svc.erased = false;
                self.message(h)?;
            }
            return Ok(Some(VmYield::WaitForInput));
        }
        let action = svc
            .planes
            .control_hit(input)
            .and_then(|k| self.state.config.settings.message.as_ref()?.controls.get(k))
            .map(|c| c.event.as_str());
        if edge & buttons::MOUSE_LEFT != 0
            && let Some(action) = action
        {
            let previous_auto = svc.auto;
            let previous_menu = svc.cascade;
            svc.skip = false;
            svc.auto = false;
            svc.cascade = None;
            let scene = match action {
                "qsave" => Some(9014),
                "qload" => Some(9015),
                "save" => Some(9006),
                "load" => Some(9002),
                "config" => Some(9003),
                "backlog" => Some(9004),
                "quit" => Some(9001),
                "flowmode" if !self.state.profile.has_routes() => None,
                "flowmode" => Some(9017),
                "restart" => {
                    return self
                        .return_to_title(h)
                        .map(|_| Some(VmYield::BudgetExhausted));
                }
                "skipmsg" => {
                    svc.skip = true;
                    None
                }
                "automsg" => {
                    svc.auto = !previous_auto;
                    svc.advance_at = h.now_ms().saturating_add(3000);
                    None
                }
                "erasewin" => {
                    svc.erased = true;
                    None
                }
                name if name.starts_with("*cascade*") => {
                    let group = name[9..].parse()?;
                    svc.cascade = (previous_menu != Some(group)).then_some(group);
                    None
                }
                _ => bail!("unsupported Bruns message action {action}"),
            };
            self.message(h)?;
            if let Some(scene) = scene {
                self.enter_menu(scene)?;
            }
            return Ok(Some(VmYield::BudgetExhausted));
        }
        if svc.cascade.is_some() && edge != 0 {
            svc.cascade = None;
            self.message(h)?;
            return Ok(Some(VmYield::WaitForInput));
        }
        if matches!(self.state.config.scene, 9000 | 9010)
            && !self.state.profile.system
            && edge & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0
        {
            svc.auto = false;
            svc.skip = false;
            self.enter_menu(9005)?;
            return Ok(Some(VmYield::BudgetExhausted));
        }
        if confirm {
            svc.skip = false;
            svc.auto = false;
        }
        if !svc.skip && !confirm {
            if !svc.auto {
                return Ok(Some(VmYield::WaitForInput));
            }
            if h.now_ms() < svc.advance_at {
                return Ok(Some(VmYield::WaitUntil(svc.advance_at)));
            }
        }
        self.state.waiting = false;
        Ok(None)
    }
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        if let Some(task) = &mut self.writing {
            use crysirror_core::service::StorageWriteState;
            match task.poll()? {
                StorageWriteState::Pending => return Ok(VmYield::BudgetExhausted),
                StorageWriteState::Failed(reason) => bail!("Bruns profile write: {reason}"),
                StorageWriteState::Ready => self.writing = None,
            }
        }
        if self.reset_audio {
            self.audio.shutdown(h)?;
            self.preparing = None;
            self.reset_audio = false;
        }
        if let Some(channel) = self.preparing {
            if let Some(err) = self.audio.poll(h)?.first() {
                bail!("Bruns audio preparation: {err:?}");
            }
            if self.audio.is_pending(channel) {
                return Ok(VmYield::BudgetExhausted);
            }
            self.preparing = None;
        }
        if self.state.halted {
            return Ok(VmYield::Halted);
        }
        let edge = input.buttons_pressed | (input.buttons_down & !self.state.down);
        let released = self.state.down & !input.buttons_down;
        self.state.down = input.buttons_down;
        let pointer = [input.pointer_x, input.pointer_y];
        let moved = self
            .state
            .services
            .pointer
            .replace(pointer)
            .is_some_and(|p| p != pointer);
        if let Some(task) = &mut self.stream_load {
            let Some((owner, key, stream)) = task.poll_owner()? else {
                return Ok(VmYield::BudgetExhausted);
            };
            self.stream_load = None;
            self.state
                .services
                .gl
                .attach(h, self.id, owner, key, stream)?;
            self.state.reflag = 0;
        }
        if let Some(task) = &mut self.movie_check {
            let Some(outcome) = task.poll_owner()? else {
                return Ok(VmYield::BudgetExhausted);
            };
            self.movie_check = None;
            if let Some(movie) = outcome {
                if let Some(yielded) =
                    self.state
                        .visual
                        .submit(h, self.id, movie, self.state.config.canvas)?
                {
                    return Ok(yielded);
                }
            } else {
                self.state.reflag = -1;
            }
        }
        if self.poll_capture(h)? {
            return Ok(VmYield::BudgetExhausted);
        }
        if self.desktop.blocking() && self.poll_desktop(h, edge)? {
            return Ok(VmYield::BudgetExhausted);
        }
        self.state
            .services
            .planes
            .animate(h, self.id, &self.state.config, input)?;
        if self.state.services.gl.poll(h, self.id, edge)?
            || self.state.services.planes.poll(h, self.id, edge)?
        {
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(yielded) = self.state.visual.poll(
            h,
            self.id,
            input,
            edge,
            self.state.config.canvas,
            &mut self.state.reflag,
        )? {
            return Ok(yielded);
        }
        if self.state.services.clock {
            use crysirror_core::service::CivilTimeState;
            if self.clock.is_none() {
                self.clock = Some(h.begin_civil_time(self.id)?);
            }
            match self.clock.as_mut().unwrap().poll()? {
                CivilTimeState::Pending => return Ok(VmYield::BudgetExhausted),
                CivilTimeState::Failed(msg) => bail!("Bruns civil time: {msg}"),
                CivilTimeState::Ready(t) => {
                    ensure!(t.client == self.id, "clock client mismatch");
                    self.state.reflag = self.state.services.finish_clock(t)?;
                }
            }
            self.clock = None;
            self.state.services.clock = false;
        }
        if let Some((mask, until)) = self.state.services.wait {
            // 0x4f036 short-circuits both button masks on active user skip.
            let event = if mask & 3 != 0 && self.state.services.skip && !self.state.profile.system {
                16
            } else if let Some(value) =
                self.state
                    .services
                    .planes
                    .event(mask, input, edge, h.now_ms())
            {
                value
            } else if mask & 0x800 != 0 && !h.audio_playing(self.id, 1)? {
                // 0x4f5a0 and 0x4f5f0 poll UMUT effect slots 1 and 0.
                26
            } else if mask & 0x400 != 0 && !h.audio_playing(self.id, 0)? {
                25
            } else if mask & 1 != 0
                && edge & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0
            {
                16
            } else if mask & 2 != 0 && edge & buttons::MOUSE_RIGHT != 0 {
                18
            } else {
                packed_event(mask, edge, released, moved).unwrap_or(0)
            };
            if event == 0 && until.is_none_or(|t| h.now_ms() < t) {
                return Ok(if mask & 0x8d00 != 0 || mask != 0 && until.is_some() {
                    VmYield::BudgetExhausted
                } else {
                    until.map_or(VmYield::WaitForInput, VmYield::WaitUntil)
                });
            }
            self.state.reflag = event;
            self.state.services.wait = None;
        }
        if self.state.waiting
            && let Some(yielded) = self.text_input(h, input, edge)?
        {
            return Ok(yielded);
        }
        for _ in 0..budget {
            if !self.ready(h)? {
                break;
            }
            let program = &self.scene.as_ref().unwrap().1;
            match self.state.step(program)? {
                vm::Action::Continue => {}
                vm::Action::Halt
                    if matches!(self.state.config.scene, 9000 | 9010)
                        && !self.state.profile.system =>
                {
                    self.return_to_title(h)?;
                    return Ok(VmYield::BudgetExhausted);
                }
                vm::Action::Halt => {
                    if self.resume_user(h)? {
                        return Ok(VmYield::BudgetExhausted);
                    }
                    return Ok(VmYield::Halted);
                }
                vm::Action::User(call) => {
                    use userfunc::Effect;
                    match userfunc::dispatch(&mut self.state, &call)? {
                        Effect::Continue => {}
                        Effect::Storage(op, args) => {
                            self.capture_call(h, op, &args)?;
                            if self.capture.is_some() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                        }
                        Effect::Desktop(op) => {
                            self.desktop_call(h, op, &call[1..])?;
                            if self.desktop.blocking() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                        }
                        Effect::Gl(1008) if call[4].int() == 2 => {
                            self.open_stream(h, &call[1..])?;
                            if self.stream_load.is_some() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                        }
                        Effect::Gl(op) => {
                            let s = &mut self.state;
                            s.reflag =
                                s.services.gl.apply(h, self.id, &s.config, op, &call[1..])?;
                            if s.services.gl.blocking() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                            if op == 1008
                                && s.reflag == 0
                                && call[4].int() == 1
                                && call[5].int() == 1
                                && let vm::Value::Int(n) = call[3]
                                && n >= 0
                            {
                                ensure!(s.read_marks.len() < 1 << 20, "Bruns read history limit");
                                s.read_marks.insert((1, n));
                            }
                        }
                        Effect::Profile(op) => {
                            self.profile_call(h, op, &call[1..])?;
                            if matches!(op, 4201 | 4203 | 4204) {
                                self.flush(h)?;
                            }
                            if self.writing.is_some() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                            if self.state.halted {
                                return Ok(VmYield::Halted);
                            }
                        }
                        Effect::Message => self.message(h)?,
                        Effect::Plane(op, args) => {
                            let planes = &mut self.state.services.planes;
                            self.state.reflag =
                                planes.apply(h, self.id, &self.state.config, op, &args)?;
                            if planes.blocking() {
                                return Ok(VmYield::BudgetExhausted);
                            }
                        }
                        Effect::History(op, args) => {
                            self.state.services.history(h, self.id, op, args)?
                        }
                        Effect::Pointer => {
                            self.state.reflag = (input.pointer_x << 16) | (input.pointer_y & 65535)
                        }
                        Effect::Frame => return Ok(VmYield::BudgetExhausted),
                        Effect::Visual(command) => {
                            // The system intro is optional on editions without
                            // a movie distribution. Do not hide decoder errors.
                            if let visual::Command::Movie(name, ..) = command.as_ref()
                                && self.state.profile.system
                            {
                                let path = VfsPath::new(Mount::Asset, name)?;
                                let fs = h.storage(self.id)?;
                                self.movie_check = Some(self.pool()?.spawn(move |cancel| {
                                    cancel.check()?;
                                    match fs.open_asset(&path) {
                                        Ok(_) => Ok(Some(*command)),
                                        Err(Error::NotFound) => Ok(None),
                                        Err(e) => Err(e.into()),
                                    }
                                })?);
                                return Ok(VmYield::BudgetExhausted);
                            }

                            if let Some(yielded) = self.state.visual.submit(
                                h,
                                self.id,
                                *command,
                                self.state.config.canvas,
                            )? {
                                return Ok(yielded);
                            }
                        }
                        Effect::Wait if self.state.services.skip => {
                            return Ok(VmYield::BudgetExhausted);
                        }
                        Effect::Wait if self.state.services.auto => {
                            self.state.services.advance_at = h.now_ms().saturating_add(3000);
                            return Ok(VmYield::WaitUntil(self.state.services.advance_at));
                        }
                        Effect::Wait => return Ok(VmYield::WaitForInput),
                        Effect::QueryClock => return Ok(VmYield::BudgetExhausted),
                        Effect::WaitEvents(mask, ms) => {
                            let until = (ms >= 0).then(|| h.now_ms().saturating_add(ms as u64 + 1));
                            self.state.services.wait = Some((mask, until));
                            return Ok(
                                if mask & 0x8d00 != 0
                                    || mask != 0 && until.is_some()
                                    || mask & 3 != 0
                                        && self.state.services.skip
                                        && !self.state.profile.system
                                {
                                    VmYield::BudgetExhausted
                                } else {
                                    until.map_or(VmYield::WaitForInput, VmYield::WaitUntil)
                                },
                            );
                        }
                        Effect::Play(request) => {
                            let crysirror_core::service::AudioRequest::PlayAsset {
                                channel, ..
                            } = *request
                            else {
                                bail!("invalid Bruns playback request")
                            };
                            self.audio.begin(h, *request)?;
                            self.preparing = Some(channel);
                            return Ok(VmYield::BudgetExhausted);
                        }
                        Effect::Gain(channel, gain, ms) => {
                            self.audio.gain(h, channel, gain, ms as f32)?
                        }
                        Effect::Stop(channel) => self.audio.stop(h, channel, 0.)?,
                        Effect::FadeStop(channel, ms, wait) => {
                            self.audio.stop(h, channel, ms as f32)?;
                            if wait {
                                let until = h.now_ms().saturating_add(ms as u64 + 1);
                                self.state.services.wait = Some((1, Some(until)));
                                return Ok(VmYield::WaitUntil(until));
                            }
                        }
                    }
                }
            }
        }
        Ok(VmYield::BudgetExhausted)
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        "bruns"
    }
    fn diagnostics(&self) -> Vec<u8> {
        let s = &self.state;
        let svc = &s.services;
        json!({
            "scene":s.frame.scene,"set":s.frame.number,"sub":s.frame.sub,"pc":s.frame.pc,
            "system":s.profile.system,"waiting":s.waiting,"event_mask":svc.wait.map(|w|w.0),
            "deadline":svc.wait.and_then(|w|w.1),"message_visible":svc.message_live,
            "message_length":s.message.chars().count(),"auto":svc.auto,"skip":svc.skip,
            "visual_wait":s.visual.blocking()||svc.gl.blocking()||svc.planes.blocking(),
            "preparing":self.preparation_pending(),"halted":s.halted
        })
        .to_string()
        .into_bytes()
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.reset_audio
            || self.writing.is_some()
            || self.capture.is_some()
            || self.stream_load.is_some()
            || self.movie_check.is_some()
            || self.preparing.is_some()
            || self.state.services.clock
            || !self.state.halted
                && !self.state.visual.blocking()
                && self.state.services.wait.is_none()
                && !self.state.waiting
                && self
                    .scene
                    .as_ref()
                    .is_none_or(|v| v.0 != self.state.frame.scene)
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        let result = self.tick(h, input, budget);
        if matches!(result, Ok(VmYield::WaitUntil(_) | VmYield::WaitForInput))
            && (self.state.visual.playing()
                || self.state.services.gl.playing()
                || self.state.services.planes.playing())
        {
            return Ok(VmYield::BudgetExhausted);
        }
        if matches!(result, Ok(VmYield::Halted)) {
            self.audio.shutdown(h)?;
        }
        result.map_err(|e| {
            let _ = self.desktop.close(h, self.id);
            let _ = self.audio.shutdown(h);
            Error::Io(format!(
                "Bruns scene {}, set/sub {}, PC {}: {e:#}",
                self.state.frame.scene, self.state.frame.number, self.state.frame.pc
            ))
        })
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        if self.writing.is_some()
            || self.desktop.blocking()
            || self.capture.is_some()
            || self.stream_load.is_some()
            || self.movie_check.is_some()
        {
            return Err(Error::Unsupported("Bruns service operation pending"));
        }
        serde_json::to_vec(&self.state).map_err(|_| Error::CorruptSnapshot)
    }
    fn restore(&mut self, bytes: &[u8]) -> crysirror_core::Result<()> {
        if self.desktop.blocking()
            || self.writing.is_some()
            || self.capture.is_some()
            || self.stream_load.is_some()
            || self.movie_check.is_some()
        {
            return Err(Error::Unsupported("Bruns service operation pending"));
        }
        if bytes.len() > 96 << 20 {
            return Err(Error::Limit("Bruns snapshot"));
        }
        let s: vm::State = profile::decode_record(bytes, &self.state.config)
            .map_err(|_| Error::CorruptSnapshot)?;
        if s.config != self.state.config {
            return Err(Error::SnapshotMismatch("Bruns game"));
        }
        if !s.valid() {
            return Err(Error::CorruptSnapshot);
        }
        self.pending = None;
        self.profile_loaded = true;
        self.writing = None;
        self.reset_audio = true;
        self.clock = None;
        self.scene = None;
        self.state = s;
        Ok(())
    }
}
