// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
use anyhow::{Context, Result, bail, ensure};
#[cfg(feature = "runtime")]
mod adapter;
#[cfg(feature = "runtime")]
pub use adapter::register;

pub fn validate_entry(flags: u64, stored: u64, size: u64) -> Result<()> {
    ensure!(
        flags == 0x20000000,
        "unsupported PACKDAT flags {flags:#010x}"
    );
    ensure!(
        stored == size,
        "compressed PACKDAT member ({stored} -> {size})"
    );
    Ok(())
}
#[derive(Debug)]
pub struct Record {
    pub op: u8,
    pub a: u8,
    pub b: u8,
    pub value: u32,
    pub duration: u32,
    pub rects: [i32; 8],
    pub compare: i32,
    pub jump: u32,
    pub text: String,
    pub next: usize,
}
pub fn read(name: &str, data: &[u8], pc: usize) -> Result<Record> {
    let bytes = data
        .get(pc..)
        .filter(|b| !b.is_empty())
        .with_context(|| format!("{name} at {pc:#x}: missing command"))?;
    let op = !bytes[0];
    parse(bytes, pc, op).with_context(|| format!("{name} at {pc:#x}: command {op:#04x}"))
}
fn parse(bytes: &[u8], pc: usize, op: u8) -> Result<Record> {
    let fixed = match op {
        0..=3 | 15..=18 | 27..=28 | 35 | 41 | 44..=46 | 53 | 56..=58 | 63..=65 | 69..=71 => 4,
        4..=5 | 12..=14 | 19..=23 | 26 | 29 | 34 | 36 | 39..=40 | 42 | 52 | 60 | 62 | 67..=68 => 8,
        55 => 10,
        37 | 43 | 61 => 12,
        6..=11 => 16,
        24 | 25 => 20,
        54 | 59 => 24,
        _ => bail!("unsupported command"),
    };
    ensure!(
        bytes.len() >= fixed && !bytes[1] as usize == fixed,
        "invalid fixed length"
    );
    let a = !bytes[2];
    let b = !bytes[3];
    let word = |i: usize| u16::from_le_bytes([!bytes[i], !bytes[i + 1]]);
    let value = if fixed >= 8 {
        word(4) as u32 | ((word(6) as u32) << 16)
    } else {
        0
    };
    let len = match op {
        0 | 2 | 15 | 16 | 18 | 53 => b as usize,
        34 | 39 | 40 => (!bytes[7]) as usize,
        37 | 43 | 55 => word(8) as usize,
        29 => word(2) as usize,
        _ => 0,
    };
    let tail = bytes.get(fixed..fixed + len).context("truncated payload")?;
    let raw: Vec<_> = tail.iter().map(|x| !*x).take_while(|x| *x != 0).collect();
    let text = encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(&raw)
        .context("invalid CP932")?
        .into_owned();
    let (b, rects, duration) = match op {
        24 => (
            b,
            [
                word(8) as i16 as i32,
                word(10) as i16 as i32,
                word(12) as i16 as i32,
                word(14) as i16 as i32,
                0,
                0,
                0,
                0,
            ],
            word(16) as u32 | ((word(18) as u32) << 16),
        ),
        25 => (
            !bytes[8],
            [
                word(4) as i16 as i32,
                word(6) as i16 as i32,
                word(12) as i16 as i32,
                word(14) as i16 as i32,
                word(16) as i16 as i32,
                word(18) as i16 as i32,
                0,
                0,
            ],
            0,
        ),
        _ if fixed == 24 => (
            b,
            std::array::from_fn(|i| word(4 + i * 2) as i16 as i32),
            word(20) as u32 | ((word(22) as u32) << 16),
        ),
        _ => (b, [0; 8], 0),
    };
    Ok(Record {
        op,
        a,
        b,
        value,
        compare: if fixed == 16 {
            (word(8) as u32 | ((word(10) as u32) << 16)) as i32
        } else {
            0
        },
        jump: if fixed == 16 {
            word(12) as u32 | ((word(14) as u32) << 16)
        } else {
            0
        },
        rects,
        duration,
        text,
        next: pc + fixed + len,
    })
}
pub fn strip_ruby(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after_first = &rest[open + 1..];
        if let Some(mid) = after_first.find('<')
            && let Some(close) = after_first[mid + 1..].find('>')
        {
            out.push_str(&after_first[..mid]);
            rest = &after_first[mid + 1 + close + 1..];
        } else {
            out.push('<');
            rest = after_first;
        }
    }
    out.push_str(rest);
    out
}
pub fn format_lines(input: &str, max_chars: usize) -> Vec<String> {
    let cleaned = strip_ruby(input);
    let mut rows = Vec::new();
    for segment in cleaned.split('\u{ff04}') {
        if segment.is_empty() {
            rows.push(String::new());
            continue;
        }
        let chars: Vec<char> = segment.chars().collect();
        for chunk in chars.chunks(max_chars.max(1)) {
            rows.push(chunk.iter().collect());
        }
    }
    rows
}
fn condition(op: u8, l: i32, r: i32) -> bool {
    match op {
        6 => l == r,
        7 => l != r,
        8 => l > r,
        9 => l < r,
        10 => l >= r,
        11 => l <= r,
        _ => false,
    }
}
fn target(name: &str, data: &[u8], offset: u32) -> Result<usize> {
    let mut pos = 0;
    while pos < offset as usize {
        pos = read(name, data, pos)?.next;
    }
    ensure!(
        pos == offset as usize && pos < data.len(),
        "{name}: invalid jump to {offset:#x}"
    );
    Ok(pos)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn inv(b: &[u8]) -> Vec<u8> {
        b.iter().map(|v| !v).collect()
    }
    #[test]
    fn raw_bank() -> Result<()> {
        use crysirror_core::{service::MemoryAssetReader, state::ClientId};
        let mut data = b"PACKDAT.".to_vec();
        data.extend([1u32, 1].into_iter().flat_map(u32::to_le_bytes));
        data.extend(b"test.s");
        data.resize(48, 0);
        data.extend(
            [64u32, 0x20000000, 4, 4]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        data.extend(inv(&[1, 4, 0, 0]));
        let cx = crysirror_resource::DecodeContext::new(ClientId(1));
        let format = crysirror_formats_arc::legacy_archive("system-epsilon/packdat").unwrap();
        let archive = format.open(std::sync::Arc::new(MemoryAssetReader(data.into())), &cx)?;
        let entry = &archive.entries()[0];
        validate_entry(
            archive.entry_metadata(entry.id)["flags"].as_u64().unwrap(),
            entry.stored_size,
            entry.size,
        )?;
        let member = archive.open(entry.id, &cx)?;
        assert_eq!(
            read(
                &entry.path,
                &crysirror_resource::read_all(member.as_ref(), 4)?,
                0
            )?
            .op,
            1
        );
        Ok(())
    }
    #[test]
    fn archive_policy() {
        assert!(validate_entry(0x20000000, 3, 3).is_ok());
        assert!(validate_entry(0x20010000, 3, 3).is_err());
        assert!(validate_entry(0x20000000, 3, 4).is_err());
    }
    #[test]
    fn padded_text() {
        let d = inv(&[0, 4, 0, 4, 65, 0, 205, 205]);
        let r = read("a", &d, 0).unwrap();
        assert_eq!((r.text.as_str(), r.next), ("A", 8));
        assert!(read("a", &d[..7], 0).is_err());
    }
    #[test]
    fn signed_conditions() {
        for op in 6..=11 {
            assert_eq!(condition(op, -1, 0), matches!(op, 7 | 9 | 11));
        }
    }
    #[test]
    fn branch() {
        let d = inv(&[13, 8, 0, 0, 8, 0, 0, 0, 1, 4, 0, 0]);
        let r = read("a", &d, 0).unwrap();
        assert_eq!(target("a", &d, r.value).unwrap(), 8);
        assert!(target("a", &d, 7).is_err());
    }
    #[test]
    fn choice() {
        let d = inv(&[29, 8, 2, 0, 10, 0, 0, 0, 65, 66, 1, 4, 0, 0]);
        let r = read("a", &d, 0).unwrap();
        assert_eq!(r.text, "AB");
        assert_eq!(target("a", &d, r.value).unwrap(), r.next);
    }
    #[test]
    fn unknown() {
        let e = read("test.s", &inv(&[0, 255]), 1).unwrap_err();
        assert_eq!(e.to_string(), "test.s at 0x1: command 0xff");
    }
    #[test]
    fn pan_and_blit_records() -> Result<()> {
        let mut pan = vec![0x18, 20, 2, 3, 1, 0, 0, 0];
        for v in [500i16, 400, -10, 0] {
            pan.extend(v.to_le_bytes());
        }
        pan.extend(4000u32.to_le_bytes());
        let r = read("a.s", &inv(&pan), 0)?;
        assert_eq!((r.op, r.a, r.b, r.value & 0xff, r.duration), (24, 2, 3, 1, 4000));
        assert_eq!(&r.rects[..4], &[500, 400, -10, 0]);
        assert_eq!(r.next, 20);

        let mut blit = vec![0x19, 20, 1, 0];
        blit.extend(0i16.to_le_bytes());
        blit.extend(12i16.to_le_bytes());
        blit.extend([2u8, 0, 0, 0]);
        for v in [500i16, 500, 800, 600] {
            blit.extend(v.to_le_bytes());
        }
        let b = read("a.s", &inv(&blit), 0)?;
        assert_eq!((b.op, b.a, b.b, b.next), (25, 1, 2, 20));
        assert_eq!(&b.rects[..6], &[0, 12, 500, 500, 800, 600]);

        let alloc = inv(&[0x1a, 8, 1, 0, 0x20, 0x03, 0x58, 0x02]);
        let a = read("a.s", &alloc, 0)?;
        assert_eq!((a.op, a.a, a.value & 0xffff, a.value >> 16), (26, 1, 800, 600));
        Ok(())
    }
    #[test]
    fn caption_and_ruby_text() -> Result<()> {
        let mut cap = vec![0x37, 10, 0, 0];
        cap.extend(200u16.to_le_bytes());
        cap.extend(420u16.to_le_bytes());
        cap.extend(4u16.to_le_bytes());
        cap.extend(b"AB\0\0");
        let r = read("op.s", &inv(&cap), 0)?;
        assert_eq!((r.op, r.value & 0xffff, r.value >> 16, r.text.as_str(), r.next), (55, 200, 420, "AB", 14));

        assert_eq!(strip_ruby("a<漢字<かんじ>b<単<たん>"), "a漢字b単");
        assert_eq!(strip_ruby("x<y"), "x<y");
        assert_eq!(
            format_lines("行一\u{ff04}<鷹揚<おうよう>に", 10),
            vec!["行一".to_string(), "鷹揚に".to_string()]
        );
        Ok(())
    }
}
