// SPDX-License-Identifier: MPL-2.0
//! Multi-drive (`A:`, `B:`, `C:`) asset and save abstractions for Adv98V.
//!
//! Supports both:
//! - PC-98 FAT12 floppies and multi-volume HH installations (read in place without extraction), and
//! - Loose installations with the drives merged at the game root.

use std::collections::BTreeMap;

use crate::fdi::{Fat12Disk, normalize_fat_path};

/// Strips an optional DOS drive prefix (`a:`, `b:`, `c:`) and normalizes path
/// separators to uppercase forward-slash paths.
pub fn split_dos_path(raw: &str) -> (Option<u8>, String) {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = bytes[0].to_ascii_uppercase() - b'A';
        let rest = normalize_fat_path(&trimmed[2..]);
        (Some(drive), rest)
    } else {
        (None, normalize_fat_path(trimmed))
    }
}

/// Asset provider interface used by the Adv98V VM.
pub trait Adv98vAssets {
    /// Reads a game asset path such as `a:pic\k001.gpc` or `mes\sc00.mes`.
    /// When `preferred_drive` is `Some(d)`, that drive is searched first; other
    /// mounted disks are searched as fallback (matching floppy swaps in a single
    /// player without prompting for disk inserts).
    fn read_asset(&self, dos_path: &str, preferred_drive: Option<u8>) -> Option<Vec<u8>>;
}

/// Save storage interface for `FLAG0..FLAG9` (256 bytes each) and `NAME.DEF`.
pub trait Adv98vSaves {
    fn write_name_def(&mut self, data: &[u8; 256]) -> Result<(), String>;
    fn read_extended(&self, id: u8) -> Option<Vec<u8>>;
    fn write_extended(&mut self, id: u8, record: &[u8]) -> Result<(), String>;
    fn read_flag(&self, slot: u8) -> Option<Vec<u8>>;
    fn write_flag(&mut self, slot: u8, data: &[u8]) -> Result<(), String>;
    fn read_name_def(&self) -> Option<Vec<u8>>;
    fn read_sysini(&self) -> Option<Vec<u8>>;
    fn write_sysini(&mut self, data: &[u8; 2048]) -> Result<(), String>;
}

/// Multi-disk collection of parsed `.FDI` / FAT12 images.
#[derive(Clone, Debug, Default)]
pub struct MultiDiskAssets {
    pub disks: Vec<Fat12Disk>,
}

impl MultiDiskAssets {
    pub fn new(disks: Vec<Fat12Disk>) -> Self {
        Self { disks }
    }

    pub fn from_fdi_images(images: Vec<Vec<u8>>) -> Result<Self, crate::fdi::FdiError> {
        let mut disks = Vec::with_capacity(images.len());
        for img in images {
            disks.push(Fat12Disk::from_fdi(img)?);
        }
        Ok(Self { disks })
    }
}

impl Adv98vAssets for MultiDiskAssets {
    fn read_asset(&self, dos_path: &str, preferred_drive: Option<u8>) -> Option<Vec<u8>> {
        let (explicit_drive, rel) = split_dos_path(dos_path);
        if rel.is_empty() {
            return None;
        }
        let first = explicit_drive.or(preferred_drive).map(usize::from);
        if let Some(idx) = first
            && let Some(disk) = self.disks.get(idx)
            && let Ok(Some(bytes)) = disk.read(&rel)
        {
            return Some(bytes);
        }
        for (idx, disk) in self.disks.iter().enumerate() {
            if Some(idx) == first {
                continue;
            }
            if let Ok(Some(bytes)) = disk.read(&rel) {
                return Some(bytes);
            }
        }
        None
    }
}

