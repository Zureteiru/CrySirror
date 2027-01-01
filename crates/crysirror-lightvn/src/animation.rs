// SPDX-License-Identifier: MPL-2.0
//! Light.vn animation, animationEx and animationSheet declarations. Each
//! picture has a separate playback cursor. Layer paint changes preserve the
//! object's transform, motion tracks, opacity and parent.
use super::*;
use crysirror_scene::animation::{FrameSequenceClock, sample_integer_line};
use serde_json::Value as Json;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Animations {
    names: BTreeMap<String, u32>,
    clips: BTreeMap<u32, Arc<Clip>>,
    players: BTreeMap<u32, Cursor>,
    // Replayable intent only. A clone or restore reacquires its own leases.
    preload: BTreeMap<String, bool>,
    #[serde(skip)]
    cache: Cache,
}
#[derive(Default)]
struct Cache {
    held: std::collections::BTreeSet<String>,
    loading: Option<Task<(String, Arc<[u8]>)>>,
}
impl Clone for Cache {
    fn clone(&self) -> Self {
        Self::default()
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Clip {
    frames: Frames,
    ping_pong: bool,
    cycles: Option<u32>,
    smooth: bool,
}
#[derive(Clone, Serialize, Deserialize)]
enum Frames {
    Files(Vec<(String, String)>),
    Numbered {
        template: String,
        indices: Vec<u32>,
        delay: String,
        step: u32,
    },
    Sheet {
        file: String,
        size: [u32; 2],
        start: [u32; 2],
        vertical: bool,
        count: u32,
        delay: String,
    },
}
#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    clip: u32,
    clock: FrameSequenceClock,
    cycles: Option<u32>,
    last: u64,
    elapsed: u64,
    duration: u64,
    paused: bool,
    pause_on: Option<u32>,
    size: [u32; 2],
    // The scene persists the last published paint along with the VM.
    visible: (u32, u8),
}

fn option<'a>(dict: Option<&'a Dictionary>, s: &'a str) -> &'a str {
    dict.and_then(|d| d.option(s)).unwrap_or(match s {
        "横" | "hor" => "horizontal",
        "縦" | "竖" | "ver" => "vertical",
        "永久" => "forever",
        "非同期" | "异步" => "async",
        "全画面領域" | "全屏区域" => "allScreenSpaces",
        "同階層画面領域" | "同层级屏幕区域" => "sameLevelScreenSpaces",
        other => other,
    })
}

fn filename(file: &str) -> Result<()> {
    ensure!(
        !file.is_empty() && file.len() <= 1024,
        "invalid animation image name"
    );
    path("Images", file)?;
    Ok(())
}
fn duration(expr: &str) -> Result<()> {
    ensure!(
        !expr.trim().is_empty() && expr.len() <= 1024,
        "animation frame duration expression"
    );
    if let Ok(n) = expr.parse::<i64>() {
        ensure!((1..=86_400_000).contains(&n), "animation frame duration");
    }
    Ok(())
}
impl Clip {
    fn count(&self) -> u32 {
        match &self.frames {
            Frames::Files(entries) => entries.len() as u32,
            Frames::Numbered { indices, .. } => indices.len() as u32,
            Frames::Sheet { count, .. } => *count,
        }
    }
    fn length(&self) -> u32 {
        let n = self.count();
        if self.ping_pong && n > 1 {
            2 * (n - 1)
        } else {
            n
        }
    }
    fn index(&self, pos: u32) -> u32 {
        if pos < self.count() {
            pos
        } else {
            self.length() - pos
        }
    }
    fn check(&self) -> Result<()> {
        ensure!(
            (1..=4096).contains(&self.count()) && self.length() <= 4096 && self.cycles != Some(0),
            "animation length or repeat count"
        );
        match &self.frames {
            Frames::Files(entries) => {
                for (file, time) in entries {
                    filename(file)?;
                    duration(time)?;
                }
            }
            Frames::Numbered {
                template,
                indices,
                delay,
                step,
            } => {
                ensure!(*step > 0, "animation increment");
                filename(&sound::numbered(
                    template,
                    *indices.iter().max().context("animation range")?,
                )?)?;
                duration(delay)?;
            }
            Frames::Sheet {
                file,
                size,
                start,
                count,
                vertical,
                delay,
            } => {
                filename(file)?;
                duration(delay)?;
                for axis in 0..2 {
                    let len = if axis == usize::from(*vertical) {
                        *count
                    } else {
                        1
                    };
                    ensure!(
                        (1..=65536).contains(&size[axis])
                            && u64::from(start[axis]) + u64::from(len) <= 65536,
                        "animation sheet range"
                    );
                }
            }
        }
        Ok(())
    }
    fn fixed_cycle(&self) -> Option<u64> {
        let total = match &self.frames {
            Frames::Files(entries) => (0..self.length()).try_fold(0u64, |sum, i| {
                let dt = entries[self.index(i) as usize].1.parse().ok()?;
                sum.checked_add(dt)
            })?,
            Frames::Numbered { delay, step, .. } => delay
                .parse::<u64>()
                .ok()?
                .checked_mul(u64::from(*step))?
                .checked_mul(u64::from(self.length()))?,
            Frames::Sheet { delay, .. } => delay
                .parse::<u64>()
                .ok()?
                .checked_mul(u64::from(self.length()))?,
        };
        (total > 0).then_some(total)
    }
    fn file(&self, index: u32) -> Result<String> {
        Ok(match &self.frames {
            Frames::Files(entries) => entries[index as usize].0.clone(),
            Frames::Numbered {
                template, indices, ..
            } => sound::numbered(template, indices[index as usize])?,
            Frames::Sheet { file, .. } => file.clone(),
        })
    }
    fn time(&self, index: u32, player: &mut Player, h: &mut dyn HostServices) -> Result<u64> {
        let (expr, step) = match &self.frames {
            Frames::Files(entries) => (&entries[index as usize].1, 1),
            Frames::Numbered { delay, step, .. } => (delay, *step),
            Frames::Sheet { delay, .. } => (delay, 1),
        };
        let n = match expr.parse::<u32>() {
            Ok(ms) => ms,
            Err(_) => u32::try_from(player.s.evaluate(
                h,
                player.id,
                player.dict.as_deref(),
                expr,
            )?)?,
        };
        let ms = u64::from(n) * u64::from(step);
        ensure!(
            (1..=86_400_000).contains(&ms),
            "invalid animation duration {ms}"
        );
        Ok(ms)
    }
    fn frame(
        &self,
        index: u32,
        p: &Player,
        h: &mut dyn HostServices,
    ) -> Result<(Json, [u32; 2], Option<[f32; 4]>)> {
        let (paint, source) = p.s.image(h, p.id, &self.file(index)?)?;
        ensure!(
            source.iter().all(|n| (1..=65536).contains(n)),
            "invalid animation image size"
        );
        if let Frames::Sheet {
            size,
            start,
            count,
            vertical,
            ..
        } = &self.frames
        {
            ensure!(
                paint["kind"] == "image",
                "animation sheet requires an image"
            );
            let mut uv = [0.; 4];
            for i in 0..2 {
                let along = i == usize::from(*vertical);
                let end = start[i] + if along { *count } else { 1 };
                ensure!(end <= source[i] / size[i], "animation sheet outside source");
                let origin = (start[i] + if along { index } else { 0 }) * size[i];
                uv[i] = origin as f32 / source[i] as f32;
                uv[i + 2] = (origin + size[i]) as f32 / source[i] as f32;
            }
            return Ok((paint, *size, Some(uv)));
        }
        Ok((paint, source, None))
    }
    fn paint(
        &self,
        p: &Player,
        h: &mut dyn HostServices,
        cursor: &Cursor,
    ) -> Result<(Json, [u32; 2])> {
        let (index, alpha) = cursor.sample(self);
        let (paint, size, uv) = self.frame(index, p, h)?;
        if uv.is_none() && alpha == 0 {
            return Ok((paint, size));
        }
        let [w, height] = size;
        let mut layers =
            vec![json!({"id":1,"order":[0,1],"rect":[0,0,w,height],"paint":paint,"uv":uv})];
        if alpha > 0 {
            let (paint, _, uv) = self.frame(cursor.next(self), p, h)?;
            layers.push(json!({"id":2,"parent":1,"order":[0,2],"rect":[0,0,w,height],"paint":paint,"uv":uv,"opacity":alpha}));
        }
        Ok((json!({"kind":"snapshot","size":size,"layers":layers}), size))
    }
}

impl Cursor {
    fn new(clip: u32, def: &Clip, index: u32, now: u64) -> Result<Self> {
        ensure!(
            index < def.count(),
            "animation frame {index} outside sequence"
        );
        // Native frame times may be expressions. The playlist clock counts
        // admitted frame boundaries, including the reverse part of a cycle.
        let mut clock = FrameSequenceClock::new(def.length(), 1, true, false)?;
        clock.advance(0)?;
        clock.index = index;
        Ok(Self {
            clip,
            clock,
            cycles: def.cycles,
            last: now,
            elapsed: 0,
            duration: 1,
            paused: false,
            pause_on: None,
            size: [0; 2],
            visible: (index, 0),
        })
    }
    fn playing(&self) -> bool {
        !self.paused && !self.clock.complete
    }
    fn next(&self, clip: &Clip) -> u32 {
        if self.clock.index + 1 == self.clock.frames && self.cycles == Some(1) && !clip.ping_pong {
            return self.clock.index;
        }
        clip.index((self.clock.index + 1) % self.clock.frames)
    }
    fn sample(&self, clip: &Clip) -> (u32, u8) {
        let index = clip.index(self.clock.index);
        let mix = if clip.smooth && !self.clock.complete && self.next(clip) != index {
            sample_integer_line(self.elapsed as i64, 0, 0, self.duration as i64, 255) as u8
        } else {
            0
        };
        (index, mix)
    }
    fn tick(&mut self, def: &Clip, p: &mut Player, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        let mut ms = now.saturating_sub(self.last);
        self.last = now;
        if !self.playing() {
            return Ok(());
        }
        // Skip whole constant-time cycles after a suspension. Expressions
        // and armed pause points must visit every admitted boundary.
        if ms >= 8192
            && self.pause_on.is_none()
            && let Some(period) = def.fixed_cycle()
        {
            let mut skip = ms / period;
            if let Some(left) = &mut self.cycles {
                skip = skip.min(u64::from(*left - 1));
                *left -= skip as u32;
            }
            ms -= skip * period;
        }
        let mut budget = 8192;
        while ms >= self.duration - self.elapsed {
            ensure!(budget > 0, "animation frame advance budget");
            budget -= 1;
            ms -= self.duration - self.elapsed;
            self.elapsed = 0;
            if self.clock.index + 1 == self.clock.frames
                && let Some(count) = &mut self.cycles
            {
                if *count == 1 {
                    if def.ping_pong {
                        self.clock.index = 0;
                    }
                    self.clock.stop();
                    return Ok(());
                }
                *count -= 1;
            }
            self.clock.advance(1)?;
            let index = def.index(self.clock.index);
            self.duration = def.time(index, p, h)?;
            if self.pause_on == Some(index) {
                self.paused = true;
                self.pause_on = None;
                return Ok(());
            }
        }
        self.elapsed += ms;
        Ok(())
    }
}

impl Animations {
    pub(super) fn registered(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
    pub(super) fn valid(&self, particles: &particles::Particles) -> bool {
        self.preload.len() <= 4096
            && self.preload.keys().all(|s| filename(s).is_ok())
            && self.names.len() <= 256
            && self.clips.len() <= 1280
            && self.players.len() <= 1024
            && self.clips.values().all(|clip| clip.check().is_ok())
            && self.names.iter().all(|(name, k)| {
                !name.is_empty() && name.len() <= 256 && self.clips.contains_key(k)
            })
            && self.players.iter().all(|(id, p)| {
                ((10..1034).contains(id)
                    || (4000..4512).contains(id)
                    || *id == 6000
                    || particles.owns_animation(*id))
                    && self.clips.get(&p.clip).is_some_and(|clip| {
                        p.clock.validate().is_ok()
                            && p.clock.frames == clip.length()
                            && p.clock.interval_ms == 1
                            && p.clock.looping
                            && (1..=86_400_000).contains(&p.duration)
                            && p.elapsed < p.duration
                            && p.cycles != Some(0)
                            && p.pause_on.is_none_or(|index| index < clip.count())
                            && p.visible.0 < clip.count()
                    })
            })
    }
    /// Host-wide asset eviction drops the backing leases. Keep the native
    /// lifetime request and reacquire only resources marked permanent.
    pub(super) fn refresh_cache(&mut self) {
        self.cache.held.clear();
    }
    // Saved elapsed time is relative to the current frame. Only the host
    // timestamp needs a new origin after loading a portable slot.
    pub(super) fn rebase(&mut self, now: u64) {
        for player in self.players.values_mut() {
            player.last = now;
        }
    }
    pub(super) fn active(&self) -> bool {
        self.preload.len() != self.cache.held.len() || self.players.values().any(Cursor::playing)
    }
    pub(super) fn finishing(&self, id: u32) -> bool {
        self.players
            .get(&id)
            .is_some_and(|p| p.playing() && self.clips[&p.clip].cycles.is_some())
    }
    pub(super) fn is_playing(&self, id: u32) -> bool {
        self.players.get(&id).is_some_and(Cursor::playing)
    }
    pub(super) fn remove(&mut self, id: u32) {
        if let Some(cursor) = self.players.remove(&id) {
            self.forget(cursor.clip)
        }
    }
    fn forget(&mut self, k: u32) {
        if !self.names.values().any(|v| *v == k) && !self.players.values().any(|v| v.clip == k) {
            self.clips.remove(&k);
        }
    }
    fn register(&mut self, name: &str, clip: Clip) -> Result<()> {
        clip.check()?;
        ensure!(
            !name.is_empty()
                && name.len() <= 256
                && (self.names.contains_key(name) || self.names.len() < 256),
            "animation name limit"
        );
        let key = (0..1281)
            .find(|k| !self.clips.contains_key(k))
            .context("animation definition limit")?;
        if let Some(old) = self.names.insert(name.to_owned(), key) {
            self.forget(old);
        }
        self.clips.insert(key, Arc::new(clip));
        Ok(())
    }
}

fn parse(dict: Option<&Dictionary>, op: &str, args: &[&str]) -> Result<(Clip, bool, bool)> {
    let (mode, mut tail) = args.split_first().context("missing animation mode")?;
    ensure!(
        matches!(*mode, "0" | "1" | "2"),
        "invalid animation loop type"
    );
    let mut cycles = None;
    if let Some(n) = tail
        .first()
        .and_then(|s| s.strip_prefix('x'))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        let count = n.parse()?;
        ensure!(count > 0, "animation repeat count must be positive");
        cycles = Some(count);
        tail = &tail[1..];
    }
    let mut forever = false;
    let mut background = false;
    while let Some(last) = tail.last() {
        match option(dict, last) {
            "forever" => forever = true,
            "async" => background = true,
            _ => break,
        }
        tail = &tail[..tail.len() - 1];
    }
    let mut smooth = true;
    let extra = match op {
        "animation" => tail.len() % 2 == 1,
        "animationEx" => tail.len() == 8,
        "animationSheet" => tail.len() == 9,
        _ => bail!("unknown animation declaration {op}"),
    };
    if extra {
        smooth = match tail.last() {
            Some(&"0") => false,
            Some(&"1") => true,
            _ => bail!("invalid animation transition"),
        };
        tail = &tail[..tail.len() - 1];
    }
    let frames = match (op, tail) {
        ("animation", items) => Frames::Files(
            items
                .chunks_exact(2)
                .map(|pair| (pair[0].into(), pair[1].into()))
                .collect(),
        ),
        ("animationEx", [template, min, max, start, end, timing @ ..]) => {
            // The wrapped-range example in Commands.xml omits the step.
            let (stride, delay) = match timing {
                [delay] => ("1", *delay),
                [stride, delay] => (*stride, *delay),
                _ => bail!("invalid animationEx timing"),
            };
            let (min, max, start, end, step) = (
                min.parse::<u32>()?,
                max.parse::<u32>()?,
                start.parse::<u32>()?,
                end.parse::<u32>()?,
                stride.parse::<u32>()?,
            );
            ensure!(
                (min..=max).contains(&start) && (min..=max).contains(&end) && step != 0,
                "invalid animationEx range"
            );
            let range = u64::from(max - min) + 1;
            let distance = (u64::from(end) + range - u64::from(start)) % range;
            let n = distance / u64::from(step) + 1;
            ensure!(n <= 4096, "animationEx frame count");
            let indices = (0..n)
                .map(|i| min + ((u64::from(start - min) + i * u64::from(step)) % range) as u32)
                .collect();
            Frames::Numbered {
                template: template.to_string(),
                indices,
                delay: delay.to_string(),
                step,
            }
        }
        ("animationSheet", [file, w, height, x, y, dir, n, delay]) => {
            let vertical = match option(dict, dir) {
                "vertical" => true,
                "horizontal" => false,
                _ => bail!("invalid sheet direction"),
            };
            Frames::Sheet {
                file: file.to_string(),
                size: [w.parse()?, height.parse()?],
                start: [x.parse()?, y.parse()?],
                vertical,
                count: n.parse()?,
                delay: delay.to_string(),
            }
        }
        _ => bail!("invalid {op} arguments"),
    };
    let clip = Clip {
        frames,
        ping_pong: *mode == "2",
        cycles: if *mode == "0" { Some(1) } else { cycles },
        smooth,
    };
    clip.check()?;
    Ok((clip, forever, background))
}

impl Player {
    pub(super) fn animated_image(
        &mut self,
        h: &mut dyn HostServices,
        id: u32,
        file: &str,
    ) -> Result<Option<(Json, [u32; 2])>> {
        let Some(k) = self.s.animations.names.get(file).copied() else {
            self.s.animations.remove(id);
            return Ok(None);
        };
        let def = self.s.animations.clips[&k].clone();
        let mut cursor = Cursor::new(k, &def, 0, h.now_ms())?;
        cursor.duration = def.time(0, self, h)?;
        let (paint, size) = def.paint(self, h, &cursor)?;
        cursor.size = size;
        self.s.animations.remove(id);
        self.s.animations.players.insert(id, cursor);
        Ok(Some((paint, size)))
    }
    fn update_animation(
        &mut self,
        h: &mut dyn HostServices,
        id: u32,
        mut cursor: Cursor,
        def: &Clip,
        ops: &mut Vec<Json>,
    ) -> Result<()> {
        let visible = cursor.sample(def);
        if visible != cursor.visible {
            let (paint, size) = def.paint(self, h, &cursor)?;
            self.s.flow.frame(id, &paint, size);
            ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
            if size != cursor.size {
                let [x, y, ..] = objects::read(h, self.id, id)?.rect;
                ops.push(json!({"op":"set_rect","id":id,"rect":[x,y,size[0],size[1]]}));
                cursor.size = size;
            }
            cursor.visible = visible;
        }
        self.s.animations.players.insert(id, cursor);
        Ok(())
    }

