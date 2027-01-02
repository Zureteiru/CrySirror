// SPDX-License-Identifier: MPL-2.0
//! Movie handles and layer IDs are different namespaces. Bind the surface
//! only after its first presentation receipt and detach it before retirement.
use super::*;
use crysirror_core::service::{MediaPhase, MediaRequest as Request};

use crysirror_scene::{animation::ScalarTween, layer::Easing};

#[derive(Clone, Serialize, Deserialize)]
struct MovieVolume {
    gain: f32,
    ramp: Option<ScalarTween>,
}
impl Default for MovieVolume {
    fn default() -> Self {
        Self {
            gain: 1.,
            ramp: None,
        }
    }
}
impl MovieVolume {
    fn target(&self, now: u64, gain: f32, ms: u64) -> Result<Self> {
        ensure!((0.0..=4.0).contains(&gain), "invalid movie volume");
        let start = self.ramp.as_ref().map_or(self.gain, |r| r.sample(now));
        if ms == 0 || start == gain {
            return Ok(Self { gain, ramp: None });
        }
        Ok(Self {
            gain: start,
            ramp: Some(ScalarTween::new(start, gain, now, ms, Easing::Linear)?),
        })
    }
    fn sample(&mut self, now: u64) -> Option<f32> {
        let ramp = self.ramp.as_ref()?;
        let next = ramp.sample(now);
        if ramp.complete(now) {
            self.ramp = None;
        }
        (next != self.gain).then(|| {
            self.gain = next;
            next
        })
    }
    fn valid(&self) -> bool {
        (0.0..=4.0).contains(&self.gain)
            && self.ramp.as_ref().is_none_or(|r| {
                r.easing == Easing::Linear
                    && (0.0..=4.0).contains(&r.start)
                    && (0.0..=4.0).contains(&r.end)
            })
    }
}

