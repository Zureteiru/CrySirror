// SPDX-License-Identifier: MPL-2.0
//! IDES HH installation volumes. The entries are raw or headerless LH5.
//! This reader never writes a DOS file name to the host file system.
use super::fdi::{FdiError, normalize_fat_path};
use delharc::{
    CompressionMethod,
    decode::{Decoder, DecoderAny},
};

pub struct Entries<'a>(&'a [u8]);

impl<'a> Entries<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, FdiError> {
        Ok(Self(
            bytes
                .strip_prefix(b"HH archive file\0")
                .ok_or_else(|| FdiError("missing HH header".into()))?,
        ))
    }
    pub fn next_file(&mut self, budget: &mut usize) -> Result<Option<(String, Vec<u8>)>, FdiError> {
        let bad = || FdiError("invalid HH volume entry".into());
        if self.0 == [0] {
            return Ok(None);
        }
        let len = usize::from(*self.0.first().ok_or_else(bad)?);
        let h = self
            .0
            .get(..len)
            .filter(|h| h.len() >= 16 && h[13] as usize + 14 == len && h[len - 1] == 0)
            .ok_or_else(bad)?;
        let size = u32::from_le_bytes(h[1..5].try_into().unwrap()) as usize;
        let raw = u32::from_le_bytes(h[5..9].try_into().unwrap()) as usize;
        let path = encoding_rs::SHIFT_JIS
            .decode_without_bom_handling_and_without_replacement(&h[14..len - 1])
            .ok_or_else(bad)?;
        if path.starts_with(['/', '\\'])
            || path.contains([':', '\0'])
            || path
                .split(['/', '\\'])
                .any(|p| matches!(p, "" | "." | ".."))
        {
            return Err(bad());
        }
        *budget = budget
            .checked_sub(raw)
            .ok_or_else(|| FdiError("HH expansion budget exceeded".into()))?;
        let bytes = self.0[len..].get(..size).ok_or_else(bad)?;
        let decoded = if size == raw {
            bytes.to_vec()
        } else {
            let mut dest = vec![0; raw];
            DecoderAny::new_from_compression(CompressionMethod::Lh5, bytes)
                .fill_buffer(&mut dest)
                .map_err(|_| FdiError(format!("corrupt LH5 entry {path}")))?;
            dest
        };
        self.0 = &self.0[len + size..];
        Ok(Some((normalize_fat_path(&path), decoded)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_stored_and_lh5() {
        let mut b = b"HH archive file\0".to_vec();
        // A single LH5 block with one literal A and constant trees.
        for bytes in [&b"ok"[..], &[0, 1, 0, 0, 4, 16, 0]] {
            b.push(16);
            b.extend((bytes.len() as u32).to_le_bytes());
            b.extend((if bytes.len() == 2 { 2u32 } else { 1u32 }).to_le_bytes());
            b.extend(b"\0\0\0\0\x02X\0");
            b.extend(bytes);
        }
        b.push(0);
        let mut e = Entries::open(&b).unwrap();
        let mut budget = 3;
        assert_eq!(e.next_file(&mut budget).unwrap().unwrap().1, b"ok");
        assert_eq!(e.next_file(&mut budget).unwrap().unwrap().1, b"A");
        assert!(e.next_file(&mut budget).unwrap().is_none());
        assert!(Entries::open(&b).unwrap().next_file(&mut budget).is_err());
    }
}
