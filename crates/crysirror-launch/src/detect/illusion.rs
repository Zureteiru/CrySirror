// SPDX-License-Identifier: MPL-2.0
//! Read-only ILLUSION legacy profiles, selected by native player and data layouts.
use super::{RecognitionOnly, SourcePath, find, listing, with_ext};
use crate::source_path::SourceFile;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::io::{Read, Seek, SeekFrom};

use crysirror_illusion::{
    CameraBank, GroundMap, Index128, Layout, Model, PointGroups, Settings12, wave,
};

fn contained(parent: &SourcePath, name: &str) -> Result<SourcePath> {
    let child = parent.join(name).canonicalize()?;
    ensure!(
        child.starts_with(parent.canonicalize()?),
        "ILLUSION installation path escapes its directory"
    );
    Ok(child)
}

fn is_x86_player(path: &SourcePath) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let mut file = SourceFile::open(path)?;
    let len = file.metadata()?.len();
    let mut dos = [0; 64];
    if len < dos.len() as u64 {
        return Ok(false);
    }
    file.read_exact(&mut dos)?;
    let offset = u32::from_le_bytes(dos[60..64].try_into()?) as u64;
    if &dos[..2] != b"MZ" || offset < 64 || offset + 6 > len {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut pe = [0; 6];
    file.read_exact(&mut pe)?;
    Ok(&pe == b"PE\0\0\x4c\x01")
}

// Native filenames are only a hint. Require matching engine data as well as
// a vendor-specific registry path and both native resource format strings.
fn profile(bytes: &[u8]) -> Option<&'static str> {
    let has = |s: &[u8]| bytes.windows(s.len()).any(|w| w.eq_ignore_ascii_case(s));
    if !has(br"SOFTWARE\Illusion\") || !has(b"gmap%02d.dat") || !has(b"*.cam") {
        return None;
    }
    Some(if has(br"SOFTWARE\Illusion\AI2\") {
        "jinkou-shoujo-2"
    } else {
        "legacy-x86"
    })
}

