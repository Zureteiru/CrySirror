// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::player::{Output, State};
use crysirror_core::service::{InputFrame, buttons as b};

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|n| n.to_le_bytes()).collect()
}
pub(crate) fn node(id: u32, next: u32, op: u32, text: &[u8]) -> Vec<u8> {
    let mut v = words(&[id, 0, 0, op]);
    v.resize(144, 0);
    v.extend(words(&[next]));
    v.resize(212, 0);
    for i in 0..33 {
        let data: &[u8] = match i {
            1 => b"N\0",
            2 => text,
            _ => b"",
        };
        v.extend(words(&[data.len() as u32]));
        v.extend(data);
    }
    v
}
pub(crate) fn neko_bytes() -> Vec<u8> {
    [
        NEKO_HEADER.to_vec(),
        words(&[3]),
        node(10, 3, 5, b"\x82\xa0\r\nB\0"),
        node(12, 1, u32::MAX, b""),
        node(3, 99, 5, b"second"),
    ]
    .concat()
}
#[test]
fn next_id_selects_nonadjacent_message_and_roundtrips() {
    let code = neko::Script::new(neko_bytes()).unwrap();
    let mut s = State {
        pc: code.first,
        ..Default::default()
    };
    code.step(&mut s).unwrap();
    assert_eq!(s.pc, 3);
    assert_eq!(s.scene.message, "あ\nB");
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert!(
        !s.scene
            .resume(1000, &Default::default(), 0, [800, 600], &mut s.pc)
            .unwrap()
    );
    assert!(
        s.scene
            .resume(0, &Default::default(), b::ENTER, [800, 600], &mut s.pc)
            .unwrap()
    );
    code.step(&mut s).unwrap();
    assert_eq!(s.scene.message, "second");
    assert_eq!(s.scene.layers([800, 600])[&1501]["paint"]["text"], "N");
    code.step(&mut s).unwrap();
    assert!(s.halted);
}
#[test]
fn reject_bad_node_lengths_duplicates_and_unknown_op() {
    let mut bytes = neko_bytes();
    let p = neko::Script::new(bytes.clone()).unwrap();
    assert!(
        p.step(&mut State {
            pc: 12,
            ..Default::default()
        })
        .is_err()
    );
    bytes.pop();
    assert!(neko::Script::new(bytes).is_err());
    let n = node(1, 1, 5, b"");
    assert!(neko::Script::new([NEKO_HEADER.to_vec(), words(&[2]), n.clone(), n].concat()).is_err());
}
fn pj(code: &[u32]) -> Result<pajamas::Script> {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(code));
    pajamas::Script::new(
        raw,
        b"PJADV_TF0001\0\0\0\0Lee\0left\0right\0".to_vec(),
        vec![],
    )
}
fn start() -> State {
    State {
        pc: 32,
        ..Default::default()
    }
}
#[test]
fn pj_call_jump_and_signed_values() {
    let n = 0x10000001;
    let p = pj(&[
        0x01000302, 56, 0x01000703, n, 72, 0xdead0001, 0x02000802, n, 0x01000401, 0xdead0001,
        0x01000502, 42,
    ])
    .unwrap();
    let mut s = start();
    s.put(n, 1).unwrap();
    for _ in 0..5 {
        p.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&n], 0);
    assert_eq!(s.scene.delay, 42);
    assert!(s.returns.is_empty());
    let p = pj(&[0x02000103, n, 0x0fff_ffff]).unwrap();
    let mut s = start();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&n], -1);
}
#[test]
fn pj_choice_hit_testing_and_keyboard() {
    let p = pj(&[
        0x01010101, 0x01010203, 20, 64, 0x01010203, 25, 88, 0x01010301, 0x80000406, 0, 16, 20,
        0x30000, 0, 0x80000406, 0, 16, 25, 0x30000, 0,
    ])
    .unwrap();
    for pointer in [false, true] {
        let mut s = start();
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        let outside = InputFrame {
            pointer_x: 0,
            pointer_y: 0,
            ..Default::default()
        };
        assert!(
            !s.scene
                .resume(0, &outside, b::MOUSE_LEFT, [800, 600], &mut s.pc)
                .unwrap()
        );
        if pointer {
            let f = InputFrame {
                pointer_x: 400,
                pointer_y: 313,
                ..Default::default()
            };
            assert!(
                s.scene
                    .resume(0, &f, b::MOUSE_LEFT, [800, 600], &mut s.pc)
                    .unwrap()
            );
        } else {
            assert!(
                !s.scene
                    .resume(0, &outside, b::DOWN, [800, 600], &mut s.pc)
                    .unwrap()
            );
            assert!(
                s.scene
                    .resume(0, &outside, b::ENTER, [800, 600], &mut s.pc)
                    .unwrap()
            );
        }
        p.step(&mut s).unwrap();
        assert!(s.scene.waiting);
        assert_eq!(s.scene.message, "right");
        assert_eq!(s.scene.speaker, "Lee");
    }
}
#[test]
fn pj_reject_operand_targets_and_missing_text() {
    assert!(pj(&[0x01000202]).is_err());
    for code in [
        &[0x01000202, 36][..],
        &[0x80000307, 0, 0, 99, 0, 0x30000, 0],
        &[0xdead0001],
    ] {
        assert!(pj(code).unwrap().step(&mut start()).is_err());
    }
}
#[test]
fn pj_voice_file_id_is_one_based_and_continue_appends() {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x80000307, 1, 0, 16, 0, 0x20000, 0, 0x80000406, 0, 0, 18, 0x30000, 0,
    ]));
    let mut names = b"PJADV_FL0001\x01\0\0\0line.wav".to_vec();
    names.resize(48, 0);
    let p = pajamas::Script::new(code, b"PJADV_TF0001\0\0\0\0A\0B\0".to_vec(), names).unwrap();
    let mut s = start();
    assert!(matches!(p.step(&mut s),Ok(Output::Audio(1,file,false)) if file=="line.wav"));
    assert!(!s.scene.blocked());
    p.step(&mut s).unwrap();
    assert_eq!(s.scene.message, "AB");
    assert!(s.scene.waiting);
}
#[test]
fn pj_compare_updates_lhs_only_and_branches_on_result() {
    let (x, y) = (0x30000000, 0x30000001);
    for (i, want) in [0, 1, 0, 1, 0, 1, 1, 1].into_iter().enumerate() {
        let p = pj(&[
            0x02010003 | (i as u32) << 8,
            x,
            y,
            0x01000703,
            x,
            60,
            0x01000401,
            0x01000502,
            42,
        ])
        .unwrap();
        let mut s = start();
        s.put(x, -5).unwrap();
        s.put(y, 3).unwrap();
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(
            (s.ints[&x], s.ints[&y], s.pc),
            (want, 3, if want == 0 { 60 } else { 56 })
        );
    }
}
#[test]
fn neko_flow_returns_to_saved_edge_and_distinguishes_bgm_stop() {
    let code = neko::Script::new(
        [
            NEKO_HEADER.to_vec(),
            words(&[3]),
            node(1, 7, 0, b""),
            node(7, 9, 1, b""),
            node(9, 0, 31, b""),
        ]
        .concat(),
    )
    .unwrap();
    let mut s = State {
        pc: 1,
        ..Default::default()
    };
    s.neko.flow = true;
    code.step(&mut s).unwrap();
    assert_eq!(s.pc, 7);
    assert!(matches!(code.step(&mut s).unwrap(), Output::EnterScript));
    assert_eq!(s.neko.script.as_deref(), Some("N"));
    s.neko.flow = false;
    assert!(matches!(code.step(&mut s).unwrap(), Output::Switch));
    assert_eq!((s.pc, s.neko.script.as_deref()), (9, None));
    assert!(matches!(code.step(&mut s).unwrap(), Output::Stop(256, 0)));
}
#[test]
fn neko_pan_uses_native_size_and_persists_midway() {
    let mut s = State::default();
    s.scene.set_sprite(100, 0, -300);
    s.scene.pictures.insert(100, "cloud.bmp".into());
    let sp = s.scene.sprites.get_mut(&100).unwrap();
    sp.size = Some([1280, 1440]);
    sp.centered = true;
    sp.animate([0, 200, 1000, 1000, 256], 1200).unwrap();
    s.scene.animate(600);
    assert_eq!(
        s.scene.layers([1280, 720])[&100102]["rect"],
        serde_json::json!([0, -410, 1280, 1440])
    );
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    s.scene.animate(600);
    assert_eq!(s.scene.layers([1280, 720])[&100102]["rect"][1], -160);
    s.scene.remove(100);
    assert!(s.scene.layers([1280, 720]).is_empty());
}
#[test]
fn pj_symbol_uses_definition_source_and_atlas_coordinates() {
    let code = [
        PJ_HEADER.to_vec(),
        vec![0; 20],
        words(&[0x04000004, 6, 1, 0]),
    ]
    .concat();
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"PART".to_vec()].concat();
    names.resize(48, 0);
    let script=pajamas::Script::new(code,vec![],names).unwrap().definitions(b"[part]\r\ntype=background\r\nsrc=sheet.epa\r\nxpos=51 \r\nypos=38\r\nalpha=110\r\nfilepos=40,0,40,20\r\n").unwrap();
    let mut s = start();
    let Output::Picture(6, asset) = script.step(&mut s).unwrap() else {
        panic!()
    };
    assert_eq!(asset, "sheet.epa");
    s.scene.pictures.insert(6, asset);
    s.scene.sprites.get_mut(&6).unwrap().size = Some([80, 80]);
    let layers = s.scene.layers([800, 600]);
    let layer = &layers[&100008];
    assert_eq!(layer["rect"], serde_json::json!([51, 38, 40, 20]));
    assert_eq!(layer["paint"]["tint"][3], 110);
    assert_eq!(layer["uv"], serde_json::json!([0.5, 0., 1., 0.25]));
}
#[test]
fn pj_parallel_tracks_integrate_acceleration_and_alpha_separately() {
    let p = pj(&[
        0x04010001, 0x04010307, 6, 2, 0, 100, 0, 0x0fffff90, 0x04010504, 1, 2, 255, 0x04010102,
        1000,
    ])
    .unwrap();
    let mut s = start();
    s.scene.set_sprite(2, 306, 317);
    s.scene.sprites.get_mut(&2).unwrap().pose[4] = 0;
    for _ in 0..4 {
        p.step(&mut s).unwrap();
    }
    s.pj.advance(&mut s.scene, 500).unwrap();
    assert_eq!(s.scene.sprites[&2].pose, [306, 353, 1000, 1000, 128]);
    s.scene.delay -= 500;
    s.pj.advance(&mut s.scene, 500).unwrap();
    assert_eq!(s.scene.sprites[&2].pose, [306, 361, 1000, 1000, 255]);
}
#[test]
fn pj_banks_and_button_focus_resume_after_restore() {
    let mut s = start();
    let n = 0x10000000;
    let p = pj(&[0x02020002, 1, 0x02000002, 1, 0x02020102, 1]).unwrap();
    s.put(n, 77).unwrap();
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert!(!s.ints.contains_key(&n));
    s.pj.groups
        .register(32768, [10, 20, 15, 40], 96, None)
        .unwrap();
    s.pj.groups.enable(0, true);
    assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert_eq!(s.ints[&n], 77);
    let input = InputFrame {
        pointer_x: 15,
        pointer_y: 40,
        ..Default::default()
    };
    pj_buttons::Groups::dispatch(&mut s, &input, b::MOUSE_LEFT).unwrap();
    assert_eq!(s.pc, 96);
    assert_eq!(s.returns, vec![56]);
    pj_buttons::Groups::dispatch(&mut s, &input, b::ENTER).unwrap();
    assert_eq!(s.returns.len(), 1);
    assert!(pj_buttons::button_frames(b"ANM2").is_err());
}
fn neko_op(s: &mut State, op: u32, args: &[u32]) -> Result<Output> {
    let mut v = node(1, 2, op, b"");
    v[16..16 + 4 * args.len()].copy_from_slice(&words(args));
    let script = neko::Script::new([NEKO_HEADER.to_vec(), words(&[1]), v].concat())?;
    s.pc = 1;
    script.step(s)
}
#[test]
fn neko_shake_offsets_composed_image_but_not_window() {
    let mut s = State::default();
    s.scene.pictures.insert(-1, "back".into());
    neko_op(&mut s, 3, &[]).unwrap();
    neko_op(&mut s, 53, &[0, 0]).unwrap();
    let layers = s.scene.layers([640, 480]);
    assert_eq!(layers[&100001]["rect"][0], 2);
    assert_eq!(layers[&1500]["rect"][0], 0);
    s.neko.advance(&mut s.scene, 16);
    assert_eq!(s.scene.image_offset, [-2, 0]);
    neko_op(&mut s, 54, &[0]).unwrap();
    assert_eq!(s.scene.image_offset, [0, 0]);
    neko_op(&mut s, 4, &[]).unwrap();
    assert!(!s.scene.layers([640, 480]).contains_key(&1500));
}
#[test]
fn neko_voice_mix_and_scene_group_isolation() {
    let mut s = State::default();
    assert!(matches!(
        neko_op(&mut s, 44, &[2, 55, 37]).unwrap(),
        Output::Mix(514, true, 55, 37)
    ));
    assert!(matches!(
        neko_op(&mut s, 39, &[1, (-80i32) as u32, 200]).unwrap(),
        Output::Mix(769, false, -80, 200)
    ));
    assert!(matches!(
        neko_op(&mut s, 32, &[0, 333]).unwrap(),
        Output::StopGroup(256, 333)
    ));
    assert!(neko_op(&mut s, 45, &[0, 101, 1]).is_err());
    for slot in [200, 300, 400, 500, 600, 123] {
        s.scene.pictures.insert(slot, "p".into());
    }
    neko_op(&mut s, 14, &[0]).unwrap();
    assert!(!s.scene.pictures.contains_key(&200));
    neko_op(&mut s, 21, &[]).unwrap();
    assert_eq!(s.scene.pictures.keys().copied().collect::<Vec<_>>(), [123]);
    neko_op(&mut s, 22, &[]).unwrap();
    assert!(s.scene.pictures.is_empty());
}
#[test]
fn sand_preroll_draws_moving_sprites_and_restores_rng() {
    let mut s = State::default();
    let Output::Sand(args) = neko_op(&mut s, 82, &[0, 200, 50, 0]).unwrap() else {
        panic!()
    };
    let paths = || std::array::from_fn(|i| format!("parts/0_000_{i:03}.bmp"));
    let mut effect = neko::Sand::start(paths(), args).unwrap();
    assert!(effect.valid());
    let mut before = scene::Layers::new();
    effect.draw(&mut before);
    assert!(!before.is_empty());
    let mut reserved = scene::Layers::new();
    neko::Sand::start(paths(), [0, 200, 50, 1])
        .unwrap()
        .draw(&mut reserved);
    assert_eq!(reserved, before);
    let mut other: neko::Sand =
        serde_json::from_slice(&serde_json::to_vec(&effect).unwrap()).unwrap();
    for _ in 0..100 {
        effect.step();
        other.step();
    }
    let mut now = scene::Layers::new();
    let mut restored = scene::Layers::new();
    effect.draw(&mut now);
    other.draw(&mut restored);
    assert_ne!(before, now);
    assert_eq!(now, restored);
    s.neko.sand = Some(effect);
    neko_op(&mut s, 83, &[]).unwrap();
    assert!(s.neko.sand.is_none() && s.scene.dirty);
    assert!(neko::Sand::start(paths(), [0, 1, -1, 0]).is_err());
}
#[test]
fn sand_is_a_live_scene_layer_on_both_sides_of_a_wipe() -> Result<()> {
    let mut s = State::default();
    let paths = std::array::from_fn(|i| format!("parts/0_000_{i:03}.alp"));
    s.neko
        .set_sand(Some(neko::Sand::start(paths, [0, 200, 50, 0])?));
    let mut layers = scene::Layers::new();
    s.neko.draw_sand(&s.scene, &mut layers);
    assert!(!layers.is_empty());
    assert!(layers.values().all(|v| v["order"][0] == 9998));
    s.neko.finish_sand_frame(&s.scene);
    s.scene.neko_transition(2, 3000, &layers);
    s.neko.advance(&mut s.scene, 16);
    let mut paired = scene::Layers::new();
    s.neko.draw_sand(&s.scene, &mut paired);
    let current: Vec<_> = paired.range(neko::Sand::range(false)).collect();
    assert!(!current.is_empty());
    assert_eq!(paired.len(), current.len() * 2);
    for (&id, layer) in current {
        let other = &paired[&(id + 300000)];
        assert_eq!(other["rect"], layer["rect"]);
        assert_eq!(other["paint"], layer["paint"]);
        assert_eq!(other["order"][0], -90002);
    }
    neko_op(&mut s, 83, &[])?;
    let mut old = scene::Layers::new();
    s.neko.draw_sand(&s.scene, &mut old);
    assert!(!old.is_empty() && old.keys().all(|k| neko::Sand::range(true).contains(k)));
    let mut saved: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    saved.neko.advance(&mut saved.scene, 16);
    let mut moving = scene::Layers::new();
    saved.neko.draw_sand(&saved.scene, &mut moving);
    assert_ne!(old, moving);
    saved.scene.reveal(0);
    saved.neko.finish_sand_frame(&saved.scene);
    saved.scene.neko_transition(1, 1000, &moving);
    moving.clear();
    saved.neko.draw_sand(&saved.scene, &mut moving);
    assert!(moving.is_empty());
    Ok(())
}
#[test]
fn neko_zoom_retains_previous_picture_until_last_frame() {
    let mut scene = scene::Scene::default();
    scene.pictures.insert(-1, "A.bmp".into());
    let old = scene.layers([800, 600]);
    scene.pictures.insert(-1, "B.bmp".into());
    scene.transition(53, 100, &old);
    scene.animate(50);
    let mid = scene.layers([800, 600]);
    assert_eq!(mid[&400001]["paint"]["asset"], "A.bmp");
    assert!(mid[&400001]["rect"][2].as_f64().unwrap() > 1000.);
    assert_eq!(mid[&100001]["opacity"], 128);
    scene.animate(50);
    let last = scene.layers([800, 600]);
    assert!(!last.contains_key(&400001));
    assert_eq!(last[&100001]["paint"]["asset"], "B.bmp");
}
#[test]
fn pj_timer_posts_click_and_arrow_uses_logical_slot() {
    let mut s = start();
    let p = pj(&[
        0x01000f03, 0, 72, 0x01001902, 60, 0x01001801, 0x01001801, 0x01000f03, 5, 72, 0x01000401,
    ])
    .unwrap();
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    s.pj.advance(&mut s.scene, 59).unwrap();
    assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    s.pj.advance(&mut s.scene, 1).unwrap();
    assert!(matches!(p.step(&mut s).unwrap(), Output::Frame));
    assert_eq!(pj_buttons::Groups::event(&mut s, 0).unwrap(), 0);
    assert_eq!((s.pc, s.returns.len()), (72, 1));
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    s.scene.waiting = true;
    assert_eq!(pj_buttons::Groups::event(&mut s, b::UP).unwrap(), 0);
    assert_eq!(s.returns.len(), 1);
    assert!(!s.scene.waiting);
}
#[test]
fn pj_random_mixes_timer_and_counter_and_survives_snapshot() {
    let mut s = start();
    let p = pj(&[0x01001702, 200, 0x01001702, 200, 0x01001702, 0]).unwrap();
    s.pj.advance(&mut s.scene, 25).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 67);
    let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    for state in [&mut s, &mut restored] {
        p.step(state).unwrap();
        assert_eq!(state.ints[&0x40000000], (18467 + 25 + 2) % 200);
        assert!(p.step(state).is_err());
    }
}
#[test]
fn pj_position_opacity_and_pivot_affect_the_same_layer() {
    let mut s = start();
    s.scene.set_sprite(11, 0, 0);
    s.scene.pictures.insert(11, "test.epa".into());
    let p = pj(&[
        0x04000304, 11, 20, 30, 0x04000503, 11, 128, 0x04000603, 11, 90, 0x04000703, 11, 50,
        0x04000804, 11, 40, 60, 0x04000102, 11,
    ])
    .unwrap();
    for _ in 0..5 {
        p.step(&mut s).unwrap();
    }
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    let l = &layers[&100013];
    assert_eq!(l["rect"][0], 20);
    assert_eq!(l["rect"][1], 30);
    assert_eq!(l["paint"]["tint"][3], 128);
    assert_eq!(l["transform"]["pivot_y"], 60);
    assert_eq!(l["transform"]["scale_x"], 0.5);
    assert!(
        (l["transform"]["rotate"].as_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 0.001
    );
    p.step(&mut s).unwrap();
    assert!(!s.scene.layers([800, 600]).contains_key(&100013));
}
#[test]
fn pj_timed_keys_are_sequential_on_one_track_and_parallel_across_tracks() {
    let p = pj(&[
        0x04010001, 0x04010505, 0, 12, 255, 300, 0x04010605, 1, 12, 70, 200, 0x04010605, 1, 12,
        0x0fffffec, 200, 0x04010103, 400, 0,
    ])
    .unwrap();
    let mut s = start();
    s.scene.set_sprite(12, 0, 0);
    s.scene.sprites.get_mut(&12).unwrap().pose[4] = 0;
    s.scene.pictures.insert(12, "keys.epa".into());
    for _ in 0..5 {
        p.step(&mut s).unwrap();
    }
    assert!(s.scene.skippable);
    for (elapsed, alpha, scale) in [(200, 170, 1.70), (100, 255, 1.60), (100, 255, 1.50)] {
        s.pj.advance(&mut s.scene, elapsed).unwrap();
        s.scene.delay -= elapsed;
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        let l = &layers[&100014];
        assert_eq!(l["paint"]["tint"][3], alpha);
        assert!((l["transform"]["scale_x"].as_f64().unwrap() - scale).abs() < 0.0001);
    }
}
#[test]
fn pj_name_marker_and_default_voice_follow_saved_name() {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x03010002, 16, 0x03010401, 0x80000307, 1, 20, 23, 0, 0, 0, 0x03010101, 0x03010401,
        0x80000307, 1, 20, 23, 0, 0, 0,
    ]));
    let mut files = b"PJADV_FL0001\x01\0\0\0take.wav".to_vec();
    files.resize(48, 0);
    let script = pajamas::Script::new(
        code,
        b"PJADV_TF0001\0\0\0\0Lee\0\\y\0Hi \\Y\0".to_vec(),
        files,
    )
    .unwrap();
    let mut s = start();
    script.step(&mut s).unwrap();
    let mut saved = serde_json::to_value(&s).unwrap();
    saved["pj"]["current_name"] = serde_json::json!("Ren");
    s = serde_json::from_value(saved).unwrap();
    script.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(matches!(script.step(&mut s),Ok(Output::Audio(1,v,false)) if v=="takez.wav"));
    assert_eq!(s.scene.speaker, "Ren");
    assert_eq!(s.scene.message, "Hi Ren");
    script.step(&mut s).unwrap();
    script.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    assert!(matches!(script.step(&mut s),Ok(Output::Audio(1,v,false)) if v=="take.wav"));
    assert_eq!(s.scene.message, "Hi Lee");
}
#[test]
fn pj_mask_wipes_the_background_over_prior_layers_without_double_fading() {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x80010604, 1, 200, 0, 0x80010604, 1, 200, 0, 0x80010604, 1, 200, 1,
    ]));
    let mut files = b"PJADV_FL0001\x01\0\0\0gradient".to_vec();
    files.resize(48, 0);
    let script = pajamas::Script::new(code, vec![], files).unwrap();
    let mut s = start();
    assert!(matches!(script.step(&mut s),Ok(Output::MaskTransition(v,200)) if v=="gradient"));
    s.scene.pictures.insert(-1, "old.epa".into());
    let old = s.scene.layers([800, 600]);
    s.scene.pictures.insert(-1, "new.epa".into());
    s.scene.transition(1, 200, &old);
    s.scene.mask = Some("gradient.epa".into());
    s.scene.animate(100);
    let layers = s.scene.layers([800, 600]);
    let new = &layers[&100001];
    assert_eq!(layers[&400001]["paint"]["asset"], "old.epa");
    assert_eq!(new["filter"]["mask"]["coverage"]["progress"], 0.5);
    assert_ne!(new["opacity"], 128);
    s.scene.animate(100);
    assert!(s.scene.layers([800, 600])[&100001]["filter"].is_null());
    s.pj.input(crysirror_core::service::buttons::CTRL);
    assert!(matches!(script.step(&mut s), Ok(Output::Continue)));
    assert!(matches!(
        script.step(&mut s),
        Ok(Output::MaskTransition(_, 200))
    ));
}
#[test]
fn pj_voice_and_effect_stop_operands_are_durations() {
    let p = pj(&[0x05010102, 2500, 0x05020102, 1000, 0x05020101]).unwrap();
    let mut s = start();
    assert!(matches!(p.step(&mut s), Ok(Output::StopEffects(2500))));
    assert!(matches!(p.step(&mut s), Ok(Output::Stop(1, 1000))));
    assert!(matches!(p.step(&mut s), Ok(Output::Stop(1, 0))));
}
#[test]
fn pj_continuous_text_speed_clears_preset_and_click_finishes_line() {
    let script = pj(&[
        0x00100902, 1, 0x00101302, 97, 0x00200901, 0x00201301, 0x80000406, 0, 16, 20, 0, 0,
    ])
    .unwrap();
    let mut s = start();
    for _ in 0..3 {
        script.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&0x40000000], 0);
    script.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 97);
    script.step(&mut s).unwrap();
    s.pj.tick_message(&mut s.scene, 100, 0);
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&1502]["paint"]["text"], "le");
    let enter = crysirror_core::service::buttons::ENTER;
    assert_eq!(s.pj.tick_message(&mut s.scene, 0, enter), 0);
    assert!(s.scene.waiting);
    assert_eq!(s.pj.tick_message(&mut s.scene, 0, enter), enter);
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&1502]["paint"]["text"], "left");
}
#[test]
fn neko_set_stop_translator_advances_without_mutating_scene() {
    let mut s = State::default();
    s.scene.say("a".into(), "b".into(), false, false).unwrap();
    let before = serde_json::to_value(&s.scene).unwrap();
    assert!(matches!(neko_op(&mut s, 170, &[99]), Ok(Output::Continue)));
    assert_eq!(s.pc, 2);
    assert_eq!(serde_json::to_value(&s.scene).unwrap(), before);
    s.neko.flow = true;
    assert!(neko_op(&mut s, 170, &[]).is_err());
}
#[test]
fn pj_indirect_operations_resolve_both_indices_before_store() {
    let mut s = start();
    let a = 0x10000000;
    let b = 0x30000000;
    s.put(b + 4, 7).unwrap();
    s.put(b + 5, -30).unwrap();
    for (op, source, idx, expected) in [
        (0x02001105, b, 5, -30),
        (0x02001205, a, b + 4, -60),
        (0x02001305, 0, 4, -64),
        (0x02001405, 0, 2, -128),
        (0x02001505, 0, 3, -42),
        (0x02001605, 0, 5, -2),
        (0x02001905, 0, 7, 6),
        (0x02001a05, 0, 8, 14),
    ] {
        s.pc = 32;
        pj(&[op, a, b + 4, source, idx])
            .unwrap()
            .step(&mut s)
            .unwrap();
        assert_eq!(s.ints[&(a + 7)], expected);
    }
    for words in [
        [0x02001505, a, 7, 0, 0],
        [0x02001105, a, 0x0fffffff, 0, 1],
        [0x02001105, a, 7, 0x50000000, 5],
    ] {
        s.pc = 32;
        assert!(pj(&words).unwrap().step(&mut s).is_err());
        assert_eq!(s.ints[&(a + 7)], 14);
    }
    s.pc = 32;
    let script = pj(&[0x02000b02, a + 7, 0x02010802, a + 7]).unwrap();
    script.step(&mut s).unwrap();
    assert_eq!(s.ints[&(a + 7)], -15);
    script.step(&mut s).unwrap();
    assert_eq!(s.ints[&(a + 7)], 1);
}
#[test]
fn pj_extended_options_do_not_clobber_adjacent_fields() {
    let mut s = start();
    let p = pj(&[
        0x00101502, 7, 0x00101602, 0, 0x00101702, 1, 0x00101802, 0, 0x00101a02, 1, 0x00100a02, 3,
        0x00101402, 0x7123456, 0x00201501, 0x00201601, 0x00201701, 0x00201801, 0x00201a01,
        0x00201401, 0x00200a01,
    ])
    .unwrap();
    for _ in 0..7 {
        p.step(&mut s).unwrap();
    }
    for n in [1, 0, 1, 0, 1, 0x123456, 0] {
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], n);
    }
}
#[test]
fn pj_group_visibility_and_allocation_are_separate() {
    let mut s = start();
    let key = pj_buttons::Groups::key(31, 1).unwrap();
    s.pj.groups.register(key, [0, 0, 4, 4], 32, None).unwrap();
    s.scene.pictures.insert(key, "icon.epa".into());
    let code = pj(&[
        0x01020203, 31, 1, 0x01020502, 31, 0x01020402, 32, 0x01020502, 31, 0x01020802, 31,
        0x01020002, 31, 0x01020802, 31, 0x01020802, 30,
    ])
    .unwrap();
    code.step(&mut s).unwrap();
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert!(layers.contains_key(&(100002 + key as u32)));
    code.step(&mut s).unwrap();
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    s.pj.decorate(&s.scene, &mut layers);
    assert!(!layers.contains_key(&(100002 + key as u32)));
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    code.step(&mut s).unwrap();
    assert!(!s.scene.pictures.contains_key(&key));
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
}
#[test]
fn pj_window_alpha_is_not_multiplied_twice() {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[0x80020002, 1, 0x80020b02, 127]));
    let mut files = b"PJADV_FL0001\x01\0\0\0pane".to_vec();
    files.resize(48, 0);
    let script = pajamas::Script::new(code, vec![], files).unwrap();
    let mut s = start();
    let Output::Picture(slot, name) = script.step(&mut s).unwrap() else {
        panic!()
    };
    s.scene.pictures.insert(slot, name);
    script.step(&mut s).unwrap();
    for _ in 0..2 {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        assert_eq!(layers[&(100002 + slot as u32)]["paint"]["tint"][3], 127);
    }
}
#[test]
fn pj_auto_uses_voice_timing_and_cancels_only_on_manual_confirm() {
    let mut s = start();
    let p = pj(&[
        0x00101002, 1, 0x00101402, 5, 0x00101a02, 1, 0x00300201, 0x80000406, 0, 16, 20, 0, 0,
        0x00300101,
    ])
    .unwrap();
    for _ in 0..5 {
        p.step(&mut s).unwrap();
    }
    s.pj.has_voice = true;
    assert_eq!(s.pj.auto_key(&s.scene, 0, 1000, true, None), 0);
    assert_eq!(s.pj.auto_key(&s.scene, 0, 400, false, Some(400)), 0);
    assert_eq!(s.pj.auto_key(&s.scene, 0, 1, false, None), b::ENTER);
    assert!(s.pj.auto());
    assert_eq!(
        s.pj.auto_key(&s.scene, b::MOUSE_LEFT, 1, false, None),
        b::MOUSE_LEFT
    );
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
}
#[test]
fn pj_movie_gain_is_separate_from_music_and_saturates_only_at_output() {
    for (raw, expected) in [(0, 0.), (2500, 0.25), (11000, 1.)] {
        let mut s = start();
        let p = pj(&[0x00101102, raw, 0x00201101]).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.pj.movie_gain(), expected);
        assert_eq!(s.pj.gain(0), 1.);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], raw as i32);
    }
}
#[test]
fn pj_routing_fields_are_separate_from_text_preset_and_preserve_nibbles() {
    let script = pj(&[
        0x00100902, 2, 0x00102002, 19, 0x00101b02, 4, 0x00101e02, 1, 0x00101e02, 2, 0x00101d02, 1,
        0x00200901, 0x00202001, 0x00201b01, 0x00201e01, 0x00201d01,
    ])
    .unwrap();
    let mut s = start();
    for _ in 0..6 {
        script.step(&mut s).unwrap();
    }
    for n in [2, 3, 4, 3, 1] {
        script.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], n);
    }
}
#[test]
fn pj_secondary_voice_and_effects_keep_independent_ids_and_levels() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x00101902, 2500, 0x00101c02, 6700, 0x00201901, 0x00201c01, 0x05040002, 1, 0x05060404, 1,
        1, 6, 0x05010004, 1, 0, 3, 0x05010103, 1, 900, 0x05010103, 0x0fffffff, 30, 0x05040102, 55,
    ]));
    let mut files = vec![0; 48];
    files[..12].copy_from_slice(b"PJADV_FL0001");
    files[12] = 1;
    files[16..20].copy_from_slice(b"test");
    let p = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    for bus in [3, 4] {
        assert!(matches!(p.step(&mut s),Ok(Output::PjGain(i)) if i==bus));
    }
    for v in [2500, 6700] {
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], v);
    }
    assert!(matches!(p.step(&mut s), Ok(Output::Audio(6, _, false))));
    assert!(matches!(p.step(&mut s), Ok(Output::Pan(2, _, true, 10000))));
    assert!(matches!(p.step(&mut s), Ok(Output::Pan(3, _, false, 0))));
    assert_eq!([1, 6, 2, 3].map(|ch| s.pj.gain(ch)), [1., 0.25, 0.67, 1.]);
    assert!(matches!(p.step(&mut s), Ok(Output::Stop(3, 900))));
    assert!(matches!(p.step(&mut s), Ok(Output::StopEffects(30))));
    assert!(matches!(p.step(&mut s), Ok(Output::Stop(6, 55))));
    s.pj.prune_effects(|ch| Ok(ch == 3)).unwrap();
    assert_eq!(s.pj.active_effects().collect::<Vec<_>>(), vec![3]);
}
#[test]
fn neko_scene_aliases_and_shake_target_lists_are_independent_of_flow() {
    let mut s = State::default();
    for op in [7, 8, 46, 47, 80] {
        assert!(matches!(neko_op(&mut s, op, &[]), Ok(Output::Continue)));
        assert_eq!(s.pc, 2);
        s.neko.flow = true;
        assert!(neko_op(&mut s, op, &[]).is_err());
        s.neko.flow = false;
    }
    let command = |s: &mut State, op, data: &[u8]| {
        let mut v = node(1, 2, op, b"");
        v.splice(
            216..222,
            [words(&[data.len() as u32]), data.to_vec()].concat(),
        );
        s.pc = 1;
        neko::Script::new([NEKO_HEADER.to_vec(), words(&[1]), v].concat())
            .unwrap()
            .step(s)
            .unwrap();
    };
    s.scene.pictures.insert(5, "p".into());
    s.scene.pictures.insert(6, "q".into());
    s.scene.image_offset = [3, 7];
    command(&mut s, 140, b"5,0\r\n6\n//comment\n");
    command(&mut s, 141, b"6");
    let layers = s.scene.layers([320, 240]);
    assert_eq!(layers[&100007]["rect"][0], 3);
    assert_eq!(layers[&100008]["rect"][0], 0);
    command(&mut s, 141, b"");
    assert_eq!(s.scene.layers([320, 240])[&100008]["rect"][1], 7);
}
#[test]
fn neko_scale_and_rotation_keep_independent_local_pivots() {
    let mut s = State::default();
    s.scene.set_sprite(2, 60, 20);
    s.scene.sprites.get_mut(&2).unwrap().size = Some([80, 60]);
    s.scene.pictures.insert(2, "p".into());
    let mut a = [0; 32];
    a[3] = 2;
    a[4] = 2000;
    a[5] = 1000;
    a[8] = 1;
    a[10] = 90;
    a[11] = 3;
    a[14] = 1;
    a[17] = 1;
    a[18] = 1;
    a[25] = 100;
    neko_op(&mut s, 25, &a).unwrap();
    s.scene.animate(50);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    let layers = s.scene.layers([320, 240]);
    let layer = &layers[&100004];
    assert_eq!(layer["rect"], serde_json::json!([40, 20, 120, 60]));
    assert_eq!(layer["transform"]["pivot_x"], 4.5);
    assert_eq!(layer["transform"]["pivot_y"], 30.);
    assert!(
        (layer["transform"]["rotate"].as_f64().unwrap() - std::f64::consts::FRAC_PI_4).abs() < 1e-6
    );
    s.scene.animate(50);
    assert_eq!(s.scene.sprites[&2].angle, 90);
    a[10] = 30;
    a[17] = 0;
    neko_op(&mut s, 18, &a).unwrap();
    assert_eq!(s.scene.sprites[&2].angle, 30);
}
#[test]
fn pj_voice_rules_update_in_place_and_apply_the_first_prefix() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x00100502, 8000, 0x05020403, 0, 2500, 0x05020404, 1, 1, 5000, 0x05020404, 2, 2, 0,
        0x05020502, 2, 0x05020403, 1, 0, 0x05020301, 0x05020502, 2,
    ]));
    let mut files = b"PJADV_FL0001\x02\0\0\0ab".to_vec();
    files.resize(48, 0);
    files.extend(b"abc");
    files.resize(80, 0);
    let p = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    for _ in 0..5 {
        p.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(s.pj.prepare_voice("abcdef"));
    assert_eq!(s.pj.gain(1), 0.4);
    assert!(s.pj.prepare_voice("ABC"));
    assert_eq!(s.pj.gain(1), 0.2);
    p.step(&mut s).unwrap();
    assert!(!s.pj.prepare_voice("abcdef"));
    p.step(&mut s).unwrap();
    assert!(s.pj.prepare_voice("abcdef"));
    assert_eq!(s.pj.gain(1), 0.8);
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], -1);
}
#[test]
fn pj_text_hide_and_show_preserve_dialogue_and_background() {
    let code = pj(&[0x80020201, 0x80020101]).unwrap();
    let mut s = start();
    s.scene.message = "line".into();
    s.scene.speaker = "name".into();
    s.scene.pictures.insert(1, "bg.epa".into());
    for visible in [false, true] {
        assert!(matches!(code.step(&mut s), Ok(Output::Frame)));
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        assert!(layers.contains_key(&100003));
        for id in 1500..=1502 {
            assert_eq!(layers.contains_key(&id), visible, "layer {id}");
        }
        assert_eq!(s.scene.message, "line");
    }
}
#[test]
fn pj_system_cursor_requires_controller_and_ignores_other_selectors() {
    let script = pj(&[
        0x01051102, 1, 0x01050001, 0x01051102, 1, 0x01051102, 3, 0x01051102, 0,
    ])
    .unwrap();
    let mut s = start();
    for expected in [false, false, true, true, false] {
        script.step(&mut s).unwrap();
        assert_eq!(s.pj.cursor, expected);
    }
}
#[test]
fn pj_style_trailing_value_is_not_a_new_instruction() {
    let mut body = vec![0x80030b14];
    body.extend([1; 19]);
    body.extend([0x10000, 0x00100902, 6, 0x00200901]);
    let code = pj(&body).unwrap();
    let mut s = start();
    for _ in 0..3 {
        code.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&0x40000000], 6);
    assert!(pj(&body[..20]).is_err());
    assert!(pj(&[0x01040805, 2, 1, 2, 3]).is_err());
}
#[test]
fn pj_scroll_thumb_button_hit_clip_and_release() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x01040002, 2, 0x01040118, 2, 1, 1, 10, 10, 0, 0, 20, 120, 10, 110, 0, 0, 20, 20, 100, 0,
        200, 10, 50, 2, 1, 0x20000040, 0x0104020a, 2, 1, 5, 4, 5, 4, 8, 6, 1, 0x01040805, 2, 6, 0,
        50, 200, 0x01040503, 2, 100, 0x01040302, 2, 0x01040602, 2, 0x01040704, 2, 2, 3, 0x01040402,
        2, 0x01040602, 2, 0x01040002, 10,
    ]));
    let mut files = vec![0; 48];
    files[..12].copy_from_slice(b"PJADV_FL0001");
    files[12] = 1;
    files[16..20].copy_from_slice(b"rail");
    let code = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    for _ in 0..6 {
        code.step(&mut s).unwrap();
    }
    for i in 0..3 {
        let Output::Picture(slot, name) = code.step(&mut s).unwrap() else {
            panic!()
        };
        assert_eq!(slot, 42512 + i);
        s.scene.pictures.insert(slot, name);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([20, 20]);
    }
    code.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    assert_eq!(s.scene.sprites[&42513].pose[..2], [10, 60]);
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&142516]["rect"], serde_json::json!([6, 4, 19, 20]));
    let mut f = InputFrame {
        pointer_x: 8,
        pointer_y: 6,
        buttons_down: b::MOUSE_LEFT,
        buttons_pressed: b::MOUSE_LEFT,
    };
    assert_eq!(
        pj_scroll::Scrolls::input(&mut s, &f, b::MOUSE_LEFT).unwrap(),
        0
    );
    assert_eq!(s.ints[&0x20000040], 110);
    code.step(&mut s).unwrap();
    assert_eq!(s.scene.sprites[&42513].pose[..2], [12, 58]);
    f.pointer_x = 15;
    f.pointer_y = 23;
    pj_scroll::Scrolls::input(&mut s, &f, b::MOUSE_LEFT).unwrap();
    assert_eq!(s.ints[&0x20000040], 200);
    for _ in 0..3 {
        code.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(s.scene.pictures.is_empty());
    assert_eq!(s.pj.scrolls.visible(2), None);
}
#[test]
fn pj_choice_templates_font_hover_cue_and_auxiliary_group_lifetimes() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x80020602, 1, 0x80020802, 2, 0x80020701, 0x80020901, 0x01010009, 1, 2, 0x112233, 0xffffff,
        0x445566, 0, 3, 0, 0x03001003, 1, 22,
    ]));
    let mut files = vec![0; 112];
    files[..12].copy_from_slice(b"PJADV_FL0001");
    files[12] = 3;
    for (i, name) in [b"rest", b"pick", b"beep"].iter().enumerate() {
        files[16 + 32 * i..20 + 32 * i].copy_from_slice(*name);
    }
    let code = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    for _ in 0..8 {
        if let Output::Picture(slot, name) = code.step(&mut s).unwrap() {
            s.scene.pictures.insert(slot, name);
        }
    }
    assert!(!s.scene.pictures.contains_key(&41711) && !s.scene.pictures.contains_key(&41712));
    s.choice("a".into(), 32).unwrap();
    s.choice("b".into(), 32).unwrap();
    s.scene.choose().unwrap();
    let f = InputFrame {
        pointer_x: 400,
        pointer_y: 316,
        ..Default::default()
    };
    assert_eq!(
        s.pj.choice_input(&mut s.scene, &f, [800, 600], 0)
            .as_deref(),
        Some("beep")
    );
    assert!(s.pj.choice_input(&mut s.scene, &f, [800, 600], 0).is_none());
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&1600]["paint"]["asset"], "rest");
    assert_eq!(layers[&1602]["paint"]["asset"], "pick");
    assert_eq!(
        layers[&1601]["paint"]["color"],
        serde_json::json!([17, 34, 51, 255])
    );
    assert_eq!(layers[&1603]["paint"]["size"], 22);
    assert!(!layers.contains_key(&141702));
}
#[test]
fn pj_image_button_decodes_local_resources_and_never_calls_a_builtin_as_script() {
    let mut program = b"ANM2".to_vec();
    program.extend(words(&[3, 128, 128, 168, 216, 256, 272]));
    program.resize(128, 0);
    for (slot, tag, name) in [(0, 0, "up.epa"), (1, 1, "down.epa"), (2, 34, "hover.wav")] {
        let at = 32 + slot * 32;
        program[at] = tag;
        program[at + 1..at + 1 + name.len()].copy_from_slice(name.as_bytes());
    }
    for i in [0, 1, 0] {
        program.extend(words(&[24, i, 0, 0, 20, 18, 0, 0]));
        if i == 1 {
            program.extend(words(&[16, 2]));
        }
        program.extend(words(&[0, 0]));
    }
    program.extend(words(&[16, 2, 0, 0, 0, 0]));
    assert!(pj_buttons::images(&program, [100, 18]).is_err());
    let images = pj_buttons::images(&program, [20, 18]).unwrap();
    let mut s = start();
    let key = pj_buttons::Groups::key(1, 0).unwrap();
    let g = &mut s.pj.groups;
    g.register(key, [10, 10, 29, 27], 0xffff0101, None).unwrap();
    g.publish_images(key, images).unwrap();
    g.initial_image(&mut s.scene, key);
    assert_eq!(s.scene.pictures[&key], "up.epa");
    g.enable(1, true);
    g.polling = true;
    let mut f = InputFrame {
        pointer_x: 10,
        pointer_y: 10,
        ..Default::default()
    };
    let before = s.pc;
    pj_buttons::Groups::dispatch(&mut s, &f, 0).unwrap();
    assert_eq!(s.scene.pictures[&key], "down.epa");
    assert_eq!(s.pj.groups.cue.take().as_deref(), Some("hover.wav"));
    pj_buttons::Groups::dispatch(&mut s, &f, b::MOUSE_LEFT).unwrap();
    assert!(s.pj.auto());
    assert!(s.returns.is_empty());
    assert_eq!(s.pc, before);
    f.pointer_x = 9;
    pj_buttons::Groups::dispatch(&mut s, &f, 0).unwrap();
    assert_eq!(s.scene.pictures[&key], "up.epa");
    program[64] = 0x11;
    assert!(pj_buttons::images(&program, [20, 18]).is_err());
}
#[test]
fn pj_message_button_calls_and_returns_to_the_same_wait() {
    let script = pj(&[0x80020402, 1, 0x80020101, 0x80020201, 0x01000401]).unwrap();
    let mut s = start();
    s.scene
        .say("name".into(), "body".into(), false, true)
        .unwrap();
    for group in [1, 2] {
        let key = pj_buttons::Groups::key(group, 0).unwrap();
        s.pj.groups.register(key, [5, 6, 10, 11], 48, None).unwrap();
    }
    script.step(&mut s).unwrap();
    assert!(s.pj.groups.enabled(1));
    assert!(!s.pj.groups.enabled(2));
    let f = InputFrame {
        pointer_x: 5,
        pointer_y: 6,
        ..Default::default()
    };
    assert_eq!(
        pj_buttons::Groups::message_input(&mut s, &f, b::MOUSE_LEFT).unwrap(),
        0
    );
    assert_eq!(s.pc, 48);
    assert!(!s.scene.waiting);
    script.step(&mut s).unwrap();
    assert_eq!(s.pc, 40);
    assert!(s.scene.waiting);
    script.step(&mut s).unwrap();
    script.step(&mut s).unwrap();
    assert!(!s.pj.groups.enabled(1));
    assert_eq!(
        pj_buttons::Groups::message_input(&mut s, &f, b::MOUSE_LEFT).unwrap(),
        b::MOUSE_LEFT
    );
}
#[test]
fn pj_thumbnail_dimensions_are_resolved_once_and_follow_the_vm_snapshot() {
    let mut s = start();
    s.put(0x20000001, 1016).unwrap();
    let p = pj(&[0x01030903, 0x20000001, 582, 0x01030903, 416, 121]).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.pc, 44);
    s.put(0x20000001, 17).unwrap();
    let snapshot = serde_json::to_vec(&s).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.pj.thumbnail_size, Some([416, 121]));
    let mut restored: State = serde_json::from_slice(&snapshot).unwrap();
    assert_eq!(restored.pj.thumbnail_size, Some([1016, 582]));
    restored.pc = 32;
    assert!(
        pj(&[0x01030903, 118, 0x80000000])
            .unwrap()
            .step(&mut restored)
            .is_err()
    );
    assert_eq!(restored.pj.thumbnail_size, Some([1016, 582]));
}
#[test]
fn pj_checkpoint_copies_local_banks_and_retained_scene_without_system_cells() {
    for extended in [false, true] {
        let mut code = vec![0x01030d02, 0x20000001, 0x01030d02, 0];
        if extended {
            code.extend([0x00101902, 10]);
        }
        let p = pj(&code).unwrap();
        let mut s = start();
        for key in [
            0x100007cf, 0x100007d0, 0x20000001, 0x300000ff, 0x30000100, 0x300007cf, 0x300007d0,
            0x40000000,
        ] {
            s.put(key, 45).unwrap();
        }
        s.scene.message = "initial".into();
        s.pj.loops.insert(0, ("theme".into(), 0.5));
        s.pj.thumbnail_size = Some([96, 72]);
        s.returns.push(64);
        p.step(&mut s).unwrap();
        assert_eq!(s.pc, 40);
        s.scene.message.clear();
        s.put(0x100007cf, 17).unwrap();
        s.pj.loops.clear();
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let c = restored.pj_checkpoint.as_ref().unwrap();
        assert!(c.valid());
        assert_eq!(c.label, 45);
        assert_eq!(c.returns, [64]);
        assert_eq!(c.visual.message, "initial");
        assert_eq!(c.controls.loops[&0].0, "theme");
        assert_eq!(c.controls.thumbnail_size, Some([96, 72]));
        assert_eq!(c.cells[&0x100007cf], 45);
        assert_eq!(c.cells[&0x300000ff], 45);
        assert_eq!(c.cells[&0x40000000], 45);
        for k in [0x100007d0, 0x20000001, 0x300007d0] {
            assert!(!c.cells.contains_key(&k));
        }
        for k in [0x30000100, 0x300007cf] {
            assert_eq!(c.cells.contains_key(&k), extended);
        }
        p.step(&mut restored).unwrap();
        let next = restored.pj_checkpoint.unwrap();
        assert_eq!(next.label, 0);
        assert_eq!(next.cells[&0x100007cf], 17);
        assert!(next.visual.message.is_empty() && next.controls.loops.is_empty());
    }
}
#[test]
fn pj_bgm_ini_uses_sections_and_keeps_intro_separate_from_loop() {
    let mut p = pj(&[0x01000401]).unwrap();
    p.music_table(b"// notes\r\n[BGM028]\r\nis_ogg = 1\r\nogg_loop_src = BGM28.ogg\r\n;ogg_loop_src = removed.ogg\r\n[Bgm003]\nIS_OGG=1\nogg_intro_src = \"begin.ogg\"\nOGG_loop_src = body.ogg\n[plain]\nsrc=alt.wav\n").unwrap();
    assert_eq!(p.music_files("bgm028"), ("BGM28.ogg", None));
    assert_eq!(p.music_files("BGM003"), ("body.ogg", Some("begin.ogg")));
    assert_eq!(p.music_files("plain"), ("alt.wav", None));
    assert_eq!(p.music_files("original"), ("original", None));
    assert!(p.music_table(b"[bad]\nsrc=\x81").is_err());
    assert_eq!(p.music_files("bgm028"), ("BGM28.ogg", None));
}
#[test]
fn neko_flow_talk_alias_and_untranslated_branches_never_dispatch_scene_audio_or_dialogue() {
    let mut s = State::default();
    s.neko.flow = true;
    s.neko.script = Some("flow/start".into());
    assert!(matches!(neko_op(&mut s, 42, &[]), Ok(Output::EnterScript)));
    assert_eq!(s.neko.stack, vec![(Some("flow/start".into()), 2)]);
    assert_eq!(s.neko.script.as_deref(), Some("N"));
    assert!(matches!(neko_op(&mut s, 30, &[]), Ok(Output::Frame)));
    assert_eq!(s.pc, 1);
    assert!(matches!(neko_op(&mut s, 41, &[]), Ok(Output::Continue)));
    assert_eq!(s.pc, 2);
    for op in [3, 5] {
        assert!(neko_op(&mut s, op, &[]).is_err());
    }
    // 40 enters the external scene transition, never scene audio.
    let mut external = State::default();
    external.neko.flow = true;
    assert!(matches!(neko_op(&mut external, 40, &[]), Ok(Output::Frame)));
    assert_eq!(external.pc, 2);
    assert_eq!(external.lines, 0);
    assert_eq!(s.lines, 0);
    s.neko.flow = false;
    assert!(matches!(
        neko_op(&mut s, 42, &[7, 50]),
        Ok(Output::Stop(519, 50))
    ));
}
#[test]
fn pj_track_pause_moves_only_its_own_cursor_and_resumes_at_saved_position() {
    let p = pj(&[
        0x04010001, 0x04010b03, 3, 100, 0x04010206, 3, 8, 20, 0x0ffffff6, 100, 0x04010206, 3, 8,
        10, 0, 100, 0x04010205, 4, 9, 60, 120, 0x04010102, 300,
    ])
    .unwrap();
    let mut s = start();
    s.scene.set_sprite(8, 30, 20);
    s.scene.set_sprite(9, 0, 0);
    for _ in 0..6 {
        p.step(&mut s).unwrap();
    }
    for (elapsed, x, y, other) in [
        (50, 30, 20, 10),
        (100, 40, 15, 30),
        (100, 55, 10, 50),
        (50, 60, 10, 60),
    ] {
        s.pj.advance(&mut s.scene, elapsed).unwrap();
        s.scene.delay -= elapsed;
        assert_eq!(s.scene.sprites[&8].pose[..2], [x, y]);
        assert_eq!(s.scene.sprites[&9].pose[..2], [other, 2 * other]);
        assert!(s.pj.valid());
        s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    }
    assert!(
        pj(&[0x04010b03, 2, 0x0fffffff])
            .unwrap()
            .step(&mut start())
            .is_err()
    );
}
#[test]
fn pj_group_lifetime_distinguishes_destroy_keep_hide_and_suspend() {
    use crate::pj_buttons::Groups;
    for mode in 0..4 {
        let mut s = start();
        let key = Groups::key(3, 1).unwrap();
        s.pj.groups
            .register(key, [10, 10, 50, 50], 96, None)
            .unwrap();
        s.scene.pictures.insert(key, "button.epa".into());
        s.scene.set_sprite(key, 10, 10);
        pj(&[0x01020203, 3, mode]).unwrap().step(&mut s).unwrap();
        s.pj.groups.polling = true;
        let input = InputFrame {
            pointer_x: 25,
            pointer_y: 25,
            ..Default::default()
        };
        Groups::dispatch(&mut s, &input, b::MOUSE_LEFT).unwrap();
        assert_eq!(s.pc, 96);
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(s.pj.groups.enabled(3), mode == 1);
        assert_eq!(s.pj.groups.exists(3), mode != 0);
        let mut layers = s.scene.layers([800, 600]);
        s.pj.groups.decorate(&mut layers);
        assert_eq!(
            layers.contains_key(&(100002 + key as u32)),
            mode == 1 || mode == 3
        );
        s.pj.groups.polling = true;
        Groups::dispatch(&mut s, &input, b::MOUSE_LEFT).unwrap();
        assert_eq!(s.returns.len(), if mode == 1 { 2 } else { 1 });
        s.pj.groups.activate(-1, 1);
        assert_eq!(s.pj.groups.enabled(3), mode != 0);
    }
}
#[test]
fn pj_immediate_display_polls_active_groups_without_a_bank_restore() {
    let update = pj(&[0x80010004, 0, 1000, 0]).unwrap();
    assert!(matches!(
        update.step(&mut start()).unwrap(),
        Output::Continue
    ));
    for skip in [0, 2] {
        let mut s = start();
        s.pj.skip = skip;
        s.pj.groups
            .register(32768, [10, 20, 30, 40], 96, None)
            .unwrap();
        s.pj.groups.activate(0, 3);
        assert!(matches!(update.step(&mut s).unwrap(), Output::Frame));
        let input = InputFrame {
            pointer_x: 20,
            pointer_y: 30,
            ..Default::default()
        };
        pj_buttons::Groups::dispatch(&mut s, &input, b::MOUSE_LEFT).unwrap();
        assert_eq!((s.pc, s.returns), (96, vec![48]));
        assert!(!s.pj.groups.enabled(0));
    }
}
#[test]
fn pj_compiled_button_uses_local_rect_and_hover_program() {
    let code = [
        PJ_HEADER.to_vec(),
        vec![0; 20],
        words(&[0x0102010a, 1, 2, 55, 512, 230, 541, 1, 1, 32]),
    ]
    .concat();
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"MENU".to_vec()].concat();
    names.resize(48, 0);
    let mut data = [b"PJGraphicDef".to_vec(), words(&[1]), vec![0; 3400]].concat();
    let r = &mut data[16..];
    r[0] = 5;
    r[68..72].copy_from_slice(b"menu");
    r[100..109].copy_from_slice(b"sheet.epa");
    r[164..172].copy_from_slice(b"play.bnm");
    r[3292..3300].copy_from_slice(&words(&[55f32.to_bits(), 512f32.to_bits()]));
    r[3368..3384].copy_from_slice(&words(&[0, 62, 176, 30]));
    let script = pajamas::Script::new(code, vec![], names)
        .unwrap()
        .definitions(&data)
        .unwrap();
    let mut s = start();
    let Output::Picture(k, asset) = script.step(&mut s).unwrap() else {
        panic!()
    };
    assert_eq!(asset, "sheet.epa");
    assert_eq!(s.pj.groups.animation(k), Some("play.bnm"));
    s.scene.pictures.insert(k, asset);
    s.scene.sprites.get_mut(&k).unwrap().size = Some([352, 320]);
    let crop = s.scene.sprites[&k].crop;
    assert_eq!(crop, Some([0, 62, 176, 30]));
    s.pj.groups
        .publish(k, [352, 320], crop, [[0, 62], [176, 62]])
        .unwrap();
    s.pj.groups.activate(1, 3);
    s.pj.groups.polling = true;
    pj_buttons::Groups::dispatch(
        &mut s,
        &InputFrame {
            pointer_x: 100,
            pointer_y: 520,
            ..Default::default()
        },
        0,
    )
    .unwrap();
    assert_eq!(s.scene.sprites[&k].crop, Some([176, 62, 176, 30]));
    assert_eq!(
        s.scene.layers([800, 600])[&(100002 + k as u32)]["rect"],
        serde_json::json!([55, 512, 176, 30])
    );
}
#[test]
fn pj_atlas_hover_cue_precedes_frame_selection() {
    let mut b = [
        b"ANM2".to_vec(),
        words(&[2, 96, 96, 116, 144, 144, 144]),
        vec![0x11],
        b"hover".to_vec(),
    ]
    .concat();
    b.resize(64, 0);
    b.push(0x20);
    b.extend_from_slice(b"tick.wav");
    b.resize(96, 0);
    b.extend(words(&[26, 0, 12, 0, 0, 16, 0, 26, 64, 12, 0, 0]));
    let (frames, cues) = pj_buttons::button_frames(&b).unwrap();
    assert_eq!(frames, [[0, 12], [64, 12]]);
    assert_eq!(cues.states[1].cue.as_deref(), Some("tick.wav"));
    b[120] = 1;
    assert!(pj_buttons::button_frames(&b).is_err());
}
#[test]
fn pj_compiled_sprite_does_not_expose_other_controls_on_shared_sheet() {
    let code = [
        PJ_HEADER.to_vec(),
        vec![0; 20],
        words(&[0x04000004, 6, 1, 0]),
    ]
    .concat();
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"LOGO".to_vec()].concat();
    names.resize(48, 0);
    let mut data = [b"PJGraphicDef".to_vec(), words(&[1]), vec![0; 3400]].concat();
    let r = &mut data[16..];
    r[0] = 1;
    r[68..72].copy_from_slice(b"logo");
    r[100..109].copy_from_slice(b"sheet.epa");
    r[3292..3300].copy_from_slice(&words(&[213f32.to_bits(), 306f32.to_bits()]));
    r[3368..3384].copy_from_slice(&words(&[0, 345, 397, 167]));
    let script = pajamas::Script::new(code, vec![], names)
        .unwrap()
        .definitions(&data)
        .unwrap();
    let mut s = start();
    let Output::Picture(k, asset) = script.step(&mut s).unwrap() else {
        panic!()
    };
    s.scene.pictures.insert(k, asset);
    s.scene.sprites.get_mut(&k).unwrap().size = Some([512, 512]);
    assert_eq!(s.scene.sprites[&k].crop, Some([0, 345, 397, 167]));
    assert_eq!(
        s.scene.layers([800, 600])[&100008]["rect"],
        serde_json::json!([213, 306, 397, 167])
    );
}
#[test]
fn pj_text_handle_writes_positions_style_and_rewinds_cp932_cells() {
    let script = pj(&[
        0x0300000b, 7, 20, 30, 200, 60, 16, 18, 22, 0x112233, 1, 0x03000303, 7, 16, 0x03000702, 7,
        0x03001303, 7, 0x30001, 0x03001403, 7, 0, 0x03001103, 7, 0x445566, 0x03001503, 7, 0x778899,
        0x03000403, 7, 0x0ffffff4, 0x03000702, 7, 0x03000403, 7, 3, 0x03000604, 7, 4, 1,
        0x03000303, 7, 20, 0x03001704, 7, 52, 63, 0x03000503, 7, 0, 0x03000503, 7, 1, 0x03000202,
        7, 0x03000303, 7, 25, 0x03000102, 7,
    ])
    .unwrap();
    let mut s = start();
    for _ in 0..13 {
        script.step(&mut s).unwrap();
    }
    assert_eq!(s.ints[&0x40000000], 7);
    let draw = |s: &State| {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        layers
    };
    let layers = draw(&s);
    let l = &layers[&150007];
    assert_eq!(l["rect"], serde_json::json!([52, 63, 200, 60]));
    let g = l["paint"]["glyphs"].as_array().unwrap();
    assert_eq!(
        g.iter()
            .map(|v| v["character"].as_str().unwrap())
            .collect::<String>(),
        "Le－１３left"
    );
    assert_eq!(g[0]["color"], serde_json::json!([17, 34, 51, 255]));
    assert_eq!(g[2]["color"], serde_json::json!([68, 85, 102, 255]));
    assert_eq!(
        g[2]["style"]["outline"]["color"],
        serde_json::json!([119, 136, 153, 255])
    );
    assert_eq!(g[2]["style"]["bold"], true);
    assert_eq!(g[2]["style"]["italic"], true);
    assert_eq!(g[5]["baseline"], serde_json::json!([36., 38.]));
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert!(s.pj.valid());
    script.step(&mut s).unwrap();
    assert!(!draw(&s).contains_key(&150007));
    script.step(&mut s).unwrap();
    assert_eq!(layers, draw(&s));
    script.step(&mut s).unwrap();
    assert!(!draw(&s).contains_key(&150007));
    script.step(&mut s).unwrap();
    assert_eq!(
        draw(&s)[&150007]["paint"]["glyphs"][0]["baseline"],
        serde_json::json!([0., 16.])
    );
    script.step(&mut s).unwrap();
    assert!(!draw(&s).contains_key(&150007));
}
#[test]
fn pj_text_ruby_and_fractional_shadow_use_box_local_state() {
    let script = pj(&[
        0x0300000b, 2, 40, 50, 200, 100, 20, 20, 36, 0xffffff, 1, 0x03001804, 2, 10, 10,
        0x03001906, 2, 0x66574a, 0x10002, 0x0ffefffe, 0x201918, 0x80000104, 0, 0, 2, 0x03001906, 2,
        0, 0, 0, 0, 0x03001906, 2, 0, 0x10000, 1, 0,
    ])
    .unwrap();
    let mut s = start();
    for _ in 0..4 {
        script.step(&mut s).unwrap();
    }
    s.scene
        .say(String::new(), r"\{日本|にほん}\n空".into(), false, true)
        .unwrap();
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    let g = &layers[&1502]["paint"]["glyphs"];
    assert_eq!(g[1]["character"], "に");
    assert_eq!(g[1]["baseline"], serde_json::json!([5., 0.]));
    assert_eq!(g[1]["size"], 10);
    assert_eq!(g[5]["baseline"], serde_json::json!([0., 56.]));
    assert_eq!(
        g[0]["style"]["shadow"]["offset"],
        serde_json::json!([0.5, -0.5])
    );
    script.step(&mut s).unwrap();
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert!(layers[&1502]["paint"]["glyphs"][0]["style"]["shadow"].is_null());
    assert!(script.step(&mut s).is_err());
}
#[test]
fn pj_wait_mark_replays_tiles_and_timed_images_after_snapshot() {
    let mut b = [
        b"ANM1".to_vec(),
        words(&[1, 48, 148]),
        vec![0],
        b"tick.epa".to_vec(),
    ]
    .concat();
    b.resize(48, 0);
    b.extend(words(&[
        6, 0, 0, 0, 20, 26, 0, 0, 11, 6, 0, 0, 0, 20, 26, 20, 0, 5, 100, 3, 0, 0, 0, 0, 0,
    ]));
    let mut m = pj_mark::Mark::read(&b, [710, 531]).unwrap();
    m.images()[0].1 = [40, 26];
    assert!(m.valid());
    let mut s = start();
    s.pj.marks[0] = Some(m);
    s.scene.say("".into(), "ok".into(), false, true).unwrap();
    let step = |s: &mut State, dt| {
        s.pj.advance(&mut s.scene, dt).unwrap();
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        layers.remove(&159999)
    };
    let first = step(&mut s, 16).unwrap();
    assert_eq!(first["rect"], serde_json::json!([710, 531, 20, 26]));
    assert_eq!(first, step(&mut s, 16).unwrap());
    assert_eq!(step(&mut s, 16).unwrap()["uv"][0], 0.5);
    step(&mut s, 16);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert_eq!(step(&mut s, 99).unwrap()["uv"][0], 0.5);
    assert_eq!(step(&mut s, 1).unwrap(), first);
    s.scene.waiting = false;
    assert!(step(&mut s, 1).is_none());
    b[48] = 99;
    assert!(pj_mark::Mark::read(&b, [0; 2]).is_err());
}
#[test]
fn pj_message_planes_keep_frame_and_opaque_art_separate() {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x80020003, 1, 0, 0x80020c03, 1, 1, 0x80020b02, 80, 0x80020501,
    ]));
    let mut names = b"PJADV_FL0001\x01\0\0\0panel".to_vec();
    names.resize(48, 0);
    let p = pajamas::Script::new(code, vec![], names).unwrap();
    let mut s = start();
    for _ in 0..2 {
        let Output::Picture(k, name) = p.step(&mut s).unwrap() else {
            panic!()
        };
        s.scene.pictures.insert(k, name);
    }
    s.scene.say("".into(), "test".into(), false, true).unwrap();
    p.step(&mut s).unwrap();
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&141002]["order"][0], 41011);
    assert_eq!(layers[&141003]["order"][0], 41014);
    assert_eq!(layers[&141002]["paint"]["tint"][3], 80);
    assert_eq!(layers[&141003]["paint"]["tint"][3], 255);
    p.step(&mut s).unwrap();
    assert!(s.scene.pictures.is_empty());
}
#[test]
fn pj_choice_alignment_uses_fixed_pitch_and_preserves_hit_area() {
    for (mode, left, top) in [(0, 380, 311), (1, 110, 307), (2, 170, 307), (3, 140, 307)] {
        let mut s = start();
        let p = pj(&[0x01010707, mode, 10, 7, 100, 0, 0, 0x03001003, 1, 20]).unwrap();
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        s.choice("AB".into(), 32).unwrap();
        s.scene.choose().unwrap();
        let mut layers = s.scene.layers([800, 644]);
        let before = layers[&1600]["rect"].clone();
        s.pj.decorate(&s.scene, &mut layers);
        assert_eq!(layers[&1600]["rect"], before);
        assert_eq!(
            layers[&1601]["rect"],
            serde_json::json!([left, top, 40, 20])
        );
        assert_eq!(layers[&1601]["paint"]["glyphs"][1]["baseline"][0], 20);
    }
}
#[test]
fn pj_skip_callbacks_are_not_script_addresses_and_auto_is_independent() {
    for (mode, expected) in [(1, 2), (2, 0x42), (3, 1), (4, 0x81)] {
        let mut s = start();
        let k = pj_buttons::Groups::key(2, 3).unwrap();
        s.pj.groups
            .register(k, [0, 0, 25, 12], 0xffff0000 | mode, None)
            .unwrap();
        s.pj.groups.activate(2, 1);
        s.pj.groups.polling = true;
        s.pj.skip = 0x800;
        pj_buttons::Groups::dispatch(&mut s, &InputFrame::default(), b::MOUSE_LEFT).unwrap();
        s.pj.input(0);
        assert_eq!(s.pj.skip, 0x800 | expected);
        assert!(s.returns.is_empty());
        pj_buttons::Groups::dispatch(&mut s, &InputFrame::default(), b::MOUSE_LEFT).unwrap();
        assert_eq!(s.pj.skip, 0x800);
    }
}
#[test]
fn pj_read_check_uses_message_id_and_recovers_persistent_skip_on_reread() {
    let p = pj(&[
        0x00101b02, 1, 0x03000802, 90, 0x80000307, 0, 16, 20, 90, 0, 0, 0x03000802, 90, 0x03000802,
        20, 0x80000307, 0, 16, 25, 90, 0, 0,
    ])
    .unwrap();
    let mut s = start();
    s.pj.skip = 0x42;
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    p.step(&mut s).unwrap();
    assert_eq!(s.pj.skip, 0x40);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    p.step(&mut s).unwrap();
    assert_eq!(s.pj.skip, 0x42);
}
#[test]
fn pj_getter_with_no_operand_keeps_following_opcode_and_skip_policy_separate() {
    let p = pj(&[
        0x00100c02, 1, 0x00200c02, 0x00100e02, 19, 0x00200e01, 0x00100f02, 1, 0x00200f01,
    ])
    .unwrap();
    let mut s = start();
    s.pj.skip = 0x842;
    s.pj.manual_confirm(b::MOUSE_LEFT);
    assert_eq!(s.pj.skip, 0x842);
    for result in [1, 3, 1] {
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], result);
    }
    s.pj.manual_confirm(b::DOWN);
    assert_eq!(s.pj.skip, 0x842);
    s.pj.manual_confirm(b::ENTER);
    assert_eq!(s.pj.skip, 0x800);
}
#[test]
fn pj_local_calendar_uses_civil_day_and_month() {
    let time = chrono::NaiveDate::from_ymd_opt(2024, 2, 29)
        .unwrap()
        .and_hms_opt(23, 58, 36)
        .unwrap();
    assert_eq!(pajamas::calendar(time), [2024, 2, 29, 23, 58, 36]);
    let ops = [
        0x00400001, 0x00400101, 0x00400201, 0x00400301, 0x00400401, 0x00400501,
    ];
    let p = pj(&ops).unwrap();
    let mut s = start();
    for i in 0..6 {
        let before = pajamas::calendar(chrono::Local::now().naive_local())[i];
        p.step(&mut s).unwrap();
        let after = pajamas::calendar(chrono::Local::now().naive_local())[i];
        assert!([before, after].contains(&s.ints[&0x40000000]));
    }
}
#[test]
fn pj_elapsed_time_queries_and_rollover_survive_snapshot() {
    let mut code = vec![0x00410002, 0x20000001];
    let cases = [
        (0, 0, 123456),
        (0, 1, 456),
        (0, 2, 3456),
        (0, 3, 123456),
        (1, 0, 123),
        (1, 1, 3),
        (1, 2, 123),
        (1, 3, 3723),
        (2, 0, 2),
        (2, 1, 2),
        (2, 2, 62),
        (3, 0, 169),
        (3, 1, 1),
        (3, 2, 1),
        (4, 9, 7),
        (5, 0, 7),
        (3, 3, 7),
    ];
    for (u, v, _) in cases {
        code.extend([0x00410103, u, v]);
    }
    code.extend([
        0x00410002, 235959, 0x00410103, 3, 0, 0x00410103, 0, 0, 0x00410103, 3, 0, 0x00410103, 0, 0,
        0x00410002, 0, 0x00410103, 3, 0,
    ]);
    let p = pj(&code).unwrap();
    let mut s = start();
    s.put(0x20000001, 1690203).unwrap();
    p.step(&mut s).unwrap();
    s.pj.play_time.tick(456);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    for (u, v, result) in cases {
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], result, "unit {u} scope {v}");
    }
    p.step(&mut s).unwrap();
    for (dt, h, ms) in [(1000, 23, 3600000), (1, 24, 1)] {
        s.pj.play_time.tick(dt);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], h);
        p.step(&mut s).unwrap();
        assert_eq!(s.ints[&0x40000000], ms);
    }
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
}
#[test]
fn pj_play_time_only_evaluates_operands_in_extended_profile() {
    for stride in [3400, 5752] {
        let mut def = b"PJGraphicDef".to_vec();
        def.extend(1u32.to_le_bytes());
        def.resize(16 + stride, 0);
        let p = pj(&[0x00410002, 0xffffffff, 0x00410103, 3, 0])
            .unwrap()
            .definitions(&def)
            .unwrap();
        let mut s = start();
        s.put(0x40000000, 123).unwrap();
        let result = p.step(&mut s);
        if stride == 3400 {
            result.unwrap();
            p.step(&mut s).unwrap();
            assert_eq!(s.ints[&0x40000000], 123);
            assert_eq!(s.pc, 52);
        } else {
            assert!(result.is_err());
        }
    }
}
#[test]
fn pj_faded_music_pause_replacement_and_file_flags() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x05000201, 0x04000902, 1, 0x05000504, 0x20000001, 2000, 1, 0x04000902, 1, 0x05000003, 1,
        0, 0x05000201, 0x05000504, 1, 800, 0, 0x05000201, 0x05000201, 0x05000003, 1, 0, 0x05000102,
        300, 0x05000201, 0x05000504, 1, 1200, 0, 0x04000902, 0, 0x05010101, 0x04000902, 1,
    ]));
    let mut files = vec![0; 48];
    files[..12].copy_from_slice(b"PJADV_FL0001");
    files[12] = 1;
    files[16..21].copy_from_slice(b"theme");
    let p = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    s.put(0x20000001, 1).unwrap();
    assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(matches!(p.step(&mut s).unwrap(),Output::PjMusic(0,n,true,2000) if n=="theme"));
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
    assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::PjMusicPause(true)
    ));
    assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::PjMusicPause(false)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::PjMusicPause(true)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::PjMusic(0, _, false, 0)
    ));
    assert!(matches!(p.step(&mut s).unwrap(), Output::Stop(0, 300)));
    assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::PjMusic(0, _, false, 1200)
    ));
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 0);
    assert!(matches!(p.step(&mut s).unwrap(), Output::StopEffects(0)));
    p.step(&mut s).unwrap();
    assert_eq!(s.ints[&0x40000000], 1);
}
#[test]
fn pj_thumb_probe_default_copy_write_and_release() {
    let p = pj(&[
        0x01031204, 2012, 10, 1, 0x01031204, 2012, 10, 0, 0x01031203, 2012, 0x30000001, 0x04040a03,
        5, 2012, 0x01031103, 2012, 10, 0x04000102, 2012,
    ])
    .unwrap();
    let mut s = start();
    s.put(0x30000001, 42).unwrap();
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::ThumbRead(2012, 10, false)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::ThumbRead(2012, 10, true)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::ThumbRead(2012, 42, true)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::ObjectCopy(5, 2012)
    ));
    assert!(matches!(
        p.step(&mut s).unwrap(),
        Output::ThumbWrite(2012, 10)
    ));
    s.pj.thumbnails
        .set(
            2012,
            agf::Bitmap {
                size: [1, 1],
                rgba: Arc::from([1, 2, 3, 4]),
            },
        )
        .unwrap();
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert!(s.pj.valid());
    assert_eq!(&*s.pj.thumbnails.0[&2012].rgba, &[1, 2, 3, 4]);
    p.step(&mut s).unwrap();
    assert!(s.pj.thumbnails.0.is_empty());
}
#[test]
fn pj_display_groups_replace_after_present_and_keep_independent_handles() {
    let mut raw = PJ_HEADER.to_vec();
    raw.resize(32, 0);
    raw.extend(words(&[
        0x80010104, 1, 1, 3, 0x80010204, 61, 1, 106, 0x80010204, 14, 1, 110, 0x80010004, 0, 0, 0,
        0x80010204, 0, 1, 2, 0x80010004, 0, 0, 4, 0x80010104, 2, 1, 3, 0x80010004, 0, 0, 0,
        0x80010104, 3, 1, 3, 0x05030003, 1, 1, 0x05030003, 1, 0,
    ]));
    let mut files = vec![0; 48];
    files[..12].copy_from_slice(b"PJADV_FL0001");
    files[12] = 1;
    files[16..20].copy_from_slice(b"test");
    let p = pajamas::Script::new(raw, vec![], files).unwrap();
    let mut s = start();
    for id in [1, 61, 14] {
        assert!(matches!(p.step(&mut s).unwrap(),Output::Picture(k,_) if k==id));
        assert_eq!(s.ints[&0x40000000], id);
    }
    assert_eq!(
        s.pj.planes.anchor(61, [100, 500], [1280, 720]),
        Some([380, 110])
    );
    assert_eq!(
        s.pj.planes.anchor(14, [100, 500], [1280, 720]),
        Some([800, 110])
    );
    assert_eq!(
        s.pj.planes.anchor(1, [100, 500], [800, 600]),
        Some([350, 100])
    );
    p.step(&mut s).unwrap();
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    p.step(&mut s).unwrap();
    let generated = s.pj.planes.slot(s.ints[&0x40000000]);
    assert!(generated > 0 && s.scene.sprites.contains_key(&generated));
    assert!(
        s.scene.sprites.contains_key(&1)
            && !s.scene.sprites.contains_key(&61)
            && !s.scene.sprites.contains_key(&14)
    );
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert!(s.scene.sprites.contains_key(&generated));
    p.step(&mut s).unwrap();
    p.step(&mut s).unwrap();
    assert_eq!(s.scene.sprites.keys().copied().collect::<Vec<_>>(), vec![3]);
    assert!(matches!(p.step(&mut s).unwrap(), Output::Movie(_, false)));
    assert!(matches!(p.step(&mut s).unwrap(), Output::Movie(_, true)));
}
#[test]
fn pj_extended_callbacks_use_release_and_distinct_key_slots() {
    for (event, key) in [
        (0, b::ENTER),
        (1, b::MOUSE_RIGHT),
        (2, b::MOUSE_MIDDLE),
        (7, b::ESCAPE),
        (14, b::SPACE),
        (15, b::PAGE_UP),
        (16, b::PAGE_DOWN),
        (17, b::HOME),
        (18, b::END),
    ] {
        let p = pj(&[
            0x01000f03, event, 56, 0x01000f03, event, 0, 0x01000401, 0x00101902, 400,
        ])
        .unwrap();
        let mut s = start();
        p.step(&mut s).unwrap();
        assert!(s.pj.valid());
        s.scene.waiting = true;
        assert_eq!(s.pj.groups.callback_edges(key, key, 0), 0);
        assert_eq!(s.pj.groups.callback_edges(0, key, key), 0);
        assert_eq!(s.pj.groups.callback_edges(key, 0, 0), key);
        let up = s.pj.groups.callback_edges(0, 0, key);
        assert_eq!(up, key);
        assert_eq!(pj_buttons::Groups::event(&mut s, up).unwrap(), 0);
        assert_eq!(s.pc, 56);
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        assert!(s.pj.groups.events.is_empty());
    }
    for (event, extended) in [(14, false), (19, true)] {
        let p = pj(&[
            0x01000f03,
            event,
            0,
            if extended { 0x00101902 } else { 0x00100102 },
            0,
        ])
        .unwrap();
        assert!(p.step(&mut start()).is_err());
    }
}
#[test]
fn pj_speaker_snapshots_replacement_and_removal() -> Result<()> {
    let script = pj(&[
        0x06010103, 16, 1, 0x06010104, 16, 2, 3, 0x06010202, 16, 0x06010001,
    ])?;
    let mut s = start();
    // Graphics are resolved on use. No filename table is needed to register a name.
    script.step(&mut s)?;
    script.step(&mut s)?;
    s.pj = serde_json::from_slice(&serde_json::to_vec(&s.pj)?)?;
    s.scene.speaker = "Lee".into();
    assert!(script.pending_speaker(&mut s).is_err());
    script.step(&mut s)?;
    assert!(script.pending_speaker(&mut s).is_err());
    script.step(&mut s)?;
    assert!(script.pending_speaker(&mut s)?.is_none());
    Ok(())
}
#[test]
fn pj_speaker_window_and_history_use_separate_tiles() -> Result<()> {
    let code = [
        PJ_HEADER.to_vec(),
        vec![0; 20],
        words(&[
            0x06010106, 16, 1, 2, 3, 4, 0x80000307, 0, 16, 20, 17, 0, 0, 0x80030101,
        ]),
    ]
    .concat();
    let mut files = [b"PJADV_FL0001".to_vec(), words(&[4])].concat();
    for name in ["name", "oldname", "face", "oldface"] {
        files.extend(name.as_bytes());
        files.resize(files.len() + 32 - name.len(), 0);
    }
    let script=pajamas::Script::new(code,b"PJADV_TF0001\0\0\0\0Lee\0text\0".to_vec(),files)?
        .definitions(b"[name]\nsrc=sheet.epa\nxpos=17\nypos=45\nfilepos=1,2,15,10\n[oldname]\nsrc=log.epa\nxpos=22\nypos=1\nfilepos=0,0,20,10\n[face]\nsrc=avatar.epa\nxpos=-11\nypos=33\n[oldface]\nsrc=old.epa\nxpos=38\nypos=0\n")?;
    let mut s = start();
    script.step(&mut s)?;
    script.step(&mut s)?;
    let sync = |s: &mut State| -> Result<_> {
        while let Some(Output::Picture(id, name)) = script.pending_speaker(s)? {
            s.scene.pictures.insert(id, name);
            s.scene.sprites.get_mut(&id).unwrap().size = Some([128, 128]);
        }
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        Ok(layers)
    };
    let l = sync(&mut s)?;
    assert_eq!(l[&141812]["rect"], serde_json::json!([17, 45, 15, 10]));
    assert_eq!(l[&141814]["rect"][0], -11);
    assert!(!l.contains_key(&1501));
    s.scene.waiting = false;
    script.step(&mut s)?;
    let l = sync(&mut s)?;
    assert!(l.contains_key(&141813) && l.contains_key(&141815));
    assert!(!l.contains_key(&141812) && !l.contains_key(&162000));
    s.pj.extra_input(&mut s.scene, crysirror_core::service::buttons::ESCAPE);
    s.scene.speaker = "Next".to_owned();
    let l = sync(&mut s)?;
    assert!(l.contains_key(&1501));
    assert!((141812..=141815).all(|k| !l.contains_key(&k)));
    Ok(())
}
#[test]
fn pj_context_timer_strict_wait_elapsed_query_and_indirect_write() -> Result<()> {
    let p = pj(&[
        0x01000801, 0x01000901, 0x01000a02, 20, 0x01002602, 0, 0x01000c03, 7, 0x40000000,
        0x01000b02, 0x0fffffff,
    ])?;
    let mut s = start();
    s.pj.advance(&mut s.scene, 100)?;
    p.step(&mut s)?;
    s.pj.advance(&mut s.scene, 20)?;
    p.step(&mut s)?;
    assert!(matches!(p.step(&mut s)?, Output::Frame));
    assert_eq!(s.scene.delay, 1);
    s.pj.advance(&mut s.scene, 1)?;
    p.step(&mut s)?;
    p.step(&mut s)?;
    p.step(&mut s)?;
    assert_eq!(s.ints[&0x20000007], 21);
    assert_eq!(s.ints[&0x40000000], -1);
    assert!(
        pj(&[0x01000c03, 0x0fffffff, 1])?
            .step(&mut start())
            .is_err()
    );
    Ok(())
}
#[test]
fn pj_inline_opaque_data_not_dispatched_or_valid_jump_targets() -> Result<()> {
    let p = pj(&[0x01008002, 2, 0x01000b02, 999, 0x01008103, 0x01000b02, 765])?;
    let mut s = start();
    p.step(&mut s)?;
    assert_eq!(s.pc, 48);
    p.step(&mut s)?;
    p.step(&mut s)?;
    assert_eq!(s.ints[&0x40000000], 765);
    assert!(
        pj(&[0x01000202, 48, 0x01008002, 2, 0x01000901, 0x01000901])?
            .step(&mut start())
            .is_err()
    );
    assert!(pj(&[0x01008002, u32::MAX]).is_err());
    Ok(())
}
#[test]
fn pj_duplicate_translate_and_retarget_preserves_original() -> Result<()> {
    let p = pj(&[
        0x04001704, 2051, 2050, 7, 0x04001504, 2051, 0x0ffffffd, 5, 0x04001604, 2051, 24, 10,
        0x04001604, 2051, 30, 0,
    ])?;
    let mut s = start();
    s.scene.pictures.insert(2050, "atlas.epa".into());
    s.scene.set_sprite(2050, 90, 10);
    let sp = s.scene.sprites.get_mut(&2050).unwrap();
    sp.size = Some([32, 20]);
    sp.crop = Some([0, 0, 8, 10]);
    for _ in 0..3 {
        p.step(&mut s)?;
    }
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(layers[&102052]["rect"], serde_json::json!([90, 10, 8, 10]));
    assert_eq!(layers[&102053]["rect"], serde_json::json!([87, 15, 8, 10]));
    assert_eq!(layers[&102053]["order"][0], 2057);
    assert_eq!(
        layers[&102053]["uv"],
        serde_json::json!([0.75, 0.5, 1., 1.])
    );
    assert!(p.step(&mut s).is_err());
    assert!(s.scene.valid() && s.pj.valid());
    Ok(())
}
#[test]
fn pj_layer_sidecar_uses_variable_anchor_and_explicit_axis_once() -> Result<()> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x04000004, 20, 1, 0x10000003, 0x04000004, 20, 1, 0,
    ]));
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"FADE".to_vec()].concat();
    names.resize(48, 0);
    let mut script = pajamas::Script::new(code, vec![], names)?;
    assert!(script.layer_definitions()?.contains("fade"));
    script.layer_definition(
        "fade",
        b"type=filter\r\nsrc=sheet.EPA\r\nypos=0\r\nfilepos=32,0,80,24\r\n",
    )?;
    script.layer_definition("fade", b"src=ignored.epa")?;
    assert!(script.layer_definitions()?.is_empty());
    let mut s = start();
    s.ints.insert(0x10000003, 3);
    assert!(matches!(script.step(&mut s)?,Output::Picture(20,name) if name=="sheet.EPA"));
    let crop = s.scene.sprites[&20].crop;
    assert_eq!(
        s.pj.planes.sized(20, [512, 512], crop, [1280, 720]),
        Some([600, 0])
    );
    assert_eq!(s.pj.planes.sized(20, [512, 512], crop, [1280, 720]), None);
    s.pj.planes.position(20, 2, [false, false]);
    script.step(&mut s)?;
    assert_eq!(s.pj.planes.sized(20, [512, 512], crop, [1280, 720]), None);
    Ok(())
}
#[test]
fn pj_bare_layer_centers_after_decode_and_rejects_unknown_positions() -> Result<()> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[0x04000004, 20, 1, 3, 0x04000004, 20, 1, 99]));
    let mut names = [b"PJADV_FL0001".to_vec(), words(&[1]), b"plate.epa".to_vec()].concat();
    names.resize(48, 0);
    let script = pajamas::Script::new(code, vec![], names)?;
    let mut s = start();
    script.step(&mut s)?;
    assert!(s.scene.sprites.contains_key(&20));
    assert_eq!(
        s.pj.planes.sized(20, [80, 24], None, [1280, 720]),
        Some([600, 348])
    );
    assert!(script.step(&mut s).is_err());
    Ok(())
}
#[test]
fn pj_window_returns_independent_handles_for_natural_size_and_position() -> Result<()> {
    let mut code = PJ_HEADER.to_vec();
    code.resize(32, 0);
    code.extend(words(&[
        0x80020003, 1, 0, 0x02000103, 0x10000001, 0x40000000, 0x80020c03, 2, 1, 0x02000103,
        0x10000002, 0x40000000, 0x04000304, 0x10000001, 100, 400, 0x04000304, 0x10000002, 30, 350,
        0x80020501, 0x04000304, 0x10000001, 1, 2,
    ]));
    let mut names = b"PJADV_FL0001\x02\0\0\0under".to_vec();
    names.resize(48, 0);
    names.extend(b"over");
    names.resize(80, 0);
    let script = pajamas::Script::new(code, vec![], names)?;
    let mut s = start();
    for (group, size) in [(11, [520, 72]), (14, [630, 130])] {
        let Output::Picture(slot, name) = script.step(&mut s)? else {
            panic!()
        };
        let handle = s.ints[&0x40000000];
        assert_eq!(handle as u32 >> 20, 0x800 | group);
        assert_eq!(s.pj.planes.slot(handle), slot);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some(size);
        s.scene.pictures.insert(slot, name);
        script.step(&mut s)?;
    }
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    assert!(s.pj.valid());
    script.step(&mut s)?;
    script.step(&mut s)?;
    let layers = s.scene.layers([800, 600]);
    assert_eq!(
        layers[&141002]["rect"],
        serde_json::json!([100, 400, 520, 72])
    );
    assert_eq!(
        layers[&141003]["rect"],
        serde_json::json!([30, 350, 630, 130])
    );
    script.step(&mut s)?;
    script.step(&mut s)?;
    assert!(s.scene.pictures.is_empty() && s.scene.sprites.is_empty());
    Ok(())
}
#[test]
fn pj_absolute_properties_share_state_with_motion_and_reject_bad_edges() -> Result<()> {
    let code = pj(&[
        0x04000c06,
        2050,
        10,
        20,
        50,
        60,
        0x04000d04,
        2050,
        100,
        150,
        0x04001105,
        2050,
        0x0fff_ffff,
        127,
        300,
        0x04000703,
        2050,
        80,
        0x04000c06,
        2050,
        10,
        20,
        200,
        60,
    ])?;
    let mut s = start();
    s.scene.set_sprite(2050, 20, 10);
    s.scene.pictures.insert(2050, "sheet.epa".into());
    s.scene.sprites.get_mut(&2050).unwrap().size = Some([100, 100]);
    for _ in 0..3 {
        code.step(&mut s)?;
    }
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    let layer = &layers[&102052];
    assert_eq!(layer["rect"], serde_json::json!([20, 10, 40, 40]));
    assert_eq!(layer["transform"]["scale_y"], 1.5);
    assert_eq!(layer["transform"]["scale_x"], 1.);
    assert_eq!(
        layer["paint"]["tint"],
        serde_json::json!([0, 127, 255, 255])
    );
    code.step(&mut s)?;
    let mut layers = s.scene.layers([800, 600]);
    s.pj.decorate(&s.scene, &mut layers);
    assert_eq!(
        layers[&102052]["transform"]["scale_x"],
        layers[&102052]["transform"]["scale_y"]
    );
    assert!(code.step(&mut s).is_err());
    assert_eq!(s.scene.sprites[&2050].crop, Some([10, 20, 40, 40]));
    Ok(())
}
#[test]
fn pj_window_routes_caption_visibility_and_minimize_in_order() -> Result<()> {
    use pajamas::PjWindow;
    let p = pj(&[
        0x00500302, 16, 0x00500202, 0x10000001, 0x00500001, 0x00500202, 1,
    ])?;
    let mut s = start();
    assert!(matches!(p.step(&mut s)?,Output::PjWindow(PjWindow::Caption(txt)) if txt=="Lee"));
    assert!(matches!(
        p.step(&mut s)?,
        Output::PjWindow(PjWindow::Visible(false))
    ));
    assert!(matches!(
        p.step(&mut s)?,
        Output::PjWindow(PjWindow::Minimize)
    ));
    assert!(matches!(
        p.step(&mut s)?,
        Output::PjWindow(PjWindow::Visible(true))
    ));
    Ok(())
}
#[test]
fn pj_packed_fade_takes_first_duration_only_above_threshold() -> Result<()> {
    let p = pj(&[0xff010004, 100, 15, 1, 0xff010004, 1, 30, 1])?;
    let mut s = start();
    assert!(matches!(p.step(&mut s)?, Output::Transition(1, 100)));
    assert!(matches!(p.step(&mut s)?, Output::Transition(1, 30)));
    Ok(())
}
#[test]
fn pj_click_wait_consumes_two_arguments_and_restores_remaining_time() -> Result<()> {
    let p = pj(&[
        0x80000202, 7, 0x10000001, 0x80000202, 7, 0, 0x80000202, 7, 0x0fffffff,
    ])?;
    let mut s = start();
    s.put(0x10000001, 30)?;
    let resume = |s: &mut State, dt, keys| {
        s.scene
            .resume(dt, &InputFrame::default(), keys, [800, 600], &mut s.pc)
    };
    p.step(&mut s)?;
    assert_eq!(s.pc, 44);
    assert!(!resume(&mut s, 20, 0)?);
    let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
    assert!(!resume(&mut s, 10, 0)?);
    assert!(resume(&mut s, 1, 0)?);
    for _ in 0..2 {
        p.step(&mut s)?;
        assert!(!resume(&mut s, 5000, 0)?);
        assert!(resume(&mut s, 0, b::MOUSE_LEFT)?);
    }
    assert!(pj(&[0x80000202, 1]).is_err());
    Ok(())
}
