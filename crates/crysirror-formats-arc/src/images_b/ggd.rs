// Copyright (C) 2014-2016 by morkt
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to
// deal in the Software without restriction, including without limitation the
// rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
// sell copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
// IN THE SOFTWARE.
// Format reference: GARbro b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0,
// ArcFormats/Ikura/ImageDRG.cs (DrgFormat and DrgIndexedFormat).
// Unprotected DRS streams only.
use super::*;

const FULL: [u8; 4] = [!b'F', !b'U', !b'L', !b'L'];
const TRUE: [u8; 4] = [!b'T', !b'R', !b'U', !b'E'];
const HIGH: [u8; 4] = [!b'H', !b'I', !b'G', !b'H'];
const INDEXED: [u8; 4] = [!b'2', !b'5', !b'6', !b'G'];

pub(super) fn probe(b: &[u8]) -> bool {
    matches!(b.first_chunk().copied(), Some(FULL | TRUE | HIGH | INDEXED))
}

pub(super) fn decode(b: &[u8]) -> Result<ImageSurface> {
    ensure!(probe(b), "unknown DRS image");
    if b.starts_with(&INDEXED) {
        return palette_image(b);
    }
    let width = u32::from(u16le(b, 4)?);
    let height = u32::from(u16le(b, 6)?);
    let len = rgba_len(width, height)?;
    let bytes = if b.starts_with(&HIGH) { 2 } else { 3 };
    let stride = (bytes * width as usize).next_multiple_of(4);
    let total = stride * height as usize;
    let mut rgba = Vec::with_capacity(len);
    let mut src = Reader::new(b, 8);
    while rgba.len() < total {
        let op = usize::from(src.byte()?);
        let units = match op {
            0..=2 => usize::from(src.byte()?),
            3..=4 => 1,
            _ => op - 4,
        };
        // References use triples of bytes even in HIGH mode. Only the last
        // triple can be shortened by the padded buffer boundary.
        let remaining = total - rgba.len();
        ensure!(
            units > 0 && units <= remaining.div_ceil(3),
            "invalid DRS run"
        );
        let n = (units * 3).min(remaining);
        let distance = match op {
            0 => 1,
            1 | 3 => usize::from(src.byte()?),
            2 | 4 => usize::from(src.le16()?),
            _ => {
                rgba.extend_from_slice(src.take(n)?);
                continue;
            }
        };
        copy_back(&mut rgba, distance * 3, n, total)?;
    }
    // Every input row fits in its RGBA row. Expand from the end in place
    // so the worker does not need a second full-size surface.
    rgba.resize(len, 0);
    for y in (0..height as usize).rev() {
        for x in (0..width as usize).rev() {
            let i = y * stride + x * bytes;
            let pixel = if bytes == 3 {
                [rgba[i + 2], rgba[i + 1], rgba[i], 255]
            } else {
                let rgb = u16::from_le_bytes([rgba[i], rgba[i + 1]]);
                let r = (rgb >> 11) as u8;
                let g = ((rgb >> 5) & 63) as u8;
                let b = (rgb & 31) as u8;
                [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]
            };
            let dst = (y * width as usize + x) * 4;
            rgba[dst..dst + 4].copy_from_slice(&pixel);
        }
    }
    Ok(ImageSurface {
        width,
        height,
        rgba,
    })
}

/// Read the byte-valued regions of an Ikura 256G image in row-major
/// order. Equal palette colors need not represent the same region.
pub fn ikura_labels(b: &[u8]) -> Result<([u32; 2], Vec<u8>)> {
    let (size, pixels, _) = palette_data(b)?;
    Ok((size, pixels))
}

fn palette_image(b: &[u8]) -> Result<ImageSurface> {
    let ([width, height], pixels, data) = palette_data(b)?;
    let mut palette = [[0u8; 4]; 256];
    for (out, p) in palette
        .iter_mut()
        .zip(slice(data, 0, 1024)?.chunks_exact(4))
    {
        *out = [p[2], p[1], p[0], 255];
    }
    indexed(width, height, &pixels, &palette)
}

