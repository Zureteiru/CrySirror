// SPDX-License-Identifier: MPL-2.0
//! NECEMEM.SNX is a declaration table, not executable records. In the two
//! Windows layouts the fourth and sixth arrays are initialized constants.
use super::*;
const STRING_BANK: u32 = 1 << 31;
pub(super) struct Memory {
    pub(super) sizes: [u32; 8],
    numbers: Vec<u32>,
    strings: Vec<Vec<u8>>,
}
impl Memory {
    fn parse(mut bytes: &[u8]) -> Result<Self> {
        let word = |buf: &mut &[u8]| -> Result<u32> {
            let v = u32::from_le_bytes(
                buf.first_chunk()
                    .copied()
                    .context("truncated NECEMEM word")?,
            );
            *buf = &buf[4..];
            Ok(v)
        };
        let mut sizes = [0; 8];
        for n in &mut sizes {
            *n = word(&mut bytes)?;
        }
        ensure!(
            sizes[..7].iter().all(|n| *n <= 65536) && sizes[4] == 0,
            "unsupported NECEMEM layout"
        );
        let mut numbers = Vec::new();
        for _ in 0..sizes[3] {
            numbers.push(word(&mut bytes)?);
        }
        let mut strings = Vec::new();
        for _ in 0..sizes[5] {
            let n = word(&mut bytes)? as usize;
            ensure!(
                (1..=16384).contains(&n) && n <= bytes.len() && bytes[n - 1] == 0,
                "invalid NECEMEM string"
            );
            strings.push(bytes[..n - 1].to_vec());
            bytes = &bytes[n..];
        }
        ensure!(bytes.is_empty(), "unknown NECEMEM trailing data");
        Ok(Self {
            sizes,
            numbers,
            strings,
        })
    }
    pub(super) fn check(&self, a: cpu::Address) -> Result<()> {
        a.check()?;
        ensure!(
            a.index < self.sizes[(a.bank - 3) as usize],
            "SNX address outside NECEMEM: {a:?}"
        );
        Ok(())
    }
    pub(super) fn constant(&self, a: cpu::Address) -> Result<Option<Operand>> {
        self.check(a)?;
        Ok(match a.bank {
            6 => Some(Operand::Object(self.numbers[a.index as usize])),
            8 => Some(Operand::Str(STRING_BANK | a.index)),
            _ => None,
        })
    }
    pub(super) fn string(&self, i: u32) -> Result<&[u8]> {
        Ok(self
            .strings
            .get((i & !STRING_BANK) as usize)
            .context("invalid NECEMEM string index")?)
    }
}
impl Script {
    pub(super) fn bind_memory(&mut self, bytes: &[u8]) -> Result<()> {
        let memory = Memory::parse(bytes)?;
        self.fingerprint = *blake3::Hasher::new()
            .update(&self.fingerprint)
            .update(bytes)
            .finalize()
            .as_bytes();
        self.memory = Some(memory);
        Ok(())
    }
}
