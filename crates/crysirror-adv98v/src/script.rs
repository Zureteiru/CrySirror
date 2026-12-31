// SPDX-License-Identifier: MPL-2.0
//! Adv98V 1.70.47 `.MES` / `.INI` bytecode decoding primitives.
//!
//! Opcode references inherited from the agy port for `ADV98V.OVL` (`Version 1.70.47`,
//! `0xddb5..0xed50`). All bytecode operations are pure, safe and stateless so
//! they can be reused by offline analysis tools without instantiating the VM.

/// Returns `true` if `b` is a Shift-JIS lead byte under Adv98V's rule (`0xeccc`).
#[inline]
pub const fn is_sjis_lead(b: u8) -> bool {
    (b >= 0x81 && b <= 0x9F) || (b >= 0xE0 && b <= 0xFC)
}

/// Decodes one Shift-JIS character pair into a UTF-8 `String` (lossy fallback).
pub fn decode_sjis_pair(lead: u8, trail: u8) -> String {
    let bytes = [lead, trail];
    let (s, _, _) = encoding_rs::SHIFT_JIS.decode(&bytes);
    s.into_owned()
}

/// Decodes an Adv98V compressed Hiragana byte (`0x2D..=0x7F` -> Shift-JIS
/// `0x82, b + 0x72`, i.e., `ぁ..ん`).
pub fn decode_hira_byte(b: u8) -> Option<char> {
    if !(0x2D..=0x7F).contains(&b) {
        return None;
    }
    let s = decode_sjis_pair(0x82, b.wrapping_add(0x72));
    s.chars().next()
}

/// Reads a variable-length Adv98V numeric operand (`0xeba8`).
///
/// Encoding:
/// - `0x23..=0x27`: 1 byte -> `b - 0x23` (`0..=4`)
/// - `0x28, imm`:   2 bytes -> `imm` (`0..=255`)
/// - `0x29..=0x2C, b0, b1`: 3 bytes -> 16-bit integer
pub fn read_num(data: &[u8], pos: &mut usize) -> Option<u16> {
    let tag = *data.get(*pos)?;
    if !(0x23..=0x2C).contains(&tag) {
        return None;
    }
    *pos += 1;
    if tag < 0x28 {
        return Some(u16::from(tag - 0x23));
    }
    if tag == 0x28 {
        let imm = *data.get(*pos).unwrap_or(&0);
        *pos = (*pos + 1).min(data.len());
        return Some(u16::from(imm));
    }
    let b0 = *data.get(*pos).unwrap_or(&0);
    let b1 = *data.get(*pos + 1).unwrap_or(&0);
    *pos = (*pos + 2).min(data.len());
    // Original annotation for `0xebce..0xebec`:
    //   cx = ((b0 >> 1) << 8) | (((b0 & 1) << 7) | (b1 & 0x7F))
    //   ax = ((tag - 0x29) << 14) + cx
    let lo = (b1 & 0x7F) | ((b0 & 1) << 7);
    let hi = b0 >> 1;
    let base = u16::from(tag - 0x29) << 14;
    Some(base.wrapping_add(u16::from_le_bytes([lo, hi])))
}

/// Reads a double-quote (`0x22`) delimited raw byte string starting *after*
/// the opening quote (`0xed01`).
pub fn read_quoted_bytes(data: &[u8], pos: &mut usize) -> Vec<u8> {
    let mut out = Vec::new();
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        if b == b'"' {
            break;
        }
        out.push(b);
    }
    out
}

/// Reads a double-quote delimited Shift-JIS string starting *after* the opening quote.
pub fn read_quoted_str(data: &[u8], pos: &mut usize) -> String {
    let raw = read_quoted_bytes(data, pos);
    let (s, _, _) = encoding_rs::SHIFT_JIS.decode(&raw);
    s.into_owned()
}

/// Decodes a NUL-terminated inline string (`0x21` / `!`).
pub fn read_cstr(data: &[u8], pos: &mut usize) -> String {
    let start = *pos;
    let end = data[start..]
        .iter()
        .position(|&b| b == 0)
        .map_or(data.len(), |i| start + i);
    let raw = &data[start..end];
    *pos = (end + 1).min(data.len());
    let (s, _, _) = encoding_rs::SHIFT_JIS.decode(raw);
    s.into_owned()
}

