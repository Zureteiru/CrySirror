// SPDX-License-Identifier: MPL-2.0
//! ISF load (Windows, 0042D250) and fetch (0042D580). Offsets in the label
//! table address bytes in the code body, not the start of the ISF member.
use anyhow::{Context, Result, ensure};

pub(crate) const MAX_SCRIPT: usize = 8 << 20;

#[derive(Debug)]
pub(crate) struct Script {
    pub modern: bool,
    labels: Vec<u32>,
    code: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(crate) struct Op<'a> {
    pub pc: u32,
    pub code: u8,
    pub args: &'a [u8],
    pub next: u32,
}

impl Script {
    // Parse only the normalized bytes returned by the shared member reader.
    pub fn parse(mut bytes: Vec<u8>) -> Result<Self> {
        ensure!(bytes.len() <= MAX_SCRIPT, "ISF member too large");
        let modern = bytes.starts_with(b"YUKI");
        let prefix = if modern { 4 } else { 0 };
        let b = &bytes[prefix..];
        ensure!(b.len() >= 8, "short ISF header");
        let head = u32::from_le_bytes(b[..4].try_into()?) as usize;
        ensure!(
            (8..b.len()).contains(&head) && head % 4 == 0 && (head - 8) / 4 <= 65536,
            "invalid ISF label index"
        );
        ensure!(
            b[4..8] == [0x95, 0x97, 0, 0],
            "unsupported ISF record layout {:02x?}",
            &b[4..8]
        );
        let labels: Vec<_> = b[8..head]
            .chunks_exact(4)
            .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
            .collect();
        bytes.drain(..prefix + head);
        let mut script = Self {
            modern,
            labels,
            code: bytes,
        };
        let mut targets = script.labels.clone();
        targets.sort_unstable();
        targets.dedup();
        let mut targets = targets.into_iter().peekable();
        let mut pos = 0;
        while pos < script.code.len() {
            if modern && script.code.len() - pos <= 15 && script.code[pos..].iter().all(|&x| x == 0)
            {
                script.code.truncate(pos);
                break;
            }
            if targets.peek() == Some(&(pos as u32)) {
                targets.next();
            }
            pos = script.fetch(pos as u32)?.next as usize;
        }
        ensure!(
            !script.code.is_empty() && targets.next().is_none(),
            "ISF target outside instruction boundaries"
        );
        Ok(script)
    }
    pub fn label(&self, id: u16) -> Result<u32> {
        self.labels
            .get(id as usize)
            .copied()
            .with_context(|| format!("ISF label {id} does not exist"))
    }
    pub fn fetch(&self, pc: u32) -> Result<Op<'_>> {
        let p = pc as usize;
        let b = self.code.get(p..).context("ISF PC out of range")?;
        let n = usize::from(*b.get(1).context("missing ISF record length")?);
        let (size, h) = if n & 128 != 0 {
            (
                ((n & 127) << 8) | usize::from(*b.get(2).context("short ISF length")?),
                3,
            )
        } else {
            (n, 2)
        };
        let args = b
            .get(h..size)
            .with_context(|| format!("invalid ISF length {size} at {pc:#x}"))?;
        Ok(Op {
            pc,
            code: b[0],
            args,
            next: (p + size) as u32,
        })
    }
}

pub(crate) struct Args<'a>(pub &'a [u8]);
impl<'a> Args<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self
            .0
            .split_at_checked(n)
            .context("truncated ISF operand")?;
        self.0 = b;
        Ok(a)
    }
    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn dword(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn name(&mut self) -> Result<String> {
        let n = self
            .0
            .iter()
            .position(|v| matches!(v, 0 | 0xd | 0x20))
            .unwrap_or(self.0.len());
        let name = sjis(self.take(n)?)?;
        if !self.0.is_empty() {
            self.byte()?;
        }
        ensure!(
            !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != "..",
            "invalid ISF resource stem"
        );
        Ok(name)
    }
}
pub(crate) fn sjis(b: &[u8]) -> Result<String> {
    let (s, bad) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(b);
    ensure!(!bad, "malformed ISF CP932 string");
    Ok(s.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(label: u32) -> Vec<u8> {
        let mut b = vec![12, 0, 0, 0, 0x95, 0x97, 0, 0];
        b.extend(label.to_le_bytes());
        b.extend([0x2bu8, 0x80, 128]);
        b.resize(140, 0);
        b.extend([0, 2]);
        b
    }
    #[test]
    fn extended_length_and_profile_prefix() {
        let b = fixture(128);
        for raw in [b.clone(), [&b"YUKI"[..], &b, &[0; 14]].concat()] {
            let script = Script::parse(raw).unwrap();
            assert_eq!(script.fetch(0).unwrap().args.len(), 125);
            assert_eq!(script.fetch(script.label(0).unwrap()).unwrap().code, 0);
        }
    }
    #[test]
    fn reject_interior_labels_and_overruns() {
        assert!(Script::parse(fixture(127)).is_err());
        let mut b = fixture(128);
        b.pop();
        assert!(Script::parse(b).is_err());
        assert!(Script::parse(vec![0; 3]).is_err());
    }
}
