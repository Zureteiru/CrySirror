// SPDX-License-Identifier: MPL-2.0
//! Early Aqua House distribution. The retail launcher is named after the
//! product, so pin the TScenario vocabulary instead of matching random SCNs.
use super::*;
use crysirror_saisys::{Config, matches_executable};

fn children(dir: &SourcePath, name: &str) -> Result<Vec<String>> {
    let child = dir.join(name).canonicalize()?;
    ensure!(
        child.starts_with(dir.canonicalize()?),
        "SaiSys folder outside installation"
    );
    listing(&child)
}

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let (Some(scn), Some(grd)) = (find(names, "scn"), find(names, "grd")) else {
        return Ok(None);
    };
    if !dir.join(scn).is_dir() || !dir.join(grd).is_dir() {
        return Ok(None);
    }
    let scripts = children(dir, scn)?;
    let graphics = children(dir, grd)?;
    for n in ["bmenu0", "bmenu1", "blogo"] {
        if find(&graphics, n).is_none() {
            return Ok(None);
        }
    }
    let Some(ext) = ["txt", "scn"].into_iter().find(|e| {
        ["main", "define2"]
            .iter()
            .all(|n| find(&scripts, &format!("{n}.{e}")).is_some())
    }) else {
        return Ok(None);
    };
    for exe in with_ext(names, "exe")
        .filter(|n| selected.is_none_or(|s| s.eq_ignore_ascii_case(n)))
        .take(32)
    {
        let file = metadata_file(dir, exe)?;
        if !(4096..=8 << 20).contains(&file.metadata()?.len()) {
            continue;
        }
        if !matches_executable(&read_bounded(dir, exe, 8 << 20)?) {
            continue;
        }
        let c = Config {
            scenarios: scn.clone(),
            graphics: grd.clone(),
            music: find(names, "midi")
                .cloned()
                .unwrap_or_else(|| "midi".into()),
            sounds: find(names, "wav").cloned().unwrap_or_else(|| "wav".into()),
            extension: ext.into(),
            executable: Some(exe.clone()),
        };
        return Ok(Some(Plan {
            engine: "saisys",
            project: project(name, [640, 480], "saisys", serde_json::to_value(c)?),
            profiles: Default::default(),
            mounts: vec![],
            evidence: vec![FileEvidence {
                path: exe.clone(),
                identity: None,
            }],
        }));
    }
    Ok(None)
}
