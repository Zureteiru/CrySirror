// SPDX-License-Identifier: MPL-2.0
//! Only a readable loose or mounted INIT.SNX can start the record VM.
use super::*;
use crysirror_lcscript::{Config, ENGINE_ID, valid_size};

// INIT has no canvas header. The two Windows profiles use one-fifth
// thumbnails in SYS 94. Accept only their exact constant operand pairs.
fn canvas(bytes: &[u8]) -> [u32; 2] {
    let word = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap());
    let records = word(bytes) as usize;
    let code = &bytes[8..8 + records * 12];
    for triple in code.windows(36).step_by(12) {
        let op = |at| {
            [
                word(&triple[at..]),
                word(&triple[at + 4..]),
                word(&triple[at + 8..]),
            ]
        };
        match [op(0), op(12), op(24)] {
            [[0x11, 0, 160], [0x11, 0, 120], [0x0d, 94, 0]] => return [800, 600],
            [[0x11, 0, 128], [0x11, 0, 96], [0x0d, 94, 0]] => return [640, 480],
            _ => {}
        }
    }
    [640, 480]
}

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    if selected.is_some_and(|file| find(names, file).is_none()) {
        return Ok(None);
    }
    let loose = find(names, "INIT.SNX");
    let mut mounts = Vec::new();
    let mut boot = None;
    if let Some(entry) = loose {
        let bytes = read_bounded(dir, entry, 8 << 20)?;
        if !valid_size(&bytes, bytes.len() as u64) {
            return Ok(None);
        }
        boot = Some((entry.clone(), canvas(&bytes)));
    }
    if let Some((_, banks)) = novel::lc_banks(dir, names, selected)? {
        for bank in banks {
            let path = bank.file;
            if boot.is_none() && !path.eq_ignore_ascii_case("SoundPackSEVo") {
                let volume = novel::archive(dir, path, "lcscript/lst")?;
                if let Some(row) = volume
                    .entries()
                    .iter()
                    .find(|row| row.path.eq_ignore_ascii_case("INIT.SNX"))
                {
                    let reader = volume.open(row.id, &novel::companions(dir, path))?;
                    let bytes = crysirror_resource::io::read_all(reader.as_ref(), 8 << 20)?;
                    ensure!(
                        valid_size(&bytes, bytes.len() as u64),
                        "invalid LC-Script INIT.SNX record table in {path}"
                    );
                    boot = Some((row.path.clone(), canvas(&bytes)));
                }
            }
            mounts.push(ArchiveMount {
                source: path.into(),
                target: String::new(),
                fallback: true,
                options: json!({"format":"lcscript/lst"}),
            });
        }
    }
    let Some((entry, canvas)) = boot else {
        return Ok(None);
    };
    let config = Config { entry, canvas };
    Ok(Some(Plan {
        engine: ENGINE_ID,
        project: project(name, canvas, ENGINE_ID, serde_json::to_value(config)?),
        profiles: Default::default(),
        mounts,
        evidence: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumbnail_hint_only_matches_complete_records() {
        let mut script = Vec::new();
        for w in [3u32, 0, 0x11, 0, 160, 0x11, 0, 120, 0x0d, 94, 0] {
            script.extend(w.to_le_bytes());
        }
        assert_eq!(canvas(&script), [800, 600]);
        script[0] = 2;
        script[4] = 12;
        assert_eq!(canvas(&script), [640, 480]);
    }

    #[test]
    fn selected_entry_requires_exact_size() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = SourcePath::local(temp.path());
        let path = temp.path().join("Init.snx");
        let mut data = Vec::new();
        for n in [2u32, 6, 0x11, 2, 0, 0x0d, 0x2c, 0, 2] {
            data.extend(n.to_le_bytes());
        }
        std::fs::write(&path, &data)?;
        let names = listing(&dir)?;
        assert!(detect(&dir, &names, "example", None)?.is_none());
        data.extend(b"A\0");
        std::fs::write(&path, data)?;
        let plan = detect(&dir, &names, "example", None)?.unwrap();
        assert_eq!(plan.project["clients"][0]["config"]["entry"], "Init.snx");
        assert_eq!(plan.engine, "lcscript");
        Ok(())
    }
}
