use super::*;
use crate::room::{Library, Module, tests::message_services::scenario};
use crate::story::Scene;

fn background(name: &[u8], enabled: i32, next: i32, time: i32) -> Vec<u8> {
    let mut data: Vec<u8> = [2, enabled, next, time, 100, 0]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
    data.extend_from_slice(name);
    data.resize(284, 0);
    data
}

fn member(events: &[Vec<u8>]) -> Vec<u8> {
    let mut data = (events.len() as i32).to_le_bytes().to_vec();
    for event in events {
        data.extend(event);
    }
    data
}

fn source(bytes: &[u8]) -> Result<VoiceTrack> {
    VoiceTrack::from_bytes("silky/data/TEST.VO".into(), bytes)
}

fn room(bytes: &[u8]) -> Result<Room> {
    let mut body = b"\x0bTest\0".to_vec();
    for v in [3_i32, 22] {
        body.push(0x32);
        body.extend(v.to_be_bytes());
    }
    body.push(0x18);
    let module = scenario(body)?;
    let lib = Library::load(Module::parse("TEST.LIB", vec![0; 9])?)?;
    let mut room = Room::enter(
        &module,
        &lib,
        &Scene {
            background: "silky/layer/OLD.AKB".into(),
            ..Default::default()
        },
    )?;
    room.voice_track = Some(source(bytes)?);
    Ok(room)
}

fn layer(room: &Room) -> Option<(&str, u8)> {
    room.voice_track.as_ref()?.background_layer()
}

fn cold(room: &mut Room, bytes: &[u8]) -> Result<()> {
    *room = Room::decode_checkpoint(&room.checkpoint()?)?;
    room.voice_track
        .as_mut()
        .unwrap()
        .bind_source(source(bytes)?)
}

#[test]
fn typed_payload_lengths_links_and_bounds() -> Result<()> {
    let bg = background(b"Room.akb", 1, -1, 3150);
    assert!(source(&member(&vec![bg.clone(); 129])).is_ok());
    for end in [0, 3, 15, 23, 24, 283] {
        assert!(source(&member(&[bg[..end].to_vec()])).is_err());
    }
    for (offset, value) in [
        (0, 1_i32),
        (8, 1),
        (8, -2),
        (8, 0),
        (12, -1),
        (16, 99),
        (20, 1),
    ] {
        let mut bad = bg.clone();
        bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(source(&member(&[bad])).is_err());
    }
    let mut bad = bg.clone();
    bad[24..].fill(b'A');
    assert!(source(&member(&[bad])).is_err());
    assert!(source(&member(&[background(b"../bad.akb", 1, -1, 0)])).is_err());
    let mut extra = member(&[bg]);
    extra.push(0);
    assert!(source(&extra).is_err());
    Ok(())
}

#[test]
fn delayed_surface_fades_once_per_frame_and_survives_cold_restore() -> Result<()> {
    let data = member(&[background(b"New.akb", 1, -1, 3150)]);
    let mut r = room(&data)?;
    assert!(!r.tick_voice_track(100)?);
    assert!(!r.tick_voice_track(3249)?);
    cold(&mut r, &data)?;
    assert!(!r.tick_voice_track(90_000)?);
    for i in 1..=11 {
        assert!(r.tick_voice_track(90_000 + i)?);
        assert_eq!(layer(&r), Some(("silky/layer/NEW.AKB", (22 * i) as u8)));
        assert!(!r.tick_voice_track(90_000 + i)?);
        assert_eq!(r.scene.background, "silky/layer/OLD.AKB");
        if i == 5 {
            cold(&mut r, &data)?;
            assert!(!r.tick_voice_track(90_005)?);
        }
    }
    assert!(r.gallery_requests.is_empty());
    assert!(r.tick_voice_track(90_040)?);
    assert_eq!(r.gallery_requests, ["silky/layer/NEW.AKB"]);
    assert_eq!(r.scene.background, "silky/layer/NEW.AKB");
    assert_eq!(layer(&r), None);
    cold(&mut r, &data)?;
    assert!(!r.tick_voice_track(61)?);
    assert!(!r.tick_voice_track(62)?);
    assert_eq!(
        r.page.as_ref().unwrap().scene.background,
        r.scene.background
    );
    r.finish_voice_track()?;
    Ok(())
}

