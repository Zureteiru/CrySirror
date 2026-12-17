//! Schedule dialogue events on the message clock. Resources belong to the
//! scoped loader; only the semantic cursor and in-flight fade enter SK02.
mod format;
#[cfg(test)]
mod tests;

use super::{Room, Value};
use crate::profile::{check_asset, cut_in_bounds, read, resource_name};
use anyhow::{Context, Result, ensure};
use crysirror_core::service::ClientStorage;
use format::{Effect, Event, PortraitCue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(crate) struct VoiceTrack {
    member: String,
    digest: [u8; 32],
    elapsed_ms: u64,
    applied: Vec<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fades: BTreeMap<usize, u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message_fade: Option<VoiceFaceFade>,
    #[serde(skip)]
    events: Vec<Event>,
    #[serde(skip)]
    last_tick: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct VoiceFaceFade {
    event: usize,
    step: u8,
    steps: u8,
}

impl VoiceTrack {
    pub(super) fn has_message_crossfade(&self) -> bool {
        self.message_fade
            .as_ref()
            .is_some_and(|fade| fade.steps == 8 && (1..8).contains(&fade.step))
    }

    pub(crate) fn message_alpha(&self) -> Option<u8> {
        let fade = self.message_fade.as_ref()?;
        (255 * u16::from(fade.step))
            .checked_div(u16::from(fade.steps))
            .map(|alpha| alpha as u8)
    }
    pub(super) fn member(&self) -> &str {
        &self.member
    }

    pub(super) fn from_bytes(member: String, bytes: &[u8]) -> Result<Self> {
        let events = format::parse(bytes).with_context(|| format!("dialogue track {member}"))?;
        Ok(Self {
            member,
            digest: Sha256::digest(bytes).into(),
            elapsed_ms: 0,
            applied: vec![false; events.len()],
            fades: BTreeMap::new(),
            message_fade: None,
            events,
            last_tick: None,
        })
    }

    pub(crate) fn load(storage: &dyn ClientStorage, member: String) -> Result<Self> {
        check_asset(&member, "data", ".VO")?;
        let bytes = read(storage, &member, format::BYTE_LIMIT as u64)?;
        let track = Self::from_bytes(member, &bytes)?;
        for event in &track.events {
            if let Effect::Background { asset, .. } = &event.effect {
                let bounds = cut_in_bounds(storage, asset)
                    .with_context(|| format!("VO background {asset}"))?;
                ensure!(
                    bounds == [0, 0, 1280, 720],
                    "unsupported partial VO background {asset}"
                );
            }
        }
        Ok(track)
    }

    pub(super) fn rebind(&mut self, storage: &dyn ClientStorage) -> Result<()> {
        self.bind_source(Self::load(storage, self.member.clone())?)
    }

    pub(super) fn bind_source(&mut self, source: Self) -> Result<()> {
        ensure!(
            self.member == source.member
                && self.digest == source.digest
                && self.applied.len() == source.events.len(),
            "VO checkpoint source mismatch"
        );
        let enabled = crate::voice_events::enabled(&source.events, &self.applied);
        // An applied forward link activates its target within the same scan.
        // A target earlier in the table may still be waiting for the next tick.
        let mut scanned: Vec<_> = source.events.iter().map(|event| event.enabled).collect();
        for (i, &done) in self.applied.iter().enumerate() {
            let event = &source.events[i];
            let due = self.elapsed_ms >= u64::from(event.time);
            if done && let Some(next) = event.next {
                scanned[next] = true;
            }
            // History can capture an unstarted track before its first tick.
            if !done && scanned[i] && due && self.elapsed_ms != 0 {
                ensure!(
                    self.fades.contains_key(&i)
                        || self
                            .message_fade
                            .as_ref()
                            .is_some_and(|fade| fade.event == i),
                    "missing VO progress at record {i}"
                );
            }
            ensure!(!done || enabled[i] && due, "invalid consumed VO record {i}");
            if done && matches!(event.effect, Effect::Background { .. }) {
                // Twelve distinct ticks are required, even at 1 ms intervals.
                ensure!(
                    self.elapsed_ms - u64::from(event.time) >= 11,
                    "premature VO background completion at record {i}"
                );
            }
        }
        for (&i, &alpha) in &self.fades {
            let event = source
                .events
                .get(i)
                .context("saved VO fade index out of range")?;
            ensure!(
                matches!(event.effect, Effect::Background { .. })
                    && enabled[i]
                    && !self.applied[i]
                    && u64::from(event.time) <= self.elapsed_ms
                    && alpha > 0
                    && alpha < 255
                    && alpha % 22 == 0
                    && u64::from(alpha / 22 - 1) <= self.elapsed_ms - u64::from(event.time),
                "invalid saved VO fade at record {i}"
            );
        }
        if let Some(fade) = &self.message_fade {
            let i = fade.event;
            let event = source
                .events
                .get(i)
                .context("saved VO portrait fade index out of range")?;
            ensure!(
                matches!(&event.effect, Effect::Portrait(cue) if cue.message_window)
                    && enabled[i]
                    && !self.applied[i]
                    && u64::from(event.time) <= self.elapsed_ms
                    && matches!(fade.steps, 8 | 16)
                    && fade.step > 0
                    && fade.step < fade.steps
                    && u64::from(fade.step - 1) <= self.elapsed_ms - u64::from(event.time),
                "invalid saved VO portrait fade"
            );
        }
        self.events = source.events;
        Ok(())
    }

    pub(crate) fn background_layer(&self) -> Option<(&str, u8)> {
        // Surface 6 can already bind its incoming image while still invisible.
        let enabled = crate::voice_events::enabled(&self.events, &self.applied);
        self.events
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, event)| match &event.effect {
                Effect::Background { asset, .. } if enabled[i] && !self.applied[i] => {
                    Some((asset.as_str(), self.fades.get(&i).copied().unwrap_or(0)))
                }
                _ => None,
            })
    }

    fn apply(&mut self, room: &mut Room, i: usize, finish: bool, events: &[Event]) -> Result<()> {
        let record = finish || events[i].next.is_some();
        match &events[i].effect {
            Effect::Background { asset, .. } => {
                let alpha = self.fades.get(&i).copied().unwrap_or(0).saturating_add(22);
                if !finish && alpha < 255 {
                    self.fades.insert(i, alpha);
                    return Ok(());
                }
                // Commit fallible LIB writes before publishing a one-shot effect.
                if record {
                    Self::record(room, i, events)?;
                }
                room.gallery_requests.push(asset.clone());
                room.scene.background = asset.clone();
                room.revealed_strips.clear();
                self.fades.remove(&i);
            }
            Effect::Portrait(cue) => {
                if cue.message_window && room.bind_message_face(cue.model_banks()?)? {
                    self.message_fade = Some(VoiceFaceFade {
                        event: i,
                        step: 0,
                        steps: if room.outgoing_face.is_some() { 8 } else { 16 },
                    });
                }
                cue.show(room)?;
                if let Some(fade) = self.message_fade.as_mut()
                    && fade.event == i
                    && !finish
                    && fade.step + 1 < fade.steps
                {
                    fade.step += 1;
                    return Ok(());
                }
                if record {
                    Self::record(room, i, events)?;
                }
                if self
                    .message_fade
                    .as_ref()
                    .is_some_and(|fade| fade.event == i)
                {
                    room.outgoing_face = None;
                    self.message_fade = None;
                }
            }
        }
        self.applied[i] = true;
        Ok(())
    }

    fn record(room: &mut Room, i: usize, events: &[Event]) -> Result<()> {
        match &events[i].effect {
            Effect::Background { member, .. } => {
                room.vm.vars.clear_record_group(3);
                room.vm.vars.clear_record_group(4);
                room.vm
                    .vars
                    .replace_record(3, 0, Some(vec![Value::Bytes(member.clone())]))
            }
            Effect::Portrait(cue) => cue.record(room),
        }
    }

    fn advance(&mut self, room: &mut Room, finish: bool) -> Result<bool> {
        let events = std::mem::take(&mut self.events);
        let changed = crate::voice_events::schedule(
            &events,
            &self.applied.clone(),
            self.elapsed_ms,
            finish,
            |i, done, exit| {
                if !done {
                    self.apply(room, i, exit, &events)?;
                } else if exit && events[i].next.is_none() {
                    Self::record(room, i, &events)?;
                }
                Ok(self.applied[i])
            },
        );
        self.events = events;
        let changed = changed?;
        if changed && let Some(page) = &mut room.page {
            page.scene = room.scene.clone();
        }
        Ok(changed)
    }
}

