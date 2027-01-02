// SPDX-License-Identifier: MPL-2.0
//! Function numbers of the program that runs files with script functions
//! (timestamp 0x4ea646ab, table at 0x57a670, 426 entries). Most entries are the
//! functions of the older program under a new number. Those keep one
//! implementation: this file gives them their old number and argument order.
//! The other entries, mostly about text and the pointer, are answered here.
use super::*;

/// First number here, first number in the older program, how many follow.
const SAME: [(u16, u16, u16); 51] = [
    (0, 0, 2),
    (2, 10, 1),
    (3, 14, 1),
    (4, 12, 1),
    (5, 15, 2),
    (9, 46, 1),
    (10, 50, 1),
    (12, 17, 2),
    (18, 2, 3),
    (27, 33, 1),
    (39, 161, 7),
    (46, 13, 1),
    (47, 65, 3),
    (52, 38, 2),
    (58, 362, 6),
    (64, 22, 1),
    (66, 24, 2),
    (71, 350, 12),
    (83, 168, 2),
    (85, 171, 1),
    (87, 343, 2),
    (90, 345, 2),
    (95, 21, 1),
    (96, 32, 1),
    (97, 42, 2),
    (99, 40, 2),
    (101, 35, 2),
    (106, 174, 11),
    (118, 186, 28),
    (146, 214, 26),
    (173, 240, 27),
    (200, 267, 14),
    (215, 282, 6),
    (223, 288, 28),
    (251, 316, 16),
    (268, 332, 11),
    (281, 68, 9),
    (291, 77, 1),
    (293, 78, 31),
    (325, 109, 19),
    (344, 128, 6),
    (350, 134, 8),
    (358, 142, 2),
    (361, 144, 17),
    (388, 402, 2),
    (390, 372, 10),
    (403, 368, 3),
    (416, 30, 1),
    // Music has one channel here. The older numbers alternate between two.
    (378, 382, 1),
    (386, 398, 1),
    (387, 400, 1),
];

fn known(number: u16) -> Option<u16> {
    if (379..=385).contains(&number) {
        return Some(384 + 2 * (number - 379));
    }
    SAME.iter()
        .find(|(first, _, count)| (*first..first + count).contains(&number))
        .map(|(first, old, _)| old + (number - first))
}

// The VER-1.00 header selects the 602-entry switch at 0x70c8f4
// (timestamp 0x6736fa45). Translate to split numbers before applying SAME.
// Each row is (first selector, first split selector, length).
const VER100: &[(u16, u16, u16)] = &[
    (0, 0, 3),
    (4, 4, 2),
    (23, 12, 2),
    (29, 19, 2),
    (35, 24, 2),
    (41, 29, 2),
    (44, 31, 1),
    (71, 104, 2),
    (87, 58, 8),
    (102, 71, 12),
    (116, 83, 3),
    (120, 87, 2),
    (127, 90, 1),
    (130, 91, 1),
    (136, 98, 1),
    (137, 97, 1),
    (145, 101, 3),
    (153, 106, 2),
    (156, 108, 1),
    (175, 118, 7),
    (213, 156, 2),
    (221, 162, 1),
    (232, 173, 5),
    (241, 178, 1),
    (251, 188, 1),
    (257, 187, 1),
    (275, 211, 1),
    (279, 210, 1),
    (287, 223, 4),
    (294, 230, 1),
    (373, 281, 3),
    (378, 286, 4),
    (382, 291, 1),
    (384, 291, 1),
    (387, 294, 1),
    (392, 298, 4),
    (401, 307, 1),
    (409, 315, 1),
    (411, 316, 1),
    (426, 323, 1),
    (431, 326, 1),
    (476, 358, 1),
    (498, 361, 14),
    (513, 375, 3),
    (526, 380, 1),
    (527, 381, 1),
    (540, 393, 5),
];