/// Advances `*pos` by one Adv98V token (`0xec8f`).
pub fn skip_token(data: &[u8], pos: &mut usize) {
    skip_token_for(false, data, pos)
}
pub fn skip_token_for(r8: bool, data: &[u8], pos: &mut usize) {
    let Some(&b0) = data.get(*pos) else {
        return;
    };
    *pos += 1;
    if matches!(b0, 0x21 | 0x22) {
        let end = if b0 == 0x21 { 0 } else { 0x22 };
        while let Some(&b) = data.get(*pos) {
            *pos += 1;
            if b == end {
                break;
            }
        }
        return;
    }
    if (0x23..=0x27).contains(&b0) {
        return;
    }
    if b0 == 0x28 {
        *pos = (*pos + 1).min(data.len());
        return;
    }
    if (0x29..=0x2C).contains(&b0) {
        *pos = (*pos + 2).min(data.len());
        return;
    }
    if r8 && b0 & 0xf0 == 0x10 {
        *pos = (*pos + 2).min(data.len());
        return;
    }
    if matches!(b0 & 0xF0, 0x00 | 0x10) || is_sjis_lead(b0) {
        *pos = (*pos + 1).min(data.len());
    }
}

/// Skips balanced block delimiters (`open` / `close`, e.g. `0xA2`/`0xA3`)
/// starting inside depth 1 (`0xeb76`).
pub fn skip_balanced(data: &[u8], pos: &mut usize, open: u8, close: u8) {
    skip_balanced_for(false, data, pos, open, close)
}
pub fn skip_balanced_for(r8: bool, data: &[u8], pos: &mut usize, open: u8, close: u8) {
    let mut depth = 1usize;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return;
            }
        } else {
            *pos -= 1;
            skip_token_for(r8, data, pos);
        }
    }
}

/// Skips until the next branch separator (`0xA4`) or block end (`0xA3`) at
/// nesting depth 1 (`0xec33`). Returns `true` if `0xA3` closed the block.
pub fn skip_branch_item(data: &[u8], pos: &mut usize) -> bool {
    skip_branch_item_for(false, data, pos)
}
pub fn skip_branch_item_for(r8: bool, data: &[u8], pos: &mut usize) -> bool {
    let mut depth = 1usize;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        if b == 0xA4 {
            if depth == 1 {
                return false;
            }
        } else if matches!(b, 0xA2 | 0xA0) {
            depth += 1;
        } else if matches!(b, 0xA3 | 0xA1) {
            depth -= 1;
            if depth == 0 {
                return true;
            }
        } else {
            *pos -= 1;
            skip_token_for(r8, data, pos);
        }
    }
    true
}

