// SPDX-License-Identifier: MPL-2.0
//! Worker-owned playback of caller-supplied scene resources. This is a scene
//! component. No title script, camera input context or model is fabricated.
//! The caller supplies the clock rate, selected tracks, bindings and input.
mod animation;
mod route;

use crate::{CameraBank, CameraRecord, GroundMap, Model, ModelInstance, tracks::Tracks};
use anyhow::{Context, Result, ensure};
use crysirror_core::service::InputFrame;
use crysirror_image::ImageSurface;
use crysirror_puppet::cpu_snapshot::SnapshotTexture;
use crysirror_scene::primitive_scene::{Lens, Light, Material, Primitive, Scene, Transform};
use glam::Vec3;
use route::Walk;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub struct Actor {
    name: Arc<[u8]>,
    pub animation: ModelInstance,
    pub position: Vec3,
    pub texture: Option<SnapshotTexture>,
    pub manual_pattern: Option<u32>,
    pub color: [u8; 3],
    pub lit: bool,
    walk: Option<Walk>,
    material: Option<usize>,
    atlas: Option<usize>,
}
impl Actor {
    /// Decode a caller-resolved loose image via the shared bounded decoder.
    pub fn load_texture(&mut self, bytes: &[u8]) -> Result<()> {
        let image = crysirror_image::decode_standard(bytes)?;
        self.texture = Some(SnapshotTexture {
            size: [image.width, image.height],
            rgba: image.rgba.into(),
        });
        Ok(())
    }
    pub fn walk(&mut self, map: Arc<GroundMap>, from: usize, to: usize, speed: f64) -> Result<()> {
        let walk = Walk::new(map.clone(), from, to, speed)?;
        self.position = map.nodes()[from].position;
        self.walk = Some(walk);
        Ok(())
    }
    pub fn walking(&self) -> bool {
        self.walk.is_some()
    }
}

#[derive(Clone)]
struct Lamp {
    name: Arc<[u8]>,
    base: Light,
    track: Option<usize>,
}

#[derive(Clone)]
pub struct Stage {
    actors: Vec<Actor>,
    lights: Vec<Lamp>,
    tracks: Arc<Tracks>,
    rate: u32,
    elapsed: Duration,
    pub lens: Lens,
    pub depth: [f32; 2],
    pub camera: CameraRecord,
    pub presets: CameraBank,
    pub editing_camera: bool,
    pub clear: [u8; 4],
    pub paused: bool,
}

pub struct Frame {
    pub scene: Scene,
    pub materials: Vec<Material>,
    pub elapsed: Duration,
}
impl Frame {
    pub fn render(&self, size: [u32; 2], check: &dyn Fn() -> Result<()>) -> Result<ImageSurface> {
        self.scene
            .render_with_materials(size, &self.materials, check)
    }
}

impl Stage {
    /// Start from an explicitly selected preset in a native camera file.
    pub fn from_camera_bank(
        bytes: &[u8],
        index: usize,
        lens: Lens,
        depth: [f32; 2],
        rate: u32,
    ) -> Result<Self> {
        let mut bank = CameraBank::load(bytes)?;
        let camera = bank
            .select(index)
            .context("ILLUSION camera preset out of range")?;
        let mut stage = Self::new(camera, lens, depth, rate)?;
        stage.presets = bank;
        Ok(stage)
    }
    pub fn new(camera: CameraRecord, lens: Lens, depth: [f32; 2], rate: u32) -> Result<Self> {
        ensure!(rate > 0, "missing ILLUSION scene tick rate");
        camera.view(lens, depth[0], depth[1])?;
        Ok(Self {
            actors: vec![],
            lights: vec![],
            tracks: Arc::default(),
            rate,
            elapsed: Duration::ZERO,
            lens,
            depth,
            camera,
            presets: CameraBank::default(),
            editing_camera: false,
            clear: [0; 4],
            paused: false,
        })
    }
    pub fn add_actor(&mut self, name: &[u8], model: Arc<Model>) -> Result<&mut Actor> {
        ensure!(
            !name.is_empty() && name.len() <= 1024 && self.actors.len() < 512,
            "invalid ILLUSION actor"
        );
        ensure!(
            !self.actors.iter().any(|a| a.name.as_ref() == name),
            "duplicate ILLUSION actor"
        );
        self.actors.push(Actor {
            name: name.into(),
            animation: ModelInstance::new(model),
            position: Vec3::ZERO,
            texture: None,
            manual_pattern: None,
            color: [255; 3],
            lit: false,
            walk: None,
            material: None,
            atlas: None,
        });
        Ok(self.actors.last_mut().unwrap())
    }
    pub fn actor(&self, name: &[u8]) -> Option<&Actor> {
        self.actors.iter().find(|a| a.name.as_ref() == name)
    }
    pub fn actor_mut(&mut self, name: &[u8]) -> Option<&mut Actor> {
        self.actors.iter_mut().find(|a| a.name.as_ref() == name)
    }
    pub fn add_light(&mut self, name: &[u8], base: Light) -> Result<()> {
        ensure!(
            !name.is_empty() && name.len() <= 1024 && self.lights.len() < 32,
            "invalid ILLUSION light"
        );
        ensure!(
            base.intensity.is_finite() && base.direction.is_none_or(|d| Vec3::from(d).is_finite()),
            "invalid light properties"
        );
        ensure!(
            !self.lights.iter().any(|a| a.name.as_ref() == name),
            "duplicate ILLUSION light"
        );
        self.lights.push(Lamp {
            name: name.into(),
            base,
            track: None,
        });
        Ok(())
    }

