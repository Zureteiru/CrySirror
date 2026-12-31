// SPDX-License-Identifier: MPL-2.0
//! Decoders for PC-98 `PC98)GPCFILE   \0` (16-color indexed graphics) and
//! `PC98)GPAFILE   \0` (delta animation frames) used by Adv98V.
//!
//! Original agy decoder notes for `AdvBIOS for PC-9801V Version 0.49` (`INT 0xF3` AH=0x01 /
//! AH=0x09):
//! - Two-level MSB-first bit-flagged zero compression with row-to-row buffer
//!   carryover.
//! - Horizontal stride XOR where the accumulator carries across column resets.
//! - Vertical XOR against the previous decoded row in interlace-major order.
//! - Four sequential bitplanes per row (`B`, `R`, `G`, `I`), little-endian
//!   `0x0GRB` 12-bit palette words (`G = (v >> 8) & 0xF`, `R = (v >> 4) & 0xF`,
//!   `B = v & 0xF`).

use std::fmt;

pub const GPC_MAGIC: &[u8; 16] = b"PC98)GPCFILE   \0";
pub const GPA_MAGIC: &[u8; 16] = b"PC98)GPAFILE   \0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(pub String);

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageError {}

/// Decoded 4-bitplane PC-98 image (`GPC`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpcImage {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub interlace: u16,
    pub flags: u16,
    /// 16 RGB colors expanded from PC-98 12-bit `0x0GRB` palette entries.
    pub palette: [[u8; 3]; 16],
    /// Raw PC-98 12-bit `0x0GRB` palette words.
    pub palette_raw: [u16; 16],
    /// Row-major 4-bit color indices (`0..=15`), length `width * height`.
    pub pixels: Vec<u8>,
}

/// Decoded frame inside a `GPA` animation container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpaFrame {
    pub interlace: u16,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// Row-major 4-bit color indices (`0..=15`), length `width * height`.
    pub pixels: Vec<u8>,
}

/// Decoded `GPA` animation archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpaFile {
    /// Frames indexed by 1-based native slot (`slot 0` is unused in GPA files).
    pub frames: Vec<GpaFrame>,
}

