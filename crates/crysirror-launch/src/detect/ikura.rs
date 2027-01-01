// SPDX-License-Identifier: MPL-2.0
//! Ikura GDL. Validate the startup script as well as the directory records.
use super::*;
use crysirror_core::state::ClientId;
use crysirror_resource::DecodeContext;

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let (Some(isf), Some(_)) = (find(names, "ISF"), find(names, "GGD")) else {
        return Ok(None);
    };
    for suf in with_ext(names, "suf") {
        let stem = suf.rsplit_once('.').unwrap().0;
        let Some(bin) = find(names, &format!("{stem}.exe")) else {
            continue;
        };
        if selected.is_some_and(|s| !s.eq_ignore_ascii_case(bin)) {
            continue;
        }
        let bytes = read_bounded(dir, suf, 256 << 10)?;
        let settings = encoding_rs::SHIFT_JIS.decode(&bytes).0;
        if !settings.starts_with("[StartUpInfo]") {
            continue;
        }
        let title = settings
            .lines()
            .find_map(|line| line.strip_prefix("TITLE="))
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some(isf.clone());
        let bank = crysirror_formats_arc::legacy_archive("ikura/drs")
            .context("Ikura DRS reader unavailable")?
            .open(metadata_file(dir, isf)?.into_reader(), &cx)?;
        let Some(start) = bank
            .entries()
            .iter()
            .find(|e| e.path.eq_ignore_ascii_case("START.ISF"))
        else {
            continue;
        };
        let entry = bank.open(start.id, &cx)?;
        crysirror_ikura::validate_entry(entry.as_ref())?;
        let mut mounts = Vec::new();
        // F0 can select alternate banks. Extensionless names alone never
        // qualify a volume: validate member ranges with the shared reader.
        let reader = crysirror_formats_arc::legacy_archive("ikura/drs")
            .context("Ikura DRS reader unavailable")?;
        for source in names {
            if source.is_empty()
                || source.len() > 12
                || !source
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                continue;
            }
            let target = source.to_ascii_lowercase();
            if target != "isf" {
                let Ok(file) = metadata_file(dir, source) else {
                    continue;
                };
                cx.source_name = Some(source.clone());
                match reader.open(file.into_reader(), &cx) {
                    Ok(volume) if !volume.entries().is_empty() => {}
                    _ if target == "ggd" => bail!("invalid Ikura GGD directory"),
                    _ => continue,
                }
            }
            mounts.push(ArchiveMount {
                source: source.clone(),
                target: format!("ikura-{target}"),
                fallback: false,
                options: json!({"format":"ikura/drs"}),
            });
        }
        let config = crysirror_ikura::Config {
            entry: start.path.clone(),
        };
        return Ok(Some(Plan {
            engine: "Ikura GDL",
            project: project(title, [640, 480], "ikura", json!(config)),
            profiles: Default::default(),
            mounts,
            evidence: vec![],
        }));
    }
    Ok(None)
}

#[test]
fn validates_the_actual_startup_member() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = SourcePath::local(tmp.path());
    let save = |name: &str, bytes: &[u8]| std::fs::write(tmp.path().join(name), bytes);
    save("game.exe", b"MZ")?;
    save("game.suf", b"[StartUpInfo]\r\nTITLE=Test\r\n")?;
    let mut archive = vec![32, 0];
    archive.extend(b"START.ISF\0\0\0");
    archive.extend(34u32.to_le_bytes());
    archive.extend([0; 12]);
    archive.extend(44u32.to_le_bytes());
    archive.extend([8, 0, 0, 0, 0x95, 0x97, 0, 0, 0, 8]);
    save("isf", &archive)?;
    save("ggd", &archive)?;
    save("EXTRA", &archive)?;
    save("NOTABANK", &archive[..35])?;
    save("game2.exe", &archive)?;
    let names = listing(&root)?;
    assert!(detect(&root, &names, "test", Some("other.exe"))?.is_none());
    let plan = detect(&root, &names, "test", None)?.context("not detected")?;
    assert_eq!(plan.project["clients"][0]["adapter"], "ikura");
    assert_eq!(plan.mounts.len(), 3);
    assert!(plan.mounts.iter().any(|m| m.target == "ikura-extra"));
    *archive.last_mut().unwrap() = 12;
    save("isf", &archive)?;
    assert!(detect(&root, &names, "test", None).is_err());
    Ok(())
}
