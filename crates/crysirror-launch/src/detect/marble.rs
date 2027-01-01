// SPDX-License-Identifier: MPL-2.0
//! The engine reads scenarios from `mg_data.mbl`, and its editor from loose
//! CP932 .S files. The archive reader takes the script key from EXE.DAT.
use super::*;
use crysirror_marble::{Config, Profile};

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let Some(bin) = find(names, "EXE.DAT") else {
        return Ok(None);
    };
    if selected.is_some_and(|n| !n.eq_ignore_ascii_case(bin)) {
        return Ok(None);
    }
    let exe = read_bounded(dir, bin, 16 << 20)?;
    let Some(profile) = Profile::from_image(&exe) else {
        return Ok(None);
    };
    let mut mounts = Vec::new();
    let data = find(names, "mg_data.mbl");
    let entry = if let Some(entry) = find(names, "MAIN.S") {
        let header = read_bounded(dir, entry, 4 << 20)?;
        ensure!(
            !header.is_empty() && !header.contains(&0),
            "Marble MAIN.S must be an editor script"
        );
        entry.clone()
    } else {
        let Some(data) = data else { return Ok(None) };
        let bank = novel::archive(dir, data, "ivory/mbl")?;
        let Some(main) = bank
            .entries()
            .iter()
            .find(|e| e.path.eq_ignore_ascii_case("MAIN.S"))
        else {
            return Ok(None);
        };
        // Opening the member fails when its key is unknown.
        bank.open(main.id, &novel::companions(dir, data))?;
        mounts.push(ArchiveMount {
            fallback: true,
            source: data.clone(),
            target: String::new(),
            options: json!({"format":"ivory/mbl"}),
        });
        main.path.clone()
    };
    for (source, target) in [
        ("mg_gra.mbl", "gra"),
        ("mg_anim.mbl", "anim"),
        ("mg_anim2.mbl", "anim2"),
        ("mg_bgm.mbl", "bgm"),
        ("mg_ogg1.mbl", "voice"),
        ("mg_se0.mbl", "se0"),
        ("mg_se1.mbl", "se"),
        ("mg_se2.mbl", "se2"),
        ("mg_mf1.mbl", "mf1"),
        ("mg_mf2.mbl", "mf2"),
    ] {
        if let Some(file) = find(names, source)
            && metadata_file(dir, file)?.metadata()?.len() > 8
        {
            mounts.push(ArchiveMount {
                fallback: false,
                source: file.clone(),
                target: target.into(),
                options: json!({"format":"ivory/mbl"}),
            });
        }
    }
    let config = Config { entry, profile };
    Ok(Some(Plan {
        engine: "Marble",
        project: project(name, [800, 600], "marble", serde_json::to_value(config)?),
        mounts,
        profiles: Default::default(),
        evidence: vec![],
    }))
}
