// SPDX-License-Identifier: MPL-2.0
//! AGE 2.90, 戦女神2 1.03 manual update.
use super::*;
use crate::agf::Bitmap;
use std::sync::Arc;

impl Script {
    pub(super) fn old_surface_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS3288") || self.bytes.starts_with(b"SYS3290"),
            "AGE {op:#x} outside the verified early surface profile"
        );
        if op == 0x10 {
            // Table write 403255 -> 40E110..40E12D stores only 9 at
            // frame+62E54. The caller 40A93A..40A966 consumes that many
            // words, without resolving the four operand pairs.
            return Ok(Output::Continue);
        }
        ensure!(op == 0x2c, "invalid early AGE surface operation");
        let read = |mut arg: Arg| -> Result<i32> {
            vector::check_operand(arg)?;
            if matches!(arg.0, 12..=14) {
                let &(kind, index) = s
                    .age
                    .refs
                    .get(&self.pointer(arg)?)
                    .context("unset local reference")?;
                arg = Arg(kind, index);
            }
            self.num(s, arg)
        };
        // 40F2E6..40F2FE resolves just operand 2. 426EA0 clears the
        // front and back to black for a negative destination.
        if s.age.messages.skipping() {
            let mut fade = screen::Fade::finalize(read(a[1])?, 0)?;
            fade.legacy = true;
            return Ok(Output::Fade(fade, true));
        }
        let from = read(a[0])?;
        let to = read(a[1])?;
        let step = read(a[3])?;
        let mode = read(a[4])?;
        let period = read(a[2])?;
        // 42AC1E and 42AD95 only enter the drawing code for mode 0.
        // A nonzero mode never reports completion. Do not emulate a hang.
        ensure!(mode == 0, "unsupported AGE 0x2c mode {mode}");
        ensure!(
            (0..100).contains(&from) && (0..100).contains(&to) && step > 0 && period >= 0,
            "invalid AGE 0x2c surfaces or timing"
        );
        Ok(Output::Fade(
            screen::Fade::split(from as u32, to as u32, period.max(1) as u32, step as u32),
            false,
        ))
    }
}

enum Phase {
    Closing { left: i64, right: i64 },
    Middle(u32),
    Opening { right: i64 },
}

pub(super) struct Split {
    step: u32,
    pub(super) tick: u64,
    phase: Phase,
    pub(super) back: Bitmap,
    pub(super) scratch: Bitmap,
}

// 42BB10, 42CB82..42CBEE: black tint, multiplier (256 - level).
// RGB planes are opaque, with pure green preserved as the colour key.
fn shade(image: &mut Bitmap, source: &Bitmap, from: usize, to: usize, count: usize, weight: u32) {
    let width = image.size[0] as usize;
    let count = count
        .min(width.saturating_sub(from))
        .min(width.saturating_sub(to));
    if count == 0 {
        return;
    }
    let dst = Arc::make_mut(&mut image.rgba);
    for (row, line) in dst
        .chunks_exact_mut(width * 4)
        .zip(source.rgba.chunks_exact(width * 4))
    {
        for (d, p) in row[to * 4..(to + count) * 4]
            .chunks_exact_mut(4)
            .zip(line[from * 4..].chunks_exact(4))
        {
            if p[..3] == [0, 255, 0] {
                d[..3].copy_from_slice(&p[..3]);
            } else {
                for i in 0..3 {
                    d[i] = ((u32::from(p[i]) * weight) >> 8) as u8;
                }
            }
            d[3] = 255;
        }
    }
}

fn blit(dst: &mut Bitmap, src: &Bitmap, start: i64, end: i64, x: i64) {
    let width = i64::from(dst.size[0]);
    let first = 0.max(-start).max(-x);
    let last = (end - start).min(width - start).min(width - x);
    if last <= first {
        return;
    }
    let n = ((last - first) * 4) as usize;
    let from = ((start + first) * 4) as usize;
    let to = ((x + first) * 4) as usize;
    let stride = width as usize * 4;
    for (row, line) in Arc::make_mut(&mut dst.rgba)
        .chunks_exact_mut(stride)
        .zip(src.rgba.chunks_exact(stride))
    {
        row[to..to + n].copy_from_slice(&line[from..from + n]);
    }
}

