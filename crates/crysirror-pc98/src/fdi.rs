// SPDX-License-Identifier: MPL-2.0
//! Read-only Anex86 `.FDI` / raw FAT12 floppy image reader for PC-9801 titles.
//!
//! Pure safe parser with explicit bounds checking on headers, BPB fields,
//! cluster chains and directory recursion. Case-insensitive path lookup uses
//! DOS 8.3 names and accepts both `\` and `/` separators.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum floppy image size accepted (8 MiB covers 2HD/2DD/2HS PC-98 disks).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum subdirectory nesting depth during FAT12 indexing.
const MAX_DIR_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdiError(pub String);

impl fmt::Display for FdiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FdiError {}

/// Anex86 FDI header metadata (4096-byte header preceding raw sectors).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FdiHeader {
    pub fdd_type: u32,
    pub header_size: usize,
    pub data_size: usize,
    pub sector_size: usize,
    pub sectors_per_track: u32,
    pub heads: u32,
    pub cylinders: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileEntry {
    start_cluster: u16,
    size: usize,
}

/// Indexed read-only view of one PC-98 FAT12 floppy disk image.
#[derive(Clone, Debug)]
pub struct Fat12Disk {
    pub header: Option<FdiHeader>,
    pub volume_label: String,
    bytes: Vec<u8>,
    bytes_per_sector: usize,
    sectors_per_cluster: usize,
    data_offset: usize,
    fat: Vec<u16>,
    /// Uppercase normalized relative path (forward slashes) -> file entry.
    files: BTreeMap<String, FileEntry>,
    directories: BTreeSet<u16>,
}

fn read_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

