// SPDX-License-Identifier: MPL-2.0
use super::fixture;
use crate::{
    CameraRecord, GroundMap, Model,
    stage::{Frame, Stage},
    tracks::{TextureMode, Tracks},
};
use anyhow::Result;
use crysirror_core::service::{InputFrame, buttons};
use crysirror_puppet::cpu_snapshot::SnapshotTexture;
use crysirror_scene::primitive_scene::{Lens, Light};
use std::{sync::Arc, time::Duration};

const MARKER: &str = r#"xof 0302txt 0032
Frame root {
 Mesh triangle {
  3; -0.5;-0.5;0;,0.5;-0.5;0;,0;0.5;0;;
  1;3;0,1,2;;
  MeshTextureCoords {3;0;0;,1;0;,0.5;1;;}
 }
}
AnimTicksPerSecond {10;}
AnimationSet raise {Animation { {root}
 AnimationKey {2;2;0;3;0,0,0;;,10;3;0,0.25,0;;; }
} }
"#;
const MAT: &str = r#"MaterialAnimationSet paint {
 MaterialAnimation fade {
  {marker}
  MaterialAnimationKey {
   0;
   1;0;0;1;;
   4;
   0;0;0;;
   0;0;0;;
  }
  MaterialAnimationKey {
   10;
   0;0;1;1;;
   8;
   0;0;0;;
   0;0;0;;
  }
 }
}
"#;
const LAMP: &str = r#"LightAnimationSet day {
 LightAnimation {
  {sky}
  LightAnimationKey {
   0;
   0;1;0;;
   1;;
   1;2;;
  }
  LightAnimationKey {
   10;
   0;0;1;;
   1;;
   1;2;;
  }
 }
}
"#;
const TILE: &str = r#"TextureAnimationSet atlas {
 TextureAnimation {
  {marker}
  1;
  2;
  1;
  0;
  0;
  1;
  5;
  0;
  0;
  0;
 }
}
"#;
fn scene(text: &str) -> Result<Stage> {
    let doc = format!("{MARKER}{text}");
    let model = Arc::new(Model::load(doc.as_bytes(), None)?);
    let mut s = Stage::new(
        CameraRecord([0., 0., 0., 0., 0., 0., -2.]),
        Lens::Perspective {
            degrees: 60.,
            aspect: 1.,
        },
        [0.1, 100.],
        10,
    )?;
    let a = s.add_actor(b"marker", model)?;
    a.lit = true;
    if text.contains("TextureAnimationSet") {
        a.texture = Some(SnapshotTexture {
            size: [2, 1],
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255].into(),
        });
    }
    s.add_light(
        b"sky",
        Light {
            color: [255; 3],
            direction: None,
            intensity: 1.,
        },
    )?;
    s.bind(Tracks::read(doc.as_bytes())?)?;
    Ok(s)
}
fn pixel(frame: &Frame) -> Result<[u8; 4]> {
    let image = frame.render([64, 64], &|| Ok(()))?;
    let at = (32 * 64 + 32) * 4;
    Ok(image.rgba[at..at + 4].try_into()?)
}
fn snapshot(stage: &mut Stage, ms: u64) -> Result<[u8; 4]> {
    pixel(&stage.step(Duration::from_millis(ms), InputFrame::default())?)
}

