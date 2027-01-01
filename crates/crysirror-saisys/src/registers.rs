// SPDX-License-Identifier: MPL-2.0
//! TScenario scalar operations. Signed 32-bit values, explicitly wrapping.
//! 0x42C81C returns a Boolean to the dispatcher but writes the full flags
//! to the map. 0x42C8D4 (range) returns the full comparison mask instead.
use super::*;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Registers {
    values: BTreeMap<String, i32>,
    seed: u64,
    flags: u8,
    status: u8,
}
impl Registers {
    pub(super) fn valid(&self) -> bool {
        self.values.len() <= 4096 && self.values.keys().all(|s| s.len() <= 128)
    }
    pub(super) fn get(&self, s: &str) -> Result<i32> {
        match s {
            "on" | "true" => Ok(1),
            "off" | "false" => Ok(0),
            _ => s
                .parse()
                .ok()
                .or_else(|| self.values.get(s).copied())
                .with_context(|| format!("unknown value {s}")),
        }
    }
    pub(super) fn compare(&mut self, x: i32, y: i32) {
        self.flags = if x < y {
            4
        } else if x > y {
            2
        } else if x == 0 {
            0x19
        } else {
            0x11
        };
        self.status = u8::from(x == y);
    }
    pub(super) fn branch(&self, id: u8) -> bool {
        let set = |mask| self.status & mask != 0;
        match id {
            75 | 84 => true,
            76 => set(1),
            77 => !set(1),
            78 => set(4),
            79 => set(2),
            80 => set(5),
            81 => set(3),
            82 => !set(16),
            83 => set(16),
            _ => false,
        }
    }
    pub(super) fn op(&mut self, id: u8, a: &[&str]) -> Result<()> {
        let at = |n| a.get(n).copied().context("missing operand");
        let val = |n| self.get(at(n)?);
        let dst = at(0)?;
        ensure!(
            !dst.is_empty() && dst.len() <= 128 && a.len() <= 3,
            "invalid operands"
        );
        let result = match id {
            54 => val(1)?,
            55 => val(0)?.wrapping_add(val(1)?).min(val(2)?),
            57 => val(0)?.wrapping_sub(val(1)?).max(val(2)?),
            59 => val(0)?.wrapping_add(1),
            60 => val(0)?.wrapping_sub(1),
            61 => val(0)?.min(val(1)?),
            62 => val(0)?.max(val(1)?),
            63 => {
                self.compare(val(0)?, val(1)?);
                return Ok(());
            }
            64 => {
                let (x, l, r) = (val(0)?, val(1)?, val(2)?);
                self.flags = if x < l.min(r) {
                    4
                } else if x > l.max(r) {
                    2
                } else {
                    0x11
                };
                self.status = self.flags;
                return Ok(());
            }
            56 | 58 | 65..=67 | 69 => {
                let (x, y) = if a.len() == 3 {
                    (val(1)?, val(2)?)
                } else {
                    (val(0)?, val(1)?)
                };
                match id {
                    56 => x.wrapping_add(y),
                    58 => x.wrapping_sub(y),
                    65 => x.wrapping_mul(y),
                    67 => x.wrapping_mul(y) / 100,
                    _ if y == 0 => val(0)?,
                    66 => x.checked_div(y).context("signed division overflow")?,
                    _ => x.checked_rem(y).context("signed remainder overflow")?,
                }
            }
            68 => {
                let limit = val(1)?;
                if limit == 0 {
                    0
                } else {
                    self.seed = self.seed.wrapping_mul(0x015a_0000_4e35).wrapping_add(1);
                    let n = ((self.seed >> 32) as u32 & 0x7fff_ffff) % limit.unsigned_abs();
                    (n as i32) * limit.signum()
                }
            }
            70 => val(0)?.wrapping_abs(),
            71 => val(0)?.wrapping_abs().wrapping_neg(),
            72 => val(0)?.wrapping_neg(),
            73 => val(0)? | 1i32.wrapping_shl(val(1)? as u32),
            _ => bail!("unknown arithmetic selector {id}"),
        };
        self.store(dst, result)?;
        self.compare(result, result);
        Ok(())
    }
    pub(super) fn store(&mut self, dst: &str, result: i32) -> Result<()> {
        ensure!(!dst.is_empty() && dst.len() <= 128, "invalid register");
        ensure!(
            self.values.len() < 4096 || self.values.contains_key(dst),
            "SaiSys register count limit"
        );
        self.values.insert(dst.into(), result);
        Ok(())
    }
}

#[test]
fn signed_alu_and_condition_masks() {
    let mut r = Registers::default();
    r.op(54, &["x", "23"]).unwrap();
    for (id, tail, expect) in [
        (55, &["21", "42"][..], 42),
        (56, &["-10"], 32),
        (57, &["30", "3"], 3),
        (58, &["9", "7"], 2),
        (59, &[], 3),
        (60, &[], 2),
        (61, &["-6"], -6),
        (62, &["8"], 8),
        (65, &["-2"], -16),
        (66, &["5"], -3),
        (67, &["250"], -7),
        (69, &["4"], -3),
        (70, &[], 3),
        (71, &[], -3),
        (72, &[], 3),
        (73, &["35"], 11),
        (66, &["0"], 11),
    ] {
        let mut args = vec!["x"];
        args.extend_from_slice(tail);
        r.op(id, &args).unwrap();
        assert_eq!(r.get("x").unwrap(), expect, "id {id}");
        assert!(r.branch(76));
    }
    r.op(63, &["2", "3"]).unwrap();
    assert_eq!(r.flags, 4);
    assert!(r.branch(77) && !r.branch(78));
    r.op(64, &["2", "8", "3"]).unwrap();
    assert!(r.branch(78) && r.branch(80) && !r.branch(81));
    r.op(64, &["4", "8", "3"]).unwrap();
    assert!(r.branch(83) && !r.branch(82));
    r.op(64, &["9", "8", "3"]).unwrap();
    assert!(r.branch(79) && r.branch(81) && r.branch(82));
    r.op(68, &["x", "-6"]).unwrap();
    assert!((-5..=0).contains(&r.get("x").unwrap()));
    assert!(r.op(54, &["x"]).is_err());
}
