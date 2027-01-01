// SPDX-License-Identifier: MPL-2.0
//! 0SNMAIN-001 supplies one movie asset. Battle scripts use 104(bound, &out)
//! as an additive roll. Their original PRNG/seed and endpoint convention have
//! not been identified. Use the shared deterministic signed-remainder stream.
use super::*;
use crysirror_core::{
    random::Mt19937,
    service::{MediaPhase, MediaRequest},
};

const VIDEO: u32 = 1;
const LAYER: u32 = 0x7800;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Movie {
    // Host surfaces cannot survive a save. Active playback blocks snapshots.
    #[serde(skip)]
    surface: Option<(String, bool)>,
    stream: Option<(Vec<u32>, usize)>,
}
impl Movie {
    pub(super) fn active(&self) -> bool {
        self.surface.is_some()
    }
    fn random(&self) -> Result<Mt19937> {
        let Some((words, cursor)) = &self.stream else {
            return Ok(Mt19937::new(5489));
        };
        let state = words
            .as_slice()
            .try_into()
            .context("invalid LikeC random stream size")?;
        Ok(Mt19937::from_state(state, *cursor)?)
    }
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(!self.active(), "SNX movie is active");
        if self.stream.is_some() {
            self.random()?;
        }
        Ok(())
    }
}