impl Fat12Disk {
    /// Read one D88 floppy, normalizing the physical interleave by CHR.
    /// Multiple disks concatenated in a single file require explicit splitting.
    pub fn from_d88(raw: &[u8]) -> Result<Self, FdiError> {
        let bad = || FdiError("invalid or incomplete D88 disk".into());
        if raw.len() > MAX_IMAGE_BYTES
            || raw.len() < 0x2b0
            || read_u32(raw, 28) != Some(raw.len() as u32)
        {
            return Err(bad());
        }
        let mut sectors = BTreeMap::new();
        let mut tracks = Vec::new();
        for i in 0..164 {
            let pos = read_u32(raw, 32 + 4 * i).unwrap() as usize;
            if pos == 0 {
                continue;
            }
            if pos < 0x2b0 || pos >= raw.len() || tracks.last().is_some_and(|&prev| prev >= pos) {
                return Err(bad());
            }
            tracks.push(pos);
        }
        tracks.push(raw.len());
        for ends in tracks.windows(2) {
            let mut track = &raw[ends[0]..ends[1]];
            let count = read_u16(track, 4)
                .filter(|n| (1..=64).contains(n))
                .ok_or_else(bad)?;
            for _ in 0..count {
                let h = track.get(..16).ok_or_else(bad)?;
                let n = read_u16(h, 14).unwrap() as usize;
                if read_u16(h, 4) != Some(count)
                    || h[2] == 0
                    || h[3] > 5
                    || n != 128 << h[3]
                    || h[8] != 0
                {
                    return Err(bad());
                }
                let bytes = track.get(16..16 + n).ok_or_else(bad)?;
                if sectors.insert([h[0], h[1], h[2]], bytes).is_some() {
                    return Err(bad());
                }
                track = &track[16 + n..];
            }
        }
        let data = sectors.into_values().flatten().copied().collect();
        Self::from_fat12_bytes(data)
    }
    pub fn from_image(path: &str, raw: Vec<u8>) -> Result<Self, FdiError> {
        match path
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "fdi" => Self::from_fdi(raw),
            "hdm" | "xdf" => Self::from_fat12_bytes(raw),
            "d88" => Self::from_d88(&raw),
            _ => Err(FdiError("unsupported PC-98 floppy format".into())),
        }
    }

    /// Parses an Anex86 `.FDI` image (with its 4096-byte header) into an
    /// indexed FAT12 filesystem.
    pub fn from_fdi(raw: Vec<u8>) -> Result<Self, FdiError> {
        if raw.len() > MAX_IMAGE_BYTES {
            return Err(FdiError("FDI image exceeds size limit".into()));
        }
        if raw.len() < 4096 {
            return Err(FdiError("FDI image too small for header".into()));
        }
        let header = FdiHeader {
            fdd_type: read_u32(&raw, 4).unwrap_or(0),
            header_size: read_u32(&raw, 8).unwrap_or(0) as usize,
            data_size: read_u32(&raw, 12).unwrap_or(0) as usize,
            sector_size: read_u32(&raw, 16).unwrap_or(0) as usize,
            sectors_per_track: read_u32(&raw, 20).unwrap_or(0),
            heads: read_u32(&raw, 24).unwrap_or(0),
            cylinders: read_u32(&raw, 28).unwrap_or(0),
        };
        if header.header_size < 32
            || header.data_size == 0
            || header
                .header_size
                .checked_add(header.data_size)
                .is_none_or(|end| end > raw.len())
        {
            return Err(FdiError("invalid FDI header geometry".into()));
        }
        let img = raw[header.header_size..header.header_size + header.data_size].to_vec();
        let mut disk = Self::from_fat12_bytes(img)?;
        disk.header = Some(header);
        Ok(disk)
    }

    /// Parses a raw FAT12 sector image (without an Anex86 header).
    pub fn from_fat12_bytes(bytes: Vec<u8>) -> Result<Self, FdiError> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(FdiError("FAT12 image exceeds size limit".into()));
        }
        if bytes.len() < 512 {
            return Err(FdiError("FAT12 image too small for boot sector".into()));
        }
        let bps = read_u16(&bytes, 11).unwrap_or(0) as usize;
        let spc = usize::from(*bytes.get(13).unwrap_or(&0));
        let reserved = read_u16(&bytes, 14).unwrap_or(0) as usize;
        let num_fats = usize::from(*bytes.get(16).unwrap_or(&0));
        let root_entries = read_u16(&bytes, 17).unwrap_or(0) as usize;
        let sectors_per_fat = read_u16(&bytes, 22).unwrap_or(0) as usize;

        if !matches!(bps, 256 | 512 | 1024 | 2048 | 4096)
            || reserved == 0
            || !spc.is_power_of_two()
            || num_fats == 0
            || root_entries == 0
            || sectors_per_fat == 0
        {
            return Err(FdiError("invalid FAT12 BPB parameters".into()));
        }

        let fat_offset = reserved
            .checked_mul(bps)
            .ok_or_else(|| FdiError("FAT offset overflow".into()))?;
        let fat_bytes = sectors_per_fat
            .checked_mul(bps)
            .ok_or_else(|| FdiError("FAT size overflow".into()))?;
        let fat_slice = bytes
            .get(fat_offset..fat_offset.saturating_add(fat_bytes))
            .ok_or_else(|| FdiError("FAT table extends past image".into()))?;

        let mut fat = Vec::with_capacity((fat_bytes / 3 + 1) * 2);
        let mut i = 0;
        while i + 2 < fat_slice.len() {
            let b0 = u16::from(fat_slice[i]);
            let b1 = u16::from(fat_slice[i + 1]);
            let b2 = u16::from(fat_slice[i + 2]);
            fat.push(b0 | ((b1 & 0x0F) << 8));
            fat.push((b1 >> 4) | (b2 << 4));
            i += 3;
        }

        let root_offset = reserved
            .checked_add(
                num_fats
                    .checked_mul(sectors_per_fat)
                    .ok_or_else(|| FdiError("FAT count overflow".into()))?,
            )
            .and_then(|s| s.checked_mul(bps))
            .ok_or_else(|| FdiError("root offset overflow".into()))?;
        let root_bytes = root_entries
            .checked_mul(32)
            .ok_or_else(|| FdiError("root size overflow".into()))?;
        // The last fixed-root sector is padded even if only some slots are used.
        let data_offset = root_offset
            .checked_add(root_bytes.div_ceil(bps) * bps)
            .ok_or_else(|| FdiError("data offset overflow".into()))?;
        let root_slice = bytes
            .get(root_offset..root_offset + root_bytes)
            .ok_or_else(|| FdiError("root directory extends past image".into()))?
            .to_vec();

        let mut disk = Self {
            header: None,
            volume_label: String::new(),
            bytes,
            bytes_per_sector: bps,
            sectors_per_cluster: spc,
            data_offset,
            fat,
            files: BTreeMap::new(),
            directories: BTreeSet::new(),
        };
        disk.walk_dir(&root_slice, "", 0)?;
        Ok(disk)
    }

    fn cluster_size(&self) -> usize {
        self.bytes_per_sector * self.sectors_per_cluster
    }

    fn read_chain(&self, start_cluster: u16, limit: Option<usize>) -> Result<Vec<u8>, FdiError> {
        let mut out = Vec::new();
        if let Some(sz) = limit {
            if sz == 0 {
                return Ok(out);
            }
            if sz > MAX_IMAGE_BYTES {
                return Err(FdiError("file size exceeds disk image limit".into()));
            }
            out.reserve(sz);
        }
        let clus_sz = self.cluster_size();
        let mut cluster = start_cluster as usize;
        let mut seen = BTreeSet::new();
        while (2..0xFF0).contains(&cluster) && cluster < self.fat.len() {
            if !seen.insert(cluster) {
                return Err(FdiError("cycle in FAT12 cluster chain".into()));
            }
            let off = self
                .data_offset
                .checked_add((cluster - 2).saturating_mul(clus_sz))
                .ok_or_else(|| FdiError("cluster offset overflow".into()))?;
            let end = off.saturating_add(clus_sz).min(self.bytes.len());
            if off >= self.bytes.len() {
                break;
            }
            let slice = &self.bytes[off..end];
            if let Some(sz) = limit {
                let need = sz.saturating_sub(out.len()).min(slice.len());
                out.extend_from_slice(&slice[..need]);
                if out.len() >= sz {
                    return Ok(out);
                }
            } else {
                out.extend_from_slice(slice);
                if out.len() > MAX_IMAGE_BYTES {
                    return Err(FdiError("directory chain exceeds limit".into()));
                }
            }
            cluster = self.fat[cluster] as usize;
        }
        if limit.is_some_and(|len| len != out.len()) || cluster < 0xff8 {
            return Err(FdiError("incomplete FAT12 cluster chain".into()));
        }
        Ok(out)
    }

    fn walk_dir(&mut self, buf: &[u8], prefix: &str, depth: usize) -> Result<(), FdiError> {
        if depth > MAX_DIR_DEPTH {
            return Err(FdiError("FAT12 directory nesting limit exceeded".into()));
        }
        for entry in buf.chunks_exact(32) {
            if entry[0] == 0x00 {
                break;
            }
            if entry[0] == 0xE5 || entry[11] == 0x0F {
                continue;
            }
            let attr = entry[11];
            if (attr & 0x08) != 0 {
                if prefix.is_empty() && self.volume_label.is_empty() {
                    let raw_lbl = &entry[0..11];
                    let trimmed = trim_right_spaces(raw_lbl);
                    let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(trimmed);
                    self.volume_label = decoded.into_owned();
                }
                continue;
            }
            let name_raw = if entry[0] == 0x05 {
                let mut tmp = entry[0..8].to_vec();
                tmp[0] = 0xE5;
                trim_right_spaces(&tmp).to_vec()
            } else {
                trim_right_spaces(&entry[0..8]).to_vec()
            };
            let ext_raw = trim_right_spaces(&entry[8..11]);
            let name = encoding_rs::SHIFT_JIS
                .decode(&name_raw)
                .0
                .to_ascii_uppercase();
            let ext = encoding_rs::SHIFT_JIS
                .decode(ext_raw)
                .0
                .to_ascii_uppercase();
            let full = if ext.is_empty() {
                name
            } else {
                format!("{name}.{ext}")
            };
            if full == "." || full == ".." {
                continue;
            }
            let rel = if prefix.is_empty() {
                full
            } else {
                format!("{prefix}/{full}")
            };
            let start_cluster = read_u16(entry, 26).unwrap_or(0);
            let size = read_u32(entry, 28).unwrap_or(0) as usize;
            if (attr & 0x10) != 0 {
                if !self.directories.insert(start_cluster) || self.directories.len() > 4096 {
                    return Err(FdiError("repeated or excessive FAT12 directories".into()));
                }
                let sub = self.read_chain(start_cluster, None)?;
                self.walk_dir(&sub, &rel, depth + 1)?;
            } else {
                self.files.insert(
                    rel,
                    FileEntry {
                        start_cluster,
                        size,
                    },
                );
            }
        }
        Ok(())
    }

    /// Lists all normalized uppercase file paths in this image.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Returns true if the given relative path exists (case-insensitive, `\` or `/`).
    pub fn contains(&self, path: &str) -> bool {
        let key = normalize_fat_path(path);
        self.files.contains_key(&key)
    }

    /// Reads an entire file from the image.
    pub fn read(&self, path: &str) -> Result<Option<Vec<u8>>, FdiError> {
        let key = normalize_fat_path(path);
        let Some(&entry) = self.files.get(&key) else {
            return Ok(None);
        };
        self.read_chain(entry.start_cluster, Some(entry.size))
            .map(Some)
    }
}