impl PortraitCue {
    fn model_banks(&self) -> Result<[String; 2]> {
        Ok([
            resource_name(&self.banks[0], "data", ".PSB")?,
            resource_name(&self.banks[1], "data", ".PSB")?,
        ])
    }

    fn show(&self, room: &mut Room) -> Result<()> {
        if self.message_window {
            let face = room
                .message_face
                .as_mut()
                .context("message VO without a loaded portrait")?;
            face.visible = true;
            if self.face >= 0 {
                face.models.cue_expression(self.face, self.blush)?;
            }
            if self.arm >= 0 {
                face.models.arm(self.arm)?;
            }
            face.publish_expression();
            if let Ok(action) = usize::try_from(self.pose)
                && face.scene.pose != Some(action)
            {
                face.scene.pose = Some(action);
                face.scene.pose_pc = Some(room.vm.pc);
                face.scene.idle = None;
                face.scene.idle_pc = None;
            }
            if let Ok(idle) = usize::try_from(self.idle) {
                face.scene.idle = Some(idle);
                face.scene.idle_pc = Some(room.vm.pc);
            }
            return Ok(());
        }
        let banks = self.model_banks()?;
        if !room
            .model
            .as_ref()
            .is_some_and(|(p, m)| *p == self.plane && m.uses(&banks))
        {
            room.model = Some((self.plane, crate::story::StandingModels::new(banks)));
            room.scene.standing_offset = [0, 0];
            room.scene.pose = None;
            room.scene.idle = None;
            room.scene.pose_pc = None;
            room.scene.idle_pc = None;
        }
        let model = &mut room.model.as_mut().unwrap().1;
        room.scene.standing_plane = self.plane as u8;
        room.scene.scale = self.scale;
        if self.face >= 0 {
            model.cue_expression(self.face, self.blush)?;
        }
        if self.arm >= 0 {
            model.arm(self.arm)?;
        }
        model.publish(&mut room.scene);
        if let Ok(pose) = usize::try_from(self.pose)
            && room.scene.pose != Some(pose)
        {
            room.scene.pose = Some(pose);
            room.scene.pose_pc = Some(room.vm.pc);
            room.scene.idle = None;
            room.scene.idle_pc = None;
        }
        if let Ok(idle) = usize::try_from(self.idle)
            && room.scene.idle != Some(idle)
        {
            room.scene.idle = Some(idle);
            room.scene.idle_pc = Some(room.vm.pc);
        }
        Ok(())
    }