#[test]
fn material_keys_interpolate_in_rendered_output_and_hold_last_key() -> Result<()> {
    let mut s = scene(MAT)?;
    let first = s.step(Duration::ZERO, InputFrame::default())?;
    assert_eq!(pixel(&first)?, [255, 0, 0, 255]);
    assert_eq!(snapshot(&mut s, 500)?, [128, 0, 128, 255]);
    assert_eq!(snapshot(&mut s, 1000)?, [0, 0, 255, 255]);
    assert_eq!(pixel(&first)?, [255, 0, 0, 255]);
    Ok(())
}
#[test]
fn light_color_reaches_the_shared_shading_pass() -> Result<()> {
    let mut s = scene(LAMP)?;
    assert_eq!(snapshot(&mut s, 0)?, [0, 255, 0, 255]);
    assert_eq!(snapshot(&mut s, 500)?, [0, 128, 128, 255]);
    assert_eq!(snapshot(&mut s, 500)?, [0, 0, 255, 255]);
    Ok(())
}
#[test]
fn atlas_changes_sampled_pixels_at_exact_intervals() -> Result<()> {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let mut s = scene(TILE)?;
    assert_eq!(snapshot(&mut s, 499)?, red);
    assert_eq!(snapshot(&mut s, 1)?, green);
    assert_eq!(snapshot(&mut s, 500)?, red);
    let mut selected = Tracks::read(format!("{MARKER}{TILE}").as_bytes())?;
    selected.textures[0].data.mode = TextureMode::Once;
    s.bind(selected)?;
    assert_eq!(snapshot(&mut s, 2000)?, green);
    let mut manual = Tracks::read(format!("{MARKER}{TILE}").as_bytes())?;
    manual.textures[0].data.mode = TextureMode::Manual;
    s.bind(manual)?;
    s.actor_mut(b"marker").unwrap().manual_pattern = Some(1);
    assert_eq!(snapshot(&mut s, 0)?, green);
    s.actor_mut(b"marker").unwrap().manual_pattern = Some(0);
    assert_eq!(snapshot(&mut s, 0)?, red);
    Ok(())
}
#[test]
fn animation_route_camera_and_pause_share_one_frame_boundary() -> Result<()> {
    let mut s = scene(MAT)?;
    let map = Arc::new(GroundMap::parse(&fixture(4, 3))?);
    let actor = s.actor_mut(b"marker").unwrap();
    actor.animation.select(0, false, None)?;
    actor.walk(map.clone(), 0, 2, 1.)?;
    assert!(actor.walk(map, 2, 0, 1.).is_err());
    s.editing_camera = true;
    let alt = CameraRecord([0., 0., 0.5, 0., 0., 0., -2.]);
    s.presets.append(alt)?;
    let r = InputFrame {
        buttons_pressed: buttons::KEY_R,
        ..Default::default()
    };
    s.paused = true;
    assert_eq!(
        pixel(&s.step(Duration::from_secs(2), r)?)?,
        [255, 0, 0, 255]
    );
    assert_ne!(s.camera, alt);
    s.paused = false;
    let frame = s.step(Duration::from_millis(500), r)?;
    assert_eq!(s.camera, alt);
    assert_eq!(pixel(&frame)?, [128, 0, 128, 255]);
    let object = &frame.scene.objects[0];
    assert_eq!(object.chain[0].position, [0.5, 0., 0.]);
    let tri = object.shape.collision_triangles(&object.chain, false)?;
    assert_eq!(tri[0][0], [0., -0.375, 0.]);
    let actor = s.actor(b"marker").unwrap();
    assert!(actor.walking());
    let last = s.step(Duration::from_secs(4), Default::default())?;
    assert_eq!(last.scene.objects[0].chain[0].position, [2., 0., 0.]);
    assert!(!s.actor(b"marker").unwrap().walking());
    Ok(())
}
#[test]
fn failed_bind_and_failed_step_preserve_time_and_camera_input() -> Result<()> {
    let mut s = scene(TILE)?;
    let bad = Tracks::read(format!("{MARKER}{}", MAT.replace("{marker}", "{missing}")).as_bytes())?;
    assert!(s.bind(bad).is_err());
    let mut unsupported = Tracks::read(format!("{MARKER}{TILE}").as_bytes())?;
    unsupported.textures[0].data.mode = TextureMode::Random1;
    assert!(s.bind(unsupported).is_err());
    s.editing_camera = true;
    let saved = s.actor_mut(b"marker").unwrap().texture.take().unwrap();
    let store = InputFrame {
        buttons_pressed: buttons::KEY_S,
        ..Default::default()
    };
    assert!(s.step(Duration::from_millis(500), store).is_err());
    assert!(s.presets.records().is_empty());
    s.actor_mut(b"marker").unwrap().texture = Some(saved);
    assert_eq!(snapshot(&mut s, 0)?, [255, 0, 0, 255]);
    Ok(())
}

#[test]
fn caller_supplied_camera_model_and_texture_retry_cancelled_frames() -> Result<()> {
    let lens = Lens::Perspective {
        degrees: 60.,
        aspect: 1.,
    };
    let mut slots = crate::CameraBank::default();
    let first = CameraRecord([0., 0., 0., 0., 0., 0., -2.]);
    let second = CameraRecord([0., 0., 0., 0., 0., 0., -3.]);
    slots.append(first)?;
    slots.append(second)?;
    let bank = slots.encode();
    assert!(Stage::from_camera_bank(&bank, 2, lens, [0.1, 20.], 10).is_err());
    let mut s = Stage::from_camera_bank(&bank, 1, lens, [0.1, 20.], 10)?;
    s.editing_camera = true;
    let scene = format!("{MARKER}{TILE}");
    let actor = s.add_actor(b"marker", Arc::new(Model::load(scene.as_bytes(), None)?))?;
    let mut bmp = [0u8; 62];
    bmp[..2].copy_from_slice(b"BM");
    bmp[2] = 62;
    bmp[10] = 54;
    bmp[14] = 40;
    bmp[18] = 2;
    bmp[22] = 1;
    bmp[26] = 1;
    bmp[28] = 24;
    bmp[34] = 8;
    bmp[54..60].copy_from_slice(&[0, 0, 255, 0, 255, 0]);
    actor.load_texture(&bmp)?;
    assert!(actor.load_texture(&[0; 2]).is_err());
    s.bind(Tracks::read(scene.as_bytes())?)?;
    let r = InputFrame {
        buttons_pressed: buttons::KEY_R,
        ..Default::default()
    };
    let delta = Duration::from_millis(500);
    let cancelled = s.step_with(delta, r, |frame| {
        frame.render([64, 64], &|| anyhow::bail!("cancelled"))
    });
    assert_eq!(cancelled.err().unwrap().to_string(), "cancelled");
    assert_eq!(s.camera, second);
    assert_eq!(
        s.step_with(delta, r, |frame| pixel(&frame))?,
        [0, 255, 0, 255]
    );
    assert_eq!(s.camera, first);
    Ok(())
}