fn read_u16(b: &[u8], off: usize) -> Result<u16, ImageError> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| ImageError("unexpected EOF reading u16".into()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Result<u32, ImageError> {
    let s = b
        .get(off..off + 4)
        .ok_or_else(|| ImageError("unexpected EOF reading u32".into()))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Expands one PC-98 12-bit `0x0GRB` color word into 8-bit `[R, G, B]`.
#[inline]
pub const fn grb12_to_rgb8(word: u16) -> [u8; 3] {
    let g = ((word >> 8) & 0x0F) as u8;
    let r = ((word >> 4) & 0x0F) as u8;
    let b = (word & 0x0F) as u8;
    [r * 17, g * 17, b * 17]
}

/// Scales a PC-98 12-bit `0x0GRB` palette entry by brightness `level` (`0..=15`).
#[inline]
pub const fn scale_rgb(rgb: [u8; 3], level: u8) -> [u8; 3] {
    let l = if level > 15 { 15 } else { level as u16 };
    [
        ((rgb[0] as u16 * l) / 15) as u8,
        ((rgb[1] as u16 * l) / 15) as u8,
        ((rgb[2] as u16 * l) / 15) as u8,
    ]
}

/// Decodes a `PC98)GPCFILE   \0` image into 16-color indexed pixels and palette.
pub fn decode_gpc(data: &[u8]) -> Result<GpcImage, ImageError> {
    if data.len() < 0x20 || &data[..16] != GPC_MAGIC {
        return Err(ImageError("invalid GPC magic header".into()));
    }
    let interlace = read_u32(data, 0x10)? as u16;
    let pal_off = read_u32(data, 0x14)? as usize;
    let img_off = read_u32(data, 0x18)? as usize;

    if pal_off > data.len() || img_off > data.len() || data.len() - img_off < 16 {
        return Err(ImageError("invalid GPC offsets".into()));
    }
    let mut palette_raw = [0u16; 16];
    let mut palette = [[0u8; 3]; 16];
    if pal_off != 0 {
        let count = read_u16(data, pal_off)? as usize;
        if count > 16 {
            return Err(ImageError(format!("unsupported GPC palette count {count}")));
        }
        for i in 0..count {
            let word = read_u16(data, pal_off + 4 + i * 2)?;
            palette_raw[i] = word;
            palette[i] = grb12_to_rgb8(word);
        }
    }

    let width = read_u16(data, img_off)?;
    let height = read_u16(data, img_off + 2)?;
    let _comp_size = read_u32(data, img_off + 4)?;
    let _planes = read_u16(data, img_off + 8)?;
    let x = read_u16(data, img_off + 10)?;
    let y = read_u16(data, img_off + 12)?;
    let flags = read_u16(data, img_off + 14)?;

    if width == 0 || height == 0 || width > 1024 || height > 1024 {
        return Err(ImageError(format!(
            "invalid GPC dimensions {width}x{height}"
        )));
    }
    let il = interlace.max(1);
    let wb = (usize::from(width) + 7) / 8;
    let rows = decode_planar_rows(data, img_off + 16, wb, usize::from(height), usize::from(il))?;
    let pixels = unpack_4plane_rows(&rows, usize::from(width), usize::from(height), wb);

    Ok(GpcImage {
        x,
        y,
        width,
        height,
        interlace: il,
        flags,
        palette,
        palette_raw,
        pixels,
    })
}

/// Decodes a `PC98)GPAFILE   \0` animation file into all its frames.
pub fn decode_gpa(data: &[u8]) -> Result<GpaFile, ImageError> {
    if data.len() < 20 || &data[..16] != GPA_MAGIC {
        return Err(ImageError("invalid GPA magic header".into()));
    }
    let count = read_u32(data, 16)? as usize;
    if count == 0 || count > 1024 {
        return Err(ImageError(format!("invalid GPA entry count {count}")));
    }
    // The count excludes the reserved zero slot at 0x14. Even a
    // one-frame file has its first frame offset at 0x18.
    let table_end = 24 + count * 4;
    let mut frames = Vec::with_capacity(count);
    let mut pixels_left = 16usize << 20;
    for i in 0..count {
        let off = read_u32(data, 24 + i * 4)? as usize;
        let end = if i + 1 < count {
            read_u32(data, 28 + i * 4)? as usize
        } else {
            data.len()
        };
        if off < table_end || end > data.len() || off >= end || end - off < 10 {
            return Err(ImageError(format!("invalid GPA frame range {off}..{end}")));
        }
        let data = &data[..end];
        let interlace = read_u16(data, off)?.max(1);
        let x = read_u16(data, off + 2)?;
        let y = read_u16(data, off + 4)?;
        let width = read_u16(data, off + 6)?;
        let height = read_u16(data, off + 8)?;
        if width == 0 || height == 0 || width > 1024 || height > 1024 {
            return Err(ImageError(format!(
                "invalid GPA frame dimensions {width}x{height}"
            )));
        }
        pixels_left = pixels_left
            .checked_sub(usize::from(width) * usize::from(height))
            .ok_or_else(|| ImageError("GPA decoded size limit".into()))?;
        let wb = (usize::from(width) + 7) / 8;
        let rows = decode_planar_rows(
            data,
            off + 10,
            wb,
            usize::from(height),
            usize::from(interlace),
        )?;
        let pixels = unpack_4plane_rows(&rows, usize::from(width), usize::from(height), wb);
        frames.push(GpaFrame {
            interlace,
            x,
            y,
            width,
            height,
            pixels,
        });
    }
    Ok(GpaFile { frames })
}

/// Core Adv98V 4-plane row decoder shared by GPC and GPA.
fn decode_planar_rows(
    data: &[u8],
    mut pos: usize,
    width_bytes: usize,
    height: usize,
    interlace: usize,
) -> Result<Vec<Vec<u8>>, ImageError> {
    let row_len = width_bytes * 4;
    let need = 1 + row_len;
    let mut prev = vec![0u8; row_len];
    let mut out = vec![Vec::new(); height];
    let mut buf = Vec::with_capacity(need + 64);
    let mut first = true;

    for phase in 0..interlace {
        let mut y = phase;
        while y < height {
            while buf.len() < need {
                let f1 = *data
                    .get(pos)
                    .ok_or_else(|| ImageError("unexpected EOF in GPC/GPA stream (f1)".into()))?;
                pos += 1;
                for b1 in (0..8).rev() {
                    if ((f1 >> b1) & 1) != 0 {
                        let f2 = *data.get(pos).ok_or_else(|| {
                            ImageError("unexpected EOF in GPC/GPA stream (f2)".into())
                        })?;
                        pos += 1;
                        for b2 in (0..8).rev() {
                            if ((f2 >> b2) & 1) != 0 {
                                let lit = *data.get(pos).ok_or_else(|| {
                                    ImageError("unexpected EOF in GPC/GPA stream (lit)".into())
                                })?;
                                pos += 1;
                                buf.push(lit);
                            } else {
                                buf.push(0);
                            }
                        }
                    } else {
                        buf.extend_from_slice(&[0u8; 8]);
                    }
                }
            }

            let stride = usize::from(buf[0]);
            let mut row = buf[1..need].to_vec();
            buf.drain(..need);

            // Horizontal stride XOR matching AdvBIOS 0x27cb / 0x2cb0:
            // `al` is loaded once from row[0] and intentionally carries across columns.
            if stride > 0 && row_len > 0 {
                let mut acc = row[0];
                let mut si = stride;
                let mut cx = 0usize;
                while cx < stride {
                    while si < row_len {
                        row[si] ^= acc;
                        acc = row[si];
                        si += stride;
                    }
                    cx += 1;
                    si = cx;
                }
            }

            if !first {
                for (dst, &p) in row.iter_mut().zip(prev.iter()) {
                    *dst ^= p;
                }
            }
            first = false;
            prev.copy_from_slice(&row);
            out[y] = row;
            y += interlace;
        }
    }
    Ok(out)
}

fn unpack_4plane_rows(rows: &[Vec<u8>], width: usize, height: usize, wb: usize) -> Vec<u8> {
    let mut pixels = vec![0u8; width * height];
    for (y, row) in rows.iter().enumerate() {
        if row.len() < wb * 4 {
            continue;
        }
        let dst_row = &mut pixels[y * width..(y + 1) * width];
        for bx in 0..wb {
            let p0 = row[bx];
            let p1 = row[wb + bx];
            let p2 = row[2 * wb + bx];
            let p3 = row[3 * wb + bx];
            let base = bx * 8;
            for bit in 0..8 {
                let x = base + bit;
                if x >= width {
                    break;
                }
                let sh = 7 - bit;
                dst_row[x] = ((p0 >> sh) & 1)
                    | (((p1 >> sh) & 1) << 1)
                    | (((p2 >> sh) & 1) << 2)
                    | (((p3 >> sh) & 1) << 3);
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grb12_conversion_and_scale() {
        assert_eq!(grb12_to_rgb8(0x0000), [0, 0, 0]);
        assert_eq!(grb12_to_rgb8(0x0FFF), [255, 255, 255]);
        assert_eq!(grb12_to_rgb8(0x00F0), [255, 0, 0]); // R
        assert_eq!(grb12_to_rgb8(0x0F00), [0, 255, 0]); // G
        assert_eq!(grb12_to_rgb8(0x000F), [0, 0, 255]); // B
        assert_eq!(scale_rgb([255, 170, 0], 0), [0, 0, 0]);
        assert_eq!(scale_rgb([255, 170, 0], 15), [255, 170, 0]);
    }

    #[test]
    fn single_frame_uses_slot_one_and_respects_table_bounds() {
        let mut bytes = GPA_MAGIC.to_vec();
        for word in [1u32, 0, 28] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        for word in [1u16, 0, 0, 8, 1] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.push(0);
        let file = decode_gpa(&bytes).unwrap();
        assert_eq!(file.frames.len(), 1);
        assert_eq!(file.frames[0].pixels, vec![0; 8]);
        bytes[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_gpa(&bytes).is_err());
    }

    #[test]
    fn rejects_invalid_magic() {
        assert!(decode_gpc(b"not a gpc file at all").is_err());
        assert!(decode_gpa(b"not a gpa file at all").is_err());
    }
}
