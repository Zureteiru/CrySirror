// SPDX-License-Identifier: MPL-2.0
//! Key schedules shared by EAGLS volumes and GR pictures.

pub(crate) const KEY: &[u8; 12] = b"EAGLS_SYSTEM";

/// Microsoft C runtime `rand` after `srand(seed)`.
pub(crate) fn crt(mut state: u32) -> impl FnMut() -> usize {
    move || {
        state = state.wrapping_mul(214013).wrapping_add(2531011);
        ((state >> 16) & 0x7fff) as usize
    }
}

/// Lehmer generator (Schrage form), scaled to 0..256.
pub(crate) fn lehmer(seed: u32) -> impl FnMut() -> usize {
    let mut state = i64::from(seed ^ 0x75bd924);
    move || {
        state = 48271 * (state % 44488) - 3399 * (state / 44488);
        if state < 0 {
            state += 2147483647;
        }
        (state as f64 * 4.656612875245797e-10 * 256.) as usize
    }
}
