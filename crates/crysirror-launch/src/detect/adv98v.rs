// SPDX-License-Identifier: MPL-2.0
//! Select PC-98 floppy sets by boot files or a matching HH installer volume.
use super::*;
use crysirror_adv98v::{
    Config, ENGINE_ID,
    adapter::{BOOT, OVERLAY, check_version},
    fdi::{Fat12Disk, MAX_IMAGE_BYTES},
};

fn inside(root: &SourcePath, file: &SourcePath) -> Result<SourcePath> {
    let actual = file.canonicalize()?;
    ensure!(
        actual.starts_with(root.canonicalize()?),
        "ADV98V source escapes game folder"
    );
    Ok(actual)
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let plan = |disks: Vec<String>| -> Result<Option<Plan>> {
        Ok(Some(Plan {
            engine: "ADV98V",
            project: project(
                name,
                [640, 400],
                ENGINE_ID,
                serde_json::to_value(Config { disks })?,
            ),
            mounts: vec![],
            evidence: vec![],
            profiles: Default::default(),
        }))
    };
    if let Some(folder) = find(names, "adv98v").filter(|p| dir.join(p).is_dir()) {
        let root = inside(dir, &dir.join(folder))?;
        let files = listing(&root)?;
        if let (Some(ini), Some(overlay)) = (find(&files, "adv98v.ini"), find(&files, "adv98v.ovl"))
        {
            let boot = inside(dir, &root.join(ini))?;
            ensure!(
                inside(dir, &root.join(overlay))?.is_file(),
                "missing ADV98V.OVL"
            );
            ensure!(
                boot.metadata()?.len() <= MAX_IMAGE_BYTES as u64,
                "ADV98V.INI too large"
            );
            check_version(&boot.read()?)?;
            return plan(vec![]);
        }
    }
    let mut disks = Vec::new();
    let mut boot = None;
    let mut bytes = 0;
    let mut installer = None;
    for file in ["fdi", "d88", "hdm", "xdf"]
        .into_iter()
        .flat_map(|ext| with_ext(names, ext))
        .take(27)
    {
        let path = inside(dir, &dir.join(file))?;
        let size = path.metadata()?.len();
        if !path.is_file() || size > MAX_IMAGE_BYTES as u64 {
            continue;
        }
        bytes += size;
        ensure!(bytes <= 64 << 20, "FDI set exceeds 64 MiB");
        let Ok(disk) = Fat12Disk::from_image(file, path.read()?) else {
            continue;
        };
        if disk.contains(BOOT) && disk.contains(OVERLAY) {
            check_version(&disk.read(BOOT)?.context("missing ADV98V.INI")?)?;
            ensure!(boot.is_none(), "multiple ADV98V boot disks in one folder");
            boot = Some(file.clone());
        }
        if let Some((base, n)) =
            crysirror_adv98v::vfs::installation(&disk).map_err(anyhow::Error::msg)?
        {
            let data = disk
                .read(&format!("{base}.HH0"))?
                .context("missing first HH volume")?;
            let mut entries = crysirror_adv98v::hh::Entries::open(&data)?;
            let mut budget = 16 << 20;
            let (mut ini, mut overlay) = (false, false);
            for _ in 0..128 {
                let Some((path, bytes)) = entries.next_file(&mut budget)? else {
                    break;
                };
                if path == format!("{base}.OVL") {
                    overlay = true
                }
                if path == format!("{base}.INI") {
                    check_version(&bytes)?;
                    ini = true
                }
                if overlay && ini {
                    break;
                }
            }
            if overlay && ini {
                ensure!(boot.is_none(), "multiple ADV98V installations");
                boot = Some(file.clone());
                installer = Some((base, n));
            }
        }
        disks.push((disk.volume_label.clone(), file.clone(), disk));
    }
    let Some(first) = boot else { return Ok(None) };
    ensure!(disks.len() <= 26, "too many ADV98V drives");
    if let Some((base, n)) = installer {
        let mut selected = Vec::new();
        for i in 0..n {
            let name = format!("{base}.HH{i}");
            let mut candidates = disks.iter().filter(|(_, _, d)| d.contains(&name));
            let (_, path, _) = candidates
                .next()
                .with_context(|| format!("missing ADV98V volume {name}"))?;
            ensure!(
                candidates.next().is_none(),
                "duplicate ADV98V volume {name}"
            );
            if !selected.contains(path) {
                selected.push(path.clone());
            }
        }
        return plan(selected);
    }
    disks.sort_by_key(|(label, path, _)| {
        (
            *path != first,
            label.to_ascii_uppercase(),
            path.to_ascii_uppercase(),
        )
    });
    plan(disks.into_iter().map(|(_, file, _)| file).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adv98v_requires_matching_scenario_and_overlay() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dir = root.join("adv98v");
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("adv98v.ini"), b"Adv98V  Version 1.70.47")?;
        assert!(super::super::detect(root).is_err());
        std::fs::write(dir.join("Adv98V.OVL"), b"MZ")?;
        let plan = super::super::detect(root)?;
        assert_eq!(plan.project["clients"][0]["adapter"], "adv98v");
        assert_eq!(plan.project["canvas"], json!([640, 400]));
        std::fs::write(dir.join("adv98v.ini"), b"unrecognized")?;
        assert!(super::super::detect(root).is_err());
        Ok(())
    }
}