impl Vm {
    pub(super) fn movie_call(&mut self, h: &mut dyn HostServices, op: u32) -> Result<()> {
        match (op, self.state.stack.as_slice()) {
            (101, [Operand::Str(offset)]) => {
                ensure!(!self.state.movie.active(), "SNX movie already playing");
                let script = self.script.as_ref().context("missing SNX movie script")?;
                let asset = dispatch::asset(self.state.strings.view(script), *offset)?;
                let surface = h.media_request(
                    self.id,
                    MediaRequest::Play {
                        id: VIDEO,
                        asset: asset.relative().into(),
                        looping: false,
                        audio: true,
                        gain: 1.,
                    },
                )?;
                self.state.movie.surface = Some((surface.relative().into(), false));
            }
            (104, [bound, Operand::Ref(dest)]) => {
                dest.numeric()?;
                self.state.regs.can_write(*dest)?;
                let limit = bound.int()? as i32;
                let mut rng = self.state.movie.random()?;
                let value = rng.signed_remainder(limit);
                self.state.regs.store(*dest, Operand::Int(value as u32))?;
                let (words, cursor) = rng.state();
                self.state.movie.stream = Some((words.to_vec(), cursor));
            }
            _ => bail!("invalid SNX SYS {op} media/random operands"),
        }
        Ok(())
    }
    fn end_movie(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some((_, shown)) = &mut self.state.movie.surface {
            if *shown {
                dispatch::submit(h, self.id, json!({"layers":[{"op":"remove","id":LAYER}]}))?;
                *shown = false;
            }
            h.media_request(self.id, MediaRequest::Remove { id: VIDEO })?;
            self.state.movie.surface = None;
        }
        Ok(())
    }
    pub(super) fn poll_movie(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<Option<VmYield>> {
        if !self.state.movie.active() {
            return Ok(None);
        }
        let pressed = input.buttons_pressed | (input.buttons_down & !self.state.held);
        self.state.held = input.buttons_down;
        if pressed & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT | buttons::ESCAPE) != 0
        {
            self.end_movie(h)?;
            return Ok(Some(VmYield::BudgetExhausted));
        }
        let result = (|| -> Result<bool> {
            let info = h.media_info(self.id, VIDEO)?;
            ensure!(info.phase != MediaPhase::Failed, "SNX movie decode failed");
            if info.phase == MediaPhase::Stopped {
                return Ok(true);
            }
            let (surface, shown) = self.state.movie.surface.as_mut().unwrap();
            if !*shown && info.published_frames > 0 {
                let [w, height] = self.config.canvas;
                dispatch::submit(
                    h,
                    self.id,
                    json!({"layers":[{"op":"put","layer":{
                        "id":LAYER,"order":[4,LAYER],"rect":[0,0,w,height],
                        "paint":{"kind":"image","asset":surface,"tint":[255,255,255,255]}
                    }}]}),
                )?;
                *shown = true;
                return Ok(false);
            }
            ensure!(
                *shown || info.phase != MediaPhase::Ended,
                "SNX movie ended before first frame"
            );
            Ok(info.phase == MediaPhase::Ended)
        })();
        match result {
            Ok(false) => {}
            Ok(true) => self.end_movie(h)?,
            Err(error) => {
                let _ = self.end_movie(h);
                return Err(error);
            }
        }
        Ok(Some(VmYield::BudgetExhausted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cpu::Address, tests::program};
    use crysirror_core::{
        Result as Io,
        service::{FileSystem, MediaInfo},
        state::Command,
    };

    struct Host {
        phase: MediaPhase,
        events: Vec<&'static str>,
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
        fn now_ms(&self) -> u64 {
            0
        }
        fn media_info(&self, _: ClientId, id: u32) -> Io<MediaInfo> {
            assert_eq!(id, VIDEO);
            Ok(MediaInfo {
                phase: self.phase,
                position_ms: 0,
                published_frames: u64::from(self.phase != MediaPhase::Loading),
                paused: false,
                frame_ms: 40,
                size: Some([800, 600]),
                duration_ms: None,
            })
        }
        fn media_request(&mut self, _: ClientId, request: MediaRequest) -> Io<VfsPath> {
            self.events.push(match request {
                MediaRequest::Play {
                    id: VIDEO,
                    asset,
                    audio: true,
                    looping: false,
                    ..
                } if asset == "opening.mpg" => "play",
                MediaRequest::Remove { id: VIDEO } => "release",
                _ => panic!("unexpected movie request"),
            });
            VfsPath::new(Mount::Asset, "__surface/1")
        }
        fn submit_engine(&mut self, _: ClientId, _: u32, bytes: &[u8]) -> Io<()> {
            let batch = serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
            let op = &batch["layers"][0];
            self.events.push(match op["op"].as_str() {
                Some("put") => {
                    assert_eq!(op["layer"]["paint"]["asset"], "__surface/1");
                    "show"
                }
                Some("remove") => "hide",
                _ => panic!("invalid movie layer"),
            });
            Ok(())
        }
    }

    #[test]
    fn first_frame_fence_and_surface_retirement() -> Result<()> {
        let mut h = Host {
            phase: MediaPhase::Loading,
            events: vec![],
        };
        let mut p = program(
            &[[17, 2, 0], [13, 101, 0], [12, 0, 0], [0, 0, 0]],
            &[b"opening.mpg\0"],
        )?;
        p.step(&mut h, InputFrame::default(), 8)?;
        assert!(p.snapshot().is_err());
        p.step(&mut h, InputFrame::default(), 8)?;
        assert_eq!(h.events, ["play"]);
        h.phase = MediaPhase::Playing;
        p.step(&mut h, InputFrame::default(), 8)?;
        h.phase = MediaPhase::Ended;
        p.step(&mut h, InputFrame::default(), 8)?;
        assert_eq!(h.events, ["play", "show", "hide", "release"]);
        assert_eq!(p.step(&mut h, InputFrame::default(), 8)?, VmYield::Halted);
        Ok(())
    }
    #[test]
    fn movie_skip_before_first_frame_and_decode_failure_release_once() -> Result<()> {
        let mut h = Host {
            phase: MediaPhase::Loading,
            events: vec![],
        };
        let mut p = program(&[[0, 0, 0]], &[b"opening.mpg\0"])?;
        p.state.stack = vec![Operand::Str(0)];
        p.movie_call(&mut h, 101)?;
        p.poll_movie(
            &mut h,
            InputFrame {
                buttons_pressed: buttons::ESCAPE,
                ..Default::default()
            },
        )?;
        assert_eq!(h.events, ["play", "release"]);
        p.movie_call(&mut h, 101)?;
        h.phase = MediaPhase::Failed;
        assert!(p.poll_movie(&mut h, InputFrame::default()).is_err());
        assert!(!p.state.movie.active());
        assert_eq!(h.events, ["play", "release", "play", "release"]);
        Ok(())
    }
    #[test]
    fn additive_battle_roll_checks_destination_and_restores_stream() -> Result<()> {
        let mut h = Host {
            phase: MediaPhase::Loading,
            events: vec![],
        };
        let mut p = program(
            &[
                [17, 0, 100],
                [16, 3, 0],
                [13, 104, 0],
                [12, 0, 0],
                [0, 0, 0],
            ],
            &[],
        )?;
        let dest = Address { bank: 3, index: 3 };
        p.step(&mut h, InputFrame::default(), 4)?;
        let save = p.snapshot()?;
        assert!(p.state.regs.get(dest)?.int()? < 100);
        let roll = |p: &mut Vm, h: &mut Host| -> Result<u32> {
            p.state.stack = vec![Operand::Int(400), Operand::Ref(dest)];
            p.movie_call(h, 104)?;
            p.state.regs.get(dest)?.int()
        };
        let next = roll(&mut p, &mut h)?;
        p.restore(&save)?;
        assert_eq!(next, roll(&mut p, &mut h)?);
        p.state.stack = vec![
            Operand::Int(10),
            Operand::Ref(Address { bank: 4, index: 0 }),
        ];
        assert!(p.movie_call(&mut h, 104).is_err());
        Ok(())
    }
}
