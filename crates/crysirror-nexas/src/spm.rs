// SPDX-License-Identifier: MPL-2.0
//! SPM VER-2.00 and VER-2.02 frame geometry and motion directory. Parts refer to texture slots in
//! the following directory. The shared layer renderer applies the crop.
use anyhow::{Context, Result, ensure};

#[derive(Debug)]
pub(crate) struct Part {
    pub rect: [i32; 4],
    pub source: [u32; 4],
    pub texture: usize,
    pub alpha: f32,
}
#[derive(Debug)]
pub(crate) struct Sheet {
    pub frames: Vec<Vec<Part>>,
    pub files: Vec<Vec<u8>>,
    motions: Vec<Vec<(u64, usize)>>,
}

impl Sheet {
    // 0x47b530 selects an action, 0x41afb0 resolves its current frame.
    pub fn sample(&self, action: i32, ticks: u64) -> Result<(i32, u64)> {
        if self.motions.is_empty() {
            ensure!(
                (action as usize) < self.frames.len(),
                "invalid raw SPM frame"
            );
            return Ok((action, 1));
        }
        let entries = self
            .motions
            .get(action as usize)
            .context("unknown SPM action")?;
        let period = entries.last().context("empty SPM action")?.0;
        let phase = ticks % period;
        let index = entries.partition_point(|&(end, _)| end <= phase);
        let frame = entries[index].1;
        ensure!(
            frame < self.frames.len(),
            "SPM action {action} references absent frame {frame}"
        );
        Ok((frame as i32, period))
    }
}

