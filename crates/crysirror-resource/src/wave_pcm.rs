// SPDX-License-Identifier: MPL-2.0
//! Validated frame-aligned views of integer PCM RIFF/WAVE files. Compressed
//! and non-WAVE sources stay in their native container for the decoder.
use crate::WaveSpec;
use anyhow::{Context, Result, ensure};
use std::ops::Range;

pub struct PcmWave<'a> {
    spec: WaveSpec,
    data: &'a [u8],
}
impl<'a> PcmWave<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Option<Self>> {
        if !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
            return Ok(None);
        }
        let u32le = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap());
        let end = 8usize
            .checked_add(u32le(&bytes[4..]) as usize)
            .context("RIFF length overflow")?;
        let mut rest = bytes.get(12..end).context("truncated RIFF")?;
        let (mut format, mut samples) = (None, None);
        while !rest.is_empty() {
            ensure!(rest.len() >= 8, "short RIFF chunk header");
            let len = u32le(&rest[4..]) as usize;
            let chunk = rest[8..].get(..len).context("truncated RIFF chunk")?;
            match &rest[..4] {
                b"fmt " if format.is_none() => format = Some(chunk),
                b"data" if samples.is_none() => samples = Some(chunk),
                _ => (),
            }
            rest = &rest[8 + len..];
            if len & 1 != 0 && !rest.is_empty() {
                rest = &rest[1..];
            }
        }
        let f = format.context("missing WAVE format")?;
        let Some(data) = samples else {
            // Compressed containers belong to the native decoder even when
            // they use a LIST chunk instead of a single data range.
            pcm_format(f, 0)?;
            return Ok(None);
        };
        Ok(pcm_format(f, data.len() as u64)?.map(|spec| Self { spec, data }))
    }
    pub fn sample_rate(&self) -> u32 {
        self.spec.sample_rate
    }
    pub fn frames(&self) -> u64 {
        (self.data.len() / self.spec.block_align as usize) as u64
    }
    pub fn encode_frames(&self, frames: Range<u64>) -> Result<Vec<u8>> {
        ensure!(
            frames.start < frames.end && frames.end <= self.frames(),
            "PCM range outside stream"
        );
        let alignment = self.spec.block_align as usize;
        self.spec
            .encode(&self.data[frames.start as usize * alignment..frames.end as usize * alignment])
    }
}

fn pcm_format(f: &[u8], data_len: u64) -> Result<Option<WaveSpec>> {
    let u32le = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap());
    let u16le = |b: &[u8]| u16::from_le_bytes(b[..2].try_into().unwrap());
    ensure!(f.len() >= 16, "short WAVE format");
    let tag = u16le(f);
    match tag {
        1 => (),
        0xfffe => {
            ensure!(
                f.len() >= 40 && u16le(&f[16..]) >= 22,
                "short extensible format"
            );
            if f[24..40] != [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113] {
                return Ok(None);
            }
        }
        _ => return Ok(None),
    }
    let channels = u16le(&f[2..]);
    let sample_rate = u32le(&f[4..]);
    let byte_rate = u32le(&f[8..]);
    let block_align = u16le(&f[12..]);
    let bits_per_sample = u16le(&f[14..]);
    ensure!(
        (1..=32).contains(&channels)
            && matches!(bits_per_sample, 8 | 16 | 24 | 32)
            && block_align == channels * (bits_per_sample / 8)
            && sample_rate > 0
            && sample_rate.checked_mul(block_align as u32) == Some(byte_rate)
            && data_len != 0
            && data_len.is_multiple_of(u64::from(block_align)),
        "invalid WAVE PCM geometry"
    );
    let extra = if tag == 0xfffe {
        f[18..40].to_vec()
    } else {
        vec![]
    };
    Ok(Some(WaveSpec {
        format: tag,
        channels,
        sample_rate,
        byte_rate,
        block_align,
        bits_per_sample,
        extra,
        loops: vec![],
    }))
}

/// Translate a byte offset relative to the start of interleaved PCM data
/// to a frame position, without reading the sample payload.
pub fn wave_pcm_frame_at_offset(
    reader: &dyn crysirror_core::service::AssetReader,
    bytes: u64,
) -> Result<u64> {
    let mut format = None;
    let mut samples = None;
    let (f, len) = crate::wave::find_wave_chunk(reader, |tag, at, size| {
        match tag {
            b"fmt " if format.is_none() => {
                let mut f = vec![0; size.min(40) as usize];
                crate::read_exact_at(reader, at, &mut f)?;
                format = Some(f);
            }
            b"data" if samples.is_none() => samples = Some(size),
            _ => (),
        }
        if let Some(len) = samples
            && let Some(f) = format.take()
        {
            return Ok(Some((f, len)));
        }
        Ok(None)
    })?
    .context("missing WAVE format or data")?;
    let spec = pcm_format(&f, len)?.context("expected PCM WAVE")?;
    let stride = u64::from(spec.block_align);
    ensure!(
        bytes < len && bytes.is_multiple_of(stride),
        "WAVE offset outside data or between frames"
    );
    Ok(bytes / stride)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_offset_requires_a_complete_frame_without_reading_samples() -> Result<()> {
        use crysirror_core::service::AssetReader;
        struct Headers(Vec<u8>);
        impl AssetReader for Headers {
            fn len(&self) -> crysirror_core::Result<u64> {
                Ok(self.0.len() as u64)
            }
            fn read_at(&self, at: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
                assert!(at + out.len() as u64 <= 46);
                out.copy_from_slice(&self.0[at as usize..][..out.len()]);
                Ok(out.len())
            }
        }
        let mut h = Headers(
            WaveSpec {
                channels: 2,
                bits_per_sample: 24,
                ..Default::default()
            }
            .encode(&[0; 24])?,
        );
        assert_eq!(wave_pcm_frame_at_offset(&h, 18)?, 3);
        for bad in [1, 3, 23, 24, u64::MAX] {
            assert!(wave_pcm_frame_at_offset(&h, bad).is_err());
        }
        h.0[20] = 3;
        assert!(wave_pcm_frame_at_offset(&h, 0).is_err());
        h.0[20] = 1;
        h.0[32] = 3;
        assert!(wave_pcm_frame_at_offset(&h, 0).is_err());
        Ok(())
    }
    #[test]
    fn pcm_wave_stereo_ranges_retain_all_channels() -> Result<()> {
        let bytes = WaveSpec {
            channels: 2,
            ..Default::default()
        }
        .encode(&(0..24).collect::<Vec<u8>>())?;
        let p = PcmWave::parse(&bytes)?.unwrap();
        assert_eq!(p.frames(), 6);
        let cut = p.encode_frames(1..3)?;
        assert_eq!(
            PcmWave::parse(&cut)?.unwrap().data,
            &[4, 5, 6, 7, 8, 9, 10, 11]
        );
        assert!(p.encode_frames(5..7).is_err());
        assert!(PcmWave::parse(&bytes[..bytes.len() - 1]).is_err());
        Ok(())
    }
}
