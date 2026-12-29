// SPDX-License-Identifier: MPL-2.0
//! Films: those a task shows alone and those the story puts on its stage.
use super::{
    flip::Turn,
    scene::Look,
    world::{Request, World},
};
use crate::files::{Answer, Halt};
use anyhow::Result;
use crysirror_core::{
    service::{HostServices, MediaPhase, MediaRequest, MediaSourceOptions, buttons as b},
    state::ClientId,
};

/// The film of a task; those of the story have the numbers after it.
pub(crate) const TASK: u32 = 1;
pub(crate) const STORY: u32 = 2;

enum Stage {
    /// The picture under it fades in.
    Ground,
    Open,
    Running,
    /// The picture under it is all there is again.
    Close,
}

pub(crate) struct Film {
    back: String,
    name: String,
    volume: i32,
    stage: Stage,
    screen: Option<u32>,
}

/// A film that plays, as a drawing of the size it is to have.
pub(crate) struct Running {
    pub asset: String,
    pub looping: bool,
}

pub(crate) fn open(
    w: &World,
    h: &mut dyn HostServices,
    client: ClientId,
    id: u32,
    name: &str,
    looping: bool,
    gain: f32,
) -> Result<Option<Running>> {
    let Some((_, reader)) = w.files.names.open(name)? else {
        log::warn!("AZ System: no film {name}");
        return Ok(None);
    };
    let path = h.media_reader(client, id, reader, MediaSourceOptions { looping, audio: true, gain })?;
    Ok(Some(Running { asset: path.relative().to_owned(), looping }))
}

pub(crate) fn close(h: &mut dyn HostServices, client: ClientId, id: u32) -> Result<()> {
    h.media_request(client, MediaRequest::Remove { id })?;
    Ok(())
}

impl Film {
    pub fn new(back: String, name: String, volume: i32) -> Self {
        Self { back, name, volume, stage: Stage::Ground, screen: None }
    }
    /// One frame. Every change of picture waits for the one before.
    pub fn tick(&mut self, w: &mut World, h: &mut dyn HostServices, client: ClientId) -> Answer {
        let task = w.top();
        match self.stage {
            Stage::Ground => {
                let look = w.picture(&self.back)?.unwrap_or_else(|| Look::solid(w.size, [0; 3]));
                w.put(task, look, [0; 2], super::scene::FAR);
                w.turn(Turn { kind: 1, time: 500, ..Turn::default() })?;
                self.stage = Stage::Open;
            }
            Stage::Open => {
                let volume = self.volume.clamp(0, 100) as f32 / 100.0;
                match open(w, h, client, TASK, &self.name, false, volume)? {
                    Some(running) => {
                        let mut look = Look::solid(w.size, [0; 3]);
                        look.art[0].paint = serde_json::json!({"kind": "image", "asset": running.asset});
                        self.screen = Some(w.node(task, look));
                        self.stage = Stage::Running;
                    }
                    None => self.stage = Stage::Close,
                }
            }
            Stage::Running => {
                let info = h.media_info(client, TASK)?;
                let keys = b::MOUSE_LEFT | b::MOUSE_RIGHT | b::ENTER | b::SPACE;
                if let Some(screen) = self.screen
                    && info.published_frames > 0
                    && !w.stage.nodes[&screen].registered
                {
                    w.stage.show(screen, [0; 2], 0);
                }
                if !matches!(info.phase, MediaPhase::Loading | MediaPhase::Playing) || w.input.up(keys) {
                    if info.phase == MediaPhase::Failed {
                        log::warn!("AZ System: film {} failed", self.name);
                    }
                    self.stage = Stage::Close;
                    if let Some(screen) = self.screen {
                        w.stage.nodes.remove(&screen);
                    }
                    w.turn(Turn { kind: 1, time: 500, ..Turn::default() })?;
                }
            }
            Stage::Close => {
                close(h, client, TASK)?;
                w.requests.push_back(Request::Pop);
            }
        }
        Ok(())
    }
}

/// Frames of an `MPP` film: a header, then pictures with their lengths.
pub(crate) struct Strip {
    data: Vec<u8>,
    frames: Vec<(usize, usize)>,
    pub size: [i32; 2],
    /// Milliseconds of a frame.
    pub pace: u64,
}

impl Strip {
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        use anyhow::{Context, ensure};
        let word = |at: usize| -> Result<usize> {
            let bytes = data.get(at..at + 4).context("truncated MPP film")?;
            Ok(u32::from_le_bytes(bytes.try_into()?) as usize)
        };
        ensure!(data.starts_with(b"MPP\0"), "not an MPP film");
        let (pace, count) = (word(4)? as u64 / 1000, word(12)?);
        ensure!(count <= 1 << 16, "too many frames in an MPP film");
        let size = [word(16)? as i32, word(20)? as i32];
        let mut frames = vec![];
        let mut at = 25;
        for _ in 0..count {
            ensure!(data.get(at..at + 4) == Some(b"MPDC"), "broken frame in an MPP film");
            let length = word(at + 4)?;
            ensure!(data.len() - at - 8 >= length, "truncated MPP film");
            frames.push((at + 8, length));
            at += 8 + length;
        }
        ensure!(!frames.is_empty(), "MPP film without frames");
        Ok(Self { data, frames, size, pace: pace.max(1) })
    }
    pub fn count(&self) -> usize {
        self.frames.len()
    }
    pub fn picture(&self, frame: usize) -> Result<Vec<u8>> {
        let (at, length) = self.frames[frame.min(self.frames.len() - 1)];
        Ok(crysirror_formats_arc::images_c::azsystem_picture(&self.data[at..at + length])?.rgba.to_vec())
    }
}

/// Waits for a film's file as other files are waited for.
pub(crate) fn strip(w: &mut World, name: &str) -> Answer<Option<Strip>> {
    let bytes = match w.files.bytes(name) {
        Err(Halt::Wait) => return Err(Halt::Wait),
        found => found?,
    };
    Ok(bytes.map(|bytes| Strip::parse(bytes.to_vec())).transpose()?)
}
