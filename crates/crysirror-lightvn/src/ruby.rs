// SPDX-License-Identifier: MPL-2.0
//! Readings over a text, written as `[base]<reading>`.
use super::*;
use std::{borrow::Cow, ops::Range};

pub(super) struct Ruby {
    /// Glyphs of the text that carry the reading.
    pub base: Range<usize>,
    pub reading: String,
}

pub(super) fn glyphs(text: &str) -> usize {
    text.chars().filter(|c| !c.is_control()).count()
}

/// The first mark: text before it, base, reading, text after it.
fn next(text: &str) -> Option<[&str; 4]> {
    text.match_indices("]<").find_map(|(close, _)| {
        let open = text[..close].rfind('[')?;
        let (reading, tail) = text[close + 2..].split_once('>')?;
        let base = &text[open + 1..close];
        let plain = |s: &str| !s.is_empty() && !s.contains(char::is_control);
        (plain(base) && plain(reading)).then_some([&text[..open], base, reading, tail])
    })
}

/// The text without the marks.
pub(super) fn split(text: &str) -> (Cow<'_, str>, Vec<Ruby>) {
    let (mut out, mut marks, mut rest) = (String::new(), vec![], text);
    while let Some([head, base, reading, tail]) = next(rest) {
        out.push_str(head);
        let start = glyphs(&out);
        out.push_str(base);
        marks.push(Ruby {
            base: start..glyphs(&out),
            reading: reading.into(),
        });
        rest = tail;
    }
    if marks.is_empty() {
        return (Cow::Borrowed(text), marks);
    }
    out.push_str(rest);
    (Cow::Owned(out), marks)
}

/// Drawn glyphs, with the ones of the readings.
pub(super) fn drawn(text: &str) -> usize {
    let (text, marks) = split(text);
    glyphs(&text) + marks.iter().map(|m| glyphs(&m.reading)).sum::<usize>()
}

/// Byte offset of a glyph. A cut there keeps each base with its reading.
pub(super) fn offset(text: &str, glyph: usize) -> Option<usize> {
    let (mut at, mut left, mut rest) = (0, glyph, text);
    while let Some([head, base, _, tail]) = next(rest) {
        if left < glyphs(head) {
            break;
        }
        left -= glyphs(head);
        if left < glyphs(base) {
            return Some(at + head.len());
        }
        left -= glyphs(base);
        at += rest.len() - tail.len();
        rest = tail;
    }
    let mut visible = rest.char_indices().filter(|(_, c)| !c.is_control());
    visible.nth(left).map(|(i, _)| at + i)
}

#[test]
fn readings_leave_the_text() {
    let text = "あ[標]<しるべ>は\n[a] <b> [大切]<x>。";
    let (plain, marks) = split(text);
    assert_eq!(plain, "あ標は\n[a] <b> 大切。");
    let marks: Vec<_> = marks.into_iter().map(|m| (m.base, m.reading)).collect();
    assert_eq!(marks, [(1..2, "しるべ".into()), (11..13, "x".into())]);
    assert_eq!(drawn(text), 18);
    for (glyph, rest) in [(0, "あ["), (1, "[標"), (2, "は\n"), (12, "[大"), (13, "。")] {
        assert!(
            text[offset(text, glyph).unwrap()..].starts_with(rest),
            "{glyph}"
        );
    }
    assert_eq!(offset(text, 14), None);
}
