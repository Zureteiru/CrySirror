// SPDX-License-Identifier: MPL-2.0
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Bitmap {
    pub size: [u32; 2],
    pub rgba: Arc<[u8]>,
}
impl Bitmap {
    pub fn valid(&self) -> bool {
        let [w, h] = self.size;
        w > 0
            && h > 0
            && w <= 16384
            && h <= 16384
            && w * h <= 16 << 20
            && self.rgba.len() == (w * h * 4) as usize
    }
}