#[test]
fn long_frame_does_one_step_and_early_exit_walks_backward_links() -> Result<()> {
    let bytes = member(&[
        background(b"Last.akb", 0, -1, 12_000),
        background(b"First.akb", 1, 0, 200),
    ]);
    let mut r = room(&bytes)?;
    assert!(!r.tick_voice_track(100)?);
    assert!(r.tick_voice_track(11_100)?);
    assert_eq!(layer(&r), Some(("silky/layer/FIRST.AKB", 22)));
    r.suspend_voice_clock();
    assert!(!r.tick_voice_track(20_000)?);
    r.finish_voice_track()?;
    assert_eq!(r.scene.background, "silky/layer/LAST.AKB");
    let vars = serde_json::to_value(&r.vm.vars)?;
    assert_eq!(
        vars["records"][&((3_u32) << 16).to_string()],
        serde_json::to_value(vec![Value::Bytes(b"Last.akb".to_vec())])?
    );
    Ok(())
}

#[test]
fn simultaneous_roots_and_linked_restore_follow_record_order() -> Result<()> {
    let data = member(&[
        background(b"One.akb", 1, 2, 0),
        background(b"Two.akb", 1, -1, 0),
        background(b"End.akb", 0, -1, 100),
    ]);
    let mut r = room(&data)?;
    for frame in 0..12 {
        assert!(r.tick_voice_track(frame)?);
    }
    assert_eq!(r.scene.background, "silky/layer/TWO.AKB");
    assert_eq!(layer(&r), Some(("silky/layer/END.AKB", 0)));
    cold(&mut r, &data)?;
    assert!(!r.tick_voice_track(1000)?);
    assert!(!r.tick_voice_track(1088)?);
    assert!(r.tick_voice_track(1089)?);
    assert_eq!(layer(&r), Some(("silky/layer/END.AKB", 22)));
    Ok(())
}

#[test]
fn cold_binding_rejects_another_resource_or_impossible_fade() -> Result<()> {
    let data = member(&[background(b"New.akb", 1, -1, 20)]);
    let mut track = source(&data)?;
    assert!(
        track
            .bind_source(source(&member(&[background(b"Other.akb", 1, -1, 20)]))?)
            .is_err()
    );
    track.fades.insert(0, 22);
    assert!(track.bind_source(source(&data)?).is_err());
    track.elapsed_ms = 20;
    track.fades.insert(0, 17);
    assert!(track.bind_source(source(&data)?).is_err());
    Ok(())
}

fn message_fade_event() -> Vec<u8> {
    let mut event: Vec<_> = [4_i32, 1, -1, 30, 2, 0, 50, 5, 0, -1, 5, 34, -1]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
    for bank in [b"IncomingA.psb", b"IncomingB.psb"] {
        let mut field = [0; 260];
        field[..bank.len()].copy_from_slice(bank);
        event.extend(field);
    }
    member(&[event])
}

#[test]
fn voice_can_replace_the_visible_message_banks_while_the_page_is_waiting() -> Result<()> {
    let bytes = message_fade_event();
    let mut room = room(&bytes)?;
    room.bind_message_face(["silky/data/FIRST.PSB".into(), "silky/data/SECOND.PSB".into()])?;
    room.message_face.as_mut().unwrap().visible = true;
    assert!(!room.tick_voice_track(100)?);
    assert!(!room.tick_voice_track(129)?);
    assert!(room.tick_voice_track(130)?);
    assert_eq!(room.outgoing_face.as_ref().unwrap().generation, 1);
    assert_eq!(room.message_face.as_ref().unwrap().generation, 2);
    assert_eq!(room.message_face.as_ref().unwrap().scene.pose, Some(5));
    assert_eq!(room.voice_track.as_ref().unwrap().message_alpha(), Some(31));
    assert!(!room.tick_voice_track(130)?);
    cold(&mut room, &bytes)?;
    assert!(!room.tick_voice_track(4000)?);
    assert_eq!(room.voice_track.as_ref().unwrap().message_alpha(), Some(31));
    for now in 4001..4008 { assert!(room.tick_voice_track(now)?); }
    assert!(room.outgoing_face.is_none());
    assert!(room.message_face.as_ref().unwrap().visible);
    assert_eq!(room.voice_track.as_ref().unwrap().message_alpha(), None);
    assert!(!room.tick_voice_track(4010)?);
    room.finish_voice_track()?;
    assert_eq!(room.message_face.as_ref().unwrap().scene.idle, Some(34));
    Ok(())
}

