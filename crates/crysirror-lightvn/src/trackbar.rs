// SPDX-License-Identifier: MPL-2.0
//! A Light.vn trackbar is a named picture with an axis, two endpoint
//! values and a command to run once when pointer capture ends. Its skin,
//! z order, opacity and position use the same layers as other pictures.
use super::*;
use crysirror_core::region_map::contains_rect;
use expr::Value;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Trackbars {
    bars: BTreeMap<u32, Bar>,
    #[serde(skip)]
    captured: Option<u32>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Bar {
    space: String,
    skin: [String; 3],
    origin: [i32; 2],
    vertical: bool,
    extent: i32,
    ends: [i32; 2],
    variable: String,
    on_release: Option<String>,
    offset: f64,
    face: usize,
}
impl Bar {
    fn axis(&self) -> usize {
        usize::from(self.vertical)
    }
    fn position(&self, value: f64) -> f64 {
        let [a, b] = self.ends.map(f64::from);
        ((value - a) / (b - a)).clamp(0., 1.) * f64::from(self.extent)
    }
    fn at(&self, point: [i32; 2]) -> f64 {
        let i = self.axis();
        let fraction = ((f64::from(point[i]) - f64::from(self.origin[i])) / f64::from(self.extent))
            .clamp(0., 1.);
        let [a, b] = self.ends.map(f64::from);
        a + (b - a) * fraction
    }
    fn hit(&self, point: [i32; 2], size: [f32; 2]) -> bool {
        let [x, y] = self.origin.map(i64::from);
        let [w, h] = size.map(|n| n.ceil() as i64);
        let mut rect = [x - w / 2, y - h / 2, w, h];
        rect[2 + self.axis()] += i64::from(self.extent);
        contains_rect(rect, point.map(i64::from))
    }
    fn paint(&self) -> serde_json::Value {
        json!({"kind":"image","asset":self.skin[self.face]})
    }
}
impl Trackbars {
    pub(super) fn valid(&self, pictures: &BTreeMap<String, Picture>) -> bool {
        self.bars.len() <= 256
            && self.bars.iter().all(|(id, b)| {
                pictures.values().any(|p| p.id == *id)
                    && !b.variable.is_empty()
                    && b.variable.len() <= 256
                    && b.face < 3
                    && b.space.len() <= 256
                    && b.ends[0] != b.ends[1]
                    && b.extent > 0
                    && (0.0..=f64::from(b.extent)).contains(&b.offset)
                    && b.on_release.as_ref().is_none_or(|s| s.len() <= 4096)
                    && b.skin.iter().all(|file| {
                        VfsPath::new(Mount::Asset, file).is_ok_and(|p| p.relative() == file)
                    })
            })
    }
    pub(super) fn remove(&mut self, id: u32) {
        self.bars.remove(&id);
        if self.captured == Some(id) {
            self.captured = None;
        }
    }
}
impl Player {
    pub(super) fn trackbar(
        &mut self,
        h: &mut dyn HostServices,
        args: &[&str],
        hidden: bool,
    ) -> Result<()> {
        let (args, mut view) = camera::options(args, self.s.at.fixed);
        let (name, rest) = args.split_first().context("missing trackbar name")?;
        let image = |s: &&str| {
            s.rsplit_once('.').is_some_and(|(_, ext)| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "bmp" | "jpg" | "jpeg" | "webp" | "dds" | "tga"
                )
            })
        };
        let count = rest.iter().take(3).take_while(|v| image(v)).count();
        let mut skin = if count > 0 {
            let normal = path("Images", rest[0])?;
            let hover = if count > 1 {
                path("Images", rest[1])?
            } else {
                normal.clone()
            };
            let pressed = if count > 2 {
                path("Images", rest[2])?
            } else {
                hover.clone()
            };
            Some([normal, hover, pressed])
        } else {
            self.s.choices.skin.clone()
        };
        let [x, y, z, more @ ..] = &rest[count..] else {
            bail!("invalid Light.vn trackbar coordinates")
        };
        let (vertical, more) = match more {
            ["縦" | "vertical", other @ ..] => (true, other),
            ["横" | "horizontal", other @ ..] => (false, other),
            _ => (false, more),
        };
        // The early releases name the sound kind and give no range.
        let short;
        let more = match more {
            [length, var, knob] if image(knob) => {
                let var = match *var {
                    "master_vol" => "vn_sysMasterVolume",
                    "bgm" | "背景音" => "vn_sysBgmVolume",
                    "soundEffect" | "効果音" => "vn_sysSfxVolume",
                    "voice" | "ボイス" => "vn_sysVoiceVolume",
                    var => var,
                };
                short = [*length, var, "0", "100", *knob];
                &short[..]
            }
            _ => more,
        };
        let [length, var, lo, hi, tail @ ..] = more else {
            bail!("invalid Light.vn trackbar range")
        };
        let mut tail = tail;
        if count == 0 && tail.first().is_some_and(image) {
            let knob = path("Images", tail[0])?;
            skin = Some([knob.clone(), knob.clone(), knob]);
            tail = &tail[1..];
        }
        while matches!(
            tail.first(),
            Some(
                &("カメラ付着"
                    | "カメラ無視"
                    | "nocamera"
                    | "on_camera"
                    | "透明無視"
                    | "ignoreTrans")
            )
        ) {
            if matches!(
                tail[0],
                "カメラ付着" | "カメラ無視" | "nocamera" | "on_camera"
            ) {
                view = camera::View::Fixed;
            }
            tail = &tail[1..];
        }
        let skin = skin.context("trackbar needs touchableRes or knob images")?;
        let id = self.s.layer_id(name)?;
        ensure!(
            self.s.trackbars.bars.len() < 256 || self.s.trackbars.bars.contains_key(&id),
            "trackbar limit"
        );
        let mut number = |text: &str| self.s.evaluate(h, self.id, self.dict.as_deref(), text);
        let origin = [number(x)?, number(y)?];
        let order = number(z)?;
        let extent = number(length)?;
        let ends = [number(lo)?, number(hi)?];
        ensure!(
            extent > 0 && ends[0] != ends[1] && !var.is_empty() && var.len() <= 256,
            "invalid Light.vn trackbar binding"
        );
        let mut bar = Bar {
            space: self
                .s
                .spaces
                .last()
                .map_or_else(String::new, |v| v.0.clone()),
            skin,
            origin,
            vertical,
            extent,
            ends,
            variable: var.to_string(),
            on_release: if tail.is_empty() {
                None
            } else {
                Some(events::action(tail)?)
            },
            offset: 0.,
            face: 0,
        };
        let initial = match self.s.vars.get(*var) {
            Some(v) => v.num()?,
            None if *var == "vn_backlog_pos" || var.ends_with("Volume") => 100.,
            None => 0.,
        };
        bar.offset = bar.position(initial);
        let [w, height] = h.image_size(self.id, &bar.skin[0])?;
        ensure!(w > 0 && height > 0, "empty trackbar image");
        let mut pos = [
            f64::from(origin[0]) - f64::from(w) / 2.,
            f64::from(origin[1]) - f64::from(height) / 2.,
        ];
        pos[bar.axis()] += bar.offset;
        let mut layer = json!({"id":id,"order":[order,id],"rect":[pos[0],pos[1],w,height],"opacity":if hidden{0}else{255},"transform":{"z":f64::from(order)*100.},"paint":bar.paint()});
        self.s.effects.prepare(h, self.id, &mut layer)?;
        self.replace_maker(h, id)?;
        self.s.camera.bind(id, view);
        self.s.flow.remove(id);
        self.s.tiles.remove(id);
        self.publish(h, json!([{"op":"put","layer":layer}]))?;
        self.s.letters.remove(name);
        self.s.destroy_at.remove(&id);
        self.s.parents.remove(&id);
        self.s.timeline.remove(id);
        self.s.effects.remove(id);
        self.s.animations.remove(id);
        self.s.tracks.remove(id);
        self.s.pictures.insert(name.to_string(), Picture { id });
        self.s.trackbars.remove(id);
        self.s.trackbars.bars.insert(id, bar);
        self.release_movie(h, id)?;
        Ok(())
    }

    pub(super) fn poll_trackbars(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<()> {
        let tracks = &mut self.s.trackbars;
        if tracks.bars.is_empty() {
            return Ok(());
        }
        let space = self.s.spaces.last().map_or("", |v| v.0.as_str());
        let point = [input.pointer_x, input.pointer_y];
        let mut top = None;
        let mut sizes = BTreeMap::new();
        for (&id, b) in &tracks.bars {
            if b.space != space || self.s.destroy_at.contains_key(&id) {
                continue;
            }
            let layer = objects::read(h, self.id, id)?;
            if layer.opacity == 0 {
                continue;
            }
            let size = [layer.rect[2], layer.rect[3]];
            sizes.insert(id, size);
            if !self.s.events.locked && b.hit(point, size) {
                top = top.max(Some((layer.order, id)));
            }
        }
        let hover = top.map(|(_, id)| id);
        if self.s.events.locked || tracks.captured.is_some_and(|id| !sizes.contains_key(&id)) {
            tracks.captured = None;
        } else if tracks.captured.is_none() && self.s.pressed & buttons::MOUSE_LEFT != 0 {
            tracks.captured = hover;
        }
        if tracks.captured.is_some() {
            self.s.pressed &= !buttons::MOUSE_LEFT;
        }
        let held = input.buttons_down & buttons::MOUSE_LEFT != 0;
        let mut ops = vec![];
        let mut scroll = None;
        for (id, size) in sizes {
            let b = tracks.bars.get_mut(&id).unwrap();
            let active = tracks.captured == Some(id);
            let face = if active && held {
                2
            } else {
                usize::from(hover == Some(id))
            };
            if face != b.face {
                b.face = face;
                ops.push(json!({"op":"set_paint","id":id,"paint":b.paint()}));
            }
            let value = if active {
                let n = b.at(point);
                let changed = self.s.vars.get(&b.variable) != Some(&Value::Num(n));
                if changed {
                    ensure!(
                        self.s.vars.len() < 4096 || self.s.vars.contains_key(&b.variable),
                        "trackbar variable limit"
                    );
                    self.s.vars.insert(b.variable.clone(), Value::Num(n));
                    self.s.saves.bind_control(&b.variable);
                    self.s.tracks.forget(&b.variable);
                    if b.variable == "vn_backlog_pos" {
                        scroll = Some(n);
                    }
                }
                if !held {
                    tracks.captured = None;
                    if let Some(cmd) = &b.on_release {
                        ensure!(self.s.events.queue.len() < 512, "trackbar event limit");
                        self.s.events.queue.push_back(cmd.clone());
                    }
                }
                n
            } else if let Some(v) = self.s.vars.get(&b.variable) {
                v.num()?
            } else {
                continue;
            };
            let offset = b.position(value);
            if (offset - b.offset).abs() > 1e-6 {
                let i = b.axis();
                let to = f64::from(b.origin[i]) + offset - f64::from(size[i]) / 2.;
                ops.push(json!({"op":"begin_motion","id":id,"track":{"property":if b.vertical{"y"}else{"x"},"to":to,"duration":0}}));
                b.offset = offset;
            }
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        if let Some(percent) = scroll {
            self.scroll_history_to(h, percent)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Result as Io,
        service::{
            AudioPreparation, AudioPreparePhase, EngineQuery, FileSystem, MediaFrame, MediaInfo,
            MediaPhase, MediaRequest,
        },
        state::Command,
    };
    use crysirror_scene::layer::{LayerCommand, LayerSystem};
    #[derive(Default)]
    struct Host {
        now: u64,
        scene: LayerSystem,
        gains: Vec<f32>,
        starts: Vec<u64>,
        frames: Vec<Option<u64>>,
        clocks: [u64; 2],
        log: Vec<String>,
        media: Vec<MediaRequest>,
        pauses: Vec<(u32, bool)>,
        ended: bool,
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
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn media_request(&mut self, _: ClientId, r: MediaRequest) -> Io<VfsPath> {
            let id = r.id();
            self.media.push(r);
            VfsPath::new(Mount::Asset, &format!("__surface/{}", 0x71000000u32 + id))
        }
        fn media_info(&self, _: ClientId, _: u32) -> Io<MediaInfo> {
            Ok(MediaInfo {
                phase: if self.ended {
                    MediaPhase::Ended
                } else {
                    MediaPhase::Playing
                },
                position_ms: 1340,
                published_frames: 1,
                paused: !self.ended,
                frame_ms: 40,
                size: Some([1, 1]),
                duration_ms: None,
            })
        }
        fn media_frame(&self, _: ClientId, _: u32) -> Io<Option<MediaFrame>> {
            MediaFrame::new([1, 1], vec![255; 4], 1, 1280).map(Some)
        }
        fn image_size(&mut self, _: ClientId, path: &str) -> Io<[u32; 2]> {
            assert!(path.starts_with("Images/"));
            Ok([36, 36])
        }
        fn query_engine(&mut self, id: ClientId, q: EngineQuery) -> Io<Vec<u8>> {
            let EngineQuery::Layer(key) = q else {
                unreachable!()
            };
            Ok(serde_json::to_vec(self.scene.get(id, key).unwrap()).unwrap())
        }
        fn submit_engine(&mut self, id: ClientId, _: u32, data: &[u8]) -> Io<()> {
            let batch: serde_json::Value = serde_json::from_slice(data).unwrap();
            let ops: Vec<LayerCommand> = serde_json::from_value(batch["layers"].clone()).unwrap();
            self.scene.apply_batch(id, &ops).unwrap();
            self.scene.tick(0);
            Ok(())
        }
        fn begin_audio(&mut self, _: ClientId, req: AudioRequest) -> Io<u64> {
            let AudioRequest::PlayAsset {
                parameters,
                channel,
                ..
            } = req
            else {
                unreachable!()
            };
            self.gains.push(parameters.gain);
            self.starts.push(parameters.start_ms);
            self.frames.push(parameters.start_frame);
            Ok(1 + channel as u64)
        }
        fn append_log(
            &mut self,
            client: ClientId,
            msg: &str,
        ) -> Io<crysirror_core::service::LogReceipt> {
            self.log.push(msg.into());
            Ok(crysirror_core::service::LogReceipt {
                client,
                sequence: self.log.len() as u64,
            })
        }
        fn audio_info(
            &self,
            _: ClientId,
            channel: u32,
        ) -> Io<Option<crysirror_core::service::AudioPlaybackInfo>> {
            Ok(Some(crysirror_core::service::AudioPlaybackInfo {
                source_peak: 0.1,
                source_taps: [0.; 4],
                balance: Default::default(),
                source_playing: true,
                first_pass_complete: false,
                paused: false,
                retain_on_finish: false,
                transport_active: true,
                looping: true,
                loop_passes: None,
                swap_channels: false,
                age_frames: 0,
                transport_frames: 0,
                stopping: false,
                pausing: false,
                position_frames: self.clocks[channel as usize] * 48,
                source_rate: 48000,
                source_frames: None,
                output_rate: 48000,
                fade_out_frames: 0,
                resume_delay_frames: 0,
                gain: 0.6,
                gain_target: 0.6,
                gain_fade_frames: 0,
                gain_stop_after_fade: false,
            }))
        }
        fn audio_playing(&self, _: ClientId, _: u32) -> Io<bool> {
            Ok(true)
        }
        fn audio_preparation(&mut self, _: ClientId, id: u64) -> Io<AudioPreparation> {
            Ok(AudioPreparation {
                channel: id as u32 - 1,
                phase: AudioPreparePhase::Ready,
                error: None,
            })
        }
        fn release_audio(&mut self, _: ClientId, _: u64) -> Io<()> {
            Ok(())
        }
        fn submit_audio(&mut self, _: ClientId, req: AudioRequest) -> Io<()> {
            if let AudioRequest::Pause {
                channel, paused, ..
            } = req
            {
                self.pauses.push((channel, paused));
                return Ok(());
            }
            if matches!(req, AudioRequest::Stop { .. }) {
                return Ok(());
            }
            let AudioRequest::SetGain { gain, .. } = req else {
                unreachable!()
            };
            self.gains.push(gain);
            Ok(())
        }
    }
    fn player() -> Result<Player> {
        let id = ClientId(3);
        let c = Config {
            scripts: "Scripts".into(),
            entry: "main.txt".into(),
            commands: None,
            canvas: [1280, 720],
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
            pool: TaskPool::new("lightvn-trackbars", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        })
    }
    #[test]
    fn range_and_capture_use_full_travel_and_release_once() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for line in [
            "touchableRes idle.png hover.png drag.png",
            "globalvar level = 30",
            "trackbar x 317 334 707 横 770 level 0 100 カメラ付着 saveGlobalVars",
        ] {
            p.execute(&mut h, line)?;
        }
        let id = p.s.pictures["x"].id;
        assert_eq!(h.scene.get(p.id, id).unwrap().rect[0], 530.);
        let mut input = InputFrame {
            buttons_down: buttons::MOUSE_LEFT,
            pointer_x: 981,
            pointer_y: 334,
            ..Default::default()
        };
        p.s.pressed = buttons::MOUSE_LEFT;
        p.poll_trackbars(&mut h, input)?;
        assert_eq!(p.s.pressed, 0);
        assert!((p.s.vars["level"].num()? - 86.23376).abs() < 0.00001);
        input.pointer_x = 1250;
        p.poll_trackbars(&mut h, input)?;
        assert_eq!(p.s.vars["level"], Value::Num(100.));
        assert!(p.s.events.queue.is_empty());
        input.buttons_down = 0;
        p.poll_trackbars(&mut h, input)?;
        p.poll_trackbars(&mut h, input)?;
        assert_eq!(
            p.s.events.queue.pop_front().as_deref(),
            Some("saveGlobalVars")
        );
        assert!(p.s.events.queue.is_empty());
        assert!(p.s.trackbars.valid(&p.s.pictures));
        let state = p.snapshot()?;
        p.restore(&state)?;
        assert_eq!(p.s.trackbars.captured, None);
        assert!(p.s.trackbars.bars.contains_key(&id));
        Ok(())
    }
    #[test]
    fn timed_channel_follows_master_after_loop_and_logs_peaks() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "bgm song.ogg repeat")?;
        p.audio.poll(&mut h)?;
        h.clocks = [1300, 0];
        p.execute(&mut h, "syncSound0 stem /BGM/stem.ogg vn_sysBGM")?;
        assert_eq!(h.starts, [0, 1300]);
        assert_eq!(h.gains.last(), Some(&0.));
        p.audio.poll(&mut h)?;
        p.execute(&mut h, "volume stem 50%")?;
        assert_eq!(h.gains.last(), Some(&0.3));
        p.execute(&mut h, "logAmplitude true")?;
        h.clocks = [20, 2000];
        p.poll_sound(&mut h)?;
        assert_eq!(h.starts, [0, 1300, 20]);
        assert!(h.log.iter().any(|m| m.contains("bgm 13")));
        p.execute(&mut h, "logAmplitude false")?;
        h.log.clear();
        p.poll_sound(&mut h)?;
        assert!(h.log.is_empty());
        assert!(p.execute(&mut h, "syncSound x a x").is_err());
        Ok(())
    }
    #[test]
    fn vertical_reverse_hidden_and_live_audio_controls() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for line in [
            "systemvar vn_sysMasterVolume = 50",
            "systemvar vn_sysBgmVolume = 50",
            "trackbar0 muted thumb.png 120 100 707 vertical 400 vn_sysBgmVolume 100 0",
            "bgm sample.ogg",
        ] {
            p.execute(&mut h, line)?;
        }
        assert_eq!(h.gains, [0.25]);
        p.audio.poll(&mut h)?;
        let f = InputFrame {
            pointer_x: 120,
            pointer_y: 500,
            ..Default::default()
        };
        p.s.pressed = buttons::MOUSE_LEFT;
        p.poll_trackbars(&mut h, f)?;
        assert_eq!(p.s.vars["vn_sysBgmVolume"], Value::Num(50.));
        p.execute(
            &mut h,
            "trackbar bar thumb.png 120 100 709 vertical 400 vn_sysBgmVolume 100 0",
        )?;
        p.poll_trackbars(&mut h, f)?;
        assert_eq!(p.s.vars["vn_sysBgmVolume"], Value::Num(0.));
        p.poll_sound(&mut h)?;
        assert_eq!(h.gains.last(), Some(&0.));
        p.s.set_sound_level("bgm", 0.5);
        p.execute(&mut h, "systemvar vn_sysBgmVolume = 100")?;
        p.poll_sound(&mut h)?;
        assert_eq!(h.gains.last(), Some(&0.25));
        Ok(())
    }

    #[test]
    fn slot_audio_uses_source_frames_and_the_current_mix() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "bgm song.ogg repeat")?;
        assert!(p.slot_playback(&h).is_err());
        p.audio.poll(&mut h)?;
        p.execute(&mut h, "loopRegion 250 1000")?;
        p.audio.poll(&mut h)?;
        h.clocks = [725, 0];
        let saved = serde_json::to_vec(&p.slot_playback(&h)?)?;
        p.execute(&mut h, "systemvar vn_sysBgmVolume = 50")?;
        let requests = p.s.slot_requests(&serde_json::from_slice(&saved)?)?;
        let [
            AudioRequest::PlayAsset {
                source, parameters, ..
            },
        ] = requests.as_slice()
        else {
            panic!("missing saved audio")
        };
        assert_eq!(source.path.relative(), "BGM/song.ogg");
        assert_eq!(parameters.start_frame, Some(34800));
        assert_eq!(parameters.gain, 0.5);
        assert!(parameters.looping);
        assert_eq!(
            (parameters.loop_start, parameters.loop_end),
            (12000, Some(60000))
        );
        p.s.channels.clear();
        assert!(p.s.slot_requests(&serde_json::from_slice(&saved)?).is_err());
        Ok(())
    }

    #[test]
    fn rollback_resumes_partial_frame_and_audio_without_time_spent_away() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "animationEx walk 0 pic%03d.png 1 6 5 3 2 25 0")?;
        p.execute(&mut h, "cg actor walk")?;
        p.execute(&mut h, "bgm sound.ogg repeat")?;
        p.audio.poll(&mut h)?;
        h.now = 39;
        h.clocks[0] = 39;
        p.poll_animations(&mut h)?;
        let paint = |p: &Player, h: &Host| {
            serde_json::to_value(&h.scene.get(p.id, p.s.pictures["actor"].id).unwrap().paint)
                .unwrap()
        };
        let start = paint(&p, &h);
        p.execute(&mut h, "rollback_point")?;
        h.now = 60000;
        p.poll_animations(&mut h)?;
        assert!(!p.s.animations.is_playing(10));
        p.execute(&mut h, "rollback")?;
        assert_eq!(h.frames.last(), Some(&Some(39 * 48)));
        assert_eq!(paint(&p, &h), start);
        h.now += 10;
        p.poll_animations(&mut h)?;
        assert_eq!(paint(&p, &h), start);
        h.now += 1;
        p.poll_animations(&mut h)?;
        assert_eq!(paint(&p, &h)["asset"], "Images/pic001.png");
        Ok(())
    }

    #[test]
    fn relative_rgb_samples_the_live_filter_and_excludes_named_actors() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "cg actor_a_body body.png")?;
        p.execute(&mut h, "cg actor_b_body body.png")?;
        p.execute(&mut h, "rgb actor_b_body #80f010")?;
        p.execute(&mut h, "var amount = -32")?;
        p.execute(&mut h, r#"rgb2 "actor_(?!a)\w+_body" (amount) 32 -32 100"#)?;
        h.scene.tick(100);
        let layer = |name: &str| h.scene.get(p.id, p.s.pictures[name].id).unwrap();
        assert!(layer("actor_a_body").filter.is_none());
        let rgb = layer("actor_b_body").filter.as_ref().unwrap().multiply;
        assert!((rgb[0] - 96. / 255.).abs() < 1e-5);
        assert_eq!(rgb[1..], [1., 0.]);
        assert!(p.execute(&mut h, "rgb actor_b_body -20 10 10").is_err());
        Ok(())
    }

    #[test]
    fn movie_rollback_reopens_before_binding_the_restored_frame() -> Result<()> {
        use crysirror_scene::layer::Paint;
        for held in [false, true] {
            let mut p = player()?;
            let mut h = Host::default();
            p.execute(&mut h, "movie clip clip.mp4 0 0 1")?;
            if held {
                p.execute(&mut h, "movieFinishType clip 1")?;
            }
            h.ended = held;
            p.poll_movies(&mut h)?;
            let id = p.s.pictures["clip"].id;
            p.execute(&mut h, "rollback_point")?;
            h.ended = false;
            p.execute(&mut h, "rollback")?;
            assert!(
                matches!(h.media.as_slice(),[MediaRequest::Play{..}, MediaRequest::Remove{..}, MediaRequest::Play{..}, MediaRequest::Seek{position_ms,..}, MediaRequest::Pause{..}] if *position_ms==if held {1280}else{1340})
            );
            assert!(matches!(
                h.scene.get(p.id, id).unwrap().paint,
                Paint::Group { .. }
            ));
            p.poll_movies(&mut h)?;
            assert!(matches!(
                h.scene.get(p.id, id).unwrap().paint,
                Paint::Image { .. }
            ));
            assert_eq!(p.s.videos[&id].active(), !held);
        }
        Ok(())
    }

    #[test]
    fn inverse_mask_tracks_each_targets_origin_and_detaches() -> Result<()> {
        use crysirror_scene::layer::{Blend, Paint};
        let mut p = player()?;
        let mut h = Host::default();
        for cmd in [
            "cg bar1 bar.png 0 0 5",
            "cg bar2 bar.png 0 24 5",
            "mask iris m.png 2 6 2",
            r"applyMask2 bar\d iris",
        ] {
            p.execute(&mut h, cmd)?;
        }
        let mask = p.s.pictures["iris"].id;
        let client = p.id;
        let sample = |h: &Host, id| {
            let Paint::Snapshot { layers, .. } = &h.scene.get(client, id).unwrap().paint else {
                panic!()
            };
            assert_eq!(layers[1].blend, Blend::DestinationOut);
            layers[1].rect
        };
        let a = p.s.pictures["bar1"].id;
        let b = p.s.pictures["bar2"].id;
        assert_eq!(sample(&h, a), [2., 6., 36., 36.]);
        assert_eq!(sample(&h, b), [2., -18., 36., 36.]);
        p.publish(
            &mut h,
            json!([{"op":"set_rect","id":mask,"rect":[10,12,36,36]}]),
        )?;
        p.poll_masks(&mut h)?;
        assert_eq!(sample(&h, b), [10., -12., 36., 36.]);
        p.s.effects.remove(mask);
        p.poll_masks(&mut h)?;
        assert!(matches!(
            h.scene.get(p.id, b).unwrap().paint,
            Paint::Image { .. }
        ));
        Ok(())
    }

    #[test]
    fn fading_a_button_retires_its_animation_before_reusing_the_layer() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for cmd in [
            "animationEx active 0 pic%03d.png 1 6 5 3 2 25 0",
            "touchableRes a.png b.png active",
            "var x = 17",
            r#"var action = "wait 25""#,
            "button0 first (x) 23 2 (action)",
            r#"var action = "wait 80""#,
        ] {
            p.execute(&mut h, cmd)?;
        }
        let click = InputFrame {
            pointer_x: 20,
            pointer_y: 24,
            buttons_down: buttons::MOUSE_LEFT,
            ..Default::default()
        };
        p.s.pressed = buttons::MOUSE_LEFT;
        p.poll_buttons(&mut h, click)?;
        assert!(p.s.events.queue.is_empty());
        p.execute(&mut h, "alpha first 255")?;
        p.poll_buttons(&mut h, click)?;
        assert_eq!(p.s.events.queue.pop_front().as_deref(), Some("wait 25"));
        let id = p.s.choices.targets("first").unwrap()[0];
        assert!(p.s.animations.is_playing(id));
        p.execute(&mut h, "fadeout first")?;
        assert!(!p.s.animations.is_playing(id));
        assert!(h.scene.get(p.id, id).is_none());
        p.execute(&mut h, "button second 12 12 2 wait 10")?;
        assert_eq!(p.s.choices.targets("second").unwrap()[0], id);
        h.now = 60;
        p.poll_animations(&mut h)?;
        let paint = serde_json::to_value(&h.scene.get(p.id, id).unwrap().paint)?;
        assert_eq!(paint["asset"], "Images/a.png");
        Ok(())
    }

    #[test]
    fn slot_excludes_menu_observers_and_reuses_only_unoccupied_channels() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, "soundEffect ui_beep a.ogg")?;
        p.execute(&mut h, "screenSpaceStart story")?;
        p.execute(&mut h, "bgm sound.ogg repeat")?;
        p.audio.poll(&mut h)?;
        p.execute(&mut h, "pause .*")?;
        p.execute(&mut h, "play .* allScreenSpaces")?;
        assert_eq!(h.pauses, [(1, true), (1, false), (0, false)]);
        p.execute(&mut h, "temp_globalvar page = 1")?;
        p.execute(&mut h, "varChecker ui_watcher page wait 10")?;
        p.execute(&mut h, "noSaveRange ui_.*")?;
        p.execute(&mut h, "rollback_point")?;
        assert!(p.s.tracks.exists("ui_watcher"));
        p.execute(&mut h, "rollback")?;
        assert!(!p.s.tracks.exists("ui_watcher"));
        assert!(!p.s.channels.contains_key("ui_beep"));
        p.execute(&mut h, "soundEffect effect b.ogg")?;
        assert_eq!(p.s.channels["bgm"], 1);
        assert_eq!(p.s.channels["effect"], 0);
        Ok(())
    }
    #[test]
    fn inverse_and_layer_select_bitmap_groups_in_the_requested_space() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        for cmd in [
            "cg img1 a.png 0 0 4",
            "screenSpaceStart popup",
            "cg img2 b.png 0 0 5",
            r"inverse img\d left.right",
            "inverse img1, img2 up.down allScreenSpaces",
            r"layer img\d -1",
            r"layer2 img\d 2 allScreenSpaces",
        ] {
            p.execute(&mut h, cmd)?;
        }
        let get = |k: &str| h.scene.get(p.id, p.s.pictures[k].id).unwrap();
        assert_eq!(get("img1").transform.rotate_y, 0.);
        assert_eq!(get("img2").transform.rotate_y, std::f32::consts::PI);
        assert_eq!(get("img1").transform.rotate_x, std::f32::consts::PI);
        assert_eq!(get("img2").transform.rotate_x, std::f32::consts::PI);
        assert_eq!(get("img1").order[0], 6);
        assert_eq!(get("img2").order[0], 1);
        p.execute(&mut h, "clear allScreenSpaces")?;
        assert!(p.s.pictures.is_empty());
        Ok(())
    }
}
