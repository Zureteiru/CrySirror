// SPDX-License-Identifier: MPL-2.0
//! Container parser for `USDdrv` (`.USO` music and `.SE` sound effect banks)
//! used by Adv98V 1.70.47 (`Copyright (C) K.KONDO 1991 V01.02`).
//!
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsoError(pub String);

impl fmt::Display for UsoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsoError {}

/// Header descriptor for one channel inside a `.USO` music/SE file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsoTrack {
    pub channel: u8,
    pub offset: u16,
    pub raw_header: [u8; 10],
}

/// Parsed `.USO` container header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsoFile {
    pub version: u16,
    pub channel_count: u16,
    pub mode: u16,
    pub data_offset: u16,
    pub tracks: Vec<UsoTrack>,
}

/// Parsed `.SE` bank containing offsets to individual SE blobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeBank {
    pub entries: Vec<Vec<u8>>,
}

fn read_u16(b: &[u8], off: usize) -> Result<u16, UsoError> {
    let s = b
        .get(off..off + 2)
        .ok_or_else(|| UsoError("unexpected EOF reading USDdrv u16".into()))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

/// Relative offsets in the six-byte USDdrv header refer to the data
/// following both the directory and the variable-size instrument blocks.
pub struct Score {
    pub writes: Vec<(u64, u8, u8)>,
    pub frames: u64,
    pub looping: bool,
}
pub const RATE: u32 = 44100;
fn bad() -> UsoError {
    UsoError("malformed USDdrv command or directory".into())
}

fn directory(data: &[u8]) -> Result<(UsoFile, [&[u8]; 2]), UsoError> {
    let version = read_u16(data, 0)?;
    let channel_count = read_u16(data, 2)?;
    let mode = read_u16(data, 4)?;
    if !(1..=6).contains(&channel_count) || mode > 16 {
        return Err(bad());
    }
    let mut tracks = vec![];
    let mut pos = 6;
    for _ in 0..channel_count {
        let raw_header: [u8; 10] = data.get(pos..pos + 10).ok_or_else(bad)?.try_into().unwrap();
        if raw_header[0] >= 6 {
            return Err(bad());
        }
        tracks.push(UsoTrack {
            channel: raw_header[0],
            offset: read_u16(data, pos + 2)?,
            raw_header,
        });
        pos += 10;
    }
    let mut banks: [&[u8]; 2] = [&[], &[]];
    for _ in 0..mode {
        let kind = read_u16(data, pos)?;
        let size = read_u16(data, pos + 2)? as usize;
        pos += 4;
        banks[usize::from(kind != 0)] = data.get(pos..pos + size).ok_or_else(bad)?;
        pos += size;
    }
    pos += 2;
    if tracks
        .iter()
        .any(|t| pos + usize::from(t.offset) >= data.len())
    {
        return Err(bad());
    }
    Ok((
        UsoFile {
            version,
            channel_count,
            mode,
            data_offset: u16::try_from(pos).map_err(|_| bad())?,
            tracks,
        },
        banks,
    ))
}
pub fn parse_uso(data: &[u8]) -> Result<UsoFile, UsoError> {
    Ok(directory(data)?.0)
}

struct Reader<'a> {
    data: &'a [u8],
    pc: usize,
}
impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, UsoError> {
        let b = *self.data.get(self.pc).ok_or_else(bad)?;
        self.pc += 1;
        Ok(b)
    }
    fn word(&mut self) -> Result<u16, UsoError> {
        let v = read_u16(self.data, self.pc)?;
        self.pc += 2;
        Ok(v)
    }
    fn jump(&mut self, rel: i16) -> Result<(), UsoError> {
        self.pc = self
            .pc
            .checked_add_signed(isize::from(rel))
            .filter(|&v| v < self.data.len())
            .ok_or_else(bad)?;
        Ok(())
    }
}

