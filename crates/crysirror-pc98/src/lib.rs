// SPDX-License-Identifier: MPL-2.0
//! PC-98 capabilities extracted from the agy ADV98V port.
#![forbid(unsafe_code)]
pub mod fdi;
pub mod gpc;
pub mod hh;
pub mod uso;

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 400;

/// A 16-color display page in scanline order.
#[derive(Clone, Debug)]
pub struct Page {
    pub pixels: Vec<u8>,
    pub palette: [[u8; 3]; 16],
    pub brightness: u8,
    pub white_flash: bool,
}

impl Page {
    pub fn new(palette: [[u8; 3]; 16]) -> Self {
        Self {
            pixels: vec![0; (WIDTH * HEIGHT) as usize],
            palette,
            brightness: 15,
            white_flash: false,
        }
    }
    /// Draw a tile through an inclusive screen-space clip rectangle.
    pub fn blit(
        &mut self,
        pixels: &[u8],
        [x, y, w, h]: [u16; 4],
        clip: [i32; 4],
        transparent: bool,
    ) {
        let [x, y, w, h] = [x, y, w, h].map(i32::from);
        let [left, top, right, bottom] = clip;
        if pixels.len() < w as usize * h as usize {
            return;
        }
        for dy in top.max(y)..=bottom.min(HEIGHT as i32 - 1).min(y + h - 1) {
            for dx in left.max(x)..=right.min(WIDTH as i32 - 1).min(x + w - 1) {
                let color = pixels[(dy - y) as usize * w as usize + (dx - x) as usize];
                if !transparent || color != 0 {
                    self.pixels[dy as usize * WIDTH as usize + dx as usize] = color;
                }
            }
        }
    }
    /// Copy between pages, or within this page when source is None.
    /// Clip both ends before choosing row order for overlapping transfers.
    pub fn copy_region(
        &mut self,
        source: Option<&Page>,
        [sx, sy, width, height]: [usize; 4],
        [dx, dy]: [usize; 2],
    ) {
        let stride = WIDTH as usize;
        let width = width.min(stride.saturating_sub(sx.max(dx)));
        let height = height.min((HEIGHT as usize).saturating_sub(sy.max(dy)));
        if width == 0 || height == 0 {
            return;
        }
        for i in 0..height {
            let row = if source.is_none() && dy > sy {
                height - i - 1
            } else {
                i
            };
            let start = (sy + row) * stride + sx;
            let dest = (dy + row) * stride + dx;
            if let Some(page) = source {
                self.pixels[dest..dest + width].copy_from_slice(&page.pixels[start..start + width])
            } else {
                self.pixels.copy_within(start..start + width, dest)
            }
        }
    }
    pub fn rgba(&self) -> Vec<u8> {
        let colors = self.palette.map(|c| {
            if self.white_flash {
                [255; 3]
            } else {
                gpc::scale_rgb(c, self.brightness)
            }
        });
        let mut rgba = Vec::with_capacity(self.pixels.len() * 4);
        for &i in &self.pixels {
            rgba.extend_from_slice(&colors[usize::from(i & 15)]);
            rgba.push(255);
        }
        rgba
    }
}
