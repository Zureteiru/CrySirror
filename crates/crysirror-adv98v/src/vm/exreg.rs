// SPDX-License-Identifier: MPL-2.0
//! EXREGCOM and APUFE extension data. The DOS string pointers are offsets
//! from the start of the 2 KiB file, not offsets into the string pool.
use super::{Adv98vAssets, Adv98vSaves, Vm};

const TABLE: usize = 0x300;
const POOL: usize = 0x380;
const SLOTS: usize = (POOL - TABLE) / 2;
pub(super) struct Extended(pub [u8; 2048]);
impl Default for Extended {
    fn default() -> Self {
        let mut result = Self([0; 2048]);
        for i in 0..SLOTS {
            result.set_offset(i, POOL + i);
        }
        result
    }
}
fn index(s: &str, limit: usize) -> Result<usize, String> {
    s.parse::<usize>()
        .ok()
        .filter(|&n| n < limit)
        .ok_or_else(|| format!("invalid EXREG index {s}"))
}
impl Extended {
    fn set_offset(&mut self, i: usize, pos: usize) {
        self.0[TABLE + i * 2..TABLE + i * 2 + 2].copy_from_slice(&(pos as u16).to_le_bytes());
    }
    pub(super) fn string(&self, i: usize) -> Result<&[u8], String> {
        let ptr = TABLE + i * 2;
        let start = usize::from(u16::from_le_bytes([self.0[ptr], self.0[ptr + 1]]));
        if !(POOL..2048).contains(&start) {
            return Err("invalid EXREG string offset".into());
        }
        let bytes = &self.0[start..];
        Ok(&bytes[..bytes
            .iter()
            .position(|&b| b == 0)
            .ok_or("unterminated EXREG string")?])
    }
    pub(super) fn put(&mut self, i: usize, data: &[u8]) -> Result<(), String> {
        let mut next = Self(self.0);
        next.0[POOL..].fill(0);
        let mut start = POOL;
        for n in 0..SLOTS {
            let value = if n == i { data } else { self.string(n)? };
            let end = start + value.len();
            if end >= 2048 {
                return Err("EXREG string pool full".into());
            }
            next.set_offset(n, start);
            next.0[start..end].copy_from_slice(value);
            start = end + 1;
        }
        *self = next;
        Ok(())
    }
}
fn reg_index(s: &str) -> Result<usize, String> {
    if let [c @ b'A'..=b'Z'] = s.as_bytes() {
        Ok((c - b'A') as usize)
    } else {
        Err("expected EXREG register".into())
    }
}
impl Vm {
    fn ex_value(&self, s: &str) -> Result<u16, String> {
        let s = s.trim();
        if let Some(shadow) = s.strip_suffix('\'') {
            if let Some(i) = shadow.strip_prefix('#') {
                let n = index(i, 1024)?;
                return Ok(((self.ext.0[n / 8] >> (n % 8)) & 1).into());
            }
            return Ok(self.ext.0[128 + reg_index(shadow)?].into());
        }
        if let Some(i) = s.strip_prefix('$') {
            return Ok(self.ext.0[128 + index(i, 256)?].into());
        }
        if let Some(i) = s.strip_prefix('#') {
            return Ok(Self::flag(&self.flags, index(i, 1024)? + 1) as u16);
        }
        match s {
            "MESX" => Ok(self.cursor_col),
            "MESY" => Ok(self.cursor_y),
            _ if s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase() => {
                Ok(self.get_reg((s.as_bytes()[0] - b'A') as usize).into())
            }
            _ => s
                .parse()
                .map_err(|_| format!("unsupported EXREG operand {s}")),
        }
    }
    pub(super) fn exreg(
        &mut self,
        command: &str,
        assets: &dyn Adv98vAssets,
        saves: &mut dyn Adv98vSaves,
    ) -> Result<(), String> {
        // Primed names address the saved bank. A colon separates
        // operations in the same call. Literal string data may contain colons.
        if command.contains(':') && !command.contains("='") {
            for statement in command.split(':') {
                if !statement.is_empty() {
                    self.exreg(statement, assets, saves)?;
                }
            }
            return Ok(());
        }
        let cmd = command.trim().to_ascii_uppercase();
        match cmd.as_str() {
            "" | "INIT" => {
                self.ext = Extended::default();
                return Ok(());
            }
            "LOAD 'SYSINI.EXR'" => {
                if let Some(raw) = saves
                    .read_sysini()
                    .or_else(|| assets.read_asset("SYSINI.EXR", None))
                {
                    let next = Extended(raw.try_into().map_err(|_| "invalid SYSINI.EXR size")?);
                    for n in 0..SLOTS {
                        next.string(n)?;
                    }
                    self.ext = next;
                }
                return Ok(());
            }
            "SAVE 'SYSINI.EXR'" => return saves.write_sysini(&self.ext.0),
            _ => {}
        }
        if let Some(arg) = cmd.strip_prefix("DISP ") {
            let arg = arg.trim();
            let arg = arg
                .strip_prefix('%')
                .and_then(|s| s.split_once('('))
                .and_then(|(_, v)| v.strip_suffix(')'))
                .unwrap_or(arg);
            if let Some(i) = arg.strip_prefix('@') {
                let text = encoding_rs::SHIFT_JIS
                    .decode(self.ext.string(index(i, SLOTS)?)?)
                    .0
                    .into_owned();
                self.emit_str(&text)
            } else {
                self.emit_str(&self.ex_value(arg)?.to_string())
            }
            return Ok(());
        }
        let (left, right) = cmd.split_once('=').ok_or("unsupported EXREG command")?;
        if let Some(i) = left.strip_prefix('@') {
            if let Some(text) = command
                .trim()
                .split_once('=')
                .and_then(|(_, v)| v.strip_prefix('\''))
                .and_then(|s| s.strip_suffix('\''))
            {
                let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(text);
                if bad {
                    return Err("EXREG string outside CP932".into());
                }
                return self.ext.put(index(i, SLOTS)?, &bytes);
            }
            let j = right.strip_prefix('@').ok_or("expected EXREG string")?;
            let data = self.ext.string(index(j, SLOTS)?)?.to_vec();
            return self.ext.put(index(i, SLOTS)?, &data);
        }
        let value = if let Some((a, b)) = right.split_once("==") {
            u16::from(self.ex_value(a)? == self.ex_value(b)?)
        } else if let Some((a, b)) = right.split_once('+') {
            self.ex_value(a)?.saturating_add(self.ex_value(b)?)
        } else {
            self.ex_value(right)?
        };
        if let Some(shadow) = left.strip_suffix('\'') {
            if let Some(i) = shadow.strip_prefix('#') {
                let n = index(i, 1024)?;
                let mask = 1 << (n % 8);
                let byte = &mut self.ext.0[n / 8];
                if value != 0 {
                    *byte |= mask
                } else {
                    *byte &= !mask
                }
            } else {
                self.ext.0[128 + reg_index(shadow)?] = value.min(255) as u8
            }
        } else if let Some(i) = left.strip_prefix('$') {
            self.ext.0[128 + index(i, 256)?] = value.min(255) as u8
        } else if let Some(i) = left.strip_prefix('#') {
            self.set_flag(index(i, 1024)? + 1, value != 0)
        } else if let [c @ b'A'..=b'Z'] = left.as_bytes() {
            self.set_reg((c - b'A') as usize, value.min(255) as u8)
        } else {
            return Err("unsupported EXREG target".into());
        }
        Ok(())
    }
}
