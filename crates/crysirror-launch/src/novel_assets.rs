// SPDX-License-Identifier: MPL-2.0
//! Read-only game assets shared between launch and desktop export.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    Error,
    limits::LARGE_ASSET_BYTES,
    path::{Mount, VfsPath},
    service::{AssetReader, ClientStorage},
    state::ClientId,
    vfs::VfsProvider,
};
use crysirror_runtime::Runtime;
use std::{collections::BTreeMap, sync::Arc};

type Reader = Arc<dyn AssetReader>;

fn canonical(path: &str) -> Result<()> {
    ensure!(
        VfsPath::new(Mount::Asset, path)?.relative() == path,
        "noncanonical archive member"
    );
    Ok(())
}

/// Index a stored Light.vn bank, returning logical names and their data.
pub fn vndat(file: Reader, check: &dyn Fn() -> Result<()>) -> Result<Vec<(String, Reader)>> {
    check()?;
    // Bound the central directory before zip allocates its entry map. The
    // VNDAT profile has a single disk, 32-bit directory and no ZIP comment.
    let len = file.len()?;
    ensure!(len >= 22, "truncated VNDAT");
    let mut end_record = [0; 22];
    crysirror_resource::read_exact_at(file.as_ref(), len - 22, &mut end_record)?;
    let word = |s: &[u8]| u32::from_le_bytes(s[..4].try_into().unwrap()) as u64;
    ensure!(
        &end_record[..8] == b"PK\x05\x06\0\0\0\0"
            && end_record[8..10] == end_record[10..12]
            && end_record[20..] == [0, 0],
        "unsupported VNDAT directory"
    );
    let count = u16::from_le_bytes(end_record[10..12].try_into()?) as usize;
    let size = word(&end_record[12..]);
    ensure!(
        size <= 16 << 20 && word(&end_record[16..]) + size == len - 22,
        "invalid VNDAT directory range"
    );
    let mut zip = zip::ZipArchive::new(crysirror_resource::AssetIo::new(file.clone())?)?;
    ensure!(
        zip.len() == count && !zip.has_duplicate_names(),
        "invalid VNDAT member count or duplicate names"
    );
    let end = zip.central_directory_start();
    let mut members = Vec::new();
    for i in 0..zip.len() {
        check()?;
        let entry = zip.by_index_raw(i)?;
        let name = entry.name()?.replace('\\', "/");
        canonical(name.trim_end_matches('/'))?;
        if entry.is_dir() {
            continue;
        }
        // The cipher of the early releases adds a header of 12 bytes.
        let header = if entry.encrypted() { 12 } else { 0 };
        let size = entry.compressed_size();
        ensure!(
            entry.compression() == zip::CompressionMethod::Stored
                && size.checked_sub(header) == Some(entry.size()),
            "unsupported VNDAT storage for {name}"
        );
        let offset = entry.data_start().context("missing VNDAT data offset")?;
        ensure!(
            offset <= end && size <= end - offset,
            "VNDAT member outside payload"
        );
        let mut data = crysirror_resource::subrange(file.clone(), offset, size)?;
        if entry.encrypted() {
            data = crysirror_formats_arc::protected::lightvn_zip_member(data, entry.crc32())
                .with_context(|| format!("VNDAT member {name}"))?;
        }
        members.push((name, data));
    }
    Ok(members)
}

fn decode(engine: &str, path: &str, reader: Reader) -> crysirror_core::Result<Reader> {
    crysirror_formats_arc::protected::open(engine, path, reader, LARGE_ASSET_BYTES, &|| Ok(()))
        .map_err(|e| Error::Io(format!("{path}: {e:#}")))
}

fn read_asset(p: &dyn VfsProvider, path: &str) -> crysirror_core::Result<Vec<u8>> {
    crysirror_resource::read_all(p.open(path)?.as_ref(), LARGE_ASSET_BYTES)
        .map_err(|e| Error::Io(format!("{path}: {e:#}")))
}