#[test]
fn voice_message_preparation_does_not_advance_or_rebind_the_saved_face() -> Result<()> {
    let data = message_fade_event();
    let (mut live, _, _) = recorded_message(&data)?;
    let target = [
        "silky/data/INCOMINGA.PSB".into(),
        "silky/data/INCOMINGB.PSB".into(),
    ];
    live.bind_message_face(["silky/data/A.PSB".into(), "silky/data/B.PSB".into()])?;
    live.message_face.as_mut().unwrap().visible = true;
    assert!(!live.tick_voice_track(100)?);
    assert!(!live.tick_voice_track(129)?);
    cold(&mut live, &data)?;
    let snapshot = live.checkpoint()?;
    assert_eq!(live.voice_message_banks()?, Some(target.clone()));
    assert_eq!(live.checkpoint()?, snapshot);
    assert!(!live.tick_voice_track(900)?);
    assert!(live.tick_voice_track(901)?);
    assert_eq!(live.voice_message_banks()?, None);
    assert_eq!(live.outgoing_face.as_ref().unwrap().generation, 1);
    assert_eq!(live.message_face.as_ref().unwrap().models.banks(), &target);
    assert_eq!(live.voice_track.as_ref().unwrap().message_alpha(), Some(31));
    live.finish_voice_track()?;
    assert_eq!(live.voice_message_banks()?, None);
    Ok(())
}

#[test]
fn voice_message_preparation_skips_disabled_and_consumed_records() -> Result<()> {
    let mut data = message_fade_event();
    data[8..12].copy_from_slice(&0_i32.to_le_bytes());
    let (live, _, _) = recorded_message(&data)?;
    assert_eq!(live.voice_message_banks()?, None);
    data[8..12].copy_from_slice(&1_i32.to_le_bytes());
    let (mut live, _, _) = recorded_message(&data)?;
    let target = live.voice_message_banks()?.unwrap();
    live.bind_message_face(target.clone())?;
    live.message_face.as_mut().unwrap().visible = true;
    assert!(!live.tick_voice_track(100)?);
    assert_eq!(live.voice_message_banks()?, Some(target));
    assert!(live.tick_voice_track(130)?);
    assert!(live.outgoing_face.is_none());
    assert_eq!(live.voice_message_banks()?, None);
    Ok(())
}

#[test]
fn voice_prefetch_tracks_only_the_current_standing_pair_across_a_cold_switch() -> Result<()> {
    let mut a = message_fade_event()[4..].to_vec();
    a[0] = 3;
    a[8..12].copy_from_slice(&1_i32.to_le_bytes());
    a[28..32].copy_from_slice(&8_i32.to_le_bytes());
    let mut b = a.clone();
    b[4..8].copy_from_slice(&0_i32.to_le_bytes());
    b[8..12].copy_from_slice(&(-1_i32).to_le_bytes());
    b[12..16].copy_from_slice(&60_i32.to_le_bytes());
    b[28..32].copy_from_slice(&0_i32.to_le_bytes());
    let bytes = member(&[a, b]);
    let mut r = room(&bytes)?;
    let first = "silky/data/INCOMINGA.PSB";
    let other = "silky/data/INCOMINGB.PSB";
    let pair = crate::story::StandingModels::new([first.into(), other.into()]);
    pair.publish(&mut r.scene);
    r.model = Some((0, pair));
    assert!(!r.tick_voice_track(100)?);
    assert_eq!(r.voice_standing_bank(None), None);
    assert_eq!(r.voice_standing_bank(Some("unrelated")), None);
    assert_eq!(r.voice_standing_bank(Some(first)), Some(other));
    assert_eq!(r.scene.portrait.as_deref(), Some(first));
    assert!(r.tick_voice_track(130)?);
    assert_eq!(r.voice_standing_bank(Some(first)), Some(other));
    cold(&mut r, &bytes)?;
    assert_eq!(r.voice_standing_bank(Some(other)), Some(first));
    assert!(!r.tick_voice_track(200)?);
    assert!(r.tick_voice_track(230)?);
    assert_eq!(r.voice_standing_bank(Some(other)), Some(first));
    assert_eq!(r.voice_standing_bank(Some(first)), None);
    Ok(())
}