    // Native 0x468960 replaces the per-plane LIB records as each link is
    // retired. The argument order is specific to each service 27 key.
    fn record(&self, room: &mut Room) -> Result<()> {
        use Value::Int;
        let vars = &mut room.vm.vars;
        if self.message_window {
            // The native type-4 writer rebuilds keys 90..96 at slot zero.
            for group in 90..=96 {
                vars.replace_record(group, 0, None)?;
            }
            vars.replace_record(
                90,
                0,
                Some(self.banks.iter().cloned().map(Value::Bytes).collect()),
            )?;
            for (group, value) in [
                (91, self.face),
                (93, self.arm),
                (92, self.blush),
                (94, self.pose),
                (95, self.idle),
            ] {
                if value != -1 {
                    vars.replace_record(group, 0, Some(vec![Int(value)]))?;
                }
            }
            return Ok(());
        }
        let plane = self.plane as u16;
        for group in [32, 35, 34, 36, 38, 39, 40, 37, 41] {
            vars.replace_record(group, plane, None)?;
        }
        vars.replace_record(
            32,
            plane,
            Some(vec![
                Value::Bytes(self.banks[0].clone()),
                Value::Bytes(self.banks[1].clone()),
                Int(self.plane),
                Int(i32::from(self.scale)),
            ]),
        )?;
        for (group, value, args) in [
            (36, self.face, [self.face, self.plane]),
            (38, self.arm, [self.plane, self.arm]),
            (40, self.blush, [self.blush, self.arm]),
            (37, self.pose, [self.plane, self.pose]),
            (39, self.idle, [self.plane, self.idle]),
        ] {
            if value >= 0 {
                vars.replace_record(group, plane, Some(args.into_iter().map(Int).collect()))?;
            }
        }
        Ok(())
    }
}

