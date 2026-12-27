//! The remakes from 2003 on, with scripts made here.

mod common;

use common::V::*;
use common::*;
use crysirror_ai5win::profile::Game;
use crysirror_system35::io::vk;

const DATA: u32 = 0x1_2000;
const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];

/// A page of a remake: a table of one place comes first in the file.
fn paged(code: Vec<u8>) -> Vec<u8> {
    [&1u32.to_le_bytes()[..], &0u32.to_le_bytes(), &code].concat()
}
/// Fill a part of a surface.
fn fill(p: Page, surface: usize, c: u32, r: [u32; 4]) -> Page {
    p.set(1, surface as u32)
        .sys(13, &[N(c), N(0xff_ffff)])
        .sys(11, &[N(2), N(r[0]), N(r[1]), N(r[2]), N(r[3])])
        .set(1, 0)
}

#[test]
fn choices_come_in_groups_and_libraries_stay() {
    let s = Setup::new(Game::Kakyuusei2);
    // The library writes a word, and leaves a subroutine behind.
    let library = s
        .page()
        .word(10, N(5))
        .raw(&[0x1c])
        .v(N(3))
        .to("end")
        .raw(&[9, 7, 0])
        .v(N(0x1_2345))
        .raw(&[0, 0])
        .label("end")
        .raw(&[0])
        .done();
    let entry = |p: Page, no: u32, end: &'static str| {
        p.op(Op::Choice)
            .params(&[N(no)])
            .to(end)
            .raw(&[0])
            .label(end)
    };
    let page = s
        .page()
        .sys(8, &[N(2), S("LIB.LIB")])
        .raw(&[0x1d])
        .params(&[N(3)]);
    // The argument keeps more than 16 bits.
    let page = page.raw(&[0x16, 11, 0xf6, 7, 0, 0xff, 0]);
    let page = page.raw(&[0x1b]).params(&[N(4)]);
    let page = entry(entry(page, 30, "a"), 40, "b")
        .define(2, "p2", |p| {
            p.sys(16, &[N(1)])
                .word(0, W(18))
                .raw(&[7])
                .v(N(2))
                .raw(&[0])
                .v(N(0x8006))
                .raw(&[0])
        })
        .op(Op::Choose)
        .params(&[N(4)])
        .word(1, N(9))
        // A number is found again in the settings.
        .sys(27, &[N(1), S("Msg"), S("Speed"), N(7)])
        .sys(27, &[N(0), S("msg"), S("speed"), N(1)])
        .word(2, W(18))
        .sys(26, &[N(3), N(77)])
        .sys(26, &[N(4), N(77)])
        .word(3, W(18))
        .sys(4, &[N(1), N(1)])
        .stop()
        .done();
    let p = s.profile.clone();
    let mut h = s
        .file("START.MES", paged(page))
        .file("LIB.LIB", paged(library))
        .run();
    h.steps(5);
    h.press(vk::RETURN).steps(2);
    assert_eq!(h.log(), [""; 0]);
    let save = h.save("FLAG01");
    assert_eq!(
        [10, 0, 1, 2, 3].map(|i| word(&p, &save, i)),
        [5, 40, 9, 7, 1]
    );
    assert_eq!(long(&p, &save, 11), 0x1_2345);
}

#[test]
fn the_window_lies_above_the_screen() {
    let s = Setup::new(Game::Doukyuusei2008);
    let p = s.page().raw(&[]);
    // The frame is red, the text surface has one letter.
    let p = fill(p, 4, 0xff_0000, [0, 0, 639, 73]);
    let p = p
        .set(1, 1)
        .sys(13, &[N(0), N(0xff_ffff)])
        .sys(11, &[N(10), N(0), N(0), N(639), N(479)])
        .set(9, 0)
        .text("あ")
        .set(1, 0)
        .util(&[N(1), N(3), N(1)])
        .word(5, N(1))
        .stop()
        .done();
    let mut h = s.file("START.MES", paged(p)).run();
    h.steps(4);
    assert_eq!(h.log(), [""; 0]);
    assert_eq!(h.pixel(100, 391), BLACK);
    assert_eq!(h.pixel(100, 400), [255, 0, 0]);
    assert_eq!(h.pixel(6, 400), WHITE);
}

#[test]
fn a_change_goes_over_step_by_step() {
    let s = Setup::new(Game::Nonomura2008);
    let p = fill(s.page(), 10, 0x40_80ff, [0, 0, 639, 479])
        .sys(10, &[N(2)])
        .stop()
        .done();
    let mut h = s.file("START.MES", paged(p)).run();
    h.steps(3);
    let blue = h.pixel(9, 9)[2];
    assert!((20..200).contains(&blue), "{blue}");
    h.steps(10);
    assert_eq!(h.pixel(9, 9), [0x40, 0x80, 0xff]);
    assert_eq!(h.log(), [""; 0]);
}

