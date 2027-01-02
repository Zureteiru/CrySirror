//! Numbered NS2 volumes contain quoted CP932 names and little-endian sizes.
//! Keep only the index resident. Movies open as shared random-access views.
use super::*;
use crysirror_core::{service::AssetReader, vfs::VfsProvider};
use crysirror_resource::{read_all, read_exact_at, subrange};

struct Volume {
    source: String,
    entries: BTreeMap<String, Arc<dyn AssetReader>>,
}

impl Volume {
    fn parse(source: String, reader: Arc<dyn AssetReader>) -> Result<Self> {
        let mut bytes = [0; 4];
        read_exact_at(reader.as_ref(), 0, &mut bytes)?;
        let start = u32::from_le_bytes(bytes) as usize;
        ensure!(
            (5..=16 * 1024 * 1024).contains(&start) && start as u64 <= reader.len()?,
            "invalid NS2 index size"
        );
        let mut header = vec![0; start - 4];
        read_exact_at(reader.as_ref(), 4, &mut header)?;
        let mut rest = header.as_slice();
        let mut offset = start as u64;
        let mut entries = BTreeMap::new();
        while rest != b"e" {
            ensure!(entries.len() < 100_000, "NS2 entry limit");
            rest = rest
                .strip_prefix(b"\"")
                .context("NS2 entry opening quote")?;
            let end = rest
                .iter()
                .position(|&b| b == b'"')
                .context("NS2 entry closing quote")?;
            let name = encoding_rs::SHIFT_JIS
                .decode_without_bom_handling_and_without_replacement(&rest[..end])
                .context("invalid NS2 filename")?;
            let name = asset(&name)?;
            let size = u32::from_le_bytes(
                rest.get(end + 1..end + 5)
                    .context("short NS2 entry size")?
                    .try_into()?,
            ) as u64;
            let view = subrange(reader.clone(), offset, size)?;
            ensure!(entries.insert(name, view).is_none(), "duplicate NS2 entry");
            offset += size;
            rest = &rest[end + 5..];
        }
        ensure!(offset == reader.len()?, "NS2 payload length mismatch");
        Ok(Self { source, entries })
    }
}

impl VfsProvider for Volume {
    fn kind(&self) -> &'static str {
        "nscripter/ns2"
    }
    fn container_source(&self) -> Option<&str> {
        Some(&self.source)
    }
    fn open(&self, path: &str) -> crysirror_core::Result<Arc<dyn AssetReader>> {
        self.entries.get(path).cloned().ok_or(Error::NotFound)
    }
    fn exists(&self, path: &str) -> bool {
        self.entries.contains_key(path)
    }
    fn read(&self, path: &str) -> crysirror_core::Result<Vec<u8>> {
        read_all(
            self.open(path)?.as_ref(),
            crysirror_core::limits::LARGE_ASSET_BYTES,
        )
        .map_err(|e| Error::Io(e.to_string()))
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        Ok(self.entries.keys().cloned().collect())
    }
}

impl NscripterVm {
    pub(super) fn mount_ns2(&mut self, host: &mut dyn HostServices) -> Result<()> {
        let storage = host.storage(self.client)?;
        let mut names = storage.list(Mount::Asset, "")?;
        names.retain(|n| {
            n.len() == 6
                && n.as_bytes()[..2].iter().all(u8::is_ascii_digit)
                && n.to_ascii_lowercase().ends_with(".ns2")
        });
        names.sort();
        for name in names.into_iter().rev() {
            let prefix = format!("__nscript/{name}");
            let reader = storage.open_asset(&VfsPath::new(Mount::Asset, &name)?)?;
            let volume = Volume::parse(name.clone(), reader)
                .with_context(|| format!("NS2 archive {name}"))?;
            host.mount_asset_provider(self.client, &prefix, Arc::new(volume))?;
            self.config.archives.push(prefix);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_ns2_member() {
        let mut data = 15u32.to_le_bytes().to_vec();
        data.extend_from_slice(b"\"a\\b!\"\x03\0\0\0eabc");
        let volume = Volume::parse(
            "00.ns2".into(),
            crysirror_resource::io::memory(data.clone()),
        )
        .unwrap();
        assert_eq!(volume.read("a/b!").unwrap(), b"abc");
        data.pop();
        assert!(Volume::parse("00.ns2".into(), crysirror_resource::io::memory(data)).is_err());
    }
}