fn ver100(number: u16, args: &mut Vec<Argument>) -> Result<u16> {
    // Plane setup uses visual -1 to clear the current background.
    if number == 153 && integer::<5>(args)?[0] == -1 {
        args.clear();
        return Ok(107);
    }
    if number == 378 {
        // Solid objects specify opposite corners, including offscreen origins.
        let [_, x, y, right, bottom, ..] = integer::<13>(args)?;
        args[3].value = right.checked_sub(x).context("solid width overflow")?;
        args[4].value = bottom.checked_sub(y).context("solid height overflow")?;
    }
    if (537..=539).contains(&number) {
        // The final sound option has no effect when clear.
        let count = [6, 7, 9][usize::from(number - 537)];
        ensure!(
            args.len() == count && args.last() == Some(&Argument { tag: 0, value: 0 }),
            "unsupported NeXAS sound options for function {number}"
        );
        args.pop();
        return Ok(390 + (number - 537));
    }
    if number == 25 {
        ensure!(args.len() == 2 && args[0].tag == 1, "bad save restriction");
        integer::<1>(&args[1..])?;
        args.pop();
        return Ok(15);
    }
    if number == 3 {
        ensure!(
            args.len() == 8 && args[0].tag == 1,
            "bad VER-1.00 movie request"
        );
        ensure!(
            integer::<4>(&args[4..])? == [0; 4],
            "unsupported VER-1.00 movie options"
        );
        integer::<3>(&args[1..4])?;
        args.truncate(4);
        return Ok(3);
    }
    if number == 386 {
        // The extra final option is clear in the ordinary removal path.
        let [_, _, option] = integer(args)?;
        ensure!(option == 0, "unsupported NeXAS removal option {option}");
        args.pop();
        return Ok(293);
    }
    VER100
        .iter()
        .find(|(first, _, count)| (*first..first + count).contains(&number))
        .map(|(first, split, _)| split + (number - first))
        .with_context(|| format!("unsupported NeXAS VER-1.00 function {number}"))
}

/// Channel of the voices that a script plays by their file name.
const VOICE: u32 = 82;

pub(super) enum Call {
    VisualSize(usize),
    Known(u16, Vec<Argument>),
    Value(i32),
    Text(Vec<u8>),
    Wait(Wait),
}

/// Bytes of the first `count` characters of a CP932 text.
fn offset(text: &[u8], count: i32) -> usize {
    let mut at = 0;
    for _ in 0..count {
        match text.get(at) {
            Some(0x81..=0x9f | 0xe0..=0xfc) => at += 2,
            Some(_) => at += 1,
            None => break,
        }
    }
    at.min(text.len())
}

/// The character index of a text inside another one, or -1.
fn find(text: &[u8], part: &[u8]) -> i32 {
    let mut index = 0;
    let mut at = 0;
    while at + part.len() <= text.len() {
        if text[at..].starts_with(part) {
            return index;
        }
        at += offset(&text[at..], 1).max(1);
        index += 1;
    }
    -1
}

fn range(text: &[u8], [start, count]: [i32; 2]) -> std::ops::Range<usize> {
    let start = offset(text, start);
    start..start + offset(&text[start..], count)
}

// VER-1.00 reserves slot 1000 for a full-screen overlay.
pub(super) fn valid_slot(modern: bool, id: i32) -> bool {
    (0..512).contains(&id) || (modern && (512..=1000).contains(&id))
}

#[test]
fn overlay_slot_is_versioned() {
    assert!(valid_slot(true, 1000));
    assert!(!valid_slot(false, 1000));
    assert!(!valid_slot(true, -1));
}

/// A picture object without a picture.
fn empty(s: &mut Session, slot: Argument, [x, y, flags]: [i32; 3]) -> Result<()> {
    let [id] = integer(&[slot])?;
    ensure!(valid_slot(s.script.renumbered, id), "bad sprite slot");
    let mut picture = Sprite::plain([x, y, 0, 0], serde_json::Value::Null, flags);
    picture.parts.clear();
    s.screen.sprites.insert(id, picture);
    s.sprite_sources.remove(&id);
    Ok(())
}