fn directory(p: &mut &[u8]) -> Result<Vec<Vec<(u64, usize)>>> {
    ensure!(super::count(p)? == 1, "unsupported SPM motion banks");
    let n = super::count(p)?;
    ensure!(n <= 65536 && n <= p.len() / 13, "invalid SPM action count");
    let mut actions = Vec::with_capacity(n);
    for _ in 0..n {
        let len = p
            .iter()
            .position(|b| *b == 0)
            .context("unterminated SPM action")?;
        *p = &p[len + 1..];
        let k = super::count(p)?;
        p.split_off(..8).context("short SPM action attributes")?;
        ensure!(
            k <= 65536 && k <= p.len() / 8,
            "invalid SPM sequence length"
        );
        let mut entries = Vec::with_capacity(k);
        let mut ticks = 0u64;
        for _ in 0..k {
            // 0x529b40 adds one tick to each encoded delay.
            ticks += super::count(p)? as u64 + 1;
            entries.push((ticks, super::count(p)?));
        }
        actions.push(entries);
    }
    Ok(actions)
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Sheet> {
    let modern = bytes.starts_with(b"SPM VER-2.02\0");
    let mut p = bytes
        .strip_prefix(b"SPM VER-2.00\0")
        .or_else(|| bytes.strip_prefix(b"SPM VER-2.02\0"))
        .context("unsupported NeXAS SPM version")?;
    let part_size = if modern { 57 } else { 56 };
    let count = super::count(&mut p)?;
    ensure!(
        (1..=65536).contains(&count) && count <= p.len() / 44,
        "invalid SPM frame count"
    );
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let n = super::count(&mut p)?;
        p = p.get(36..).context("short SPM frame")?;
        let regions = super::count(&mut p)?;
        if modern {
            ensure!(
                regions == 0 && p.split_off(..1) == Some(&[0][..]),
                "unsupported SPM 2.02 frame attributes"
            );
        }
        ensure!(regions <= p.len() / 28, "short SPM region array");
        p = &p[regions * 28..];
        ensure!(
            n <= 4096 && n <= p.len() / part_size,
            "invalid SPM part count"
        );
        let mut parts = Vec::with_capacity(n);
        for _ in 0..n {
            let raw = p.split_off(..part_size).context("short SPM part")?;
            let v = |i: usize| i32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap());
            let (x, y, w, h) = (v(1), v(2), v(5), v(6));
            ensure!(
                v(7) >= 0 && v(8) >= 0 && v(9) > v(7) && v(10) > v(8),
                "invalid SPM crop"
            );
            // Atlas packers can pad a crop beyond its logical bounds. In
            // that case the stored size must agree with the texture crop.
            let padded = x.checked_add(w) != Some(v(3)) || y.checked_add(h) != Some(v(4));
            ensure!(
                w > 0
                    && h > 0
                    && x.checked_add(w).is_some()
                    && y.checked_add(h).is_some()
                    && (!padded
                        || (w == v(9) - v(7)
                            && h == v(10) - v(8)
                            && (x..=x + w).contains(&v(3))
                            && (y..=y + h).contains(&v(4)))),
                "invalid SPM rectangle"
            );
            let alpha = if modern {
                // The packed attribute byte precedes the opacity word.
                // Default parts use zero in place of an explicit full opacity.
                let level = u32::from_le_bytes(raw[49..53].try_into().unwrap());
                ensure!(
                    raw[48] == 0 && level <= 256 && raw[53..] == [0; 4],
                    "unsupported SPM 2.02 part attributes"
                );
                if level == 0 { 1. } else { level as f32 / 256. }
            } else {
                ensure!(
                    (0..=256).contains(&v(12)) && v(13) == 0,
                    "unsupported SPM part attributes"
                );
                if padded && v(12) == 0 {
                    1.
                } else {
                    v(12) as f32 / 256.
                }
            };
            parts.push(Part {
                rect: [x, y, w, h],
                source: [v(7) as u32, v(8) as u32, v(9) as u32, v(10) as u32],
                texture: usize::try_from(v(0))?,
                alpha,
            });
        }
        frames.push(parts);
    }
    let n = super::count(&mut p)?;
    ensure!((1..=4096).contains(&n), "invalid SPM texture count");
    let mut files = Vec::with_capacity(n);
    for _ in 0..n {
        let end = p
            .iter()
            .position(|b| *b == 0)
            .context("unterminated SPM filename")?;
        ensure!(end > 0 && end <= 1024, "invalid SPM filename");
        files.push(p[..end].to_vec());
        p = &p[end + 1..];
    }
    ensure!(
        frames.iter().flatten().all(|part| part.texture < n),
        "invalid SPM texture slot"
    );
    let motions = if p.is_empty() {
        Vec::new()
    } else {
        directory(&mut p)?
    };
    // System sheets can repeat the same action directory after the first.
    if !p.is_empty() {
        ensure!(
            directory(&mut p)? == motions && p.is_empty(),
            "unsupported alternate SPM actions"
        );
    }
    Ok(Sheet {
        frames,
        files,
        motions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_sheet_with_empty_frame_and_two_parts() -> Result<()> {
        let mut d = b"SPM VER-2.02\0".to_vec();
        d.extend(2u32.to_le_bytes());
        d.extend([0; 45]);
        d.extend(2u32.to_le_bytes());
        d.extend([0; 41]);
        for alpha in [0u32, 128] {
            for v in [0i32, -7, 0, 0, 5, 8, 5, 1, 0, 9, 5, 0] {
                d.extend(v.to_le_bytes());
            }
            d.push(0);
            d.extend(alpha.to_le_bytes());
            d.extend([0; 4]);
        }
        d.extend(1u32.to_le_bytes());
        d.extend(b"tile.png\0");
        let sheet = parse(&d)?;
        assert!(sheet.frames[0].is_empty());
        assert_eq!(sheet.frames[1][0].alpha, 1.);
        assert_eq!(sheet.frames[1][1].alpha, 0.5);
        assert_eq!(sheet.frames[1][1].rect, [-7, 0, 8, 5]);
        for end in 0..d.len() {
            assert!(parse(&d[..end]).is_err());
        }
        Ok(())
    }

    #[test]
    fn action_ordinals_have_independent_timing() -> Result<()> {
        let mut d = b"SPM VER-2.00\0".to_vec();
        for word in [
            2u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 1,
        ] {
            d.extend(word.to_le_bytes());
        }
        d.extend(b"image.png\0");
        let mut actions = Vec::new();
        for v in [1u32, 3] {
            actions.extend(v.to_le_bytes());
        }
        for (a, b) in [(0u32, 0u32), (1, 1), (1, 0)] {
            actions.push(0);
            for v in [2, 0, 0, 1, a, 0, b] {
                actions.extend(v.to_le_bytes());
            }
        }
        d.extend(&actions);
        d.extend(&actions);
        let sheet = parse(&d)?;
        assert_eq!(sheet.sample(2, 0)?, (1, 3));
        assert_eq!(sheet.sample(2, 1)?, (1, 3));
        assert_eq!(sheet.sample(2, 2)?, (0, 3));
        assert_eq!(sheet.sample(2, 3)?, (1, 3));
        assert!(sheet.sample(3, 0).is_err());
        d.pop();
        assert!(parse(&d).is_err());
        Ok(())
    }

    #[test]
    fn signed_origin_and_texture_rect_are_independent() -> Result<()> {
        let mut d = b"SPM VER-2.00\0".to_vec();
        for word in [
            1i32, 1, 50, 20, -25, -10, 25, 10, 0, 0, 0, 0, 0, -25, -10, 25, 10, 50, 20, 8, 4, 58,
            24, 0, 128, 0, 1,
        ] {
            d.extend(word.to_le_bytes());
        }
        d.extend(b"tile.png\0");
        let sheet = parse(&d)?;
        let part = &sheet.frames[0][0];
        assert_eq!(part.rect, [-25, -10, 50, 20]);
        assert_eq!(part.source, [8, 4, 58, 24]);
        assert_eq!(part.alpha, 0.5);
        assert_eq!(sheet.files[part.texture], b"tile.png");
        for n in 0..d.len() {
            assert!(parse(&d[..n]).is_err());
        }
        d[77..81].copy_from_slice(&8i32.to_le_bytes());
        d[109..113].copy_from_slice(&0i32.to_le_bytes());
        assert_eq!(parse(&d)?.frames[0][0].alpha, 1.);
        d[61..65].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse(&d).is_err());
        Ok(())
    }
}
