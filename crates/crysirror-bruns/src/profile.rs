// SPDX-License-Identifier: MPL-2.0
//! A3 save slots and their two script modes. Checkpoints exclude the slot
//! table itself. The adapter snapshot persists the entire table.
use super::*;
use vm::State;

pub(crate) trait Record: serde::de::DeserializeOwned {
    fn config(&self) -> &Config;
}
impl Record for State {
    fn config(&self) -> &Config {
        &self.config
    }
}
impl Record for SaveData {
    fn config(&self) -> &Config {
        &self.config
    }
}

// Earlier A3 profiles kept only the TouchMap tag, without the regions or
// message window. Accept the old projection only if *every* saved setting
// agrees with the installation. Never rewrite files during migration.
pub(crate) fn decode_record<T: Record>(bytes: &[u8], config: &Config) -> Result<T> {
    let parsed = serde_json::from_slice::<T>(bytes);
    if parsed.as_ref().is_ok_and(|r| r.config() == config) {
        return Ok(parsed?);
    }
    #[derive(Deserialize)]
    struct Header {
        config: serde_json::Value,
    }
    let header: Header = serde_json::from_slice(bytes)?;
    if header.config["settings"].get("message").is_some() {
        return Ok(parsed?);
    }
    let mut expected = serde_json::to_value(config)?;
    let settings = &mut expected["settings"];
    settings.as_object_mut().unwrap().remove("message");
    for part in settings["parts"].as_object_mut().unwrap().values_mut() {
        if part["content"].get("TouchMap").is_some() {
            part["content"] = json!("TouchMap");
        }
    }
    if header.config != expected {
        return Ok(parsed?);
    }
    drop(parsed);
    let mut record: serde_json::Value = serde_json::from_slice(bytes)?;
    record["config"] = serde_json::to_value(config)?;
    Ok(serde_json::from_value(record)?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Slot {
    scene: i32,
    timestamp: i32,
    comment: String,
    data: String,
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Profile {
    slots: BTreeMap<i32, Slot>,
    quick: Option<Slot>,
    routes: BTreeMap<i32, Slot>,
    last_point: Option<i32>,
    route: Option<i32>,
    pub system: bool,
    suspended: Option<Slot>,
}
impl Profile {
    pub fn has_routes(&self) -> bool {
        !self.routes.is_empty()
    }
    fn entries(&self) -> impl Iterator<Item = &Slot> {
        self.slots
            .values()
            .chain(self.routes.values())
            .chain(self.quick.iter())
            .chain(self.suspended.iter())
    }
    fn bytes(&self) -> usize {
        self.entries().map(|s| s.comment.len() + s.data.len()).sum()
    }
    pub fn valid(&self) -> bool {
        self.entries().count() <= 1024 && self.bytes() <= 16 << 20
    }
    fn capture(s: &mut State, scene: i32, timestamp: i32, comment: String) -> Result<Slot> {
        let profile = std::mem::take(&mut s.profile);
        let data = serde_json::to_string(s);
        s.profile = profile;
        let data = data?;
        ensure!(
            s.profile.entries().count() < 1024
                && s.profile.bytes() + data.len() + comment.len() <= 16 << 20,
            "Bruns checkpoint limit"
        );
        Ok(Slot {
            scene,
            timestamp,
            comment,
            data,
        })
    }
    fn user_checkpoint(s: &mut State, scene: i32, timestamp: i32, comment: String) -> Result<Slot> {
        if s.profile.system
            && let Some(saved) = &s.profile.suspended
        {
            ensure!(
                s.profile.entries().count() < 1024
                    && s.profile.bytes() + saved.data.len() + comment.len() <= 16 << 20,
                "Bruns checkpoint limit"
            );
            Ok(Slot {
                scene,
                timestamp,
                comment,
                data: saved.data.clone(),
            })
        } else {
            Self::capture(s, scene, timestamp, comment)
        }
    }
    fn decode(&self, slot: &Slot, cfg: &Config) -> Result<State> {
        let restored: State = decode_record(slot.data.as_bytes(), cfg)?;
        ensure!(
            restored.config == *cfg
                && restored.valid()
                && restored.profile.entries().next().is_none()
                && !restored.visual.blocking()
                && !restored.services.planes.blocking()
                && !restored.services.gl.blocking()
                && !restored.services.clock,
            "invalid Bruns checkpoint"
        );
        Ok(restored)
    }
}
impl Player {
    pub fn enter_menu(&mut self, scene: i32) -> Result<()> {
        let s = &mut self.state;
        if !s.profile.system {
            s.profile.suspended = Some(Profile::capture(s, s.frame.scene, 0, String::new())?);
        }
        s.profile.system = true;
        s.system_scene(scene);
        Ok(())
    }
    pub fn resume_user(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if !self.state.profile.system {
            return Ok(false);
        }
        let Some(saved) = self.state.profile.suspended.take() else {
            return Ok(false);
        };
        let user = self.state.profile.decode(&saved, &self.state.config)?;
        self.state.profile.system = false;
        self.change_program(h, user)?;
        Ok(true)
    }
    // 0x20b91 resumes the system title on return from the outer user set.
    pub fn return_to_title(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut next = State::new(self.state.config.clone());
        next.frame.scene = 9000;
        self.state.profile.system = true;
        self.change_program(h, next)?;
        self.flush(h)
    }
    fn change_program(&mut self, h: &mut dyn HostServices, mut next: State) -> Result<()> {
        let s = &mut self.state;
        let mut layers = vec![];
        s.visual.withdraw(s.config.canvas, &mut layers);
        s.services.planes.withdraw(&mut layers);
        s.services.gl.withdraw(&mut layers);
        if s.services.message_live {
            layers.extend([json!({"op":"remove","id":2}), json!({"op":"remove","id":1})]);
        }
        next.visual.republish(next.config.canvas, &mut layers);
        next.services
            .planes
            .republish(next.config.canvas, &mut layers)?;
        next.services.gl.republish(&mut layers)?;
        next.services.message_live = false;
        next.services.inherit(&mut s.services);
        next.profile = std::mem::take(&mut s.profile);
        next.read_marks = std::mem::take(&mut s.read_marks);
        next.reflag = 1;
        next.down = s.down;
        ensure!(next.valid(), "invalid Bruns restored profile");
        visual::send(h, self.id, layers)?;
        self.audio.shutdown(h)?;
        self.state = next;
        self.message(h)
    }
    pub fn profile_call(
        &mut self,
        h: &mut dyn HostServices,
        op: i32,
        a: &[vm::Value],
    ) -> Result<()> {
        let n = |i: usize| {
            a.get(i)
                .map(vm::Value::int)
                .context("missing Bruns profile operand")
        };
        let s = &mut self.state;
        let mut next = None;
        let mut result = 0;
        match op {
            4200 => {
                let [slot, sce, time, comment] = [n(0)?, n(1)?, n(2)?, n(3)?];
                if let Some(saved) = s.profile.slots.get(&slot) {
                    s.services.store(comment, saved.comment.clone(), false)?;
                    let (scene, timestamp) = (saved.scene, saved.timestamp);
                    s.write_word(sce, scene)?;
                    s.write_word(time, timestamp)?;
                    result = 1;
                }
            }
            4201 => {
                let [slot, scene, time] = [n(0)?, n(1)?, n(2)?];
                let text = s
                    .services
                    .resolve(a.get(3).context("missing Bruns save comment")?)
                    .to_owned();
                let saved = Profile::user_checkpoint(s, scene, time, text)?;
                s.profile.slots.insert(slot, saved);
            }
            4202 | 4205 => {
                let saved = if op == 4202 {
                    s.profile.slots.get(&n(0)?)
                } else {
                    s.profile.quick.as_ref()
                };
                if let Some(slot) = saved {
                    let loaded = s.profile.decode(slot, &s.config)?;
                    if s.profile.system {
                        s.profile.suspended = Some(slot.clone());
                        result = 1;
                    } else {
                        next = Some(loaded);
                    }
                }
            }
            4203 => {
                if let Some(saved) = s.profile.slots.get_mut(&n(0)?) {
                    let comment = s
                        .services
                        .resolve(a.get(1).context("missing Bruns save comment")?)
                        .to_owned();
                    let old = std::mem::replace(&mut saved.comment, comment);
                    if !s.profile.valid() {
                        s.profile.slots.get_mut(&n(0)?).unwrap().comment = old;
                        bail!("Bruns comment limit");
                    }
                }
            }
            4204 => {
                s.profile.quick = Some(Profile::user_checkpoint(
                    s,
                    s.frame.scene,
                    0,
                    String::new(),
                )?)
            }
            4400 => {
                let point = n(0)?;
                if point < 0 || s.profile.routes.contains_key(&point) {
                    result = -1;
                } else {
                    let slot = Profile::capture(s, s.frame.scene, 0, String::new())?;
                    s.profile.routes.insert(point, slot);
                    s.profile.last_point = Some(point);
                    s.profile.route.get_or_insert(0);
                }
            }
            4401 | 4410 | 4430 if !s.profile.system => result = -1,
            4430 => {
                let params = [n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?, n(6)?, n(7)?];
                for (&point, p) in &s.config.settings.points {
                    if p.page == params[0] && s.profile.routes.contains_key(&point) {
                        s.services
                            .planes
                            .flow_point(h, self.id, &s.config, point, params)?;
                    }
                }
            }
            4401 => {
                let point = n(0)?;
                if let Some(slot) = s.profile.routes.get(&point) {
                    next = Some(s.profile.decode(slot, &s.config)?);
                    s.profile.last_point = Some(point);
                }
            }
            4410 => {
                s.profile.routes.clear();
                s.profile.route = None;
                s.profile.last_point = None;
            }
            4411 => result = s.profile.route.unwrap_or(-1),
            4412 => result = s.profile.last_point.unwrap_or(-1),
            6000 => s.halted = true,
            6001 | 6007 | 6002 | 6003 => {
                let (code, scene) = match op {
                    6001 => (50, n(0)?),
                    6007 => (51, -1),
                    6002 => (if n(1)? == 0 { 52 } else { 53 }, n(0)?),
                    _ => (n(0)?, n(1)?),
                };
                match code {
                    -1 | 8 => s.halted = true,
                    // 0x1fd68 indexes the event table by code + 1.
                    // 0x25440 translates event targets to system scenes.
                    2..=7 | 9 | 10 | 14 | 15 => {
                        let target = match code {
                            2 => 9006,
                            3 => 9002,
                            4 => 9003,
                            5 => 9007,
                            6 => 9001,
                            7 => 9000,
                            9 => 9017,
                            10 => 9004,
                            14 => 9014,
                            _ => 9015,
                        };
                        if code == 7 {
                            s.profile.suspended = None;
                        }
                        return self.enter_menu(target);
                    }
                    1 | 43 => {
                        let skip = code == 1;
                        if self.resume_user(h)? || !self.state.profile.system {
                            self.state.services.skip = skip;
                        }
                        return Ok(());
                    }
                    19 => {
                        let flag = s.services.flags.entry(258).or_default();
                        *flag = i32::from(*flag == 0);
                        let enabled = *flag;
                        return self.desktop_call(h, 6006, &[vm::Value::Int(enabled)]);
                    }
                    0 | 13 => return Ok(()),
                    50 | 51 | 52 | 53 => {
                        if code == 50 && scene >= 0 {
                            return self.enter_menu(scene);
                        }
                        if code == 51 && !s.profile.system {
                            s.profile.suspended =
                                Some(Profile::capture(s, s.frame.scene, 0, String::new())?);
                        }
                        let system = code <= 51;
                        if system != s.profile.system || code == 50 {
                            if !system && scene < 0 {
                                let slot = s
                                    .profile
                                    .suspended
                                    .as_ref()
                                    .context("Bruns has no suspended user program")?;
                                next = Some(s.profile.decode(slot, &s.config)?);
                            } else {
                                let mut fresh = State::new(s.config.clone());
                                fresh.frame.scene = if scene >= 0 { scene } else { s.config.scene };
                                next = Some(fresh);
                            }
                            if !system {
                                s.profile.suspended = None;
                            }
                            s.profile.system = system;
                        }
                    }
                    _ => bail!("unimplemented Bruns system event {code}"),
                }
            }
            6005 => {
                self.flush(h)?;
                return Ok(());
            }
            6004 => result = i32::from(!s.profile.system),
            _ => bail!("unimplemented Bruns profile command {op}"),
        }
        s.reflag = result;
        if let Some(program) = next {
            self.change_program(h, program)?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SaveData {
    config: Config,
    flags: BTreeMap<i32, i32>,
    strings: BTreeMap<i32, String>,
    marks: std::collections::BTreeSet<(i32, i32)>,
    profile: Profile,
}

const FILE: &str = "bruns-a3-profile.json";
const MAX_DISK: u64 = 48 << 20;
impl SaveData {
    fn encode(s: &mut State) -> Result<Vec<u8>> {
        let mut data = Self {
            config: s.config.clone(),
            flags: std::mem::take(&mut s.services.flags),
            strings: std::mem::take(&mut s.services.saved),
            marks: std::mem::take(&mut s.read_marks),
            profile: std::mem::take(&mut s.profile),
        };
        let suspended = data.profile.suspended.take();
        let mode = std::mem::take(&mut data.profile.system);
        let encoded = serde_json::to_vec(&data);
        s.services.flags = data.flags;
        s.services.saved = data.strings;
        s.read_marks = data.marks;
        s.profile = data.profile;
        s.profile.suspended = suspended;
        s.profile.system = mode;
        let bytes = encoded?;
        ensure!(bytes.len() as u64 <= MAX_DISK, "Bruns profile limit");
        Ok(bytes)
    }
    pub fn load(
        fs: &dyn crysirror_core::service::ClientStorage,
        config: &Config,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Option<Self>> {
        let path = VfsPath::new(Mount::Save, FILE)?;
        if !fs.exists(&path) {
            return Ok(None);
        }
        let reader = fs.open_read(&path)?;
        let bytes = crysirror_resource::io::read_all_checked(reader.as_ref(), MAX_DISK, check)?;
        Ok(Some(decode_record(&bytes, config)?))
    }
    pub fn install(self, s: &mut State) -> Result<()> {
        ensure!(
            s.config == self.config,
            "Bruns profile belongs to a different game"
        );
        let system = s.profile.system;
        s.profile = self.profile;
        s.profile.system = system;
        s.services.flags = self.flags;
        s.services.saved = self.strings;
        s.read_marks = self.marks;
        ensure!(s.valid(), "invalid Bruns profile");
        Ok(())
    }
}
impl Player {
    pub fn flush(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let bytes = SaveData::encode(&mut self.state)?;
        let path = VfsPath::new(Mount::Save, FILE)?;
        self.writing = Some(
            h.storage(self.id)?
                .begin_write_atomic(&path, bytes.into())?,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vm::Value::{Int as I, Text as T};
    fn fresh() -> State {
        State::new(Config::from_settings("scene".into(), None).unwrap())
    }
    #[test]
    fn legacy_ui_profile_preserves_flags_and_requires_the_same_game() {
        let mut s = fresh();
        s.services.flags.insert(47, 23);
        s.config.settings.message = Some(a3::MessageWindow {
            rect: [0, 380, 800, 220],
            text: [10, 10, 780, 200],
            font: 20,
            background: None,
            controls: vec![],
        });
        for with_touch_map in [false, true] {
            if with_touch_map {
                s.config.settings.parts.insert(
                    31,
                    a3::Part {
                        size: None,
                        content: a3::PartContent::TouchMap(Some(vec![[0, 0, 100, 100]])),
                    },
                );
            }
            let mut old: serde_json::Value =
                serde_json::from_slice(&SaveData::encode(&mut s).unwrap()).unwrap();
            let settings = &mut old["config"]["settings"];
            settings.as_object_mut().unwrap().remove("message");
            if with_touch_map {
                settings["parts"]["31"]["content"] = json!("TouchMap");
            }
            let bytes = serde_json::to_vec(&old).unwrap();
            let mut reboot = State::new(s.config.clone());
            decode_record::<SaveData>(&bytes, &s.config)
                .unwrap()
                .install(&mut reboot)
                .unwrap();
            assert_eq!(reboot.services.flags[&47], 23);
            assert_eq!(reboot.config, s.config);
            let mut other = fresh();
            other.config.canvas = [640, 480];
            assert!(
                decode_record::<SaveData>(&bytes, &other.config)
                    .and_then(|profile| profile.install(&mut other))
                    .is_err()
            );
        }
    }
    #[test]
    fn profile_does_not_nest_slots_or_overwrite_the_suspended_stack() {
        let mut state = fresh();
        userfunc::dispatch(&mut state, &[I(4111), I(7), I(9)]).unwrap();
        userfunc::dispatch(&mut state, &[I(4113), I(1), T("player".into())]).unwrap();
        state.frame.pc = 18;
        let a = Profile::capture(&mut state, 1, 9, "first".into()).unwrap();
        let size = a.data.len();
        state.profile.slots.insert(1, a);
        let b = Profile::capture(&mut state, 1, 10, "second".into()).unwrap();
        assert_eq!(size, b.data.len());
        state.profile.suspended = Some(b);
        state.profile.system = true;
        let data = SaveData::encode(&mut state).unwrap();
        assert!(state.profile.system && state.profile.suspended.is_some());
        let mut reboot = fresh();
        serde_json::from_slice::<SaveData>(&data)
            .unwrap()
            .install(&mut reboot)
            .unwrap();
        assert!(!reboot.profile.system && reboot.profile.suspended.is_none());
        assert_eq!(reboot.services.flags[&7], 9);
        assert_eq!(reboot.services.saved[&1], "player");
        let slot = &reboot.profile.slots[&1];
        assert_eq!(
            reboot
                .profile
                .decode(slot, &reboot.config)
                .unwrap()
                .frame
                .pc,
            18
        );
    }
}