fn palette_data(b: &[u8]) -> Result<([u32; 2], Vec<u8>, &[u8])> {
    ensure!(b.starts_with(&INDEXED), "expected indexed DRS image");
    let header = u32le(b, 4)? as usize;
    let width = u32le(b, 8)?;
    let height = (u32le(b, 12)? as i32).unsigned_abs();
    rgba_len(width, height)?;
    let stride = (width as usize).next_multiple_of(4);
    let size = stride * height as usize;
    ensure!(
        header >= 24 && u32le(b, 24)? as usize == size,
        "invalid DRS palette bitmap"
    );
    let data = b
        .get(4..)
        .and_then(|d| d.get(header..))
        .context("invalid DRS palette offset")?;
    let mut pixels = lzss(
        data.get(1028..).context("missing DRS pixels")?,
        size,
        0xfee,
        false,
    )?;
    let w = width as usize;
    if stride != w {
        for y in 1..height as usize {
            pixels.copy_within(y * stride..y * stride + w, y * w);
        }
    }
    pixels.truncate(w * height as usize);
    Ok(([width, height], pixels, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_drs_reference_widths_and_overlap() {
        let mut data = FULL.to_vec();
        data.extend([
            8, 0, 1, 0, 5, 3, 2, 1, 0, 1, 1, 2, 1, 2, 2, 2, 0, 3, 1, 4, 2, 0,
        ]);
        assert_eq!(decode(&data).unwrap().rgba, [1, 2, 3, 255].repeat(8));
        for n in 0..data.len() {
            assert!(decode(&data[..n]).is_err());
        }
        data[8] = 0;
        assert!(decode(&data).is_err());
    }

    #[test]
    fn references_count_triples_and_preserve_high_distance_bits() {
        let mut data = FULL.to_vec();
        data.extend(260u16.to_le_bytes());
        data.extend(1u16.to_le_bytes());
        // Red followed by 255 green pixels. Copy red from distance 256,
        // then copy three pixels from distance 2 across the output cursor.
        data.extend([6, 0, 0, 255, 0, 255, 0, 0, 254, 4, 0, 1, 1, 3, 2]);
        let image = decode(&data).unwrap();
        let pair = [255, 0, 0, 255, 0, 255, 0, 255];
        assert_eq!(image.rgba[256 * 4..], pair.repeat(2));
        *data.last_mut().unwrap() = 0;
        assert!(decode(&data).is_err());
        data[4..8].fill(255);
        assert!(decode(&data).is_err());
    }

    #[test]
    fn row_padding_and_rgb565() {
        let mut data = TRUE.to_vec();
        data.extend([1, 0, 2, 0, 7, 1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(decode(&data).unwrap().rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
        data[..4].copy_from_slice(&HIGH);
        data[9..].copy_from_slice(&[0, 248, 0, 0, 224, 7, 0, 0]);
        assert_eq!(
            decode(&data).unwrap().rgba,
            [255, 0, 0, 255, 0, 255, 0, 255]
        );
        data[8] = 8;
        assert!(decode(&data).is_err());
    }

    #[test]
    fn indexed_padded_rows() {
        let mut data = INDEXED.to_vec();
        data.extend(40u32.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend((-2i32).to_le_bytes());
        data.extend([0; 8]);
        data.extend(8u32.to_le_bytes());
        data.resize(44 + 1028, 0);
        data[48..52].copy_from_slice(&[3, 2, 1, 0]);
        data.extend([255, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&data).unwrap().rgba, [1, 2, 3, 255, 0, 0, 0, 255]);
        assert_eq!(ikura_labels(&data).unwrap(), ([1, 2], vec![1, 0]));
        data[48..52].fill(0);
        assert_eq!(ikura_labels(&data).unwrap().1, [1, 0]);
        data[24] = 4;
        assert!(ikura_labels(&data).is_err());
        assert!(decode(&data).is_err());
    }
}