// The installation view deliberately excludes the overlay itself.
struct Bruns(Arc<dyn ClientStorage>);
impl VfsProvider for Bruns {
    fn kind(&self) -> &'static str {
        "bruns"
    }
    fn open(&self, path: &str) -> crysirror_core::Result<Reader> {
        let source = self.0.open_asset(&VfsPath::new(Mount::Asset, path)?)?;
        decode("bruns", path, source)
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        read_asset(self, path)
    }
    fn exists(&self, path: &str) -> bool {
        VfsPath::new(Mount::Asset, path).is_ok_and(|p| self.0.exists(&p))
    }
    fn list_dir(&self, path: &str) -> crysirror_core::Result<Vec<String>> {
        self.0.list(Mount::Asset, path)
    }
}

enum Member {
    Stored(Reader),
    Numbered(String),
}

#[derive(Default)]
pub(crate) struct Banks(BTreeMap<String, (String, Member)>);

fn key(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

impl Banks {
    fn insert(&mut self, name: String, member: Member) -> Result<()> {
        ensure!(self.0.len() < 262144, "too many Light.vn assets");
        canonical(&name)?;
        let slot = self.0.entry(key(&name));
        ensure!(
            matches!(slot, std::collections::btree_map::Entry::Vacant(_)),
            "ambiguous Light.vn asset {name}"
        );
        slot.or_insert((name, member));
        Ok(())
    }

    pub(crate) fn add(
        &mut self,
        path: &str,
        file: Reader,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        check()?;
        if path.eq_ignore_ascii_case("Data/_/0.mcdat") {
            for (name, numbered) in crysirror_formats_arc::protected::mcdat_index(file, check)? {
                check()?;
                self.insert(name, Member::Numbered(numbered))?;
            }
        } else {
            ensure!(
                path.to_ascii_lowercase().ends_with(".vndat"),
                "unknown Light.vn bank"
            );
            for (name, data) in vndat(file, check)? {
                self.insert(name, Member::Stored(data))?;
            }
        }
        Ok(())
    }

    fn get(&self, path: &str) -> crysirror_core::Result<&(String, Member)> {
        self.0.get(&key(path)).ok_or(Error::NotFound)
    }

    pub(crate) fn validate_entry(
        &self,
        path: &str,
        open: impl FnOnce(&str) -> Result<Reader>,
    ) -> Result<()> {
        let (name, member) = self
            .get(path)
            .with_context(|| format!("missing entry {path}"))?;
        let file = match member {
            Member::Stored(source) => source.clone(),
            Member::Numbered(numbered) => open(numbered)?,
        };
        let entry =
            crysirror_formats_arc::protected::open("lightvn", name, file, 16 << 20, &|| Ok(()))?;
        ensure!(entry.len()? <= 16 << 20, "Light.vn entry exceeds 16 MiB");
        Ok(())
    }
}

struct LightAssets {
    banks: Banks,
    installation: Arc<dyn ClientStorage>,
}

impl VfsProvider for LightAssets {
    fn kind(&self) -> &'static str {
        "lightvn"
    }
    fn open(&self, path: &str) -> crysirror_core::Result<Reader> {
        let (name, member) = self.banks.get(path)?;
        let file = match member {
            Member::Stored(source) => source.clone(),
            Member::Numbered(numbered) => self
                .installation
                .open_asset(&VfsPath::new(Mount::Asset, numbered)?)?,
        };
        decode("lightvn", name, file)
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        read_asset(self, path)
    }
    fn exists(&self, path: &str) -> bool {
        self.banks.get(path).is_ok()
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        Ok(self
            .banks
            .0
            .values()
            .map(|(name, _)| name.clone())
            .collect())
    }
    fn list_dir(&self, dir: &str) -> crysirror_core::Result<Vec<String>> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{}/", key(dir))
        };
        let depth = prefix.matches('/').count();
        let mut names = std::collections::BTreeSet::new();
        for (k, (name, _)) in self.banks.0.range(prefix.clone()..) {
            if !k.starts_with(&prefix) {
                break;
            }
            if let Some(child) = name.split('/').nth(depth) {
                names.insert(child.to_owned());
            }
        }
        Ok(names.into_iter().collect())
    }
}