    /// The caller chooses which sets are active. Reject ambiguous names and
    /// missing targets before replacing any live binding or resetting time.
    pub fn bind(&mut self, selected: Tracks) -> Result<()> {
        let mut staged = self.clone();
        for actor in &mut staged.actors {
            actor.material = None;
            actor.atlas = None;
        }
        for lamp in &mut staged.lights {
            lamp.track = None;
        }
        for (i, t) in selected.materials.iter().enumerate() {
            animation::ordered(&t.data, |k| k.time)?;
            let actor = staged
                .actor_mut(&t.target)
                .context("unknown material target")?;
            ensure!(
                actor.material.replace(i).is_none(),
                "multiple active material tracks"
            );
        }
        for (i, t) in selected.textures.iter().enumerate() {
            let actor = staged
                .actor_mut(&t.target)
                .context("unknown texture target")?;
            let texture = actor.texture.as_ref().context("missing texture atlas")?;
            texture.validate()?;
            t.data.pattern(0, actor.manual_pattern)?;
            ensure!(
                actor.atlas.replace(i).is_none(),
                "multiple active texture tracks"
            );
        }
        for (i, t) in selected.lights.iter().enumerate() {
            animation::ordered(&t.data, |k| k.time)?;
            let lamp = staged
                .lights
                .iter_mut()
                .find(|a| a.name.as_ref() == t.target.as_slice())
                .context("unknown light target")?;
            ensure!(
                lamp.track.replace(i).is_none(),
                "multiple active light tracks"
            );
        }
        staged.tracks = Arc::new(selected);
        staged.elapsed = Duration::ZERO;
        *self = staged;
        Ok(())
    }

    /// Advance atomically. The returned scene is independent of subsequent
    /// playback. A failure never consumes time, camera input or a waypoint.
    pub fn step(&mut self, delta: Duration, input: InputFrame) -> Result<Frame> {
        self.step_with(delta, input, Ok)
    }

    /// Commit only after the host accepts the frame. A cancelled render or
    /// a full output queue can retry the same input and elapsed time.
    pub fn step_with<T>(
        &mut self,
        delta: Duration,
        input: InputFrame,
        accept: impl FnOnce(Frame) -> Result<T>,
    ) -> Result<T> {
        let mut pending = self.clone();
        let result = accept(pending.advance(delta, input)?)?;
        *self = pending;
        Ok(result)
    }

    fn advance(&mut self, delta: Duration, input: InputFrame) -> Result<Frame> {
        let delta = if self.paused { Duration::ZERO } else { delta };
        self.elapsed = self
            .elapsed
            .checked_add(delta)
            .context("ILLUSION scene time overflow")?;
        let nanos = self.elapsed.as_nanos() * u128::from(self.rate);
        let tick = u64::try_from(nanos / 1_000_000_000)?;
        let at = nanos as f64 / 1_000_000_000.;
        if self.editing_camera
            && !self.paused
            && let Some(cam) = self.presets.handle_input(input, self.camera)?
        {
            self.camera = cam;
        }
        let camera = self.camera.view(self.lens, self.depth[0], self.depth[1])?;
        let lights = self
            .lights
            .iter()
            .map(|lamp| {
                lamp.track.map_or(lamp.base, |i| {
                    animation::light(&self.tracks.lights[i].data, at, lamp.base)
                })
            })
            .collect();
        let mut objects = Vec::with_capacity(self.actors.len());
        let mut materials = Vec::with_capacity(self.actors.len());
        for actor in &mut self.actors {
            if let Some(walk) = actor.walk.as_mut() {
                let (pos, done) = walk.advance(delta)?;
                actor.position = pos;
                if done {
                    actor.walk = None;
                }
            }
            ensure!(actor.position.is_finite(), "invalid ILLUSION position");
            let pos = actor.position;
            let mut object = Primitive {
                shape: actor.animation.step(delta)?,
                chain: vec![Transform {
                    position: [pos.x, pos.y, -pos.z],
                    rotation: [0.; 3],
                    scale: [1.; 3],
                }],
                texture: actor.texture.clone(),
                color: actor.color,
                opacity: 1.,
                lit: actor.lit,
            };
            let material = actor.material.map_or_else(Material::default, |i| {
                animation::material(&self.tracks.materials[i].data, at, &mut object)
            });
            if let Some(i) = actor.atlas {
                self.tracks.textures[i]
                    .data
                    .apply(&mut object, tick, actor.manual_pattern)?;
            }
            objects.push(object);
            materials.push(material);
        }
        Ok(Frame {
            scene: Scene {
                camera,
                objects,
                lights,
                clear: self.clear,
            },
            materials,
            elapsed: self.elapsed,
        })
    }
}
