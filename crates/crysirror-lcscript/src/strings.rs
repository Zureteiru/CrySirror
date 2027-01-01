// SPDX-License-Identifier: MPL-2.0
//! Bank 5 contains mutable strings. Assignment copies the original bytes so
//! retiring a program cannot invalidate text held by its caller or callee.
//! Values are immutable once loaded on the operand stack. A store collects
//! old values only when no variable or still-live operand refers to them.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const BASE: u32 = 1 << 30;
const LIMIT: u32 = BASE + 4096;
const BYTE_LIMIT: usize = 256 << 10;
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct Strings {
    slots: BTreeMap<u32, u32>,
    values: BTreeMap<u32, Vec<u8>>,
}
fn check_output(script: &Script, out: cpu::Address) -> Result<()> {
    out.check()?;
    if let Some(memory) = &script.memory {
        memory.check(out)?;
    }
    Ok(())
}

impl Strings {
    pub(super) fn validate(&self, memory: Option<&memory::Memory>) -> Result<()> {
        ensure!(
            self.slots.len() <= 2048 && self.values.len() <= 4096,
            "SNX string slot capacity"
        );
        for (&index, &id) in &self.slots {
            let addr = cpu::Address { bank: 5, index };
            addr.check()?;
            if let Some(mem) = memory {
                mem.check(addr)?;
            }
            ensure!(self.values.contains_key(&id), "dangling saved SNX string");
        }
        let mut size = 0;
        for (&id, v) in &self.values {
            ensure!(
                (BASE..LIMIT).contains(&id) && v.len() < 16384 && !v.contains(&0),
                "invalid saved SNX string"
            );
            size += v.len();
        }
        ensure!(size <= BYTE_LIMIT, "saved SNX string bank too large");
        Ok(())
    }
    pub(super) fn get(&self, index: u32) -> Result<Operand> {
        Ok(Operand::Str(
            *self.slots.get(&index).context("uninitialized SNX string")?,
        ))
    }
    pub(super) fn store(
        &mut self,
        index: u32,
        script: &Script,
        source: u32,
        keep: &[Operand],
    ) -> Result<()> {
        let data = self.view(script).raw_string(source)?.to_vec();
        self.write(index, data, keep)
    }
    fn write(&mut self, index: u32, data: Vec<u8>, keep: &[Operand]) -> Result<()> {
        ensure!(
            self.slots.len() < 2048 || self.slots.contains_key(&index),
            "SNX string slot capacity"
        );
        ensure!(
            data.len() < 16384 && !data.contains(&0),
            "invalid SNX string assignment"
        );
        let mut retained: BTreeSet<_> = self
            .slots
            .iter()
            .filter_map(|(&slot, &id)| (slot != index).then_some(id))
            .collect();
        for &op in keep {
            if let Operand::Str(id @ BASE..LIMIT) = op {
                retained.insert(id);
            }
        }
        let id = (BASE..LIMIT)
            .find(|i| !retained.contains(i))
            .context("SNX string pool full")?;
        let used: usize = retained.iter().map(|i| self.values[i].len()).sum();
        ensure!(used + data.len() <= BYTE_LIMIT, "SNX string bank too large");
        self.values.retain(|i, _| retained.contains(i));
        self.values.insert(id, data);
        self.slots.insert(index, id);
        Ok(())
    }
    // CHCHANGE compares a name against a sentinel through SYS 105, then
    // builds a mask filename with SYS 116. RCSL also concatenates in place.
    pub(super) fn call(
        &mut self,
        op: u32,
        script: &Script,
        regs: &mut cpu::Registers,
        args: &[Operand],
    ) -> Result<()> {
        use Operand::{Bool, Int, Ref, Str};
        let view = self.view(script);
        let dest = match (op, args) {
            (123, [_, Ref(out), ..]) | (105 | 115 | 116, [.., Ref(out)]) => *out,
            _ => bail!("invalid SNX string SYS {op} operands"),
        };
        check_output(script, dest)?;
        match (op, dest.bank, args) {
            // The two status builders use a decimal field padded on the
            // left. This operation places its destination before the flags.
            (123, 5, [value, _, Bool(false), width, Str(fill)]) => {
                let width = width.int()? as usize;
                ensure!(width < 16384, "invalid SNX number width");
                let digits = (value.int()? as i32).to_string();
                let [pad] = view.raw_string(*fill)? else {
                    bail!("invalid SNX number padding")
                };
                ensure!(
                    pad.is_ascii_graphic() || *pad == b' ',
                    "unsupported SNX number padding"
                );
                let mut data = vec![*pad; width.saturating_sub(digits.len())];
                data.extend(digits.bytes());
                self.write(dest.index, data, &[])
            }
            (105, 4, [Str(left), Str(right), _]) => regs.store(
                dest,
                Bool(view.raw_string(*left)? == view.raw_string(*right)?),
            ),
            // CHCHANGE compares the four-character actor prefix with the
            // previous image before changing poses. Only the 1-based prefix
            // form appears in the known scripts.
            (115, 5, [Bool(true), Int(1), count, Str(source), _]) => {
                let data = view.raw_string(*source)?;
                let count = count.int()? as usize;
                ensure!(count < 16384, "invalid SNX prefix length");
                encoding_rs::SHIFT_JIS
                    .decode_without_bom_handling_and_without_replacement(data)
                    .context("invalid SNX prefix encoding")?;
                let mut end = 0;
                for _ in 0..count {
                    let Some(byte) = data.get(end) else { break };
                    end += if matches!(*byte,0x81..=0x9f|0xe0..=0xfc) {
                        2
                    } else {
                        1
                    };
                }
                self.write(
                    dest.index,
                    data.get(..end)
                        .context("SNX partial prefix character")?
                        .to_vec(),
                    &[],
                )
            }
            (116, 5, [Str(left), Str(right), _]) => {
                let left = view.raw_string(*left)?;
                let right = view.raw_string(*right)?;
                ensure!(
                    left.len() + right.len() < 16384,
                    "SNX concatenation too long"
                );
                self.write(dest.index, [left, right].concat(), &[])
            }
            _ => bail!("invalid SNX string SYS {op} operands"),
        }
    }
    pub(super) fn view<'a>(&'a self, script: &'a Script) -> View<'a> {
        View {
            strings: self,
            script,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    strings: &'a Strings,
    script: &'a Script,
}
impl<'a> View<'a> {
    pub(super) fn raw_string(self, i: u32) -> Result<&'a [u8]> {
        if (BASE..LIMIT).contains(&i) {
            return self
                .strings
                .values
                .get(&i)
                .map(Vec::as_slice)
                .context("invalid SNX string handle");
        }
        self.script.raw_string(i)
    }
    pub(super) fn voiced_pair(self, a: u32, b: u32) -> Result<Option<(u32, u32)>> {
        let left = self.raw_string(a)?;
        let right = self.raw_string(b)?;
        let is_sound = |s: &[u8]| {
            s.is_ascii()
                && s.len() >= 5
                && [b".wav", b".ogg"]
                    .iter()
                    .any(|ext| s[s.len() - 4..].eq_ignore_ascii_case(*ext))
        };
        Ok(if left.contains(&1) && is_sound(right) {
            Some((a, b))
        } else if right.contains(&1) && is_sound(left) {
            Some((b, a))
        } else {
            None
        })
    }
    pub(super) fn text(self, offset: u32) -> Result<String> {
        let bytes = self.raw_string(offset)?;
        let bytes = bytes.strip_suffix(&[2, 3]).unwrap_or(bytes);
        ensure!(
            bytes.iter().all(|&b| b >= 0x20 || b == 1),
            "unsupported SNX text control"
        );
        let content = encoding_rs::SHIFT_JIS
            .decode_without_bom_handling_and_without_replacement(bytes)
            .context("invalid SNX Shift-JIS text")?;
        Ok(content.replace('\x01', "\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Host, program};
    use Operand::{Bool, Int, Ref, Str};

    #[test]
    fn prefix_and_decimal_width_calls_preserve_bytes_and_pop_results() -> Result<()> {
        let mut p = program(
            &[
                [17, 1, 1],
                [17, 0, 1],
                [17, 0, 4],
                [17, 2, 0],
                [16, 5, 4],
                [13, 115, 0],
                [12, 0, 0],
                [17, 0, (-34i32) as u32],
                [16, 6, 4],
                [17, 1, 0],
                [17, 0, 7],
                [17, 2, 12],
                [13, 123, 0],
                [12, 0, 0],
                [0, 0, 0],
            ],
            &[b"AB\x82\xa0X31\0", b" \0"],
        )?;
        p.step(&mut Host::default(), InputFrame::default(), 14)?;
        let view = p.state.strings.view(p.script.as_ref().unwrap());
        for (i, expected) in [(5, b"AB\x82\xa0X".as_slice()), (6, b"    -34".as_slice())] {
            let Str(offset) = p.state.strings.get(i)? else {
                unreachable!()
            };
            assert_eq!(view.raw_string(offset)?, expected);
        }
        assert!(p.state.stack.is_empty());
        Ok(())
    }
    #[test]
    fn number_width_never_truncates_or_overwrites_on_failure() -> Result<()> {
        let p = program(&[[0, 0, 0]], &[b" \0"])?;
        let script = p.script.as_ref().unwrap();
        let mut bank = Strings::default();
        let mut regs = cpu::Registers::default();
        let dest = Ref(cpu::Address { bank: 5, index: 2 });
        let mut args = [Int(12345), dest, Bool(false), Int(3), Str(0)];
        bank.call(123, script, &mut regs, &args)?;
        args[3] = Int(u32::MAX);
        assert!(bank.call(123, script, &mut regs, &args).is_err());
        let Str(offset) = bank.get(2)? else {
            unreachable!()
        };
        assert_eq!(bank.view(script).raw_string(offset)?, b"12345");
        Ok(())
    }
}
