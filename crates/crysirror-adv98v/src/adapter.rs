// SPDX-License-Identifier: MPL-2.0
//! The worker owns initial disk I/O. The owner thread alone steps the VM
//! and submits scene changes. Native saves commit in issue order.
use crate::{
    CANVAS_HEIGHT, CANVAS_WIDTH, ENGINE_ID,
    fdi::{Fat12Disk, MAX_IMAGE_BYTES},
    vfs::{Adv98vAssets, Adv98vSaves, MemoryAssets, MemorySaves, MultiDiskAssets},
    vm::{StepOutcome, Vm, VmInput},
};
use crate::{uso, vm::Sound};
use anyhow::{Context, Result, bail, ensure};
use crysirror_audio::synth::{RegisterScore, RegisterWrite};
use crysirror_core::service::{
    AudioParameters, AudioPreparePhase, AudioRequest, EncodedAudio, PcmBus,
};
use crysirror_core::{
    Error,
    image_processing::RgbaImage,
    path::{Mount, VfsPath},
    service::{ClientStorage, HostServices, InputFrame, StorageWrite, StorageWriteState, buttons},
    state::ClientId,
    vm::{VmAdapter, VmYield},
};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use crysirror_tasks::{Cancellation, Task, TaskPool};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Config {
    /// Floppy paths in DOS drive or installer order. Empty for a loose installation.
    #[serde(default)]
    pub disks: Vec<String>,
}

pub const BOOT: &str = "ADV98V/ADV98V.INI";
pub const OVERLAY: &str = "ADV98V/ADV98V.OVL";

pub fn check_version(ini: &[u8]) -> Result<()> {
    let versions: &[&[u8]] = &[b"Adv98V  Version 1.70.47", b"Adv98V  Version 1.75.63(R8)"];
    ensure!(
        versions.iter().any(
            |version| ini.windows(version.len()).enumerate().any(|(i, s)| {
                s.eq_ignore_ascii_case(version)
                    && !ini.get(i + version.len()).is_some_and(u8::is_ascii_digit)
            })
        ),
        "unsupported ADV98V boot script (expected 1.70.47 or 1.75.63 R8)"
    );
    Ok(())
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, client: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(
            spec.program.is_empty(),
            "ADV98V executes native MES scripts only"
        );
        let config: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(config.disks.len() <= 26, "too many floppy drives");
        Ok(Box::new(Adv98vVm {
            client,
            config: Some(config),
            boot: None,
            player: None,
        }))
    }
}
pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register(ENGINE_ID, Arc::new(Factory))
}

