// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::{AudioReplacementJob, AudioReplacementState};

#[derive(Serialize, Deserialize)]
pub(super) struct Voice {
    path: String,
    looping: bool,
    paused: bool,
    gain: u8,
    pub pan: f32,
    frame: u64,
}
impl Voice {
    fn group(&self) -> &'static str {
        match self.path.rsplit('/').nth(1) {
            Some("vo") => "vo",
            Some("bgm") => "bgm",
            Some("sysse") => "sysse",
            Some("sysvo") => "sysvo",
            _ => "se",
        }
    }
    fn gain(&self, settings: &BTreeMap<String, i32>) -> f32 {
        let mut gain = f32::from(self.gain) / 100.;
        for key in ["master", self.group()] {
            if settings.get(&format!("{key}mute")).is_some_and(|v| *v != 0) {
                return 0.;
            }
            gain *= *settings.get(&format!("{key}volume")).unwrap_or(&100) as f32 / 100.;
        }
        gain
    }
    fn request(&self, channel: u32, settings: &BTreeMap<String, i32>) -> Result<AudioRequest> {
        ensure!(
            channel < 128 && self.gain <= 100 && (0.0..=1.0).contains(&self.pan),
            "invalid saved audio"
        );
        let bus = match self.group() {
            "vo" | "sysvo" => PcmBus::Voice,
            "bgm" => PcmBus::Music,
            "sysse" => PcmBus::Ui,
            _ => PcmBus::Sfx,
        };
        Ok(AudioRequest::PlayAsset {
            channel,
            source: AudioAsset {
                path: VfsPath::new(Mount::Asset, &self.path)?,
                frame_limit: None,
            },
            intro: None,
            parameters: AudioParameters {
                bus,
                looping: self.looping,
                pan: self.pan,
                gain: self.gain(settings),
                paused: self.paused,
                start_frame: (self.frame != 0).then_some(self.frame),
                ..Default::default()
            },
        })
    }
}

pub(super) struct Pending {
    state: Box<State>,
    script: Script,
    job: AudioReplacementJob,
}
impl Player {
    pub fn start_restore(
        &mut self,
        h: &mut dyn HostServices,
        state: Box<State>,
        script: Script,
    ) -> Result<()> {
        let requests = state
            .playing
            .iter()
            .map(|(&ch, v)| v.request(ch, &state.settings))
            .collect::<Result<Vec<_>>>()?;
        if requests.is_empty() {
            return self.publish(h, *state, script, None);
        }
        let job = h.begin_audio_replacement(self.id, requests)?;
        self.replacement = Some(Pending { state, script, job });
        Ok(())
    }
    pub fn poll_restore(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let Some(p) = &mut self.replacement else {
            return Ok(());
        };
        match p.job.poll()? {
            AudioReplacementState::Pending => {}
            AudioReplacementState::Failed(e) => return Err(e.into()),
            AudioReplacementState::Ready(resource) => {
                let p = self.replacement.take().unwrap();
                self.publish(h, *p.state, p.script, Some(&resource))?;
            }
        }
        Ok(())
    }
    pub fn sample_audio(&mut self, h: &dyn HostServices) -> Result<()> {
        let mut finished = Vec::new();
        for (&ch, v) in &mut self.state.playing {
            if let Some(info) = h.audio_info(self.id, ch)?
                && (info.source_playing || info.paused)
            {
                v.frame = info.position_frames;
                v.paused = info.paused;
            } else {
                finished.push(ch)
            }
        }
        for ch in finished {
            self.state.playing.remove(&ch);
            self.audio.finished(ch);
        }
        Ok(())
    }
    pub fn mixer(&mut self, h: &mut dyn HostServices, cmd: &str, a: &[String]) -> Result<bool> {
        let Some(key) = cmd.get(3..) else {
            return Ok(false);
        };
        if !(cmd.starts_with("set") || cmd.starts_with("get")) {
            return Ok(false);
        }
        let Some(group) = key
            .strip_suffix("mute")
            .or_else(|| key.strip_suffix("volume"))
        else {
            return Ok(false);
        };
        if !matches!(group, "master" | "bgm" | "se" | "vo" | "sysse" | "sysvo") {
            return Ok(false);
        }
        let arg = a.first().context("audio setting argument")?;
        let volume = key.ends_with("volume");
        if cmd.starts_with("get") {
            let n = self
                .state
                .settings
                .get(key)
                .copied()
                .unwrap_or(if volume { 100 } else { 0 });
            self.state.flow.assign(arg, n.to_string())?;
        } else {
            let n = self.state.flow.eval(arg)?;
            self.state.settings.insert(
                key.into(),
                if volume {
                    n.clamp(0, 100)
                } else {
                    i32::from(n != 0)
                },
            );
            for (&ch, v) in &self.state.playing {
                if group == "master" || v.group() == group {
                    self.audio.gain(h, ch, v.gain(&self.state.settings), 0.)?
                }
            }
        }
        Ok(true)
    }
    pub fn sound(&mut self, h: &mut dyn HostServices, cmd: &str, a: &[String]) -> Result<()> {
        let num =
            |i: usize| -> Result<i32> { Ok(a.get(i).context("missing audio argument")?.parse()?) };
        let ch = u32::try_from(num(0)?)?;
        ensure!(ch < 128, "audio channel");
        let fade = |idx: usize| -> Result<f32> {
            Ok(if a.len() > idx {
                u32::try_from(num(idx)?)? as f32
            } else {
                0.
            })
        };
        match cmd {
            "sd_stop" => {
                self.audio.stop(h, ch, fade(1)?)?;
                self.state.playing.remove(&ch);
            }
            "sd_pause" => {
                let paused = num(1)? != 0;
                self.audio.pause(h, ch, paused, fade(2)?)?;
                if let Some(v) = self.state.playing.get_mut(&ch) {
                    v.paused = paused
                }
            }
            "sd_volume" | "sd_volume2" => {
                let gain = num(1)?.clamp(0, 100) as u8;
                self.state.gains.insert(ch, gain);
                if let Some(v) = self.state.playing.get_mut(&ch) {
                    v.gain = gain;
                    self.audio
                        .gain(h, ch, v.gain(&self.state.settings), fade(2)?)?;
                }
            }
            _ => {
                let name = if cmd == "sd_play" && a.len() == 1 {
                    self.state
                        .sounds
                        .get(&ch)
                        .context("unloaded audio channel")?
                } else {
                    a.get(1).context("missing audio source")?
                };
                let path = self.path(h, name)?.relative().to_owned();
                self.state.sounds.insert(ch, path.clone());
                let v = Voice {
                    path,
                    looping: a.len() > 2 && num(2)? != 0,
                    paused: false,
                    gain: self.state.gains.get(&ch).copied().unwrap_or(100),
                    pan: 0.5,
                    frame: 0,
                };
                self.audio.begin(h, v.request(ch, &self.state.settings)?)?;
                self.state.playing.insert(ch, v);
            }
        }
        Ok(())
    }
}
