// SPDX-License-Identifier: MPL-2.0
//! GAN playback (00402AC0). ISF starts/stops the sequencer. The two
//! reference frames are decoder state, not copies of the engine scene.
use super::*;
use crysirror_formats_arc::ikura_gan;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Animation {
    asset: Option<String>,
    pc: u32,
    active: bool,
    ended: bool,
    level: u32,
    next: u64,
    slot: usize,
    shown: bool,
    // Logical frame chains suffice to reconstruct both delta references.
    chains: [Vec<u32>; 2],
    #[serde(skip)]
    data: Option<Arc<[u8]>>,
    #[serde(skip)]
    frames: [Option<Arc<[u8]>>; 2],
    #[serde(skip)]
    job: Option<Task<Decoded>>,
}
enum Decoded {
    Load(Arc<[u8]>, [Arc<[u8]>; 2]),
    Frame(u32, Arc<[u8]>),
}
const SLOT: u32 = 0x47414e;

impl Animation {
    pub fn pending(&self) -> bool {
        self.asset.is_some() && (self.data.is_none() || self.job.is_some())
    }
    pub fn release(&mut self, id: ClientId, h: &mut dyn HostServices) -> Result<()> {
        if self.shown {
            services::layer(id, h, json!({"op":"remove","id":7000}))?;
            h.release_surface(id, SLOT)?;
        }
        *self = Self::default();
        Ok(())
    }
    pub fn command(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        vm: &mut Machine,
        code: u8,
        a: &mut Args<'_>,
    ) -> Result<Option<VmYield>> {
        match code {
            0x65 | 0x69 => {
                vm.value(a)?;
                self.release(id, h)?;
                if code == 0x65 {
                    let file = format!("{}.GAN", a.name()?.to_ascii_uppercase());
                    self.asset = Some(vm.asset("ggd", &file));
                    self.pc = 1;
                    self.chains = [vec![1], vec![1]];
                    return Ok(Some(VmYield::BudgetExhausted));
                }
            }
            0x5c | 0x5d => {
                a.byte()?;
                vm.value(a)?;
                let level = vm.value(a)? as u32;
                if self.asset.is_some() && !self.ended {
                    if code == 0x5c {
                        if !self.active {
                            self.next = h.now_ms();
                        }
                        self.level = level;
                        self.active = true;
                    } else {
                        self.active = false;
                    }
                }
            }
            _ => bail!("invalid GAN command"),
        }
        Ok(None)
    }

    fn publish(&mut self, id: ClientId, h: &mut dyn HostServices, slot: usize) -> Result<()> {
        let frame = self.frames[slot].as_ref().context("missing GAN frame")?;
        let asset = h.present_surface(id, SLOT, 640, 480, frame)?;
        services::layer(
            id,
            h,
            json!({"op":"put","layer":{"id":7000,"order":[1,7000],"rect":[0,0,640,480],"paint":{"kind":"image","asset":asset.relative()}}}),
        )?;
        self.shown = true;
        Ok(())
    }

    pub fn tick(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        sound: &sound::Sound,
        audio: &mut PreparedAudioChannels,
    ) -> Result<bool> {
        let Some(name) = &self.asset else {
            return Ok(true);
        };
        let slot = self.slot;
        ensure!(slot < 2, "invalid GAN buffer");
        if let Some(job) = &mut self.job {
            let Some(result) = job.poll_owner()? else {
                return Ok(false);
            };
            self.job = None;
            match result {
                Decoded::Load(data, frames) => {
                    self.data = Some(data);
                    self.frames = frames.map(Some);
                    if self.shown {
                        self.publish(id, h, slot ^ 1)?;
                    }
                }
                Decoded::Frame(index, frame) => {
                    self.frames[slot] = Some(frame);
                    let chain = &mut self.chains[slot];
                    ensure!(chain.len() < 4096, "GAN delta chain too long");
                    chain.push(index);
                    self.pc += 1;
                }
            }
        } else if self.data.is_none() {
            let path = VfsPath::new(Mount::Asset, name)?;
            let fs = h.storage(id)?;
            ensure!(
                self.chains.iter().all(|c| !c.is_empty() && c.len() <= 4096),
                "invalid GAN frame chain"
            );
            let chains = self.chains.clone();
            self.job = Some(pool.spawn(move |cancel| {
                let asset = fs.open_asset(&path)?;
                let raw =
                    crysirror_resource::io::read_all_checked(asset.as_ref(), 64 << 20, &|| {
                        cancel.check()
                    })?;
                let decode = |chain: &[u32]| -> Result<Arc<[u8]>> {
                    let mut frame = None;
                    for &ix in chain {
                        cancel.check()?;
                        frame = Some(ikura_gan::frame(&raw, ix, frame.as_deref())?);
                    }
                    Ok(frame.context("missing GAN keyframe")?.into())
                };
                let front = decode(&chains[0])?;
                let back = if chains[0] == chains[1] {
                    front.clone()
                } else {
                    decode(&chains[1])?
                };
                Ok(Decoded::Load(raw.into(), [front, back]))
            })?);
            return Ok(false);
        }
        if !self.active {
            return Ok(true);
        }
        let raw = self.data.as_ref().context("missing GAN data")?;
        let now = h.now_ms();
        for _ in 0..1024 {
            ensure!(
                (1..1022).contains(&self.pc),
                "invalid GAN instruction {}",
                self.pc
            );
            let at = 16 + 8 * self.pc as usize;
            let op = u32::from_le_bytes(raw[at..at + 4].try_into()?);
            let arg = u32::from_le_bytes(raw[at + 4..at + 8].try_into()?);
            match op {
                1 if self.chains[slot].last() != Some(&arg) => {
                    let data = raw.clone();
                    let frame = self.frames[slot].clone();
                    self.job = Some(pool.spawn(move |cancel| {
                        cancel.check()?;
                        let frame = ikura_gan::frame(&data, arg, frame.as_deref())?;
                        cancel.check()?;
                        Ok(Decoded::Frame(arg, frame.into()))
                    })?);
                    return Ok(false);
                }
                1 => {}
                2 => {
                    if now >= self.next {
                        self.publish(id, h, slot)?;
                        self.slot ^= 1;
                        self.next = now.saturating_add(u64::from(arg) * 1000 / 24);
                        self.pc += 1;
                    }
                    return Ok(true);
                }
                3 => {
                    self.active = false;
                    self.ended = arg == 0;
                    self.pc += 1;
                    return Ok(true);
                }
                4 => sound.effect(h, audio, arg as i32, 0)?,
                5..=14 if self.level >= op - 5 => {
                    self.pc = arg;
                    continue;
                }
                6..=14 => {}
                _ => bail!("invalid GAN opcode {op} at {at:#x}"),
            }
            self.pc += 1;
        }
        bail!("GAN control loop has no frame boundary")
    }
}