    fn poll_animation_cache(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let bank = &mut self.s.animations;
        if let Some(job) = &mut bank.cache.loading {
            if let Some((file, bytes)) = job.poll_owner()? {
                let asset = VfsPath::new(Mount::Asset, &path("Images", &file)?)?;
                h.storage(self.id)?.retain_asset_bytes(
                    &asset,
                    bytes,
                    self.s.display.cache_limit.unwrap_or(64 << 20).min(64 << 20) as u64,
                )?;
                bank.cache.held.insert(file);
                bank.cache.loading = None;
            }
            return Ok(());
        }
        if bank.cache.held.len() == bank.preload.len() {
            return Ok(());
        }
        let Some((file, &hold)) = bank
            .preload
            .iter()
            .find(|(s, _)| !bank.cache.held.contains(*s))
        else {
            return Ok(());
        };
        let file = file.clone();
        let asset = path("Images", &file)?;
        if hold {
            let fs = h.storage(self.id)?;
            bank.cache.loading = Some(self.pool.spawn(move |cancel| {
                cancel.check()?;
                let reader = fs.open_asset(&VfsPath::new(Mount::Asset, &asset)?)?;
                let bytes =
                    crysirror_resource::io::read_all_checked(reader.as_ref(), 32 << 20, &|| {
                        cancel.check()
                    })?;
                cancel.check()?;
                Ok((file, bytes.into()))
            })?);
        } else {
            let images = h.image_metadata(self.id)?;
            if images.prepare_metadata(&asset)? {
                images.size(&asset)?;
                bank.preload.remove(&file);
            }
        }
        Ok(())
    }
    pub(super) fn poll_animations(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.poll_animation_cache(h)?;
        let ids: Vec<u32> = self
            .s
            .animations
            .players
            .iter()
            .filter_map(|(&id, c)| c.playing().then_some(id))
            .collect();
        let mut ops = Vec::new();
        for id in ids {
            let mut cursor = self.s.animations.players[&id].clone();
            let def = self.s.animations.clips[&cursor.clip].clone();
            cursor.tick(&def, self, h)?;
            self.update_animation(h, id, cursor, &def, &mut ops)?;
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        Ok(())
    }

    pub(super) fn animation_control(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        let dict = self.dict.as_deref();
        if !matches!(op, "animationPlay" | "animationPause") {
            let (name, rest) = args.split_first().context("missing animation name")?;
            let resolved;
            let values;
            let rest = if op == "animationEx"
                && rest.len() >= 6
                && rest[2..6].iter().any(|s| s.starts_with('('))
            {
                resolved = rest
                    .iter()
                    .enumerate()
                    .map(|(i, v)| -> Result<String> {
                        if (2..=5).contains(&i) && v.starts_with('(') {
                            Ok(self.s.evaluate(h, self.id, dict, v)?.to_string())
                        } else {
                            Ok(v.to_string())
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                values = resolved.iter().map(String::as_str).collect::<Vec<_>>();
                &values
            } else {
                rest
            };
            let (def, forever, background) = parse(dict, op, rest)?;
            if forever || background {
                let n = if matches!(def.frames, Frames::Sheet { .. }) {
                    1
                } else {
                    def.count()
                };
                for i in 0..n {
                    let file = def.file(i)?;
                    if !self.s.textures.contains_key(&file) {
                        *self.s.animations.preload.entry(file).or_default() |= forever;
                    }
                    ensure!(
                        self.s.animations.preload.len() <= 4096,
                        "animation cache request limit"
                    );
                }
                self.poll_animation_cache(h)?;
            }
            self.s.animations.register(name, def)?;
            return Ok(());
        }
        let mut names = args;
        if names
            .last()
            .is_some_and(|s| matches!(option(dict, s), "allScreenSpaces" | "sameLevelScreenSpaces"))
        {
            names = &names[..names.len() - 1];
        }
        let mut index = None;
        if names.len() > 1
            && !names[names.len() - 2].ends_with(',')
            && let Ok(n) = names[names.len() - 1].parse::<u32>()
        {
            index = Some(n);
            names = &names[..names.len() - 1];
        }
        let ids = names
            .iter()
            .flat_map(|s| s.split(','))
            .filter(|s| !s.is_empty())
            .map(|name| {
                self.s
                    .pictures
                    .get(name)
                    .map(|o| o.id)
                    .with_context(|| format!("missing animation object {name}"))
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(!ids.is_empty(), "missing animation target");
        let mut ops = Vec::new();
        for id in ids {
            let mut cursor = self
                .s
                .animations
                .players
                .get(&id)
                .context("target picture has no animation")?
                .clone();
            let def = self.s.animations.clips[&cursor.clip].clone();
            ensure!(
                index.is_none_or(|i| i < def.count()),
                "animation frame out of bounds"
            );
            cursor.tick(&def, self, h)?;
            if op == "animationPlay" {
                if index.is_some() || cursor.clock.complete {
                    let start = index.unwrap_or(0);
                    let mut new = Cursor::new(cursor.clip, &def, start, h.now_ms())?;
                    new.duration = def.time(start, self, h)?;
                    new.visible = cursor.visible;
                    new.size = cursor.size;
                    cursor = new;
                }
                cursor.paused = false;
                cursor.pause_on = None;
            } else if index.is_none_or(|i| i == def.index(cursor.clock.index)) {
                cursor.paused = true;
                cursor.pause_on = None;
            } else {
                cursor.pause_on = index;
            }
            self.update_animation(h, id, cursor, &def, &mut ops)?;
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Result as Io,
        service::{AssetReader, ClientStorage, FileSystem, MemoryAssetReader},
        state::Command,
    };
    use crysirror_scene::layer::{LayerCommand, LayerSystem};
    #[derive(Default)]
    struct Files(std::sync::Mutex<Vec<String>>);
    impl ClientStorage for Files {
        fn read(&self, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
        fn remove(&self, _: &VfsPath) -> Io<()> {
            unreachable!()
        }
        fn list(&self, _: Mount, _: &str) -> Io<Vec<String>> {
            unreachable!()
        }
        fn open_asset(&self, p: &VfsPath) -> Io<Arc<dyn AssetReader>> {
            assert_eq!(p.mount(), Mount::Asset);
            Ok(Arc::new(MemoryAssetReader(Arc::from([5, 6, 7]))))
        }
        fn retain_asset_bytes(&self, p: &VfsPath, b: Arc<[u8]>, _: u64) -> Io<()> {
            assert_eq!(&*b, &[5, 6, 7]);
            self.0.lock().unwrap().push(p.relative().into());
            Ok(())
        }
    }
    #[derive(Default)]
    struct Host {
        now: u64,
        scene: LayerSystem,
        batches: Vec<Json>,
        files: Arc<Files>,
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
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn storage(&mut self, _: ClientId) -> Io<Arc<dyn ClientStorage>> {
            Ok(self.files.clone())
        }
        fn image_size(&mut self, _: ClientId, asset: &str) -> Io<[u32; 2]> {
            assert!(asset.starts_with("Images/"));
            Ok([128, 64])
        }
        fn submit_engine(&mut self, id: ClientId, schema: u32, bytes: &[u8]) -> Io<()> {
            assert_eq!(schema, 1);
            let batch: Json = serde_json::from_slice(bytes).unwrap();
            let cmds: Vec<LayerCommand> = serde_json::from_value(batch["layers"].clone()).unwrap();
            self.scene.apply_batch(id, &cmds).unwrap();
            self.batches.push(batch["layers"].clone());
            Ok(())
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
    }
    fn player() -> Result<Player> {
        let id = ClientId(3);
        let c = Config {
            scripts: "Scripts".into(),
            entry: "a.txt".into(),
            commands: None,
            canvas: [640, 480],
        };
        Ok(Player {
            id,
            s: State::new(&c)?,
            c,
            dict: None,
            script: None,
            loading: None,
            pending: None,
            table: None,
            pool: TaskPool::new("lightvn-animation", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        })
    }
    #[test]
    fn particle_animation_follows_birth_and_group_lifetime() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animationEx",
            &[
                "petal",
                "0",
                "e%03d.png",
                "1",
                "6",
                "5",
                "3",
                "2",
                "25",
                "0",
            ],
        )?;
        p.particle_command(
            &mut h,
            "particleMaker",
            &["tree", "petal", "1", "2", "3", "80", "80", "1"],
            false,
        )?;
        p.particle_command(&mut h, "acceleration", &["tree", "0", "5", "0"], false)?;
        p.particle_command(&mut h, "spawnDelayRange", &["tree", "100", "100"], false)?;
        p.poll_particles(&mut h)?;
        assert!(p.s.animations.valid(&p.s.particles));
        assert_eq!(p.s.animations.players.len(), 1);
        h.now = 50;
        p.poll_animations(&mut h)?;
        assert_eq!(
            h.batches.last().unwrap()[0]["paint"]["asset"],
            "Images/e001.png"
        );
        h.now = 80;
        p.poll_particles(&mut h)?;
        assert!(p.s.animations.players.is_empty());
        h.now = 100;
        p.poll_particles(&mut h)?;
        assert_eq!(p.s.animations.players.len(), 1);
        p.picture(&mut h, "cg", &["tree", "tree.png"], false, false)?;
        assert!(p.s.animations.players.is_empty());
        assert!(!p.s.particles.active());
        Ok(())
    }

    #[test]
    fn numbered_range_wraps_inclusive_and_applies_step_to_duration() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animationEx",
            &["eyes", "0", "e%03d.png", "1", "6", "5", "3", "2", "25", "0"],
        )?;
        p.picture(&mut h, "cg", &["actor", "eyes"], false, false)?;
        assert_eq!(
            h.batches[0][0]["layer"]["paint"]["asset"],
            "Images/e005.png"
        );
        h.now = 49;
        p.poll_animations(&mut h)?;
        assert_eq!(h.batches.len(), 1);
        for (now, file) in [(50, "Images/e001.png"), (100, "Images/e003.png")] {
            h.now = now;
            p.poll_animations(&mut h)?;
            assert_eq!(h.batches.last().unwrap()[0]["paint"]["asset"], file);
        }
        assert!(p.s.animations.is_playing(10));
        h.now = 150;
        p.poll_animations(&mut h)?;
        assert!(!p.s.animations.active());
        Ok(())
    }

    #[test]
    fn sheet_uses_host_uv_and_smooth_interpolation() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animationSheet",
            &[
                "blink", "1", "face.png", "32", "32", "1", "1", "横", "3", "40", "1",
            ],
        )?;
        p.picture(&mut h, "cg", &["actor", "blink", "17", "18"], false, false)?;
        assert_eq!(h.batches[0][0]["layer"]["rect"], json!([17, 18, 32, 32]));
        h.now = 20;
        p.poll_animations(&mut h)?;
        let layers = &h.batches[1][0]["paint"]["layers"];
        assert_eq!(layers[0]["uv"], json!([0.25, 0.5, 0.5, 1.0]));
        assert_eq!(layers[1]["uv"], json!([0.5, 0.5, 0.75, 1.0]));
        assert_eq!(layers[1]["opacity"], 127);
        p.animation_control(
            &mut h,
            "animationSheet",
            &[
                "v", "1", "face.png", "32", "32", "0", "0", "vertical", "3", "40",
            ],
        )?;
        assert!(p.animated_image(&mut h, 10, "v").is_err());
        assert!(p.s.animations.is_playing(10));
        Ok(())
    }

    #[test]
    fn independent_pause_seek_ping_pong_and_restore() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animation",
            &["idle", "2", "x2", "a", "10", "b", "20", "c", "30", "0"],
        )?;
        for name in ["a", "b"] {
            p.picture(&mut h, "cg", &[name, "idle"], false, false)?;
        }
        p.animation_control(&mut h, "animationPause", &["a", "1"])?;
        h.now = 60;
        p.poll_animations(&mut h)?;
        assert!(!p.s.animations.is_playing(10));
        assert!(p.s.animations.is_playing(11));
        assert_eq!(p.s.animations.players[&10].visible, (1, 0));
        assert_eq!(p.s.animations.players[&11].visible, (1, 0));
        let snap = serde_json::to_vec(&p.s.animations)?;
        p.s.animations = serde_json::from_slice(&snap)?;
        assert!(p.s.animations.valid(&p.s.particles));
        h.now = 160;
        p.poll_animations(&mut h)?;
        assert!(!p.s.animations.active());
        assert_eq!(p.s.animations.players[&11].visible, (0, 0));
        p.animation_control(&mut h, "animationPlay", &["a,", "b", "2"])?;
        assert!(p.s.animations.is_playing(10) && p.s.animations.is_playing(11));
        p.picture(&mut h, "image", &["a", "still.png"], false, false)?;
        assert!(!p.s.animations.is_playing(10));
        p.animation_control(&mut h, "animationPause", &["b"])?;
        assert!(!p.s.animations.active());
        Ok(())
    }

    #[test]
    fn reevaluate_durations_on_entry_and_reject_bad_formats() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animation",
            &["blink", "1", "face", "lvRandom(20,20)", "0"],
        )?;
        p.picture(&mut h, "cg", &["actor", "blink"], false, false)?;
        let before = serde_json::to_vec(&p.s.random)?;
        h.now = 20;
        p.poll_animations(&mut h)?;
        assert_ne!(before, serde_json::to_vec(&p.s.random)?);
        for (op, s) in [
            ("animation", "1 a 0"),
            ("animation", "2 x0 a 30"),
            ("animationEx", "1 %n 0 2 0 2 1 10"),
            ("animationEx", "1 %d 0 2 0 2 0 10"),
            ("animationSheet", "1 a 1 1 0 0 横 4097 5"),
        ] {
            assert!(parse(None, op, &s.split_whitespace().collect::<Vec<_>>()).is_err());
        }
        Ok(())
    }