/// Compile the original USDdrv stream into timed YM2203 writes. The host
/// runs the FM/SSG model. Hardware timers are represented by the sample clock.
pub fn sequence(data: &[u8]) -> Result<Score, UsoError> {
    let (file, banks) = directory(data)?;
    let mut events = vec![];
    let mut end = 0;
    let mut looping = false;
    let mut tempos = vec![(0, 0.010)];
    let mut fuel = 131072usize;
    for track in file.tracks {
        let fm = track.channel < 3;
        let ch = track.channel % 3;
        let mut rd = Reader {
            data: &data[usize::from(file.data_offset)..],
            pc: usize::from(track.offset),
        };
        let mut tick = 0u64;
        let mut base = 0i32;
        let mut detune = 0i32;
        let mut glide = 0i32;
        let mut previous = None;
        let mut level = 0i32;
        let mut gate = 0;
        let mut counters = [0u8; 16];
        let mut patch: &[u8] = &[];
        let mut tie = false;
        loop {
            fuel = fuel.checked_sub(1).ok_or_else(bad)?;
            if events.len() > 240000 || tick > 360000 {
                return Err(bad());
            }
            let op = rd.byte()?;
            match op {
                0xff => break,
                0xfe => base = rd.byte()? as i8 as i32,
                0xfd => level = rd.byte()? as i8 as i32,
                0xfc => detune = rd.byte()? as i8 as i32,
                0xfb => {
                    let v = rd.word()?;
                    let timer = ((v & 255) << 2) | ((v >> 8) & 3);
                    tempos.push((tick, f64::from(1024 - timer) * 72.0 / 3_993_600.0));
                }
                0xf8 => gate = rd.byte()? & 14,
                0xf7 => tie = true,
                0xf6 => {
                    glide = i32::from(rd.byte()?);
                    previous = None;
                }
                0xf5 => {
                    let offset = rd.word()? as i16;
                    if offset < 0 {
                        rd.jump(offset)?;
                        looping = true;
                        break;
                    }
                    rd.jump(offset)?;
                }
                0xf4 | 0xf3 => {
                    let c = counters.get_mut(usize::from(rd.byte()?)).ok_or_else(bad)?;
                    let limit = rd.byte()?;
                    let delta = rd.word()? as i16;
                    if *c == 0 {
                        *c = limit
                    } else {
                        *c -= 1
                    }
                    if (*c != 0) == (op == 0xf3) {
                        rd.jump(delta)?
                    }
                }
                0xe1 | 0xe0 => {
                    let fm_bank = op == 0xe1;
                    let width = if fm_bank { 39 } else { 30 };
                    let start = usize::from(rd.byte()?) * width;
                    patch = banks[usize::from(!fm_bank)]
                        .get(start..start + width)
                        .ok_or_else(bad)?;
                    if fm && fm_bank {
                        for (i, &v) in patch[..24].iter().enumerate() {
                            events.push((tick, 0x30 + ch + 4 * i as u8, v));
                        }
                        events.push((tick, 0xb0 + ch, patch[24]));
                    } else if !fm && !fm_bank && patch[0] & 8 != 0 {
                        events.push((tick, 6, patch[1] & 31));
                    }
                }
                0xc0..=0xfa => return Err(UsoError(format!("unsupported USDdrv command {op:#x}"))),
                _ => {
                    let dur = if op >= 0xb0 {
                        let n = rd.byte()?;
                        if n & 128 == 0 {
                            u64::from(n)
                        } else {
                            (u64::from(n & 127) << 8) | u64::from(rd.byte()?)
                        }
                    } else {
                        [192u64, 144, 96, 72, 48, 36, 24, 18, 12, 9, 6][usize::from(op >> 4)]
                    }
                    .max(1);
                    let note = i32::from(op & 15);
                    let sounding = note != 0;
                    let pitch = (base + note).clamp(0, 107);
                    let off = tick + dur * (8 - u64::from(gate / 2)) / 8;
                    // F6 uses a linear per-interrupt step. In FM mode the
                    // driver wraps each 618 units into the next block.
                    let mut frequency =
                        |events: &mut Vec<(u64, u8, u8)>, target: i32| -> Result<(), UsoError> {
                            let mut current = if glide == 0 {
                                target
                            } else {
                                previous.unwrap_or(target)
                            };
                            for n in 0..dur {
                                if events.len() > 240000 {
                                    return Err(bad());
                                }
                                if fm {
                                    let word = ((current / 618) << 11) | (618 + current % 618);
                                    events.push((tick + n, 0xa4 + ch, (word >> 8) as u8));
                                    events.push((tick + n, 0xa0 + ch, word as u8));
                                } else {
                                    events.push((tick + n, 2 * ch, current as u8));
                                    events.push((tick + n, 2 * ch + 1, (current >> 8) as u8));
                                }
                                if current == target {
                                    break;
                                }
                                current += (target - current).clamp(-glide, glide);
                            }
                            previous = Some(current);
                            Ok(())
                        };
                    if fm {
                        if !tie {
                            events.push((tick, 0x28, ch))
                        }
                        if sounding {
                            let pitch = pitch.min(95);
                            let f = (618.0 * 2f64.powf(f64::from(pitch % 12) / 12.)).round() as i32
                                + detune;
                            frequency(&mut events, ((pitch / 12) * 618 + f - 618).clamp(0, 4943))?;
                            if patch.len() == 39 {
                                for slot in 0..4 {
                                    if patch[25] & (1 << slot) != 0 {
                                        events.push((
                                            tick,
                                            0x40 + ch + 4 * slot,
                                            (i32::from(patch[4 + slot as usize]) - level)
                                                .clamp(0, 127)
                                                as u8,
                                        ));
                                    }
                                }
                            }
                            events.push((
                                tick,
                                0x28,
                                ch | (patch.get(26).copied().unwrap_or(240) & 240),
                            ));
                            if gate != 0 {
                                events.push((off.max(tick + 1), 0x28, ch))
                            }
                        }
                    } else {
                        if sounding {
                            let period = (3816.0 * 2f64.powf(-f64::from(pitch.max(12) - 12) / 12.))
                                .round() as i32
                                + detune;
                            frequency(&mut events, period.clamp(1, 4095))?;
                            // Per-channel mixer updates are combined in time order below.
                            events.push((tick, 0xf0 + ch, patch.first().copied().unwrap_or(1)));
                            let volume = ((i32::from(patch.get(4).copied().unwrap_or(192)) + level)
                                / 16)
                                .clamp(0, 15) as u8;
                            events.push((tick, 8 + ch, volume));
                            if gate != 0 {
                                events.push((off.max(tick + 1), 8 + ch, 0))
                            }
                        } else {
                            events.push((tick, 8 + ch, 0))
                        }
                    }
                    tie = false;
                    tick += dur;
                }
            }
        }
        if fm {
            events.push((tick, 0x28, ch))
        } else {
            events.push((tick, 8 + ch, 0))
        }
        end = end.max(tick);
    }
    events.sort_by_key(|e| e.0);
    tempos.sort_by_key(|e| e.0);
    let mut mixer = 63u8;
    let mut writes = vec![(0, 7, mixer)];
    let mut last = 0;
    let mut secs = 0.0;
    let mut rate = 0.01;
    let mut tempo = tempos.into_iter().peekable();
    for (tick, mut reg, mut value) in events {
        while let Some(&(at, r)) = tempo.peek().filter(|&&(at, _)| at <= tick) {
            secs += (at - last) as f64 * rate;
            last = at;
            rate = r;
            tempo.next();
        }
        secs += (tick - last) as f64 * rate;
        last = tick;
        if reg >= 0xf0 {
            let mask = 9 << (reg - 0xf0);
            mixer = (mixer | mask) & !((value & 9) << (reg - 0xf0));
            reg = 7;
            value = mixer;
        }
        writes.push(((secs * f64::from(RATE)).round() as u64, reg, value));
    }
    if end == 0 || secs > 3599.0 {
        return Err(bad());
    }
    Ok(Score {
        writes,
        frames: (secs * f64::from(RATE)).ceil() as u64 + 1,
        looping,
    })
}