#[test]
fn animations_copy_from_their_sheet() {
    // One program: draw, wait for 3 frames, draw another cell, end.
    let mut file = vec![0; 0x500];
    let program = 0x500 + 2 * 28;
    file[33 * 4..33 * 4 + 4].copy_from_slice(&(program as u32).to_le_bytes());
    for v in [0u32, 0, 0, 8, 8, 100, 100, 0, 8, 0, 8, 8, 100, 100] {
        file.extend(v.to_le_bytes());
    }
    file.extend([9, 0, 0, 0, 0, 1, 3, 0, 0, 0, 9, 1, 0, 0, 0, 4]);
    let s = Setup::new(Game::HanaToHebi);
    let p = fill(s.page(), 7, 0xff_0000, [0, 0, 7, 7]);
    let p = fill(p, 7, 0x00_00ff, [8, 0, 15, 7])
        .sys(8, &[N(0), S("X.A"), N(DATA + 0x20_0000)])
        .sys(3, &[N(0), N(1), N(1), N(DATA + 0x20_0000)])
        .sys(3, &[N(1), N(1), N(1)])
        .stop()
        .done();
    let mut h = s.file("START.MES", paged(p)).file("X.A", file).run();
    h.steps(3);
    assert_eq!(h.pixel(103, 103), [255, 0, 0]);
    h.steps(8);
    assert_eq!(h.pixel(103, 103), [0, 0, 255]);
    assert_eq!(h.log(), [""; 0]);
}

#[test]
fn the_player_takes_an_entry_a_place_and_a_name() {
    let s = Setup::new(Game::Doukyuusei2008);
    let mut spots = Vec::new();
    for v in [0x0305u16, 100, 100, 199, 199, 0xffff] {
        spots.extend(v.to_le_bytes());
    }
    let entry = |p: Page, no: u32, t: &str, end: &'static str| {
        p.op(Op::Choice)
            .params(&[N(no)])
            .to(end)
            .text(t)
            .raw(&[0])
            .label(end)
    };
    let page = s.page().raw(&[0x1b]).params(&[N(100)]);
    let page = entry(entry(page, 3, "はい", "a"), 7, "いいえ", "b")
        .util(&[N(4)])
        .word(0, W(13))
        .sys(8, &[N(0), S("X.A6"), N(DATA + 0x28_0000)])
        .util(&[N(5)])
        .word(1, W(13))
        .word(2, W(21))
        .util(&[N(9)])
        .util(&[N(10)])
        .word(3, W(13))
        .sys(4, &[N(1), W(13)])
        .stop()
        .done();
    let p = s.profile.clone();
    let mut h = s.file("START.MES", paged(page)).file("X.A6", spots).run();
    h.steps(6);
    h.press(vk::DOWN).press(vk::RETURN).steps(4);
    // The arrow puts the pointer on the place.
    h.press(vk::RIGHT).press(vk::RETURN).steps(4);
    h.io.borrow_mut().typed = "太郎".into();
    h.steps(3);
    h.press(vk::RETURN).steps(6);
    h.press(vk::DOWN).press(vk::RETURN).steps(4);
    let save = h.save("FLAG02");
    assert_eq!([0, 1, 2, 3].map(|i| word(&p, &save, i)), [8, 5, 4, 2]);
    assert_eq!(
        &save[0x1248..0x1248 + 7],
        [&"太郎".as_bytes()[..], &[0]].concat()
    );
    assert_eq!(&h.save("FLAG00")[0x1248..0x124e], "太郎".as_bytes());
    let log = h.log();
    assert!(
        log.iter().all(|l| l.contains("saveload01_b.mmo")),
        "{log:?}"
    );
}

#[test]
fn what_no_source_describes_is_reported() {
    let s = Setup::new(Game::DragonKnight4);
    let p = s
        .page()
        .util(&[N(10_000), N(3)])
        .util(&[N(2), N(5), N(8), N(3)])
        .sys(4, &[N(1), N(1)])
        .stop()
        .done();
    let layout = s.profile.layout;
    let mut h = s.file("START.MES", paged(p)).run();
    h.steps(4);
    assert_eq!(
        &h.save("FLAG01")[layout.flags + 4..layout.flags + 10],
        [0, 3, 3, 3, 3, 0]
    );
    let log = h.log();
    assert!(log.len() == 1 && log[0].contains("Util 10000"), "{log:?}");
}

#[test]
fn the_older_nonomura_has_the_code_of_the_remakes() {
    use crysirror_ai5win::games::nonomura;
    use crysirror_ai5win::profile::Media;
    for media in [Media::Gp4, Media::Gp8, Media::G16] {
        let mut s = Setup::new(Game::Nonomura);
        s.profile = nonomura(media);
        let p = s
            .page()
            .raw(&[9, 2, 0])
            .v(N(0x1_0007))
            .raw(&[0])
            .raw(&[4, 3, 0xf6, 2, 0, 0xff, 0]);
        let p = p.sys(4, &[N(1), N(1)]).stop().done();
        let profile = s.profile.clone();
        let mut h = s.file("START.MES", p).run();
        h.steps(3);
        assert_eq!(h.log(), [""; 0], "{media:?}");
        assert_eq!(word(&profile, &h.save("FLAG01"), 3), 7);
        let f = h.io.borrow().frame.as_ref().map(|f| f.height);
        assert_eq!(f, Some(if media == Media::Gp4 { 400 } else { 480 }));
    }
}
