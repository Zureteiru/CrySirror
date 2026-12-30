// SPDX-License-Identifier: MPL-2.0
//! Whale has generic .dat filenames. Require independent evidence from the
//! plugin set and the installed THOR container or a loose Whale scenario.
use super::*;
use std::io::Read;

fn child_names(
    dir: &SourcePath,
    names: &[String],
    wanted: &str,
) -> Result<Option<(String, Vec<String>)>> {
    let Some(name) = find(names, wanted) else {
        return Ok(None);
    };
    if !dir.join(name).is_dir() {
        return Ok(None);
    }
    let child = dir.join(name).canonicalize()?;
    ensure!(
        child.starts_with(dir.canonicalize()?),
        "Whale folder escapes game"
    );
    Ok(Some((name.clone(), listing(&child)?)))
}

fn canvas(dir: &SourcePath, names: &[String]) -> Result<Option<[u32; 2]>> {
    let Some((folder, movies)) = child_names(dir, names, "mv")? else {
        return Ok(None);
    };
    for name in ["OP_L.dat", "OP.dat"] {
        let Some(movie) = find(&movies, name) else {
            continue;
        };
        let mut file = metadata_file(dir, &format!("{folder}/{movie}"))?;
        let mut h = [0; 44];
        if file.read_exact(&mut h).is_err() || !h.starts_with(b"THOR") || &h[12..16] != b"fmt " {
            continue;
        }
        let word = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let size = [word(28), word(32)];
        let len = 44 + u64::from(word(40));
        if word(16) == 20
            && size.iter().all(|x| (1..=8192).contains(x))
            && u64::from_le_bytes(h[4..12].try_into()?).checked_add(len)
                == Some(file.metadata()?.len())
        {
            return Ok(Some(size));
        }
    }
    Ok(None)
}

pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let mut profiles = std::collections::BTreeMap::new();
    let mut mounts = Vec::new();
    let (entry, size) = if let Some((folder, script)) = child_names(dir, names, "script")?
        && let Some(file) = find(&script, "0.txt")
        && let path = format!("{folder}/{file}")
        && crysirror_whale::recognizes(&read_bounded(dir, &path, 16 << 20)?).unwrap_or(false)
    {
        (path, canvas(dir, names)?.unwrap_or([1280, 720]))
    } else {
        let (Some(script), Some(_)) = (find(names, "script.dat"), find(names, "arc0.dat")) else {
            return Ok(None);
        };
        let Some((_, plugins)) = child_names(dir, names, "plugin")? else {
            return Ok(None);
        };
        if !["TheoraLib.dll", "wuvorbis.dll", "bregexp.dll"]
            .iter()
            .all(|p| find(&plugins, p).is_some())
        {
            return Ok(None);
        }
        let Some(size) = canvas(dir, names)? else {
            return Ok(None);
        };
        // Only pass a companion path through the profile. The caller can
        // supply a large catalog without raising the shared profile limit.
        let options = if let Some(path) = find(names, "whale.lst") {
            json!({"catalog":path})
        } else if let Some(path) = find(names, "whale-files.txt") {
            json!({"path_list":path})
        } else {
            json!({"file_names":["script/0.txt","script/1.txt"]})
        };
        profiles.insert("whale".into(), json!({"parameters":{"whale/dat":options}}));
        let volumes = with_ext(names, "dat").filter(|n| {
            let folded = n.to_ascii_lowercase();
            folded
                .strip_prefix("arc")
                .and_then(|s| s.strip_suffix(".dat"))
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
        });
        for (i, volume) in std::iter::once(script.as_str())
            .chain(volumes.map(|v| v.as_str()))
            .enumerate()
        {
            ensure!(i < 64, "Whale volume budget");
            mounts.push(ArchiveMount {
                source: volume.to_owned(),
                target: format!("__whale/{i}"),
                fallback: false,
                options: json!({"format":"whale/dat","profile":"whale"}),
            });
        }
        ("__whale/0/script/0.txt".to_owned(), size)
    };
    Ok(Some(Plan {
        engine: "Whale",
        project: project(
            name,
            size,
            "whale",
            json!({"entry":entry,"canvas":size,"volumes":mounts.len()}),
        ),
        mounts,
        profiles,
        evidence: vec![],
    }))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn loose_scenario_requires_whale_syntax() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = SourcePath::local(tmp.path());
        let s = tmp.path().join("Script");
        fs::create_dir(&s)?;
        let names = listing(&dir)?;
        fs::write(s.join("0.txt"), "unrelated")?;
        assert!(detect(&dir, &names, "fixture")?.is_none());
        fs::write(s.join("0.txt"), "SELECT \"one,*first\"\n*first\nend")?;
        let plan = detect(&dir, &names, "fixture")?.unwrap();
        assert!(plan.mounts.is_empty());
        assert_eq!(
            plan.project["clients"][0]["config"]["entry"],
            "Script/0.txt"
        );
        Ok(())
    }
    #[test]
    fn dat_alone_is_not_an_identity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = SourcePath::local(tmp.path());
        for name in ["plugin", "mv"] {
            fs::create_dir(tmp.path().join(name))?
        }
        for name in [
            "Script.dat",
            "ARC0.DAT",
            "arc2.dat",
            "arc_other.dat",
            "plugin/TheoraLib.dll",
            "plugin/wuvorbis.dll",
            "plugin/bregexp.dll",
        ] {
            fs::write(tmp.path().join(name), [])?;
        }
        let names = listing(&dir)?;
        assert!(detect(&dir, &names, "fixture")?.is_none());
        let mut data = vec![0u8; 48];
        data[..4].copy_from_slice(b"THOR");
        data[4] = 4;
        data[12..16].copy_from_slice(b"fmt ");
        data[16] = 20;
        data[28..32].copy_from_slice(&1920u32.to_le_bytes());
        data[32..36].copy_from_slice(&1080u32.to_le_bytes());
        data[44..].copy_from_slice(b"OggS");
        fs::write(tmp.path().join("mv/op.dat"), &data)?;
        let plan = detect(&dir, &names, "fixture")?.unwrap();
        assert_eq!(plan.project["canvas"], json!([1920, 1080]));
        assert_eq!(
            plan.mounts
                .iter()
                .map(|m| m.source.as_str())
                .collect::<Vec<_>>(),
            ["Script.dat", "ARC0.DAT", "arc2.dat"]
        );
        data[4] = 255;
        fs::write(tmp.path().join("mv/op.dat"), data)?;
        assert!(detect(&dir, &names, "fixture")?.is_none());
        Ok(())
    }
}