const KEY_SLOT: u32 = 0x7200_0000;

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Key {
    color: [u8; 3],
    thresholds: [f64; 3],
    debug: bool,
    enabled: bool,
}
impl Key {
    fn valid(&self) -> bool {
        self.thresholds.iter().all(|v| (0.0..=1.0).contains(v))
    }
    fn parse(prev: Option<Self>, args: &[&str]) -> Result<Option<Self>> {
        if let [flag] = args {
            let enabled = flag.parse::<bool>()?;
            ensure!(!enabled || prev.is_some(), "movie key colour not set");
            return Ok(prev.map(|key| Self { enabled, ..key }));
        }
        let n = if args.first().is_some_and(|v| v.starts_with('#')) {
            1
        } else {
            3
        };
        let (c, rest) = args
            .split_at_checked(n)
            .context("missing movie key colour")?;
        let [r, g, b, a] = lettering::colour(c)?;
        ensure!(a == 255, "expected movie RGB key");
        let [similarity, softness, spill, extra @ ..] = rest else {
            bail!("incomplete chroma key")
        };
        ensure!(extra.len() <= 1, "movie key arguments");
        let key = Self {
            color: [r, g, b],
            thresholds: [similarity.parse()?, softness.parse()?, spill.parse()?],
            debug: extra
                .first()
                .map(|v| v.parse())
                .transpose()?
                .unwrap_or(false),
            enabled: true,
        };
        ensure!(key.valid(), "invalid movie key threshold");
        Ok(Some(key))
    }
    fn process(
        self,
        frame: crysirror_core::service::MediaFrame,
    ) -> Result<(u64, crysirror_image::ImageSurface)> {
        let [width, height] = frame.size();
        let mut image = crysirror_image::ImageSurface {
            width,
            height,
            rgba: frame.rgba().to_vec(),
        };
        crysirror_image::pixel_edit::filters::chroma_key(
            &mut image,
            self.color,
            self.thresholds,
            self.debug,
        )?;
        Ok((frame.revision, image))
    }
}
// Only the owner schedules work. A restored state re-reads the current
// immutable media frame and never references another owner's job.
#[derive(Default)]
struct KeyWork {
    job: Option<Task<(u64, crysirror_image::ImageSurface)>>,
    revision: Option<u64>,
}
impl Clone for KeyWork {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Video {
    #[serde(default)]
    file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<(u64, bool)>,
    surface: String,
    #[serde(default)]
    volume: MovieVolume,
    looping: bool,
    hold: bool,
    shown: bool,
    ended: bool,
    #[serde(default)]
    key: Option<Key>,
    /// Size on the screen in the scripts of the early releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extent: Option<[u32; 2]>,
    #[serde(skip)]
    work: KeyWork,
}
impl Video {
    pub(super) fn thumbnail(
        &self,
        h: &mut dyn HostServices,
        c: ClientId,
        id: u32,
    ) -> Result<Option<String>> {
        if !self.shown {
            return Ok(None);
        }
        ensure!(
            !self.key.is_some_and(|k| k.enabled),
            "keyed movie thumbnail unsupported"
        );
        let frame = h
            .media_image(c, id - 10)?
            .context("missing movie thumbnail frame")?;
        let image = h.publish_image_resource(c, 0x73000000 + id, frame)?;
        Ok(Some(image.path.relative().to_owned()))
    }
    // Portable slots own a logical clip and clock, never a decoder frame.
    pub(super) fn capture(
        &mut self,
        h: &dyn HostServices,
        client: ClientId,
        id: u32,
    ) -> Result<()> {
        let info = h.media_info(client, id - 10)?;
        ensure!(
            !self.file.is_empty()
                && (!self.ended || self.hold)
                && !matches!(info.phase, MediaPhase::Failed | MediaPhase::Stopped),
            "cannot save a retired movie"
        );
        // The clock can run beyond the final picture. A held frame must
        // reopen at its own presentation time, with no new sound or wait.
        self.ended |= self.hold && info.phase == MediaPhase::Ended;
        let position = if self.ended {
            let frame = h
                .media_frame(client, id - 10)?
                .context("missing held movie frame")?;
            u64::try_from(frame.pts_ms.max(0))?
        } else {
            info.position_ms
        };
        ensure!(position <= 86_400_000, "movie seek limit");
        self.resume = Some((position, self.ended || info.paused));
        self.shown = false;
        let now = h.now_ms();
        self.volume.sample(now);
        if let Some(r) = &self.volume.ramp {
            let remaining = r
                .started_ms
                .saturating_add(r.duration_ms)
                .saturating_sub(now);
            self.volume = MovieVolume {
                gain: self.volume.gain,
                ramp: None,
            }
            .target(0, r.end, remaining)?;
        }
        Ok(())
    }
    pub(super) fn check_resume(&self, id: u32) -> Result<()> {
        ensure!(
            self.valid(id)
                && self.resume.is_some_and(|(ms, _)| ms <= 86_400_000)
                && !self.shown
                && (!self.ended || (self.hold && self.resume.is_some_and(|(_, paused)| paused)))
                && !self.file.is_empty()
                && self.file.len() <= 1024,
            "invalid saved movie"
        );
        path("Movies", &self.file)?;
        Ok(())
    }
    pub(super) fn reopen(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        id: u32,
    ) -> Result<()> {
        self.check_resume(id)?;
        let (position_ms, paused) = self.resume.take().unwrap();
        if let Some(r) = &mut self.volume.ramp {
            r.started_ms = h.now_ms();
        }
        let id = id - 10;
        let surface = h.media_request(
            client,
            Request::Play {
                id,
                asset: path("Movies", &self.file)?,
                looping: self.looping,
                audio: true,
                gain: self.volume.gain,
            },
        )?;
        let result = (|| -> Result<()> {
            ensure!(
                surface.relative() == self.surface,
                "wrong restored movie surface"
            );
            if position_ms > 0 {
                h.media_request(client, Request::Seek { id, position_ms })?;
            }
            if paused {
                h.media_request(client, Request::Pause { id })?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = h.media_request(client, Request::Remove { id });
        }
        result
    }

    pub(super) fn retire(&self, h: &mut dyn HostServices, client: ClientId, id: u32) -> Result<()> {
        if self.key.is_some() {
            h.release_surface(client, KEY_SLOT + id)?;
        }
        h.media_request(client, Request::Remove { id: id - 10 })?;
        Ok(())
    }
    pub fn active(&self) -> bool {
        !self.ended
    }
    pub fn valid(&self, id: u32) -> bool {
        (10..1034).contains(&id)
            && self.volume.valid()
            && self.key.is_none_or(|k| k.valid())
            && self.surface == format!("__surface/{}", 0x71000000u32 + (id - 10))
    }
}
impl State {
    pub fn has_movie(&self, name: &str) -> bool {
        self.pictures
            .get(name)
            .is_some_and(|p| self.videos.contains_key(&p.id))
    }
    pub fn video_waiting(&self) -> bool {
        self.wait_video.is_some() && self.videos.values().any(Video::active)
    }
}
impl Player {
    pub(super) fn release_movie(&mut self, h: &mut dyn HostServices, id: u32) -> Result<()> {
        if let Some(v) = self.s.videos.remove(&id) {
            v.retire(h, self.id, id)?;
        }
        Ok(())
    }
    pub(super) fn poll_movies(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut ops = Vec::new();
        let mut retire = Vec::new();
        for (&id, v) in &mut self.s.videos {
            if v.ended && v.shown {
                continue;
            }
            let info = h.media_info(self.id, id - 10)?;
            let end = matches!(info.phase, MediaPhase::Stopped | MediaPhase::Ended);
            ensure!(info.phase != MediaPhase::Failed, "movie decoder failed");
            if !end
                && !v.ended
                && let Some(gain) = v.volume.sample(h.now_ms())
            {
                h.media_request(self.id, Request::SetGain { id: id - 10, gain })?;
            }
            let mut asset = v.surface.clone();
            if let Some(key) = v.key.filter(|k| k.enabled)
                && info.published_frames > 0
                && info.phase != MediaPhase::Stopped
            {
                // One in-flight picture per decoder. Skip superseded frames
                // while busy and keep capacity for scenario/table loading.
                if let Some(work) = &mut v.work.job {
                    let Some((rev, pixels)) = work.poll_owner()? else {
                        continue;
                    };
                    v.work.job = None;
                    v.work.revision = Some(rev);
                    asset = h
                        .present_surface(
                            self.id,
                            KEY_SLOT + id,
                            pixels.width,
                            pixels.height,
                            &pixels.rgba,
                        )?
                        .relative()
                        .to_owned();
                }
                let frame = h
                    .media_frame(self.id, id - 10)?
                    .context("missing published movie frame")?;
                if v.work.revision != Some(frame.revision) {
                    let stats = self.pool.stats();
                    if stats.outstanding + 1 < stats.capacity {
                        v.work.job = Some(self.pool.spawn(move |token| {
                            token.check()?;
                            let result = key.process(frame)?;
                            token.check()?;
                            Ok(result)
                        })?);
                    }
                    if v.work.revision.is_none() || end && v.hold {
                        continue;
                    }
                }
            }
            if !v.shown && info.published_frames > 0 {
                let size = v.extent.or(info.size);
                let [w, height] = size.context("movie frame missing dimensions")?;
                let layer = objects::read(h, self.id, id)?;
                ops.push(
                    json!({"op":"set_rect","id":id,"rect":[layer.rect[0],layer.rect[1],w,height]}),
                );
                ops.push(json!({"op":"set_paint","id":id,"paint":{"kind":"image","asset":asset}}));
                v.shown = true;
            }
            if end {
                ensure!(
                    v.shown || info.phase == MediaPhase::Stopped,
                    "movie ended before first frame"
                );
                v.ended = true;
                if !v.hold {
                    ops.push(json!({"op":"set_paint","id":id,"paint":{"kind":"group"}}));
                    retire.push(id);
                }
            }
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        for id in retire {
            self.release_movie(h, id)?;
        }
        if !self.s.video_waiting() {
            self.s.wait_video = None;
        }
        Ok(())
    }
    pub(super) fn movie(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        hidden: bool,
    ) -> Result<()> {
        let name = *args.first().context("missing movie name")?;
        let id = self.s.layer_id(name)?;
        let media = id - 10;
        let mut key = None;
        let mut extent = None;
        let (file, looping, hold) = match (op, args) {
            ("movieChromakey", [_, settings @ ..]) => {
                let v = self.s.videos.get_mut(&id).context("missing movie")?;
                let next = Key::parse(v.key, settings)?;
                if next.is_none() {
                    return Ok(());
                }
                v.key = next;
                v.work = KeyWork::default();
                v.shown = false;
                v.ended = false;
                return Ok(());
            }
            ("movie", [_, file, x, y, r] | [_, file, x, y, r, "反復" | "repeat"]) => {
                self.picture(h, "empty", &[name, x, y, r], hidden, false)?;
                (*file, args.len() == 6, false)
            }
            (
                "movie",
                [_, file, x, y, r, w, height] | [_, file, x, y, r, w, height, "反復" | "repeat"],
            ) => {
                self.picture(h, "empty", &[name, x, y, r], hidden, false)?;
                let size = [w.parse::<u32>()?, height.parse::<u32>()?];
                ensure!(
                    size.iter().all(|v| (1..=8192).contains(v)),
                    "invalid movie size"
                );
                extent = Some(size);
                (*file, args.len() == 8, false)
            }
            ("setMovie", [_, file]) => {
                let old = self.s.videos.get(&id).context("missing movie")?;
                let settings = (old.looping, old.hold);
                key = old.key;
                extent = old.extent;
                self.publish(
                    h,
                    json!([{"op":"set_paint","id":id,"paint":{"kind":"group"}}]),
                )?;
                (*file, settings.0, settings.1)
            }
            ("movieFinishType", [_, "0" | "1"]) => {
                self.s.videos.get_mut(&id).context("unknown movie")?.hold = args[1] == "1";
                return Ok(());
            }
            ("play" | "pause" | "volume", _) => {
                ensure!(self.s.videos.contains_key(&id), "missing movie");
                let update = match (op, &args[1..]) {
                    ("play", []) => Request::Resume { id: media },
                    ("pause", []) => Request::Pause { id: media },
                    ("volume", [n] | [n, _]) => {
                        let gain = u32::try_from(self.s.evaluate(
                            h,
                            self.id,
                            self.dict.as_deref(),
                            n.strip_suffix('%').context("expected percent")?,
                        )?)? as f32
                            / 100.;
                        let ms = args
                            .get(2)
                            .map(|t| t.parse::<u32>())
                            .transpose()?
                            .unwrap_or(0);
                        let movie = self.s.videos.get_mut(&id).context("missing movie")?;
                        let volume = movie.volume.target(h.now_ms(), gain, ms.into())?;
                        h.media_request(
                            self.id,
                            Request::SetGain {
                                id: media,
                                gain: volume.gain,
                            },
                        )?;
                        movie.volume = volume;
                        return Ok(());
                    }
                    _ => bail!("unsupported movie transport"),
                };
                h.media_request(self.id, update)?;
                return Ok(());
            }
            _ => bail!("invalid {op} operands"),
        };
        let surface = h.media_request(
            self.id,
            Request::Play {
                id: media,
                asset: path("Movies", file)?,
                looping,
                audio: true,
                gain: if hidden { 0. } else { 1. },
            },
        )?;
        self.s.videos.insert(
            id,
            Video {
                file: file.to_string(),
                resume: None,
                surface: surface.relative().to_owned(),
                volume: MovieVolume {
                    gain: if hidden { 0. } else { 1. },
                    ramp: None,
                },
                looping,
                hold,
                shown: false,
                ended: false,
                key,
                extent,
                work: KeyWork::default(),
            },
        );
        Ok(())
    }
    pub(super) fn interrupt_movies(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let mut ops = vec![];
        for (&id, v) in &self.s.videos {
            if v.shown {
                ops.push(json!({"op":"set_paint","id":id,"paint":{"kind":"group"}}));
            }
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        for id in self.s.videos.keys().copied().collect::<Vec<_>>() {
            self.release_movie(h, id)?;
        }
        self.s.wait_video = None;
        Ok(())
    }
}

#[test]
fn keyed_movie_filters_completed_frames_and_toggles() -> Result<()> {
    let key = Key::parse(None, &["#00ff00", "0.99", "0.2", "0.2"])?.unwrap();
    let frame = crysirror_core::service::MediaFrame::new(
        [2, 1],
        vec![0, 255, 0, 255, 255, 0, 0, 200],
        12,
        34,
    )?;
    let pool = TaskPool::new("movie-key-test", 1, 2)?;
    let (revision, pixels) = pool
        .spawn(move |token| {
            token.check()?;
            key.process(frame)
        })?
        .wait()?;
    assert_eq!(revision, 12);
    assert_eq!(pixels.rgba[3], 0);
    assert_eq!(&pixels.rgba[4..], &[255, 0, 0, 200]);
    let off = Key::parse(Some(key), &["false"])?;
    assert!(!off.unwrap().enabled);
    assert_eq!(Key::parse(off, &["true"])?.unwrap().color, [0, 255, 0]);
    let rgb = Key::parse(None, &["0", "255", "0", "1", "0", "0", "true"])?.unwrap();
    assert!(rgb.debug);
    assert!(Key::parse(None, &["true"]).is_err());
    assert!(Key::parse(None, &["#00ff00", "nan", "0", "0"]).is_err());
    Ok(())
}

#[test]
fn movie_volume_takes_over_the_sampled_gain() -> Result<()> {
    let mut volume = MovieVolume::default().target(100, 0., 400)?;
    assert_eq!(volume.sample(200), Some(0.75));
    volume = volume.target(300, 1., 100)?;
    assert_eq!(volume.gain, 0.5);
    assert_eq!(volume.sample(350), Some(0.75));
    assert_eq!(volume.sample(500), Some(1.));
    assert_eq!(volume.sample(510), None);
    assert_eq!(volume.target(510, 0., 0)?.gain, 0.);
    assert!(volume.target(510, 4.1, 0).is_err());
    Ok(())
}
