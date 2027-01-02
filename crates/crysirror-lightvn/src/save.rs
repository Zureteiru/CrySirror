// SPDX-License-Identifier: MPL-2.0
//! CrySirror's portable Light.vn slot file. The client owns the namespace.
//! User saves and settings are written only to the client save mount.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};
use crysirror_scene::layer::{LayerCommand, LayerSpec, LayerSystem};
use expr::Value;
use std::collections::BTreeSet;

const LIMIT: usize = 32 << 20;
fn catalog_path() -> Result<VfsPath> {
    Ok(VfsPath::new(Mount::Save, "lightvn-slots-v1.json")?)
}
fn number(n: i32) -> Result<u16> {
    // Replay galleries use sparse, five-digit IDs. Only occupied slots
    // count towards the catalog budget.
    u16::try_from(n).context("invalid Light.vn slot")
}
fn preview_name(slot: u16) -> String {
    format!("SaveData/lightvn-{slot}.png")
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Action {
    Save(u16, Option<[u32; 2]>),
    Load(u16),
    Delete(u16),
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Saves {
    pub data: BTreeSet<String>,
    #[serde(default)]
    scopes: BTreeMap<String, Scope>,
    #[serde(skip)]
    legacy_numbers: BTreeSet<String>,
    #[serde(default)]
    loaded: bool,
    #[serde(skip)]
    commit_globals: bool,
    #[serde(default)]
    exclude: Option<String>,
    #[serde(default)]
    exclude_thumbnail: Option<String>,
    pub confirm: Option<Action>,
    newlines: bool,
    #[serde(default)]
    automatic: bool,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    points: std::collections::VecDeque<Arc<str>>,
    #[serde(skip)]
    catalog: Option<Arc<Catalog>>,
    #[serde(skip)]
    dirty: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    version: u32,
    project: Config,
    slots: BTreeMap<u16, Entry>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    state: String,
    layers: Vec<LayerSpec>,
    info: BTreeMap<String, String>,
    data: BTreeMap<String, Value>,
    image: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    playback: BTreeMap<String, sound::Playback>,
}
pub(super) enum Pending {
    Startup(Task<[Persistent; 2]>),
    Persist(Task<()>),
    Read(Task<Catalog>, String),
    Screenshot(ImageJob),
    Date(u16, Box<Entry>, clock::Sample),
    Capture(u16, Box<Entry>, [u32; 2], ImageJob),
    Commit(Task<Arc<Catalog>>),
}
fn validate_catalog(c: &Catalog, project: &Config) -> Result<()> {
    ensure!(
        c.version == 1 && c.project == *project,
        "wrong Light.vn slot version or project"
    );
    ensure!(c.slots.len() <= 256, "Light.vn slot count");
    for item in c.slots.values() {
        ensure!(
            item.playback.len() <= 256
                && item.layers.len() <= 2048
                && item.state.len() <= 8 << 20
                && item.data.len() <= 4096,
            "invalid Light.vn slot"
        );
        ensure!(
            item.data.iter().all(|(k, v)| k.len() <= 256
                && match v {
                    Value::Bool(_) => true,
                    Value::Num(x) => x.is_finite(),
                    Value::Text(s) => s.len() <= 65536,
                    _ => false,
                }),
            "invalid saved data variable"
        );
        ensure!(
            item.image.as_ref().is_none_or(|p| p.len() <= 4 << 20
                && crysirror_image::encoded_dimensions_hint(p)
                    .is_some_and(|[w, h]| w > 0 && w <= 1024 && h > 0 && h <= 1024)),
            "invalid save thumbnail"
        );
    }
    Ok(())
}
impl Saves {
    fn trim(&mut self) {
        let mut bytes = self.points.iter().map(|p| p.len()).sum::<usize>();
        while bytes > LIMIT || self.points.len() > self.limit.unwrap_or(4096).min(4096) {
            let Some(p) = self.points.pop_front() else {
                break;
            };
            bytes -= p.len();
        }
    }
    pub fn valid(&self) -> bool {
        self.exclude
            .iter()
            .chain(self.exclude_thumbnail.iter())
            .all(|p| objects::pattern_regex(p).is_ok())
            && self.points.len() <= self.limit.unwrap_or(4096).min(4096)
            && self.points.iter().map(|p| p.len()).sum::<usize>() <= LIMIT
            && self.scopes.len() + self.data.len() <= 4096
            && self.scopes.iter().all(|(k, scope)| {
                valid_name(k)
                    && !self.data.contains(k)
                    && (*scope != Scope::System || setting_name(k))
            })
            && self.data.iter().all(|k| !k.is_empty() && k.len() <= 256)
            && self.confirm.as_ref().is_none_or(|a| match a {
                Action::Save(_, size) => {
                    size.is_none_or(|s| s.iter().all(|v| (1..=1024).contains(v)))
                }
                Action::Load(_) | Action::Delete(_) => true,
            })
    }
    fn catalog(&self) -> Result<&Catalog> {
        self.catalog
            .as_deref()
            .context("save catalog is not loaded")
    }
    fn edit(&mut self) -> Result<&mut Catalog> {
        self.dirty = true;
        Ok(Arc::make_mut(
            self.catalog.as_mut().context("missing catalog")?,
        ))
    }
    pub fn function(&mut self, id: &str, args: &[Value]) -> Result<Value> {
        let slot = number(args.first().context("missing slot")?.integer()?)?;
        if let ("lvSaveSetDataVar", [_, Value::Text(key), value]) = (id, args) {
            ensure!(
                !key.is_empty() && key.len() <= 256,
                "invalid saved variable name"
            );
            value.display()?;
            let item = self
                .edit()?
                .slots
                .get_mut(&slot)
                .context("cannot edit absent slot")?;
            item.data.insert(key.clone(), value.clone());
            return Ok(Value::Undefined);
        }
        let item = self.catalog()?.slots.get(&slot);
        let s = match (id, args) {
            ("lvSaveExists", [_]) => return Ok(Value::boolean(item.is_some())),
            ("lvSaveInfo", [_, Value::Text(k)]) => item
                .and_then(|i| i.info.get(k))
                .cloned()
                .unwrap_or_default(),
            ("lvSaveImagePath", [_]) => item
                .and_then(|i| i.image.as_ref())
                .map_or_else(String::new, |_| preview_name(slot)),
            ("lvSaveGetDataVar", [_, Value::Text(k)]) => item
                .and_then(|i| i.data.get(k))
                .map(Value::display)
                .transpose()?
                .unwrap_or_default(),
            _ => bail!("invalid Light.vn save function {id}"),
        };
        Ok(Value::Text(s))
    }
    pub fn preview(
        &self,
        h: &mut dyn HostServices,
        c: ClientId,
        file: &str,
    ) -> Result<Option<(serde_json::Value, [u32; 2])>> {
        let Some(n) = file
            .strip_prefix("SaveData/lightvn-")
            .and_then(|p| p.strip_suffix(".png"))
        else {
            return Ok(None);
        };
        let slot = number(n.parse()?)?;
        let bytes = self
            .catalog()?
            .slots
            .get(&slot)
            .and_then(|i| i.image.as_ref())
            .context("missing thumbnail")?;
        let img = h.upload_encoded_image(c, 0x400000 + u32::from(slot), "save.png", bytes)?;
        Ok(Some((
            json!({"kind":"image","asset":img.path.relative()}),
            img.size,
        )))
    }
}
impl State {
    pub(super) fn erase_vars(&mut self, args: &[&str], regex: bool) -> Result<()> {
        let mut names = BTreeSet::new();
        for term in args
            .iter()
            .flat_map(|a| a.split(','))
            .filter(|s| !s.is_empty())
        {
            if regex {
                let pattern = objects::pattern_regex(term)?;
                names.extend(self.vars.keys().filter(|k| pattern.is_match(k)).cloned());
            } else {
                names.insert(term.to_owned());
            }
        }
        for name in names {
            if self.saves.scopes.get(&name) == Some(&Scope::System) || setting_name(&name) {
                continue;
            }
            if !self.at.shadows.contains_key(&name) {
                self.at.locals.remove(&name);
                for parent in self.stack.iter_mut().rev() {
                    if parent.shadows.contains_key(&name) {
                        break;
                    }
                    parent.locals.remove(&name);
                }
                self.saves.erase_name(&name);
            }
            self.vars.remove(&name);
            self.tracks.forget(&name);
        }
        self.collect_heap(true)?;
        Ok(())
    }
    fn restore_shadowed(&mut self) {
        // Unwind the innermost parameter frame first.
        for loc in self.stack.iter_mut().chain([&mut self.at]).rev() {
            self.vars.append(&mut loc.shadows);
        }
    }
    fn excluded_layers(&self, pattern: Option<&str>) -> Result<BTreeSet<u32>> {
        let Some(pattern) = pattern else {
            return Ok(BTreeSet::new());
        };
        let re = objects::pattern_regex(pattern)?;
        let mut ids = self
            .pictures
            .iter()
            .filter(|(name, _)| re.is_match(name))
            .map(|(_, p)| p.id)
            .collect::<BTreeSet<_>>();
        for name in self.choices.names().filter(|name| re.is_match(name)) {
            if let Some(targets) = self.choices.targets(name) {
                ids.extend(targets)
            }
        }
        Ok(ids)
    }
    // Named observers have no layer IDs. Apply the same exclusion on
    // import so older slots cannot run a stale menu variable checker.
    fn omit_controllers(&mut self, playback: &mut BTreeMap<String, sound::Playback>) -> Result<()> {
        if let Some(pattern) = self.saves.exclude.as_deref() {
            let re = objects::pattern_regex(pattern)?;
            self.tracks.omit_from_slot(&re);
            self.events.omit_from_slot(&re);
            self.sound.omit_from_slot(&re);
            self.channels.retain(|name, _| !re.is_match(name));
            playback.retain(|name, _| !re.is_match(name));
        }
        Ok(())
    }
    fn omit_from_slot(&mut self, ids: &BTreeSet<u32>) {
        self.parents
            .retain(|child, parent| !ids.contains(child) && !ids.contains(parent));
        self.pictures.retain(|name, p| {
            if !ids.contains(&p.id) {
                return true;
            }
            self.letters.remove(name);
            self.tracks.remove(p.id);
            self.trackbars.remove(p.id);
            self.flow.remove(p.id);
            self.camera.remove(p.id);
            self.particles.retire(p.id, &mut self.animations);
            self.tiles.remove(p.id);
            self.timeline.remove(p.id);
            self.tracks.destroy.remove(&p.id);
            self.animations.remove(p.id);
            self.effects.remove(p.id);
            self.shaders.remove(p.id);
            self.parallel.remove(p.id);
            self.videos.remove(&p.id);
            self.destroy_at.remove(&p.id);
            false
        });
        let buttons = self
            .choices
            .names()
            .filter(|name| {
                self.choices
                    .targets(name)
                    .is_some_and(|targets| targets.iter().any(|id| ids.contains(id)))
            })
            .cloned()
            .collect::<Vec<_>>();
        for name in buttons {
            self.choices.fade(&name, 0, Some(0));
        }
        self.choices
            .expire(0, &mut Vec::new(), &mut self.animations);
    }
    fn owned_ids(&self) -> BTreeSet<u32> {
        let mut ids = self
            .pictures
            .values()
            .map(|p| p.id)
            .chain(self.choices.layer_ids())
            .collect::<BTreeSet<_>>();
        if self.text_visible {
            ids.insert(2);
        }
        if self.window_visible {
            ids.insert(1);
        }
        if self.saves_background {
            ids.insert(3);
        }
        ids
    }
}
impl Player {
    /// Only the early releases have a command for the pages of the save menu.
    pub(super) fn early(&self) -> bool {
        let dict = self.dict.as_deref();
        dict.is_some_and(|d| d.get("savedataPage").is_some())
    }
    /// Page, pages and slots on a page. The slot numbers of the early releases
    /// count within the page.
    fn slot_page(&self) -> Option<[i32; 3]> {
        if !self.early() {
            return None;
        }
        let var = |name: &str, default: i32| {
            let value = self.s.vars.get(name).and_then(|v| v.integer().ok());
            value.unwrap_or(default).clamp(1, 255)
        };
        let pages = var("vn_slotPageMax", 1);
        let page = var("vn_slotPageNum", 1).min(pages);
        Some([page, pages, var("vn_slotsPerPage", 6)])
    }
    /// Gives the variables that the save menus of these releases show.
    pub(super) fn fill_slot_page(&mut self) -> Result<()> {
        let Some([page, _, count]) = self.slot_page() else {
            return Ok(());
        };
        let slots = &self.s.saves.catalog()?.slots;
        for n in 1..=count {
            let item = slots.get(&number((page - 1) * count + n)?);
            for (name, key) in [("vn_saveinfo", "date"), ("vn_saveinfoStr", "text")] {
                let text = item.and_then(|i| i.info.get(key)).cloned();
                let text = Value::Text(text.unwrap_or_default());
                self.s.vars.insert(format!("{name}{n}"), text);
            }
        }
        let page = Value::Num(page.into());
        self.s.vars.insert("vn_slotPageNum".into(), page);
        Ok(())
    }
    pub(super) fn request_slots(
        &mut self,
        h: &mut dyn HostServices,
        line: &str,
        source: &str,
    ) -> Result<bool> {
        if self.s.saves.catalog.is_some() {
            return Ok(false);
        }
        let needs = line.contains("lvSave")
            || line.contains("vn_saveinfo") && self.slot_page().is_some()
            || line.contains("SaveData/lightvn-")
            || line.split_whitespace().any(|token| {
                matches!(
                    command(self.dict.as_deref(), token.trim_start_matches(['~', '～'])),
                    "save"
                        | "load"
                        | "savedelete"
                        | "quickSave"
                        | "quickLoad"
                        | "waitSaveDataFetch"
                )
            });
        if !needs {
            return Ok(false);
        }
        let storage = h.storage(self.id)?;
        let config = self.c.clone();
        let job = self.pool.spawn(move |token| {
            let path = catalog_path()?;
            token.check()?;
            if storage.metadata(Mount::Save, path.relative())?.is_none() {
                return Ok(Catalog {
                    version: 1,
                    project: config,
                    slots: Default::default(),
                });
            }
            let file = storage.open_read(&path)?;
            let data =
                crysirror_resource::io::read_all_checked(file.as_ref(), LIMIT as u64, &|| {
                    token.check()
                })?;
            let catalog = serde_json::from_slice(&data)?;
            validate_catalog(&catalog, &config)?;
            Ok(catalog)
        })?;
        self.pending = Some(platform::Pending::Slots(Pending::Read(
            job,
            source.to_string(),
        )));
        Ok(true)
    }
    pub(super) fn save_control(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
    ) -> Result<()> {
        if let ("noSaveRange" | "noSaveSSRange", [pattern]) = (op, a) {
            objects::pattern_regex(pattern)?;
            if op == "noSaveRange" {
                self.s.saves.exclude = Some(pattern.to_string())
            } else {
                self.s.saves.exclude_thumbnail = Some(pattern.to_string())
            }
            return Ok(());
        }
        if let ("saveTextMethod", [mode]) = (op, a) {
            self.s.saves.newlines = match *mode {
                "0" => false,
                "1" => true,
                _ => bail!("invalid text save mode"),
            };
            return Ok(());
        }
        let paged = self.slot_page();
        if let ("savedataPage", [step], Some([page, pages, _])) = (op, a, paged) {
            let page = match *step {
                "+" => page + 1,
                "-" => page - 1,
                n => n.parse()?,
            };
            let page = Value::Num(page.clamp(1, pages).into());
            self.s.vars.insert("vn_slotPageNum".into(), page);
            return Ok(());
        }
        let mut slot = |v: &str| -> Result<u16> {
            let n = self.s.evaluate(h, self.id, self.dict.as_deref(), v)?;
            number(match paged {
                Some([page, _, count]) if (1..=count).contains(&n) => (page - 1) * count + n,
                _ => n,
            })
        };
        let thumb = |a: &[&str]| -> Result<Option<[u32; 2]>> {
            if a.is_empty() {
                return Ok(None);
            }
            let [w, height] = a else {
                bail!("invalid preview operands")
            };
            let size = [w.parse()?, height.parse()?];
            ensure!(size.iter().all(|n| (1..=1024).contains(n)), "preview size");
            Ok(Some(size))
        };
        let (n, action, question) = match (op, a) {
            ("save", [id, args @ ..]) => {
                let n = slot(id)?;
                (n, Action::Save(n, thumb(args)?), "Overwrite")
            }
            ("load", [id]) => {
                let n = slot(id)?;
                (n, Action::Load(n), "Load")
            }
            ("savedelete", [id]) => {
                let n = slot(id)?;
                (n, Action::Delete(n), "Delete")
            }
            ("quickSave", args) => (0, Action::Save(0, thumb(args)?), ""),
            ("quickLoad", []) => (0, Action::Load(0), ""),
            ("waitSaveDataFetch", [low, high]) => {
                ensure!(slot(low)? <= slot(high)?, "invalid slot range");
                self.s.saves.catalog()?;
                return Ok(());
            }
            _ => bail!("invalid {op} arguments"),
        };
        let exists = self.s.saves.catalog()?.slots.contains_key(&n);
        if !question.is_empty() && exists {
            let payload = json!({"ui":[{"op":"open_dialog","dialog":{
                "id":1,"title":"Light.vn","message":format!("{question} slot {n}?"),
                "buttons":[{"id":1,"label":"Yes"},{"id":2,"label":"No"}],
                "default":2,"cancel":2,"font":"default","text_size":20
            }}]});
            h.submit_engine(self.id, 1, &serde_json::to_vec(&payload)?)?;
            self.s.saves.confirm = Some(action);
            self.s.dialog = true;
            return Ok(());
        }
        self.apply_slot(h, action)
    }
    fn capture_slot(&mut self, h: &mut dyn HostServices) -> Result<Entry> {
        ensure!(
            !self.s.parallel.active() && !self.s.tracks.active() && self.s.destroy_at.is_empty(),
            "cannot save scene (parallel={}, tracks={}, pending removals={})",
            self.s.parallel.active(),
            self.s.tracks.active(),
            self.s.destroy_at.len()
        );
        let mut playback = self.slot_playback(h)?;
        let mut s = self.s.clone();
        s.omit_controllers(&mut playback)?;
        s.particles.restart(&mut s.animations);
        s.saves.scopes.clear();
        s.saves.loaded = false;
        s.saves.catalog = None;
        s.saves.points.clear();
        s.restore_shadowed();
        s.vars.retain(|k, _| s.saves.data.contains(k));
        for loc in s.stack.iter_mut().chain([&mut s.at]) {
            loc.locals.clear();
            loc.shadows.clear();
        }
        s.collect_heap(true)?;
        let data = s
            .vars
            .iter()
            .filter(|(_, v)| matches!(v, Value::Num(_) | Value::Text(_) | Value::Bool(_)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut text = s
            .letters
            .active
            .as_ref()
            .and_then(|name| s.letters.labels.get(name))
            .map_or_else(|| s.text.clone(), |l| l.content.clone());
        if !s.saves.newlines {
            text.retain(|c| !matches!(c, '\r' | '\n'));
        }
        let info = BTreeMap::from([
            ("text".into(), ruby::split(&text).0.into_owned()),
            ("script".into(), s.at.file.clone()),
            ("line".into(), s.at.pc.to_string()),
        ]);
        let mut layers = s
            .owned_ids()
            .into_iter()
            .map(|id| objects::read(h, self.id, id))
            .collect::<Result<Vec<_>>>()?;
        if s.saves.exclude.is_some() {
            let mut skip = s.excluded_layers(s.saves.exclude.as_deref())?;
            include_descendants(&mut skip, &layers);
            s.omit_from_slot(&skip);
            layers.retain(|l| !skip.contains(&l.id));
        }
        for layer in &mut layers {
            if let Some(movie) = s.videos.get_mut(&layer.id) {
                movie.capture(h, self.id, layer.id)?;
                layer.paint = serde_json::from_value(json!({"kind":"group"}))?;
            }
        }
        let entry = Entry {
            state: serde_json::to_string(&s)?,
            layers,
            info,
            data,
            image: None,
            playback,
        };
        ensure!(entry.state.len() <= 8 << 20, "portable state size limit");

        Ok(entry)
    }
    fn restore_slot(&mut self, h: &mut dyn HostServices, entry: &Entry) -> Result<()> {
        let mut state: State = serde_json::from_str(&entry.state)?;
        ensure!(
            state.saves.confirm.is_none()
                && state.saves.points.is_empty()
                && !state.dialog
                && !state.halted,
            "invalid saved state"
        );
        let ids = state.owned_ids();
        ensure!(
            ids.len() == entry.layers.len() && ids == entry.layers.iter().map(|l| l.id).collect(),
            "inconsistent slot layers"
        );
        for (name, v) in &entry.data {
            state.vars.insert(name.clone(), v.clone());
            state.saves.data.insert(name.clone());
        }
        // Global and system roots always come from the live VM. A temporary
        // global spans script calls but expires at load, like a local.
        state.saves.scopes = self
            .s
            .saves
            .scopes
            .iter()
            .filter(|(_, v)| **v != Scope::Temporary)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        state.saves.loaded = self.s.saves.loaded;
        state
            .saves
            .data
            .retain(|k| !state.saves.scopes.contains_key(k));
        state.vars.retain(|k, _| state.saves.data.contains(k));
        state.collect_heap(true)?;
        Variables::select(&self.s, |kind| kind != Scope::Temporary)?.merge(&mut state)?;
        let mut ops = Vec::new();
        for id in self
            .s
            .owned_ids()
            .into_iter()
            .filter(|id| !self.s.parents.contains_key(id))
        {
            ops.push(json!({"op":"remove","id":id}));
        }
        let mut put = Vec::new();
        for layer in &entry.layers {
            if let Some(movie) = state.videos.get(&layer.id) {
                movie.check_resume(layer.id)?;
                ensure!(
                    matches!(layer.paint, crysirror_scene::layer::Paint::Group { .. }),
                    "saved movie bound to a stale frame"
                );
            }
            put.push(json!({"op":"put","layer":layer}));
        }
        let batch: Vec<LayerCommand> = serde_json::from_value(json!(put))?;
        LayerSystem::default().apply_batch(self.id, &batch)?;
        ops.extend(put);
        state.animations.rebase(h.now_ms());
        let mut playback = entry.playback.clone();
        state.omit_controllers(&mut playback)?;
        let requests = state.slot_requests(&playback)?;
        let data = serde_json::to_vec(&(&self.c, &state))?;
        let old = self.s.clone();
        let mut audio = std::mem::replace(&mut self.audio, PreparedAudioChannels::new(self.id));
        if let Err(e) = self.restore(&data) {
            self.audio = audio;
            return Err(e.into());
        }
        if !ops.is_empty()
            && let Err(e) = self.publish(h, json!(ops))
        {
            self.audio = audio;
            self.s = old;
            return Err(e);
        }
        audio.shutdown(h)?;
        for request in requests {
            self.audio.begin(h, request)?;
        }
        for (&id, movie) in &old.videos {
            movie.retire(h, self.id, id)?;
        }
        let mut opened = Vec::new();
        for (&id, movie) in &mut self.s.videos {
            if let Err(err) = movie.reopen(h, self.id, id) {
                for previous in opened {
                    let _ = h.media_request(
                        self.id,
                        crysirror_core::service::MediaRequest::Remove { id: previous },
                    );
                }
                return Err(err);
            }
            opened.push(id - 10);
        }

        Ok(())
    }
    pub(super) fn text_rollback(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.s.saves.automatic {
            self.rollback_control(h, "rollback_point", &[])?;
        }
        Ok(())
    }
    pub(super) fn rollback_control(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        match (op, args) {
            ("rollback_points_clear", []) => self.s.saves.points.clear(),
            ("rollback_points_max", [arg]) => {
                self.s.saves.limit = Some(usize::try_from(self.s.evaluate(
                    h,
                    self.id,
                    self.dict.as_deref(),
                    arg,
                )?)?);
                self.s.saves.trim();
            }
            ("rollback_point_AutoAdd", [arg]) => {
                self.s.saves.automatic =
                    match self.s.evaluate(h, self.id, self.dict.as_deref(), arg)? {
                        0 => false,
                        1 => true,
                        _ => bail!("invalid rollback mode"),
                    };
            }
            ("rollback_point", []) => {
                if self.s.saves.limit == Some(0) {
                    return Ok(());
                }
                let point = serde_json::to_string(&self.capture_slot(h)?)?;
                ensure!(point.len() <= LIMIT, "rollback point byte limit");
                self.s.saves.points.push_back(Arc::from(point));
                self.s.saves.trim();
            }
            ("rollback", []) => {
                let mut points = self.s.saves.points.clone();
                if self.s.click && self.s.saves.automatic {
                    // An automatic point for the text still on screen is the current location.
                    if let Some(point) = points.back() {
                        let entry: Entry = serde_json::from_str(point)?;
                        let state: State = serde_json::from_str(&entry.state)?;
                        if state.click
                            && state.at.file == self.s.at.file
                            && state.at.pc == self.s.at.pc
                        {
                            points.pop_back();
                        }
                    }
                }
                let point = points.pop_back().context("no earlier rollback point")?;
                let entry: Entry = serde_json::from_str(&point)?;
                let catalog = self.s.saves.catalog.clone();
                self.restore_slot(h, &entry)?;
                self.s.saves.catalog = catalog;
                self.s.saves.points = points;
                self.s.saves.trim();
            }
            _ => bail!("invalid Light.vn rollback command {op}"),
        }
        Ok(())
    }
    fn finish_save(
        &mut self,
        h: &mut dyn HostServices,
        slot: u16,
        entry: Box<Entry>,
    ) -> Result<()> {
        let pattern = match self.s.vars.get("vn_save_time_format") {
            Some(Value::Text(pattern)) => Some(pattern.as_str()),
            _ => self.early().then_some("%Y/%m/%d %H:%M"),
        };
        if let Some(pattern) = pattern {
            let sample = clock::Sample::start(h, self.id, pattern)?;
            self.pending = Some(platform::Pending::Slots(Pending::Date(slot, entry, sample)));
        } else {
            self.s.saves.edit()?.slots.insert(slot, *entry);
            self.s.saves.commit_globals = true;
            self.flush_saves(h)?;
        }
        Ok(())
    }
    pub fn apply_slot(&mut self, h: &mut dyn HostServices, action: Action) -> Result<()> {
        match action {
            Action::Save(n, preview) => {
                let entry = self.capture_slot(h)?;
                if let Some(size) = preview {
                    let [w, height] = self.c.canvas;
                    let root = 64000;
                    let mut layers =
                        vec![json!({"id":root,"rect":[0,0,w,height],"paint":{"kind":"group"}})];
                    let mut skip = self
                        .s
                        .excluded_layers(self.s.saves.exclude_thumbnail.as_deref())?;
                    include_descendants(&mut skip, &entry.layers);
                    // Detached capture takes a lease on the published image
                    // catalog at admission. A decoder surface itself is mutable.
                    let mut frozen = Vec::new();
                    let job = (|| -> Result<ImageJob> {
                        for layer in entry.layers.iter().filter(|l| !skip.contains(&l.id)) {
                            let mut l = serde_json::to_value(layer)?;
                            if let Some(video) = self.s.videos.get(&layer.id)
                                && let Some(frame) = video.thumbnail(h, self.id, layer.id)?
                            {
                                l["paint"] = json!({"kind":"image","asset":frame});
                                frozen.push(frame);
                            }
                            if layer.parent.is_none() {
                                l["parent"] = json!(root);
                            }
                            layers.push(l);
                        }
                        let commands = json!([{"op":"put","layer":{"id":1,"rect":[0,0,size[0],size[1]],"paint":{"kind":"snapshot","size":[w,height],"layers":layers}}}]);
                        Ok(h.begin_detached_layers_image(
                            self.id,
                            size,
                            [i32::MAX; 2],
                            &serde_json::to_vec(&commands)?,
                        )?)
                    })();
                    let mut release = Ok(());
                    for path in frozen {
                        release = release.and(h.release_image_resource(self.id, &path));
                    }
                    let job = job?;
                    release?;
                    self.pending = Some(platform::Pending::Slots(Pending::Capture(
                        n,
                        Box::new(entry),
                        size,
                        job,
                    )));
                } else {
                    return self.finish_save(h, n, Box::new(entry));
                }
            }
            Action::Delete(n) => {
                self.s
                    .saves
                    .edit()?
                    .slots
                    .remove(&n)
                    .context("missing slot to delete")?;
            }
            Action::Load(n) => {
                let book = self
                    .s
                    .saves
                    .catalog
                    .clone()
                    .context("unloaded slot catalog")?;
                let entry = book.slots.get(&n).context("missing slot")?;
                self.restore_slot(h, entry)?;
                self.s.saves.catalog = Some(book);
                self.s.events.trigger("load", "after");
            }
        }
        self.flush_saves(h)
    }
    pub fn flush_saves(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if !self.s.saves.dirty {
            return Ok(());
        }
        ensure!(
            self.pending.is_none(),
            "save request during resource operation"
        );
        let book = self
            .s
            .saves
            .catalog
            .clone()
            .context("unloaded slot catalog")?;
        let storage = h.storage(self.id)?;
        let project = self.c.clone();
        let globals = self
            .s
            .saves
            .commit_globals
            .then(|| Persistent::capture(&project, &self.s, Scope::Global))
            .transpose()?;
        let task = self.pool.spawn(move |token| {
            token.check()?;
            validate_catalog(&book, &project)?;
            let bytes = serde_json::to_vec(&*book)?;
            ensure!(bytes.len() <= LIMIT, "portable catalog byte limit");
            token.check()?;
            if let Some(bank) = globals {
                bank.write(storage.as_ref(), &|| token.check())?;
            }
            token.check()?;
            storage.write_atomic(&catalog_path()?, &bytes)?;
            Ok(book)
        })?;
        self.s.saves.dirty = false;
        self.s.saves.commit_globals = false;
        self.pending = Some(platform::Pending::Slots(Pending::Commit(task)));
        Ok(())
    }
    pub(super) fn system_file(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        ensure!(
            args.is_empty() && self.pending.is_none(),
            "invalid {op} request"
        );
        let pending = match op {
            "screenshot" => Pending::Screenshot(h.begin_frame_capture(self.id)?),
            // This command only removes serialized globals. Live variables,
            // system settings and slot files have independent lifetimes.
            "deleteglobalinfo" => {
                let storage = h.storage(self.id)?;
                Pending::Persist(self.pool.spawn(move |token| {
                    let path = Scope::Global.file()?;
                    token.check()?;
                    if storage.metadata(Mount::Save, path.relative())?.is_some() {
                        storage.remove(&path)?;
                    }
                    Ok(())
                })?)
            }
            _ => bail!("invalid file command"),
        };
        self.pending = Some(platform::Pending::Slots(pending));
        Ok(())
    }
    pub fn poll_slots(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(platform::Pending::Slots(mut pending)) = self.pending.take() else {
            unreachable!()
        };
        match &mut pending {
            Pending::Startup(job) => {
                if let Some(banks) = job.poll_owner()? {
                    let mut next = self.s.clone();
                    for bank in banks {
                        bank.install(&mut next)?;
                    }
                    next.saves.loaded = true;
                    self.s = next;
                    return Ok(true);
                }
            }
            Pending::Persist(job) => {
                if job.poll_owner()?.is_some() {
                    return Ok(true);
                }
            }
            Pending::Read(job, source) => {
                if let Some(catalog) = job.poll_owner()? {
                    self.s.saves.catalog = Some(Arc::new(catalog));
                    self.execute(h, source)?;
                    return Ok(self.pending.is_none());
                }
            }
            Pending::Commit(job) => {
                if let Some(book) = job.poll_owner()? {
                    self.s.saves.catalog = Some(book);
                    return Ok(true);
                }
            }
            Pending::Date(_, entry, sample) => {
                if let Some((time, pattern)) = sample.poll(self.id)? {
                    let date = clock::format(time, &pattern)?;
                    entry.info.insert("date".into(), date);
                    let Pending::Date(slot, entry, _) = pending else {
                        unreachable!()
                    };
                    self.s.saves.edit()?.slots.insert(slot, *entry);
                    self.s.saves.commit_globals = true;
                    self.flush_saves(h)?;
                    return Ok(false);
                }
            }
            Pending::Screenshot(job) => match job.poll()? {
                ImageProcessState::Pending => {}
                ImageProcessState::Failed(e) => bail!("Light.vn screenshot: {e}"),
                ImageProcessState::Ready(image) => {
                    ensure!(image.client() == self.id, "wrong screenshot client");
                    let storage = h.storage(self.id)?;
                    let time = h.now_ms();
                    let task = self.pool.spawn(move |token| {
                        token.check()?;
                        let [w, h] = image.size();
                        let bytes = crysirror_image::encode_png_pixels(w, h, &image.rgba())?;
                        for index in 0..10000 {
                            token.check()?;
                            let path = VfsPath::new(
                                Mount::Save,
                                &format!("Screenshots/{time:012}-{index:04}.png"),
                            )?;
                            if storage.metadata(Mount::Save, path.relative())?.is_none() {
                                storage.write_atomic(&path, &bytes)?;
                                return Ok(());
                            }
                        }
                        bail!("Light.vn screenshot filename limit")
                    })?;
                    self.pending = Some(platform::Pending::Slots(Pending::Persist(task)));
                    return Ok(false);
                }
            },
            Pending::Capture(_, entry, size, job) => match job.poll()? {
                ImageProcessState::Pending => {}
                ImageProcessState::Failed(e) => bail!("save preview: {e}"),
                ImageProcessState::Ready(image) => {
                    ensure!(
                        image.client() == self.id && image.size() == *size,
                        "invalid thumbnail receipt"
                    );
                    entry.image = Some(crysirror_image::encode_png_pixels(
                        size[0],
                        size[1],
                        &image.rgba(),
                    )?);
                    let Pending::Capture(slot, entry, _, _) = pending else {
                        unreachable!()
                    };
                    self.finish_save(h, slot, entry)?;
                    return Ok(false);
                }
            },
        }
        self.pending = Some(platform::Pending::Slots(pending));
        Ok(false)
    }
}

use crysirror_core::service::ClientStorage;

fn include_descendants(skip: &mut BTreeSet<u32>, layers: &[LayerSpec]) {
    if skip.is_empty() {
        return;
    }
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for l in layers {
        if let Some(parent) = l.parent {
            children.entry(parent).or_default().push(l.id);
        }
    }
    let mut work = skip.iter().copied().collect::<Vec<_>>();
    while let Some(parent) = work.pop() {
        for child in children.remove(&parent).unwrap_or_default() {
            if skip.insert(child) {
                work.push(child);
            }
        }
    }
}

// Read installation defaults only. The game directory is never a save target.
fn settings_xml(bytes: &[u8]) -> Result<BTreeMap<String, Value>> {
    let xml = std::str::from_utf8(bytes)?;
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 16384,
            ..Default::default()
        },
    )?;
    let mut out = BTreeMap::new();
    let Some(node) = doc.descendants().find(|n| n.has_tag_name("GameSettings")) else {
        return Ok(out);
    };
    let scalar = |s: &str| match s {
        "true" | "false" => Value::boolean(s == "true"),
        _ => s
            .parse::<f64>()
            .map_or_else(|_| Value::Text(s.to_owned()), Value::Num),
    };
    for a in node.attributes().filter(|a| setting_name(a.name())) {
        out.insert(a.name().to_owned(), scalar(a.value()));
    }
    for var in node.children().filter(|n| n.has_tag_name("vnvar")) {
        let Some(name) = var.attribute("name").filter(|s| setting_name(s)) else {
            continue;
        };
        let v = var
            .children()
            .find(|n| n.has_tag_name("value"))
            .context("missing Light.vn setting")?;
        let value = match v.attribute("type") {
            Some("46") => Value::boolean(true),
            Some("47") => Value::boolean(false),
            Some("4") => Value::Num(
                v.attribute("number")
                    .context("missing setting number")?
                    .parse()?,
            ),
            _ => Value::Text(
                v.attribute("literal")
                    .context("unsupported Light.vn setting")?
                    .to_owned(),
            ),
        };
        out.insert(name.to_owned(), value);
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Scope {
    Global,
    System,
    Temporary,
}
impl Scope {
    fn file(self) -> Result<VfsPath> {
        Ok(VfsPath::new(
            Mount::Save,
            match self {
                Self::Global => "lightvn-global-v1.json",
                Self::System => "lightvn-system-v1.json",
                Self::Temporary => bail!("temporary variables cannot be saved"),
            },
        )?)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Variables {
    roots: BTreeMap<String, Value>,
    heap: values::Heap,
}
impl Variables {
    fn select(s: &State, keep: impl Fn(Scope) -> bool) -> Result<Self> {
        let roots = s
            .vars
            .iter()
            .filter(|(k, _)| s.saves.scopes.get(*k).is_some_and(|scope| keep(*scope)))
            .map(|(k, v)| {
                let root = s
                    .stack
                    .iter()
                    .chain([&s.at])
                    .find_map(|loc| loc.shadows.get(k))
                    .unwrap_or(v);
                (k.clone(), root.clone())
            })
            .collect();
        let mut heap = s.heap.clone();
        heap.collect(&roots, true)?;
        Ok(Self { roots, heap })
    }
    fn merge(mut self, s: &mut State) -> Result<()> {
        s.heap.import_roots(self.heap, &mut self.roots)?;
        s.vars.extend(self.roots);
        ensure!(s.vars.len() <= 4096, "Light.vn variable limit");
        s.collect_heap(true)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Persistent {
    version: u8,
    project: Config,
    scope: Scope,
    vars: Variables,
}
fn valid_name(k: &str) -> bool {
    !k.is_empty() && k.len() <= 256 && !k.contains(['[', ']', '\0'])
}
fn setting_name(k: &str) -> bool {
    k.starts_with("vn_sys") || matches!(k, "vn_win_width" | "vn_win_height")
}
impl Persistent {
    fn capture(c: &Config, s: &State, scope: Scope) -> Result<Self> {
        Ok(Self {
            version: 2,
            project: c.clone(),
            scope,
            vars: Variables::select(s, |kind| scope == kind)?,
        })
    }
    fn validate(&mut self, c: &Config, scope: Scope) -> Result<()> {
        ensure!(
            self.project == *c
                && matches!(self.version, 1 | 2)
                && self.scope == scope
                && scope != Scope::Temporary,
            "wrong Light.vn variable file"
        );
        ensure!(
            self.vars.roots.len() <= 4096
                && self.vars.roots.iter().all(|(k, v)| valid_name(k)
                    && (scope != Scope::System
                        || setting_name(k)
                            && matches!(v, Value::Num(_) | Value::Text(_) | Value::Bool(_)))),
            "invalid Light.vn persistent variables"
        );
        self.vars.heap.collect(&self.vars.roots, true)
    }
    fn write(mut self, storage: &dyn ClientStorage, check: &dyn Fn() -> Result<()>) -> Result<()> {
        self.validate(&self.project.clone(), self.scope)?;
        let bytes = serde_json::to_vec(&self)?;
        ensure!(bytes.len() <= LIMIT, "Light.vn variable file size");
        check()?;
        Ok(storage.write_atomic(&self.scope.file()?, &bytes)?)
    }
    fn read(
        c: &Config,
        storage: &dyn ClientStorage,
        scope: Scope,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        check()?;
        let path = scope.file()?;
        let mut data: Self = if storage.metadata(Mount::Save, path.relative())?.is_some() {
            let file = storage.open_read(&path)?;
            serde_json::from_slice(&crysirror_resource::io::read_all_checked(
                file.as_ref(),
                LIMIT as u64,
                check,
            )?)?
        } else {
            Self {
                version: 2,
                project: c.clone(),
                scope,
                vars: Variables::default(),
            }
        };
        if scope == Scope::System {
            let folder = c
                .commands
                .as_deref()
                .and_then(|s| s.rsplit_once('/'))
                .map_or("Config", |(dir, _)| dir);
            for name in ["settings.xml", "Settings.xml"] {
                let path = VfsPath::new(Mount::Asset, &format!("{folder}/{name}"))?;
                check()?;
                if storage.metadata(Mount::Asset, path.relative())?.is_none() {
                    continue;
                }
                let file = storage.open_asset(&path)?;
                let bytes =
                    crysirror_resource::io::read_all_checked(file.as_ref(), 1 << 20, check)?;
                let mut defaults = settings_xml(&bytes)?;
                defaults.append(&mut data.vars.roots);
                data.vars.roots = defaults;
                break;
            }
        }
        data.validate(c, scope)?;
        Ok(data)
    }
    fn install(self, state: &mut State) -> Result<()> {
        for k in self.vars.roots.keys() {
            if self.version == 1
                && self.scope == Scope::Global
                && matches!(self.vars.roots[k], Value::Num(0. | 1.))
            {
                state.saves.legacy_numbers.insert(k.clone());
            }
            state.saves.data.remove(k);
            state.saves.scopes.insert(k.clone(), self.scope);
        }
        self.vars.merge(state)
    }
}

impl Saves {
    pub(super) fn bind_control(&mut self, name: &str) {
        if setting_name(name) {
            self.data.remove(name);
            self.scopes.insert(name.to_owned(), Scope::System);
        }
    }
    pub(super) fn erase_name(&mut self, name: &str) {
        self.data.remove(name);
        self.scopes.remove(name);
        self.legacy_numbers.remove(name);
    }
}
#[derive(Clone, Copy)]
enum Assignment {
    Local,
    Data,
    Shared(Scope),
}
impl Assignment {
    fn parse(op: &str, key: &str) -> Result<Self> {
        let base = key.split('[').next().unwrap_or("");
        ensure!(valid_name(base), "invalid Light.vn variable name");
        Ok(match op {
            "var" => Self::Local,
            "datavar" => Self::Data,
            "globalvar" => Self::Shared(Scope::Global),
            "temp_globalvar" => Self::Shared(Scope::Temporary),
            "systemvar" if setting_name(base) && base == key => Self::Shared(Scope::System),
            _ => bail!("invalid Light.vn variable scope or system variable"),
        })
    }
    fn record(self, state: &mut State, key: &str, new: bool) {
        let base = key.split('[').next().unwrap_or("");
        if matches!(self, Self::Local) {
            if new {
                state.at.locals.insert(base.to_string());
            }
        } else {
            for loc in state.stack.iter_mut().chain([&mut state.at]) {
                loc.locals.remove(base);
                loc.shadows.remove(base);
            }
            state.saves.erase_name(base);
            match self {
                Self::Shared(scope) => {
                    state.saves.scopes.insert(base.into(), scope);
                }
                Self::Data => {
                    state.saves.data.insert(base.into());
                }
                Self::Local => unreachable!(),
            }
        }
        state.tracks.forget(key);
    }
}
impl State {
    // Version 1 persisted booleans as numbers. Restore the original type only
    // when the script declares an explicit boolean default for this global.
    // Keep the saved truth value and never execute the unselected branch.
    pub(super) fn migrate_global_default(
        &mut self,
        dict: Option<&commands::Dictionary>,
        condition: &str,
        then: &[&str],
    ) {
        if self.saves.legacy_numbers.is_empty() {
            return;
        }
        let [cmd, key, "=", "true" | "false"] = then else {
            return;
        };
        if script::command(dict, cmd) != "globalvar" || !self.saves.legacy_numbers.contains(*key) {
            return;
        }
        let Some(test) = condition
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
        else {
            return;
        };
        if let Some((left, right)) = test.split_once("==")
            && left.trim() == *key
            && right.trim() == "undefined"
            && self.saves.legacy_numbers.remove(*key)
            && let Some(v @ Value::Num(0. | 1.)) = self.vars.get_mut(*key)
        {
            *v = Value::Bool(matches!(v, Value::Num(1.)));
        }
    }

    // Native hooks already supply typed values. Never interpolate their
    // strings back into executable expression text.
    pub(super) fn set_scoped_value(&mut self, op: &str, key: &str, value: Value) -> Result<()> {
        let assignment = Assignment::parse(op, key)?;
        ensure!(
            valid_name(key) && (self.vars.len() < 4096 || self.vars.contains_key(key)),
            "invalid Light.vn variable"
        );
        ensure!(
            matches!(
                value,
                Value::Num(_) | Value::Bool(_) | Value::Text(_) | Value::Undefined
            ),
            "invalid external variable"
        );
        let prior = self.vars.insert(key.into(), value);
        if let Err(e) = self.collect_heap(true) {
            match prior {
                Some(old) => {
                    self.vars.insert(key.into(), old);
                }
                None => {
                    self.vars.remove(key);
                }
            }
            return Err(e);
        }
        assignment.record(self, key, prior.is_none());
        Ok(())
    }
}
impl Player {
    pub(super) fn assign_scoped(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
    ) -> Result<()> {
        let key = *a.first().context("missing Light.vn assignment")?;
        let assignment = Assignment::parse(op, key)?;
        let new = !key.contains('[') && !self.s.vars.contains_key(key);
        script::assign(&mut self.s, h, self.id, a, self.dict.as_deref())?;
        assignment.record(&mut self.s, key, new);
        Ok(())
    }
    pub(super) fn clear_scoped(&mut self, h: &mut dyn HostServices, a: &[&str]) -> Result<()> {
        let mode = match a {
            [] => 0,
            [v] => self.s.evaluate(h, self.id, self.dict.as_deref(), v)?,
            _ => bail!("invalid clearVars operands"),
        };
        ensure!((0..=2).contains(&mode), "invalid clearVars mode");
        let s = &mut self.s;
        s.saves
            .scopes
            .retain(|_, scope| *scope == Scope::System || mode != 2 && *scope == Scope::Global);
        s.restore_shadowed();
        s.vars.retain(|name, _| s.saves.scopes.contains_key(name));
        s.saves.data.clear();
        for loc in s.stack.iter_mut().chain([&mut s.at]) {
            loc.locals.clear();
            loc.shadows.clear();
        }
        s.tracks.clear_vars();
        s.collect_heap(true)?;
        if mode != 0 {
            s.saves.catalog = Some(Arc::new(Catalog {
                project: self.c.clone(),
                version: 1,
                slots: Default::default(),
            }));
            s.saves.dirty = true;
            s.saves.commit_globals = mode == 2;
        }
        Ok(())
    }
    pub(super) fn save_persistent(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
    ) -> Result<()> {
        ensure!(
            a.is_empty() && self.pending.is_none(),
            "invalid Light.vn variable save"
        );
        let scope = match op {
            "saveGlobalVars" => Scope::Global,
            "saveSystemVars" => Scope::System,
            _ => bail!("invalid Light.vn save scope"),
        };
        let bank = Persistent::capture(&self.c, &self.s, scope)?;
        let storage = h.storage(self.id)?;
        let task = self
            .pool
            .spawn(move |token| bank.write(storage.as_ref(), &|| token.check()))?;
        self.pending = Some(platform::Pending::Slots(Pending::Persist(task)));
        Ok(())
    }
    pub(super) fn ensure_persistent(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if self.s.saves.loaded {
            return Ok(true);
        }
        if self.pending.is_some() {
            return Ok(false);
        }
        let project = self.c.clone();
        let storage = match h.storage(self.id) {
            // An explicitly preloaded scenario may run under an in-memory
            // host without any storage. An explicit save still needs storage.
            Err(crysirror_core::Error::Unsupported(_)) if self.script.is_some() => {
                self.s.saves.loaded = true;
                return Ok(true);
            }
            other => other?,
        };
        let task = self.pool.spawn(move |token| {
            let read =
                |scope| Persistent::read(&project, storage.as_ref(), scope, &|| token.check());
            Ok([read(Scope::Global)?, read(Scope::System)?])
        })?;
        self.pending = Some(platform::Pending::Slots(Pending::Startup(task)));
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn project() -> Config {
        Config {
            scripts: "Scripts".into(),
            entry: "main.txt".into(),
            commands: None,
            canvas: [640, 480],
        }
    }
    #[test]
    fn legacy_globals_keep_numeric_counters_and_restore_declared_booleans() -> Result<()> {
        let cfg = project();
        for version in [1, 2] {
            let mut s = State::new(&cfg)?;
            let mut bank = Persistent::capture(&cfg, &s, Scope::Global)?;
            bank.version = version;
            bank.vars.roots.insert("cleared".into(), Value::Num(1.));
            bank.vars.roots.insert("count".into(), Value::Num(0.));
            bank.install(&mut s)?;
            s.migrate_global_default(
                None,
                "(cleared == undefined)",
                &["globalvar", "count", "=", "false"],
            );
            assert_eq!(s.vars["count"], Value::Num(0.));
            s.migrate_global_default(
                None,
                "( cleared == undefined )",
                &["globalvar", "cleared", "=", "false"],
            );
            assert_eq!(
                s.vars["cleared"],
                if version == 1 {
                    Value::Bool(true)
                } else {
                    Value::Num(1.)
                }
            );
        }
        Ok(())
    }
    fn sample() -> Catalog {
        Catalog {
            project: project(),
            version: 1,
            slots: BTreeMap::from([(
                4,
                Entry {
                    state: "{}".into(),
                    layers: vec![],
                    info: BTreeMap::from([("text".into(), "Hello".into())]),
                    data: BTreeMap::new(),
                    image: None,
                    playback: Default::default(),
                },
            )]),
        }
    }

    fn player() -> Result<Player> {
        let id = ClientId(3);
        let c = project();
        Ok(Player {
            id,
            s: State::new(&c)?,
            c,
            dict: None,
            script: None,
            loading: None,
            pending: None,
            table: None,
            pool: TaskPool::new("lightvn-save", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        })
    }

    #[test]
    fn startup_thumbnail_yields_to_presenter_until_pixels_arrive() -> Result<()> {
        struct Waiting;
        impl crysirror_core::image_processing::ImageProcess for Waiting {
            fn poll(&mut self) -> crysirror_core::Result<ImageProcessState> {
                Ok(ImageProcessState::Pending)
            }
        }
        let mut p = player()?;
        assert!(p.preparation_pending());
        let slot = sample().slots.remove(&4).unwrap();
        p.pending = Some(platform::Pending::Slots(Pending::Capture(
            4,
            Box::new(slot),
            [64, 48],
            Box::new(Waiting),
        )));
        assert!(!p.preparation_pending());
        assert!(!p.poll_slots(&mut expr::tests::Probe)?);
        assert!(!p.preparation_pending());
        assert!(p.snapshot().is_err());
        Ok(())
    }

    #[test]
    fn rollback_discards_locals_preserves_data_and_caps_history() -> Result<()> {
        let mut p = player()?;
        let mut h = expr::tests::Probe;
        for line in [
            "rollback_points_max 2",
            "var temp = 1",
            "datavar count = 1",
            "rollback_point",
            "datavar count = 2",
            "rollback_point",
            "datavar count = 3",
            "rollback_point_AutoAdd 1",
        ] {
            p.execute(&mut h, line)?;
        }
        p.text_rollback(&mut h)?;
        assert_eq!(p.s.saves.points.len(), 2);
        let s = p.snapshot()?;
        p.execute(&mut h, "rollback_points_clear")?;
        assert!(p.s.saves.points.is_empty());
        p.restore(&s)?;
        for v in [3., 2.] {
            p.execute(&mut h, "rollback")?;
            assert_eq!(p.s.vars["count"], Value::Num(v));
            assert!(!p.s.vars.contains_key("temp"));
        }
        assert!(p.execute(&mut h, "rollback").is_err());
        assert!(p.execute(&mut h, "rollback_points_max -1").is_err());
        Ok(())
    }
    #[test]
    fn early_save_menus_count_within_a_page() -> Result<()> {
        let mut p = player()?;
        let dict =
            "<ScriptStrings><Commands><Command cmd=\"savedataPage\"/></Commands></ScriptStrings>";
        p.dict = Some(Arc::new(Dictionary::parse(dict.as_bytes())?));
        p.s.saves.catalog = Some(Arc::new(sample()));
        for (name, n) in [("vn_slotsPerPage", 3.), ("vn_slotPageMax", 2.)] {
            p.s.vars.insert(name.into(), Value::Num(n));
        }
        let mut h = Host::default();
        for (step, page, text) in [
            ("-", 1, ""),
            ("+", 2, "Hello"),
            ("+", 2, "Hello"),
            ("1", 1, ""),
        ] {
            p.save_control(&mut h, "savedataPage", &[step])?;
            p.fill_slot_page()?;
            assert_eq!(p.slot_page(), Some([page, 2, 3]));
            assert_eq!(p.s.vars["vn_saveinfoStr1"], Value::Text(text.into()));
        }
        Ok(())
    }
    #[test]
    fn metadata_edit_roundtrip() -> Result<()> {
        use Value::{Num, Text, Undefined};
        let mut saves = Saves {
            catalog: Some(Arc::new(sample())),
            ..Default::default()
        };
        let n = Num(4.);
        let key = Text("flag".into());
        let slot = std::slice::from_ref(&n);
        assert_eq!(saves.function("lvSaveExists", slot)?, Value::Bool(true));
        assert_eq!(
            saves.function("lvSaveExists", &[Num(0.)])?,
            Value::Bool(false)
        );
        assert_eq!(
            saves.function("lvSaveInfo", &[n.clone(), Text("text".into())])?,
            Text("Hello".into())
        );
        assert_eq!(
            saves.function("lvSaveImagePath", slot)?,
            Text(String::new())
        );
        assert_eq!(
            saves.function("lvSaveSetDataVar", &[n.clone(), key.clone(), Num(88.)])?,
            Undefined
        );
        assert!(saves.dirty);
        let catalog: Catalog = serde_json::from_slice(&serde_json::to_vec(saves.catalog()?)?)?;
        validate_catalog(&catalog, &project())?;
        saves.catalog = Some(Arc::new(catalog));
        assert_eq!(
            saves.function("lvSaveGetDataVar", &[n, key])?,
            Text("88".into())
        );
        assert!(
            serde_json::from_slice::<Saves>(&serde_json::to_vec(&saves)?)?
                .catalog
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn replay_slot_numbers_remain_sparse_across_catalog_roundtrip() -> Result<()> {
        let mut catalog = sample();
        let item = catalog.slots.remove(&4).unwrap();
        catalog.slots.insert(number(10000)?, item.clone());
        catalog.slots.insert(number(33000)?, item);
        let book: Catalog = serde_json::from_slice(&serde_json::to_vec(&catalog)?)?;
        validate_catalog(&book, &project())?;
        assert_eq!(book.slots.len(), 2);
        let mut saves = Saves {
            catalog: Some(Arc::new(book)),
            ..Default::default()
        };
        for (slot, exists) in [(4, false), (10000, true), (33000, true)] {
            assert_eq!(
                saves.function("lvSaveExists", &[Value::Num(slot as f64)])?,
                Value::Bool(exists)
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_wrong_project_and_unsafe_slot_data() {
        assert!(number(-1).is_err() && number(65536).is_err());
        let mut c = sample();
        c.project.canvas = [1920, 1080];
        assert!(validate_catalog(&c, &project()).is_err());
        c.project = project();
        c.slots
            .get_mut(&4)
            .unwrap()
            .data
            .insert("array".into(), Value::Ref(4));
        assert!(validate_catalog(&c, &project()).is_err());
        let mut saves = Saves {
            catalog: Some(Arc::new(sample())),
            ..Default::default()
        };
        assert!(
            saves
                .function(
                    "lvSaveSetDataVar",
                    &[Value::Num(3.), Value::Text("test".into()), Value::Num(0.)]
                )
                .is_err()
        );
    }
    use crysirror_core::{
        Result as Io,
        service::{AssetReader, EngineQuery, FileSystem, MemoryAssetReader, StorageMetadata},
        state::Command,
    };
    #[derive(Default)]
    struct Files(std::sync::Mutex<BTreeMap<String, Vec<u8>>>);
    impl ClientStorage for Files {
        fn metadata(&self, mount: Mount, name: &str) -> Io<Option<StorageMetadata>> {
            if mount == Mount::Asset && name != "Config/settings.xml" {
                return Ok(None);
            }
            Ok(self
                .0
                .lock()
                .unwrap()
                .get(name)
                .map(|bytes| StorageMetadata {
                    is_directory: false,
                    size: Some(bytes.len() as u64),
                    created_ms: None,
                    modified_ms: None,
                    accessed_ms: None,
                }))
        }
        fn open_read(&self, path: &VfsPath) -> Io<Arc<dyn AssetReader>> {
            Ok(Arc::new(MemoryAssetReader(Arc::from(self.read(path)?))))
        }
        fn open_asset(&self, path: &VfsPath) -> Io<Arc<dyn AssetReader>> {
            self.open_read(path)
        }
        fn read(&self, path: &VfsPath) -> Io<Vec<u8>> {
            self.0
                .lock()
                .unwrap()
                .get(path.relative())
                .cloned()
                .ok_or(crysirror_core::Error::NotFound)
        }
        fn write_atomic(&self, path: &VfsPath, data: &[u8]) -> Io<()> {
            assert_eq!(path.mount(), Mount::Save);
            self.0
                .lock()
                .unwrap()
                .insert(path.relative().to_owned(), data.to_vec());
            Ok(())
        }
        fn list(&self, _: Mount, _: &str) -> Io<Vec<String>> {
            unreachable!()
        }
        fn remove(&self, path: &VfsPath) -> Io<()> {
            assert_eq!(path.mount(), Mount::Save);
            self.0.lock().unwrap().remove(path.relative());
            Ok(())
        }
    }
    #[derive(Default)]
    struct Host {
        files: Arc<Files>,
        preview: Vec<u8>,
    }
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
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn storage(&mut self, id: ClientId) -> Io<Arc<dyn ClientStorage>> {
            assert_eq!(id, ClientId(3));
            Ok(self.files.clone())
        }
        fn query_engine(&mut self, _: ClientId, q: EngineQuery) -> Io<Vec<u8>> {
            let EngineQuery::Layer(id) = q else {
                unreachable!()
            };
            Ok(
                serde_json::to_vec(&json!({"id":id,"parent":(id==13).then_some(10),"rect":[0,0,64,64],"paint":{"kind":"group"}}))
                    .unwrap(),
            )
        }
        fn begin_frame_capture(&mut self, id: ClientId) -> Io<ImageJob> {
            struct Capture(ClientId);
            impl crysirror_core::image_processing::ImageProcess for Capture {
                fn poll(&mut self) -> Io<ImageProcessState> {
                    let image = crysirror_core::image_processing::RgbaImage::new(
                        self.0,
                        [1, 1],
                        Arc::from([1, 2, 3, 255]),
                    )?;
                    Ok(ImageProcessState::Ready(Arc::new(image)))
                }
            }
            Ok(Box::new(Capture(id)))
        }
        fn begin_detached_layers_image(
            &mut self,
            _: ClientId,
            _: [u32; 2],
            _: [i32; 2],
            ops: &[u8],
        ) -> Io<ImageJob> {
            struct Wait;
            impl crysirror_core::image_processing::ImageProcess for Wait {
                fn poll(&mut self) -> Io<ImageProcessState> {
                    Ok(ImageProcessState::Pending)
                }
            }
            self.preview = ops.to_vec();
            Ok(Box::new(Wait))
        }
    }
    fn drain(p: &mut Player, h: &mut Host) -> Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while p.pending.is_some() {
            ensure!(
                std::time::Instant::now() < deadline,
                "variable worker timeout"
            );
            p.poll_slots(h)?;
            std::thread::yield_now();
        }
        Ok(())
    }
    #[test]
    fn live_scopes_survive_slot_but_temporary_roots_expire() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        h.files.0.lock().unwrap().insert("Config/settings.xml".into(),br#"<BasketNovel><GameSettings vn_sysWindowMode="1"><vnvar name="vn_sysBgmVolume"><value type="4" number="25"/></vnvar><vnvar name="vn_sysTextSkipOn"><value type="47" number="99"/></vnvar></GameSettings></BasketNovel>"#.to_vec());
        assert!(!p.ensure_persistent(&mut h)?);
        assert!(p.snapshot().is_err());
        drain(&mut p, &mut h)?;
        assert_eq!(p.s.vars["vn_sysBgmVolume"], Value::Num(25.));
        assert_eq!(p.s.vars["vn_sysTextSkipOn"], Value::Bool(false));
        for line in [
            "globalvar flag = false",
            "datavar passed = true",
            "datavar point = lvCreateVarList(2, 7)",
            "globalvar shared = lvCreateVarList(1, 8)",
            "globalvar alias = shared",
            r#"( lvListPushBack(alias, "") )"#,
            "globalvar shared[1] = 23",
            "systemvar vn_sysBgmVolume = 60",
            "saveSystemVars",
            "quickSave",
            "temp_globalvar session = 99",
            "globalvar shared[0] = 9",
            "systemvar vn_sysBgmVolume = 91",
            "datavar point[0] = 42",
            "quickLoad",
        ] {
            p.execute(&mut h, line)?;
            drain(&mut p, &mut h)?;
        }
        let first = Value::Num(0.);
        assert_eq!(p.s.heap.at(&p.s.vars["point"], &first)?, Value::Num(7.));
        assert_eq!(p.s.heap.at(&p.s.vars["shared"], &first)?, Value::Num(9.));
        assert_eq!(p.s.vars["alias"], p.s.vars["shared"]);
        assert_eq!(p.s.vars["passed"].display()?, "true");
        assert_eq!(
            p.s.saves.catalog()?.slots[&0].data["passed"],
            Value::Bool(true)
        );
        assert_eq!(
            p.s.heap.at(&p.s.vars["alias"], &Value::Num(1.))?,
            Value::Num(23.)
        );
        assert_eq!(p.s.vars["vn_sysBgmVolume"], Value::Num(91.));
        assert!(!p.s.vars.contains_key("session"));
        let mut b = player()?;
        assert!(!b.ensure_persistent(&mut h)?);
        drain(&mut b, &mut h)?;
        assert_eq!(b.s.heap.at(&b.s.vars["alias"], &first)?, Value::Num(8.));
        assert_eq!(b.s.vars["vn_sysBgmVolume"], Value::Num(60.));
        assert_eq!(b.s.vars["flag"].display()?, "false");
        assert!(!b.s.vars.contains_key("point"));
        p.execute(&mut h, "saveGlobalVars")?;
        drain(&mut p, &mut h)?;
        let mut c = player()?;
        c.ensure_persistent(&mut h)?;
        drain(&mut c, &mut h)?;
        assert_eq!(c.s.heap.at(&c.s.vars["alias"], &first)?, Value::Num(9.));
        assert_eq!(c.s.vars["vn_sysBgmVolume"], Value::Num(60.));
        for _ in 0..2 {
            c.system_file(&mut h, "deleteglobalinfo", &[])?;
            drain(&mut c, &mut h)?;
        }
        assert!(c.s.vars.contains_key("flag"));
        let mut d = player()?;
        d.ensure_persistent(&mut h)?;
        drain(&mut d, &mut h)?;
        assert!(!d.s.vars.contains_key("flag"));
        assert_eq!(d.s.vars["vn_sysBgmVolume"], Value::Num(60.));
        Ok(())
    }
    #[test]
    fn repeated_screenshots_are_separate_png_files() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for _ in 0..2 {
            p.execute(&mut h, "screenshot")?;
            assert!(!p.preparation_pending());
            drain(&mut p, &mut h)?;
        }
        let files = h.files.0.lock().unwrap();
        assert_eq!(files.len(), 2);
        for (name, data) in files.iter() {
            assert!(name.starts_with("Screenshots/") && name.ends_with(".png"));
            assert_eq!(
                data,
                &crysirror_image::encode_png_pixels(1, 1, &[1, 2, 3, 255])?
            );
        }
        Ok(())
    }
    #[test]
    fn shadowed_collection_keeps_its_root_and_binding() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "globalvar named = lvCreateVarList(1, 2)")?;
        let old = p.s.vars.insert("named".into(), Value::Bool(false)).unwrap();
        p.s.at.shadows.insert("named".into(), old.clone());
        let literal = Value::Text("lvGetVar(\"named\")".into());
        p.s.set_scoped_value("datavar", "literal", literal.clone())?;
        let globals = Variables::select(&p.s, |scope| scope == Scope::Global)?;
        assert_eq!(globals.roots["named"], old);
        assert_eq!(globals.heap.at(&old, &Value::Num(0.))?, Value::Num(2.));
        assert_eq!(p.capture_slot(&mut h)?.data["literal"], literal);
        p.clear_scoped(&mut h, &[])?;
        assert_eq!(p.s.vars["named"], old);
        assert!(!p.s.vars.contains_key("literal"));
        Ok(())
    }
    #[test]
    fn separate_capture_ranges_keep_live_objects() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for (name, id) in [("sys_bg", 10), ("UI_date", 11), ("bg", 12)] {
            p.s.pictures.insert(name.into(), Picture { id });
        }
        p.execute(&mut h, "noSaveRange sys.*")?;
        p.execute(&mut h, "noSaveSSRange UI.*")?;
        assert!(p.execute(&mut h, "noSaveRange [").is_err());
        let entry = p.capture_slot(&mut h)?;
        assert_eq!(
            entry.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            [11, 12]
        );
        p.apply_slot(&mut h, Action::Save(2, Some([64, 64])))?;
        let preview: serde_json::Value = serde_json::from_slice(&h.preview)?;
        let layers = preview[0]["layer"]["paint"]["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1]["id"], 12);
        assert_eq!(p.s.pictures.len(), 3);
        p.s.pictures.insert("child".into(), Picture { id: 13 });
        p.s.parents.insert(13, 10);
        let saved: State = serde_json::from_str(&p.capture_slot(&mut h)?.state)?;
        assert!(saved.parents.is_empty());
        assert!(!saved.pictures.contains_key("child"));
        assert_eq!(p.s.parents.get(&13), Some(&10));
        Ok(())
    }
    #[test]
    fn stale_bank_and_corrupt_references_are_rejected() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "globalvar score = 4")?;
        p.execute(&mut h, "datavar flag = 3")?;
        p.execute(&mut h, "clearVars")?;
        assert!(p.s.vars.contains_key("score") && !p.s.vars.contains_key("flag"));
        assert!(p.execute(&mut h, "systemvar score = 5").is_err());
        let mut b = Persistent::capture(&p.c, &p.s, Scope::Global)?;
        assert!(b.validate(&p.c, Scope::System).is_err());
        b.vars.roots.insert("bad".into(), Value::Ref(7));
        assert!(b.validate(&p.c, Scope::Global).is_err());
        p.execute(&mut h, "clearVars 2")?;
        drain(&mut p, &mut h)?;
        assert!(p.s.vars.is_empty());
        Ok(())
    }
}