// The selected plane owns the visual, objects and atlas bindings. Move
// these together so a temporary plane can reuse the same object numbers.
fn plane_call(s: &mut Session, number: u16, args: &[Argument]) -> Result<Option<Call>> {
    let value = match number {
        // The plane initialization routine also centers an empty visual.
        156 if s.screen.visual.is_none() => {
            let [time, _, _, _, _, _] = integer(args)?;
            ensure!(time == 0, "timed zoom without a visual");
            s.screen.reset_zoom();
            0
        }
        173 | 174 => {
            integer::<0>(args)?;
            return Ok(Some(Call::VisualSize(usize::from(number - 173))));
        }
        285 | 286 => {
            integer::<0>(args)?;
            s.screen.offset.offset[usize::from(number - 285)]
        }
        516 | 517 => {
            let [id] = integer(args)?;
            ensure!((0..=255).contains(&id), "invalid NeXAS plane {id}");
            if number == 516 && id != s.plane {
                let (screen, sources) = s.planes.remove(&id).unwrap_or_default();
                s.planes.insert(
                    s.plane,
                    (
                        std::mem::replace(&mut s.screen, screen),
                        std::mem::replace(&mut s.sprite_sources, sources),
                    ),
                );
                s.plane = id;
            } else if number == 517 {
                ensure!(id != s.plane, "cannot delete active NeXAS plane {id}");
                s.planes.remove(&id);
            }
            0
        }
        520 => {
            let [time, x, y, wait] = integer(args)?;
            s.screen.pan.go(s.time, duration(time), [x, y], false)?;
            if wait != 0 && s.screen.pan.moving() {
                return Ok(Some(Call::Wait(Wait::Camera(282))));
            }
            0
        }
        522 => {
            integer::<0>(args)?;
            s.plane
        }
        _ => return Ok(None),
    };
    Ok(Some(Call::Value(value)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    s: &mut Session,
    assets: &Assets,
    host: &mut dyn HostServices,
    client: ClientId,
    number: u16,
    mut args: Vec<Argument>,
    names: Names<'_>,
) -> Result<Call> {
    if names.script.renumbered {
        if let Some(result) = plane_call(s, number, &args)? {
            return Ok(result);
        }
        if number == 22 {
            integer::<0>(&args)?;
            return Ok(Call::Value(i32::from(s.window_flag)));
        }
    }
    let number = if names.script.renumbered {
        ver100(number, &mut args)?
    } else {
        number
    };
    let a = &args[..];
    let word = |value| Argument { tag: 0, value };
    // The program goes on without a picture that no archive has.
    if number == 281 && a.len() == 9 && assets.path("system", &filename(names, a[1])?).is_err() {
        let [x, y, flags] = integer(&a[2..5])?;
        empty(s, a[0], [x, y, flags])?;
        return Ok(Call::Value(0));
    }
    if let Some(old) = known(number) {
        // Only the order or the number of the arguments differs.
        match number {
            // The last one says that the movie may be skipped.
            3 => {
                ensure!(args.len() == 4, "bad movie request");
                args.pop();
            }
            84 => {
                let [first, cancel, save, time] = integer(a)?;
                args = [first, cancel, time, save].map(word).into();
            }
            85 => {
                ensure!(a.len() == 6, "bad button menu");
                names.raw(a[0])?;
                let [group, first, cancel, save, time] = integer(&a[1..])?;
                args = [group, first, cancel, time, save].map(word).into();
            }
            87 if !names.script.renumbered => args.push(word(0)),
            // The name of a button group was added.
            323 => {
                ensure!(a.len() == 5, "bad picture button");
                names.raw(a[1])?;
                args.remove(1);
                args.push(word(0));
            }
            _ => {}
        }
        return Ok(Call::Known(old, args));
    }
    // Entries without a function return zero.
    let mut value = 0;
    match number {
        // Edge effects while the menu speed changes: no visible part here.
        7 | 8 => {
            integer::<0>(a)?;
        }
        // Whether saving and the way back to the title are allowed, and the
        // message for the player if not.
        14 | 16 => {
            integer::<1>(a)?;
        }
        15 | 17 => {
            ensure!(a.len() == 1, "bad menu message");
            filename(names, a[0])?;
        }
        21 => {
            let [kind, mask] = integer(a)?;
            let old = match kind {
                1 => 5,
                2 => 6,
                4 => 7,
                8 => 8,
                _ => bail!("unsupported NeXAS extra menu {kind}"),
            };
            return Ok(Call::Known(old, vec![word(mask)]));
        }
        24 => {
            let old = if integer::<1>(a)? == [0] { 45 } else { 44 };
            return Ok(Call::Known(old, Vec::new()));
        }
        // Going on with the latest save at once is an option of the program's
        // own settings, which is off.
        25 => {
            integer::<1>(a)?;
        }
        // The way back to the previous choice is not offered.
        29 => {
            ensure!(a.len() == 2, "bad return message");
            integer::<1>(&a[..1])?;
        }
        // The settings for automatic saves. They are on.
        30 => value = i32::from((0..3).contains(&integer::<1>(a)?[0])),
        // Loads a table for function 33.
        31 => {
            ensure!(a.len() == 2, "bad table request");
            integer::<1>(&a[..1])?;
            assets.path("config", &filename(names, a[1])?)?;
        }
        32 => {
            integer::<1>(a)?;
        }
        35 => {
            ensure!(a.len() == 1, "bad file question");
            let name = filename(names, a[0])?;
            value = i32::from(assets.known(&name) || assets.voice(&name).is_some());
        }
        // The mouse pointer of the program.
        50 | 51 => {
            integer::<0>(a)?;
        }
        54..=56 => {
            integer::<0>(a)?;
            let [x, y] = [s.input.pointer_x, s.input.pointer_y];
            let [w, h] = assets.canvas.map(|n| n as i32);
            value = match number {
                54 => i32::from((0..w).contains(&x) && (0..h).contains(&y)),
                55 => x,
                _ => y,
            };
        }
        57 => {
            let button = match integer(a)? {
                [0] => buttons::MOUSE_LEFT,
                [1] => buttons::MOUSE_RIGHT,
                _ => 0,
            };
            value = i32::from(s.input.buttons_pressed & button != 0);
        }
        65 => {
            integer::<0>(a)?;
            value = s.event;
        }
        // Shown after the program has skipped to the next choice.
        103 => {
            ensure!(a.len() == 1, "bad skip message");
            filename(names, a[0])?;
        }
        104 | 105 => {
            integer::<0>(a)?;
        }
        // A cross-fade that also closes the message window.
        172 => {
            integer::<2>(a)?;
            s.screen.dialogue = None;
            return Ok(Call::Known(192, args));
        }
        417 => {
            ensure!(a.len() == 1, "bad voice request");
            let name = filename(names, a[0])?;
            if let Some(path) = assets.voice(&name) {
                return Ok(Call::Wait(play(host, client, path, VOICE, false, 100)?));
            }
        }
        418 => {
            integer::<0>(a)?;
            host.submit_audio(
                client,
                AudioRequest::Stop {
                    channel: VOICE,
                    fade_ms: 0.,
                },
            )?;
        }
        419 => {
            integer::<0>(a)?;
            return Ok(Call::Wait(Wait::Playing(vec![VOICE])));
        }
        420 => {
            integer::<0>(a)?;
            value = i32::from(host.audio_playing(client, VOICE)?);
        }
        421..=425 => {
            let text = names.raw(*a.first().context("missing text")?)?;
            let rest = &a[1..];
            match number {
                421 => {
                    let [index, part] = rest else {
                        bail!("bad text insertion")
                    };
                    let at = offset(text, integer::<1>(&[*index])?[0]);
                    let mut text = text.to_vec();
                    text.splice(at..at, names.raw(*part)?.iter().copied());
                    return Ok(Call::Text(text));
                }
                422 => {
                    let mut text = text.to_vec();
                    text.drain(range(&text, integer(rest)?));
                    return Ok(Call::Text(text));
                }
                423 => return Ok(Call::Text(text[range(text, integer(rest)?)].to_vec())),
                424 => {
                    let [part] = rest else {
                        bail!("bad text search")
                    };
                    value = find(text, names.raw(*part)?);
                }
                _ => {
                    integer::<0>(rest)?;
                    let mut at = 0;
                    while at < text.len() {
                        at += offset(&text[at..], 1).max(1);
                        value += 1;
                    }
                }
            }
        }
        // Overlay movies of the fights (speed lines, flashes). The object takes
        // its place in the picture list, but shows nothing.
        292 => {
            ensure!(a.len() == 5, "bad effect movie arguments");
            filename(names, a[1])?;
            empty(s, a[0], integer(&a[2..])?)?;
        }
        11 | 37 | 38 | 214 | 324 => {}
        _ => bail!("unsupported NeXAS function {number}"),
    }
    Ok(Call::Value(value))
}

#[test]
fn numbers_follow_the_older_program() {
    for (number, old) in [
        (0, 0),
        (20, 4),
        (62, 366),
        (82, 361),
        (124, 192),
        (171, 239),
        (199, 266),
        (292, 0),
        (322, 107),
        (379, 384),
        (385, 396),
        (386, 398),
        (389, 403),
        (425, 0),
    ] {
        assert_eq!(known(number).unwrap_or(0), old, "{number}");
    }
    let mut seen = std::collections::BTreeSet::new();
    assert!((0..426).filter_map(known).all(|old| seen.insert(old)));
}

#[test]
fn texts_are_counted_in_characters() {
    // "燕@AB" in CP932. The second byte of a character may be an "@".
    let name = b"\x89\x8d@AB";
    assert_eq!(find(name, b"@"), 1);
    assert_eq!(find(b"\x83@A", b"@"), -1);
    assert_eq!(find(b"@v1", b"@v"), 0);
    assert_eq!(find(b"", b"@"), -1);
    assert_eq!(&name[range(name, [2, 1])], b"A");
    assert_eq!(&name[range(name, [0, 2])], b"\x89\x8d@");
    assert_eq!(range(name, [9, 9]), 5..5);
    assert_eq!(offset(b"\x81", 3), 1);
}

#[test]
fn ver100_uses_its_own_dispatch_table() {
    for (number, old) in [
        (0, 0),
        (5, 15),
        (93, 22),
        (136, 43),
        (137, 42),
        (145, 35),
        (175, 186),
        (213, 224),
        (214, 225),
        (221, 230),
        (234, 242),
        (275, 278),
        (251, 255),
        (526, 386),
        (527, 388),
        (257, 254),
        (279, 277),
        (498, 144),
        (509, 155),
        (87, 362),
        (92, 367),
        (104, 352),
        (113, 361),
        (127, 345),
        (373, 68),
        (382, 77),
        (409, 100),
        (431, 110),
    ] {
        assert_eq!(known(ver100(number, &mut vec![]).unwrap()), Some(old));
    }
    for n in [6, 601, 602, u16::MAX] {
        assert!(
            ver100(n, &mut vec![])
                .unwrap_err()
                .to_string()
                .contains(&n.to_string())
        );
    }
}

#[test]
fn ver100_removal_checks_the_extra_option() {
    let mut args = [7, 1, 2].map(|value| Argument { tag: 0, value }).to_vec();
    assert!(ver100(386, &mut args).is_err());
    args[2].value = 0;
    assert_eq!(known(ver100(386, &mut args).unwrap()), Some(78));
    assert_eq!(integer::<2>(&args).unwrap(), [7, 1]);
    assert!(ver100(386, &mut args).is_err());
}

#[test]
fn ver100_movie_accepts_default_extra_options() {
    let mut args = [0, 80, 0, 1, 0, 0, 0, 0]
        .map(|value| Argument { tag: 0, value })
        .to_vec();
    args[0].tag = 1;
    args[6].value = 1;
    assert!(ver100(3, &mut args).is_err());
    args[6].value = 0;
    assert_eq!(ver100(3, &mut args).unwrap(), 3);
    assert_eq!(integer::<3>(&args[1..]).unwrap(), [80, 0, 1]);
    assert!(ver100(3, &mut args).is_err());
}

#[test]
fn ver100_sound_and_save_options() {
    for (number, count, split) in [(537, 6, 390), (538, 7, 391), (539, 9, 392), (25, 2, 15)] {
        let mut args = vec![Argument { tag: 0, value: 0 }; count];
        args[usize::from(matches!(number, 538 | 539))].tag = 1;
        assert_eq!(ver100(number, &mut args).unwrap(), split);
        assert_eq!(args.len(), count - 1);
        assert!(ver100(number, &mut args).is_err());
    }
}

#[test]
fn ver100_solids_use_opposite_corners() {
    let mut args = [0, 3, -12, 20, 0, 0, 0, 0, 0, 0, 100, 100, 100]
        .map(|value| Argument { tag: 0, value })
        .to_vec();
    assert_eq!(known(ver100(378, &mut args).unwrap()), Some(73));
    assert_eq!(integer::<4>(&args[1..5]).unwrap(), [3, -12, 17, 12]);
    args[1].value = i32::MIN;
    assert!(ver100(378, &mut args).is_err());
}

#[test]
fn ver100_plane_state_and_queries() -> Result<()> {
    let mut s = Session::default();
    let word = |value| Argument { tag: 0, value };
    assert!(matches!(
        plane_call(&mut s, 156, &[0, 100, 100, 0, 0, 0].map(word))?,
        Some(Call::Value(0))
    ));
    s.screen.visual = Some("first".into());
    for n in 173..=174 {
        assert!(
            matches!(plane_call(&mut s,n,&[])?, Some(Call::VisualSize(i)) if i == usize::from(n-173))
        );
    }
    s.screen.offset.offset = [8, 9];
    for (n, expected) in [(285, 8), (286, 9)] {
        assert!(matches!(plane_call(&mut s,n,&[])?,Some(Call::Value(v)) if v == expected));
    }
    plane_call(&mut s, 516, &[word(100)])?;
    assert!(s.screen.visual.is_none());
    assert!(matches!(
        plane_call(&mut s, 522, &[])?,
        Some(Call::Value(100))
    ));
    plane_call(&mut s, 520, &[0, 2, 3, 0].map(word))?;
    assert_eq!(s.screen.pan.target(0), 2);
    plane_call(&mut s, 516, &[word(0)])?;
    assert_eq!(s.screen.visual.as_deref(), Some("first"));
    plane_call(&mut s, 517, &[word(100)])?;
    assert!(s.planes.is_empty());
    Ok(())
}

#[test]
fn ver100_clear_visual_sentinel() {
    let mut args = [-1, 0, 100, 100, 100]
        .map(|value| Argument { tag: 0, value })
        .to_vec();
    assert_eq!(known(ver100(153, &mut args).unwrap()), Some(175));
    assert!(args.is_empty());
    assert!(ver100(153, &mut args).is_err());
}