#[derive(Default)]
struct Saves {
    data: MemorySaves,
    pending: VecDeque<(String, Arc<[u8]>)>,
    writing: Option<Box<dyn StorageWrite>>,
}
impl Adv98vSaves for Saves {
    fn write_name_def(&mut self, data: &[u8; 256]) -> Result<(), String> {
        self.data.write_name_def(data)?;
        self.pending
            .push_back(("NAME.DEF".into(), Arc::from(data.as_slice())));
        Ok(())
    }
    fn read_extended(&self, id: u8) -> Option<Vec<u8>> {
        self.data.read_extended(id)
    }
    fn write_extended(&mut self, id: u8, record: &[u8]) -> Result<(), String> {
        self.data.write_extended(id, record)?;
        self.pending
            .push_back((format!("EXSL/EXFLG{id:03}"), Arc::from(record)));
        Ok(())
    }
    fn read_sysini(&self) -> Option<Vec<u8>> {
        self.data.read_sysini()
    }
    fn write_sysini(&mut self, data: &[u8; 2048]) -> Result<(), String> {
        self.data.write_sysini(data)?;
        self.pending
            .push_back(("SYSINI.EXR".into(), Arc::from(data.as_slice())));
        Ok(())
    }
    fn read_flag(&self, slot: u8) -> Option<Vec<u8>> {
        self.data.read_flag(slot)
    }
    fn read_name_def(&self) -> Option<Vec<u8>> {
        self.data.read_name_def()
    }
    fn write_flag(&mut self, slot: u8, data: &[u8]) -> Result<(), String> {
        if slot > 9 || data.len() != 256 {
            return Err("invalid FLAG slot or length".into());
        }
        self.data.write_flag(slot, data)?;
        self.pending
            .push_back((format!("FLAG{slot}"), Arc::from(data)));
        Ok(())
    }
}
impl Saves {
    fn pending(&mut self, storage: &dyn ClientStorage) -> Result<bool> {
        loop {
            if let Some(w) = &mut self.writing {
                match w.poll()? {
                    StorageWriteState::Pending => return Ok(true),
                    StorageWriteState::Ready => self.writing = None,
                    StorageWriteState::Failed(e) => bail!("ADV98V save failed: {e}"),
                }
            }
            let Some((file, data)) = self.pending.pop_front() else {
                return Ok(false);
            };
            let path = VfsPath::new(Mount::Save, &file)?;
            match storage.begin_write_atomic(&path, data.clone()) {
                Ok(write) => self.writing = Some(write),
                Err(Error::Unsupported(_)) => storage.write_atomic(&path, &data)?,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn mount(
    config: Config,
    storage: &dyn ClientStorage,
    cancel: &Cancellation,
) -> Result<Box<dyn Adv98vAssets + Send + Sync>> {
    let mut remaining = 64u64 << 20;
    let mut read = |path: &str| -> Result<Vec<u8>> {
        cancel.check()?;
        let path = VfsPath::new(Mount::Asset, path)?;
        let n = storage.open_asset(&path)?.len()?;
        ensure!(
            n <= remaining && n <= MAX_IMAGE_BYTES as u64,
            "ADV98V asset too large: {path:?}"
        );
        remaining -= n;
        let data = storage.read(&path)?;
        ensure!(
            data.len() as u64 == n,
            "asset changed while reading {path:?}"
        );
        Ok(data)
    };
    if !config.disks.is_empty() {
        let mut disks = Vec::new();
        for file in config.disks {
            disks.push(Fat12Disk::from_image(&file, read(&file)?).with_context(|| file.clone())?);
        }
        if let Some((base, n)) = crate::vfs::installation(&disks[0]).map_err(anyhow::Error::msg)? {
            let assets = crate::vfs::install(&disks, &base, n, || {
                cancel.check().map_err(|e| e.to_string())
            })
            .map_err(anyhow::Error::msg)?;
            return Ok(Box::new(assets));
        }
        ensure!(
            disks[0].contains(BOOT) && disks[0].contains(OVERLAY),
            "missing ADV98V system disk"
        );
        return Ok(Box::new(MultiDiskAssets::new(disks)));
    }
    let mut assets = MemoryAssets::default();
    let mut dirs = vec![String::new()];
    let mut count = 0;
    while let Some(dir) = dirs.pop() {
        for name in storage.list(Mount::Asset, &dir)? {
            cancel.check()?;
            count += 1;
            ensure!(count <= 8192, "too many ADV98V files");
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            if storage
                .metadata(Mount::Asset, &path)?
                .is_some_and(|m| m.is_directory)
            {
                if path.matches('/').count() < 8 {
                    dirs.push(path);
                }
            } else if dir.eq_ignore_ascii_case("F")
                || dir.eq_ignore_ascii_case("MUS")
                || (path.len() == 5
                    && path.as_bytes()[4].is_ascii_digit()
                    && path.as_bytes()[..4].eq_ignore_ascii_case(b"FLAG"))
                || matches!(
                    path.rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                    "MES"
                        | "INI"
                        | "GPA"
                        | "GPC"
                        | "USO"
                        | "SE"
                        | "DEF"
                        | "OVL"
                        | "CLM"
                        | "I3H"
                        | "TCM"
                        | "DAT"
                        | "BIN"
                        | "CSR"
                        | "EXR"
                )
            {
                assets.insert(&path, read(&path)?);
            }
        }
    }
    ensure!(
        assets.read_asset(OVERLAY, None).is_some(),
        "missing ADV98V overlay"
    );
    Ok(Box::new(assets))
}

// The PC-98 text grid advances by one or two 8-pixel columns.
// Leave glyph coverage, fallback fonts and emphasis to the scene service.
fn text_paint(text: &str, color: [u8; 4], bold: bool) -> Value {
    let mut x = 0;
    let glyphs: Vec<_> = text
        .chars()
        .map(|ch| {
            let width = if ch.is_ascii() || ('\u{ff61}'..='\u{ff9f}').contains(&ch) {
                8
            } else {
                16
            };
            let glyph = json!({"character":ch,"baseline":[x,14],"cell_width":width});
            x += width;
            glyph
        })
        .collect();
    json!({"kind":"glyph_run","font":"default","size":16,"bold":bold,"glyphs":glyphs,"color":color})
}

fn play_request(channel: u32, data: &[u8], fade_ms: u32) -> Result<AudioRequest> {
    let source = uso::sequence(data)?;
    let score = RegisterScore {
        schema: 1,
        output_rate: uso::RATE,
        frames: source.frames,
        writes: source
            .writes
            .into_iter()
            .map(|(frame, register, value)| RegisterWrite {
                frame,
                port: 0,
                register,
                value,
            })
            .collect(),
    };
    score.validate()?;
    Ok(AudioRequest::Play {
        channel,
        source: EncodedAudio {
            bytes: score.pack().into(),
            frame_limit: None,
        },
        intro: None,
        parameters: AudioParameters {
            bus: if channel == 0 {
                PcmBus::Music
            } else {
                PcmBus::Sfx
            },
            gain: 0.5,
            looping: source.looping,
            fade_ms: fade_ms as f32,
            ..Default::default()
        },
    })
}

#[derive(Default)]
struct Audio {
    pool: Option<TaskPool>,
    job: Option<Task<AudioRequest>>,
    receipt: Option<u64>,
}
impl Audio {
    fn pending(
        &mut self,
        client: ClientId,
        h: &mut dyn HostServices,
        sounds: &mut [Option<Sound>; 2],
    ) -> Result<bool> {
        loop {
            if let Some(id) = self.receipt {
                let state = h.audio_preparation(client, id)?;
                if state.phase == AudioPreparePhase::Pending {
                    return Ok(true);
                }
                h.release_audio(client, id)?;
                self.receipt = None;
                ensure!(
                    state.phase == AudioPreparePhase::Ready,
                    "ADV98V audio: {:?}",
                    state.error
                );
                log::debug!("ADV98V audio channel {} ready", state.channel);
            }
            if let Some(job) = &mut self.job {
                let Some(req) = job.poll_owner()? else {
                    return Ok(true);
                };
                self.job = None;
                self.receipt = Some(h.begin_audio(client, req)?);
                continue;
            }
            let Some((idx, command)) = sounds
                .iter_mut()
                .enumerate()
                .find_map(|(idx, s)| s.take().map(|cmd| (idx, cmd)))
            else {
                return Ok(false);
            };
            let channel = idx as u32;
            match command {
                Sound::Stop { fade_ms } => h.submit_audio(
                    client,
                    AudioRequest::Stop {
                        channel,
                        fade_ms: fade_ms as f32,
                    },
                )?,
                Sound::Play { data, fade_ms } => {
                    self.job = Some(
                        self.pool
                            .as_ref()
                            .context("audio worker unavailable")?
                            .spawn(move |_| play_request(channel, &data, fade_ms))?,
                    );
                }
            }
        }
    }
}
struct Player {
    audio: Audio,
    storage: Arc<dyn ClientStorage>,
    assets: Box<dyn Adv98vAssets + Send + Sync>,
    saves: Saves,
    vm: Vm,
    image: Option<String>,
    layers: Vec<Value>,
    outcome: StepOutcome,
    pending_input: VecDeque<InputFrame>,
}
impl Player {
    fn load(
        config: Config,
        storage: Arc<dyn ClientStorage>,
        cancel: &Cancellation,
    ) -> Result<Self> {
        let assets = mount(config, &*storage, cancel)?;
        check_version(
            &assets
                .read_asset(BOOT, None)
                .context("missing ADV98V.INI")?,
        )?;
        let mut saves = Saves::default();
        for slot in 0..=9 {
            let name = format!("FLAG{slot}");
            let path = VfsPath::new(Mount::Save, &name)?;
            let file = if storage.exists(&path) {
                Some(storage.read(&path)?)
            } else {
                assets.read_asset(&name, None)
            };
            if let Some(data) = file {
                ensure!(data.len() == 256, "invalid {name} size");
                saves.data.flags.insert(slot, data);
            }
        }
        let name = VfsPath::new(Mount::Save, "NAME.DEF")?;
        saves.data.name_def = if storage.exists(&name) {
            Some(storage.read(&name)?)
        } else {
            assets.read_asset("NAME.DEF", None)
        };
        if storage
            .metadata(Mount::Save, "EXSL")?
            .is_some_and(|m| m.is_directory)
        {
            for id in 0..=u8::MAX {
                cancel.check()?;
                let path = VfsPath::new(Mount::Save, &format!("EXSL/EXFLG{id:03}"))?;
                if storage.exists(&path) {
                    saves
                        .data
                        .write_extended(id, &storage.read(&path)?)
                        .map_err(anyhow::Error::msg)?;
                }
            }
        }
        let config_file = VfsPath::new(Mount::Save, "SYSINI.EXR")?;
        if storage.exists(&config_file) {
            saves.data.sysini = Some(storage.read(&config_file)?);
        }
        let mut vm = Vm::new();
        vm.boot(&*assets, None).map_err(anyhow::Error::msg)?;
        Ok(Self {
            storage,
            assets,
            saves,
            audio: Audio::default(),
            vm,
            image: None,
            layers: Vec::new(),
            outcome: StepOutcome::Running,
            pending_input: VecDeque::new(),
        })
    }

    fn present(&mut self, client: ClientId, h: &mut dyn HostServices) -> Result<()> {
        let vm = &mut self.vm;
        if !vm.frame_dirty {
            return Ok(());
        }
        let mut layers = Vec::new();
        let mut put = |rect: [u32; 4], paint: Value| {
            let id = layers.len() + 1;
            layers.push(json!({"id":id,"order":[id,0],"rect":rect,"paint":paint}));
        };
        let mut old = None;
        if self.image.is_none() || vm.graphics_dirty {
            let rgba = RgbaImage::new(
                client,
                [CANVAS_WIDTH, CANVAS_HEIGHT],
                vm.render_graphics_rgba().into(),
            )?;
            let path = h.publish_image_resource(client, 1, Arc::new(rgba))?.path;
            old = self.image.replace(path.relative().to_owned());
        }
        put(
            [0, 0, CANVAS_WIDTH, CANVAS_HEIGHT],
            json!({"kind":"image","asset":self.image}),
        );
        if vm.text_visible && !vm.page.white_flash {
            for d in &vm.text_draws {
                let [r, g, b] = vm.scaled_color(d.color);
                let width = CANVAS_WIDTH.saturating_sub(d.x.into());
                if width == 0 || d.text.is_empty() {
                    continue;
                }
                put(
                    [d.x.into(), d.y.into(), width, 20],
                    text_paint(&d.text, [r, g, b, 255], d.emphasized),
                );
            }
        }
        if let Some(menu) = &vm.menu {
            for (i, item) in menu.items.iter().enumerate() {
                let rect = [
                    item.x.into(),
                    item.y.into(),
                    item.width.into(),
                    item.height.into(),
                ];
                let selected = i == menu.selected;
                put(
                    rect,
                    json!({"kind":"solid","color":if selected{[255,255,255,255]}else{[0,0,0,255]}}),
                );
                put(
                    rect,
                    text_paint(
                        &item.text,
                        if selected {
                            [0, 0, 0, 255]
                        } else {
                            [255, 255, 255, 255]
                        },
                        false,
                    ),
                );
            }
        }
        let mut ops = Vec::new();
        for (i, l) in layers.iter().enumerate() {
            if self.layers.get(i) != Some(l) {
                ops.push(json!({"op":"put","layer":l}));
            }
        }
        for i in layers.len()..self.layers.len() {
            ops.push(json!({"op":"remove","id":i+1}));
        }
        if !ops.is_empty() {
            h.submit_engine(client, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        }
        self.layers = layers;
        if let Some(old) = old {
            h.release_image_resource(client, &old)?;
        }
        vm.frame_dirty = false;
        vm.graphics_dirty = false;
        Ok(())
    }
    fn tick(
        &mut self,
        client: ClientId,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        // Audio and save publication can span frames. Keep button edges
        // together with their original pointer coordinates until consumed.
        if input.buttons_pressed != 0 && self.pending_input.len() < 32 {
            self.pending_input.push_back(input);
        }
        if self.saves.pending(&*self.storage)?
            || self.audio.pending(client, h, &mut self.vm.sounds)?
        {
            return Ok(VmYield::BudgetExhausted);
        }
        let input = self.pending_input.pop_front().unwrap_or(input);
        let down = |mask| input.buttons_pressed & mask != 0;
        let input = VmInput {
            confirm: down(buttons::ENTER | buttons::SPACE),
            cancel: down(buttons::ESCAPE),
            left: down(buttons::LEFT),
            right: down(buttons::RIGHT),
            up: down(buttons::UP),
            down: down(buttons::DOWN),
            click_left: down(buttons::MOUSE_LEFT),
            click_right: down(buttons::MOUSE_RIGHT),
            pointer_x: input.pointer_x,
            pointer_y: input.pointer_y,
        };
        let warnings = self.vm.warnings.len();
        let before = self.vm.dispatches;
        self.outcome = self.vm.step(
            h.now_ms(),
            input,
            budget.clamp(1, 4096),
            &*self.assets,
            &mut self.saves,
        );
        for warning in &self.vm.warnings[warnings..] {
            log::warn!("ADV98V: {warning}");
        }
        if log::log_enabled!(log::Level::Debug)
            && (before != self.vm.dispatches
                || input.confirm
                || input.click_left
                || input.down
                || input.up
                || input.cancel)
        {
            let d = self.vm.diagnostics();
            log::debug!(
                "{} ms {}:{:x} {:?} menu={:?} lines={} calls={}",
                h.now_ms(),
                d.script,
                d.pc,
                self.outcome,
                self.vm.menu.as_ref().map(|m| (m.items.len(), m.selected)),
                self.vm.text_draws.len(),
                d.dispatches
            );
        }
        self.present(client, h)?;
        if self.saves.pending(&*self.storage)?
            || self.audio.pending(client, h, &mut self.vm.sounds)?
        {
            return Ok(VmYield::BudgetExhausted);
        }
        Ok(match &self.outcome {
            StepOutcome::Halted => VmYield::Halted,
            StepOutcome::WaitTimer(ms) => {
                VmYield::WaitUntil(self.vm.next_animation().map_or(*ms, |due| due.min(*ms)))
            }
            StepOutcome::WaitKey | StepOutcome::WaitMenu => self
                .vm
                .next_animation()
                .map_or(VmYield::WaitForInput, VmYield::WaitUntil),
            StepOutcome::Running => VmYield::BudgetExhausted,
            StepOutcome::Error(e) => bail!("{}: {e}", self.vm.script_name),
        })
    }
}

pub struct Adv98vVm {
    client: ClientId,
    config: Option<Config>,
    boot: Option<(Task<Box<Player>>, TaskPool)>,
    player: Option<Box<Player>>,
}
impl Adv98vVm {
    fn tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> Result<VmYield> {
        if let Some(config) = self.config.take() {
            let storage = h.storage(self.client)?;
            let pool = TaskPool::new(ENGINE_ID, 1, 2)?;
            let task =
                pool.spawn(move |cancel| Player::load(config, storage, &cancel).map(Box::new))?;
            self.boot = Some((task, pool));
        }
        if let Some((task, _)) = &mut self.boot {
            let Some(player) = task.poll_owner()? else {
                return Ok(VmYield::BudgetExhausted);
            };
            let mut player = player;
            player.audio.pool = self.boot.take().map(|(_, pool)| pool);
            self.player = Some(player);
        }
        self.player
            .as_mut()
            .context("missing player")?
            .tick(self.client, h, input, budget)
    }
}
impl VmAdapter for Adv98vVm {
    fn engine_id(&self) -> &'static str {
        ENGINE_ID
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        self.player.is_none()
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        Err(Error::Unsupported("ADV98V uses native FLAG saves"))
    }
    fn restore(&mut self, _: &[u8]) -> crysirror_core::Result<()> {
        Err(Error::Unsupported("ADV98V uses native FLAG saves"))
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, input, budget)
            .map_err(|e| Error::Io(format!("ADV98V {e:#}")))
    }
    fn diagnostics(&self) -> Vec<u8> {
        let Some(p) = &self.player else {
            return b"{}".to_vec();
        };
        let d = p.vm.diagnostics();
        json!({"script":d.script,"pc":d.pc,"instructions":d.dispatches,"state":format!("{:?}",p.outcome),
            "options":p.vm.menu.as_ref().map(|m|m.items.len()),"music":d.current_bgm,"effects":d.last_se_bank,"warnings":d.warnings}).to_string().into_bytes()
    }
}
