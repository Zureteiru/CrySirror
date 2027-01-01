//! WAVE files whose `data` chunk is an Ogg Vorbis stream (the Vorbis ACM
//! codec tags 0x674F..0x6771, e.g. codeX RScript music, effects and voices).
//! The Ogg pages are decoded by the shared Vorbis path; no ACM driver runs.

use std::io::{Read, Seek, SeekFrom};
use symphonia::core::io::MediaSource;

/// Vorbis ACM format tags (modes 1, 2, 3, 1+, 2+, 3+).
const VORBIS_ACM: [u16; 6] = [0x674F, 0x6750, 0x6751, 0x676F, 0x6770, 0x6771];

/// Byte range of the embedded Ogg stream, from a header prefix that reaches
/// the start of the `data` chunk.
pub(crate) fn ogg_range(prefix: &[u8], file_len: u64) -> Option<(u64, u64)> {
    if prefix.len() < 12 || &prefix[..4] != b"RIFF" || &prefix[8..12] != b"WAVE" {
        return None;
    }
    let mut at = 12usize;
    let mut vorbis = false;
    while at + 8 <= prefix.len() {
        let id = &prefix[at..at + 4];
        let size = u32::from_le_bytes(prefix[at + 4..at + 8].try_into().ok()?) as u64;
        let body = at + 8;
        if id == b"fmt " {
            let tag = u16::from_le_bytes(prefix.get(body..body + 2)?.try_into().ok()?);
            vorbis = VORBIS_ACM.contains(&tag);
            if !vorbis {
                return None;
            }
        } else if id == b"data" {
            if !vorbis || prefix.get(body..body + 4)? != b"OggS" {
                return None;
            }
            let start = body as u64;
            let len = size.min(file_len.saturating_sub(start));
            return (len > 0).then_some((start, len));
        }
        at = body.checked_add(usize::try_from(size).ok()?)?.checked_add((size & 1) as usize)?;
    }
    None
}

/// Length of a filler page: the page header and one segment of zero bytes.
const FILLER: usize = 28;
const MARK: &[u8] = b"OggS";

/// The codec keeps a constant byte rate with empty pages of the stream
/// 0xFFFFFFFF between the pages of the music. An Ogg reader takes the first
/// one as the start of a new stream, so the music ends after a moment.
fn is_filler(page: &[u8]) -> bool {
    page.len() >= FILLER
        && &page[..4] == MARK
        && page[6..14] == [0; 8]
        && page[14..18] == [0xFF; 4]
        && page[26..28] == [1, 0]
}

/// The Ogg payload without the marks of its filler pages. Readers search for
/// the next mark, so they step over the rest of such a page, and all offsets
/// stay as they are in the file.
pub(crate) struct Payload<S> {
    inner: S,
    at: u64,
    /// Clean bytes of the file from `from` on.
    clean: Vec<u8>,
    from: u64,
}

impl<S: Read + Seek> Payload<S> {
    const BLOCK: usize = 16 * 1024;

    pub(crate) fn new(inner: S) -> Self {
        Self { inner, at: 0, clean: Vec::new(), from: 0 }
    }

    /// Loads a block that starts at the read position. It is read with the
    /// bytes around it, because a page can begin before it or end after it.
    fn load(&mut self) -> std::io::Result<()> {
        let before = self.at.min(MARK.len() as u64 - 1) as usize;
        self.inner.seek(SeekFrom::Start(self.at - before as u64))?;
        let want = before + Self::BLOCK + FILLER - 1;
        let mut raw = Vec::with_capacity(want);
        (&mut self.inner).take(want as u64).read_to_end(&mut raw)?;
        for i in 0..raw.len() {
            if raw[i] == MARK[0] && is_filler(&raw[i..]) {
                raw[i..i + MARK.len()].fill(0);
            }
        }
        raw.truncate(before + Self::BLOCK);
        raw.drain(..before.min(raw.len()));
        self.clean = raw;
        self.from = self.at;
        Ok(())
    }
}

impl<S: Read + Seek> Read for Payload<S> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if !(self.from..self.from + self.clean.len() as u64).contains(&self.at) {
            self.load()?;
        }
        let rest = &self.clean[(self.at - self.from) as usize..];
        let n = rest.len().min(out.len());
        out[..n].copy_from_slice(&rest[..n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl<S: Read + Seek> Seek for Payload<S> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.at = match to {
            SeekFrom::Current(by) => self
                .at
                .checked_add_signed(by)
                .ok_or(std::io::ErrorKind::InvalidInput)?,
            to => self.inner.seek(to)?,
        };
        Ok(self.at)
    }
}

impl<S: MediaSource> MediaSource for Payload<S> {
    fn is_seekable(&self) -> bool {
        self.inner.is_seekable()
    }
    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(serial: u32, body: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0\0\0\0\0\0\0\0\0\0".to_vec();
        page.extend(serial.to_le_bytes());
        page.extend([7; 8]);
        page.extend([1, body.len() as u8]);
        page.extend(body);
        page
    }

    #[test]
    fn filler_pages_lose_their_mark_at_every_read_position() {
        // Enough pages for three blocks, with fillers across both borders.
        let (mut file, mut want) = (Vec::new(), Vec::new());
        for i in 0..1200u32 {
            let music = page(3, &[i as u8; 5]);
            let empty = page(u32::MAX, &[]);
            file.extend([&music[..], &empty].concat());
            want.extend([&music[..], &[0; 4], &empty[4..]].concat());
        }
        // Not a filler: the page has a body.
        let last = page(u32::MAX, b"music");
        file.extend(&last);
        want.extend(&last);
        assert!(file.len() > 3 * Payload::<std::io::Cursor<Vec<u8>>>::BLOCK);
        let mut source = Payload::new(std::io::Cursor::new(file));
        let mut all = Vec::new();
        source.read_to_end(&mut all).unwrap();
        assert_eq!(all, want);
        for at in 0..200 {
            source.seek(SeekFrom::Start(at)).unwrap();
            source.clean.clear();
            let mut part = [0; 64];
            source.read_exact(&mut part).unwrap();
            assert_eq!(part, want[at as usize..at as usize + 64], "at {at}");
        }
        assert_eq!(source.seek(SeekFrom::End(-5)).unwrap(), want.len() as u64 - 5);
        all.clear();
        source.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"music");
    }

    #[test]
    fn finds_the_ogg_payload_of_vorbis_acm_waves_only() {
        let mut w = b"RIFF\0\0\0\0WAVEfmt \x12\0\0\0".to_vec();
        w.extend(0x6771u16.to_le_bytes());
        w.extend([0; 16]);
        w.extend(b"data\x08\0\0\0OggSxxxx");
        assert_eq!(super::ogg_range(&w, w.len() as u64), Some((46, 8)));
        w[20] = 1;
        w[21] = 0;
        assert_eq!(super::ogg_range(&w, w.len() as u64), None);
    }
}
