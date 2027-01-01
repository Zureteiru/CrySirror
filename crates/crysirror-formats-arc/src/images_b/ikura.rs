//! Ikura GDL GGA00000 images.
//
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
// ArcFormats/Ikura/ImageDRG.cs, Gga0Format. Decode directly into RGBA.
use super::*;

pub(super) fn decode(b: &[u8]) -> Result<ImageSurface> {
    let width = u32::from(u16le(b, 8)?);
    let height = u32::from(u16le(b, 10)?);
    let len = rgba_len(width, height)?;
    let start = u32le(b, 16)? as usize;
    ensure!(start >= 24 && b[14] == 32, "unsupported GGA header");
    let alpha = b[15] & 1 != 0;
    let stream = slice(b, start, u32le(b, 20)? as usize)?;
    let mut rgba = Vec::with_capacity(len);
    let mut pos = 0;
    while pos < stream.len() {
        let op = stream[pos];
        pos += 1;
        if op >= 12 {
            let size = usize::from(op - 11) * 4;
            ensure!(size <= len - rgba.len(), "GGA literal overflow");
            for px in slice(stream, pos, size)?.chunks_exact(4) {
                rgba.extend([px[2], px[1], px[0], if alpha { px[3] } else { 255 }]);
            }
            pos += size;
            continue;
        }
        let mut operand = |wide: bool| -> Result<usize> {
            let n = if wide {
                u16le(stream, pos)? as usize
            } else {
                *stream.get(pos).context("truncated GGA operand")? as usize
            };
            pos += 1 + usize::from(wide);
            Ok(n)
        };
        let w = width as usize;
        let (distance, count) = match op {
            0 | 1 => (1, operand(op == 1)?),
            2 | 3 => (operand(op == 3)?, 1),
            4..=7 => (operand(op & 2 != 0)?, operand(op & 1 != 0)?),
            8 => (1, 1),
            9 => (w, 1),
            10 => (w + 1, 1),
            11 => (w - 1, 1),
            _ => unreachable!(),
        };
        ensure!(
            distance > 0 && distance <= rgba.len() / 4 && count <= (len - rgba.len()) / 4,
            "GGA reference outside image"
        );
        for _ in 0..count {
            let src = rgba.len() - distance * 4;
            rgba.extend_from_within(src..src + 4);
        }
    }
    // A complete command stream may omit the final pixel. The native
    // destination starts cleared, with opaque padding in BGRX mode.
    if rgba.len() + 4 == len && !rgba.is_empty() {
        rgba.extend([0, 0, 0, if alpha { 0 } else { 255 }]);
    }
    ensure!(rgba.len() == len, "short GGA stream");
    Ok(ImageSurface {
        width,
        height,
        rgba,
    })
}

#[test]
fn gga_overlap_and_bounds() {
    let mut b = b"GGA00000".to_vec();
    b.extend([3, 0, 2, 0, 0, 0, 32, 1, 24, 0, 0, 0, 11, 0, 0, 0]);
    b.extend([12, 3, 2, 1, 4, 4, 1, 2, 9, 10, 9]);
    assert_eq!(decode(&b).unwrap().rgba, [1, 2, 3, 4].repeat(6));
    b[15] = 0;
    assert_eq!(decode(&b).unwrap().rgba, [1, 2, 3, 255].repeat(6));
    b[30] = 0;
    assert!(decode(&b).is_err());
    assert!(decode(&b[..23]).is_err());
}
