// SPDX-License-Identifier: MPL-2.0
//! An original event table and a readable boot statement are mandatory.
//! The same entry can be loose or provided by a mounted script volume.
use super::*;

fn volume(
    mounts: &mut Vec<ArchiveMount>,
    folder: &str,
    files: &[String],
    class: &str,
) -> Option<String> {
    let file = find(files, &format!("{class}.pak"))?;
    find(files, &format!("{class}.idx"))?;
    let path = format!("{folder}/{file}");
    mounts.push(ArchiveMount {
        target: folder.to_owned(),
        source: path.clone(),
        fallback: true,
        options: json!({"format":"eagls/pak"}),
    });
    Some(path)
}
pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let (Some(ini), Some(_)) = (find(names, "EAGLS.INI"), find(names, "EAGLS.dll")) else {
        return Ok(None);
    };
    if let Some(exe) = selected
        && find(names, exe).is_none()
    {
        return Ok(None);
    }
    let data = read_bounded(dir, ini, 256 * 1024)?;
    let settings = encoding_rs::SHIFT_JIS.decode(&data).0;
    let value = |key: &str| {
        settings
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim())
    };
    let script = value("HD_ScriptFolderName")
        .unwrap_or("Script")
        .trim_end_matches(['/', '\\']);
    let Some(folder) = find(names, script) else {
        return Ok(None);
    };
    let root = dir.join(folder).canonicalize()?;
    ensure!(
        root.starts_with(dir.canonicalize()?),
        "EAGLS script root escapes installation"
    );
    let files = listing(&root)?;
    const BOOT: &str = "IniScriptPri.dat";
    let mut mounts = vec![];
    let scripts = volume(
        &mut mounts,
        folder,
        &files,
        value("ScriptClassName").unwrap_or("SCPACK"),
    );
    let (entry, path, code) = if let Some(entry) = find(&files, BOOT) {
        let path = format!("{folder}/{entry}");
        let code = read_bounded(dir, &path, crysirror_eagls::MAX_EVENT)?;
        (entry.clone(), path, code)
    } else if let Some(path) = scripts {
        let bank = novel::archive(dir, &path, "eagls/pak")?;
        let Some(boot) = bank
            .entries()
            .iter()
            .find(|row| row.path.eq_ignore_ascii_case(BOOT))
        else {
            return Ok(None);
        };
        let source = bank.open(boot.id, &novel::companions(dir, &path))?;
        let code =
            crysirror_resource::io::read_all(source.as_ref(), crysirror_eagls::MAX_EVENT as u64)?;
        (boot.path.clone(), path, code)
    } else {
        return Ok(None);
    };
    crysirror_eagls::check_boot(code)?;
    for (subdir, default) in [("CG", "CGPACK"), ("Wave", "WAVEPACK")] {
        let requested = value(&format!("HD_{subdir}FolderName"))
            .unwrap_or(subdir)
            .trim_end_matches(['/', '\\']);
        let Some(actual) = find(names, requested) else {
            continue;
        };
        let class = value(&format!("{subdir}ClassName")).unwrap_or(default);
        let members = novel::child(dir, actual)?;
        volume(&mut mounts, actual, &members, class);
    }
    let dimension = |key: &str| -> Result<u32> {
        let n = value(key).context("missing EAGLS canvas size")?.parse()?;
        ensure!((200..=8192).contains(&n), "invalid EAGLS canvas size");
        Ok(n)
    };
    let canvas = [dimension("ScreenXsize")?, dimension("ScreenYsize")?];
    let cfg = crysirror_eagls::Config {
        scripts: folder.clone(),
        entry: entry.clone(),
        canvas,
    };
    Ok(Some(Plan {
        engine: "eagls",
        project: project(
            value("WindowTitle").unwrap_or(name),
            canvas,
            "eagls",
            serde_json::to_value(cfg)?,
        ),
        profiles: Default::default(),
        mounts,
        evidence: vec![
            FileEvidence {
                path: ini.clone(),
                identity: None,
            },
            FileEvidence {
                path,
                identity: None,
            },
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn event_plan_requires_a_readable_entrypoint() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let folder = root.join("sCript");
        fs::create_dir(&folder)?;
        fs::write(root.join("eg.exe"), b"")?;
        fs::write(root.join("EAGLS.dll"), b"")?;
        let settings = "WindowTitle=テスト\r\nScreenXsize=1024\r\nScreenYsize=768\r\nHD_ScriptFolderName=SCRIPT\\\r\n";
        fs::write(
            root.join("eagls.ini"),
            encoding_rs::SHIFT_JIS.encode(settings).0,
        )?;
        let source = SourcePath::local(root);
        let names = listing(&source)?;
        let launch = || detect(&source, &names, "test", Some("eg.exe"));
        assert!(launch()?.is_none());
        let file = folder.join("iniscriptpri.DAT");
        let mut event = vec![0u8; 3600];
        event.extend_from_slice(b"5()\n%");
        fs::write(&file, &event)?;
        assert!(launch().is_err());
        event[3600] = b'3';
        fs::write(&file, &event)?;
        let plan = launch()?.context("missing EAGLS plan")?;
        assert_eq!(plan.project["name"], "テスト");
        let config: crysirror_eagls::Config =
            serde_json::from_value(plan.project["clients"][0]["config"].clone())?;
        assert_eq!(config.canvas, [1024, 768]);
        assert_eq!(config.entry, "iniscriptpri.DAT");
        assert_eq!(config.scripts, "sCript");
        assert!(plan.mounts.is_empty());
        fs::write(folder.join("scpack.PAK"), b"unused")?;
        assert!(launch()?.unwrap().mounts.is_empty());
        fs::write(folder.join("scpack.IdX"), b"unused")?;
        let overlay = launch()?.unwrap();
        assert_eq!(overlay.mounts.len(), 1);
        assert_eq!(overlay.mounts[0].source, "sCript/scpack.PAK");
        assert_eq!(overlay.mounts[0].target, "sCript");
        assert!(overlay.mounts[0].fallback);
        assert!(detect(&source, &names, "test", Some("missing.exe"))?.is_none());
        Ok(())
    }
}
