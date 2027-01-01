// SPDX-License-Identifier: MPL-2.0
//! Native special dispatch at 00435a25 and 004380c1. Layers 191–195
//! contain graphics effects. The host owns filtering and composition.
use super::*;
use serde_json::Value;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Effect {
    pulse: u8,
    sepia: u16,
    bars: Option<[i32; 3]>,
    percent: Option<usize>,
}
impl Effect {
    pub(super) fn valid(&self) -> bool {
        self.pulse <= 14
            && self.sepia <= 256
            && self.percent.is_none_or(|p| p <= 100)
            && self
                .bars
                .is_none_or(|[a, b, c]| a >= 0 && b >= a && b <= 600 && (0..=16).contains(&c))
    }
    pub(super) fn advance(&mut self, steps: u64) -> bool {
        if self.pulse > 0 {
            self.pulse = self.pulse.saturating_sub(steps.min(14) as u8);
            return self.pulse > 0;
        }
        if self.sepia > 0 && self.sepia < 256 {
            self.sepia = (self.sepia + 8 * steps.min(32) as u16).min(256);
            return self.sepia < 256;
        }
        false
    }
    pub(super) fn animated(&self) -> bool {
        self.pulse > 0 || self.sepia > 0 && self.sepia < 256
    }
    pub(super) fn draw(&self, ops: &mut Vec<Value>) {
        if self.sepia > 0 {
            // Native BGR = (mean/4, mean*3/4, mean). The host interpolates
            // the grayscale component and the tint independently.
            let mix = self.sepia as f32 / 256.;
            for cmd in ops.iter_mut() {
                if cmd["layer"]["id"].as_u64().is_some_and(|n| n < 191) {
                    cmd["layer"]["filter"]["mono"] = json!(mix);
                    cmd["layer"]["filter"]["luma_weights"] = json!(([1.0f32 / 3.0; 3]));
                }
            }
            let color = [255u8, 191, 64, (mix * 255.).round() as u8];
            ops.push(json!({"op":"put","layer":{"id":191,"order":[191,191],"rect":[0,0,800,600],"blend":"multiply","paint":{"kind":"solid","color":color}}}));
        }
        if let Some([top, bottom, mul]) = self.bars {
            let alpha = 255 - (mul * 255 + 8) / 16;
            for (id, y, h) in [(192, 0, top), (193, bottom, 600 - bottom)] {
                if h == 0 {
                    continue;
                }
                ops.push(json!({"op":"put","layer":{"id":id,"order":[id,id],"rect":[0,y,800,h],"paint":{"kind":"solid","color":[0,0,0,alpha]}}}));
            }
        }
        if let Some(percent) = self.percent {
            ops.push(json!({"op":"put","layer":{"id":194,"order":[194,194],"rect":[570-19*percent.to_string().len(),12,70,44],"paint":{"kind":"text","font":"default","size":32,"text":percent.to_string()}}}));
        }
        if self.pulse > 0 && self.pulse % 2 == 0 {
            // Preserve the 20 ms cadence but limit the original white flash.
            ops.push(json!({"op":"put","layer":{"id":195,"order":[499,0],"rect":[0,0,800,600],"paint":{"kind":"solid","color":[255,255,255,12]}}}));
        }
    }
}
impl State {
    pub(super) fn special(&mut self, arg: &str, now: u64) -> Result<VmYield> {
        let e = &mut self.effect;
        match arg.as_bytes().first() {
            Some(b'0') => e.pulse = 14,
            Some(b'1') => {
                let mut shake = Shake {
                    mode: 0,
                    ms: 50,
                    amplitude: 20,
                    offset: [0; 2],
                    fixed: true,
                };
                shake.sample(&mut self.vars);
                self.shake = Some(shake);
                self.deadline = now.saturating_add(50);
                return Ok(VmYield::WaitUntil(self.deadline));
            }
            Some(b'2') => {
                let fields = arg
                    .get(2..)
                    .context("missing special 2 parameters")?
                    .split(',')
                    .map(|n| n.trim().parse::<i32>())
                    .collect::<Result<Vec<_>, _>>()?;
                e.bars = Some(
                    fields
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("expected three band parameters"))?,
                );
                ensure!(e.valid(), "invalid Marble shade bands");
            }
            Some(b'3' | b'4') => e.sepia = 48,
            Some(b'6') => e.percent = Some(self.vars.percent()),
            Some(b'7' | b'8') => {} // Native epilogue in both tables.
            _ => bail!("unsupported Marble special selector {arg:?}"),
        }
        if e.animated() {
            self.deadline = now.saturating_add(20);
            Ok(VmYield::WaitUntil(self.deadline))
        } else {
            Ok(VmYield::BudgetExhausted)
        }
    }
}

// 00429769 selects source direction and origin. The visible area is always
// 800x600. The last offset remains on screen even if a click ends the pan.
#[derive(Serialize, Deserialize)]
pub(super) struct Scroll {
    pub image: Image,
    pub dir: u8,
    pub ms: u32,
    pub pos: i32,
}
impl Scroll {
    fn distance(&self) -> i32 {
        if self.dir % 2 == 0 {
            self.image.size[1] - 600
        } else {
            self.image.size[0] - 800
        }
    }
    pub fn valid(&self) -> bool {
        self.image.valid()
            && self.image.size[0] >= 800
            && self.image.size[1] >= 600
            && self.dir <= 3
            && self.ms > 0
            && (0..=self.distance()).contains(&self.pos)
    }
    pub fn rect(&self) -> [i32; 4] {
        let [w, h] = self.image.size;
        let d = self.distance();
        let p = self.pos;
        match self.dir {
            0 => [0, p - d, w, h],
            1 => [-p, 0, w, h],
            2 => [0, -p, w, h],
            _ => [p - d, 0, w, h],
        }
    }
    pub fn advance(&mut self, now: u64, deadline: &mut u64, skip: bool) -> bool {
        let d = self.distance();
        if self.pos >= d {
            return false;
        }
        if skip {
            self.pos = d;
            *deadline = 0;
        } else if now >= *deadline {
            let steps = (now - *deadline) / u64::from(self.ms);
            self.pos += (steps.saturating_add(1).min((d - self.pos) as u64)) as i32;
            if self.pos < d {
                *deadline = deadline.saturating_add((steps + 1) * u64::from(self.ms));
            }
        }
        true
    }
}
