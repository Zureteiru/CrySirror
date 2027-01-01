// SPDX-License-Identifier: MPL-2.0
//! GR selection maps store labels in BMP indices or in the fourth byte of BGRA.
//! Expanding the palette to a display surface would lose the original indices.
use super::extended::gr_bitmap;
use anyhow::{Result, ensure};
use crysirror_image::label_image::LabelImage;

pub fn eagls_labels(bytes: &[u8], check: &dyn Fn() -> Result<()>) -> Result<LabelImage> {
    check()?;
    ensure!(
        bytes.len() <= crysirror_image::MAX_DECODED_BYTES,
        "GR label input budget"
    );
    labels(&gr_bitmap(bytes)?, check)
}

fn labels(b: &[u8], check: &dyn Fn() -> Result<()>) -> Result<LabelImage> {
    check()?;
    if b.get(28..30) != Some(&[32, 0]) {
        return LabelImage::decode(b, check);
    }
    use super::util::u32le;
    ensure!(
        b.starts_with(b"BM")
            && u32le(b, 14)? == 40
            && u32le(b, 26)? == 0x00200001
            && u32le(b, 30)? == 0,
        "invalid BGRA label bitmap"
    );
    let width = u32le(b, 18)?;
    let signed_height = u32le(b, 22)? as i32;
    let height = signed_height.unsigned_abs();
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && width * height <= 16 * 1024 * 1024,
        "GR label dimensions"
    );
    let stride = width as usize * 4;
    let offset = u32le(b, 10)? as usize;
    ensure!(
        offset >= 54 && b.len().saturating_sub(offset) >= stride * height as usize,
        "short BGRA label map"
    );
    let mut labels = vec![0; (width * height) as usize];
    for (y, row) in labels.chunks_exact_mut(width as usize).enumerate() {
        check()?;
        let src = if signed_height > 0 {
            height as usize - 1 - y
        } else {
            y
        };
        let start = offset + stride * src;
        for (label, pixel) in row.iter_mut().zip(b[start..start + stride].chunks_exact(4)) {
            *label = pixel[3];
        }
    }
    Ok(LabelImage {
        size: [width, height],
        labels: labels.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bmp(depth: u16, offset: u32) -> Vec<u8> {
        let mut b = vec![0; offset as usize];
        b[..2].copy_from_slice(b"BM");
        for (i, n) in [
            (10, offset),
            (14, 40),
            (18, 2),
            (22, 2),
            (26, 1 | (u32::from(depth) << 16)),
        ] {
            b[i..i + 4].copy_from_slice(&n.to_le_bytes());
        }
        b
    }
    #[test]
    fn duplicate_colour_entries_keep_distinct_labels() -> Result<()> {
        let mut b = bmp(8, 62);
        b[46] = 2;
        b.extend([0, 1, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&*labels(&b, &|| Ok(()))?.labels, &[1, 0, 0, 1]);
        Ok(())
    }
    #[test]
    fn alpha_is_a_label_not_opacity() -> Result<()> {
        let mut b = bmp(32, 54);
        for id in [1, 0, 45, 70] {
            b.extend([255, 0, 0, id]);
        }
        assert_eq!(&*labels(&b, &|| Ok(()))?.labels, &[45, 70, 1, 0]);
        b[22..26].copy_from_slice(&(-2i32).to_le_bytes());
        assert_eq!(&*labels(&b, &|| Ok(()))?.labels, &[1, 0, 45, 70]);
        b.pop();
        assert!(labels(&b, &|| Ok(())).is_err());
        Ok(())
    }
}
