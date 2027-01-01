// SPDX-License-Identifier: MPL-2.0
//! Match the startup definition in the same logical scene the VM will read.
use super::*;

fn resource(root: &SourcePath, path: &str, limit: u64) -> Result<Vec<u8>> {
    let source = metadata_file(root, path)?.into_reader();
    let reader = crysirror_formats_arc::protected::open("bruns", path, source, limit, &|| Ok(()))?;
    crysirror_resource::io::read_all(reader.as_ref(), limit)
}

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let Some(scene) = find(names, "scene") else {
        return Ok(None);
    };
    if find(names, "libscr.dll").is_none()
        || find(names, "umut.dll").is_none()
        || selected.is_some_and(|n| find(names, n).is_none())
        || !dir.join(scene).is_dir()
    {
        return Ok(None);
    }
    let root = dir.join(scene).canonicalize()?;
    ensure!(
        root.starts_with(dir.canonicalize()?),
        "Bruns scene directory outside installation"
    );
    let files = listing(&root)?;
    if !files.iter().any(|n| n == "bruns0000.bso") {
        return Ok(None);
    }
    let path = format!("{scene}/bruns0000.bso");
    if metadata_file(dir, &path)?.metadata()?.len() <= 4 {
        return Ok(None);
    }
    let data = resource(dir, &path, 8 << 20)?;
    if !crysirror_bruns::entry_available(&data, 0)? {
        return Ok(None);
    }
    let mut evidence = vec![FileEvidence {
        path,
        identity: None,
    }];
    let mut settings = None;
    if let Some(args) = find(names, "args.txt") {
        let data = read_bounded(dir, args, 64 << 10)?;
        // A .cfg named by the launcher must be a direct child of the
        // installation. Never apply native workdir/loadpath directives.
        if let Some(file) = String::from_utf8_lossy(&data)
            .lines()
            .map(str::trim)
            .find(|s| s.to_ascii_lowercase().ends_with(".cfg"))
        {
            let file = find(names, file).context("Bruns launcher configuration is missing")?;
            settings = Some(resource(dir, file, 1 << 20)?);
            for entry in [args, file] {
                evidence.push(FileEvidence {
                    path: entry.to_owned(),
                    identity: None,
                });
            }
        }
    }
    let mut cfg = crysirror_bruns::Config::from_settings(scene.to_owned(), settings.as_deref())?;
    // 52OKZ100 startup 0x20c40 calls the system scene mapper at 0x25440
    // with index 0 (9010). User program zero begins after title selection.
    if cfg.scene == 0
        && files.iter().any(|n| n == "bruns9010.bso")
        && files.iter().any(|n| n == "bruns9000.bso")
    {
        cfg.scene = 9010;
    }
    if cfg.scene != 0 {
        let path = format!("{scene}/bruns{:04}.bso", cfg.scene);
        let entry = resource(dir, &path, 8 << 20)?;
        ensure!(
            crysirror_bruns::entry_available(&entry, 0)?,
            "Bruns system startup lacks set 0"
        );
        evidence.push(FileEvidence {
            path,
            identity: None,
        });
    }
    let canvas = cfg.canvas;
    Ok(Some(Plan {
        engine: "bruns",
        project: project(name, canvas, "bruns", serde_json::to_value(cfg)?),
        profiles: Default::default(),
        mounts: Vec::new(),
        evidence,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn plain_entry_with_named_configuration() -> Result<()> {
        let game = tempfile::tempdir()?;
        let root = game.path();
        fs::create_dir(root.join("scene"))?;
        for file in ["libscr.dll", "umut.dll", "main.exe"] {
            fs::write(root.join(file), b"")?;
        }
        fs::write(root.join("args.txt"), b"-workdir\r\n.\r\ntest.cfg\r\n")?;
        fs::write(
            root.join("test.cfg"),
            b"(:window (:window-width 1280) (:window-height 720))",
        )?;
        let path = root.join("scene/bruns0000.bso");
        fs::write(&path, b"(a3:define-set (0 0) (a3:return))")?;
        let dir = SourcePath::local(root);
        let names = listing(&dir)?;
        let find_plan = || detect(&dir, &names, "test", Some("main.exe"));
        let plan = find_plan()?.context("plain scene")?;
        assert_eq!(plan.project["canvas"], serde_json::json!([1280, 720]));
        assert_eq!(plan.engine, "bruns");
        assert!(detect(&dir, &names, "test", Some("other.exe"))?.is_none());
        fs::write(
            root.join("scene/bruns9010.bso"),
            b"(a3:define-set (0 0)(a3:jump 9000))",
        )?;
        fs::write(
            root.join("scene/bruns9000.bso"),
            b"(a3:define-set (0 0)(a3:return))",
        )?;
        let system = find_plan()?.context("system startup")?;
        assert!(
            system
                .evidence
                .iter()
                .any(|f| f.path == "scene/bruns9010.bso")
        );
        fs::write(root.join("scene/bruns9010.bso"), b"(a3:define-set (1 0))")?;
        assert!(find_plan().is_err());
        fs::write(root.join("args.txt"), b"../test.cfg")?;
        assert!(find_plan().is_err());
        for data in ["EENZ", "EENC", "(a3:define-set (1 0))"] {
            fs::write(&path, data)?;
            assert!(find_plan()?.is_none());
        }
        Ok(())
    }
}