/// In-memory asset map for unit tests and synthetic scripts.
#[derive(Clone, Debug, Default)]
pub struct MemoryAssets {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemoryAssets {
    pub fn insert(&mut self, path: &str, bytes: Vec<u8>) {
        let (_, rel) = split_dos_path(path);
        self.files.insert(rel, bytes);
    }
}

impl Adv98vAssets for MemoryAssets {
    fn read_asset(&self, dos_path: &str, _preferred_drive: Option<u8>) -> Option<Vec<u8>> {
        let (_, rel) = split_dos_path(dos_path);
        self.files.get(&rel).cloned()
    }
}

/// In-memory save store for unit tests.
#[derive(Clone, Debug, Default)]
pub struct MemorySaves {
    pub extended: BTreeMap<u8, Vec<u8>>,
    pub flags: BTreeMap<u8, Vec<u8>>,
    pub name_def: Option<Vec<u8>>,
    pub sysini: Option<Vec<u8>>,
}

impl Adv98vSaves for MemorySaves {
    fn write_name_def(&mut self, data: &[u8; 256]) -> Result<(), String> {
        self.name_def = Some(data.to_vec());
        Ok(())
    }
    fn read_extended(&self, id: u8) -> Option<Vec<u8>> {
        self.extended.get(&id).cloned()
    }
    fn write_extended(&mut self, id: u8, record: &[u8]) -> Result<(), String> {
        if record.len() != 256 {
            return Err("invalid EXFLG record".into());
        }
        self.extended.insert(id, record.to_vec());
        Ok(())
    }
    fn read_sysini(&self) -> Option<Vec<u8>> {
        self.sysini.clone()
    }
    fn write_sysini(&mut self, data: &[u8; 2048]) -> Result<(), String> {
        self.sysini = Some(data.to_vec());
        Ok(())
    }
    fn read_flag(&self, slot: u8) -> Option<Vec<u8>> {
        self.flags.get(&slot).cloned()
    }
    fn write_flag(&mut self, slot: u8, data: &[u8]) -> Result<(), String> {
        self.flags.insert(slot, data.to_vec());
        Ok(())
    }
    fn read_name_def(&self) -> Option<Vec<u8>> {
        self.name_def.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_dos_drive_and_normalizes() {
        assert_eq!(
            split_dos_path(r"b:\mes\ac1_1a.mes"),
            (Some(1), "MES/AC1_1A.MES".into())
        );
        assert_eq!(
            split_dos_path(r"a:pic\flame.gpc"),
            (Some(0), "PIC/FLAME.GPC".into())
        );
        assert_eq!(
            split_dos_path(r"mes\sc00.mes"),
            (None, "MES/SC00.MES".into())
        );
    }
}

/// Derive the base name and volume count from the IDES hard-disk installer.
pub fn installation(disk: &Fat12Disk) -> Result<Option<(String, usize)>, String> {
    let Some(data) = disk.read("INSTALL.DAT").map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&data);
    let field = |name: &str| {
        text.lines()
            .filter_map(|s| s.split_once('='))
            .find(|(k, _)| k.trim() == name)
            .map(|(_, v)| v.trim().trim_matches('"'))
    };
    let Some(base) = field("bat_name") else {
        return Ok(None);
    };
    if !disk.contains(&format!("{base}.HH0")) {
        return Ok(None);
    }
    if !base.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("invalid IDES install name".into());
    }
    let n = field("disk_count")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| (1..=10).contains(n))
        .ok_or("invalid IDES disk count")?;
    Ok(Some((base.to_ascii_uppercase(), n)))
}

/// Resolve a numbered HH set independent of its physical drive order.
/// Materialize it only in worker-owned memory, with no disk writes.
pub fn install(
    disks: &[Fat12Disk],
    base: &str,
    n: usize,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<MemoryAssets, String> {
    let mut assets = MemoryAssets::default();
    let mut budget = 64 << 20;
    for i in 0..n {
        let name = format!("{base}.HH{i}");
        let mut sources = disks.iter().filter(|disk| disk.contains(&name));
        let disk = sources
            .next()
            .ok_or_else(|| format!("missing volume {name}"))?;
        if sources.next().is_some() {
            return Err(format!("duplicate volume {name}"));
        }
        let data = disk
            .read(&name)
            .map_err(|e| e.to_string())?
            .ok_or("missing HH data")?;
        let mut entries = crysirror_pc98::hh::Entries::open(&data).map_err(|e| e.to_string())?;
        while let Some((path, buf)) = entries.next_file(&mut budget).map_err(|e| e.to_string())? {
            check()?;
            if assets.files.len() >= 8192 || assets.files.insert(path, buf).is_some() {
                return Err("invalid or duplicate HH member".into());
            }
        }
    }
    for ext in ["INI", "OVL"] {
        let file = assets
            .files
            .remove(&format!("{base}.{ext}"))
            .ok_or_else(|| format!("missing {base}.{ext}"))?;
        assets.insert(&format!("ADV98V/ADV98V.{ext}"), file);
    }
    Ok(assets)
}