    #[test]
    fn retention_worker_uses_client_storage_only() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.animation_control(
            &mut h,
            "animation",
            &["loop", "1", "a.png", "20", "a.png", "30", "永久", "非同期"],
        )?;
        for _ in 0..1000 {
            p.poll_animations(&mut h)?;
            if !p.s.animations.active() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(&*h.files.0.lock().unwrap(), &["Images/a.png"]);
        assert!(!p.s.animations.active());
        p.s.animations.refresh_cache();
        assert!(p.s.animations.active());
        Ok(())
    }

    #[test]
    fn native_commands_and_query_share_the_picture_lifetime() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "animationEx loop 1 frame%02d.png 0 3 2 1 10")?;
        p.execute(&mut h, "cg hero loop")?;
        let query = r#"lvAnimationIsPlaying("hero")"#;
        assert_eq!(p.s.evaluate(&mut h, p.id, None, query)?, 1);
        p.execute(&mut h, "animationPause hero 2")?;
        h.now = 35;
        p.poll_animations(&mut h)?;
        assert_eq!(p.s.evaluate(&mut h, p.id, None, query)?, 0);
        assert_eq!(
            h.batches.last().unwrap()[0]["paint"]["asset"],
            "Images/frame00.png"
        );
        p.execute(&mut h, "animationPlay hero 0")?;
        assert_eq!(p.s.evaluate(&mut h, p.id, None, query)?, 1);
        h.now += 1_000_020;
        p.poll_animations(&mut h)?;
        assert_eq!(
            h.batches.last().unwrap()[0]["paint"]["asset"],
            "Images/frame00.png"
        );
        p.execute(&mut h, "image hero static.png")?;
        assert_eq!(p.s.evaluate(&mut h, p.id, None, query)?, 0);
        Ok(())
    }
}
