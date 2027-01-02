// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{
    path::{Mount, VfsPath},
    service::AssetReader,
    state::ClientId,
};
use crysirror_resource::DecodeContext;
use std::{
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};

struct Reader(Mutex<crate::source_path::SourceFile>);
impl AssetReader for Reader {
    fn len(&self) -> crysirror_core::Result<u64> {
        self.0
            .lock()
            .map_err(|_| crysirror_core::Error::Invalid("PACKDAT reader lock"))?
            .metadata()
            .map(|m| m.len())
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let mut file = self
            .0
            .lock()
            .map_err(|_| crysirror_core::Error::Invalid("PACKDAT reader lock"))?;
        file.seek(SeekFrom::Start(at))
            .and_then(|_| file.read(out))
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
}

const BANKS: &[&str] = &["script", "bmp", "chara", "system", "voice", "bgm", "se"];
pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    if BANKS
        .iter()
        .any(|b| find(names, &format!("{b}.dat")).is_none())
    {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let format = crysirror_formats_arc::legacy_archive("system-epsilon/packdat")
        .context("PACKDAT reader unavailable")?;
    let context = DecodeContext::new(ClientId(1));
    let mut assets = std::collections::BTreeMap::new();
    let mut mounts = Vec::new();
    let mut verified = false;
    for bank in BANKS {
        let Some(file) = find(names, &format!("{bank}.dat")) else {
            continue;
        };
        let full = root.join(file).canonicalize()?;
        ensure!(
            full.starts_with(&root),
            "PACKDAT bank escapes selected game"
        );
        if !full.is_file() {
            return Ok(None);
        }
        let source = Arc::new(Reader(Mutex::new(crate::source_path::SourceFile::open(
            full,
        )?)));
        if format.probe(source.as_ref())?.confidence == 0 {
            return Ok(None);
        }
        let archive = format.open(source, &context)?;
        for entry in archive.entries() {
            let path = entry.path.replace('\\', "/");
            let logical = VfsPath::new(Mount::Asset, &path)?
                .relative()
                .to_ascii_lowercase();
            ensure!(!logical.contains('/'), "PACKDAT nested entry");
            ensure!(assets.len() < 200_000, "PACKDAT asset catalog budget");
            ensure!(
                assets
                    .insert(format!("{bank}/{logical}"), format!("{bank}/{path}"))
                    .is_none(),
                "PACKDAT duplicate case-insensitive resource in {bank}: {logical}"
            );

            crysirror_packdat::validate_entry(
                archive.entry_metadata(entry.id)["flags"]
                    .as_u64()
                    .context("missing PACKDAT flags")?,
                entry.stored_size,
                entry.size,
            )?;
            if *bank == "script" && logical == "start.s" {
                let source = archive.open(entry.id, &context)?;
                let bytes = crysirror_resource::read_all(source.as_ref(), 8388608)?;
                verified = crysirror_packdat::read("start.s", &bytes, 0)?.op == 2;
            }
        }
        mounts.push(ArchiveMount {
            fallback: false,
            source: file.clone(),
            target: (*bank).into(),
            options: json!({"format":"system-epsilon/packdat"}),
        });
    }
    if !verified || !assets.contains_key("system/title_bg_trial.bmp") {
        return Ok(None);
    }
    // This build maps the read-only face tables at their file offsets.
    let mut faces = std::collections::BTreeMap::new();
    for exe in names
        .iter()
        .filter(|n| n.to_ascii_lowercase().ends_with(".exe"))
    {
        let full = root.join(exe).canonicalize()?;
        if !full.starts_with(&root) || !full.is_file() {
            continue;
        }
        let mut f = crate::source_path::SourceFile::open(full)?;
        if f.metadata()?.len() != 913408 {
            continue;
        }
        let mut data = vec![0; 913408];
        f.read_exact(&mut data)?;
        if data.get(0x9ddf4..0x9ddfc) != Some(b"PACKDAT.") {
            continue;
        }
        for (i, ptr) in data[0x9e268..0x9e688].chunks_exact(4).enumerate() {
            let Some(at) = u32::from_le_bytes(ptr.try_into()?).checked_sub(0x400000) else {
                continue;
            };
            let Some(bytes) = data.get(at as usize..).and_then(|v| v.get(..32)) else {
                continue;
            };
            let Some(end) = bytes.iter().position(|b| *b == 0) else {
                continue;
            };
            let name = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
            if !assets.contains_key(&format!("chara/{name}")) {
                continue;
            }
            let rect: [i32; 4] = std::array::from_fn(|j| {
                let at = 0x9e838 + i * 8 + j * 2;
                u16::from_le_bytes([data[at], data[at + 1]]) as i32
            });
            if rect[2] > 0 && rect[3] > 0 {
                faces.insert(name, rect);
            }
        }
        break;
    }
    if faces.is_empty() {
        return Ok(None);
    }
    Ok(Some(Plan {
        engine: "PACKDAT",
        project: project(
            name,
            [800, 600],
            "packdat",
            json!({"assets":assets,"faces":faces}),
        ),
        profiles: std::collections::BTreeMap::from([(
            "packdat".into(),
            json!({"limits":{"max_entry_size":256u64*1024*1024}}),
        )]),
        mounts,
        evidence: Vec::new(),
    }))
}
