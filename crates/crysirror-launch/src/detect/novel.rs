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

pub(super) fn recognize(
    dir: &SourcePath,
    names: &[String],
    selected: Option<&str>,
) -> Result<Option<RecognitionOnly>> {
    let get = |s: &str| find(names, s).map(String::as_str);
    let selected = match selected {
        Some(s) => {
            let Some(actual) = get(s) else {
                return Ok(None);
            };
            Some(actual)
        }
        None => None,
    };
    let exe = selected.or_else(|| with_ext(names, "exe").next().map(String::as_str));
    let report = |engine, profile, executable: &str, evidence| {
        Ok(Some(RecognitionOnly {
            engine,
            profile,
            playable: false,
            executable: executable.to_owned(),
            evidence,
        }))
    };

    if let (Some(data), Some(_), Some(bin)) = (
        get("mg_data.mbl"),
        get("mg_gra.mbl"),
        get("exe.dat").or(exe),
    ) && selected.is_none_or(|n| n == bin)
        && windows_image(dir, bin)?
    {
        let bank = archive(dir, data, "ivory/mbl")?;
        if bank
            .entries()
            .iter()
            .any(|e| e.path.eq_ignore_ascii_case("MAIN.S"))
        {
            let profile = if metadata_file(dir, bin)?.metadata()?.len() <= 16 << 20 {
                crysirror_marble::Profile::from_image(&read_bounded(dir, bin, 16 << 20)?)
            } else {
                None
            };
            return report(
                "marble",
                "mbl",
                bin,
                json!({"scripts":bank.entries().len(),"volume":data,"entry":"MAIN","command_table":profile}),
            );
        }
    }

    let Some(bin) = exe else { return Ok(None) };
    if let (Some(_), Some(_), Some(scene)) = (get("libscr.dll"), get("umut.dll"), get("scene"))
        && let Some(first) = with_ext(&child(dir, scene)?, "bso").next()
    {
        let path = format!("{scene}/{first}");
        let mut magic = [0; 4];
        metadata_file(dir, &path)?.read_exact(&mut magic)?;
        return report("bruns", "bso", bin, json!({"scene":path,"header":magic}));
    }
    if let (Some(config), Some(_), Some(folder)) =
        (get("EAGLS.INI"), get("EAGLS.dll"), get("script"))
    {
        let settings = ini(dir, config)?;
        if let Some(class) = value(&settings, "ScriptClassName") {
            let files = child(dir, folder)?;
            if let (Some(idx), Some(pak)) = (
                find(&files, &format!("{class}.idx")),
                find(&files, &format!("{class}.pak")),
            ) {
                let pair = [format!("{folder}/{idx}"), format!("{folder}/{pak}")];
                for path in &pair {
                    ensure!(
                        metadata_file(dir, path)?.metadata()?.len() > 0,
                        "empty EAGLS volume"
                    );
                }
                return report(
                    "eagls",
                    "pak-idx",
                    bin,
                    json!({"scripts":pair,"title":value(&settings,"WindowTitle"),"width":value(&settings,"ScreenXsize"),"height":value(&settings,"ScreenYsize")}),
                );
            }
        }
    }
    if let Some((bin, banks)) = lc_banks(dir, names, selected)? {
        return report("lcscript", "lst76", bin, json!({"banks":banks}));
    }
    // The Marine Heart Windows build uses the SaiSys executable name.
    // No archive suffix or script grammar is implied by this evidence.
    if let Some(sai) = get("SaiSys.exe")
        && selected.is_none_or(|n| n == sai)
        && windows_image(dir, sai)?
    {
        return report(
            "saisys",
            "windows-pe",
            sai,
            json!({"signature":"PE","basis":"executable name"}),
        );
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn exe() -> Vec<u8> {
        let mut image = vec![0; 64];
        image[..2].copy_from_slice(b"MZ");
        image[60] = 64;
        image.extend(b"PE\0\0\x4c\x01");
        image
    }

    #[test]
    fn lcscript_matches_the_bank_owner_not_the_first_exe() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = SourcePath::local(tmp.path());
        for name in ["autorun.exe", "game.exe"] {
            fs::write(tmp.path().join(name), exe())?;
        }
        for bank in ["Game1", "SoundPackSEVo"] {
            fs::write(tmp.path().join(bank), b"data")?;
            fs::write(tmp.path().join(format!("{bank}.lst")), [0; 80])?;
        }
        let names = listing(&root)?;
        let report = recognize(&root, &names, None)?.unwrap();
        assert_eq!(report.executable, "game.exe");
        assert!(!report.playable);
        assert!(recognize(&root, &names, Some("autorun.exe"))?.is_none());
        // A loose script wins over the data bank. The banks still supply
        // fallback assets, and an unrelated installer never supplies a bank.
        let mut entry = Vec::new();
        for word in [1u32, 0, 0, 0, 0] {
            entry.extend(word.to_le_bytes());
        }
        fs::write(tmp.path().join("init.Snx"), entry)?;
        fs::write(tmp.path().join("GameExtras"), b"data")?;
        fs::write(tmp.path().join("GameExtras.lst"), [0; 80])?;
        let names = listing(&root)?;
        let plan =
            super::super::lcscript::detect(&root, &names, "fixture", Some("GAME.exe"))?.unwrap();
        assert_eq!(plan.project["clients"][0]["config"]["entry"], "init.Snx");
        let mut paths = plan
            .mounts
            .iter()
            .map(|m| {
                assert!(m.fallback && m.target.is_empty());
                assert_eq!(m.options["format"], "lcscript/lst");
                m.source.as_str()
            })
            .collect::<Vec<_>>();
        paths.sort();
        assert_eq!(paths, ["Game1", "SoundPackSEVo"]);
        Ok(())
    }

    #[test]
    fn saisys_name_only_requires_windows_image_and_never_executes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = SourcePath::local(tmp.path());
        let file = tmp.path().join("SAISYS.EXE");
        fs::write(&file, b"MZ")?;
        let names = listing(&root)?;
        assert!(recognize(&root, &names, None)?.is_none());
        fs::write(&file, exe())?;
        let report = recognize(&root, &names, None)?.unwrap();
        assert_eq!(report.engine, "saisys");
        assert!(!report.playable);
        Ok(())
    }
}