/// Decodes the 1-based bit flag number (`1..=1024`) and set bit from a 2-byte
/// flag token (`0x00..=0x0F, b1`).
#[inline]
pub const fn decode_flag_token(b0: u8, b1: u8) -> (usize, bool) {
    let word = ((b0 as usize) << 8) | (b1 as usize);
    let idx = word & 0x3FF; // 1-based (1..=1024, 0 wraps to 1023)
    let set = (b0 & 0x04) != 0;
    (idx, set)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegOp {
    Set,
    Add,
    Sub,
}

/// Decodes a 2-byte register token (`0x10..=0x1F, b1`) into `(reg_index, op, value)`.
/// `reg_index` is 0-based (`0..=25` for `A..Z`), `value` is `0..=15`.
#[inline]
pub const fn decode_reg_token(b0: u8, b1: u8) -> (usize, RegOp, u8) {
    let word = ((b0 as usize) << 8) | (b1 as usize);
    let reg = ((word & 0x3F0) >> 4).wrapping_sub(1);
    let val = b1 & 0x0F;
    let op = match b0 & 0x0C {
        0x0C => RegOp::Add,
        0x04 => RegOp::Sub,
        _ => RegOp::Set,
    };
    (reg, op, val)
}

/// Human-readable name for every command opcode in Adv98V 1.70.47 (`0xA6..=0xD8`).
pub const fn opcode_name(op: u8) -> Option<&'static str> {
    Some(match op {
        0xA6 => "WINDOW",
        0xA7 => "LOCATE",
        0xA8 => "COLOR",
        0xA9 => "TEXT_ATTR",
        0xAA => "CLS",
        0xAB => "WAIT",
        0xAC => "SPEED",
        0xAD => "MENU",
        0xAE => "HOTSPOT_LOOP",
        0xAF => "BRANCH_SCAN",
        0xB0 => "EXEC",
        0xB1 => "CHAIN",
        0xB2 => "BRANCH_RAND",
        0xB3 => "BRANCH_NEXT",
        0xB4 => "SWITCH_REG",
        0xB5 => "SWITCH_FLAG",
        0xB6 => "LOAD_OR_QUERY",
        0xB7 => "SCREEN",
        0xB8 => "TEXT_SHOW",
        0xB9 => "MACRO_DEF",
        0xBA => "MACRO_CALL",
        0xBB => "REPEAT",
        0xBC => "IF",
        0xBD => "SKIP_IF",
        0xBE => "SAVE_FLAG",
        0xBF => "LOAD_FLAG",
        0xC0 => "CALL_MES",
        0xC1 => "LOAD_GPA",
        0xC2 => "GPA_SEQUENCE",
        0xC3 => "GPA_WAIT",
        0xC4 => "DRAW_GPA",
        0xC5 => "GPA_CONTROL",
        0xC6 => "TEXT_BOX",
        0xC7 => "CHECK_FLAGS",
        0xC8 => "LOAD_RAW",
        0xC9 => "LOAD_GPC",
        0xCA => "SET_WAIT_SPEED",
        0xCB => "SET_TEXT_MODE",
        0xCC => "CLEAR_FLAGS",
        0xCD => "CALL_TCM",
        0xCE => "SET_DRIVE",
        0xCF => "DISPLAY_GPC",
        0xD0 => "SOUND",
        0xD1 => "FADE",
        0xD2 => "LOAD_NAME_DEF",
        0xD3 => "SET_MENU_STEP",
        0xD4 => "RETURN_SCRIPT",
        0xD5..=0xD8 => "NOP",
        _ => return None,
    })
}

/// Complete sorted list of implemented Adv98V 1.70.47 command opcodes.
pub const OPCODE_TABLE_START: u8 = 0xA6;
pub const OPCODE_TABLE_END: u8 = 0xD8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_numbers_and_hiragana() {
        let data = [0x23, 0x27, 0x28, 0x4F, 0x29, 0x03, 0x0F, 0x29, 0x02, 0x18];
        let mut pos = 0;
        assert_eq!(read_num(&data, &mut pos), Some(0));
        assert_eq!(read_num(&data, &mut pos), Some(4));
        assert_eq!(read_num(&data, &mut pos), Some(79));
        assert_eq!(read_num(&data, &mut pos), Some(399));
        assert_eq!(read_num(&data, &mut pos), Some(280));
        assert_eq!(pos, data.len());
        // 0x2d + 0x72 = 0x9f -> ぁ
        assert_eq!(decode_hira_byte(0x2D), Some('ぁ'));
    }

    #[test]
    fn decodes_flag_and_reg_tokens() {
        // FLAG[1002] = 1 -> 0x07 0xEA
        assert_eq!(decode_flag_token(0x07, 0xEA), (1002, true));
        // FLAG[2] = 0 -> 0x00 0x02
        assert_eq!(decode_flag_token(0x00, 0x02), (2, false));
        // REG[M] = 0 -> reg 12, val 0
        assert_eq!(decode_reg_token(0x10, 0xD0), (12, RegOp::Set, 0));
    }

    #[test]
    fn opcode_table_is_complete() {
        for op in OPCODE_TABLE_START..=OPCODE_TABLE_END {
            assert!(opcode_name(op).is_some(), "missing opcode 0x{op:02X}");
        }
    }
}