#[test]
fn portrait_records_share_the_clock_with_an_independent_background() -> Result<()> {
    let mut portrait: Vec<_> = [3_i32, 1, -1, 30, 2, 2, 80, 1, 1, 0, 12, 7, -1]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
    for bank in [b"A.psb", b"B.psb"] {
        let mut name = [0; 260];
        name[..bank.len()].copy_from_slice(bank);
        portrait.extend(name);
    }
    let bytes = member(&[background(b"One.akb", 1, -1, 20), portrait.clone()]);
    let mut room = room(&bytes)?;
    assert!(!room.tick_voice_track(100)?);
    assert!(room.tick_voice_track(130)?);
    assert_eq!(layer(&room), Some(("silky/layer/ONE.AKB", 22)));
    assert_eq!(room.scene.pose, Some(12));
    assert_eq!(room.scene.idle, Some(7));
    assert!(room.message_face.is_none());
    assert!(source(&member(&[portrait[..portrait.len() - 1].to_vec()])).is_err());
    portrait[..4].copy_from_slice(&4_i32.to_le_bytes());
    assert!(matches!(
        format::parse(&member(&[portrait]))?[0].effect,
        Effect::Portrait(PortraitCue {
            message_window: true,
            ..
        })
    ));
    Ok(())
}

#[test]
#[ignore = "requires the complete installed game VO inventory"]
fn installed_members_parse_or_identify_the_two_unreviewed_layouts() -> Result<()> {
    let root = std::env::var_os("KIMATEN_ROOM_CUES")
        .context("set KIMATEN_ROOM_CUES to the VO inventory")?;
    let mut backgrounds = 0;
    let mut accepted = 0;
    let mut rejected = Vec::new();
    for item in std::fs::read_dir(root)? {
        let path = item?.path();
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vo"))
        {
            continue;
        }
        let data = std::fs::read(&path)?;
        match format::parse(&data) {
            Ok(events) => {
                accepted += 1;
                backgrounds += events
                    .iter()
                    .filter(|e| matches!(e.effect, Effect::Background { .. }))
                    .count();
            }
            Err(e) => {
                assert!(format!("{e:#}").contains("record 0"));
                rejected.push(
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .to_ascii_uppercase(),
                );
            }
        }
    }
    rejected.sort();
    assert_eq!(rejected, ["KT_A0022.VO", "KT_A0067.VO"]);
    assert_eq!((accepted, backgrounds), (123, 10));
    Ok(())
}

fn recorded_message(data: &[u8]) -> Result<(Room, Module, Library)> {
    use crate::room::tests::message_services::call;
    let mut body = b"\x32\0\0\0\0\x33test.ogg\0".to_vec();
    call(&mut body, &[5, 18]);
    body.extend(b"\x33test.vo\0");
    for value in [0_i32, 10, 997] {
        body.push(0x32);
        body.extend(value.to_be_bytes());
    }
    body.push(0x34);
    call(&mut body, &[29]);
    body.extend(b"\x0bTest\0");
    call(&mut body, &[3, 22]);
    let script = scenario(body)?;
    let library = Library::load(Module::parse("TEST.LIB", vec![0; 9])?)?;
    let mut live = Room::enter(
        &script,
        &library,
        &Scene {
            background: "silky/layer/OLD.AKB".into(),
            ..Default::default()
        },
    )?;
    live.voice_loaded(&script, &library, source(data)?)?;
    Ok((live, script, library))
}

#[test]
fn restored_fade_requires_the_authored_incoming_banks_and_a_distinct_outgoing_pair() -> Result<()> {
    let data = message_fade_event();
    let (mut live, script, library) = recorded_message(&data)?;
    live.bind_message_face(["silky/data/A.PSB".into(), "silky/data/B.PSB".into()])?;
    live.message_face.as_mut().unwrap().visible = true;
    assert!(!live.tick_voice_track(100)?);
    assert!(live.tick_voice_track(130)?);
    cold(&mut live, &data)?;
    live.validate(&script, &library)?;
    let good = live.checkpoint()?;
    for swap in [true, false] {
        let mut staged = Room::decode_checkpoint(&good)?;
        let current = staged.message_face.as_mut().unwrap();
        let old = staged.outgoing_face.as_mut().unwrap();
        if swap {
            std::mem::swap(current, old);
            std::mem::swap(&mut current.generation, &mut old.generation);
        } else {
            let generation = old.generation;
            *old = serde_json::from_value(serde_json::to_value(current)?)?;
            old.generation = generation;
        }
        cold(&mut staged, &data)?;
        assert!(staged.validate(&script, &library).is_err());
    }
    assert_eq!(live.checkpoint()?, good);
    Ok(())
}

