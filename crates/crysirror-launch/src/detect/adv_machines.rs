// SPDX-License-Identifier: MPL-2.0
//! Archive extensions and publisher names alone are not script signatures.
use super::*;
use crate::source_path::SourceFile;
use crysirror_adv_machines::{Config, PJ_HEADER};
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
            && (header.starts_with(b"GAMEDAT PACK") || header.starts_with(b"GAMEDAT PAC2"))
        {
            volumes.push(f.clone());
        }
        if header.starts_with(PJ_HEADER) {
            pj.push(f.clone())
        }
    }
    let mut pm = vec![];
    let mut tables = loose;
    let cx = DecodeContext::new(ClientId(1));
    for file in volumes {
        let (mounts, format, source) = (&mut pm, "pajamas/gamedat", &mut pj);
        let decoder =
            crysirror_formats_arc::legacy_archive(format).context("missing ADV archive decoder")?;
        let volume = decoder.open(
            SourceFile::open(root.join(&file).canonicalize()?)?.into_reader(),
            &cx,
        )?;
        let target = format!("__adv/{}", mounts.len());
        for item in volume.entries() {
            let short = item
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let path = format!("{target}/{}", item.path.replace('\\', "/"));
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
    Ok(None)
}
