// SPDX-License-Identifier: MPL-2.0
//! Aqua House 2000. The name resolver at 0x422BD8 scans 28-byte records
//! (24-byte ASCIIZ verb, little-endian signed selector) until selector -1.
//! A table entry contains the *external selector*, not the row index.
//! The dispatch at 0x419F9A indexes 106 entries by selector+1. The first
//! slot (-1) returns without action. Rows 19, 29 and 30 enter the original
//! unsupported-command handler, while 33 and 53 return directly.

pub(super) const NAMES: &[&str] = &[
    "back", "exback", "vlback", "actor0", "actor1", "actor2", "actor3", "exact0", "exact1",
    "exact2", "exact3", "vlact0", "vlact1", "vlact2", "vlact3", "stand0", "stand1", "stand2",
    "stand3", "face", "effect", "standoff", "sprite", "sback", "exsback", "splay", "play", "stop",
    "wave", "evnstart", "eveend", "event", "select", "pause", "skip", "exit", "map", "place",
    "time", "just", "date", "window", "evnchk", "scene", "novel", "status", "circle", "point",
    "rank", "quiz", "item", "battle", "match", "result", "equ", "uadd", "add", "usub", "sub",
    "inc", "dec", "ulimit", "dlimit", "cmp", "range", "mul", "div", "per", "random", "mod", "abs",
    "minus", "revers", "bit", "exjump", "jmp", "jmp==", "jmp!=", "jmp<<", "jmp>>", "jmp=<",
    "jmp=>", "jmpok", "jmpng", "function", "return", "stack", "regchg", "area", "load", "save",
    "exist", "title", "endless", "opening", "ending", "next", "staff", "nav", "initial", "scscene",
    "hscene", "setrank", "setreg", "getreg",
];
const ALIASES: &[&str] = &["vlactor0", "vlactor1", "vlactor2", "vlactor3"];

pub(super) fn number(word: &str) -> Option<u8> {
    NAMES
        .iter()
        .position(|&s| s == word)
        .or_else(|| ALIASES.iter().position(|&s| s == word).map(|n| 11 + n))
        .map(|n| n as u8)
}

pub(super) fn matches(bytes: &[u8]) -> bool {
    if bytes.len() < 64 || !bytes.starts_with(b"MZ") {
        return false;
    }
    let pe = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
    if pe < 64
        || bytes
            .get(pe..)
            .is_none_or(|h| !h.starts_with(b"PE\0\0\x4c\x01"))
    {
        return false;
    }
    let has = |s: &[u8]| bytes.windows(s.len()).any(|raw| raw == s);
    if !has(b"TScenario\0") || !has(b"##SCN\0") {
        return false;
    }
    let count = NAMES.len() + ALIASES.len();
    let Some(at) = bytes.windows(7).position(|s| s == b"exback\0") else {
        return false;
    };
    let Some(chunk) = bytes[at..].get(..(count + 1) * 28) else {
        return false;
    };
    let mut unique = std::collections::BTreeSet::new();
    for r in chunk.chunks_exact(28) {
        let id = i32::from_le_bytes(r[24..28].try_into().unwrap());
        if id == -1 {
            return unique.len() == count;
        }
        let Some(word) = r[..24]
            .split(|&b| b == 0)
            .next()
            .and_then(|s| std::str::from_utf8(s).ok())
        else {
            return false;
        };
        if !unique.insert(word) || number(word).map(i32::from) != Some(id) {
            return false;
        }
    }
    false
}

#[test]
fn all_dispatch_slots() {
    assert_eq!(NAMES.len(), 105);
    for (id, name) in NAMES.iter().enumerate() {
        assert_eq!(number(name), Some(id as u8));
    }
    for (slot, name) in ALIASES.iter().enumerate() {
        assert_eq!(number(name), Some(11 + slot as u8));
    }
    assert_eq!(number("jmp??"), None);
}

#[test]
fn executable_requires_a_complete_consistent_dictionary() {
    let mut exe = vec![0; 64];
    exe[0..2].copy_from_slice(b"MZ");
    exe[60..64].copy_from_slice(&64u32.to_le_bytes());
    exe.extend_from_slice(b"PE\0\0\x4c\x01TScenario\0##SCN\0");
    let start = exe.len();
    for name in NAMES[1..].iter().chain(&NAMES[..1]).chain(ALIASES) {
        let mut slot = [0; 24];
        slot[..name.len()].copy_from_slice(name.as_bytes());
        exe.extend_from_slice(&slot);
        exe.extend_from_slice(&u32::from(number(name).unwrap()).to_le_bytes());
    }
    exe.extend_from_slice(&[0; 24]);
    exe.extend_from_slice(&(-1i32).to_le_bytes());
    assert!(matches(&exe));
    assert!(!matches(&exe[..exe.len() - 1]));
    exe[start + 24] = 0;
    assert!(!matches(&exe));
    exe[start + 24] = 1;
    exe[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(!matches(&exe));
}