struct Budget(u64);
impl Budget {
    fn read(&mut self, path: &SourcePath, limit: usize) -> Result<Vec<u8>> {
        ensure!(path.is_file(), "not a regular ILLUSION file");
        let mut file = SourceFile::open(path)?;
        let len = file.metadata()?.len();
        ensure!(
            len <= limit as u64 && len <= self.0,
            "ILLUSION scan limit exceeded"
        );
        self.0 -= len;
        let mut bytes = vec![0; len as usize];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

pub(super) fn recognize(
    dir: &SourcePath,
    names: &[String],
    entry: Option<&str>,
) -> Result<Option<RecognitionOnly>> {
    let Some(folder) = find(names, "data") else {
        return Ok(None);
    };
    if find(names, "UnityPlayer.dll").is_some() || with_ext(names, "exe").next().is_none() {
        return Ok(None);
    }
    let data = contained(dir, folder)?;
    if !data.is_dir() {
        return Ok(None);
    }
    let files = listing(&data)?;
    if with_ext(&files, "ix").next().is_none()
        && !with_ext(&files, "dat").any(|n| n.to_ascii_lowercase().starts_with("gmap"))
    {
        return Ok(None);
    }
    let mut budget = Budget(128 << 20);
    let mut player = None;
    for executable in with_ext(names, "exe") {
        if entry.is_some_and(|name| !name.eq_ignore_ascii_case(executable)) {
            continue;
        }
        let path = contained(dir, executable)?;
        if !is_x86_player(&path)? || path.metadata()?.len() > 16 << 20 {
            continue;
        }
        if let Some(id) = profile(&budget.read(&path, 16 << 20)?) {
            ensure!(
                player.is_none(),
                "multiple ILLUSION players, select an executable"
            );
            player = Some((executable, id));
        }
    }
    let Some((executable, profile)) = player else {
        return Ok(None);
    };
    let mut packs = Vec::new();
    for filename in with_ext(&files, "pp") {
        let file = contained(&data, filename)?;
        if file.is_file() {
            packs.push((filename, file.metadata()?.len()));
        }
    }
    let mut indexes = Vec::new();
    for name in with_ext(&files, "ix") {
        let stem = name.rsplit_once('.').unwrap().0;
        let pack = format!("{stem}.pp");
        let Some((filename, size)) = packs
            .iter()
            .find(|(file, _)| file.eq_ignore_ascii_case(&pack))
        else {
            anyhow::bail!("missing ILLUSION companion {pack} for {name}");
        };
        let path = contained(&data, name)?;
        ensure!(
            path.metadata()?.len() == Index128::BYTES as u64,
            "unsupported ILLUSION index size for {name}"
        );
        let bytes = budget.read(&path, Index128::BYTES)?;
        let index = Index128::parse(&bytes, *size)
            .with_context(|| format!("invalid ILLUSION index {name}"))?;
        indexes.push(json!({
            "index":format!("{folder}/{name}"), "pack":format!("{folder}/{filename}"),
            "pack_bytes":size, "offset_slots":index.positions.len()
        }));
    }

    let mut maps = Vec::new();
    let mut camera_records = 0;
    let mut layouts = Vec::new();
    if !indexes.is_empty() {
        layouts.push(Layout::Index128.name());
    }
    if let Some(name) = find(&files, "camera") {
        let camera_dir = contained(&data, name)?;
        let camera_files = listing(&camera_dir)?;
        for name in with_ext(&camera_files, "cam") {
            let bytes = budget.read(&contained(&camera_dir, name)?, 1 << 20)?;
            let bank =
                CameraBank::load(&bytes).with_context(|| format!("invalid camera bank {name}"))?;
            camera_records += bank.records().len();
        }
        if camera_records > 0 {
            layouts.push(Layout::Camera7.name());
        }
    }
    for name in with_ext(&files, "dat").filter(|n| n.to_ascii_lowercase().starts_with("gmap")) {
        let bytes = budget.read(&contained(&data, name)?, GroundMap::MAX_BYTES)?;
        let map = GroundMap::parse(&bytes).with_context(|| format!("invalid ground map {name}"))?;
        maps.push(json!({
            "file":format!("{folder}/{name}"),"nodes":map.nodes().len(),"routes":map.route_count(),
            "vertices":map.meshes.iter().map(|mesh|mesh.vertices().len()).sum::<usize>(),
            "triangles":map.meshes.iter().map(|mesh|mesh.triangles().len()).sum::<usize>()
        }));
    }
    if !maps.is_empty() {
        layouts.push(Layout::Gmap10.name());
    }
    if indexes.is_empty() && maps.is_empty() {
        return Ok(None);
    }
    // Additional files are optional. Only select layouts with the matching
    // native size, never guess a different version from a generic extension.
    let mut groups = Vec::new();
    if let Some(name) = find(&files, "w00.dat") {
        let path = contained(&data, name)?;
        if path.metadata()?.len() == PointGroups::BYTES as u64 {
            let table = PointGroups::parse(&budget.read(&path, PointGroups::BYTES)?)?;
            groups = table.groups.iter().map(Vec::len).collect();
            layouts.push(Layout::PointGroups.name());
        }
    }
    if let Some(name) = find(&files, "setting.cfg") {
        let path = contained(&data, name)?;
        if path.metadata()?.len() == Settings12::BYTES as u64 {
            Settings12::parse(&budget.read(&path, Settings12::BYTES)?)?;
            layouts.push(Layout::Settings12.name());
        }
    }
    let mut waves = Vec::new();
    for name in with_ext(&files, "wav") {
        let path = contained(&data, name)?;
        let len = path.metadata()?.len();
        if len > 1 << 20 || len > budget.0 {
            continue;
        }
        let bytes = budget.read(&path, 1 << 20)?;
        if let Ok(source) = wave(bytes.into()) {
            waves.push(json!({"file":format!("{folder}/{name}"),"rate":source.sample_rate(),"channels":source.channel_count(),"frames":source.frame_count()}));
        }
    }
    let mut models = Vec::new();
    for name in with_ext(&files, "x") {
        let path = contained(&data, name)?;
        let len = path.metadata()?.len();
        if len > 64 << 20 || len > budget.0 {
            continue;
        }
        let bytes = budget.read(&path, 64 << 20)?;
        if !bytes.starts_with(b"xof ") {
            continue;
        }
        let mut entry = json!({"file":format!("{folder}/{name}")});
        if bytes.starts_with(b"xof 0302txt 0032") {
            match crysirror_illusion::tracks::Tracks::read(&bytes) {
                Ok(tracks)
                    if !tracks.materials.is_empty()
                        || !tracks.textures.is_empty()
                        || !tracks.lights.is_empty() =>
                {
                    entry["native_tracks"] = json!({
                        "materials":tracks.materials.len(),
                        "textures":tracks.textures.len(),
                        "lights":tracks.lights.len()
                    });
                }
                Err(error) => entry["native_tracks_error"] = json!(error.to_string()),
                _ => {}
            }
        }
        match Model::load(&bytes, None) {
            Ok(model) => {
                entry["joints"] = json!(model.joints());
                entry["clips"] = json!(model.clips().len());
            }
            Err(error) => entry["error"] = json!(error.to_string()),
        }
        models.push(entry);
    }
    Ok(Some(RecognitionOnly {
        engine: "ILLUSION",
        profile,
        playable: false,
        executable: executable.clone(),
        evidence: json!({"layouts":layouts,"pack_count":packs.len(),"indexes":indexes,"maps":maps,"camera_records":camera_records,"point_groups":groups,"loose_waves":waves,"loose_models":models}),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect_source_with_entry;
    use std::fs;
    const EXE: &str = "人工少女2.exe";

    fn install() -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("DaTa");
        fs::create_dir(&data)?;
        let mut exe = vec![0; 70];
        exe[..2].copy_from_slice(b"MZ");
        exe[60] = 64;
        exe[64..].copy_from_slice(b"PE\0\0\x4c\x01");
        exe.extend_from_slice(b"SOFTWARE\\Illusion\\AI2\\\0gmap%02d.dat\0*.cam\0");
        fs::write(dir.path().join(EXE), exe)?;
        for pack in ["ai2_00_01.PP", "ai2_01.pp", "ai2_03_00.pp"] {
            fs::File::create(data.join(pack))?.set_len(300)?;
        }
        let mut index = vec![0; Index128::BYTES];
        index[..4].copy_from_slice(&20u32.to_le_bytes());
        index[4..8].copy_from_slice(&160u32.to_le_bytes());
        index[512] = 1;
        index[512 + 512] = 2;
        fs::write(data.join("ai2_03_00.IX"), index)?;
        Ok(dir)
    }

    #[test]
    fn directory_and_executable_report_only_the_reviewed_profile() -> Result<()> {
        let root = install()?;
        let dir = SourcePath::local(root.path());
        for entry in [None, Some(EXE)] {
            let error = detect_source_with_entry(&dir, entry).unwrap_err();
            let profile = error.downcast::<RecognitionOnly>()?;
            let output = serde_json::to_value(&profile)?;
            assert_eq!(output["engine"], "ILLUSION");
            assert_eq!(output["profile"], "jinkou-shoujo-2");
            assert_eq!(output["playable"], false);
            assert_eq!(output["evidence"]["pack_count"], 3);
            let index = &output["evidence"]["indexes"][0];
            assert_eq!(index["index"], "DaTa/ai2_03_00.IX");
            assert_eq!(index["offset_slots"], 2);
            assert!(output.get("project").is_none());
        }
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn reject_unrelated_players_unverified_exes_and_packs_alone() -> Result<()> {
        let root = install()?;
        let dir = SourcePath::local(root.path());
        let probe = |entry| recognize(&dir, &listing(&dir)?, entry);
        assert!(probe(Some("launcher.exe"))?.is_none());
        fs::write(root.path().join("unityplayer.DLL"), [])?;
        assert!(probe(None)?.is_none());
        fs::remove_file(root.path().join("unityplayer.DLL"))?;
        fs::remove_file(root.path().join("DaTa/ai2_03_00.IX"))?;
        assert!(probe(None)?.is_none());
        fs::write(root.path().join("DaTa/ai2_03_00.IX"), [0u8; 512])?;
        assert!(probe(None).unwrap_err().to_string().contains("index size"));
        fs::write(root.path().join(EXE), b"MZ")?;
        assert!(probe(None)?.is_none());
        Ok(())
    }

    #[test]
    fn variant_layout_does_not_require_a_title_or_pack_prefix() -> Result<()> {
        let root = install()?;
        let dir = SourcePath::local(root.path());
        let player = root.path().join(EXE);
        let mut exe = fs::read(&player)?;
        exe.truncate(70);
        exe.extend_from_slice(b"SOFTWARE\\Illusion\\AnotherGame\\\0gmap%02d.dat\0*.cam\0");
        fs::write(root.path().join("Alternate.EXE"), exe)?;
        fs::write(player, b"MZ")?;
        let data = root.path().join("DaTa");
        fs::rename(data.join("ai2_03_00.IX"), data.join("mixed.ix"))?;
        fs::rename(data.join("ai2_03_00.pp"), data.join("MIXED.PP"))?;
        fs::remove_file(data.join("ai2_00_01.PP"))?;
        fs::remove_file(data.join("ai2_01.pp"))?;
        fs::create_dir(data.join("Camera"))?;
        let mut cam = vec![0; 32];
        cam[0] = 1;
        fs::write(data.join("Camera/custom.CAM"), cam)?;
        let probe = recognize(&dir, &listing(&dir)?, Some("alternate.exe"))?.unwrap();
        assert_eq!(probe.profile, "legacy-x86");
        assert_eq!(probe.evidence["pack_count"], 1);
        assert_eq!(probe.evidence["camera_records"], 1);
        assert!(recognize(&dir, &listing(&dir)?, Some(EXE))?.is_none());
        Ok(())
    }

    #[test]
    fn loose_x_mesh_is_parsed_and_bad_assets_do_not_claim_support() -> Result<()> {
        let root = install()?;
        let dir = SourcePath::local(root.path());
        let data = root.path().join("DaTa");
        fs::write(
            data.join("marker.X"),
            b"xof 0302txt 0032
            Frame pivot { Mesh { 3; 0;0;0;,1;0;0;,0;1;0;; 1;3;0,1,2;; } }
            AnimationSet shift { Animation { {pivot} AnimationKey {2;1;0;3;1,0,0;;; } } }",
        )?;
        fs::write(data.join("unknown.x"), b"xof 0302txt 0032 Mesh { ")?;
        let profile = detect_source_with_entry(&dir, None)
            .unwrap_err()
            .downcast::<RecognitionOnly>()?;
        let models = &profile.evidence["loose_models"];
        assert_eq!(models[0]["file"], "DaTa/marker.X");
        assert_eq!(models[0]["joints"], 1);
        assert_eq!(models[0]["clips"], 1);
        assert!(models[1]["error"].is_string());
        assert_eq!(profile.playable, false);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn reject_companions_outside_the_data_root() -> Result<()> {
        let root = install()?;
        let dir = SourcePath::local(root.path());
        let path = root.path().join("DaTa/ai2_03_00.pp");
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink(root.path().join(EXE), &path)?;
        let error = recognize(&dir, &listing(&dir)?, None).unwrap_err();
        assert!(error.to_string().contains("escapes"));
        Ok(())
    }
}
