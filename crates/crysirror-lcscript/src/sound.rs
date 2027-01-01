// SPDX-License-Identifier: MPL-2.0
//! LikeC registers links to settings before populating their default values.
//! Resolve the lvalues on apply, never overwrite them during registration.
use super::*;
use crate::{cpu::Address, dispatch::submit};
use Operand::{Bool, Int, Object, Ref, Str};
use crysirror_core::service::{AudioAsset, AudioParameters, AudioRequest, PcmBus};
use std::collections::BTreeMap;

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(super) struct Sound {
    packs: Vec<Option<String>>,
    channels: Vec<Channel>,
    settings: BTreeMap<u32, Address>,
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
struct Channel {
    pack: Option<u32>,
    music: bool,
    // Save the resolved asset, never a preparation ticket or mixer handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loop_asset: Option<String>,
    volume: Option<Address>,
    #[serde(default)]
    pan: Option<Address>,
}
impl Channel {
    fn balance(&self, regs: &cpu::Registers) -> Result<f32> {
        // The exposed register is signed DirectSound balance (-10000..10000).
        let raw = self
            .pan
            .map(|a| regs.get(a)?.int())
            .transpose()?
            .unwrap_or(0) as i32;
        Ok((raw.clamp(-10_000, 10_000) + 10_000) as f32 / 20_000.)
    }
}
impl Sound {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.packs.len() <= 32 && self.channels.len() <= 64,
            "invalid saved SNX sound banks"
        );
        for s in self.packs.iter().flatten() {
            ensure!(
                s.len() <= 256 && VfsPath::new(Mount::Asset, s)?.relative() == s,
                "invalid saved sound bank"
            );
        }
        for (&op, &addr) in &self.settings {
            ensure!(matches!(op, 62..=64 | 74 | 119), "invalid SNX setting");
            addr.numeric()?;
        }
        for c in &self.channels {
            if let Some(asset) = &c.loop_asset {
                ensure!(
                    asset.len() <= 1024
                        && VfsPath::new(Mount::Asset, asset)?.relative() == asset
                        && matches!(
                            asset
                                .rsplit('.')
                                .next()
                                .map(str::to_ascii_lowercase)
                                .as_deref(),
                            Some("wav" | "ogg")
                        ),
                    "invalid SNX loop asset"
                );
            }
            if let Some(pack) = c.pack {
                ensure!((pack as usize) < self.packs.len(), "invalid SNX audio pack");
            }
            if let Some(addr) = c.pan {
                addr.numeric()?;
            }
            if let Some(addr) = c.volume {
                addr.numeric()?;
            }
        }
        Ok(())
    }
    pub(super) fn setting(&self, op: u32, regs: &cpu::Registers) -> Result<Option<u32>> {
        self.settings
            .get(&op)
            .map(|a| regs.get(*a)?.int())
            .transpose()
    }
    fn channel(&mut self, i: u32) -> Result<&mut Channel> {
        self.channels
            .get_mut(i as usize)
            .context("SNX channel not allocated")
    }
    fn gain(&self, i: u32, regs: &cpu::Registers) -> Result<f32> {
        let slot = self
            .channels
            .get(i as usize)
            .context("SNX channel not allocated")?;
        let n = match slot.volume {
            Some(a) => regs.get(a)?.int()?,
            None => 100,
        };
        ensure!(n <= 100, "SNX channel volume out of range");
        Ok(n as f32 / 100.)
    }
    fn path(&self, id: ClientId, h: &mut dyn HostServices, path: VfsPath) -> Result<VfsPath> {
        let name = path.relative();
        if name.to_ascii_lowercase().ends_with(".wav")
            || name.to_ascii_lowercase().ends_with(".ogg")
        {
            return Ok(path);
        }
        ensure!(
            name.len() <= 1020 && !name.is_empty(),
            "invalid SNX sound name"
        );
        let fs = h.storage(id)?;
        for ext in ["ogg", "OGG", "WAV", "wav"] {
            let p = VfsPath::new(Mount::Asset, &format!("{name}.{ext}"))?;
            if fs.metadata(Mount::Asset, p.relative())?.is_some() {
                return Ok(p);
            }
        }
        bail!("missing SNX sound {name}")
    }
}
impl Vm {
    pub(super) fn audio_pending(&self) -> bool {
        // One outstanding receipt at a time. A native channel maps to 2+n.
        (1..=65).any(|i| self.audio.is_pending(i))
    }
    pub(super) fn resume_loops(&mut self, h: &mut dyn HostServices) -> Result<()> {
        for i in 0..self.state.sound.channels.len() {
            if let Some(name) = self.state.sound.channels[i].loop_asset.clone() {
                self.playback(
                    h,
                    Some(i as u32),
                    VfsPath::new(Mount::Asset, &name)?,
                    true,
                    false,
                )?;
            }
        }
        Ok(())
    }
    pub(super) fn playback(
        &mut self,
        h: &mut dyn HostServices,
        slot: Option<u32>,
        path: VfsPath,
        looping: bool,
        voice: bool,
    ) -> Result<()> {
        let path = self.state.sound.path(self.id, h, path)?;
        let (channel, bus, gain) = if let Some(n) = slot {
            let gain = self.state.sound.gain(n, &self.state.regs)?;
            let c = &self.state.sound.channels[n as usize];
            if let Some(bank) = c.pack {
                ensure!(
                    self.state.sound.packs[bank as usize].is_some(),
                    "unbound SNX audio pack"
                );
            }
            (
                2 + n,
                if voice {
                    PcmBus::Voice
                } else if c.music {
                    PcmBus::Music
                } else {
                    PcmBus::Sfx
                },
                gain,
            )
        } else {
            (dispatch::VOICE, PcmBus::Voice, 1.)
        };
        let loop_asset = looping.then(|| path.relative().to_owned());
        self.audio.begin(
            h,
            AudioRequest::PlayAsset {
                channel,
                source: AudioAsset {
                    path,
                    frame_limit: None,
                },
                intro: None,
                parameters: AudioParameters {
                    bus,
                    looping,
                    gain,
                    pan: if let Some(i) = slot {
                        self.state.sound.channels[i as usize].balance(&self.state.regs)?
                    } else {
                        0.5
                    },
                    ..Default::default()
                },
            },
        )?;
        if let Some(n) = slot {
            self.state.sound.channel(n)?.loop_asset = loop_asset;
        }
        Ok(())
    }
    pub(super) fn stop_effects(&mut self, h: &mut dyn HostServices) -> Result<()> {
        for (i, c) in self.state.sound.channels.iter_mut().enumerate() {
            if !c.music {
                self.audio.stop(h, i as u32 + 2, 0.)?;
                c.loop_asset = None;
            }
        }
        Ok(())
    }
    pub(super) fn sound_call(&mut self, h: &mut dyn HostServices, op: u32) -> Result<()> {
        let sound = &mut self.state.sound;
        let args = self.state.stack.as_slice();
        let script = self
            .state
            .strings
            .view(self.script.as_ref().context("SNX not ready")?);
        match (op, args) {
            (45, [Object(n @ 1..=64)]) => {
                ensure!(sound.channels.is_empty(), "SNX audio already allocated");
                sound.channels = vec![Channel::default(); *n as usize];
            }
            (49, [Int(n @ 1..=32)]) => {
                ensure!(sound.packs.is_empty(), "SNX audio packs already allocated");
                sound.packs = vec![None; *n as usize];
            }
            (50, [Int(bank), Str(name)]) => {
                let path = dispatch::asset(script, *name)?;
                ensure!(path.relative().len() <= 256, "SNX audio pack name too long");
                *sound
                    .packs
                    .get_mut(*bank as usize)
                    .context("SNX audio pack index")? = Some(path.relative().into());
            }
            (46, [Object(slot), Int(bank)]) => {
                ensure!(
                    sound.packs.get(*bank as usize).is_some_and(Option::is_some),
                    "unbound SNX sound pack"
                );
                sound.channel(*slot)?.pack = Some(*bank);
            }
            (47, [Object(slot), Bool(music)]) => sound.channel(*slot)?.music = *music,
            (48, [Object(slot), Str(offset), Bool(looping)]) => {
                let path = dispatch::asset(script, *offset)?;
                self.playback(h, Some(*slot), path, *looping, false)?;
            }
            (51, [Object(slot)]) => {
                let channel = sound.channel(*slot)?;
                self.audio.stop(h, 2 + *slot, 0.)?;
                channel.loop_asset = None;
            }
            (62..=64 | 74 | 119, [Ref(address)]) => {
                address.numeric()?;
                sound.settings.insert(op, *address);
            }
            (65, [Object(slot), Ref(address)]) => {
                address.numeric()?;
                sound.channel(*slot)?.volume = Some(*address);
            }
            (131, [Object(slot) | Int(slot), Ref(addr)]) => {
                addr.numeric()?;
                let mut channel = sound.channel(*slot)?.clone();
                channel.pan = Some(*addr);
                let pan = channel.balance(&self.state.regs)?;
                h.submit_audio(
                    self.id,
                    AudioRequest::SetPan {
                        channel: 2 + *slot,
                        pan,
                        fade_ms: 0.,
                    },
                )?;
                *sound.channel(*slot)? = channel;
            }
            (132, [Object(slot) | Int(slot)]) => {
                let c = sound.channel(*slot)?;
                ensure!(c.pan.is_some(), "unbound SNX balance");
                let pan = c.balance(&self.state.regs)?;
                h.submit_audio(
                    self.id,
                    AudioRequest::SetPan {
                        channel: 2 + *slot,
                        pan,
                        fade_ms: 0.,
                    },
                )?;
            }
            (67, [Object(slot) | Int(slot)]) => {
                let gain = sound.gain(*slot, &self.state.regs)?;
                self.audio.gain(h, 2 + *slot, gain, 0.)?;
            }
            (125, [Object(slot) | Int(slot), Int(ms)]) => {
                ensure!(*ms <= 600_000, "invalid SNX audio fade");
                let channel = sound.channel(*slot)?;
                self.audio.stop(h, 2 + *slot, *ms as f32)?;
                channel.loop_asset = None;
            }
            (66, []) => {
                let fullscreen = sound
                    .setting(62, &self.state.regs)?
                    .context("missing SNX window setting")?;
                ensure!(fullscreen <= 1, "invalid SNX fullscreen value");
                for i in 0..sound.channels.len() as u32 {
                    sound.gain(i, &self.state.regs)?;
                }
                submit(
                    h,
                    self.id,
                    json!({"ui":[{"op":"set_fullscreen","enabled":fullscreen==1}]}),
                )?;
            }
            _ => bail!("unsupported SNX SYS {op} audio or settings arguments"),
        }
        Ok(())
    }
}