#[test]
fn restored_track_must_belong_to_the_suspended_message() -> Result<()> {
    let data = member(&[background(b"Test.akb", 1, -1, 10)]);
    let (live, script, library) = recorded_message(&data)?;
    let good = live.checkpoint()?;
    let mut staged = Room::decode_checkpoint(&good)?;
    staged.validate(&script, &library)?;
    // A different, valid VO and its own digest also pass the file-level checks.
    let mut other = source(&data)?;
    other.member = "silky/data/OTHER.VO".into();
    staged.voice_track = Some(other);
    let mut wrong_clip = Room::decode_checkpoint(&good)?;
    wrong_clip.page.as_mut().unwrap().voice = Some("silky/voice/OTHER.OGG".into());
    assert!(wrong_clip.validate(&script, &library).is_err());
    assert!(staged.validate(&script, &library).is_err());
    staged.page.as_mut().unwrap().voice = Some("silky/voice/OTHER.OGG".into());
    assert!(staged.validate(&script, &library).is_err());
    staged.voice_track = None;
    assert!(staged.validate(&script, &library).is_err());
    assert_eq!(good, live.checkpoint()?);
    Ok(())
}

#[test]
fn overdue_fades_cannot_disappear_or_rewind_a_reachable_chain() -> Result<()> {
    let data = member(&[
        background(b"First.akb", 1, 1, 10),
        background(b"Last.akb", 0, -1, 20),
    ]);
    let mut t = source(&data)?;
    t.elapsed_ms = 40;
    assert!(t.bind_source(source(&data)?).is_err());
    t.applied[1] = true;
    assert!(t.bind_source(source(&data)?).is_err());
    t.applied = vec![true, false];
    t.elapsed_ms = 10; // A completed surface needs more than its first tick.
    assert!(t.bind_source(source(&data)?).is_err());
    t.elapsed_ms = 40;
    assert!(t.bind_source(source(&data)?).is_err());
    t.fades.insert(1, 22);
    t.bind_source(source(&data)?)?;
    t.elapsed_ms = 21;
    t.fades.insert(1, 66);
    assert!(t.bind_source(source(&data)?).is_err());
    // A backwards link can legitimately be pending until the next pass.
    let backward = member(&[
        background(b"Last.akb", 0, -1, 10),
        background(b"First.akb", 1, 0, 10),
    ]);
    let mut r = room(&backward)?;
    for tick in 0..=21 {
        r.tick_voice_track(tick)?;
    }
    cold(&mut r, &backward)?;
    assert_eq!(layer(&r), Some(("silky/layer/LAST.AKB", 0)));
    Ok(())
}

#[test]
fn failed_message_exit_can_retry_without_losing_the_track_or_reapplying_the_surface() -> Result<()>
{
    let bytes = member(&[background(b"New.akb", 1, -1, 10)]);
    let mut r = room(&bytes)?;
    for i in 0..512 {
        r.vm.vars.replace_record(9, i, Some(vec![Value::Int(1)]))?;
    }
    let error = r.finish_voice_track().unwrap_err();
    assert!(error.to_string().contains("record capacity"));
    assert!(r.voice_track.as_ref().is_some_and(|t| t.events.len() == 1));
    r.vm.vars.clear_record_group(9);
    r.finish_voice_track()?;
    assert!(r.voice_track.is_none());
    assert_eq!(r.gallery_requests, ["silky/layer/NEW.AKB"]);
    let vars = serde_json::to_value(&r.vm.vars)?;
    assert_eq!(
        vars["records"][&((3_u32) << 16).to_string()],
        serde_json::to_value(vec![Value::Bytes(b"New.akb".to_vec())])?
    );
    Ok(())
}

#[test]
fn failed_link_write_keeps_the_fade_and_defers_its_successor() -> Result<()> {
    let data = member(&[
        background(b"First.akb", 1, 1, 0),
        background(b"Last.akb", 0, -1, 0),
    ]);
    let mut r = room(&data)?;
    for i in 0..512 {
        r.vm.vars.replace_record(9, i, Some(vec![Value::Int(1)]))?;
    }
    for i in 0..11 {
        assert!(r.tick_voice_track(i)?);
    }
    assert!(r.tick_voice_track(11).is_err());
    assert_eq!(layer(&r), Some(("silky/layer/FIRST.AKB", 242)));
    assert!(r.gallery_requests.is_empty());
    r.vm.vars.clear_record_group(9);
    assert!(r.tick_voice_track(12)?);
    assert_eq!(layer(&r), Some(("silky/layer/LAST.AKB", 22)));
    r.finish_voice_track()?;
    assert_eq!(
        r.gallery_requests,
        ["silky/layer/FIRST.AKB", "silky/layer/LAST.AKB"]
    );
    Ok(())
}
