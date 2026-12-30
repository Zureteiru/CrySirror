// SPDX-License-Identifier: MPL-2.0
//! CrySirror checkpoints. No Windows slot is opened or overwritten.
use super::*;
use crysirror_resource::io::read_all_checked;
const MAX: u64 = 16 << 20;
const HEADER: &[u8] = b"CRY-WHALE\x01";

#[derive(Default)]
struct SlotInfo {
    protected: bool,
    caption: String,
    data: Vec<u8>,
}
impl SlotInfo {
    fn pack(&self) -> Result<Vec<u8>> {
        ensure!(self.caption.len() <= 4096, "slot caption too long");
        let mut head = b"CRY-SLOT\x01".to_vec();
        head.push(u8::from(self.protected));
        head.extend_from_slice(&(self.caption.len() as u16).to_le_bytes());
        head.extend_from_slice(self.caption.as_bytes());
        head.extend_from_slice(&self.data);
        Ok(head)
    }
    fn unpack(bytes: &[u8]) -> Result<Self> {
        if bytes.starts_with(HEADER) {
            return Ok(Self {
                data: bytes.into(),
                ..Default::default()
            });
        }
        let rest = bytes
            .strip_prefix(b"CRY-SLOT\x01")
            .context("invalid Whale slot header")?;
        ensure!(rest.len() >= 3 && rest[0] <= 1, "invalid slot flags");
        let n = u16::from_le_bytes([rest[1], rest[2]]) as usize;
        ensure!(
            n <= 4096 && rest.len() >= 3 + n,
            "invalid slot caption length"
        );
        let caption = std::str::from_utf8(&rest[3..3 + n])?.into();
        let data = rest[3 + n..].to_vec();
        ensure!(data.starts_with(HEADER), "invalid slot payload");
        Ok(Self {
            protected: rest[0] != 0,
            caption,
            data,
        })
    }
}

