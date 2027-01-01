// SPDX-License-Identifier: MPL-2.0
//! Installation evidence for original VN distributions. Never execute a
//! launcher, follow its working-directory switches, or select a dummy VM.
use super::*;
use crysirror_core::state::ClientId;
use crysirror_resource::DecodeContext;
use std::io::{Read, Seek, SeekFrom};

pub(super) fn child(root: &SourcePath, folder: &str) -> Result<Vec<String>> {
    let dir = root.join(folder).canonicalize()?;
    ensure!(
        dir.starts_with(root.canonicalize()?),
        "directory outside installation"
    );
    listing(&dir)
}

fn ini(root: &SourcePath, file: &str) -> Result<String> {
    let data = read_bounded(root, file, 256 * 1024)?;
    Ok(encoding_rs::SHIFT_JIS.decode(&data).0.into_owned())
}
fn value<'a>(ini: &'a str, key: &str) -> Option<&'a str> {
    ini.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())
}

fn windows_image(dir: &SourcePath, name: &str) -> Result<bool> {
    let mut file = metadata_file(dir, name)?;
    let mut dos = [0; 64];
    if file.read_exact(&mut dos).is_err() || &dos[..2] != b"MZ" {
        return Ok(false);
    }
    let offset = u32::from_le_bytes(dos[60..].try_into()?);
    if !(64..=1 << 20).contains(&offset) {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut pe = [0; 6];
    Ok(file.read_exact(&mut pe).is_ok()
        && &pe[..4] == b"PE\0\0"
        && matches!(&pe[4..], [0x4c, 1] | [0x64, 0x86]))
}

/// Context for a volume whose directory or key is in a neighbouring file.
pub(super) fn companions(dir: &SourcePath, path: &str) -> DecodeContext {
    let mut cx = DecodeContext::new(ClientId(1));
    cx.source_name = Some(path.into());
    let root = dir.clone();
    cx.resolver = Some(std::sync::Arc::new(move |path: &str| {
        let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        let names = if folder.is_empty() {
            listing(&root)?
        } else {
            child(&root, folder)?
        };
        let file = find(&names, file).context("missing companion file")?;
        let path = if folder.is_empty() {
            file.clone()
        } else {
            format!("{folder}/{file}")
        };
        Ok(metadata_file(&root, &path)?.into_reader())
    }));
    cx
}

pub(super) fn archive(
    dir: &SourcePath,
    path: &str,
    id: &str,
) -> Result<Box<dyn crysirror_resource::Archive>> {
    let cx = companions(dir, path);
    crysirror_formats_arc::legacy_archive(id)
        .context("missing archive format")?
        .open(metadata_file(dir, path)?.into_reader(), &cx)
}

#[derive(serde::Serialize)]
pub(super) struct LcBank<'a> {
    pub file: &'a str,
    index: &'a str,
    records: u64,
}

pub(super) fn lc_banks<'a>(
    dir: &SourcePath,
    names: &'a [String],
    selected: Option<&str>,
) -> Result<Option<(&'a str, Vec<LcBank<'a>>)>> {
    let get = |s: &str| find(names, s).map(String::as_str);
    if get("SoundPackSEVo.lst").is_some() && get("SoundPackSEVo").is_some() {
        // Installers and uninstallers often sort before the actual game.
        for candidate in with_ext(names, "exe")
            .filter(|n| selected.is_none_or(|s| s.eq_ignore_ascii_case(n)))
            .take(64)
        {
            let bin = candidate.as_str();
            let Some((stem, _)) = bin.rsplit_once('.') else {
                continue;
            };
            let mut banks = Vec::new();
            for idx in with_ext(names, "lst") {
                let base = idx.rsplit_once('.').unwrap().0;
                let Some(pack) = get(base) else { continue };
                if !base
                    .to_ascii_lowercase()
                    .strip_prefix(&stem.to_ascii_lowercase())
                    .is_some_and(|s| s.bytes().all(|v| v.is_ascii_digit()))
                    && !base.eq_ignore_ascii_case("SoundPackSEVo")
                {
                    continue;
                }
                let size = metadata_file(dir, idx)?.metadata()?.len();
                if size >= 80
                    && (size - 4) % 76 == 0
                    && metadata_file(dir, pack)?.metadata()?.len() > 0
                {
                    banks.push(LcBank {
                        file: pack,
                        index: idx,
                        records: (size - 4) / 76,
                    });
                }
            }
            if banks.len() > 1 && windows_image(dir, bin)? {
                return Ok(Some((bin, banks)));
            }
        }
    }
    Ok(None)
}