impl Split {
    pub(super) fn new(from: &Bitmap, step: u32) -> Self {
        // 42AB30..42AD63: the right strip starts beyond the image by
        // the remainder, not the complement to the nearest whole step.
        let width = from.size[0];
        let mut scratch = from.clone();
        shade(&mut scratch, from, 0, 0, width as usize, 128);
        Self {
            step,
            tick: 0,
            phase: Phase::Closing {
                left: 0,
                right: i64::from(width + (width / 2) % step),
            },
            back: from.clone(),
            scratch,
        }
    }

    pub(super) fn frame(&mut self, from: &Bitmap, to: &Bitmap, tick: u64, skip: bool) -> bool {
        if skip {
            self.back = to.clone();
            return true;
        }
        let n = tick.saturating_sub(self.tick);
        if n == 0 {
            return false;
        }
        self.tick = tick;
        // 433E10 returns missed periods. 42AD80 adds one to that count
        // and services only the current phase on each timer visit.
        let distance = i64::from(self.step) * n.min(i32::MAX as u64) as i64;
        let width = i64::from(from.size[0]);
        let half = width / 2;
        match &mut self.phase {
            Phase::Closing { left, right } => {
                // 42B102..42B23E. The first strip uses the original,
                // the second one the darkened surface at slot 2.
                if *right - distance < half {
                    blit(&mut self.back, from, *left, width, 0);
                    blit(&mut self.back, &self.scratch, 0, half, half);
                    self.phase = Phase::Middle(8);
                } else {
                    *left += distance;
                    *right -= distance;
                    blit(&mut self.back, from, *left, width, 0);
                    let end = width - half % i64::from(self.step) - *left;
                    blit(&mut self.back, &self.scratch, end - *left, end, *right);
                }
            }
            Phase::Middle(level) => {
                // 42AF31..42B0C9 hard-code [0,320) and [320,640).
                // The first tint call has negative level (level-128)
                // and fails the signed guard at 42BB39, leaving the
                // left side intact. The right tint uses 256-level.
                *level = (*level + n.min(16) as u32).min(16);
                shade(&mut self.scratch, to, 0, 320, 320, *level);
                self.back = self.scratch.clone();
                if *level == 16 {
                    shade(&mut self.scratch, from, 0, 0, width as usize, 128);
                    self.phase = Phase::Opening { right: half };
                }
            }
            Phase::Opening { right } => {
                // 42ADC9..42AF2E. A zero coordinate is still drawn.
                *right -= distance;
                if *right < 0 {
                    self.back = to.clone();
                    return true;
                }
                blit(&mut self.back, &self.scratch, 320 - (half - *right), 640, 0);
                blit(&mut self.back, to, 0, 320 + (half - *right), *right);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut State, version: &[u8; 8], op: u32, args: &[Arg]) -> Result<Output> {
        let n = (1 + args.len() * 2) as u32;
        let mut bytes = version.to_vec();
        for x in [0, 0, 0, 0, 0, 0, 28, 0, n, 0, n, 0, n, op] {
            bytes.extend(x.to_le_bytes());
        }
        for &Arg(t, v) in args {
            bytes.extend(t.to_le_bytes());
            bytes.extend(v.to_le_bytes());
        }
        s.pc = 0;
        let output = Script::new(bytes)?.step(s)?;
        assert_eq!(s.pc, n);
        Ok(output)
    }
    fn pic(left: u8, right: u8) -> Bitmap {
        Bitmap {
            size: [640, 1],
            rgba: (0..640)
                .flat_map(|x| [if x < 320 { left } else { right }, 0, 0, 255])
                .collect::<Vec<_>>()
                .into(),
        }
    }
    #[test]
    fn early_10_consumes_four_pairs_without_resolving_references() -> Result<()> {
        let mut s = State::default();
        s.ints.insert(4, 17);
        s.age.transition_area = Some([0, 0, 17, 12]);
        for version in [b"SYS3288 ", b"SYS3290 "] {
            assert!(matches!(
                run(&mut s, version, 0x10, &[Arg(12, 1); 4])?,
                Output::Continue
            ));
            assert_eq!(s.pc, 9);
            assert_eq!(s.ints[&4], 17);
            assert_eq!(s.age.transition_area, Some([0, 0, 17, 12]));
            assert!(run(&mut s, version, 0x10, &[Arg(0, 0); 3]).is_err());
        }
        assert!(run(&mut s, b"SYS4433 ", 0x10, &[Arg(0, 0); 4]).is_err());
        Ok(())
    }

    #[test]
    fn early_2c_closes_with_half_brightness_then_opens_the_target() -> Result<()> {
        let mut s = State::default();
        let args = [3, 4, 10, 160, 0].map(|n| Arg(0, n));
        let Output::Fade(fade, false) = run(&mut s, b"SYS3290 ", 0x2c, &args)? else {
            panic!("expected split")
        };
        let surfaces = BTreeMap::from([(3, pic(80, 120)), (4, pic(200, 240))]);
        let mut t = fade.capture(&surfaces, [640, 1])?;
        let sample = |b: Bitmap| [0, 160, 320, 480].map(|x: usize| b.rgba[4 * x]);
        assert_eq!(sample(t.tick(0, false).unwrap()), [80, 80, 120, 120]);
        assert!(t.tick(9, false).is_none());
        assert_eq!(sample(t.tick(1, false).unwrap()), [80, 120, 120, 60]);
        assert_eq!(sample(t.tick(10, false).unwrap()), [120, 120, 40, 40]);
        assert_eq!(sample(t.tick(10, false).unwrap()), [120, 120, 40, 40]);
        assert_eq!(sample(t.tick(10, false).unwrap()), [40, 40, 7, 7]);
        assert_eq!(sample(t.tick(70, false).unwrap()), [40, 40, 12, 12]);
        let [back, scratch] = t.split_copies().unwrap();
        assert_eq!(sample(back), [40, 40, 12, 12]);
        assert_eq!(sample(scratch), [40, 40, 60, 60]);
        assert_eq!(sample(t.tick(10, false).unwrap()), [40, 200, 200, 240]);
        assert_eq!(sample(t.tick(10, false).unwrap()), [200, 200, 240, 240]);
        assert!(!t.done());
        assert_eq!(sample(t.tick(10, false).unwrap()), [200, 200, 240, 240]);
        assert!(t.done());
        assert!(t.tick(10, false).is_none());
        Ok(())
    }
    #[test]
    fn early_2c_skip_reads_only_target_and_keeps_region() -> Result<()> {
        let mut s = State::default();
        let v = b"SYS3288 ";
        assert!(run(&mut s, v, 0x2c, &[3, 4, 1, 0, 0].map(|x| Arg(0, x))).is_err());
        assert!(run(&mut s, v, 0x2c, &[3, 4, 1, 1, 2].map(|x| Arg(0, x))).is_err());
        run(&mut s, v, 0x88, &[Arg(0, 1)])?;
        let mut args = [Arg(12, 1); 5];
        args[1] = Arg(0, 4);
        let Output::Fade(f, true) = run(&mut s, v, 0x2c, &args)? else {
            panic!("expected skip")
        };
        let images = BTreeMap::from([(0, pic(1, 2)), (4, pic(30, 40))]);
        let mut t = f.with_area(Some([1, 0, 2, 1])).capture(&images, [640, 1])?;
        let b = t.tick(0, true).unwrap();
        assert_eq!(
            [b.rgba[0], b.rgba[4], b.rgba[8], b.rgba[12]],
            [1, 30, 30, 1]
        );
        assert!(t.done());
        Ok(())
    }
}
