// SPDX-License-Identifier: MPL-2.0
//! Archive extensions and publisher names alone are not script signatures.
use super::*;
use crate::source_path::SourceFile;
use crysirror_adv_machines::{Config, NEKO_HEADER, PJ_HEADER};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, io::read_exact_at};

fn prefix(r: &dyn AssetReader, n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0; n.min(r.len()?.min(1024) as usize)];
    read_exact_at(r, 0, &mut b)?;
    Ok(b)
}
fn at(root: &SourcePath, file: &str, n: usize) -> Result<Vec<u8>> {
    let path = root.join(file).canonicalize()?;
    ensure!(
        path.starts_with(root) && path.is_file(),
        "invalid ADV source"
    );
    prefix(&*SourceFile::open(path)?.into_reader(), n)
}

fn plan(title: &str, engine: &'static str, id: &str, c: Config, mounts: Vec<ArchiveMount>) -> Plan {
    Plan {
        engine,
        project: project(title, c.canvas, id, json!(c)),
        mounts,
        evidence: vec![],
        profiles: Default::default(),
    }
}
pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    title: &str,
    entry: Option<&str>,
) -> Result<Option<Plan>> {
    if !names.iter().any(|n| {
        matches!(
            n.rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "bin" | "dat" | "pak" | "script" | "txt"
        )
    }) {
        return Ok(None);
    }
    let root = dir.canonicalize()?;
    let mut c = Config {
        entry: String::new(),
        text: None,
        names: None,
        roots: vec![],
        canvas: [800, 600],
    };
    let mut pj = vec![];
    let mut neko = vec![];
    let mut volumes = vec![];
    let mut loose = names.to_vec();
    if let Some(sub) = find(names, "script") {
        let folder = root.join(sub);
        if folder.is_dir() && folder.canonicalize()?.starts_with(&root) {
            loose.extend(listing(&folder)?.into_iter().map(|f| format!("{sub}/{f}")));
        }
    }
    for f in with_ext(&loose, "bin")
        .chain(with_ext(&loose, "dat"))
        .chain(with_ext(&loose, "txt"))
        .chain(with_ext(names, "pak"))
    {
        if !root.join(f).is_file() {
            continue;
        }
        let Ok(header) = at(&root, f, 36) else {
            continue;
        };
        if !f.contains('/')
            && (header.starts_with(b"GAMEDAT PACK")
                || header.starts_with(b"GAMEDAT PAC2")
                || header.starts_with(b"NEKOPACK4A"))
        {
            volumes.push((f.clone(), header.starts_with(b"NEKOPACK4A")));
        }
        if header.starts_with(NEKO_HEADER) {
            neko.push(f.clone())
        }
        if header.starts_with(PJ_HEADER) {
            pj.push(f.clone())
        }
    }
    let mut pm = vec![];
    let mut nm = vec![];
    let mut tables = loose;
    let mut init = None;
    let mut candidates = vec![];
    let cx = DecodeContext::new(ClientId(1));
    for (file, is_neko) in volumes {
        let (mounts, format, source) = if is_neko {
            (&mut nm, "nekopack/nekopack4", &mut neko)
        } else {
            (&mut pm, "pajamas/gamedat", &mut pj)
        };
        let decoder =
            crysirror_formats_arc::legacy_archive(format).context("missing ADV archive decoder")?;
        let volume = decoder.open(
            SourceFile::open(root.join(&file).canonicalize()?)?.into_reader(),
            &cx,
        )?;
        let pack = file.rsplit_once('.').unwrap().0.to_ascii_lowercase();
        let target = if is_neko {
            format!("__neko/{pack}")
        } else {
            format!("__adv/{}", mounts.len())
        };
        for item in volume.entries() {
            let short = item
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let path = format!("{target}/{}", item.path.replace('\\', "/"));
            if format == "pajamas/gamedat" {
                if short == "graphic.bin" && item.size >= 16 {
                    let head = prefix(&*volume.open(item.id, &cx)?, 16)?;
                    if head.starts_with(b"PJGraphicDef") && head.len() == 16 {
                        let count = u32::from_le_bytes(head[12..].try_into().unwrap());
                        // The extended directory goes with the 1280x720 placement table.
                        if count > 0 && item.size == 16 + u64::from(count) * 5752 {
                            c.canvas = [1280, 720];
                        }
                    }
                }
                if matches!(short.as_str(), "scenario.dat" | "dlscenario.dat")
                    && item.size <= 64 << 20
                    && prefix(&*volume.open(item.id, &cx)?, 12)?.starts_with(PJ_HEADER)
                {
                    source.push(path);
                } else if matches!(
                    short.as_str(),
                    "textdata.bin"
                        | "textdata.dat"
                        | "filename.dat"
                        | "filename.bin"
                        | "dltextdata.bin"
                        | "dltextdata.dat"
                        | "dlfilename.dat"
                ) {
                    tables.push(path);
                }
            } else if pack == "cfg" && short == "init.ini" && item.size <= 1 << 20 {
                init = Some(crysirror_resource::io::read_all(
                    &*volume.open(item.id, &cx)?,
                    1 << 20,
                )?);
            } else if item.size <= 64 << 20 && (short.ends_with(".bin") || short.ends_with(".txt"))
            {
                candidates.push((path, item.id));
            }
        }
        mounts.push(ArchiveMount {
            source: file.clone(),
            target,
            fallback: false,
            options: json!({"format":format}),
        });
    }
    if let Some(script) = pj
        .iter()
        .find(|n| entry.is_some_and(|e| n.eq_ignore_ascii_case(e)))
        .or_else(|| pj.iter().find(|f| f.eq_ignore_ascii_case("scenario.dat")))
        .or(pj.first())
    {
        let lookup = |keys: &[&str]| {
            tables
                .iter()
                .find(|path| {
                    keys.iter().any(|key| {
                        path.rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .eq_ignore_ascii_case(key)
                    })
                })
                .cloned()
        };
        c.entry = script.clone();
        if script.to_ascii_lowercase().ends_with("dlscenario.dat") {
            c.text = lookup(&["dltextdata.dat", "dltextdata.bin"]);
            c.names = lookup(&["dlfilename.dat"]);
        } else {
            c.text = lookup(&["textdata.dat", "textdata.bin"]);
            c.names = lookup(&["filename.dat", "filename.bin"]);
        }
        c.roots = pm.iter().map(|m| m.target.clone()).collect();
        return Ok(Some(plan(title, "Pajamas", "pajamas", c, pm)));
    }
    let pick = |mut scripts: Vec<String>| -> Result<String> {
        if let Some(name) = entry
            && let Some(found) = scripts.iter().find(|s| s.eq_ignore_ascii_case(name))
        {
            return Ok(found.clone());
        }
        ensure!(
            scripts.len() == 1,
            "multiple ADV scripts with no unique entry; select a loose script file"
        );
        Ok(scripts.remove(0))
    };
    if !candidates.is_empty() {
        // A pack represents a directory. Script references use that directory,
        // including nested episode paths. Do not assume .txt means plain text.
        let ini = init
            .as_ref()
            .map(|b| encoding_rs::SHIFT_JIS.decode(b).0)
            .unwrap_or_default();
        let setting = |key: &str| {
            ini.lines().find_map(|l| {
                let mut fields = l.split_whitespace();
                fields
                    .next()?
                    .eq_ignore_ascii_case(key)
                    .then(|| fields.next())
                    .flatten()
            })
        };
        if let (Some(w), Some(h)) = (setting("WindowWidth"), setting("WindowHeight")) {
            if let (Ok(x), Ok(y)) = (w.parse::<u32>(), h.parse::<u32>()) {
                if (320..=8192).contains(&x) && (200..=8192).contains(&y) {
                    c.canvas = [x, y];
                }
            }
        }
        let mut selected: Option<String> = None;
        // Earlier scenario packs number episode directories from 00 and
        // individual scenes from 000_000. Require an unambiguous origin.
        if selected.is_none()
            && setting("MsgWinFilename").is_some()
            && setting("FirstFlow").is_none()
        {
            let mut origins = candidates.iter().map(|(p, _)| p).filter(|p| {
                let p = p.to_ascii_lowercase();
                p.starts_with("__neko/scr/00.") && p.ends_with("_000_000.txt")
            });
            if let Some(p) = origins.next()
                && origins.next().is_none()
            {
                selected = Some(p.clone())
            }
        }
        let decoder = crysirror_formats_arc::legacy_archive("nekopack/nekopack4")
            .context("missing Neko decoder")?;
        for m in &nm {
            let mut found = candidates
                .iter()
                .filter(|(p, _)| {
                    p.starts_with(&format!("{}/", m.target))
                        && selected.as_ref().is_none_or(|s| p.eq_ignore_ascii_case(s))
                })
                .peekable();
            if found.peek().is_none() {
                continue;
            }
            let volume = decoder.open(
                SourceFile::open(root.join(&m.source).canonicalize()?)?.into_reader(),
                &cx,
            )?;
            for (path, id) in found {
                if neko.len() >= 2 {
                    break;
                }
                if prefix(&*volume.open(*id, &cx)?, NEKO_HEADER.len())? == NEKO_HEADER {
                    neko.push(path.clone());
                }
            }
        }
    }
    if !neko.is_empty() {
        c.entry = pick(neko)?;
        c.roots = vec!["__neko".into()];
        return Ok(Some(plan(title, "NekoSDK", "nekosdk", c, nm)));
    }
    Ok(None)
}