// Match the argument suffix of 29/1007/0, including the compiled group sum.
fn is_voice_load(script: &super::Module, pc: usize, end: usize) -> Result<bool> {
    let (mode, at) = script.fetch(pc)?;
    if !mode.int(0) || at >= end {
        return Ok(false);
    }
    let (group, at) = script.fetch(at)?;
    let at = if group.int(1007) {
        at
    } else {
        let (delta, at) = script.fetch(at)?;
        let (add, at) = script.fetch(at)?;
        if group.op != 0x32
            || delta.op != 0x32
            || add.op != 0x34
            || group.integer.wrapping_add(delta.integer) != 1007
        {
            return Ok(false);
        }
        at
    };
    let (id, at) = script.fetch(at)?;
    Ok(id.int(29) && at < end && script.fetch(at)?.0.op == 0x18)
}

impl Room {
    // Type 4 uses two message players. Inspect only the next enabled cue.
    // In particular, preparing it must not allocate a VM generation, follow
    // a pending link, or move the saved expression before its timestamp.
    pub(crate) fn voice_message_banks(&self) -> Result<Option<[String; 2]>> {
        let Some(track) = &self.voice_track else {
            return Ok(None);
        };
        if track.message_fade.is_some() {
            return Ok(None);
        }
        let enabled = crate::voice_events::enabled(&track.events, &track.applied);
        track
            .events
            .iter()
            .enumerate()
            .filter_map(|(i, event)| {
                let Effect::Portrait(cue) = &event.effect else {
                    return None;
                };
                (enabled[i] && !track.applied[i] && cue.message_window).then_some((event.time, cue))
            })
            .min_by_key(|(time, _)| *time)
            .map(|(_, cue)| cue.model_banks())
            .transpose()
    }

    // A type-3 expression can change the PSB on the same plane. Warm only
    // the other bank of this pair. The event still owns the actual switch.
    pub(crate) fn voice_standing_bank(&self, shown: Option<&str>) -> Option<&str> {
        let track = self.voice_track.as_ref()?;
        let (plane, model) = self.model.as_ref()?;
        let banks = model.banks();
        let active = model.active_bank();
        if self.scene.cg_load_pc.is_some() || self.scene.portrait.as_ref()? != &banks[active] {
            return None;
        }
        // Do not evict a just-loaded model before its first publication.
        let shown = shown?;
        let switching = shown == banks[1 - active];
        if !switching && shown != banks[active] {
            return None;
        }
        let target = if switching { active } else { 1 - active };
        let enabled = crate::voice_events::enabled(&track.events, &track.applied);
        track.events.iter().enumerate().find_map(|(i, event)| {
            let Effect::Portrait(cue) = &event.effect else {
                return None;
            };
            (enabled[i]
                && track.applied[i] == switching
                && !cue.message_window
                && cue.plane == *plane
                && cue.face >= 0
                && usize::from(cue.face >= 8) == target
                && cue.model_banks().as_ref().is_ok_and(|pair| pair == banks))
            .then_some(banks[target].as_str())
        })
    }