pub fn parse_se_bank(data: &[u8]) -> Result<SeBank, UsoError> {
    if data.len() < 4 {
        return Err(UsoError("SE bank too small".into()));
    }
    let count = read_u16(data, 0)? as usize;
    if count == 0 || count > 256 || data.len() < 2 + (count + 1) * 2 {
        return Err(UsoError(format!("invalid SE bank entry count {count}")));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..=count {
        offsets.push(read_u16(data, 2 + i * 2)? as usize);
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let start = offsets[i];
        let end = offsets[i + 1];
        if start > end || end > data.len() {
            return Err(UsoError(format!("invalid SE entry range {start}..{end}")));
        }
        entries.push(data[start..end].to_vec());
    }
    Ok(SeBank { entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_se_bank() {
        let mut data = Vec::new();
        data.extend_from_slice(&2u16.to_le_bytes()); // count = 2
        data.extend_from_slice(&8u16.to_le_bytes()); // off[0]
        data.extend_from_slice(&11u16.to_le_bytes()); // off[1]
        data.extend_from_slice(&15u16.to_le_bytes()); // off[2]
        data.extend_from_slice(&[1, 2, 3]);
        data.extend_from_slice(&[4, 5, 6, 7]);
        let bank = parse_se_bank(&data).unwrap();
        assert_eq!(bank.entries.len(), 2);
        assert_eq!(bank.entries[0], vec![1, 2, 3]);
        assert_eq!(bank.entries[1], vec![4, 5, 6, 7]);
    }

    #[test]
    fn timed_ssg_and_bad_streams() {
        let mut b = vec![1, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        b.extend([0xb1, 8, 0xff]);
        let s = sequence(&b).unwrap();
        assert_eq!(s.frames, 3529);
        assert!(!s.looping);
        assert!(
            s.writes
                .iter()
                .any(|&(frame, r, v)| frame == 0 && r == 8 && v > 0)
        );
        assert_eq!(s.writes.last(), Some(&(3528, 8, 0)));
        for n in 0..b.len() {
            assert!(sequence(&b[..n]).is_err())
        }
        b[20] = 0xf5;
        b.extend([0xfb, 0xff]);
        assert!(sequence(&b).unwrap().looping);
        b[21] = 0x00;
        assert!(sequence(&b).is_err());
    }
}