impl State {
    fn decode(bytes: &[u8], canvas: [u32; 2]) -> Result<Self> {
        ensure!(bytes.len() as u64 <= MAX, "Whale save size");
        let payload = bytes
            .strip_prefix(HEADER)
            .context("unknown Whale save format")?;
        ensure!(
            payload.len() >= 4
                && crc32fast::hash(&payload[4..]) == u32::from_le_bytes(payload[..4].try_into()?),
            "damaged Whale checkpoint"
        );
        let state: Self = serde_json::from_slice(&payload[4..])?;
        VfsPath::new(Mount::Asset, &state.entry)?;
        ensure!(
            [state.layout.width, state.layout.height] == canvas.map(|v| v as i32)
                && state.layout.visible <= 20,
            "invalid saved layout"
        );
        for n in state.layout.origin.into_iter().flatten() {
            ensure!((-32768..=32767).contains(&n), "invalid origin")
        }
        for n in state.layout.window.into_iter().flatten() {
            ensure!((1..=32767).contains(&n), "invalid window")
        }
        ensure!(
            !matches!(state.wait, Wait::Boot | Wait::Movie(_))
                && state.sprites.len() <= 8192
                && state.steps < u64::MAX / 2
                && state.messages <= state.steps
                && state.choices <= state.steps,
            "invalid saved state"
        );
        state.layout.validate()?;
        ensure!(
            state.log.len() <= 256
                && state.text.len() <= 128
                && state.files.len() <= 65536
                && state.playing.len() <= 128
                && state.gains.iter().all(|(&c, &g)| c < 128 && g <= 100),
            "Whale saved collection limit"
        );
        for (&id, s) in &state.sprites {
            ensure!(id < 8192, "saved sprite id");
            s.validate()?
        }
        for (&id, path) in &state.sounds {
            ensure!(id < 128, "saved channel");
            VfsPath::new(Mount::Asset, path)?;
        }
        Ok(state)
    }
    pub fn validate(&mut self, s: &Script, config: &Config) -> Result<()> {
        ensure!(
            self.checksum == s.checksum && self.layout.width == config.canvas[0] as i32,
            "Whale scenario changed"
        );
        self.flow.validate(s)?;
        if let Wait::Select(pc, focus) = self.wait {
            ensure!(
                matches!(s.lines.get(pc).map(|l|&l.op),Some(Op::Select(v)) if focus<v.len())
                    && self.flow.pc == pc + 1,
                "invalid saved choice"
            );
        }
        Ok(())
    }
}
impl Player {
    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure!(
            self.job.is_none()
                && self.script.is_some()
                && !matches!(self.state.wait, Wait::Movie(_) | Wait::Boot)
                && !self.guest.active()
                && !(0..128).any(|i| self.audio.is_pending(i))
                && self.seek.is_none()
                && self.replacement.is_none(),
            "Whale checkpoint unavailable during preparation, video or guest session"
        );
        let mut out = Vec::from(HEADER);
        out.extend_from_slice(&[0; 4]);
        serde_json::to_writer(&mut out, &self.state)?;
        ensure!(out.len() as u64 <= MAX, "Whale save size");
        let hash = crc32fast::hash(&out[HEADER.len() + 4..]);
        out[HEADER.len()..HEADER.len() + 4].copy_from_slice(&hash.to_le_bytes());
        Ok(out)
    }
    pub fn restore_state(&mut self, bytes: &[u8]) -> Result<()> {
        let mut saved = State::decode(bytes, self.config.canvas)?;
        if let Some(s) = &self.script
            && self.state.entry == saved.entry
        {
            saved.validate(s, &self.config)?;
        } else {
            // The framework creates a fresh VM without a storage capability.
            // Rebind to the installed script on its first preparation tick.
            self.script = None;
        }
        self.audio =
            PreparedAudioChannels::from_replacement(self.id, saved.playing.keys().copied());
        self.last_host_tick = None;
        self.state = saved;
        self.job = None;
        self.replacement = None;
        self.seek = None;
        self.guest = Default::default();
        self.checkpoint = None;
        self.ops.clear();
        Ok(())
    }
    pub fn load_script(
        &mut self,
        h: &mut dyn HostServices,
        entry: String,
        line: usize,
    ) -> Result<()> {
        let path = VfsPath::new(Mount::Asset, &entry)?;
        let store = h.storage(self.id)?;
        self.job = Some(self.pool.spawn(move |cancel| {
            let data =
                read_all_checked(store.open_asset(&path)?.as_ref(), MAX, &|| cancel.check())?;
            let script = Script::parse(&data).with_context(|| entry.clone())?;
            cancel.check()?;
            Ok(Loaded::Script(entry, script, line))
        })?);
        Ok(())
    }
    pub fn save_command(
        &mut self,
        h: &mut dyn HostServices,
        cmd: &str,
        args: &[String],
    ) -> Result<()> {
        let store = h.storage(self.id)?;
        if matches!(
            cmd,
            "pushsave" | "makesave" | "savesave" | "loadsave" | "popsave"
        ) && (0..128).any(|ch| self.audio.is_pending(ch))
        {
            self.state.flow.pc -= 1;
            self.state.wait = Wait::Sleep(h.now_ms());
            return Ok(());
        }
        if matches!(cmd, "pushsave" | "makesave" | "savesave") {
            self.sample_audio(h)?
        }
        if cmd == "pushsave" || cmd == "makesave" {
            self.checkpoint = Some(self.encode()?);
            return Ok(());
        }
        if cmd == "clearsave" {
            self.checkpoint = None;
            return Ok(());
        }
        let slot = if cmd == "popsave" {
            0
        } else {
            self.state.flow.eval(args.first().context("save slot")?)?
        };
        ensure!((0..=9999).contains(&slot), "Whale save slot out of bounds");
        let path = VfsPath::new(Mount::Save, &format!("whale/slot-{slot}.cry"))?;
        match cmd {
            "existsave" => {
                return self.state.flow.assign(
                    args.get(1).context("existSave output")?,
                    u8::from(store.exists(&path)).to_string(),
                );
            }
            "deletesave" | "savesave" | "setsavetext" | "getsavetext" | "loadsavetext"
            | "setsaveprotect" | "getsaveprotect" => {
                let data = if cmd == "savesave" {
                    Some(match &self.checkpoint {
                        Some(s) => s.clone(),
                        None => self.encode()?,
                    })
                } else {
                    None
                };
                let caption = if cmd == "setsavetext" || cmd == "savesave" && args.len() > 1 {
                    Some(
                        self.state
                            .flow
                            .value(args.get(1).context("save caption")?)?
                            .to_owned(),
                    )
                } else {
                    None
                };
                let protect = if cmd == "setsaveprotect" {
                    Some(
                        self.state
                            .flow
                            .eval(args.get(1).context("save protect flag")?)?
                            != 0,
                    )
                } else {
                    None
                };
                let output = if matches!(cmd, "getsavetext" | "loadsavetext" | "getsaveprotect") {
                    Some((
                        args.get(1).context("slot metadata destination")?.clone(),
                        cmd == "getsaveprotect",
                    ))
                } else {
                    None
                };
                let delete = cmd == "deletesave";
                self.job = Some(self.pool.spawn(move |cancel| {
                    cancel.check()?;
                    let mut slot = if store.exists(&path) {
                        let bytes = read_all_checked(
                            store.open_read(&path)?.as_ref(),
                            MAX + 4112,
                            &|| cancel.check(),
                        )?;
                        SlotInfo::unpack(&bytes)?
                    } else if delete {
                        return Ok(Loaded::Written);
                    } else {
                        ensure!(data.is_some(), "missing save slot");
                        SlotInfo::default()
                    };
                    if let Some((key, flag)) = output {
                        let result = if flag {
                            u8::from(slot.protected).to_string()
                        } else {
                            slot.caption
                        };
                        return Ok(Loaded::Variable(key, result));
                    }
                    ensure!(!slot.protected || protect.is_some(), "protected Whale slot");
                    if let Some(v) = protect {
                        slot.protected = v
                    }
                    if let Some(v) = caption {
                        slot.caption = v
                    }
                    if let Some(v) = data {
                        slot.data = v
                    }
                    cancel.check()?;
                    if delete {
                        store.remove(&path)?
                    } else {
                        store.write_atomic(&path, &slot.pack()?)?
                    }
                    Ok(Loaded::Written)
                })?);
            }
            _ => {
                let memory = if cmd == "popsave" {
                    Some(self.checkpoint.clone().context("no pushed save")?)
                } else {
                    None
                };
                let config = self.config.clone();
                self.job = Some(self.pool.spawn(move |cancel| {
                    let bytes = match memory {
                        Some(s) => s,
                        None => {
                            read_all_checked(store.open_read(&path)?.as_ref(), MAX + 4112, &|| {
                                cancel.check()
                            })?
                        }
                    };
                    let slot = SlotInfo::unpack(&bytes)?;
                    let mut state = State::decode(&slot.data, config.canvas)?;
                    let entry = VfsPath::new(Mount::Asset, &state.entry)?;
                    let bytes = read_all_checked(store.open_asset(&entry)?.as_ref(), MAX, &|| {
                        cancel.check()
                    })?;
                    let script = Script::parse(&bytes)?;
                    state.validate(&script, &config)?;
                    cancel.check()?;
                    Ok(Loaded::Saved(Box::new(state), script))
                })?);
            }
        }
        Ok(())
    }
    pub fn publish(
        &mut self,
        h: &mut dyn HostServices,
        mut state: State,
        script: Script,
        audio: Option<&Arc<dyn crysirror_core::service::AudioReplacementResource>>,
    ) -> Result<()> {
        let mut ops = Vec::new();
        for &id in self.state.sprites.keys() {
            if !state.sprites.contains_key(&id) {
                ops.push(json!({"op":"remove","id":id+1}))
            }
        }
        for (&id, s) in &state.sprites {
            s.probe(h, self.id)?;
            ops.push(s.draw(id));
        }
        let mut old = self.state.layout.clone();
        old.clear(&mut ops);
        state.layout.visible = 0;
        state.redraw_page(&mut ops);
        if let Wait::Select(pc, i) = state.wait
            && let Op::Select(items) = &script.lines[pc].op
        {
            state.layout.choices(items, i, &mut ops)
        }
        if !ops.is_empty() {
            h.submit_engine(self.id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?
        }
        if !self.state.playing.is_empty() || audio.is_some() {
            let channels: Vec<_> = self
                .state
                .playing
                .keys()
                .chain(state.playing.keys())
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            h.replace_audio_channels(self.id, &channels, audio)?;
        }
        self.audio =
            PreparedAudioChannels::from_replacement(self.id, state.playing.keys().copied());
        self.last_host_tick = None;
        self.state = state;
        self.guest = Default::default();
        self.script = Some(Arc::new(script));
        self.checkpoint = None;
        Ok(())
    }
}
