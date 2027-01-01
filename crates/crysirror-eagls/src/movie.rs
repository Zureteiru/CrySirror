// SPDX-License-Identifier: MPL-2.0
//! Five DirectShow-style slots, 41d450 (open), 41d220 (state) and
//! 41cec0 (query). Decode queues and clocks live in the host.
use crate::registers::Registers;
use anyhow::{Result, bail, ensure};
use crysirror_core::{
    service::{HostServices, MediaInfo, MediaPhase, MediaRequest as Request},
    state::ClientId,
};
use serde_json::json;

#[derive(Debug, PartialEq)]
pub(crate) enum Movie {
    Close(u32),
    Open {
        slot: u32,
        name: String,
        rect: [i32; 4],
        volume: i32,
        plane: Option<u8>,
    },
    Control(u32, i32, bool),
    Seek(u32, u64),
    Position(u32, String),
    State(u32, String),
    Size(u32, String, String),
    Suspend(bool),
}

impl Movie {
    pub fn parse(id: u16, a: &[String], r: &Registers) -> Result<Self> {
        if id == 66 || id == 67 {
            return Ok(Self::Suspend(id == 66));
        }
        let slot = r.int(&a[0])? as u32;
        // 41d390 and 41d450 reject unsigned IDs above four before
        // looking up a player. 41cec0/41d050 report the same state as
        // a closed player. The size query 41d160 requires a valid ID.
        ensure!(id != 69 || slot < 5, "EAGLS video slot exceeds 4");
        Ok(match id {
            60 => Self::Close(slot),
            61 => {
                let name = r.string(&a[1])?;
                crate::file_name(&name)?;
                let rect = [r.int(&a[2])?, r.int(&a[3])?, r.int(&a[4])?, r.int(&a[5])?];
                let output = r.int(&a[7])?;
                let plane = (output >= 0)
                    .then(|| crate::scene::slot(output))
                    .transpose()?;
                let volume = r.int(&a[6])?;
                ensure!((0..=10000).contains(&volume), "invalid EAGLS movie volume");
                Self::Open {
                    slot,
                    name,
                    rect,
                    volume,
                    plane,
                }
            }
            62 => {
                let mode = r.int(&a[1])?;
                ensure!((1..=3).contains(&mode), "invalid EAGLS movie state");
                Self::Control(slot, mode, r.int(&a[2])? != 0)
            }
            // The x86 setter truncates to whole seconds before the x87 load.
            64 => Self::Seek(slot, r.int(&a[1])?.max(0) as u64 / 1000 * 1000),
            65 => Self::Position(slot, a[1].clone()),
            68 => Self::State(slot, a[1].clone()),
            69 => Self::Size(slot, a[1].clone(), a[2].clone()),
            _ => bail!("unsupported EAGLS movie operation {id}"),
        })
    }
}

struct Film {
    asset: String,
    rect: [i32; 4],
    gain: f32,
    surface: String,
    state: i32,
    looping: bool,
    shown: bool,
    plane: Option<u8>,
    attached: bool,
}

#[derive(Default)]
pub(crate) struct Movies {
    slots: [Option<Film>; 5],
    suspended: bool,
    loading: bool,
}

