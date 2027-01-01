// SPDX-License-Identifier: MPL-2.0
//! Named voice sequences and replay are scenario policy. Source clocks,
// channel transport, deferred asset decoding and mixing belong to the host.
use super::*;
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Audio {
    always_restart: bool,
    #[serde(default)]
    log_amplitude: bool,
    #[serde(default)]
    followers: BTreeMap<String, String>,
    #[serde(skip)]
    levels: Option<[f32; 3]>,
    #[serde(default)]
    factors: BTreeMap<String, f32>,
    voices: BTreeMap<String, Sequence>,
    last: Option<Clip>,
    new_voice: bool,
    clips: BTreeMap<String, Clip>,
    mode: Option<(u8, u32)>,
    checks: BTreeMap<String, Check>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Check {
    name: String,
    after: u64,
    cmd: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Sequence {
    template: String,
    next: u32,
    options: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Clip {
    #[serde(default)]
    space: Vec<String>,
    kind: String,
    name: String,
    file: String,
    gain: f32,
    looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    region: Option<(u64, u64)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Playback {
    frame: u64,
    paused: bool,
}

impl Clip {
    fn request(&self, channel: u32, gain: f32, cursor: Option<&Playback>) -> Result<AudioRequest> {
        let (root, bus) = match self.kind.as_str() {
            "bgm" => ("BGM", PcmBus::Music),
            "voice" | "bgvoice" => ("Voices", PcmBus::Voice),
            "soundEffect" => ("SFX", PcmBus::Sfx),
            _ => bail!("invalid sound kind"),
        };
        ensure!(
            channel < 256
                && self.name.len() <= 256
                && self.file.len() <= 1024
                && self.gain.is_finite()
                && self.gain >= 0.
                && gain.is_finite()
                && gain >= 0.
                && self.region.is_none_or(|(a, b)| self.looping && a < b),
            "invalid clip"
        );
        Ok(AudioRequest::PlayAsset {
            channel,
            source: AudioAsset {
                path: VfsPath::new(Mount::Asset, &path(root, &self.file)?)?,
                frame_limit: None,
            },
            intro: None,
            parameters: AudioParameters {
                bus,
                looping: self.looping,
                loop_start: self.region.map_or(0, |r| r.0),
                loop_end: self.region.map(|r| r.1),
                start_frame: cursor.map(|c| c.frame),
                paused: cursor.is_some_and(|c| c.paused),
                gain,
                ..Default::default()
            },
        })
    }
}

impl Player {
    pub(super) fn slot_playback(&self, h: &dyn HostServices) -> Result<BTreeMap<String, Playback>> {
        let mut active = BTreeMap::new();
        for (name, &ch) in &self.s.channels {
            // Followers use the parent transport and resynchronise on poll.
            if self.s.sound.followers.contains_key(name) {
                continue;
            }
            ensure!(!self.audio.is_pending(ch), "slot during sound preparation");
            if let Some(info) = h.audio_info(self.id, ch)?
                && info.source_playing
                && !info.stopping
                && !info.gain_stop_after_fade
            {
                ensure!(
                    self.s.sound.clips.contains_key(name),
                    "missing slot audio source"
                );
                active.insert(
                    name.clone(),
                    Playback {
                        frame: info.position_frames,
                        paused: info.paused,
                    },
                );
            }
        }
        Ok(active)
    }
}

impl State {
    fn channel_id(&self, name: &str) -> Result<u32> {
        if let Some(&id) = self.channels.get(name) {
            return Ok(id);
        }
        // Excluding a menu channel from a slot leaves gaps in the map.
        let mut used = [false; 256];
        for &id in self.channels.values() {
            *used.get_mut(id as usize).context("invalid audio channel")? = true;
        }
        Ok(used.iter().position(|&b| !b).context("channel limit")? as u32)
    }
    pub(super) fn slot_requests(
        &self,
        playing: &BTreeMap<String, Playback>,
    ) -> Result<Vec<AudioRequest>> {
        let mut seen = std::collections::BTreeSet::new();
        playing
            .iter()
            .map(|(name, cursor)| {
                let ch = *self
                    .channels
                    .get(name)
                    .context("missing slot audio channel")?;
                let clip = self
                    .sound
                    .clips
                    .get(name)
                    .context("missing slot audio clip")?;
                ensure!(
                    seen.insert(ch)
                        && clip.name == *name
                        && !self.sound.followers.contains_key(name),
                    "invalid slot audio binding"
                );
                clip.request(ch, self.sound_gain(name), Some(cursor))
            })
            .collect()
    }
}

// Native voice names use one decimal printf field. A format supplied by a
// script is never passed to a variadic formatter.
pub(super) fn numbered(template: &str, index: u32) -> Result<String> {
    let (prefix, rest) = template
        .split_once('%')
        .context("expected voice sequence field")?;
    let (padding, suffix) = rest.split_once('d').context("voice number format")?;
    ensure!(
        template.len() <= 1024 && !suffix.contains('%'),
        "invalid voice path format"
    );
    let width = if padding.is_empty() {
        0
    } else {
        padding
            .strip_prefix('0')
            .context("expected decimal zero padding")?
            .parse::<usize>()?
    };
    ensure!(width <= 10, "voice number width");
    Ok(format!("{prefix}{index:0width$}{suffix}"))
}
pub(super) fn key(name: &str) -> &str {
    match name {
        "背景音" | "vn_sysBGM" => "bgm",
        other => other,
    }
}
fn offset(info: &crysirror_core::service::AudioPlaybackInfo) -> Result<u64> {
    ensure!(info.source_rate > 0, "invalid source clock");
    Ok(u64::try_from(
        u128::from(info.position_frames) * 1000 / u128::from(info.source_rate),
    )?)
}
impl State {
    pub(super) fn audio_offset(
        &self,
        h: &dyn HostServices,
        client: ClientId,
        name: &str,
    ) -> Result<Option<u64>> {
        let channel = *self.channels.get(key(name)).context("unknown channel")?;
        h.audio_info(client, channel)?
            .as_ref()
            .map(offset)
            .transpose()
    }
}
impl Audio {
    pub(super) fn in_scope(
        &self,
        key: &str,
        spaces: &[(String, bool)],
        scope: objects::ScreenScope,
    ) -> bool {
        self.clips
            .get(key)
            .is_none_or(|clip| scope.includes(&clip.space, spaces))
    }
    pub(super) fn omit_from_slot(&mut self, re: &objects::NamePattern) {
        self.checks
            .retain(|name, check| !re.is_match(name) && !re.is_match(&check.name));
        self.clips.retain(|name, _| !re.is_match(name));
        self.factors.retain(|name, _| !re.is_match(name));
        self.followers
            .retain(|name, parent| !re.is_match(name) && !re.is_match(parent));
    }
    pub(super) fn detach(&mut self, name: &str) {
        self.followers.remove(key(name));
    }
    pub(super) fn voice_names(&self) -> Vec<String> {
        self.clips
            .values()
            .filter(|c| c.kind == "voice")
            .map(|c| c.name.clone())
            .collect()
    }
    pub(super) fn take_voice(&mut self) -> Option<String> {
        std::mem::take(&mut self.new_voice)
            .then(|| self.last_voice())
            .flatten()
    }
    pub(super) fn last_voice(&self) -> Option<String> {
        self.last.as_ref().map(|c| c.file.clone())
    }
    pub(super) fn valid(&self) -> bool {
        self.followers.iter().all(|(name, target)| {
            name != target
                && self.clips.contains_key(target)
                && self.clips.contains_key(name)
                && !self.followers.contains_key(target)
        }) && self.factors.len() <= 256
            && self.factors.iter().all(|(key, value)| {
                self.clips.contains_key(key) && value.is_finite() && *value >= 0.
            })
            && self.voices.len() <= 256
            && self.checks.len() <= 128
            && self.clips.len() <= 256
            && self.clips.values().chain(self.last.iter()).all(|c| {
                c.space.len() <= 64
                    && c.space.iter().all(|n| n.len() <= 256)
                    && c.gain.is_finite()
                    && c.gain >= 0.
                    && c.name.len() <= 256
                    && c.file.len() <= 1024
                    && c.region.is_none_or(|(start, end)| c.looping && start < end)
            })
    }
    pub(super) fn gain(&self, name: &str) -> f32 {
        self.clips.get(name).map_or(1., |c| c.gain)
    }
    pub(super) fn checking(&self) -> bool {
        !self.checks.is_empty() || !self.followers.is_empty()
    }
    pub(super) fn is_check(&self, name: &str) -> bool {
        self.checks.contains_key(name)
    }
}
fn category(kind: &str) -> usize {
    match kind {
        "bgm" => 0,
        "voice" | "bgvoice" => 1,
        _ => 2,
    }
}
impl State {
    fn audio_levels(&self) -> [f32; 3] {
        let value = |key: &str, default: f64| {
            self.vars
                .get(key)
                .and_then(|v| v.num().ok())
                .unwrap_or(default)
        };
        let gain = |level: &str, switch: &str| {
            if value(switch, 1.) == 0. {
                0.
            } else {
                (value(level, 100.) / 100.).clamp(0., 1.) as f32
            }
        };
        let master = gain("vn_sysMasterVolume", "vn_sysMasterVolumeOn");
        [
            gain("vn_sysBgmVolume", "vn_sysBgmVolumeOn"),
            gain("vn_sysVoiceVolume", "vn_sysVoiceVolumeOn"),
            gain("vn_sysSfxVolume", "vn_sysSfxVolumeOn"),
        ]
        .map(|v| v * master)
    }
    pub(super) fn sound_gain(&self, name: &str) -> f32 {
        if self.sound.followers.contains_key(name) {
            return self.sound.gain(name) * self.sound.factors.get(name).copied().unwrap_or(1.);
        }
        let mix = self
            .sound
            .clips
            .get(name)
            .map_or(1., |clip| self.audio_levels()[category(&clip.kind)]);
        self.sound.gain(name) * mix * self.sound.factors.get(name).copied().unwrap_or(1.)
    }
    pub(super) fn set_sound_level(&mut self, name: &str, factor: f32) -> f32 {
        if self.sound.clips.contains_key(name) {
            self.sound.factors.insert(name.into(), factor);
        }
        self.sound_gain(name)
    }
}
impl Player {
    pub(super) fn extra_sound(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        silent: bool,
    ) -> Result<()> {
        match (op, args) {
            ("logAmplitude", [value]) => self.s.sound.log_amplitude = value.parse()?,
            ("logAmplitude", []) => self.s.sound.log_amplitude = false,
            ("syncSound" | "syncSound0", [name, file, target]) => {
                let (name, target) = (key(name), key(target));
                ensure!(
                    !name.is_empty()
                        && name.len() <= 256
                        && file.len() <= 1024
                        && name != target
                        && !self.s.sound.followers.contains_key(target)
                        && !self.s.sound.followers.values().any(|v| v == name),
                    "invalid Light.vn sync target"
                );
                path("BGM", file)?;
                let kind = self
                    .s
                    .sound
                    .clips
                    .get(target)
                    .context("missing sync target")?
                    .kind
                    .clone();
                let parent = *self
                    .s
                    .channels
                    .get(target)
                    .context("missing sync channel")?;
                let channel = self.s.channel_id(name)?;
                let factor = if silent || op == "syncSound0" { 0. } else { 1. };
                let start = if self.audio.is_pending(parent) {
                    None
                } else {
                    Some(
                        h.audio_info(self.id, parent)?
                            .filter(|i| i.source_playing)
                            .context("inactive sync target")?,
                    )
                };
                let clip = Clip {
                    space: self.s.spaces.iter().map(|(name, _)| name.clone()).collect(),
                    kind,
                    name: name.into(),
                    file: file.to_string(),
                    gain: start.map_or(0., |i| i.gain),
                    looping: false,
                    region: None,
                };
                if let Some(info) = start {
                    self.start_follower(h, channel, &clip, &info, factor)?;
                } else if self.s.channels.contains_key(name) {
                    self.audio.stop(h, channel, 0.)?;
                }
                self.s.channels.insert(name.into(), channel);
                self.s.sound.clips.insert(name.into(), clip);
                self.s.sound.factors.insert(name.into(), factor);
                self.s.sound.followers.insert(name.into(), target.into());
            }
            _ => bail!("invalid {op} operands"),
        }
        Ok(())
    }
    fn start_follower(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        clip: &Clip,
        parent: &crysirror_core::service::AudioPlaybackInfo,
        factor: f32,
    ) -> Result<()> {
        let bus = match category(&clip.kind) {
            0 => PcmBus::Music,
            1 => PcmBus::Voice,
            _ => PcmBus::Sfx,
        };
        self.audio.begin(
            h,
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path: VfsPath::new(Mount::Asset, &path("BGM", &clip.file)?)?,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    bus,
                    start_ms: offset(parent)?,
                    paused: parent.paused,
                    gain: parent.gain * factor,
                    ..Default::default()
                },
            },
        )?;
        Ok(())
    }
    fn poll_followers(&mut self, h: &mut dyn HostServices) -> Result<()> {
        // Compare mixer cursors, never wall time. A loop, seek or decoder
        // stall can move the parent discontinuously, including to frame 0.
        for (name, target) in self.s.sound.followers.clone() {
            let parent = *self
                .s
                .channels
                .get(&target)
                .context("missing sync target")?;
            let ch = *self.s.channels.get(&name).context("missing follower")?;
            if self.audio.is_pending(parent) {
                continue;
            }
            let Some(clock) = h.audio_info(self.id, parent)?.filter(|v| v.source_playing) else {
                self.audio.stop(h, ch, 0.)?;
                self.s.sound.followers.remove(&name);
                continue;
            };
            if self.audio.is_pending(ch) {
                continue;
            }
            let factor = self.s.sound.factors.get(&name).copied().unwrap_or(1.);
            let clip = self
                .s
                .sound
                .clips
                .get_mut(&name)
                .context("missing follower clip")?;
            let prev = std::mem::replace(&mut clip.gain, clock.gain);
            let info = h.audio_info(self.id, ch)?;
            let target_position = offset(&clock)?;
            let error = info
                .as_ref()
                .map(offset)
                .transpose()?
                .map(|t| t.abs_diff(target_position));
            if error.is_none_or(|e| e > 80) {
                let clip = clip.clone();
                self.start_follower(h, ch, &clip, &clock, factor)?;
            } else if let Some(info) = info {
                if info.paused != clock.paused {
                    self.audio.pause(h, ch, clock.paused, 0.)?;
                }
                if prev != clock.gain {
                    self.audio.gain(h, ch, factor * clock.gain, 0.)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn poll_sound(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.poll_followers(h)?;
        if self.s.sound.log_amplitude {
            for (name, &channel) in &self.s.channels {
                if !self.audio.is_pending(channel)
                    && let Some(info) = h.audio_info(self.id, channel)?
                    && info.source_playing
                    && !info.paused
                {
                    h.append_log(
                        self.id,
                        &format!(
                            "Light.vn amplitude {name} {}",
                            (info.source_peak.clamp(0., 1.) * 128.).round() as u8
                        ),
                    )?;
                }
            }
        }
        let levels = self.s.audio_levels();
        if self.s.sound.levels != Some(levels) {
            for (name, clip) in &self.s.sound.clips {
                let i = category(&clip.kind);
                if self.s.sound.levels.is_some_and(|prev| prev[i] == levels[i]) {
                    continue;
                }
                if let Some(&ch) = self.s.channels.get(name)
                    && (self.audio.is_pending(ch) || h.audio_playing(self.id, ch)?)
                {
                    self.audio.gain(h, ch, self.s.sound_gain(name), 0.)?;
                }
            }
            self.s.sound.levels = Some(levels);
        }
        let mut due = Vec::new();
        for (name, check) in &self.s.sound.checks {
            let Some(ch) = self.s.channels.get(&check.name) else {
                continue;
            };
            if !self.audio.is_pending(*ch)
                && self
                    .s
                    .audio_offset(h, self.id, &check.name)?
                    .is_some_and(|now| now > check.after)
            {
                due.push(name.clone());
            }
        }
        for name in due {
            self.s
                .events
                .queue
                .push_back(self.s.sound.checks.remove(&name).unwrap().cmd);
        }
        Ok(())
    }
    pub(super) fn end_voices(&mut self, h: &mut dyn HostServices, mode: u8) -> Result<()> {
        if let Some((transition, fade)) = self.s.sound.mode
            && transition == mode
        {
            for clip in self.s.sound.clips.values().filter(|c| c.kind == "voice") {
                let ch = *self
                    .s
                    .channels
                    .get(&clip.name)
                    .context("missing voice channel")?;
                self.audio.stop(h, ch, fade as f32)?;
            }
        }
        Ok(())
    }
    pub(super) fn sound(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        silent: bool,
    ) -> Result<()> {
        let no_log = matches!(op, "voice" | "bgvoice")
            && matches!(
                args.last(),
                Some(&("noBacklogAddition" | "バックログ登録禁止"))
            );
        let args = if no_log {
            &args[..args.len() - 1]
        } else {
            args
        };
        let mut region = None;
        let mut clip = match (op, args) {
            ("bgmAutoContinue", [value]) => {
                self.s.sound.always_restart = !value.parse::<bool>()?;
                return Ok(());
            }
            ("voicePlayType", ["1"]) => {
                self.s.sound.mode = None;
                return Ok(());
            }
            ("voicePlayType", ["0" | "2"] | ["0" | "2", _]) => {
                self.s.sound.mode = Some((
                    args[0].parse()?,
                    args.get(1)
                        .map(|s| s.parse())
                        .transpose()?
                        .unwrap_or_default(),
                ));
                return Ok(());
            }
            ("soundChecker", [name, target, ms, cmd @ ..]) => {
                let target = key(target);
                ensure!(self.s.channels.contains_key(target), "unknown sound target");
                self.s.sound.checks.insert(
                    name.to_string(),
                    Check {
                        name: target.to_string(),
                        after: ms.parse()?,
                        cmd: events::action(cmd)?,
                    },
                );
                ensure!(self.s.sound.checks.len() <= 128, "sound checker limit");
                return Ok(());
            }
            ("setAutoVoice", [name, template, start, options @ ..]) if options.len() <= 2 => {
                let next = start.parse()?;
                numbered(template, next)?;
                self.s.sound.voices.insert(
                    name.to_string(),
                    Sequence {
                        template: template.to_string(),
                        next,
                        options: options.iter().map(|s| s.to_string()).collect(),
                    },
                );
                ensure!(self.s.sound.voices.len() <= 256, "voice sequence count");
                return Ok(());
            }
            ("autoVoice", [name, sequence]) => {
                let v = self
                    .s
                    .sound
                    .voices
                    .get_mut(*sequence)
                    .context("unknown voice sequence")?;
                let file = numbered(&v.template, v.next)?;
                v.next = v.next.checked_add(1).context("voice index overflow")?;
                let mut a = vec![*name, file.as_str()];
                a.extend(v.options.iter().map(String::as_str));
                let a: Vec<_> = a.into_iter().map(str::to_owned).collect();
                return self.sound(
                    h,
                    "voice",
                    &a.iter().map(String::as_str).collect::<Vec<_>>(),
                    silent,
                );
            }
            ("voiceReplay", []) => self.s.sound.last.clone().context("no previous voice")?,
            ("loopRegion", [_, _] | [_, _, _]) => {
                let name = if args.len() == 3 { key(args[0]) } else { "bgm" };
                let start = args[args.len() - 2].parse::<u64>()?;
                let len = args[args.len() - 1].parse::<u64>()?;
                let channel = *self.s.channels.get(name).context("unknown loop channel")?;
                ensure!(
                    !self.audio.is_pending(channel),
                    "loop region requires a prepared channel"
                );
                let info = h
                    .audio_info(self.id, channel)?
                    .context("missing audio clock")?;
                let frame = |ms: u64| -> Result<u64> {
                    Ok(u64::try_from(
                        u128::from(ms) * u128::from(info.source_rate) / 1000,
                    )?)
                };
                let a = frame(start)?;
                let b = frame(start.checked_add(len).context("loop end overflow")?)?;
                ensure!(
                    a < b && info.source_frames.is_none_or(|end| b <= end),
                    "invalid loop bounds"
                );
                region = Some((a, b));
                self.s
                    .sound
                    .clips
                    .get(name)
                    .context("missing audio clip")?
                    .clone()
            }
            ("bgm" | "soundEffect", [_, ..]) => {
                let looping = matches!(args.last(), Some(&("反復" | "repeat")));
                let (name, file) = match &args[..args.len() - usize::from(looping)] {
                    [file] if op == "bgm" => ("bgm", *file),
                    [name, file] => (key(name), *file),
                    _ => bail!("invalid {op} operands"),
                };
                Clip {
                    space: self.s.spaces.iter().map(|(name, _)| name.clone()).collect(),
                    kind: op.to_string(),
                    name: name.to_string(),
                    file: file.to_string(),
                    looping,
                    region: None,
                    gain: 1.,
                }
            }
            ("voice" | "bgvoice", [name, file, opts @ ..])
                if opts.len() <= 1 || op == "voice" && opts.len() == 2 =>
            {
                let mut gain = 1.;
                if let Some(&level) = opts.first()
                    && level != "none"
                {
                    gain = self
                        .s
                        .vars
                        .get(level)
                        .context("missing voice volume")?
                        .num()? as f32
                        / 100.;
                }
                if let Some(active) = opts.get(1)
                    && self
                        .s
                        .vars
                        .get(*active)
                        .context("missing voice switch")?
                        .num()?
                        == 0.
                {
                    gain = 0.;
                }
                Clip {
                    space: self.s.spaces.iter().map(|(name, _)| name.clone()).collect(),
                    kind: op.to_string(),
                    name: name.to_string(),
                    file: file.to_string(),
                    gain,
                    looping: false,
                    region: None,
                }
            }
            _ => bail!("invalid {op} audio operands"),
        };
        if op == "bgm"
            && !self.s.sound.always_restart
            && self
                .s
                .sound
                .clips
                .get(&clip.name)
                .is_some_and(|old| old.kind == "bgm" && old.file == clip.file)
            && let Some(&channel) = self.s.channels.get(&clip.name)
            && (self.audio.is_pending(channel) || h.audio_playing(self.id, channel)?)
        {
            return Ok(());
        }
        if region.is_some() {
            clip.looping = true;
            clip.region = region;
        }
        let channel = self.s.channel_id(&clip.name)?;
        let gain = if silent {
            0.
        } else {
            clip.gain * self.s.audio_levels()[category(&clip.kind)]
        };
        let request = clip.request(channel, gain, None)?;
        if clip.kind == "voice" {
            self.end_voices(h, 2)?;
        }
        self.audio.begin(h, request)?;
        self.s.channels.insert(clip.name.clone(), channel);
        if clip.kind == "voice" {
            self.s.sound.new_voice = !no_log;
            if !no_log {
                self.s.sound.last = Some(clip.clone());
            }
        }
        self.s
            .sound
            .factors
            .insert(clip.name.clone(), if silent { 0. } else { 1. });
        self.s.sound.detach(&clip.name);
        self.s.sound.clips.insert(clip.name.clone(), clip);
        Ok(())
    }
}
#[test]
fn decimal_sequences_are_bounded() -> Result<()> {
    assert_eq!(numbered("actor/v%04d.ogg", 35)?, "actor/v0035.ogg");
    assert_eq!(numbered("v%d.wav", 13)?, "v13.wav");
    for bad in ["v%99d.ogg", "v%s", "v%d%d", "v%012d"] {
        assert!(numbered(bad, 1).is_err());
    }
    Ok(())
}

impl State {
    // Resolve only the selected command's operands. Paths, voice templates
    // and deferred callbacks can contain literal parentheses.
    pub(super) fn media_args(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        dict: Option<&Dictionary>,
        op: &str,
        args: &[&str],
    ) -> Result<Option<Vec<String>>> {
        if !matches!(
            op,
            "bgm"
                | "soundEffect"
                | "fadein"
                | "fadeout"
                | "volume"
                | "pause"
                | "play"
                | "setAutoVoice"
                | "loopRegion"
        ) || !args.iter().any(|s| s.contains('('))
        {
            return Ok(None);
        }
        let mut expanded = None;
        let fade = matches!(op, "fadein" | "fadeout");
        let targets = if fade {
            args.iter().take_while(|s| s.ends_with(',')).count() + 1
        } else {
            1
        };
        for (i, &arg) in args.iter().enumerate() {
            let numeric = match op {
                "volume" => i == 1 || i == 2,
                "fadein" | "fadeout" => i == targets,
                "setAutoVoice" => i == 2,
                "loopRegion" => i + 2 >= args.len(),
                _ => false,
            };
            let (prefix, expression, suffix) = if numeric {
                let (expr, suffix) = arg.strip_suffix('%').map_or((arg, ""), |v| (v, "%"));
                if !expr.starts_with('(') || !expr.ends_with(')') {
                    continue;
                }
                ("", expr, suffix)
            } else if i < targets
                && !(matches!(op, "bgm" | "soundEffect") && (args.len() < 2 || arg.contains('.')))
                && let Some((name, var)) = arg
                    .trim_end_matches(',')
                    .strip_suffix(')')
                    .and_then(|s| s.split_once('('))
                && !name.is_empty()
                && var.starts_with('_')
                && var.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                (name, var, if arg.ends_with(',') { "," } else { "" })
            } else {
                continue;
            };
            let value = expr::eval(expression, self, h, client, dict)?.display()?;
            let values = expanded
                .get_or_insert_with(|| args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
            values[i] = format!("{prefix}{value}{suffix}");
        }
        Ok(expanded)
    }
}
#[test]
fn scoped_audio_operands_do_not_rewrite_file_names() -> Result<()> {
    use expr::tests::{Probe, fixture};
    let mut state = fixture();
    state.vars.insert("_num".into(), expr::Value::Num(1.));
    state.vars.insert("_time".into(), expr::Value::Num(500.));
    let mut args = |op, a: &[&str]| state.media_args(&mut Probe, ClientId(1), None, op, a);
    assert_eq!(
        args("bgm", &["BGM(_num)", "a(_num).ogg"])?.unwrap(),
        ["BGM1", "a(_num).ogg"]
    );
    assert_eq!(
        args("fadein", &["BGM(_num)", "(_time)"])?.unwrap(),
        ["BGM1", "500"]
    );
    assert_eq!(
        args("volume", &["BGM(_num)", "(_time/10)%", "(0)"])?.unwrap(),
        ["BGM1", "50%", "0"]
    );
    assert_eq!(
        args("fadeout", &["BGM(_num),", "SFX.*", "( _time * 0.75 )"])?.unwrap(),
        ["BGM1,", "SFX.*", "375"]
    );
    assert!(args("fadeout", &["BGM.*", "(_missing)"]).is_err());
    assert!(args("voice", &["v", "a(_num).ogg"])?.is_none());
    Ok(())
}
