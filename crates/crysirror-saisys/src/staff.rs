// SPDX-License-Identifier: MPL-2.0
//! Staff page data belongs to the user's executable. Only the bounded,
//! NUL-terminated CP932 strings are read. The PE is never mapped as code.
use super::*;

#[derive(Default)]
pub(super) struct Credits {
    pub(super) pages: Vec<String>,
    pub(super) ending: Option<String>,
    pub(super) music: bool,
}

impl Credits {
    // 0x438A44 dispatches ten groups. The first string of page 4 is a
    // suffix of the first string of page 3 (0x4FADA8 vs 0x4FADA2).
    pub(super) fn parse(exe: &[u8]) -> Result<Self> {
        const START: &[u8] = b"mmkend.mid\0ending\0";
        let Some(at) = exe.windows(START.len()).position(|row| row == START) else {
            bail!("missing staff data")
        };
        let data = &exe[at + START.len()..];
        let mut pages = Vec::new();
        for offsets in [
            &[0, 15, 33][..],
            &[53, 74, 85],
            &[103, 122],
            &[109, 147, 164, 185],
            &[202, 213],
            &[230, 241],
            &[257, 270],
            &[296, 315, 334, 351, 366, 383],
            &[400, 407],
            &[423, 448],
        ] {
            let mut lines = Vec::new();
            for &i in offsets {
                let src = data.get(i..).context("truncated credits")?;
                let end = src
                    .iter()
                    .take(64)
                    .position(|&b| b == 0)
                    .context("invalid credit length")?;
                let (line, _, bad) = encoding_rs::SHIFT_JIS.decode(&src[..end]);
                ensure!(!bad && !line.is_empty(), "invalid staff label");
                lines.push(line);
            }
            pages.push(lines.join("\n"));
        }
        Ok(Self {
            pages,
            ..Self::default()
        })
    }
}

// State 10 uses (elapsed + 7000) / 8000. Pages 11–14 hold the ending.
pub(super) fn page(elapsed: u64) -> u64 {
    elapsed.saturating_add(7000) / 8000
}

#[test]
fn staff_timing() {
    assert_eq!(page(999), 0);
    assert_eq!(page(1000), 1);
    assert_eq!(page(9000), 2);
    assert_eq!(page(73000), 10);
    assert_eq!(page(113000), 15);
    assert!(Credits::parse(b"mmkend.mid\0ending\0").is_err());
}