impl Movies {
    // 41d630 reports the dimensions of a video surface through the Gra
    // slot. Defer binding until the first frame has actually been published.
    pub fn sync_planes(
        &mut self,
        host: &dyn HostServices,
        c: ClientId,
        scene: &mut crate::scene::Scene,
    ) -> Result<bool> {
        let mut dirty = false;
        for (id, item) in self.slots.iter_mut().enumerate() {
            let Some(film) = item else {
                continue;
            };
            let Some(slot) = film.plane else {
                continue;
            };
            if film.attached && film.state == 2 {
                scene.drop_image(&film.surface);
                film.attached = false;
                dirty = true;
            }
            if !film.attached && film.state == 1 && !self.suspended {
                let info = host.media_info(c, id as u32 + 1)?;
                if let Some(size) = info
                    .size
                    .filter(|_| info.published_frames > 0 && info.phase == MediaPhase::Playing)
                {
                    scene.picture(
                        slot,
                        film.asset.trim_start_matches("movie/").into(),
                        film.surface.clone(),
                        size,
                    )?;
                    film.attached = true;
                    dirty = true;
                }
            }
        }
        Ok(dirty)
    }
    pub fn detach(&mut self, scene: &mut crate::scene::Scene, action: Option<&Movie>) -> bool {
        let mut dirty = false;
        for (i, item) in self.slots.iter_mut().enumerate() {
            let Some(film) = item else {
                continue;
            };
            if !film.attached {
                continue;
            }
            let remove = match action {
                None => true,
                Some(Movie::Open { slot, .. } | Movie::Close(slot)) => *slot == i as u32,
                Some(Movie::Control(slot, mode, repeat)) => {
                    *slot == i as u32 && (*mode == 2 || (*mode == 1 && film.looping != *repeat))
                }
                _ => false,
            };
            if remove {
                scene.drop_image(&film.surface);
                film.attached = false;
                dirty = true;
            }
        }
        dirty
    }
    pub fn active(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }
    pub fn loading(&self) -> bool {
        self.loading
    }
    fn hide(h: &mut dyn HostServices, c: ClientId, i: u32, film: &mut Film) -> Result<()> {
        if film.shown {
            h.submit_engine(
                c,
                1,
                &serde_json::to_vec(&json!({"layers":[{"op":"remove","id":300+i}]}))?,
            )?;
            film.shown = false;
        }
        Ok(())
    }
    fn remove(&mut self, h: &mut dyn HostServices, c: ClientId, i: u32) -> Result<()> {
        if let Some(Some(film)) = self.slots.get_mut(i as usize) {
            Self::hide(h, c, i, film)?;
            h.media_request(c, Request::Remove { id: i + 1 })?;
            self.slots[i as usize] = None;
        }
        Ok(())
    }
    pub fn shutdown(&mut self, h: &mut dyn HostServices, c: ClientId) -> Result<()> {
        for i in 0..5 {
            self.remove(h, c, i)?;
        }
        Ok(())
    }
    fn play(h: &mut dyn HostServices, c: ClientId, i: u32, film: &mut Film) -> Result<()> {
        let surface = h.media_request(
            c,
            Request::Play {
                id: i + 1,
                asset: film.asset.clone(),
                looping: film.looping,
                audio: true,
                gain: film.gain,
            },
        )?;
        film.surface = surface.relative().into();
        Ok(())
    }
    pub fn poll(&mut self, h: &mut dyn HostServices, c: ClientId) -> Result<bool> {
        self.loading = false;
        for (i, item) in self.slots.iter_mut().enumerate() {
            let Some(film) = item else { continue };
            let info = h.media_info(c, i as u32 + 1)?;
            match info.phase {
                MediaPhase::Failed => bail!("EAGLS movie decode failed for {}", film.asset),
                MediaPhase::Loading => {
                    self.loading = true;
                    continue;
                }
                MediaPhase::Stopped | MediaPhase::Ended => {
                    film.state = 2;
                    Self::hide(h, c, i as u32, film)?;
                    continue;
                }
                MediaPhase::Playing => {}
            }
            if film.plane.is_none()
                && !film.shown
                && film.state == 1
                && !self.suspended
                && info.published_frames > 0
            {
                let Some([w, hgt]) = info.size else { continue };
                let [x, y, width, height] = film.rect;
                let rect = [
                    x,
                    y,
                    if width > 0 { width } else { w as i32 },
                    if height > 0 { height } else { hgt as i32 },
                ];
                let ops = json!({"layers":[{"op":"put","layer":{"id":300+i,"order":[2,i],"rect":rect,
                    "paint":{"kind":"image","asset":film.surface}}}]});
                h.submit_engine(c, 1, &serde_json::to_vec(&ops)?)?;
                film.shown = true;
            }
        }
        Ok(!self.loading)
    }
    fn film(&self, i: u32) -> Option<&Film> {
        self.slots.get(i as usize)?.as_ref()
    }
    fn info(&self, h: &dyn HostServices, c: ClientId, i: u32) -> Result<Option<MediaInfo>> {
        Ok(if self.film(i).is_some() {
            Some(h.media_info(c, i + 1)?)
        } else {
            None
        })
    }
    pub fn apply(
        &mut self,
        h: &mut dyn HostServices,
        c: ClientId,
        r: &mut Registers,
        m: Movie,
    ) -> Result<()> {
        use Movie::*;
        match m {
            Close(i) => self.remove(h, c, i)?,
            Open {
                slot: i,
                name,
                rect,
                volume,
                plane,
            } => {
                if i as usize >= self.slots.len() {
                    return Ok(());
                }
                self.remove(h, c, i)?;
                let mut film = Film {
                    asset: format!("movie/{name}"),
                    rect,
                    gain: volume as f32 / 10000.,
                    plane,
                    attached: false,
                    surface: String::new(),
                    state: 2,
                    looping: false,
                    shown: false,
                };
                Self::play(h, c, i, &mut film)?;
                self.slots[i as usize] = Some(film);
                self.loading = true;
                h.media_request(c, Request::Pause { id: i + 1 })?;
            }
            Control(i, mode, repeat) => {
                let Some(Some(film)) = self.slots.get_mut(i as usize) else {
                    // 41d220 has no effect on a closed player.
                    return Ok(());
                };
                let id = i + 1;
                if mode == 1 && repeat != film.looping {
                    Self::hide(h, c, i, film)?;
                    film.looping = repeat;
                    Self::play(h, c, i, film)?;
                    self.loading = true;
                } else if mode == 1
                    && matches!(
                        h.media_info(c, id)?.phase,
                        MediaPhase::Ended | MediaPhase::Stopped
                    )
                {
                    h.media_request(c, Request::Seek { id, position_ms: 0 })?;
                }
                film.state = mode;
                h.media_request(
                    c,
                    if mode == 1 && !self.suspended {
                        Request::Resume { id }
                    } else {
                        Request::Pause { id }
                    },
                )?;
                if mode == 2 {
                    Self::hide(h, c, i, film)?;
                    h.media_request(c, Request::Seek { id, position_ms: 0 })?;
                }
            }
            Seek(i, position_ms) => {
                if self.film(i).is_some() {
                    h.media_request(
                        c,
                        Request::Seek {
                            id: i + 1,
                            position_ms,
                        },
                    )?;
                }
            }
            Position(i, key) => r.put(
                &key,
                self.info(h, c, i)?.map_or(-1, |v| v.position_ms as i32),
            )?,
            State(i, key) => r.put(&key, self.film(i).map_or(4, |f| f.state))?,
            Size(i, x, y) => {
                let [w, hgt] = self
                    .info(h, c, i)?
                    .and_then(|info| info.size)
                    .map_or([-1, -1], |a| a.map(|v| v as i32));
                r.put(&x, w)?;
                r.put(&y, hgt)?;
            }
            Suspend(on) => {
                for (i, item) in self.slots.iter().enumerate() {
                    if item.as_ref().is_some_and(|f| f.state == 1) {
                        let id = i as u32 + 1;
                        h.media_request(
                            c,
                            if on {
                                Request::Pause { id }
                            } else {
                                Request::Resume { id }
                            },
                        )?;
                    }
                }
                self.suspended = on;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{
        Error, Result as CoreResult,
        path::{Mount, VfsPath},
        service::FileSystem,
        state::Command,
    };

    struct Host {
        log: Vec<&'static str>,
        phase: MediaPhase,
        published_frames: u64,
    }
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
            Err(Error::NotFound)
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
            Err(Error::ReadOnly)
        }
    }
    impl HostServices for Host {
        fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            0
        }
        fn media_request(&mut self, c: ClientId, req: Request) -> CoreResult<VfsPath> {
            assert_eq!(c, ClientId(7));
            self.log.push(match req {
                Request::Play {
                    id: 1, asset, gain, ..
                } => {
                    assert_eq!(asset, "movie/sample.mpg");
                    assert_eq!(gain, 0.5);
                    "play"
                }
                Request::Resume { id: 1 } => "resume",
                Request::Pause { id: 1 } => "pause",
                Request::Seek {
                    id: 1,
                    position_ms: 1000,
                } => "seek",
                Request::Remove { id: 1 } => "remove",
                _ => panic!("unexpected media request {req:?}"),
            });
            VfsPath::new(Mount::Asset, "__surface/1")
        }
        fn media_info(&self, c: ClientId, id: u32) -> CoreResult<MediaInfo> {
            assert_eq!((c, id), (ClientId(7), 1));
            Ok(MediaInfo {
                phase: self.phase,
                position_ms: 25,
                published_frames: self.published_frames,
                paused: false,
                frame_ms: 40,
                size: Some([320, 240]),
                duration_ms: Some(500),
            })
        }
        fn submit_engine(&mut self, c: ClientId, schema: u32, data: &[u8]) -> CoreResult<()> {
            assert_eq!((c, schema), (ClientId(7), 1));
            let msg: serde_json::Value = serde_json::from_slice(data).unwrap();
            let op = &msg["layers"][0];
            if op["op"] == "put" {
                assert!(self.published_frames > 0);
                assert_eq!(op["layer"]["paint"]["asset"], "__surface/1");
                self.log.push("show");
            } else {
                assert_eq!(op["op"], "remove");
                self.log.push("hide");
            }
            Ok(())
        }
    }