fn trim_right_spaces(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }
    &bytes[..end]
}

/// Normalizes a DOS relative path (`\` -> `/`, trims leading `/` and `./`, uppercases).
pub fn normalize_fat_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let trimmed = replaced.trim().trim_start_matches('/');
    let parts: Vec<String> = trimmed
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(|p| p.to_ascii_uppercase())
        .collect();
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_fat12(files: &[(&[u8; 8], &[u8; 3], &[u8])]) -> Vec<u8> {
        let bps = 1024usize;
        let sectors = 16usize;
        let mut img = vec![0u8; bps * sectors];
        // Minimal PC-98 2HD-like BPB
        img[11..13].copy_from_slice(&(bps as u16).to_le_bytes());
        img[13] = 1; // spc
        img[14..16].copy_from_slice(&1u16.to_le_bytes()); // reserved
        img[16] = 1; // num_fats
        img[17..19].copy_from_slice(&32u16.to_le_bytes()); // root_entries (1024 bytes)
        img[22..24].copy_from_slice(&1u16.to_le_bytes()); // spf
        let fat_off = bps;
        let root_off = bps * 2;
        let data_off = bps * 3;
        // FAT12 reserved entries
        img[fat_off..fat_off + 3].copy_from_slice(&[0xFF, 0xFF, 0xFF]);

        let mut next_clus = 2u16;
        for (idx, (name, ext, data)) in files.iter().enumerate() {
            let start = next_clus;
            let count = data.len().div_ceil(bps).max(1);
            for k in 0..count {
                let c = start + k as u16;
                let off = data_off + (c as usize - 2) * bps;
                let chunk_start = k * bps;
                let chunk_end = (chunk_start + bps).min(data.len());
                if chunk_start < data.len() {
                    img[off..off + (chunk_end - chunk_start)]
                        .copy_from_slice(&data[chunk_start..chunk_end]);
                }
                let val = if k + 1 == count { 0xFFF } else { c + 1 };
                let fi = fat_off + (c as usize * 3) / 2;
                if c % 2 == 0 {
                    img[fi] = (val & 0xFF) as u8;
                    img[fi + 1] = (img[fi + 1] & 0xF0) | ((val >> 8) as u8 & 0x0F);
                } else {
                    img[fi] = (img[fi] & 0x0F) | (((val & 0x0F) << 4) as u8);
                    img[fi + 1] = ((val >> 4) & 0xFF) as u8;
                }
            }
            next_clus += count as u16;
            let re = root_off + idx * 32;
            img[re..re + 8].copy_from_slice(*name);
            img[re + 8..re + 11].copy_from_slice(*ext);
            img[re + 11] = 0x20;
            img[re + 26..re + 28].copy_from_slice(&start.to_le_bytes());
            img[re + 28..re + 32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        }
        img
    }

    #[test]
    fn respects_root_padding_and_rejects_short_or_cyclic_files() {
        let payload = vec![0x33; 1500];
        let mut img = synthetic_fat12(&[(b"PADDED  ", b"MES", &payload)]);
        img[17..19].copy_from_slice(&1u16.to_le_bytes());
        let read = |img| Fat12Disk::from_fat12_bytes(img).unwrap().read("padded.mes");
        assert_eq!(read(img.clone()).unwrap().unwrap(), payload);
        for next in [2u16, 0xff7, 0xfff] {
            img[1027] = next as u8;
            img[1028] = (img[1028] & 0xf0) | (next >> 8) as u8;
            assert!(read(img.clone()).is_err());
        }
    }

    #[test]
    fn reads_fdi_and_fat12_case_insensitively() {
        let payload = vec![0x5A; 1500]; // spans 2 clusters
        let raw_fat = synthetic_fat12(&[(b"TEST    ", b"MES", &payload)]);
        let mut fdi = vec![0u8; 4096];
        fdi[4..8].copy_from_slice(&0x90u32.to_le_bytes());
        fdi[8..12].copy_from_slice(&4096u32.to_le_bytes());
        fdi[12..16].copy_from_slice(&(raw_fat.len() as u32).to_le_bytes());
        fdi[16..20].copy_from_slice(&1024u32.to_le_bytes());
        fdi.extend_from_slice(&raw_fat);

        let disk = Fat12Disk::from_fdi(fdi).unwrap();
        assert!(disk.contains("test.mes"));
        assert!(disk.contains("\\TEST.MES"));
        assert_eq!(disk.read("test.mes").unwrap().unwrap(), payload);
        assert!(disk.read("missing.bin").unwrap().is_none());
    }

    #[test]
    fn d88_sorts_interleaved_sectors_and_checks_integrity() {
        let data = synthetic_fat12(&[(b"SCENARIO", b"MES", b"ok")]);
        let mut raw = vec![0; 0x2b0];
        raw[32..36].copy_from_slice(&0x2b0u32.to_le_bytes());
        for (i, block) in data.chunks_exact(1024).enumerate().rev() {
            let mut h = [0; 16];
            h[2] = i as u8 + 1;
            h[3] = 3;
            h[4] = 16;
            h[15] = 4;
            raw.extend(h);
            raw.extend(block);
        }
        let length = raw.len() as u32;
        raw[28..32].copy_from_slice(&length.to_le_bytes());
        let disk = Fat12Disk::from_d88(&raw).unwrap();
        assert_eq!(disk.read("scenario.mes").unwrap().unwrap(), b"ok");
        raw[0x2b2] = 15;
        assert!(Fat12Disk::from_d88(&raw).is_err());
        raw[0x2b2] = 16;
        raw[0x2b8] = 0x20;
        assert!(Fat12Disk::from_d88(&raw).is_err());
        assert!(Fat12Disk::from_d88(&raw[..raw.len() - 1]).is_err());
    }
}
