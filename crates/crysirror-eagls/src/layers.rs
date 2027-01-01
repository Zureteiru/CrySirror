// SPDX-License-Identifier: MPL-2.0
//! Change x86 42459d–4254xx, 42633f. Two banks of 100 records (stride
//! 0x990) at 72e384 and 769fc4. Only a committed record affects display.
use super::{Scene, Text, slot};
use crate::registers::Registers;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Plane {
    mode: i32,
    source: u8,
    dst: [i32; 4],
    src: [i32; 4],
    opacity: i32,
    rotation: [i32; 3],
    movie: i32,
    flag: i32,
    children: BTreeMap<u8, Child>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Child {
    source: u8,
    at: [i32; 2],
    src: [i32; 4],
}

// 42d3cf writes a separate 0x14c-byte text record at 72a28c.
// 4335e6 selects the destination Gra in one pass and the screen in another.
#[derive(Serialize, Deserialize)]
struct TextPlane {
    dst: u8,
    src: u8,
    rect: [i32; 4],
    source: [i32; 4],
    opacity: u8,
    rotation: [i32; 3],
}

#[derive(Serialize, Deserialize)]
struct Effect {
    mode: i32,
    rect: [i32; 4],
    strength: i32,
    last: u64,
    phase: u32,
}

#[derive(Serialize, Deserialize)]
struct Mouth {
    child: u8,
    layer: u8,
    offset: [i32; 2],
    size: [i32; 2],
    frames: u32,
    uv: [i32; 2],
    source: u8,
}

#[derive(Default, Serialize, Deserialize)]
struct Voice {
    start: u64,
    duration: u64,
    speakers: Vec<u8>,
    pauses: Vec<bool>,
    elapsed: u64,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Layers {
    #[serde(default)]
    effects: BTreeMap<i32, BTreeMap<u8, Effect>>,
    #[serde(default)]
    mouths: BTreeMap<u8, Mouth>,
    #[serde(default)]
    voice: Voice,
    staged: BTreeMap<u8, Plane>,
    active: BTreeMap<u8, Plane>,
    pictures: BTreeMap<u8, String>,
    #[serde(default)]
    text: BTreeMap<u8, TextPlane>,
    cleared: BTreeMap<i32, [i32; 4]>,
}

impl Layers {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.mouths.iter().all(|(&i, m)| i < 30
                && m.source < 100
                && m.layer < 100
                && m.child < 100
                && m.frames != 0),
            "invalid EAGLS mouth"
        );
        ensure!(
            self.voice.speakers.len() <= 5
                && self.voice.pauses.len() <= 4096
                && self.voice.speakers.iter().all(|&i| i < 30),
            "invalid EAGLS voice"
        );
        ensure!(
            self.effects.iter().all(|(id, slots)| (-2..100).contains(id)
                && slots
                    .iter()
                    .all(|(&i, e)| i < 10 && (0..=3).contains(&e.mode))),
            "invalid EAGLS effect"
        );
        ensure!(
            self.text
                .iter()
                .all(|(&i, t)| i < 100 && t.dst < 100 && t.src < 100),
            "invalid EAGLS text Gra"
        );
        for (&i, p) in self.active.iter().chain(&self.staged) {
            ensure!(
                i < 100
                    && p.source < 100
                    && p.children.iter().all(|(&n, c)| n < 100 && c.source < 100),
                "invalid EAGLS layer"
            );
        }
        ensure!(
            self.cleared.keys().all(|i| (-1..100).contains(i)),
            "invalid EAGLS text plane"
        );
        for (&i, path) in &self.pictures {
            ensure!(i < 8, "invalid EAGLS dialogue image index");
            crate::file_name(path)?;
        }
        Ok(())
    }

    // 423a85, 423f0f. Mouth offsets and frame UV are distinct from
    // the source Gra. Each effect target has ten independently reset slots.
    pub fn effects(&mut self, id: u16, a: &[String], r: &Registers, now: u64) -> Result<()> {
        ensure!(
            matches!((id, a.len()), (10, 11) | (13, 9)),
            "invalid EAGLS effect {id} arity {}",
            a.len()
        );
        let val = |n: usize| r.int(&a[n]);
        let target = val(0)?;
        if id == 10 {
            ensure!((0..30).contains(&target), "invalid EAGLS mouth index");
            let frames = val(7)?;
            ensure!(frames > 0, "invalid EAGLS mouth frame count");
            self.mouths.insert(
                target as u8,
                Mouth {
                    child: slot(val(1)?)?,
                    layer: slot(val(2)?)?,
                    offset: [val(3)?, val(4)?],
                    size: [val(5)?, val(6)?],
                    frames: frames as u32,
                    uv: [val(8)?, val(9)?],
                    source: slot(val(10)?)?,
                },
            );
        } else {
            let index = val(1)?;
            ensure!(
                (-2..100).contains(&target) && (0..10).contains(&index),
                "invalid EAGLS effect slot"
            );
            if val(2)? == 0 {
                if let Some(slots) = self.effects.get_mut(&target) {
                    slots.remove(&(index as u8));
                }
            } else {
                let mode = val(3)?;
                ensure!(
                    (0..=3).contains(&mode),
                    "unsupported EAGLS effect mode {mode}"
                );
                let e = Effect {
                    mode,
                    rect: [
                        val(4)?,
                        val(5)?,
                        val(6)? as u16 as i32,
                        val(7)? as u16 as i32,
                    ],
                    strength: val(8)?,
                    last: now,
                    phase: 0,
                };
                self.effects
                    .entry(target)
                    .or_default()
                    .insert(index as u8, e);
            }
        }
        Ok(())
    }

    // 422512 launches one worker per selected speaker. Advance the same
    // workers from the VM clock, without detached threads or wall timers.
    pub fn voice(&mut self, now: u64, args: [Option<i32>; 5], text: &str) {
        let speakers = args
            .into_iter()
            .flatten()
            .filter_map(|i| u8::try_from(i).ok())
            .filter(|i| self.mouths.contains_key(i))
            .collect::<Vec<_>>();
        if speakers.is_empty() || text.is_empty() {
            self.voice = Default::default();
            return;
        }
        let pauses = text
            .chars()
            .take(4096)
            .map(|c| matches!(c, 'っ' | '、' | '，' | '・' | '。' | '…' | 'ん' | '！'))
            .collect::<Vec<_>>();
        // The original worker waits 30 ms before sampling. Use this
        // interval until the host has the voice duration.
        self.voice = Voice {
            start: now,
            duration: 30 * pauses.len() as u64,
            pauses,
            speakers,
            elapsed: 0,
        };
    }
    pub fn voice_duration(&mut self, ms: u64) {
        if ms > 0 {
            self.voice.duration = ms;
        }
    }
    pub fn animated(&self) -> bool {
        (!self.voice.speakers.is_empty() && self.voice.elapsed < self.voice.duration)
            || self
                .effects
                .values()
                .flat_map(|m| m.values())
                .any(|e| e.mode == 3)
    }
    pub fn tick(&mut self, now: u64) -> bool {
        let v = &mut self.voice;
        let mut changed = false;
        if !v.speakers.is_empty() && !v.pauses.is_empty() {
            let step = (v.duration / v.pauses.len() as u64).max(1);
            let frame = |t: u64| {
                if t < 30 || t >= v.duration {
                    None
                } else {
                    Some((t - 30) / step)
                }
            };
            let elapsed = now.saturating_sub(v.start);
            changed = frame(v.elapsed) != frame(elapsed);
            v.elapsed = elapsed;
        }
        for e in self.effects.values_mut().flat_map(|m| m.values_mut()) {
            if e.mode == 3 && now.saturating_sub(e.last) > e.rect[2] as u64 {
                e.phase = e.phase.wrapping_add(1);
                e.last = now;
                changed = true;
            }
        }
        changed
    }

    pub fn command(
        &mut self,
        id: u16,
        a: &[String],
        r: &Registers,
        scene: &mut Scene,
    ) -> Result<()> {
        let ok = match id {
            14 | 16 | 110 => a.len() == 2,
            15 => a.len() == 3,
            17 => a.len() >= 9,
            18 => a.len() == 1,
            19 => (16..=18).contains(&a.len()),
            29 => a.len() == 17,
            134 => a.is_empty(),
            114 => a.len() == 12,
            152 => a.len() == 18,
            155 | 159 => a.len() == 14,
            156 => a.len() == 15,
            157 => a.len() == 5,
            158 => a.len() == 1,
            _ => false,
        };
        ensure!(
            ok,
            "invalid EAGLS layer command {id} with {} fields",
            a.len()
        );
        let val = |i: usize| r.int(&a[i]);
        let field = |i: usize, auto: i32| if a[i] == "\\" { Ok(auto) } else { val(i) };
        if id == 134 {
            self.staged.clear();
            self.active.clear();
            return Ok(());
        }
        if id == 157 {
            let i = val(0)?;
            ensure!((-1..100).contains(&i), "invalid EAGLS text plane {i}");
            let rect = [val(1)?, val(2)?, val(3)?, val(4)?];
            self.cleared.insert(i, rect);
            if let Some(t) = u8::try_from(i).ok().and_then(|i| self.text.get(&i)) {
                scene.replace_text(t.src, Some(i as u8), rect, None)?;
            }
            return Ok(());
        }
        let i = slot(val(0)?)?;
        if matches!(id, 114 | 152 | 155 | 156 | 158 | 159) {
            return self.text_command(id, i, a, r, scene);
        }
        let size = |s| {
            scene
                .slots
                .get(&s)
                .map_or(scene.canvas, |s| s.size)
                .map(|n| n as i32)
        };
        let [cw, ch] = scene.canvas.map(|n| n as i32);
        let mut commit = false;
        match id {
            14 => {
                let j = slot(val(1)?)?;
                for bank in [&mut self.active, &mut self.staged] {
                    let left = bank.remove(&i);
                    if let Some(right) = bank.remove(&j) {
                        bank.insert(i, right);
                    }
                    if let Some(left) = left {
                        bank.insert(j, left);
                    }
                }
            }
            15 => {
                let mode = val(1)?;
                commit = val(2)? != 0;
                self.staged.entry(i).or_default().mode = mode;
            }
            16 => {
                let n = slot(val(1)?)?;
                if let Some(p) = self.staged.get_mut(&i) {
                    p.children.remove(&n);
                }
            }
            17 => {
                // 4249b3 consumes the rest of the line after nine fields,
                // including the unused trailing fields in older scripts.
                let n = slot(val(1)?)?;
                let source = slot(val(2)?)?;
                let [w, h] = size(source);
                let [pw, ph] = size(self.staged.get(&i).map_or(0, |p| p.source));
                let width = field(5, w)?;
                let height = field(6, h)?;
                let child = Child {
                    source,
                    at: [field(3, cw / 2 - pw / 2)?, field(4, ch / 2 - ph / 2)?],
                    src: [
                        field(7, w / 2 - width / 2)?,
                        field(8, h / 2 - height / 2)?,
                        width,
                        height,
                    ],
                };
                let children = &mut self.staged.entry(i).or_default().children;
                if source == 0 {
                    children.remove(&n);
                } else {
                    children.insert(n, child);
                }
            }
            18 => {
                self.staged.remove(&i);
            }
            19 | 29 => {
                let source = slot(val(2)?)?;
                let [w, h] = size(source);
                let p = self.staged.get(&i);
                let [_, _, pw, ph] = p.map_or([0; 4], |p| p.dst);
                let mut next = Plane {
                    mode: val(1)?,
                    source,
                    dst: [
                        field(3, cw / 2 - pw / 2)?,
                        field(4, ch / 2 - ph / 2)?,
                        field(5, w)?,
                        field(6, h)?,
                    ],
                    src: [field(7, 0)?, field(8, 0)?, field(9, w)?, field(10, h)?],
                    opacity: val(11)?,
                    rotation: [val(12)?, val(13)?, val(14)?],
                    movie: if id == 29 {
                        p.map_or(0, |p| p.movie)
                    } else if a.len() > 16 {
                        val(16)?
                    } else {
                        0
                    },
                    flag: if id == 29 {
                        val(15)?
                    } else if a.len() > 17 {
                        val(17)?
                    } else {
                        0
                    },
                    children: Default::default(),
                };
                commit = val(if id == 29 { 16 } else { 15 })? != 0;
                if let Some(old) = self.staged.remove(&i) {
                    next.children = old.children;
                }
                self.staged.insert(i, next);
            }
            110 => {
                ensure!(i < 8, "invalid EAGLS dialogue image index {i}");
                let name = r.string(&a[1])?;
                crate::file_name(&name)?;
                self.pictures.insert(i, name);
            }
            _ => unreachable!(),
        }
        if commit {
            self.active.insert(i, self.staged[&i].clone());
        }
        Ok(())
    }

    fn text_command(
        &mut self,
        id: u16,
        i: u8,
        a: &[String],
        r: &Registers,
        scene: &mut Scene,
    ) -> Result<()> {
        let val = |n: usize| r.int(&a[n]);
        let rect =
            |n: usize| -> Result<[i32; 4]> { Ok([val(n)?, val(n + 1)?, val(n + 2)?, val(n + 3)?]) };
        if matches!(id, 156 | 158) {
            let next = if id == 156 {
                Some(TextPlane {
                    dst: slot(val(1)?)?,
                    src: slot(val(2)?)?,
                    rect: rect(3)?,
                    source: rect(7)?,
                    opacity: val(11)? as u8,
                    rotation: [val(12)?, val(13)?, val(14)?],
                })
            } else {
                None
            };
            if let Some(old) = self.text.remove(&i) {
                if next.as_ref().is_none_or(|n| n.src != old.src) {
                    scene.replace_text(
                        old.src,
                        Some(i),
                        [i32::MIN, i32::MIN, i32::MAX, i32::MAX],
                        None,
                    )?;
                }
            }
            if let Some(t) = next {
                self.text.insert(i, t);
            }
            self.cleared.remove(&i32::from(i));
            return Ok(());
        }
        let (target, owner) = if matches!(id, 152 | 155) {
            let t = self
                .text
                .get(&i)
                .ok_or_else(|| anyhow::anyhow!("unconfigured EAGLS text plane {i}"))?;
            (t.src, Some(i))
        } else {
            (i, None)
        };
        // 114 has the form Gra, font, x, y, RGB, edge RGB, mode, text.
        // 152 has an additional backing rectangle preceding both RGB triples.
        let (bounds, colors, font, field, alternate) = match id {
            114 => (
                [
                    val(2)?,
                    val(3)?,
                    scene.canvas[0] as i32,
                    scene.canvas[1] as i32,
                ],
                4,
                val(1)?,
                11,
                val(10)? != 0,
            ),
            152 => {
                let backdrop = rect(5)?;
                let amount = val(16)?.clamp(0, 100);
                if amount > 0 {
                    let [x, y, right, bottom] = backdrop;
                    scene.copy(
                        true,
                        [
                            target.into(),
                            x,
                            y,
                            right.saturating_sub(x),
                            bottom.saturating_sub(y),
                            0,
                            x,
                            y,
                            amount * 255 / 100,
                        ],
                    )?;
                }
                (rect(1)?, 9, val(15)?, 17, false)
            }
            _ => (rect(1)?, 5, val(11)?, 12, val(13)? != 0),
        };
        let color = |n: usize| -> Result<[u8; 4]> {
            Ok([val(n)? as u8, val(n + 1)? as u8, val(n + 2)? as u8, 255])
        };
        let content = r.string(&a[field])?;
        ensure!(content.len() <= 65536, "EAGLS text too long");
        let size = scene.fonts.get(&font).map_or(16, |v| v[0].clamp(1, 512)) as u16;
        let t = Text {
            content,
            font,
            size,
            color: color(colors)?,
            edge: color(colors + 3)?,
            alternate,
            owner,
        };
        scene.replace_text(target, owner, bounds, Some(t))?;
        if owner.is_some() {
            self.cleared.remove(&i32::from(i));
        }
        Ok(())
    }

    // 440983 copies each staged record before processing the children.
    // Type 1 clears the working Gra first. Type 2 draws over its old content.
    pub fn compose(&mut self, scene: &mut Scene) -> Result<()> {
        self.active.clone_from(&self.staged);
        for p in self.active.values().filter(|p| matches!(p.mode, 1 | 2)) {
            if p.mode == 1 && !p.children.is_empty() {
                scene.clear(p.source);
            }
            for (n, c) in p.children.values().enumerate() {
                let [x, y] = c.at;
                let [sx, sy, w, h] = c.src;
                scene.copy(
                    n != 0,
                    [
                        p.source.into(),
                        x,
                        y,
                        w,
                        h,
                        c.source.into(),
                        sx,
                        sy,
                        if n == 0 { 0 } else { 255 },
                    ],
                )?;
            }
        }
        Ok(())
    }

    fn backdrop(&self, scene: &Scene, target: i32, out: &mut Vec<Value>) -> Result<()> {
        let Some(slots) = self.effects.get(&target) else {
            return Ok(());
        };
        let [w, h] = scene.canvas;
        for e in slots.values() {
            let passes = if e.mode == 1 { e.strength.max(0) } else { 1 };
            ensure!(passes <= 256, "EAGLS blur pass limit");
            for _ in 0..passes {
                let n = out.len();
                ensure!(n < 4096, "EAGLS effect layer limit");
                let mut layer = json!({"id":layer_id(n),"order":[0,n],"rect":[0,0,w,h],"paint":{"kind":"backdrop"}});
                if e.mode <= 1 {
                    if e.rect[2] == 0 || e.rect[3] == 0 {
                        continue;
                    }
                    layer["clip"] = json!(e.rect);
                }
                e.filter(&mut layer, scene.canvas, 1.)?;
                out.push(json!({"op":"put","layer":layer}));
            }
        }
        Ok(())
    }

    // 433945 draws one mouth for each worker, after the normal Gra planes.
    fn mouths(&self, scene: &Scene, out: &mut Vec<Value>) -> Result<()> {
        let v = &self.voice;
        if v.pauses.is_empty() || v.elapsed < 30 || v.elapsed >= v.duration {
            return Ok(());
        }
        let step = (v.duration / v.pauses.len() as u64).max(1);
        for &i in &v.speakers {
            let Some(m) = self.mouths.get(&i) else {
                continue;
            };
            let Some(src) = scene.slots.get(&m.source) else {
                continue;
            };
            let mut counter = 0u32;
            let mut paused = false;
            for &pause in v.pauses.iter().take(((v.elapsed - 30) / step + 1) as usize) {
                if !pause {
                    counter += 1;
                } else if !paused {
                    counter = (counter.saturating_sub(1) / 4) % m.frames;
                } else if (counter / 4) % m.frames != 0 {
                    counter -= 1;
                }
                paused = pause;
            }
            let frame = ((counter / 4) % m.frames) as i32;
            let [w, h] = m.size;
            let mut at = m.offset;
            // The Windows draw loop indexes layer[child].children[layer]
            // for the child offset, then layer[layer] for the parent origin.
            if let Some(parent) = self.active.get(&m.layer) {
                for axis in 0..2 {
                    at[axis] = at[axis].wrapping_add(parent.dst[axis]);
                }
            }
            if let Some(child) = self
                .active
                .get(&m.child)
                .and_then(|l| l.children.get(&m.layer))
            {
                for axis in 0..2 {
                    at[axis] = at[axis].wrapping_add(child.at[axis]);
                }
            }
            let p = Plane {
                src: [m.uv[0].wrapping_add(w.wrapping_mul(frame)), m.uv[1], w, h],
                dst: [at[0], at[1], w, h],
                opacity: 255,
                ..Default::default()
            };
            for r in &src.regions {
                if let Some(op) = p.put(r, scene.screen, out.len()) {
                    ensure!(out.len() < 4096, "EAGLS mouth region limit");
                    out.push(op);
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn present(&self, scene: &Scene, previous: usize) -> Result<(Vec<u8>, usize)> {
        let (out, count) = self.operations(scene, previous)?;
        Ok((serde_json::to_vec(&json!({"layers":out}))?, count))
    }

    pub fn operations(&self, scene: &Scene, previous: usize) -> Result<(Vec<Value>, usize)> {
        let mut out = scene.screen_ops();
        self.backdrop(scene, -2, &mut out)?;
        // 43375c visits the video planes in a second pass, in index order.
        let video = |p: &Plane| matches!(p.mode, 3 | 4);
        for (&index, p) in self
            .active
            .iter()
            .filter(|(_, p)| !video(p))
            .chain(self.active.iter().filter(|(_, p)| video(p)))
        {
            match p.mode {
                0 => continue,
                1..=4 => {}
                mode => anyhow::bail!("unsupported EAGLS layer mode {mode}"),
            }
            let Some(source) = scene.slots.get(&p.source) else {
                continue;
            };
            let effects = self.effects.get(&i32::from(index));
            for region in source.regions.iter().filter(|r| !r.is_owned_text()) {
                if let Some(slots) = effects.filter(|s| !s.is_empty()) {
                    let mut pieces = vec![(region.clone(), Vec::new())];
                    for e in slots.values() {
                        let mut next = Vec::new();
                        for (mut r, mut filters) in pieces {
                            if e.mode <= 1 {
                                if !e.split(&mut r, &filters, &mut next) {
                                    next.push((r, filters));
                                    continue;
                                }
                            }
                            filters.push(e);
                            next.push((r, filters));
                        }
                        ensure!(next.len() <= 512, "EAGLS effect region limit");
                        pieces = next;
                    }
                    for (r, filters) in pieces {
                        if let Some(mut op) = p.put(&r, scene.screen, out.len()) {
                            ensure!(out.len() < 4096, "EAGLS visible region limit");
                            Effect::stack(&mut op["layer"], r.size, &filters)?;
                            out.push(op);
                        }
                    }
                } else if let Some(op) = p.put(region, scene.screen, out.len()) {
                    ensure!(out.len() < 4096, "EAGLS visible region limit");
                    out.push(op);
                }
            }
        }
        self.mouths(scene, &mut out)?;
        for (&id, t) in &self.text {
            let Some(src) = scene.slots.get(&t.src) else {
                continue;
            };
            let [x, y, w, h] = t.rect;
            let [u, v, _, _] = t.source;
            let p = Plane {
                src: [x, y, w, h],
                dst: [x.saturating_sub(u), y.saturating_sub(v), w, h],
                opacity: t.opacity.into(),
                rotation: t.rotation,
                ..Default::default()
            };
            for r in src
                .regions
                .iter()
                .filter(|r| r.text.as_ref().is_some_and(|s| s.owner == Some(id)))
            {
                if t.dst == 0 {
                    if let Some(op) = p.put(r, scene.screen, out.len()) {
                        out.push(op);
                    }
                } else {
                    for layer in self
                        .active
                        .values()
                        .filter(|l| l.source == t.dst && matches!(l.mode, 1 | 2))
                    {
                        if let Some(op) = layer.put(r, scene.screen, out.len()) {
                            out.push(op);
                        }
                    }
                }
                ensure!(out.len() <= 4096, "EAGLS visible text limit");
            }
        }
        self.backdrop(scene, -1, &mut out)?;
        let count = out.len();
        for n in count..previous {
            out.push(json!({"op":"remove","id":layer_id(n)}));
        }
        if scene.transition > 0 {
            out.push(json!({"op":"transition","transition":{"effect":{"kind":"crossfade"},"duration_ms":scene.transition}}));
        }
        Ok((out, count))
    }
}

use serde_json::{Value, json};

// Scene::copy caps the base screen at 256 regions. Keep IDs 300+ for movies.
fn layer_id(n: usize) -> usize {
    if n < 256 { n + 2 } else { n + 1024 }
}

impl Effect {
    fn split<'a>(
        &self,
        r: &mut super::Region,
        filters: &[&'a Effect],
        out: &mut Vec<(super::Region, Vec<&'a Effect>)>,
    ) -> bool {
        let [x, y, w, h] = self.rect;
        let right = x.saturating_add(w);
        let bottom = y.saturating_add(h);
        let [l, t] = r.at;
        let [a, b] = [l.max(x), t.max(y)];
        let [c, d] = [
            l.saturating_add(r.extent[0] as i32).min(right),
            t.saturating_add(r.extent[1] as i32).min(bottom),
        ];
        if a >= c || b >= d {
            return false;
        }
        out.extend(
            r.outside([x, y, right, bottom])
                .into_iter()
                .map(|p| (p, filters.to_vec())),
        );
        r.origin[0] += a - l;
        r.origin[1] += b - t;
        r.at = [a, b];
        r.extent = [(c - a) as u32, (d - b) as u32];
        true
    }

    // LayerFilter has a single distortion slot. Preserve sampling order by
    // retaining the preceding pass as a shared, source-local Paint::Snapshot.
    // Cropping, screen placement and opacity belong to the final pass only.
    fn stack(layer: &mut Value, size: [u32; 2], filters: &[&Effect]) -> Result<()> {
        let mut available = 9usize; // MAX_SNAPSHOT_NESTING + final sampling pass.
        let mut remaining = filters
            .iter()
            .filter(|e| e.mode > 1 || e.mode == 1 && e.strength > 0)
            .count();
        ensure!(remaining <= available, "EAGLS Gra snapshot pass budget");
        for e in filters {
            if e.mode == 0 {
                e.filter(layer, size, 1.)?;
                continue;
            }
            if e.mode == 1 && e.strength <= 0 {
                continue;
            }
            remaining -= 1;
            let desired = if e.mode == 1 { e.strength as usize } else { 1 };
            let passes = desired.min(available - remaining);
            // Beyond the shared nesting budget, distribute the remaining
            // blur variance across the available passes.
            let radius = (desired as f32 / passes as f32).sqrt();
            for _ in 0..passes {
                if !layer["filter"]["distortion"].is_null() {
                    let paint = layer["paint"].take();
                    let filter = layer["filter"].take();
                    layer["paint"] = json!({"kind":"snapshot","size":size,"layers":[{
                        "id":1,"rect":[0,0,size[0],size[1]],"paint":paint,"filter":filter
                    }]});
                }
                e.filter(layer, size, radius)?;
                available -= 1;
            }
        }
        Ok(())
    }

    // 433470 dispatches 4147b0, 4116d0, 411920 and 411ab0. The last
    // uses sin((row + phase) * 6.283 * frequency / 1000) * amplitude.
    fn filter(&self, layer: &mut Value, size: [u32; 2], radius: f32) -> Result<()> {
        let [w, h] = size.map(|n| n as f32);
        let filter = &mut layer["filter"];
        match self.mode {
            0 => {
                let old = filter["invert"].as_f64().unwrap_or(0.);
                filter["invert"] = json!(1. - old);
            }
            1 if self.strength <= 0 => {}
            1 | 2 | 3 => {
                filter["distortion"] = match self.mode {
                    1 => {
                        json!({"kind":"nine_tap","offset":[(radius/w).min(1.),(radius/h).min(1.)],"center_weight":1./9.,"neighbor_weight":1./9.})
                    }
                    2 => {
                        json!({"kind":"mosaic","cut":(self.strength.max(1) as f32/w).min(1.),"aspect":(w/h).clamp(0.001,1000.)})
                    }
                    _ => {
                        let frequency = self.rect[0] as f32 / 1000.;
                        json!({"kind":"wave","amplitude":(self.rect[1] as f32/w).clamp(-1.,1.),"cycles":(h*frequency).clamp(-4096.,4096.),"phase":(self.phase as f32*frequency).fract()})
                    }
                };
            }
            _ => anyhow::bail!("invalid EAGLS effect mode"),
        }
        Ok(())
    }
}

impl Plane {
    // Map intersections in Gra coordinates onto renderer-owned rectangles.
    // Every fragment shares the plane's pivot, even after cropping.
    fn put(&self, r: &super::Region, screen: [i32; 4], n: usize) -> Option<Value> {
        let mut rect = [0.; 4];
        let mut uv = [0.; 4];
        let mut pivot = [0.; 2];
        for axis in 0..2 {
            let origin = i64::from(self.src[axis]);
            let extent = i64::from(self.src[axis + 2]);
            let at = i64::from(r.at[axis]);
            let left = origin.max(at);
            let right = (origin + extent).min(at + i64::from(r.extent[axis]));
            if left >= right || self.dst[axis + 2] <= 0 {
                return None;
            }
            let scale = self.dst[axis + 2] as f64 / extent as f64;
            let offset = (left - origin) as f64 * scale;
            rect[axis] = screen[axis] as f64 + self.dst[axis] as f64 + offset;
            rect[axis + 2] = (right - left) as f64 * scale;
            let start = i64::from(r.origin[axis]) - at;
            uv[axis] = (start + left) as f64 / r.size[axis] as f64;
            uv[axis + 2] = (start + right) as f64 / r.size[axis] as f64;
            pivot[axis] = self.rotation[axis + 1] as f64 - offset;
        }
        let paint = r.paint();
        let opacity = (i32::from(r.opacity) * self.opacity.clamp(0, 255) + 127) / 255;
        let mut layer = json!({"id":layer_id(n),"order":[0,n],"rect":rect,"uv":uv,"opacity":opacity,"paint":paint});
        r.decorate(&mut layer);
        if self.rotation[0] != 0 {
            layer["transform"] = json!({"rotate":(self.rotation[0] as f64).to_radians(),"pivot_x":pivot[0],"pivot_y":pivot[1]});
        }
        Some(json!({"op":"put","layer":layer}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Scene, l: &mut Layers, id: u16, args: &str) -> Result<()> {
        let a = args
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>();
        l.command(id, &a, &Registers::default(), s)
    }

    #[test]
    fn both_banks_swap_but_only_committed_layers_are_visible() -> Result<()> {
        let mut s = Scene::new([640, 480]);
        let mut l = Layers::default();
        s.picture(7, "A".into(), "CG/A.bmp".into(), [128, 64])?;
        run(
            &mut s,
            &mut l,
            19,
            "4 1 7 11 15 128 32 32 16 64 16 128 0 0 0 0",
        )?;
        assert_eq!(l.present(&s, 0)?.1, 0);
        l.compose(&mut s)?;
        run(&mut s, &mut l, 14, "4 6")?;
        assert_eq!(l.active[&6].source, 7);
        assert_eq!(l.staged[&6].source, 7);
        run(&mut s, &mut l, 18, "6")?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 1);
        let v: Value = serde_json::from_slice(&bytes)?;
        let layer = &v["layers"][0]["layer"];
        assert_eq!(layer["rect"], json!([11.0, 15.0, 128.0, 32.0]));
        assert_eq!(layer["uv"], json!([0.25, 0.25, 0.75, 0.50]));
        assert_eq!(layer["opacity"], 128);
        l.compose(&mut s)?;
        s.transition = 40;
        let (bytes, n) = l.present(&s, n)?;
        assert_eq!(n, 0);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["layers"][0], json!({"op":"remove","id":2}));
        assert_eq!(v["layers"][1]["op"], "transition");
        Ok(())
    }

    #[test]
    fn child_indices_order_the_gra_copies_and_survive_reconfiguration() -> Result<()> {
        let mut s = Scene::new([640, 480]);
        let mut l = Layers::default();
        s.picture(2, "A".into(), "CG/A.bmp".into(), [64, 64])?;
        s.picture(3, "B".into(), "CG/B.bmp".into(), [64, 64])?;
        s.reserve(8, [64, 64])?;
        run(&mut s, &mut l, 17, "5 3 3 32 0 64 64 0 0 ignored")?;
        run(&mut s, &mut l, 17, r"5 0 2 0 0 \ \ 0 0")?;
        run(
            &mut s,
            &mut l,
            19,
            "5 2 8 0 0 128 128 0 0 64 64 255 0 0 0 1 2 0",
        )?;
        l.compose(&mut s)?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 2);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["layers"][0]["layer"]["paint"]["asset"], "CG/A.bmp");
        assert_eq!(v["layers"][1]["layer"]["rect"], json!([64., 0., 64., 128.]));
        assert_eq!(v["layers"][1]["layer"]["uv"], json!([0., 0., 0.5, 1.]));
        run(&mut s, &mut l, 16, "5 3")?;
        run(
            &mut s,
            &mut l,
            29,
            "5 1 8 0 0 64 64 0 0 64 64 255 90 32 32 1 1",
        )?;
        assert_eq!(l.active[&5].children.len(), 1);
        assert_eq!(l.active[&5].movie, 2);
        assert_eq!(l.active[&5].flag, 1);
        run(&mut s, &mut l, 15, "5 0 1")?;
        assert_eq!(l.present(&s, 2)?.1, 0);
        run(&mut s, &mut l, 134, "")?;
        assert!(l.active.is_empty() && l.staged.is_empty());
        Ok(())
    }

    #[test]
    fn message_pictures_and_text_planes_validate_on_restore() -> Result<()> {
        let mut s = Scene::new([640, 480]);
        let mut l = Layers::default();
        run(&mut s, &mut l, 110, "0 panel")?;
        s.text_items.insert(3, Default::default());
        run(&mut s, &mut l, 157, "3 0 0 512 32")?;
        assert!(s.text_items.contains_key(&3));
        run(&mut s, &mut l, 157, "-1 2 3 40 30")?;
        let mut restored: Layers = serde_json::from_slice(&serde_json::to_vec(&l)?)?;
        restored.validate()?;
        assert_eq!(restored.pictures[&0], "panel");
        assert_eq!(restored.cleared[&-1], [2, 3, 40, 30]);
        assert!(run(&mut s, &mut l, 157, "-2 0 0 0 0").is_err());
        assert!(run(&mut s, &mut l, 110, "8 panel").is_err());
        assert!(run(&mut s, &mut l, 17, "1 100 3 0 0 20 20 0 0").is_err());
        restored.active.insert(100, Default::default());
        assert!(restored.validate().is_err());
        Ok(())
    }

    #[test]
    fn text_gra_copy_keeps_layout_after_partial_clear() -> Result<()> {
        let mut s = Scene::new([640, 480]);
        let mut l = Layers::default();
        s.fonts.insert(4, [22, 0, 0, 0, 0, 0, 0, 0]);
        run(
            &mut s,
            &mut l,
            156,
            "3 0 2 0 0 640 480 0 0 640 480 192 0 0 0",
        )?;
        run(
            &mut s,
            &mut l,
            155,
            "3 40 40 240 70 255 192 77 1 2 3 4 sample 0",
        )?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 1);
        let v: Value = serde_json::from_slice(&bytes)?;
        let row = &v["layers"][0]["layer"];
        assert_eq!(row["paint"]["text"], "sample");
        assert_eq!(row["paint"]["size"], 22);
        assert_eq!(row["paint"]["color"], json!([255, 192, 77, 255]));
        assert_eq!(row["opacity"], 192);
        run(&mut s, &mut l, 157, "3 80 0 100 480")?;
        let (bytes, n) = l.present(&s, n)?;
        assert_eq!(n, 2);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["layers"][0]["layer"]["clip"], json!([40., 40., 40., 30.]));
        assert_eq!(
            v["layers"][1]["layer"]["clip"],
            json!([100., 40., 140., 30.])
        );
        assert_eq!(v["layers"][1]["layer"]["rect"], json!([40., 40., 200, 30]));
        run(&mut s, &mut l, 158, "3")?;
        assert_eq!(l.present(&s, 2)?.1, 0);
        assert!(run(&mut s, &mut l, 155, "3 40 40 240 70 1 1 1 0 0 0 4 test 1").is_err());
        s.validate([640, 480])?;
        Ok(())
    }

    #[test]
    fn text_draws_on_direct_and_registered_surfaces() -> Result<()> {
        let mut s = Scene::new([320, 200]);
        let mut l = Layers::default();
        run(&mut s, &mut l, 114, "0 1 0 0 200 100 50 1 2 3 0 sample")?;
        run(&mut s, &mut l, 159, "4 0 0 40 20 1 2 3 4 5 6 3 label 0")?;
        assert!(s.copy(true, [0, 50, 50, 40, 20, 4, 0, 0, 255])?);
        run(
            &mut s,
            &mut l,
            156,
            "3 0 6 0 0 320 200 0 0 320 200 255 0 0 0",
        )?;
        run(
            &mut s,
            &mut l,
            152,
            "3 60 10 110 30 60 10 110 30 9 8 7 6 5 4 2 0 caption",
        )?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 3);
        let v: Value = serde_json::from_slice(&bytes)?;
        for (i, expected) in ["sample", "label", "caption"].into_iter().enumerate() {
            assert_eq!(v["layers"][i]["layer"]["paint"]["text"], expected);
        }
        l.validate()?;
        s.validate([320, 200])?;
        Ok(())
    }

    #[test]
    fn masked_composite_replaces_only_the_previous_selection() -> Result<()> {
        let mut s = Scene::new([128, 64]);
        let l = Layers::default();
        s.picture(0, "base".into(), "CG/base.bmp".into(), [128, 64])?;
        s.picture(1, "a".into(), "CG/a.bmp".into(), [64, 64])?;
        s.picture(2, "b".into(), "CG/b.bmp".into(), [64, 64])?;
        s.copy(false, [3, 0, 0, 64, 64, 1, 0, 0, 0])?;
        s.copy(false, [3, 64, 0, 64, 64, 2, 0, 0, 0])?;
        let copy = [0, 0, 0, 128, 64, 3, 0, 0, 255];
        for step in 1..300 {
            assert!(s.copy_masked(copy, format!("__image_resource/{step}-2"))?);
        }
        assert!(!s.copy_masked(
            [0, 160, 0, 128, 64, 3, 0, 0, 255],
            "__image_resource/300-2".into()
        )?);
        assert!(!s.uses_mask("__image_resource/298-2"));
        assert!(s.uses_mask("__image_resource/299-2"));
        assert!(!s.uses_mask("__image_resource/300-2"));
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 3);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert!(v["layers"][0]["layer"].get("mask").is_none());
        for i in 1..=2 {
            assert_eq!(
                v["layers"][i]["layer"]["filter"]["mask"],
                json!({"asset":"__image_resource/299-2","channel":"red"})
            );
        }
        assert!(s.validate([128, 64]).is_err());
        s.clear(0);
        s.validate([128, 64])?;
        Ok(())
    }

    fn effect(l: &mut Layers, id: u16, args: &str) -> Result<()> {
        let a = args
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>();
        l.effects(id, &a, &Registers::default(), 100)
    }

    #[test]
    fn effect_banks_and_clock_control_shared_filters() -> Result<()> {
        let mut s = Scene::new([100, 80]);
        let mut l = Layers::default();
        s.picture(7, "A".into(), "CG/a.bmp".into(), [100, 80])?;
        run(
            &mut s,
            &mut l,
            19,
            "4 1 7 0 0 100 80 0 0 100 80 255 0 0 0 1",
        )?;
        effect(&mut l, 13, "4 0 1 0 0 0 40 80 0")?;
        effect(&mut l, 13, "-2 3 1 1 0 0 32 20 2")?;
        effect(&mut l, 13, "4 1 1 2 0 0 0 0 4")?;
        effect(&mut l, 13, "-1 2 1 3 25 10 16 0 0")?;
        assert!(l.animated());
        assert!(!l.tick(116));
        assert!(l.tick(117));
        assert!(!l.tick(117));
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 5);
        let v: Value = serde_json::from_slice(&bytes)?;
        let ops = v["layers"].as_array().unwrap();
        for op in &ops[..2] {
            assert_eq!(op["layer"]["filter"]["distortion"]["kind"], "nine_tap");
            assert_eq!(op["layer"]["clip"], json!([0, 0, 32, 20]));
        }
        assert_eq!(ops[2]["layer"]["filter"]["distortion"]["kind"], "mosaic");
        assert_eq!(ops[3]["layer"]["filter"]["invert"], 1.);
        assert_eq!(ops[3]["layer"]["rect"], json!([0., 0., 40., 80.]));
        let wave = &ops[4]["layer"]["filter"]["distortion"];
        assert_eq!(wave["kind"], "wave");
        assert!((wave["phase"].as_f64().unwrap() - 0.025).abs() < 1e-6);
        effect(&mut l, 13, "-1 2 0 0 0 0 0 0 0")?;
        assert!(!l.animated());
        assert!(effect(&mut l, 13, "-1 10 1 0 0 0 0 0 0").is_err());
        l.validate()?;
        Ok(())
    }

    #[test]
    fn speaker_selection_and_op10_use_elapsed_voice_time() -> Result<()> {
        let mut s = Scene::new([100, 80]);
        let mut l = Layers::default();
        s.picture(3, "mouth".into(), "CG/mouth.bmp".into(), [40, 8])?;
        run(
            &mut s,
            &mut l,
            19,
            "2 1 7 10 15 100 80 0 0 100 80 255 0 0 0 1",
        )?;
        effect(&mut l, 10, "0 1 2 3 5 10 8 4 0 0 3")?;
        assert!(effect(&mut l, 10, "30 1 2 3 5 10 8 4 0 0 3").is_err());
        l.voice(100, [Some(1), None, None, None, None], "abcdefgh");
        assert!(!l.animated());
        l.voice(100, [Some(0), None, None, None, None], "abcdefgh");
        l.voice_duration(800);
        assert!(l.animated());
        assert!(!l.tick(129));
        assert!(l.tick(430));
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 1);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["layers"][0]["layer"]["rect"], json!([13., 20., 10., 8.]));
        assert_eq!(v["layers"][0]["layer"]["uv"], json!([0.25, 0., 0.5, 1.]));
        assert!(l.tick(900));
        assert!(!l.animated());
        assert_eq!(l.present(&s, n)?.1, 0);
        Ok(())
    }

    #[test]
    fn transient_gra_source_replaces_its_previous_draw() -> Result<()> {
        let mut s = Scene::new([100, 80]);
        s.picture(0, "base".into(), "CG/base.bmp".into(), [100, 80])?;
        for i in 0..300 {
            assert!(s.copy_processed(
                0,
                [20, 10, 10, 30],
                format!("__image_resource/{i}-1"),
                [100, 80]
            )?);
        }
        assert!(!s.uses_mask("__image_resource/298-1"));
        assert!(s.uses_mask("__image_resource/299-1"));
        assert!(s.validate([100, 80]).is_err());
        assert_eq!(s.screen_ops().len(), 2);
        Ok(())
    }

    #[test]
    fn movie_gra_is_drawn_last_and_all_surface_references_drop_on_close() -> Result<()> {
        let mut s = Scene::new([100, 80]);
        let mut l = Layers::default();
        s.picture(1, "movie".into(), "__surface/123".into(), [100, 80])?;
        s.picture(2, "base".into(), "CG/base.bmp".into(), [100, 80])?;
        run(
            &mut s,
            &mut l,
            19,
            "1 3 1 0 0 100 80 0 0 100 80 255 0 0 0 1",
        )?;
        run(
            &mut s,
            &mut l,
            19,
            "2 1 2 0 0 100 80 0 0 100 80 255 0 0 0 1",
        )?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 2);
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["layers"][1]["layer"]["paint"]["asset"], "__surface/123");
        s.copy(false, [3, 0, 0, 100, 80, 1, 0, 0, 0])?;
        s.drop_image("__surface/123");
        assert!(s.info(1).is_none());
        assert!(!s.uses_mask("__surface/123"));
        assert_eq!(l.present(&s, n)?.1, 1);
        Ok(())
    }

    #[test]
    fn overlapping_source_filters_keep_order_inside_snapshot() -> Result<()> {
        let mut s = Scene::new([128, 128]);
        let mut l = Layers::default();
        s.picture(1, "A".into(), "CG/a.bmp".into(), [128, 128])?;
        run(
            &mut s,
            &mut l,
            19,
            "2 1 1 10 20 64 64 0 0 128 128 100 0 0 0 1",
        )?;
        effect(&mut l, 13, "2 0 1 1 0 0 128 128 2")?;
        effect(&mut l, 13, "2 1 1 2 0 0 0 0 4")?;
        let (bytes, n) = l.present(&s, 0)?;
        assert_eq!(n, 1);
        let v: Value = serde_json::from_slice(&bytes)?;
        let layer = &v["layers"][0]["layer"];
        assert_eq!(layer["opacity"], 100);
        assert_eq!(layer["filter"]["distortion"]["kind"], "mosaic");
        let pass = &layer["paint"]["layers"][0];
        assert_eq!(pass["filter"]["distortion"]["kind"], "nine_tap");
        assert_eq!(
            pass["paint"]["layers"][0]["filter"]["distortion"]["kind"],
            "nine_tap"
        );
        assert_eq!(pass["paint"]["layers"][0]["paint"]["asset"], "CG/a.bmp");
        Ok(())
    }

    #[test]
    fn scaled_background_keeps_uv_after_another_gra_copy() -> Result<()> {
        let mut s = Scene::new([640, 480]);
        s.picture(2, "a".into(), "CG/a.bmp".into(), [256, 128])?;
        s.background = Some([2, 10, 20, 256, 128, 64, 32, 128, 64, 90, 128, 64, 200, 1]);
        s.background_to_screen()?;
        let a = s.screen_ops();
        let l = &a[0]["layer"];
        assert_eq!(l["uv"], json!([0.25, 0.25, 0.75, 0.75]));
        assert_eq!(l["opacity"], 200);
        assert_eq!(l["transform"]["pivot_x"], 128);
        s.copy(false, [1, 0, 0, 128, 64, 0, 74, 52, 0])?;
        s.clear(0);
        s.copy(false, [0, 0, 0, 128, 64, 1, 0, 0, 0])?;
        let a = s.screen_ops();
        assert_eq!(a[0]["layer"]["uv"], json!([0.375, 0.375, 0.625, 0.625]));
        s.validate([640, 480])?;
        Ok(())
    }
}
