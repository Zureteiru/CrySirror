// SPDX-License-Identifier: MPL-2.0
//! Scoped NSS preparation. Files and archives stay behind ClientStorage.
use crate::{program::Module, source, vm::module_name};
use anyhow::{ensure, Context, Result};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
};
use crysirror_tasks::Cancellation;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub type Catalog = BTreeMap<String, String>;
const FILES: usize = 200_000;
const SOURCE_BYTES: usize = 8 * 1024 * 1024;
const PREPARE_BYTES: usize = 64 * 1024 * 1024;

pub fn asset_key(path: &str) -> Result<String> {
    let path = path.replace('\\', "/");
    let path = VfsPath::new(Mount::Asset, path.trim_start_matches("./"))?;
    Ok(path.relative().to_ascii_lowercase())
}

pub fn catalog(storage: &dyn ClientStorage, cancel: &Cancellation) -> Result<Catalog> {
    let mut result = BTreeMap::new();
    let mut todo = vec![(String::new(), 0)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = todo.pop() {
        cancel.check()?;
        ensure!(depth <= 32, "N2System resource directory depth");
        for name in storage.list(Mount::Asset, &dir)? {
            cancel.check()?;
            visited += 1;
            ensure!(visited <= FILES, "N2System resource catalog capacity");
            ensure!(
                !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\']),
                "N2System invalid directory entry"
            );
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            let path = VfsPath::new(Mount::Asset, &path)?;
            // The size of an archive entry can need the decoded bytes, so files
            // only ask whether they exist. Some folders answer that too; a name
            // without an extension therefore still asks for the metadata.
            let named = path.relative().rsplit('/').next().unwrap_or("").contains('.');
            let directory = if named && storage.exists(&path) {
                false
            } else if let Some(metadata) = storage.metadata(Mount::Asset, path.relative())? {
                metadata.is_directory
            } else {
                continue;
            };
            if directory {
                todo.push((path.relative().into(), depth + 1));
            } else {
                ensure!(
                    result
                        .insert(asset_key(path.relative())?, path.relative().into())
                        .is_none(),
                    "N2System ambiguous case-insensitive resource: {}",
                    path.relative()
                );
            }
        }
    }
    Ok(result)
}

pub fn resolve(catalog: &Catalog, path: &str) -> Result<String> {
    find(catalog, path)?.with_context(|| format!("N2System resource not found: {path}"))
}

/// Like [`resolve`], for calls that go on without a file. Released games name
/// files that they do not contain.
pub fn optional(catalog: &Catalog, path: &str) -> Result<Option<String>> {
    let file = find(catalog, path)?;
    if file.is_none() {
        log::warn!("N2System resource not found, continuing without it: {path}");
    }
    Ok(file)
}

fn find(catalog: &Catalog, path: &str) -> Result<Option<String>> {
    let key = asset_key(path)?;
    // Rebuild Builtins.LoadAudio/OpenAudioStream 77a93db4 (MIT): preserve
    // explicit names, then native extension priority for an audio stem.
    if !key.rsplit('/').next().unwrap_or("").contains('.')
        && (key.starts_with("sound/") || key.starts_with("voice/"))
    {
        if let Some(path) = catalog.get(&key) {
            return Ok(Some(path.clone()));
        }
        for extension in [".ogg", ".wav", ".mp3", ".flac", ".opus"] {
            if let Some(path) = catalog.get(&format!("{key}{extension}")) {
                return Ok(Some(path.clone()));
            }
        }
    }
    Ok(catalog.get(&key).cloned())
}

/// Preserve the original source encoding unless a BOM or explicit profile
/// selects Unicode. No replacement characters may silently change identifiers.
pub(crate) fn decode(bytes: &[u8], encoding: &str) -> Result<String> {
    let (encoding, offset) = encoding_rs::Encoding::for_bom(bytes).unwrap_or_else(|| {
        (
            if encoding == "utf-8" {
                encoding_rs::UTF_8
            } else {
                encoding_rs::SHIFT_JIS
            },
            0,
        )
    });
    let (text, errors) = encoding.decode_without_bom_handling(&bytes[offset..]);
    ensure!(!errors, "N2System malformed NSS source encoding");
    Ok(text.into_owned())
}

/// One worker owns reading, decoding and compilation of a dependency closure.
/// A caller publishes all modules only after the complete closure succeeds.
/// Released games include scripts that they do not contain: such an include
/// adds nothing. A missing entry is an error.
pub fn modules(
    storage: Arc<dyn ClientStorage>,
    catalog: Arc<Catalog>,
    script_root: &str,
    entry: &str,
    encoding: &str,
    existing: BTreeSet<String>,
    cancel: &Cancellation,
) -> Result<Vec<(String, Module)>> {
    let entry = module_name(entry)?;
    let mut todo = vec![entry.clone()];
    let mut seen = existing;
    let mut result = Vec::new();
    let mut bytes_total = 0usize;
    while let Some(name) = todo.pop() {
        cancel.check()?;
        if !seen.insert(name.clone()) {
            continue;
        }
        ensure!(seen.len() <= 4096, "N2System script module capacity");
        let source = if script_root.is_empty() {
            format!("{name}.nss")
        } else {
            format!("{script_root}/{name}.nss")
        };
        if name != entry && !catalog.contains_key(&asset_key(&source)?) {
            log::warn!("N2System included script not found: {source}");
            result.push((name, Module::compile(source::Source::parse("")?)?));
            continue;
        }
        let source = resolve(&catalog, &source)?;
        let reader = storage.open_read(&VfsPath::new(Mount::Asset, &source)?)?;
        let len = usize::try_from(reader.len()?).context("N2System NSS source length")?;
        ensure!(
            len <= SOURCE_BYTES && len <= PREPARE_BYTES.saturating_sub(bytes_total),
            "N2System source preparation byte budget"
        );
        bytes_total += len;
        let bytes = crysirror_resource::read_all(reader.as_ref(), len as u64)?;
        cancel.check()?;
        let text = decode(&bytes, encoding)?;
        let parsed =
            source::Source::parse(&text).with_context(|| format!("N2System parse {source}"))?;
        let module =
            Module::compile(parsed).with_context(|| format!("N2System compile {source}"))?;
        for import in &module.imports {
            todo.push(module_name(import)?);
        }
        result.push((name, module));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::{AssetReader, StorageMetadata};

    struct Scripts(BTreeMap<&'static str, &'static str>);
    impl ClientStorage for Scripts {
        fn open_read(&self, path: &VfsPath) -> crysirror_core::Result<Arc<dyn AssetReader>> {
            let text = self.0.get(path.relative()).ok_or(crysirror_core::Error::NotFound)?;
            Ok(crysirror_resource::io::memory(text.as_bytes().to_vec()))
        }
        fn read(&self, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
            Err(crysirror_core::Error::Unsupported("test read"))
        }
        fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
            Err(crysirror_core::Error::Unsupported("test write"))
        }
        fn remove(&self, _: &VfsPath) -> crysirror_core::Result<()> {
            Err(crysirror_core::Error::Unsupported("test remove"))
        }
        fn list(&self, _: Mount, dir: &str) -> crysirror_core::Result<Vec<String>> {
            let names: BTreeSet<_> = self
                .0
                .keys()
                .filter_map(|path| crysirror_core::vfs::strip_mount(dir, path))
                .filter_map(|rest| rest.split('/').next())
                .map(str::to_owned)
                .collect();
            Ok(names.into_iter().collect())
        }
        fn exists(&self, path: &VfsPath) -> bool {
            self.0.contains_key(path.relative())
        }
        fn metadata(&self, mount: Mount, path: &str) -> crysirror_core::Result<Option<StorageMetadata>> {
            if self.0.contains_key(path) {
                return Err(crysirror_core::Error::Unsupported("test entry decode"));
            }
            Ok((!self.list(mount, path)?.is_empty()).then_some(StorageMetadata {
                is_directory: true,
                size: None,
                created_ms: None,
                modified_ms: None,
                accessed_ms: None,
            }))
        }
    }
    #[test]
    fn a_missing_file_is_optional_but_a_wrong_path_is_an_error() -> Result<()> {
        let catalog = Catalog::from([("voice/a01.ogg".into(), "voice/A01.ogg".into())]);
        assert_eq!(optional(&catalog, "voice/a01")?.as_deref(), Some("voice/A01.ogg"));
        assert_eq!(optional(&catalog, "dx/film.ngs")?, None);
        assert!(resolve(&catalog, "dx/film.ngs").is_err());
        assert!(optional(&catalog, "../film.ngs").is_err());
        Ok(())
    }
    #[test]
    fn the_catalog_does_not_decode_archive_entries() -> Result<()> {
        let files = BTreeMap::from([("CG/Bg/Sky.jpg", ""), ("CG/a.v2/b.png", ""), ("voice/a01.ogg", "")]);
        let catalog = catalog(&Scripts(files), &Cancellation::default())?;
        assert_eq!(
            catalog.into_iter().collect::<Vec<_>>(),
            [
                ("cg/a.v2/b.png".into(), "CG/a.v2/b.png".into()),
                ("cg/bg/sky.jpg".into(), "CG/Bg/Sky.jpg".into()),
                ("voice/a01.ogg".into(), "voice/a01.ogg".into()),
            ]
        );
        Ok(())
    }
    fn load(entry: &str) -> Result<Vec<(String, Module)>> {
        let files = BTreeMap::from([
            ("nss/boot.nss", "#include \"nss/menu.nss\"\n#include \"nss/gone.nss\"\nchapter main\n{\n}\n"),
            ("nss/menu.nss", "#include \"nss/gone.nss\"\nfunction Menu()\n{\n}\n"),
        ]);
        let catalog = files.keys().map(|path| (path.to_string(), path.to_string())).collect();
        let cancel = Cancellation::default();
        modules(
            Arc::new(Scripts(files)),
            Arc::new(catalog),
            "nss",
            entry,
            "shift-jis",
            BTreeSet::new(),
            &cancel,
        )
    }
    #[test]
    fn an_included_script_may_be_missing_but_not_the_entry() -> Result<()> {
        let modules: BTreeMap<_, _> = load("boot.nss")?.into_iter().collect();
        assert_eq!(modules.keys().collect::<Vec<_>>(), ["boot", "gone", "menu"]);
        assert!(modules["gone"].routines.is_empty() && modules["gone"].imports.is_empty());
        assert!(modules["menu"].routines.contains_key("Menu"));
        assert!(load("gone.nss").is_err());
        Ok(())
    }
}