pub(crate) fn mount(rt: &mut Runtime, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let check = || {
        ensure!(!cancelled(), "native launch cancelled");
        Ok(())
    };
    for i in 0..rt.project.clients.len() {
        let client = ClientId(i as u32 + 1);
        let spec = &rt.project.clients[i];
        let provider: Arc<dyn VfsProvider> = match spec.adapter.as_str() {
            "bruns" => Arc::new(Bruns(rt.host.fs.installation(client)?)),
            "lightvn" if spec.config.get("banks").is_some() => {
                let storage = rt.host.fs.installation(client)?;
                let mut banks = Banks::default();
                let paths: Vec<String> = serde_json::from_value(spec.config["banks"].clone())?;
                for path in paths {
                    check()?;
                    let file = storage.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                    banks
                        .add(&path, file, &check)
                        .with_context(|| format!("Light.vn bank {path}"))?;
                }
                Arc::new(LightAssets {
                    banks,
                    installation: storage,
                })
            }
            _ => continue,
        };
        check()?;
        rt.mount_provider(client, "", provider)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_runtime::{storage::RuntimeStorage, vfs::DiskVfs};
    use std::fs;

    #[test]
    fn numbered_paths_are_lazy_case_folded_and_client_scoped() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut disk = DiskVfs::new(root.path(), &root.path().join("state"))?;
        let client = ClientId(1);
        disk.register(client, "unit", "game")?;
        let mut storage = RuntimeStorage::from(disk);
        let mut banks = Banks::default();
        let member = || Member::Numbered("Data/_/23.mcdat".into());
        banks.insert("scripts/Sub/Title.txt".into(), member())?;
        assert!(
            banks
                .insert("Scripts/sub/title.TXT".into(), member())
                .is_err()
        );
        assert!(banks.insert("../other".into(), member()).is_err());
        let provider = Arc::new(LightAssets {
            banks,
            installation: storage.installation(client)?,
        });
        assert_eq!(provider.list_dir("SCRIPTS")?, ["Sub"]);
        assert!(provider.exists(r"Scripts\sub\TITLE.TXT"));
        assert!(provider.open("Scripts/sub/title.txt").is_err());
        fs::create_dir_all(root.path().join("Data/_"))?;
        fs::write(root.path().join("Data/_/23.mcdat"), "bookmark start\n")?;
        storage.mount_provider(client, "", provider)?;
        let path = VfsPath::new(Mount::Asset, "Scripts/Sub/TITLE.txt")?;
        assert_eq!(storage.storage(client)?.read(&path)?, b"bookmark start\n");
        assert!(!storage.installation(client)?.exists(&path));
        Ok(())
    }

    #[test]
    fn bruns_overlay_preserves_the_underlying_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut disk = DiskVfs::new(root.path(), &root.path().join("state"))?;
        let client = ClientId(1);
        disk.register(client, "unit", "game")?;
        fs::create_dir(root.path().join("scene"))?;
        let data = b"(a3:define-set (0 0) (a3:return))";
        fs::write(root.path().join("scene/bruns0000.bso"), data)?;
        let mut storage = RuntimeStorage::from(disk);
        let provider = Arc::new(Bruns(storage.installation(client)?));
        storage.mount_provider(client, "", provider)?;
        let vfs = storage.storage(client)?;
        let path = VfsPath::new(Mount::Asset, "scene/bruns0000.bso")?;
        assert!(vfs.exists(&path));
        assert_eq!(vfs.list(Mount::Asset, "scene")?, ["bruns0000.bso"]);
        assert_eq!(vfs.read(&path)?, data);
        assert_eq!(vfs.open_asset(&path)?.len()?, data.len() as u64);
        Ok(())
    }
}
