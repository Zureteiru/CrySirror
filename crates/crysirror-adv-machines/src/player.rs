// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::scene::{Layers, Scene};
#[path = "pj_playback_host.rs"]
mod pj_playback_host;
use anyhow::bail;
use crysirror_core::image_processing::{ImageInput, ImageJob, ImageProcessState};
use crysirror_core::{
    Error,
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, InputFrame, PcmBus,
        PreparedAudioChannels,
    },
    vm::{VmAdapter, VmYield},
};
use crysirror_tasks::{Task, TaskPool};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct State {
    #[serde(default)]
    pub neko: neko::ContextState,
    #[serde(default)]
    pub pj: pajamas::Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pj_checkpoint: Option<Box<pajamas::Checkpoint>>,
    pub pc: u32,
    pub module: u32,
    pub returns: Vec<u32>,
    pub switch: BTreeMap<i32, i32>,
    pub ints: BTreeMap<u32, i32>,
    pub floats: BTreeMap<u32, u32>,
    pub strings: BTreeMap<u32, String>,
    pub scene: Scene,
    pub chapter: String,
    pub append: bool,
    pub size: i32,
    pub color: Option<[u8; 4]>,
    pub spacing: i32,
    pub lines: u64,
    pub ops: u64,
    pub halted: bool,
}
impl State {
    pub fn call(&mut self, dest: u32) -> Result<()> {
        ensure!(self.returns.len() < 256, "return stack overflow");
        self.returns.push(self.pc);
        self.pc = dest;
        Ok(())
    }
    pub fn put(&mut self, id: u32, value: i32) -> Result<()> {
        ensure!(
            self.ints.len() < 262144 || self.ints.contains_key(&id),
            "variable budget"
        );
        self.ints.insert(id, value);
        Ok(())
    }
    pub fn choice(&mut self, text: String, target: u32) -> Result<()> {
        ensure!(self.scene.choices.len() < 12, "choice capacity exceeded");
        self.scene.choices.push((text, target));
        Ok(())
    }
}
pub(crate) enum Output {
    PjCapture(pajamas::capture::Request),
    GraphicText(pajamas::graphic::text::Run),
    Continue,
    Frame,
    NekoText(i32),
    NekoParticles(i32, Vec<String>),
    NekoMovie(i32, String),
    NekoChapter([String; 3]),
    NekoPanel([String; 3]),
    NekoChoice(String),
    NekoSlash(String, String),
    PjEdit(edit::Dialog),
    PjSlot(pajamas::slots::Request),
    NekoReturn(bool),
    NekoCredits,
    WarpPointer([i32; 2]),
    PjVoicePlaying(bool),
    PjVoicePause(bool),
    PjStopSelected(Vec<u32>, u32),
    Audio(u32, String, bool),
    PjMusic(u32, String, bool, u32),
    PjMusicPause(bool),
    NekoMusicPause(bool),
    Pan(u32, String, bool, i32),
    Wipe(String, u32),
    MaskTransition(String, u32),
    Transition(i32, u32),
    Picture(i32, String),
    ButtonImages(i32, String, [i32; 2]),
    WaitMark(usize, String, [i32; 2], Option<crate::pj_mark::Atlas>),
    GraphicTransfer(String, pajamas::graphic::Transfer),
    GraphicObject(i32, String),
    GraphicStamp(i32, String, i32, i32),
    GraphicWrite(i32, i32),
    ThumbRead(i32, i32, bool),
    ThumbWrite(i32, i32),
    ObjectCopy(i32, i32),
    Movie(String, bool),
    FieldRegister(String, [i32; 13]),
    PjWindow(pajamas::PjWindow),
    Foreground(bool),
    Fullscreen(Option<bool>),
    StopMovie,
    Sand([i32; 4]),
    Switch,
    EnterScript,
    Present,
    Sound(u32, String, bool, i32, i32, i32),
    Stop(u32, u32),
    StopGroup(u32, u32),
    PjGain(usize),
    StopEffects(u32),
    Mix(u32, bool, i32, u32),
}
enum Program {
    Pajamas(pajamas::Script),
    Neko(neko::Script),
}
impl Program {
    fn start(&self) -> u32 {
        match self {
            Self::Pajamas(_) => 32,
            Self::Neko(p) => p.first,
        }
    }
    fn step(&self, s: &mut State) -> Result<Output> {
        match self {
            Self::Pajamas(p) => p.step(s),
            Self::Neko(p) => p.step(s),
        }
    }
}
enum GraphicTarget {
    Capture(Box<pajamas::capture::Pending>),
    Text(pajamas::graphic::text::Run),
    Transfer(pajamas::graphic::Transfer),
    Thumb(i32),
    Object(i32, String),
    ObjectAnim(i32, Option<String>),
    Stamp(i32, [i32; 2]),
}
enum Loaded {
    PjSlot(pajamas::slots::Completed),
    NekoChapter([String; 3], [[i32; 2]; 3]),
    NekoPanel([String; 3], [[i32; 2]; 3]),
    NekoChoice(String, [i32; 2], Vec<String>),
    NekoReturn(Vec<String>, Vec<[i32; 2]>, Option<String>, bool),
    NekoTitlePage(Vec<String>, Vec<[i32; 2]>, [u8; 11]),
    NekoCredits(Vec<String>),
    WaitMark(usize, crate::pj_mark::Mark),
    SizedMark(usize, crate::pj_mark::Mark),
    MarkDefinition(usize, Vec<u8>),
    ButtonImages(i32, crate::pj_buttons::Images),
    Cursor(serde_json::Value),
    Thumbnail(i32, Option<agf::Bitmap>),
    ThumbCopy(i32, agf::Bitmap),
    ThumbWritten(bool),
    GraphicWritten,
}
pub(crate) struct Player {
    cursor: bool,
    cursor_defined: bool,
    edit: Option<edit::Dialog>,
    kind: Engine,
    id: ClientId,
    config: Config,
    loading: Option<Task<Program>>,
    pending: Option<Task<Loaded>>,
    thumb_job: Option<(GraphicTarget, ImageJob)>,
    thumb_leases: BTreeMap<i32, (String, Arc<[u8]>)>,
    retire: Vec<String>,
    mark_lease: Option<(String, Arc<[u8]>)>,
    mark_job: Option<crate::pj_mark::BlitJob>,
    sizing: Option<(i32, Task<([i32; 2], Option<crate::pj_buttons::Atlas>)>)>,
    weather: Arc<std::sync::OnceLock<Option<i32>>>,
    pool: Option<TaskPool>,
    program: Option<Program>,
    state: State,
    fresh: bool,
    clock: Option<u64>,
    down: u64,
    audio: PreparedAudioChannels,
    shown: Layers,
    movie: Option<String>,
    pj_movies: pj_playback_host::Movies,
    remove_media: Vec<u32>,
}
impl Player {
    pub fn new(kind: Engine, id: ClientId, config: Config) -> Self {
        Self {
            cursor: false,
            cursor_defined: false,
            edit: None,
            kind,
            id,
            config,
            loading: None,
            pending: None,
            thumb_job: None,
            thumb_leases: BTreeMap::new(),
            retire: Vec::new(),
            mark_lease: None,
            mark_job: None,
            sizing: None,
            weather: Arc::default(),
            pool: None,
            program: None,
            state: State::default(),
            fresh: true,
            clock: None,
            down: 0,
            audio: PreparedAudioChannels::new(id),
            shown: Layers::new(),
            movie: None,
            pj_movies: Default::default(),
            remove_media: Vec::new(),
        }
    }
    fn decode_graphic(
        &mut self,
        h: &mut dyn HostServices,
        path: String,
        target: GraphicTarget,
    ) -> Result<()> {
        let size = h.image_size(self.id, &path)?;
        let input = ImageInput::Asset {
            path,
            size,
            fingerprint: None,
        };
        let job = h
            .image_metadata(self.id)?
            .begin_process(input, Arc::from(&b"[]"[..]))?;
        self.thumb_job = Some((target, job));
        Ok(())
    }
    fn ready(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if let Some(job) = &mut self.mark_job {
            let Some((id, mark)) = job.poll(h, self.id)? else {
                return Ok(false);
            };
            self.mark_job = None;
            self.state.pj.marks[id] = Some(mark);
            self.state.scene.dirty = true;
        }
        if self.kind == Engine::Neko {
            self.state
                .neko
                .poll_movies(h, self.id, &mut self.state.scene)?;
        }
        if self.kind == Engine::Neko && !self.state.neko.fx.poll(h, self.id, &mut self.retire)? {
            return Ok(false);
        }
        for id in self.remove_media.drain(..) {
            h.media_request(
                self.id,
                crysirror_core::service::MediaRequest::Remove { id },
            )?;
        }
        for path in self.retire.drain(..) {
            h.release_image_resource(self.id, &path)?;
        }
        if let Some((target, job)) = &mut self.thumb_job {
            match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(reason) => bail!("graphic object decode: {reason}"),
                ImageProcessState::Ready(src) => {
                    let slot = match target {
                        GraphicTarget::Capture(req) => {
                            if req.preparing() {
                                req.accept(src);
                                *job = req.next(h, self.id, &mut self.retire)?;
                                return Ok(false);
                            }
                            req.request.finish(
                                &mut self.state,
                                agf::Bitmap {
                                    size: src.size(),
                                    rgba: src.rgba(),
                                },
                            )?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                        GraphicTarget::Text(run) => {
                            run.paint(
                                &mut self.state.pj.graphic,
                                &agf::Bitmap {
                                    size: src.size(),
                                    rgba: src.rgba(),
                                },
                            )?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                        GraphicTarget::Transfer(op) => {
                            op.finish(
                                &mut self.state,
                                agf::Bitmap {
                                    size: src.size(),
                                    rgba: src.rgba(),
                                },
                            )?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                        GraphicTarget::Thumb(slot) => *slot,
                        GraphicTarget::ObjectAnim(slot, name) => {
                            self.state.pj.accept_object_image(
                                *slot,
                                name.take(),
                                agf::Bitmap {
                                    size: src.size(),
                                    rgba: src.rgba(),
                                },
                            )?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                        GraphicTarget::Object(handle, path) => {
                            let image = agf::Bitmap {
                                size: src.size(),
                                rgba: src.rgba(),
                            };
                            self.state.pj.graphic.load(*handle, image)?;
                            self.state.pj.objects.insert(*handle, std::mem::take(path));
                            self.state.put(0x40000000, *handle)?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                        GraphicTarget::Stamp(handle, at) => {
                            let image = agf::Bitmap {
                                size: src.size(),
                                rgba: src.rgba(),
                            };
                            self.state.pj.graphic.stamp(*handle, &image, *at)?;
                            self.thumb_job = None;
                            return Ok(true);
                        }
                    };
                    let image = self
                        .state
                        .pj
                        .thumbnails
                        .0
                        .get(&slot)
                        .context("lost thumbnail layer")?
                        .clone();
                    self.pending = Some(
                        self.pool
                            .as_ref()
                            .context("missing thumbnail worker")?
                            .spawn(move |_| {
                                let src = agf::Bitmap {
                                    size: src.size(),
                                    rgba: src.rgba(),
                                };
                                Ok(Loaded::ThumbCopy(slot, pj_thumb::copy(image, &src)?))
                            })?,
                    );
                    self.thumb_job = None;
                    return Ok(false);
                }
            }
        }
        if let Some(t) = &mut self.pending {
            let Some(item) = t.poll_owner()? else {
                return Ok(false);
            };
            match item {
                Loaded::MarkDefinition(id, data) => {
                    let Output::WaitMark(id, name, origin, atlas) =
                        crate::pj_mark::definition(id, &data)?
                    else {
                        bail!("invalid click definition")
                    };
                    ensure!(
                        !name.to_ascii_lowercase().ends_with(".def"),
                        "nested PJADV click definition"
                    );
                    self.load_mark(h, id, name, origin, atlas)?;
                    return Ok(false);
                }
                Loaded::WaitMark(id, mut mark) => {
                    for (path, _) in mark.images() {
                        *path = self.resource(h, path, &["graph", ""])?;
                    }
                    let fs = h.storage(self.id)?;
                    self.pending = Some(
                        self.pool
                            .as_ref()
                            .context("missing indicator worker")?
                            .spawn(move |_| {
                                for (path, size) in mark.images() {
                                    *size = neko::size(&*fs, path)?;
                                }
                                ensure!(mark.valid(), "invalid ANM1 wait frames");
                                Ok(Loaded::SizedMark(id, mark))
                            })?,
                    );
                    return Ok(false);
                }
                Loaded::SizedMark(id, mark) => {
                    if mark.needs_blits() {
                        self.pending = None;
                        self.mark_job = Some(crate::pj_mark::BlitJob::new(id, mark, h, self.id)?);
                        return Ok(false);
                    }
                    self.state.pj.marks[id] = Some(mark);
                    self.state.scene.dirty = true;
                }
                Loaded::ButtonImages(slot, mut images) => {
                    for visual in &mut images.states {
                        if let Some(asset) = &mut visual.image {
                            *asset = self.resource(h, asset, &["graph", ""])?;
                        }
                    }
                    if self.state.pj.menus.animated(slot) {
                        self.state
                            .pj
                            .menus
                            .publish_images(&mut self.state.scene, slot, images)?;
                    } else {
                        let g = &mut self.state.pj.groups;
                        g.publish_images(slot, images)?;
                        g.initial_image(&mut self.state.scene, slot);
                    }
                }
                Loaded::Cursor(definition) => {
                    h.submit_engine(
                        self.id,
                        1,
                        &serde_json::to_vec(&json!({"ui":[definition]}))?,
                    )?;
                    self.cursor_defined = true;
                }
                Loaded::PjSlot(done) => {
                    let Some(Program::Pajamas(script)) = &self.program else {
                        bail!("save result without PJADV program")
                    };
                    if done.apply(script, &mut self.state)? {
                        self.retire.extend(
                            std::mem::take(&mut self.thumb_leases)
                                .into_values()
                                .map(|(p, _)| p),
                        );
                        self.audio.shutdown(h)?;
                        for (ch, (name, pan)) in self.state.pj.loops.clone() {
                            self.start_sound(
                                h,
                                Output::Pan(ch, name, true, (pan * 20000. - 10000.).round() as i32),
                            )?;
                        }
                        self.state.scene.dirty = true;
                    }
                }
                Loaded::NekoChapter(paths, sizes) => {
                    self.state.neko.chapter.bind(paths, sizes)?;
                    self.state.scene.dirty = true;
                }
                Loaded::NekoPanel(paths, sizes) => {
                    self.state.neko.panel.bind(paths, sizes)?;
                    self.state.scene.dirty = true;
                }
                Loaded::NekoChoice(path, size, mut files) => {
                    self.state
                        .neko
                        .bind_choice(path, size, self.config.canvas)?;
                    if !files.is_empty() {
                        ensure!(files.len() == 3, "invalid selection decoration list");
                        for f in &mut files {
                            *f = self.resource(h, f, &[""])?;
                        }
                        let fs = h.storage(self.id)?;
                        let mut sizes = [[0; 2]; 3];
                        for (source, size) in files.iter_mut().zip(&mut sizes) {
                            *size = neko::size(&*fs, source)?;
                            *source = neko::ContextState::flow_image(&*fs, std::mem::take(source))?;
                        }
                        self.state.neko.bind_choice_frame(files, sizes)?;
                    }
                }
                Loaded::NekoTitlePage(files, sizes, occupied) => {
                    self.state.neko.bind_title_page(files, sizes, occupied)?;
                    self.state.scene.dirty = true;
                }
                Loaded::NekoReturn(files, sizes, music, history) => {
                    self.state.neko.bind_return(files, sizes, history)?;
                    if let Some(path) = music {
                        self.start_sound(h, Output::Audio(0, path, true))?;
                    }
                    self.state.scene.dirty = true;
                }
                Loaded::NekoCredits(mut files) => {
                    ensure!(files.len() >= 4, "incomplete Neko credit assets");
                    for f in &mut files {
                        *f = self.resource(h, f, &[""])?;
                    }
                    let fs = h.storage(self.id)?;
                    let sizes = [neko::size(&*fs, &files[2])?, neko::size(&*fs, &files[3])?];
                    for file in &mut files {
                        *file = neko::ContextState::flow_image(&*fs, std::mem::take(file))?;
                    }
                    self.state.neko.bind_credits(files, sizes)?;
                }
                Loaded::Thumbnail(slot, image) => {
                    let handle = if let Some(image) = image {
                        let size = image.size;
                        self.state.pj.thumbnails.set(slot, image)?;
                        self.state.pj.planes.forget(slot);
                        self.state.scene.remove(slot);
                        self.state.scene.set_sprite(slot, 0, 0);
                        self.state.scene.sprites.get_mut(&slot).unwrap().size =
                            Some(size.map(|n| n as i32));
                        slot
                    } else {
                        0
                    };
                    self.state.put(0x40000000, handle)?;
                }
                Loaded::ThumbCopy(slot, image) => {
                    self.state.pj.thumbnails.set(slot, image)?;
                    self.state.scene.dirty = true;
                }
                Loaded::GraphicWritten => {}
                Loaded::ThumbWritten(ok) => self.state.put(0x40000000, i32::from(ok))?,
            }
            self.pending = None;
            self.clock = None;
        }
        if self.kind == Engine::Pajamas && self.cursor != self.state.pj.cursor {
            if self.state.pj.cursor && !self.cursor_defined {
                let fs = h.storage(self.id)?;
                self.pending = Some(
                    self.pool
                        .as_ref()
                        .context("missing PJADV cursor worker")?
                        .spawn(move |_| Ok(Loaded::Cursor(crate::pj_cursor::definition(&*fs)?)))?,
                );
                return Ok(false);
            }
            let selection = if self.state.pj.cursor {
                json!({"kind":"custom","id":crate::pj_cursor::ID})
            } else {
                json!({"kind":"standard","shape":"default"})
            };
            h.submit_engine(
                self.id,
                1,
                &serde_json::to_vec(&json!({"ui":[{"op":"set_cursor","cursor":selection}]}))?,
            )?;
            self.cursor = self.state.pj.cursor;
        }
        if let Some((slot, job)) = &mut self.sizing {
            let Some((size, frames)) = job.poll_owner()? else {
                return Ok(false);
            };
            let sp = self
                .state
                .scene
                .sprites
                .get_mut(slot)
                .context("lost image slot")?;
            if let Some([x, y, w, h]) = sp.crop {
                ensure!(
                    x as i64 + w as i64 <= size[0] as i64 && y as i64 + h as i64 <= size[1] as i64,
                    "graphic rectangle exceeds image"
                );
            }
            if let Some((frames, cues)) = frames {
                if self.state.pj.scrolls.animation(*slot).is_some() {
                    self.state
                        .pj
                        .scrolls
                        .publish(*slot, size, sp.crop, frames, cues)?;
                } else {
                    self.state.pj.groups.publish(*slot, size, sp.crop, frames)?;
                    self.state.pj.groups.publish_images(*slot, cues)?;
                }
            }
            self.state.pj.validate_sheet(*slot, size)?;
            sp.size = Some(size);
            if self.kind == Engine::Neko {
                self.state.neko.sized(*slot, sp)?;
            }
            if let Some([x, y]) =
                self.state
                    .pj
                    .planes
                    .sized(*slot, size, sp.crop, self.config.canvas)
            {
                let mut pose = sp.pose;
                pose[0] = pose[0]
                    .checked_add(x)
                    .context("PJADV horizontal placement")?;
                pose[1] = pose[1].checked_add(y).context("PJADV vertical placement")?;
                sp.animate(pose, 0)?;
            }
            self.sizing = None;
            self.clock = None;
        }
        if self.program.is_some() {
            return Ok(true);
        }
        if let Some(t) = &mut self.loading {
            if let Some(p) = t.poll_owner()? {
                let pj_boot = self.fresh && self.kind == Engine::Pajamas;
                if self.fresh {
                    self.state.pc = p.start();
                    self.fresh = false;
                }
                self.program = Some(p);
                self.loading = None;
                self.clock = None;
                if pj_boot {
                    let fs = h.storage(self.id)?;
                    self.pending = Some(
                        self.pool
                            .as_ref()
                            .context("missing PJ system worker")?
                            .spawn(move |_| {
                                Ok(Loaded::PjSlot(
                                    pajamas::slots::Request::ReadSystem.run(&*fs)?,
                                ))
                            })?,
                    );
                    return Ok(false);
                }
                return Ok(true);
            }
        } else {
            let fs = h.storage(self.id)?;
            let mut c = self.config.clone();
            if self.kind == Engine::Neko {
                if let Some(name) = &self.state.neko.script {
                    c.entry = self.resource(h, name, &[""])?;
                }
                self.state.neko.flow = c.entry.to_ascii_lowercase().split('/').any(|v| v == "flow");
            }
            let macro_path = if self.kind == Engine::Neko && self.state.neko.flow {
                self.find_resource(h, "macrolist.ini", &["cfg"])?
            } else {
                None
            };
            let init_path = if self.kind == Engine::Neko && !self.state.neko.flow {
                self.find_resource(h, "init.ini", &["cfg"])?
            } else {
                None
            };
            let weather = self.weather.clone();
            let kind = self.kind;
            if self.pool.is_none() {
                self.pool = Some(TaskPool::new(kind.id(), 1, 2)?);
            }
            self.loading = Some(self.pool.as_ref().unwrap().spawn(move |_| {
                let bytes = read(&*fs, &c.entry)?;
                Ok(match kind {
                    Engine::Pajamas => {
                        let mut script = pajamas::Script::new(
                            bytes,
                            c.text
                                .as_ref()
                                .map(|n| read(&*fs, n))
                                .transpose()?
                                .unwrap_or_default(),
                            c.names
                                .as_ref()
                                .map(|n| read(&*fs, n))
                                .transpose()?
                                .unwrap_or_default(),
                        )?;
                        for root in std::iter::once("").chain(c.roots.iter().map(String::as_str)) {
                            if let Some(name) = fs.list(Mount::Asset, root)?.into_iter().find(|f| {
                                f.eq_ignore_ascii_case("graphic.def")
                                    || f.eq_ignore_ascii_case("graphic.bin")
                            }) {
                                let path = if root.is_empty() {
                                    name
                                } else {
                                    format!("{root}/{name}")
                                };
                                script = script.definitions(&read(&*fs, &path)?)?;
                                break;
                            }
                        }
                        for root in std::iter::once("").chain(c.roots.iter().map(String::as_str)) {
                            if let Some(name) = fs
                                .list(Mount::Asset, root)?
                                .into_iter()
                                .find(|f| f.eq_ignore_ascii_case("bgm.ini"))
                            {
                                let path = if root.is_empty() {
                                    name
                                } else {
                                    format!("{root}/{name}")
                                };
                                script.music_table(&read(&*fs, &path)?)?;
                                break;
                            }
                        }
                        let mut needed = script.layer_definitions()?;
                        let mut total = 0usize;
                        for root in std::iter::once("").chain(c.roots.iter().map(String::as_str)) {
                            if needed.is_empty() {
                                break;
                            }
                            for file in fs.list(Mount::Asset, root)? {
                                let lower = file.to_ascii_lowercase();
                                let Some(key) = lower.strip_suffix(".def") else {
                                    continue;
                                };
                                if !needed.remove(key) {
                                    continue;
                                }
                                let path = if root.is_empty() {
                                    file
                                } else {
                                    format!("{root}/{file}")
                                };
                                let asset = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                                let bytes = read_all(asset.as_ref(), 65536)?;
                                total += bytes.len();
                                ensure!(total <= 8 << 20, "PJADV layer definition budget");
                                script.layer_definition(key, &bytes)?;
                            }
                        }
                        script.fonts = crate::pj_text::Fonts::load(&*fs, &c.roots)?;
                        script.screen_size = c.canvas;
                        script.star = crate::pajamas::screen::Stars::load(&*fs, &c.roots)?;
                        script.load_sheets(&*fs, &c.roots)?;
                        script.load_playlists(&*fs, &c.roots)?;
                        script.load_extensions(&*fs, &c.roots)?;
                        Program::Pajamas(script)
                    }
                    Engine::Neko => Program::Neko(neko::Script::load(
                        bytes,
                        &*fs,
                        macro_path.as_deref(),
                        init_path.as_deref(),
                        &weather,
                        &c.entry,
                        &c.roots,
                    )?),
                })
            })?);
        }
        Ok(false)
    }
    fn resource(&self, h: &mut dyn HostServices, name: &str, folders: &[&str]) -> Result<String> {
        self.find_resource(h, name, folders)?
            .with_context(|| format!("missing resource {name}"))
    }
    fn find_resource(
        &self,
        h: &mut dyn HostServices,
        name: &str,
        folders: &[&str],
    ) -> Result<Option<String>> {
        let fs = h.storage(self.id)?;
        let name = name.replace('\\', "/");
        VfsPath::new(Mount::Asset, &name)?;
        for root in std::iter::once("").chain(self.config.roots.iter().map(String::as_str)) {
            'dir: for &folder in folders {
                let mut path = String::new();
                for part in root
                    .split('/')
                    .chain([folder])
                    .chain(name.split('/'))
                    .filter(|s| !s.is_empty())
                {
                    let entries = match fs.list(Mount::Asset, &path) {
                        Ok(v) => v,
                        Err(Error::NotFound) => continue 'dir,
                        Err(e) => return Err(e.into()),
                    };
                    let Some(actual) = entries.into_iter().find(|v| v.eq_ignore_ascii_case(part))
                    else {
                        continue 'dir;
                    };
                    if !path.is_empty() {
                        path.push('/');
                    }
                    path += &actual;
                }
                return Ok(Some(path));
            }
        }
        Ok(None)
    }
    fn with_extensions(
        &self,
        h: &mut dyn HostServices,
        name: &str,
        folders: &[&str],
        extensions: &[&str],
    ) -> Result<Option<String>> {
        if let Some(path) = self.find_resource(h, name, folders)? {
            return Ok(Some(path));
        }
        if !name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name)
            .contains('.')
        {
            for extension in extensions {
                if let Some(path) =
                    self.find_resource(h, &format!("{name}.{extension}"), folders)?
                {
                    return Ok(Some(path));
                }
            }
        }
        Ok(None)
    }
    fn edges(&mut self, f: InputFrame) -> u64 {
        let keys = f.buttons_pressed | (f.buttons_down & !self.down);
        self.down = f.buttons_down;
        keys
    }
    fn submit_layers(&mut self, h: &mut dyn HostServices, next: Layers) -> Result<()> {
        let mut ops = vec![];
        for (id, layer) in &next {
            if self.shown.get(id) != Some(layer) {
                ops.push(json!({"op":"put","layer":layer}))
            }
        }
        for id in self.shown.keys() {
            if !next.contains_key(id) {
                ops.push(json!({"op":"remove","id":id}))
            }
        }
        if !ops.is_empty() {
            h.submit_engine(self.id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
        }
        if self.kind == Engine::Neko {
            self.state.neko.release_active();
            self.state.neko.finish_sand_frame(&self.state.scene);
        }
        self.shown = next;
        Ok(())
    }
    fn neko_title_assets(
        &mut self,
        h: &mut dyn HostServices,
        names: Vec<String>,
        init: Option<String>,
    ) -> Result<()> {
        let files = names
            .into_iter()
            .map(|name| self.resource(h, &name, &[""]))
            .collect::<Result<Vec<_>>>()?;
        let fs = h.storage(self.id)?;
        let probe = self.state.neko.has_last_index();
        let load = self.state.neko.loading_data_page();
        self.pending = Some(self.pool.as_ref().context("missing title worker")?.spawn(
            move |_| {
                let mut sizes = Vec::with_capacity(files.len());
                let mut paths = Vec::with_capacity(files.len());
                for file in files {
                    sizes.push(neko::size(&*fs, &file)?);
                    paths.push(neko::ContextState::flow_image(&*fs, file)?);
                }
                if let Some(init) = init {
                    let (_, music) = neko::ContextState::title_config(&read(&*fs, &init)?, false)?;
                    let history = probe
                        && neko::ContextState::has_history_slot(|path| fs.open_read(path).is_ok())?;
                    Ok(Loaded::NekoReturn(paths, sizes, music, history))
                } else {
                    let occupied = if load {
                        neko::ContextState::data_slots(|name| {
                            match fs.metadata(Mount::Save, name) {
                                Ok(m) => Ok(m.is_some_and(|entry| !entry.is_directory)),
                                Err(crysirror_core::Error::NotFound) => Ok(false),
                                Err(e) => Err(e.into()),
                            }
                        })?
                    } else {
                        [0; 11]
                    };
                    Ok(Loaded::NekoTitlePage(paths, sizes, occupied))
                }
            },
        )?);
        Ok(())
    }
    fn neko_image(&self, h: &mut dyn HostServices, name: &str) -> Result<String> {
        let path = self.resource(h, name, &[""])?;
        neko::ContextState::flow_image(&*h.storage(self.id)?, path)
    }
    fn load_picture(&mut self, h: &mut dyn HostServices, slot: i32, name: String) -> Result<()> {
        let path = match self.resource(h, &name, &["graph", ""]) {
            Err(_) if self.kind == Engine::Pajamas && !name.contains('.') => {
                self.resource(h, &format!("{name}.epa"), &["graph", ""])?
            }
            other => other?,
        };
        if self.kind == Engine::Neko
            && self.state.neko.fx.wants_outline(slot)
            && let Some((stem, ext)) = name.rsplit_once('.')
            && let Some(outline) =
                self.find_resource(h, &format!("{stem}_ol.{ext}"), &["graph", ""])?
        {
            let fs = h.storage(self.id)?;
            let size = neko::size(&*fs, &outline)?;
            self.state.neko.fx.outline(
                slot,
                neko::ContextState::flow_image(&*fs, outline)?,
                Some(size),
            );
            if let Some(sidecar) = self.find_resource(h, &format!("{stem}.txt"), &["graph", ""])? {
                self.state.neko.fx.bind_aura(slot, &read(&*fs, &sidecar)?)?;
            }
        }
        if self.state.scene.sprites.contains_key(&slot) {
            let fs = h.storage(self.id)?;
            let source = path.clone();
            let animation = self
                .state
                .pj
                .groups
                .animation(slot)
                .or_else(|| self.state.pj.scrolls.animation(slot))
                .map(|name| self.resource(h, name, &["graph", ""]))
                .transpose()?;
            self.sizing = Some((
                slot,
                self.pool.as_ref().unwrap().spawn(move |_| {
                    let frames = animation
                        .map(|name| crate::pj_buttons::button_frames(&read(&*fs, &name)?))
                        .transpose()?;
                    Ok((neko::size(&*fs, &source)?, frames))
                })?,
            ));
        }
        let path = if self.kind == Engine::Neko && self.state.neko.fx.is_sequence(slot) {
            self.state
                .neko
                .fx
                .bind_sequence(slot, &*h.storage(self.id)?, &path)?
        } else if self.kind == Engine::Neko {
            // Size the BMP above. At draw time ALP supplies its per-pixel opacity.
            neko::ContextState::flow_image(&*h.storage(self.id)?, path)?
        } else {
            path
        };
        self.state.scene.pictures.insert(slot, path);
        self.state.scene.dirty = true;
        Ok(())
    }
    fn load_pj_children(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        while let Some(Program::Pajamas(script)) = &self.program {
            if let Some((slot, name)) = self.state.pj.object_image() {
                let path = if let Some(n) = &name {
                    self.resource(h, n, &["graph", ""])?
                } else {
                    self.state
                        .scene
                        .pictures
                        .get(&slot)
                        .context("missing ANM1 destination")?
                        .clone()
                };
                self.decode_graphic(h, path, GraphicTarget::ObjectAnim(slot, name))?;
                return Ok(false);
            }
            let Some(output) = script.pending_object(&mut self.state)? else {
                break;
            };
            let Output::Picture(slot, name) = output else {
                bail!("expected PJADV child picture");
            };
            self.load_picture(h, slot, name)?;
            if self.sizing.is_some() {
                return Ok(false);
            }
        }
        if self.kind == Engine::Pajamas {
            for cue in self.state.pj.object_sounds()? {
                self.start_sound(h, cue)?;
            }
        }
        Ok(true)
    }
    fn load_mark(
        &mut self,
        h: &mut dyn HostServices,
        id: usize,
        name: String,
        origin: [i32; 2],
        atlas: Option<crate::pj_mark::Atlas>,
    ) -> Result<()> {
        let path = self.resource(h, &name, &["graph", "graphic", ""])?;
        let fs = h.storage(self.id)?;
        if name.to_ascii_lowercase().ends_with(".def") {
            self.pending = Some(
                self.pool
                    .as_ref()
                    .context("missing definition worker")?
                    .spawn(move |_| Ok(Loaded::MarkDefinition(id, read(&*fs, &path)?)))?,
            );
            return Ok(());
        }
        let Some(Program::Pajamas(script)) = &self.program else {
            bail!("missing PJADV script for wait animation");
        };
        let limit = script.mark_blend_limit();
        self.pending = Some(
            self.pool
                .as_ref()
                .context("missing indicator worker")?
                .spawn(move |_| {
                    let mark =
                        crate::pj_mark::Mark::read_bound(&read(&*fs, &path)?, origin, atlas)?;
                    mark.check_blends(limit)?;
                    Ok(Loaded::WaitMark(id, mark))
                })?,
        );

        Ok(())
    }

    fn pj_gain(&mut self, h: &mut dyn HostServices, bus: usize) -> Result<()> {
        let pj = &self.state.pj;
        for channel in [0, 1, 6].into_iter().chain(pj.active_effects()) {
            if pj.mixer(channel) == bus
                && (self.audio.is_pending(channel) || h.audio_playing(self.id, channel)?)
            {
                self.audio.gain(h, channel, pj.gain(channel), 0.)?;
            }
        }
        Ok(())
    }
    fn start_sound(&mut self, h: &mut dyn HostServices, effect: Output) -> Result<()> {
        match effect {
            Output::PjMusic(channel, ref name, looping, _)
            | Output::Audio(channel, ref name, looping)
            | Output::Pan(channel, ref name, looping, ..)
            | Output::Sound(channel, ref name, looping, ..) => {
                if self.kind == Engine::Neko {
                    self.state.neko.channels.insert(channel);
                    self.state.neko.pans.remove(&channel);
                }
                if self.kind == Engine::Pajamas && channel == 1 {
                    if !self.state.pj.prepare_voice(name) {
                        return Ok(());
                    }
                    if let Some(fade) = self.state.pj.stop_before_voice() {
                        self.audio.stop(h, 1, fade as f32)?;
                    }
                }
                let (gain, pan, fade_ms) = match effect {
                    Output::PjMusic(_, _, _, ms) => (self.state.pj.gain(channel), 0.5, ms as f32),
                    Output::Sound(_, _, _, v, p, f) => {
                        (v as f32 / 100., (p + 100) as f32 / 200., f as f32)
                    }
                    Output::Pan(_, _, _, pan) => (
                        self.state.pj.gain(channel),
                        (pan + 10000) as f32 / 20000.,
                        0.,
                    ),
                    _ => (self.state.pj.gain(channel), 0.5, 0.),
                };
                let (bus, folder) = match channel {
                    6 if self.kind == Engine::Pajamas => (PcmBus::Voice, "voice"),
                    2.. if self.kind == Engine::Pajamas => (PcmBus::Sfx, "se"),
                    0 | 256..=511 => (PcmBus::Music, "bgm"),
                    1 | 512..=767 => (PcmBus::Voice, "voice"),
                    _ => (PcmBus::Sfx, "se"),
                };
                let mut intro = None;
                let file = if let Some(Program::Pajamas(script)) = &self.program {
                    let (track, lead) = if channel == 0 {
                        script.music_files(name)
                    } else {
                        (name.as_str(), None)
                    };
                    if let Some(lead) = lead {
                        let asset = self
                            .with_extensions(h, lead, &[folder, "sound", ""], &["wav", "ogg"])?
                            .with_context(|| format!("missing intro {lead} for {name}"))?;
                        intro = Some(AudioAsset {
                            path: VfsPath::new(Mount::Asset, &asset)?,
                            frame_limit: None,
                        });
                    }
                    self.with_extensions(h, track, &[folder, "sound", ""], &["wav", "ogg"])?
                        .with_context(|| format!("missing audio {track} for {name}"))?
                } else {
                    self.resource(h, name, &[folder, "sound", ""])?
                };
                let path = VfsPath::new(Mount::Asset, &file)?;
                self.audio.begin(
                    h,
                    AudioRequest::PlayAsset {
                        channel,
                        source: AudioAsset {
                            path,
                            frame_limit: None,
                        },
                        intro,
                        parameters: AudioParameters {
                            gain,
                            pan,
                            fade_ms,
                            looping,
                            bus,
                            ..Default::default()
                        },
                    },
                )?;
                if matches!(&self.program,Some(Program::Neko(script)) if script.records_music())
                    && matches!(channel, 256..=511)
                {
                    self.state.neko.chapter.heard(name);
                }
                if self.kind == Engine::Pajamas {
                    if looping {
                        self.state.pj.loops.insert(channel, (name.clone(), pan));
                    } else {
                        self.state.pj.loops.remove(&channel);
                    }
                }
            }
            _ => bail!("expected a sound request"),
        }
        Ok(())
    }
    fn tick(&mut self, h: &mut dyn HostServices, f: InputFrame, budget: u32) -> Result<VmYield> {
        // A detached capture needs presenter frames, but the scenario and
        // the transition clock must not advance while waiting for its pixels.
        if self.state.neko.fx.screen_pending() {
            if !self.state.neko.fx.poll_screen(h, self.id)? {
                return Ok(VmYield::BudgetExhausted);
            }
            return self.present(h, false);
        }
        if !self.ready(h)? || !self.load_pj_children(h)? {
            return Ok(VmYield::BudgetExhausted);
        }
        if let Some(err) = self.audio.poll(h)?.first() {
            bail!("audio {err:?}")
        }
        for (channel, (pan, fade)) in std::mem::take(&mut self.state.neko.pans) {
            if self.audio.is_pending(channel) {
                self.state.neko.pans.insert(channel, (pan, fade));
            } else {
                h.submit_audio(
                    self.id,
                    AudioRequest::SetPan {
                        channel,
                        pan: (pan + 100) as f32 / 200.,
                        fade_ms: fade as f32,
                    },
                )?;
            }
        }
        let now = h.now_ms();
        let dt = now
            .saturating_sub(self.clock.replace(now).unwrap_or(now))
            .min(u32::MAX as u64) as u32;
        use crysirror_core::service::{MediaPhase, MediaRequest};
        const MOVIE: u32 = 1;
        let previous = self.down;
        let mut keys = self.edges(f);
        self.state.neko.anime_skip = f.buttons_down & crysirror_core::service::buttons::CTRL != 0;
        if let Some(dialog) = &mut self.edit {
            let (next, done) = dialog.tick(h, self.id, &mut self.state, f, keys)?;
            if done {
                self.edit = None;
            }
            if let Some(next) = next {
                self.submit_layers(h, next)?;
            }
            return Ok(VmYield::BudgetExhausted);
        }
        if self.kind == Engine::Pajamas {
            self.sync_pj_movies(h)?;
        }
        if self.movie.is_some() {
            match h.media_info(self.id, MOVIE)?.phase {
                MediaPhase::Loading | MediaPhase::Playing => return Ok(VmYield::BudgetExhausted),
                MediaPhase::Failed => bail!("movie decode failed"),
                _ => {
                    h.media_request(self.id, MediaRequest::Stop { id: MOVIE })?;
                    self.movie = None;
                    self.state.scene.dirty = true;
                    keys = 0;
                }
            }
        }
        if self.kind == Engine::Neko
            && !self.audio.is_pending(1)
            && !h.audio_playing(self.id, 1)?
            && let Some(effect) = self.state.neko.next_voice()
        {
            self.start_sound(h, effect)?;
        }
        if self.kind == Engine::Pajamas {
            self.state.pj.prune_effects(|ch| {
                Ok(self.audio.is_pending(ch) || h.audio_playing(self.id, ch)?)
            })?;
            if self
                .state
                .pj
                .voice_active(self.audio.is_pending(1) || h.audio_playing(self.id, 1)?)
                && (self.audio.is_pending(0) || h.audio_playing(self.id, 0)?)
            {
                self.audio.gain(h, 0, self.state.pj.gain(0), 0.)?;
            }
            keys = self
                .state
                .pj
                .filter_choice_keys(&mut self.state.scene, keys);
            if let Some(cue) = self
                .state
                .pj
                .choice_input(&mut self.state.scene, &f, self.config.canvas, keys)
                .or_else(|| self.state.pj.groups.cue.take())
            {
                let file = self
                    .with_extensions(h, &cue, &["se", "sound", ""], &["wav", "ogg"])?
                    .with_context(|| format!("missing selection sound {cue}"))?;
                self.audio.begin(
                    h,
                    AudioRequest::PlayAsset {
                        channel: pajamas::UI_SOUND,
                        source: AudioAsset {
                            path: VfsPath::new(Mount::Asset, &file)?,
                            frame_limit: None,
                        },
                        intro: None,
                        parameters: AudioParameters {
                            bus: PcmBus::Sfx,
                            gain: self.state.pj.gain(pajamas::UI_SOUND),
                            ..Default::default()
                        },
                    },
                )?;
            }
            keys = crate::pj_buttons::Groups::hover(&mut self.state, &f, keys)?;
            keys = pajamas::pj_menu::Menus::input(
                &mut self.state,
                &f,
                keys,
                previous,
                self.config.canvas,
            )?;
            if self.state.scene.waiting && !self.state.scene.choosing {
                keys = self
                    .state
                    .pj
                    .groups
                    .callback_edges(keys, f.buttons_down, previous);
            }
            self.state.pj.input(f.buttons_down);
            if let Some(Program::Pajamas(program)) = &self.program {
                keys = program.history_input(&mut self.state, &f, keys)?;
                if let Some(Output::Picture(slot, name)) =
                    program.controller_tick(&mut self.state, &f)?
                {
                    self.load_picture(h, slot, name)?;
                    if self.sizing.is_some() {
                        return Ok(VmYield::BudgetExhausted);
                    }
                }
            }
            keys = self.state.pj.extra_input(&mut self.state.scene, keys);
            keys = crate::pj_scroll::Scrolls::input(&mut self.state, &f, keys)?;
            if let Some(bus) = self.state.pj.scrolls.take_gain() {
                self.pj_gain(h, bus)?;
            }
            if self.state.scene.waiting && !self.state.scene.choosing {
                self.state.pj.manual_confirm(keys);
            }
            if self.state.pj.auto() && self.state.scene.waiting {
                let pending = self.audio.is_pending(1);
                let voice = if self.state.pj.has_voice && !pending {
                    h.audio_info(self.id, 1)?.and_then(|i| {
                        let frames = i.source_frames?;
                        Some(
                            (frames
                                .saturating_mul(1000)
                                .checked_div(i.source_rate as u64)?)
                            .min(u32::MAX as u64) as u32,
                        )
                    })
                } else {
                    None
                };
                keys = self
                    .state
                    .pj
                    .auto_key(&self.state.scene, keys, dt, pending, voice);
            }
            if self.state.pj.typing.is_none() {
                keys = crate::pj_buttons::Groups::message_input(&mut self.state, &f, keys)?;
            }
            keys = self.state.pj.tick_message(&mut self.state.scene, dt, keys);
            keys = crate::pj_buttons::Groups::event(&mut self.state, keys)?;
            use crysirror_core::service::buttons as b;
            if self.state.pj.skip & 3 != 0 && self.state.scene.waiting && !self.state.scene.choosing
            {
                keys |= b::ENTER;
            }
            let skip =
                self.state.scene.skippable && keys & (b::MOUSE_LEFT | b::ENTER | b::SPACE) != 0;
            let elapsed = if skip { self.state.scene.delay } else { dt };
            self.state.pj.play_time.tick(dt);
            self.state.pj.advance(&mut self.state.scene, elapsed)?;
            for sound in self.state.pj.mark_sounds()? {
                self.start_sound(h, sound)?;
            }
            if let Some(Program::Pajamas(p)) = &self.program {
                let sounds = p.timeline_sounds(&mut self.state.pj)?;
                for sound in sounds {
                    self.start_sound(h, sound)?;
                }
            }
        }
        if !self.load_pj_children(h)? {
            return Ok(VmYield::BudgetExhausted);
        }
        if self.kind == Engine::Neko {
            self.state.neko.canvas = self.config.canvas;
            self.state.neko.advance(&mut self.state.scene, dt);
            if let Some(paths) = self.state.neko.title_page_assets() {
                self.neko_title_assets(h, paths, None)?;
                return Ok(VmYield::BudgetExhausted);
            }
            if let Some(slot) = self.state.neko.resume_slot() {
                bail!(
                    "Neko load requires native save slot {}",
                    i64::from(slot) + 80
                );
            }
            if self.state.neko.title_exited() {
                self.state.halted = true;
                return self.present(h, false);
            }
            if let Some(main) = self.state.neko.take_title_start() {
                let init = self.resource(h, "init.ini", &["cfg"])?;
                let (entry, _) =
                    neko::ContextState::title_config(&read(&*h.storage(self.id)?, &init)?, main)?;
                self.state.neko.script = Some(entry);
                self.state.scene = Default::default();
                self.state.pc = 0;
                self.program = None;
                self.fresh = true;
                return Ok(VmYield::BudgetExhausted);
            }
            if self.state.neko.fx.sequence_dirty() {
                self.state
                    .neko
                    .fx
                    .refresh_sequences(&mut self.state.scene, &*h.storage(self.id)?)?;
            }
            for cue in self.state.neko.fx.take_sounds() {
                self.start_sound(h, cue)?;
            }
        }
        self.state.scene.animate(dt);
        let s = &mut self.state;
        if self.kind == Engine::Neko
            && s.neko.chapter.music_active()
            && !self.audio.is_pending(0)
            && !h.audio_playing(self.id, 0)?
        {
            s.neko.chapter.music_ended();
        }
        let mut explicit_present = false;
        if s.pj.typing.is_none()
            && (self.kind != Engine::Neko || s.neko.chapter.tick(&mut s.scene, &f, keys))
            && (self.kind != Engine::Neko || s.neko.flow_input(&mut s.scene, &f, keys)?)
            && {
                let choosing = s.scene.choosing;
                let advance = s
                    .scene
                    .resume(dt, &f, keys, self.config.canvas, &mut s.pc)?;
                if choosing && !s.scene.choosing && self.kind == Engine::Pajamas {
                    s.pj.commit_choice(s.scene.selected)?;
                }
                advance
            }
        {
            if self.kind == Engine::Pajamas {
                crate::pj_buttons::Groups::dispatch(&mut self.state, &f, keys)?;
            }
            for _ in 0..budget.min(4096) {
                if self.state.halted
                    || self.state.pj.typing.is_some()
                    || self.state.scene.blocked()
                    || self.state.neko.fx.blocked()
                {
                    break;
                }
                let at = self.state.pc;
                let effect = self
                    .program
                    .as_ref()
                    .unwrap()
                    .step(&mut self.state)
                    .with_context(|| format!("script {} at {at:#x}", self.state.module))?;
                self.state.ops = self.state.ops.saturating_add(1);
                if self.kind == Engine::Pajamas
                    && let Some(name) = self.state.pj.weather.pending()
                {
                    let path = self.resource(h, name, &["graph", ""])?;
                    let size = h.image_size(self.id, &path)?;
                    self.state.pj.weather.bind(path, size, self.config.canvas)?;
                }
                match effect {
                    Output::Continue => {}
                    Output::PjVoicePlaying(matches) => {
                        let yes =
                            matches && (self.audio.is_pending(1) || h.audio_playing(self.id, 1)?);
                        self.state.put(0x40000000, i32::from(yes))?;
                    }
                    Output::PjStopSelected(channels, ms) => {
                        for channel in channels {
                            self.state.pj.loops.remove(&channel);
                            self.audio.stop(h, channel, ms as f32)?;
                        }
                    }
                    Output::PjVoicePause(paused) => self.audio.pause(h, 1, paused, 0.)?,
                    Output::PjSlot(req) => {
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing save worker")?
                                .spawn(move |_| Ok(Loaded::PjSlot(req.run(&*fs)?)))?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::WarpPointer([x, y]) => match h.warp_pointer(self.id, x, y) {
                        Ok(()) | Err(Error::Unsupported(_)) => {}
                        Err(e) => return Err(e.into()),
                    },
                    Output::PjEdit(mut dialog) => {
                        let next = dialog.open(h, self.id, self.config.canvas, &self.shown)?;
                        self.edit = Some(dialog);
                        self.submit_layers(h, next)?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::NekoSlash(name, sound) => {
                        let path = self.neko_image(h, &name)?;
                        self.state.neko.fx.slash_path = Some(path);
                        let mut paths = self
                            .state
                            .neko
                            .fx
                            .slash_assets()
                            .into_iter()
                            .map(|name| self.resource(h, &name, &[""]))
                            .collect::<Result<Vec<_>>>()?;
                        let fs = h.storage(self.id)?;
                        if sound.is_empty() {
                            let raw = self.resource(h, &name, &[""])?;
                            self.state.neko.fx.slash_sizes(&*fs, &raw, &paths)?;
                            let flares = paths.get(4..6).context("missing slash flare pair")?;
                            self.state.neko.fx.slash_flare_size([
                                neko::size(&*fs, &flares[0])?,
                                neko::size(&*fs, &flares[1])?,
                            ])?;
                        }
                        for path in &mut paths {
                            *path = neko::ContextState::flow_image(&*fs, std::mem::take(path))?;
                        }
                        self.state.neko.fx.bind_slash_assets(paths)?;
                        if !sound.is_empty() {
                            let se = self.resource(h, &sound, &[""])?;
                            self.audio.begin(
                                h,
                                AudioRequest::PlayAsset {
                                    channel: 1024,
                                    source: AudioAsset {
                                        path: VfsPath::new(Mount::Asset, &se)?,
                                        frame_limit: None,
                                    },
                                    intro: None,
                                    parameters: AudioParameters {
                                        gain: 1.,
                                        pan: 0.5,
                                        bus: PcmBus::Sfx,
                                        ..Default::default()
                                    },
                                },
                            )?;
                        }
                    }
                    Output::NekoPanel(_) | Output::NekoChapter(_) => {
                        let chapter = matches!(&effect, Output::NekoChapter(_));
                        let mut paths = match effect {
                            Output::NekoPanel(v) | Output::NekoChapter(v) => v,
                            _ => unreachable!(),
                        };
                        for (i, p) in paths.iter_mut().enumerate() {
                            if i == 2 && !chapter {
                                if !p.is_empty() {
                                    *p = self.find_resource(h, p, &[""])?.unwrap_or_default();
                                }
                            } else {
                                *p = self.resource(h, p, &[""])?;
                            }
                        }
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing slide panel worker")?
                                .spawn(move |_| {
                                    let mut sizes = [[0; 2]; 3];
                                    for (path, size) in paths.iter_mut().zip(&mut sizes) {
                                        if !path.is_empty() {
                                            *size = neko::size(&*fs, path)?;
                                            *path = neko::ContextState::flow_image(
                                                &*fs,
                                                std::mem::take(path),
                                            )?;
                                        }
                                    }
                                    Ok(if chapter {
                                        Loaded::NekoChapter(paths, sizes)
                                    } else {
                                        Loaded::NekoPanel(paths, sizes)
                                    })
                                })?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::NekoChoice(name) => {
                        let path = self.resource(h, &name, &[""])?;
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing selection worker")?
                                .spawn(move |_| {
                                    let size = neko::size(&*fs, &path)?;
                                    let path = neko::ContextState::flow_image(&*fs, path)?;
                                    Ok(Loaded::NekoChoice(
                                        path,
                                        size,
                                        neko::ContextState::choice_names(&*fs)?,
                                    ))
                                })?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::NekoReturn(view) => {
                        let init = self.resource(h, "init.ini", &["cfg"])?;
                        self.neko_title_assets(
                            h,
                            neko::ContextState::return_assets(view)?,
                            Some(init),
                        )?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::NekoCredits => {
                        let fs = h.storage(self.id)?;
                        self.pending =
                            Some(self.pool.as_ref().context("missing staff worker")?.spawn(
                                move |_| {
                                    Ok(Loaded::NekoCredits(neko::ContextState::credit_names(&*fs)?))
                                },
                            )?);
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::Frame => break,
                    Output::Present => {
                        explicit_present = true;
                        break;
                    }
                    Output::NekoParticles(slot, names) => {
                        let fs = h.storage(self.id)?;
                        let mut paths = Vec::with_capacity(names.len());
                        let mut sizes = Vec::with_capacity(names.len());
                        for name in names {
                            let path = self.resource(h, &name, &["graph", ""])?;
                            sizes.push(neko::size(&*fs, &path)?.map(|v| v as u32));
                            paths.push(neko::ContextState::flow_image(&*fs, path)?);
                        }
                        self.state.neko.fx.bind_particles(slot, paths, sizes)?;
                        self.state.scene.dirty = true;
                    }
                    Output::NekoText(slot) => {
                        self.state
                            .neko
                            .measure_text(h, slot, &mut self.state.scene)?
                    }
                    Output::NekoMovie(slot, name) => {
                        let mut asset = self.find_resource(h, &name, &["movie", ""])?;
                        if asset.is_none() && name.ends_with(".wmv") {
                            asset = self.find_resource(
                                h,
                                name.trim_end_matches(".wmv"),
                                &["movie", ""],
                            )?;
                        }
                        let asset = asset.with_context(|| format!("missing Neko movie {name}"))?;
                        self.state.neko.begin_movie(h, self.id, slot, asset)?;
                        self.state.scene.dirty = true;
                        break;
                    }
                    Output::Switch | Output::EnterScript => {
                        // A zero return address can be the caller's end sentinel.
                        self.fresh = matches!(effect, Output::EnterScript);
                        self.program = None;
                        break;
                    }
                    Output::Transition(kind, ms) if self.kind == Engine::Neko => {
                        self.state.neko.prepare_entry_maps(
                            h,
                            self.id,
                            &mut self.retire,
                            &self.state.scene,
                        )?;
                        self.state.neko.media_transition(
                            &mut self.state.scene,
                            kind,
                            ms,
                            &self.shown,
                        );
                    }
                    Output::Transition(kind, ms) => self.state.pj.ui.text_transition(
                        &mut self.state.scene,
                        kind,
                        ms,
                        &self.shown,
                    ),
                    Output::MaskTransition(name, ms) => {
                        let asset = if name.contains('.') {
                            self.resource(h, &name, &["graph", ""])?
                        } else {
                            self.with_extensions(h, &name, &["graph", ""], &["epa", "tga"])?
                                .with_context(|| format!("missing PJADV transition map {name}"))?
                        };
                        self.state
                            .pj
                            .ui
                            .text_transition(&mut self.state.scene, 1, ms, &self.shown);
                        self.state.scene.mask = Some(asset);
                    }
                    Output::Wipe(name, ms) => {
                        let mask = self.resource(h, &name, &[""])?;
                        self.state.neko.prepare_entry_maps(
                            h,
                            self.id,
                            &mut self.retire,
                            &self.state.scene,
                        )?;
                        self.state
                            .neko
                            .media_transition(&mut self.state.scene, 2, ms, &self.shown);
                        self.state.scene.mask = Some(mask);
                    }
                    Output::Stop(channel, fade) => {
                        self.state.pj.loops.remove(&channel);
                        self.state.neko.channels.remove(&channel);
                        self.state.neko.pans.remove(&channel);
                        self.audio.stop(h, channel, fade as f32)?;
                    }
                    Output::PjGain(bus) => self.pj_gain(h, bus)?,
                    Output::StopEffects(ms) => {
                        self.state.pj.loops.retain(|&ch, _| ch == 0);
                        for channel in self.state.pj.active_effects() {
                            self.audio.stop(h, channel, ms as f32)?;
                        }
                    }
                    Output::StopGroup(base, fade) => {
                        let g = &mut self.state.neko;
                        for channel in g.channels.clone() {
                            if base == 0
                                || (channel & !255) == base
                                || (base == 512 && channel == 1)
                            {
                                self.audio.stop(h, channel, fade as f32)?;
                                g.channels.remove(&channel);
                                g.pans.remove(&channel);
                            }
                        }
                    }
                    Output::Mix(channel, volume, level, fade) => {
                        if volume {
                            self.audio
                                .gain(h, channel, level as f32 / 100., fade as f32)?;
                        } else if self.audio.is_pending(channel) {
                            self.state.neko.pans.insert(channel, (level, fade));
                        } else {
                            h.submit_audio(
                                self.id,
                                AudioRequest::SetPan {
                                    channel,
                                    pan: (level + 100) as f32 / 200.,
                                    fade_ms: fade as f32,
                                },
                            )?;
                        }
                    }
                    Output::NekoMusicPause(paused) | Output::PjMusicPause(paused) => {
                        self.audio.pause(h, 0, paused, 0.)?
                    }
                    Output::PjMusic(..)
                    | Output::Audio(..)
                    | Output::Pan(..)
                    | Output::Sound(..) => self.start_sound(h, effect)?,
                    Output::Sand(args) => {
                        let mut paths = [String::new(), String::new(), String::new()];
                        for (i, path) in paths.iter_mut().enumerate() {
                            *path = self.neko_image(h, &format!("parts/0_000_{i:03}.bmp"))?;
                        }
                        self.state
                            .neko
                            .set_sand(Some(neko::Sand::start(paths, args)?));
                        self.state.scene.dirty = true;
                    }
                    Output::ThumbRead(slot, index, blank) => {
                        let dimensions = self.state.pj.thumbnail_size.unwrap_or([160, 90]);
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing thumbnail worker")?
                                .spawn(move |_| {
                                    Ok(Loaded::Thumbnail(
                                        slot,
                                        pj_thumb::load(&*fs, index, blank, dimensions)?,
                                    ))
                                })?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::ThumbWrite(slot, index) => {
                        let Some(image) = self.state.pj.thumbnails.0.get(&slot).cloned() else {
                            ensure!(
                                !self.state.scene.pictures.contains_key(&slot),
                                "writing ordinary picture as thumbnail is unsupported"
                            );
                            self.state.put(0x40000000, 0)?;
                            continue;
                        };
                        let path = pj_thumb::path(index)?;
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing thumbnail worker")?
                                .spawn(move |_| {
                                    let data = pj_thumb::encode(&image)?;
                                    Ok(Loaded::ThumbWritten(fs.write_atomic(&path, &data).is_ok()))
                                })?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::GraphicWrite(handle, index) => {
                        let writer = self.state.pj.graphic.writer(handle)?;
                        let dimensions = self.state.pj.thumbnail_size.unwrap_or([160, 90]);
                        let fs = h.storage(self.id)?;
                        self.pending = Some(
                            self.pool
                                .as_ref()
                                .context("missing thumbnail worker")?
                                .spawn(move |_| {
                                    writer.write(&*fs, index, dimensions)?;
                                    Ok(Loaded::GraphicWritten)
                                })?,
                        );
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::GraphicTransfer(path, op) => {
                        self.decode_graphic(h, path, GraphicTarget::Transfer(op))?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::ObjectCopy(handle, dest) => {
                        let pj = &mut self.state.pj;
                        let slot = pj.planes.slot(dest);
                        if pj.graphic.copy_to(&mut pj.thumbnails, handle, slot)? {
                            self.state.scene.dirty = true;
                            continue;
                        }
                        if let Some(path) = self.state.scene.pictures.get(&slot).cloned() {
                            if pj.graphic.contains(handle) {
                                let op = pajamas::graphic::Transfer::Write { id: handle, slot };
                                self.decode_graphic(h, path, GraphicTarget::Transfer(op))?;
                                return Ok(VmYield::BudgetExhausted);
                            }
                            ensure!(
                                !pj.objects.contains_key(&handle),
                                "graphic not restored for layer copy"
                            );
                        }
                        let Some(path) = pj.objects.get(&handle).cloned() else {
                            continue;
                        };
                        if !pj.thumbnails.0.contains_key(&slot) {
                            continue;
                        }
                        let size = h.image_size(self.id, &path)?;
                        let input = ImageInput::Asset {
                            path,
                            size,
                            fingerprint: None,
                        };
                        let job = h
                            .image_metadata(self.id)?
                            .begin_process(input, Arc::from(&b"[]"[..]))?;
                        self.thumb_job = Some((GraphicTarget::Thumb(slot), job));
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::GraphicText(run) => {
                        let job = run.begin(h, self.id)?;
                        self.thumb_job = Some((GraphicTarget::Text(run), job));
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::PjCapture(req) => {
                        let canvas = self.config.canvas;
                        let mut layers = self.picture_layers(h, canvas)?;
                        self.state.pj.decorate(&self.state.scene, &mut layers);
                        let mut pending =
                            Box::new(pajamas::capture::Pending::new(req, canvas, layers)?);
                        let job = pending.next(h, self.id, &mut self.retire)?;
                        self.thumb_job = Some((GraphicTarget::Capture(pending), job));
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::GraphicStamp(handle, name, x, y) => {
                        let Some(path) =
                            self.with_extensions(h, &name, &["graph", ""], &["epa", "tga", "bmp"])?
                        else {
                            // 460026..460068: missing stamps leave the destination and RET alone.
                            continue;
                        };
                        self.decode_graphic(h, path, GraphicTarget::Stamp(handle, [x, y]))?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::GraphicObject(handle, name) => {
                        // LYRSADV 0x4541e9 tries .epa then .tga and .bmp for a
                        // graphic with neither an explicit suffix nor a definition.
                        let Some(path) =
                            self.with_extensions(h, &name, &["graph", ""], &["epa", "tga", "bmp"])?
                        else {
                            self.state.put(0x40000000, 0)?;
                            continue;
                        };
                        ensure!(
                            self.state.pj.objects.len() < 4096
                                || self.state.pj.objects.contains_key(&handle),
                            "graphic object limit"
                        );
                        self.decode_graphic(h, path.clone(), GraphicTarget::Object(handle, path))?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::FieldRegister(file, args) => {
                        if let Some(path) =
                            self.with_extensions(h, &file, &["graph", ""], &["epa", "tga", "bmp"])?
                        {
                            let size = h.image_size(self.id, &path)?;
                            self.state.pj.register_emitter(file, path, size, &args)?;
                            self.state.put(0x40000000, args[0])?;
                        } else {
                            self.state.put(0x40000000, 0)?;
                        }
                    }
                    Output::Foreground(foreground) => h.submit_engine(
                        self.id,
                        1,
                        &serde_json::to_vec(
                            &json!({"ui":[{"op":"set_window_foreground","foreground":foreground}]}),
                        )?,
                    )?,
                    Output::PjWindow(cmd) => h.submit_engine(self.id, 1, &cmd.commands()?)?,
                    Output::Fullscreen(set) => {
                        let current = h.window_fullscreen(self.id)?.unwrap_or(false);
                        if let Some(enabled) = set {
                            if enabled != current {
                                h.submit_engine(
                                    self.id,
                                    1,
                                    &serde_json::to_vec(
                                        &json!({"ui":[{"op":"set_fullscreen","enabled":enabled}]}),
                                    )?,
                                )?;
                            }
                        } else {
                            self.state
                                .put(0x40000000, if current { i32::MIN } else { 0 })?;
                        }
                    }
                    Output::Movie(name, stop_music) => {
                        if stop_music {
                            self.audio.stop(h, 0, 0.)?;
                            self.state.pj.loops.remove(&0);
                        }
                        // tsadv 0x4034d0 returns to the caller on an absent
                        // movie. Keep decode and I/O failures observable.
                        if let Some(asset) = self.find_resource(h, &name, &["movie", ""])? {
                            let path = h.media_request(
                                self.id,
                                MediaRequest::Play {
                                    id: MOVIE,
                                    asset,
                                    looping: false,
                                    audio: true,
                                    gain: self.state.pj.movie_gain(),
                                },
                            )?;
                            self.movie = Some(path.relative().to_string());
                            self.state.scene.dirty = true;
                            break;
                        }
                    }
                    Output::StopMovie => {
                        if self.movie.take().is_some() {
                            h.media_request(self.id, MediaRequest::Stop { id: MOVIE })?;
                            self.state.scene.dirty = true;
                        }
                    }
                    Output::WaitMark(id, name, origin, atlas) => {
                        self.load_mark(h, id, name, origin, atlas)?;
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::ButtonImages(slot, name, size) => {
                        let path = self.resource(h, &name, &["graph", ""])?;
                        let fs = h.storage(self.id)?;
                        self.pending = Some(self.pool.as_ref().unwrap().spawn(move |_| {
                            Ok(Loaded::ButtonImages(
                                slot,
                                crate::pj_buttons::images(&read(&*fs, &path)?, size)?,
                            ))
                        })?);
                        return Ok(VmYield::BudgetExhausted);
                    }
                    Output::Picture(slot, name) => {
                        self.load_picture(h, slot, name)?;
                        if self.sizing.is_some() {
                            return Ok(VmYield::BudgetExhausted);
                        }
                    }
                }
            }
        }
        if self.pending.is_none()
            && self.sizing.is_none()
            && let Some(Program::Pajamas(script)) = &self.program
            && let Some(Output::Picture(slot, name)) = script.pending_speaker(&mut self.state)?
        {
            self.load_picture(h, slot, name)?;
            return Ok(VmYield::BudgetExhausted);
        }
        if self.pending.is_none()
            && let Some(Program::Pajamas(script)) = &self.program
            && let Some(req) = script.system_flush(&mut self.state)?
        {
            let fs = h.storage(self.id)?;
            self.pending = Some(
                self.pool
                    .as_ref()
                    .context("missing PJ system worker")?
                    .spawn(move |_| Ok(Loaded::PjSlot(req.run(&*fs)?)))?,
            );
            if self.state.halted {
                return Ok(VmYield::BudgetExhausted);
            }
        }
        if self.pending.is_none()
            && let Some(Program::Pajamas(script)) = &self.program
            && let Some(Output::WaitMark(id, name, origin, atlas)) =
                script.wait_mark(&self.state)?
        {
            self.load_mark(h, id, name, origin, atlas)?;
        }
        if self.kind == Engine::Pajamas {
            self.sync_pj_movies(h)?;
        }
        self.present(h, explicit_present)
    }
    fn picture_layers(&mut self, h: &mut dyn HostServices, size: [u32; 2]) -> Result<Layers> {
        // Generated paths are host leases, and never belong in a VM save.
        if self.kind == Engine::Pajamas {
            let thumbs = &self.state.pj.thumbnails.0;
            self.thumb_leases.retain(|slot, (path, _)| {
                if thumbs.contains_key(slot) {
                    true
                } else {
                    self.retire.push(path.clone());
                    false
                }
            });
            for (&slot, image) in thumbs {
                if self
                    .thumb_leases
                    .get(&slot)
                    .is_none_or(|(_, rgba)| !Arc::ptr_eq(rgba, &image.rgba))
                {
                    let [w, ht] = image.size;
                    let path = h
                        .upload_rgba_lease(
                            self.id,
                            0x52000000 + slot as u32,
                            w,
                            ht,
                            image.rgba.clone(),
                        )?
                        .relative()
                        .to_owned();
                    if let Some((old, _)) = self
                        .thumb_leases
                        .insert(slot, (path.clone(), image.rgba.clone()))
                        && old != path
                    {
                        self.retire.push(old);
                    }
                }
                self.state
                    .scene
                    .pictures
                    .insert(slot, self.thumb_leases[&slot].0.clone());
            }
        }
        let mut next = self.state.scene.layers(size);
        self.pj_movies.decorate(&self.state.scene, &mut next);
        for slot in self.thumb_leases.keys() {
            self.state.scene.pictures.remove(slot);
        }
        Ok(next)
    }
    fn present(&mut self, h: &mut dyn HostServices, explicit_present: bool) -> Result<VmYield> {
        if self.state.scene.dirty {
            let size = self.config.canvas;
            let mut next = self.picture_layers(h, size)?;
            if self.kind == Engine::Neko {
                self.state.neko.prepare_entry_maps(
                    h,
                    self.id,
                    &mut self.retire,
                    &self.state.scene,
                )?;
                self.state.neko.draw_sand(&self.state.scene, &mut next);
                self.state
                    .neko
                    .draw_media(&self.state.scene, &mut next, size);
                self.state.neko.decorate(&mut next, size);
                self.state
                    .neko
                    .fx
                    .draw_aura(h, self.id, &mut next, &mut self.retire)?;
                self.state.neko.fx.draw(&mut next, size);
                if !self.state.neko.fx.screen_frame(
                    h,
                    self.id,
                    &mut next,
                    size,
                    self.state.scene.neko_screen_phase(),
                    self.state.scene.mask.as_deref(),
                    &mut self.retire,
                )? {
                    return Ok(VmYield::BudgetExhausted);
                }
                self.state
                    .neko
                    .fx
                    .blur(h, self.id, &mut next, size, &mut self.retire)?;
                self.state.neko.panel.draw(&mut next, size);
                self.state.neko.chapter.draw(&mut next, size);
                self.state.neko.draw_flow(&mut next, size);
            }
            if self.kind == Engine::Pajamas {
                self.state.pj.decorate(&self.state.scene, &mut next);
                crate::pj_mark::publish_blit(
                    &self.state.pj.marks,
                    &mut next,
                    h,
                    self.id,
                    &mut self.mark_lease,
                    &mut self.retire,
                )?;
                self.state.pj.ui.glyphs_presented();
                if let Some(Program::Pajamas(script)) = &mut self.program {
                    script.fonts.finish(h, self.id, &mut next)?;
                    script.star.bind(&mut next)?;
                }
                self.state.pj.weather.decorate(&mut next, size);
                if let Some(asset) = &self.movie {
                    let [w, height] = self.config.canvas;
                    next.insert(800001,json!({"id":800001,"rect":[0,0,w,height],"order":[1000000,0],"paint":{"kind":"image","asset":asset}}));
                }
            }
            if explicit_present && next.is_empty() {
                self.state.scene.dirty = false;
                return Ok(VmYield::BudgetExhausted);
            }
            self.submit_layers(h, next)?;
            self.state.scene.neko_removed_before_capture.clear();
            self.state.scene.dirty = false;
        }
        if self.state.halted {
            self.audio.shutdown(h)?;
            if self.kind == Engine::Pajamas {
                self.clear_pj_movies(h)?;
                self.state.pj.check_external_exit()?;
            }
            return Ok(VmYield::Halted);
        }
        Ok(VmYield::BudgetExhausted)
    }
}
impl VmAdapter for Player {
    fn engine_id(&self) -> &'static str {
        self.kind.id()
    }
    fn snapshot_schema(&self) -> u32 {
        1
    }
    fn preparation_pending(&self) -> bool {
        // A detached render completes through the presenter. Treating it as
        // boot preparation would spin before the first presenter frame.
        if self.state.neko.fx.capture_pending()
            || self.state.neko.fx.screen_pending()
            || matches!(&self.thumb_job, Some((GraphicTarget::Capture(req), _)) if !req.preparing())
        {
            return false;
        }
        self.program.is_none()
            || self.thumb_job.is_some()
            || self.sizing.is_some()
            || self.pending.is_some()
            || self.mark_job.is_some()
    }
    fn step(
        &mut self,
        h: &mut dyn HostServices,
        f: InputFrame,
        budget: u32,
    ) -> crysirror_core::Result<VmYield> {
        self.tick(h, f, budget).map_err(|e| {
            let entry = match self.kind {
                Engine::Neko => self
                    .state
                    .neko
                    .script
                    .as_deref()
                    .unwrap_or(&self.config.entry),
                _ => &self.config.entry,
            };
            Error::Io(format!("{} {}: {e:#}", self.kind.id(), entry))
        })
    }
    fn diagnostics(&self) -> Vec<u8> {
        let s = &self.state;
        let mut value = json!({"module":s.module,"script":s.neko.script,"pc":s.pc,"lines":s.lines,"ops":s.ops,"waiting":s.scene.waiting,"choosing":s.scene.choosing,"halted":s.halted});
        if self.kind == Engine::Neko
            && let Some((kind, step)) = s.scene.neko_screen_phase()
        {
            value["neko_transition"] = json!({"selector":kind,"step_of_1024":step});
        }
        serde_json::to_vec(&value).unwrap_or_default()
    }
    fn snapshot(&self) -> crysirror_core::Result<Vec<u8>> {
        if self.program.is_none()
            || self.movie.is_some()
            || !self.pj_movies.is_empty()
            || self.state.neko.fx.blurring()
            || self.state.neko.fx.screen_pending()
            || self.state.neko.movies_busy()
            || self.state.neko.frozen_entry_maps()
            || self.edit.is_some()
            || self.thumb_job.is_some()
            || self.sizing.is_some()
            || self.pending.is_some()
            || self.mark_job.is_some()
        {
            return Err(Error::Unsupported("script still loading"));
        }
        serde_json::to_vec(&(self.kind, &self.config.entry, self.down, &self.state))
            .map_err(|e| Error::Io(e.to_string()))
    }
    fn restore(&mut self, bytes: &[u8]) -> crysirror_core::Result<()> {
        let (kind, entry, held, mut s): (Engine, String, u64, State) =
            serde_json::from_slice(bytes).map_err(|e| Error::Io(e.to_string()))?;
        if self.edit.is_some()
            || kind != self.kind
            || entry != self.config.entry
            || s.returns.len() > 256
            || s.neko
                .pans
                .iter()
                .any(|(channel, (pan, _))| *channel >= 1024 || !(-100..=100).contains(pan))
            || s.pj.banks.len() > 255
            || !s.pj.valid()
            || !s.pj.context_valid(s.returns.len())
            || s.pj_checkpoint
                .as_ref()
                .is_some_and(|c| kind != Engine::Pajamas || !c.valid())
            || s.pj.objects.len() > 4096
            || s.pj
                .objects
                .values()
                .any(|v| VfsPath::new(Mount::Asset, v).is_err())
            || s.pj.banks.iter().any(|v| !matches!(v.len(), 256 | 1000))
            || s.neko.stack.len() > 64
            || !s.neko.chapter.valid()
            || !s.neko.panel.valid()
            || !s.neko.fx.valid()
            || !s.neko.scene_valid()
            || !s.neko.valid_flow(&s.scene, self.config.canvas)
            || !s.neko.sand_valid()
            || !(if self.kind == Engine::Pajamas {
                s.pj.valid_choice_scene(&s.scene)
            } else {
                s.scene.valid()
            })
            || !(0..=512).contains(&s.size)
            || !(-512..=512).contains(&s.spacing)
        {
            return Err(Error::Unsupported("invalid ADV snapshot"));
        }
        s.scene.dirty = true;
        self.pending = None;
        self.thumb_job = None;
        self.retire.extend(
            std::mem::take(&mut self.thumb_leases)
                .into_values()
                .map(|(path, _)| path),
        );
        self.retire
            .extend(self.mark_lease.take().map(|(path, _)| path));
        self.mark_job = None;
        self.state.neko.discard_entry_maps(&mut self.retire);
        self.state.neko.fx.discard_aura(&mut self.retire);
        self.state.neko.retire_movies(&mut self.remove_media);
        self.pj_movies.retire(&mut self.remove_media);
        self.state.neko.fx.discard_blur(&mut self.retire);
        self.state.neko.fx.discard_screen(&mut self.retire);
        if let Some(Program::Pajamas(script)) = &mut self.program {
            script.fonts.retire(&mut self.retire);
        }
        self.state = s;
        self.fresh = false;
        self.loading = None;
        self.sizing = None;
        self.program = None;
        self.clock = None;
        self.down = held;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::buttons;
    fn loaded() -> Player {
        let config = Config {
            entry: "sample.bin".into(),
            canvas: [800, 600],
            text: None,
            names: None,
            roots: vec![],
        };
        let mut p = Player::new(Engine::Neko, ClientId(1), config);
        p.program = Some(Program::Neko(
            neko::Script::new(crate::tests::neko_bytes()).unwrap(),
        ));
        p.fresh = false;
        p.state.pc = 10;
        p.program.as_ref().unwrap().step(&mut p.state).unwrap();
        p
    }
    #[test]
    fn restore_preserves_held_confirm_and_rejects_wrong_entry() {
        let f = InputFrame {
            buttons_down: buttons::ENTER,
            ..Default::default()
        };
        let mut source = loaded();
        assert_eq!(source.edges(f), buttons::ENTER);
        let saved = source.snapshot().unwrap();
        let mut dst = loaded();
        dst.state.pc = 10;
        dst.config.entry = "other.bin".into();
        assert!(dst.restore(&saved).is_err());
        assert!(!dst.preparation_pending());
        dst.config.entry = "sample.bin".into();
        dst.restore(&saved).unwrap();
        assert!(dst.preparation_pending());
        assert_eq!(dst.state.pc, 3);
        assert!(dst.state.scene.waiting);
        assert_eq!(dst.edges(f), 0);
        dst.edges(InputFrame::default());
        assert_eq!(dst.edges(f), buttons::ENTER);
    }
}