    // The reviewed Kimaten messages bind a literal VO and matching OGG in
    // the same straight-line label before SYS 22. Neither name in SK02 is
    // authoritative. Do not infer a track across branches or library calls.
    pub(super) fn validate_message_track(
        &self,
        script: &super::Module,
        library: &super::Library,
    ) -> Result<()> {
        let mut expected = None;
        if self.vm.module_name(script, library) == script.name()
            && let Some(label) = self.vm.label
        {
            let mut pc = script.label(usize::try_from(label)?)?;
            while pc < self.vm.pc {
                let (ins, next) = script.fetch(pc)?;
                if matches!(ins.op, 0x00 | 0x01 | 0x14..=0x16 | 0x1b) {
                    expected = None;
                    break;
                }
                if ins.op == 0x33
                    && ins
                        .string
                        .last_chunk::<3>()
                        .is_some_and(|s| s.eq_ignore_ascii_case(b".VO"))
                    && is_voice_load(script, next, self.vm.pc)?
                {
                    expected = Some(resource_name(ins.string, "data", ".VO")?);
                }
                pc = next;
            }
        }
        ensure!(
            self.voice_track.as_ref().map(VoiceTrack::member) == expected.as_deref(),
            "VO does not match the saved message"
        );
        if let Some(member) = expected {
            let stem = member
                .strip_prefix("silky/data/")
                .and_then(|m| m.strip_suffix(".VO"))
                .context("invalid VO member")?;
            let voice = self.page.as_ref().and_then(|page| page.voice.as_deref());
            let recording = format!("silky/voice/{stem}.OGG");
            ensure!(
                voice == Some(recording.as_str()),
                "VO does not match the saved recording"
            );
        }
        // bind_message_face starts a fade only when the pair changes. Each
        // pair can pass asset validation even when the two were exchanged.
        if let Some(track) = &self.voice_track
            && let Some(fade) = &track.message_fade
        {
            let event = track
                .events
                .get(fade.event)
                .context("missing VO fade source")?;
            let Effect::Portrait(cue) = &event.effect else {
                anyhow::bail!("expected a VO portrait fade");
            };
            let banks = cue.model_banks()?;
            ensure!(
                cue.message_window
                    && self
                        .message_face
                        .as_ref()
                        .is_some_and(|f| f.models.uses(&banks))
                    && self
                        .outgoing_face
                        .as_ref()
                        .is_none_or(|f| !f.models.uses(&banks)),
                "saved message banks do not match the VO transition"
            );
        }
        Ok(())
    }

    pub(crate) fn suspend_voice_clock(&mut self) {
        if let Some(track) = &mut self.voice_track {
            track.last_tick = None;
        }
    }
    pub(crate) fn tick_voice_track(&mut self, now: u64) -> Result<bool> {
        let Some(mut track) = self.voice_track.take() else {
            return Ok(false);
        };
        let previous = track.last_tick.replace(now);
        // Host input and publication can visit the same frame twice. A restored
        // partial fade also needs its first host timestamp purely as an anchor.
        if previous.is_some_and(|t| now <= t)
            || previous.is_none()
                && (track.elapsed_ms > 0
                    || !track.fades.is_empty()
                    || track.message_fade.is_some()
                    || track.applied.contains(&true))
        {
            track.last_tick = Some(previous.unwrap_or(now));
            self.voice_track = Some(track);
            return Ok(false);
        }
        if let Some(previous) = previous {
            track.elapsed_ms = track
                .elapsed_ms
                .saturating_add(now.saturating_sub(previous));
        }
        let changed = track.advance(self, false);
        self.voice_track = Some(track);
        changed
    }
    pub(super) fn finish_voice_track(&mut self) -> Result<()> {
        if let Some(mut track) = self.voice_track.take()
            && let Err(error) = track.advance(self, true)
        {
            self.voice_track = Some(track);
            return Err(error);
        }
        Ok(())
    }
}