    #[test]
    fn only_published_movies_reach_the_scene_and_hide_before_release() -> Result<()> {
        let c = ClientId(7);
        let mut host = Host {
            log: vec![],
            phase: MediaPhase::Loading,
            published_frames: 0,
        };
        let mut regs = Registers::default();
        regs.declare("_v", 0)?;
        let mut films = Movies::default();
        let mut run = |films: &mut Movies, h: &mut Host, id, fields: &str| -> Result<()> {
            let a: Vec<String> = fields.split(',').map(str::to_string).collect();
            let op = Movie::parse(id, &a, &regs)?;
            films.apply(h, c, &mut regs, op)
        };
        run(
            &mut films,
            &mut host,
            61,
            "0,\"sample.mpg\",0,0,320,240,5000,-1",
        )?;
        run(&mut films, &mut host, 60, "5")?;
        run(&mut films, &mut host, 60, "-1")?;
        run(&mut films, &mut host, 62, "4,1,0")?;
        run(&mut films, &mut host, 64, "5,1000")?;
        run(&mut films, &mut host, 65, "5,_v[7]")?;
        run(&mut films, &mut host, 68, "-1,_v[8]")?;
        assert!(run(&mut films, &mut host, 69, "5,_v[9],_v[10]").is_err());
        assert!(films.active());
        assert!(!films.poll(&mut host, c)?);
        host.phase = MediaPhase::Playing;
        run(&mut films, &mut host, 62, "0,1,0")?;
        assert!(films.poll(&mut host, c)?);
        assert_eq!(host.log, ["play", "pause", "resume"]);
        host.published_frames = 1;
        films.poll(&mut host, c)?;
        run(&mut films, &mut host, 64, "0,1500")?;
        run(&mut films, &mut host, 65, "0,_v")?;
        run(&mut films, &mut host, 66, "")?;
        run(&mut films, &mut host, 67, "")?;
        run(&mut films, &mut host, 68, "0,_v[1]")?;
        run(&mut films, &mut host, 69, "0,_v[2],_v[3]")?;
        run(&mut films, &mut host, 60, "0")?;
        run(&mut films, &mut host, 68, "0,_v[4]")?;
        run(&mut films, &mut host, 69, "0,_v[5],_v[6]")?;
        assert_eq!(
            host.log,
            [
                "play", "pause", "resume", "show", "seek", "pause", "resume", "hide", "remove"
            ]
        );
        assert!(!films.active());
        for (i, v) in [25, 1, 320, 240, 4, -1, -1, -1, 4].into_iter().enumerate() {
            assert_eq!(regs.int(&format!("_v[{i}]"))?, v);
        }
        Ok(())
    }
    #[test]
    fn plane_movie_binds_published_frames_only() -> Result<()> {
        let mut host = Host {
            log: vec![],
            phase: MediaPhase::Playing,
            published_frames: 0,
        };
        let c = ClientId(7);
        let mut regs = Registers::default();
        let mut films = Movies::default();
        let mut scene = crate::scene::Scene::new([800, 600]);
        let a = "0,\"sample.mpg\",0,0,0,0,5000,35"
            .split(',')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let m = Movie::parse(61, &a, &regs)?;
        films.apply(&mut host, c, &mut regs, m)?;
        films.apply(&mut host, c, &mut regs, Movie::Control(0, 1, false))?;
        assert!(!films.sync_planes(&host, c, &mut scene)?);
        assert!(scene.source(35).is_none());
        host.published_frames = 1;
        films.poll(&mut host, c)?;
        assert!(films.sync_planes(&host, c, &mut scene)?);
        assert_eq!(scene.source(35), Some(("__surface/1", [320, 240])));
        assert!(films.detach(&mut scene, Some(&Movie::Close(0))));
        assert!(scene.source(35).is_none());
        films.shutdown(&mut host, c)?;
        assert_eq!(host.log, ["play", "pause", "resume", "remove"]);
        Ok(())
    }
}
