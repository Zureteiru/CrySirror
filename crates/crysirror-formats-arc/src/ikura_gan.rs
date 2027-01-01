// SPDX-License-Identifier: MPL-2.0
//! Ikura GAN image records. Frames are fixed 640×480, top-down BGR.
//! Keyframes and deltas use the same pixel stream. A delta interleaves
//! runs of replaced and preserved pixels, relative to the supplied page.
use anyhow::{Context, Result, ensure};

const PIXELS: usize = 640 * 480;

fn word(data: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(data.get(at..at + 4).context("short GAN word")?.try_into()?) as usize)
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, rest) = data.split_at_checked(n).context("truncated GAN run")?;
    *data = rest;
    Ok(head)
}

fn count(data: &mut &[u8]) -> Result<usize> {
    let hi = take(data, 1)?[0];
    if hi < 128 {
        return Ok(hi.into());
    }
    let n = u16::from_be_bytes([hi & 127, take(data, 1)?[0]]);
    if n == 32767 {
        word(take(data, 4)?, 0)
    } else {
        Ok(n.into())
    }
}

/// Decode a one-based frame index into straight RGBA. The caller selects
/// the reference page according to the animation's buffer exchange order.
pub fn frame(data: &[u8], index: u32, previous: Option<&[u8]>) -> Result<Vec<u8>> {
    // 004027D0 chooses the codec from record+4. 00402AA0 uses absolute
    // payload offsets at record+8, independent of the playback bytecode.
    let at = (index as usize)
        .checked_mul(16)
        .and_then(|n| n.checked_add(0x2000))
        .context("GAN record overflow")?;
    ensure!(
        index != 0 && at <= data.len().saturating_sub(16),
        "invalid GAN frame index"
    );
    let delta = word(data, at + 4)? != 0;
    let start = word(data, at + 8)?;
    ensure!(start >= at + 16, "GAN data overlaps frame index");
    let mut pixels = data.get(start..).context("GAN payload out of range")?;
    let mut runs = &[][..];
    let mut rgba = if delta {
        let page = previous.context("missing GAN reference frame")?;
        ensure!(page.len() == 4 * PIXELS, "invalid GAN reference size");
        let start = word(pixels, 0)?;
        ensure!(start >= 4, "invalid GAN run offset");
        let (head, rest) = pixels
            .split_at_checked(start)
            .context("GAN run offset out of bounds")?;
        runs = &head[4..];
        pixels = rest;
        page.to_vec()
    } else {
        vec![0; PIXELS * 4]
    };
    let mut color = [0, 0, 0, 0];
    let mut pos = 0;
    let mut repeat = 0;
    while pos < PIXELS {
        let n = if delta {
            count(&mut runs)?.min(PIXELS - pos)
        } else {
            PIXELS
        };
        for dest in rgba[pos * 4..(pos + n) * 4].chunks_exact_mut(4) {
            if repeat != 0 {
                repeat -= 1;
            } else {
                let [b, g, r] = *take(&mut pixels, 3)?.first_chunk::<3>().unwrap();
                let next = [r, g, b, 255];
                if color == next && (delta || pos + 1 < PIXELS) {
                    repeat = count(&mut pixels)?.saturating_sub(2);
                }
                color = next;
            }
            dest.copy_from_slice(&color);
            pos += 1;
        }
        if pos < PIXELS {
            let skip = count(&mut runs)?.min(PIXELS - pos);
            ensure!(n != 0 || skip != 0, "empty GAN run pair");
            pos += skip;
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyframe_delta_and_invalid_offsets() {
        let mut data = vec![0; 0x2030];
        data[0x2018..0x201c].copy_from_slice(&0x2030u32.to_le_bytes());
        data.extend([3, 2, 1, 3, 2, 1, 255, 255]);
        data.extend((PIXELS as u32).to_le_bytes());
        let page = frame(&data, 1, None).unwrap();
        assert!(page.chunks_exact(4).all(|p| p == [1, 2, 3, 255]));
        data[0x2024] = 1;
        data[0x2028..0x202c].copy_from_slice(&0x203cu32.to_le_bytes());
        data.extend([14, 0, 0, 0, 1, 1, 1, 1, 255, 255]);
        data.extend(((PIXELS - 2) as u32).to_le_bytes());
        data.extend([9, 8, 7, 9, 8, 7, 255, 255]);
        data.extend(((PIXELS - 2) as u32).to_le_bytes());
        assert!(frame(&data, 2, None).is_err());
        let delta = frame(&data, 2, Some(&page)).unwrap();
        assert_eq!(&delta[..12], &[7, 8, 9, 255, 1, 2, 3, 255, 7, 8, 9, 255]);
        assert_eq!(delta.last(), Some(&255));
        data[0x202b] = 255;
        assert!(frame(&data, 2, Some(&page)).is_err());
        assert!(frame(&data, u32::MAX, None).is_err());
    }
}
