// SPDX-License-Identifier: MPL-2.0
use super::novel::child;
use super::*;

pub(super) fn detect(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    selected: Option<&str>,
) -> Result<Option<Plan>> {
    let Some(folder) = find(names, "Config") else {
        return Ok(None);
    };
    if !dir.join(folder).is_dir()
        || (find(names, "Scripts").is_none() && find(names, "Data").is_none())
    {
        return Ok(None);
    }
    let files = child(dir, folder)?;
    let Some(settings) = find(&files, "settings.xml") else {
        return Ok(None);
    };
    let path = format!("{folder}/{settings}");
    // Other engines also use Config/settings.xml. Only claim BasketNovel XML.
    let mut prefix = [0; 4096];
    use std::io::Read;
    let got = metadata_file(dir, &path)?.read(&mut prefix)?;
    if !prefix[..got].windows(12).any(|w| w == b"<BasketNovel") {
        return Ok(None);
    }
    let data = read_bounded(dir, &path, 1 << 20)?;
    let xml = roxmltree::Document::parse(std::str::from_utf8(&data)?)?;
    let root = xml.root_element();
    if !root.has_tag_name("BasketNovel") {
        return Ok(None);
    }
    let node = root
        .children()
        .find(|n| n.has_tag_name("Settings"))
        .context("missing Light.vn settings")?;
    let entry = node
        .attribute("InitialScript")
        .context("missing InitialScript")?
        .replace('\\', "/");
    let title = node
        .attribute("NovelTitle")
        .filter(|t| !t.is_empty())
        .unwrap_or(name);
    let dimension = |key: &str| -> Result<u32> {
        let n = node
            .attribute(key)
            .with_context(|| format!("missing Light.vn {key}"))?
            .parse()?;
        ensure!((64..=8192).contains(&n), "invalid Light.vn canvas");
        Ok(n)
    };
    let canvas = [dimension("Width")?, dimension("Height")?];
    let scripts = find(names, "Scripts")
        .cloned()
        .unwrap_or_else(|| "Scripts".into());
    let initial = format!("{scripts}/{entry}");
    ensure!(
        crysirror_core::path::VfsPath::new(crysirror_core::path::Mount::Asset, &initial)?
            .relative()
            == initial,
        "invalid InitialScript"
    );
    let mut banks = vec![];
    if let Some(data) = find(names, "data")
        && !node
            .attribute("UseCompressedRes")
            .is_some_and(|s| s.eq_ignore_ascii_case("false"))
    {
        let files = child(dir, data)?;
        let profile = if with_ext(&files, "vndat").next().is_some() {
            Some("vndat")
        } else if let Some(sub) = find(&files, "_")
            && with_ext(&child(dir, &format!("{data}/{sub}"))?, "mcdat")
                .next()
                .is_some()
        {
            Some("mcdat")
        } else {
            None
        };
        if let Some(profile) = profile {
            let probe = (|| -> Result<()> {
                if profile == "mcdat" {
                    banks.push(format!("{data}/_/0.mcdat"));
                } else {
                    banks.extend(with_ext(&files, "vndat").map(|bank| format!("{data}/{bank}")));
                }
                let mut index = crate::novel_assets::Banks::default();
                for path in &banks {
                    index
                        .add(path, metadata_file(dir, path)?.into_reader(), &|| Ok(()))
                        .with_context(|| format!("invalid bank {path}"))?;
                }
                index.validate_entry(&initial, |file| Ok(metadata_file(dir, file)?.into_reader()))
            })();
            if let Err(err) = probe {
                let executable = selected
                    .map(str::to_owned)
                    .or_else(|| {
                        with_ext(names, "exe")
                            .find(|s| !s.eq_ignore_ascii_case("LightTests.exe"))
                            .cloned()
                    })
                    .unwrap_or_else(|| path.clone());
                return Err(RecognitionOnly {
                    engine: "lightvn",
                    profile,
                    executable,
                    playable: false,
                    evidence: json!({
                        "settings":path, "title":title, "entry":entry,
                        "canvas":canvas, "reason":format!("{err:#}"),
                    }),
                }
                .into());
            }
        }
    }
    if banks.is_empty() {
        let file = metadata_file(dir, &initial)?;
        ensure!(
            file.metadata()?.len() <= 16 << 20,
            "Light.vn entry exceeds 16 MiB"
        );
    }
    let commands = find(
        &files,
        node.attribute("CommandFile").unwrap_or("Commands.xml"),
    )
    .map(|file| format!("{folder}/{file}"));
    let config = crysirror_lightvn::Config {
        entry,
        scripts,
        commands,
        canvas,
    };
    let mut config = json!(config);
    if !banks.is_empty() {
        config["banks"] = json!(banks);
    }
    Ok(Some(Plan {
        engine: "Light.vn",
        project: project(title, canvas, "lightvn", config),
        mounts: vec![],
        profiles: Default::default(),
        evidence: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::service::{InputFrame, buttons};
    use std::fs;
    #[test]
    fn loose_call_bookmark_click_and_return() -> Result<()> {
        let game = tempfile::tempdir()?;
        let state = tempfile::tempdir()?;
        let path = game.path();
        fs::create_dir(path.join("Scripts"))?;
        fs::create_dir(path.join("Config"))?;
        fs::write(path.join("Config/settings.xml"),br#"<BasketNovel><Settings Width="640" Height="480" InitialScript="start.txt" UseCompressedRes="false"/></BasketNovel>"#)?;
        fs::write(
            path.join("Scripts/start.txt"),
            r#"変数 x = 0
反復実行 1 2 "変数 x += {}"
コマンドマクロ finishAt 最終ジャンプ
スクリプト part.txt page
もし (x == 3) invalid
違ってももし (x == 4) finishAt finish
invalid
栞 finish
変数 clock = lvTimeNow("%Y-%m-%d")
もし (clock == "") invalid
文字色 #12abcdff
文章消去
文章消去
待機 20
クリア
クリア
スクリプト終了
"#,
        )?;
        fs::write(
            path.join("Scripts/part.txt"),
            "invalid\n栞 page\n\"Hello\\w\n変数 x += 1\nスクリプト終了\n",
        )?;
        let plan = super::super::detect(path)?;
        assert_eq!(plan.project["clients"][0]["adapter"], "lightvn");
        let mut registry = crysirror_runtime::AdapterRegistry::default();
        crysirror_lightvn::register(&mut registry)?;
        let mut rt = crysirror_runtime::Runtime::with_asset_root(
            serde_json::from_value(plan.project)?,
            path,
            state.path(),
            registry,
        )?;
        for _ in 0..40 {
            rt.tick(16, InputFrame::default())?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(!rt.all_halted());
        let save = rt.snapshot()?;
        for round in 0..2 {
            if round > 0 {
                rt.restore(&save)?;
            }
            for i in 0..300 {
                rt.tick(
                    16,
                    InputFrame {
                        buttons_pressed: if i % 10 == 0 { buttons::ENTER } else { 0 },
                        ..Default::default()
                    },
                )?;
                if rt.all_halted() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(rt.all_halted());
        }
        Ok(())
    }

    #[test]
    fn packed_and_loose_profiles_are_distinct() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        fs::create_dir(path.join("Config"))?;
        fs::create_dir(path.join("Data"))?;
        fs::write(path.join("Config/settings.xml"),br#"<BasketNovel><Settings Width="640" Height="480" InitialScript="init.txt" UseCompressedRes="true"/></BasketNovel>"#)?;
        fs::write(path.join("Data/data1.vndat"), b"stored")?;
        let err = super::super::detect(path).unwrap_err();
        let report = err
            .downcast_ref::<RecognitionOnly>()
            .context("packed report")?;
        assert_eq!(report.profile, "vndat");
        assert!(!report.playable);
        fs::remove_file(path.join("Data/data1.vndat"))?;
        fs::create_dir(path.join("Data/_"))?;
        fs::write(path.join("Data/_/0.mcdat"), b"stored")?;
        let err = super::super::detect(path).unwrap_err();
        assert_eq!(
            err.downcast_ref::<RecognitionOnly>().unwrap().profile,
            "mcdat"
        );
        Ok(())
    }

    #[test]
    fn packed_entry_calls_across_banks_and_obeys_cancellation() -> Result<()> {
        use crysirror_core::{
            path::{Mount, VfsPath},
            service::HostServices,
            state::ClientId,
        };
        use crysirror_resource::zip::{Method, Writer};
        let game = tempfile::tempdir()?;
        let state = tempfile::tempdir()?;
        let path = game.path();
        fs::create_dir(path.join("Config"))?;
        fs::create_dir(path.join("Data"))?;
        fs::write(path.join("Config/settings.xml"),br#"<BasketNovel><Settings Width="640" Height="480" InitialScript="START.txt" UseCompressedRes="true"/></BasketNovel>"#)?;
        for (n, (name, script)) in [
            (
                "scripts/start.txt",
                "スクリプト part.txt page\nスクリプト終了\n",
            ),
            ("Scripts/Part.txt", "invalid\n栞 page\nスクリプト終了\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut writer = Writer::new();
            writer.add(
                name.as_bytes(),
                script.as_bytes(),
                Method::Store,
                (0, 0),
                true,
            )?;
            fs::write(path.join(format!("Data/{n}.vndat")), writer.finish()?)?;
        }
        let plan = super::super::detect(path)?;
        let mut registry = crysirror_runtime::AdapterRegistry::default();
        crysirror_lightvn::register(&mut registry)?;
        let mut rt = crysirror_runtime::Runtime::with_asset_root(
            serde_json::from_value(plan.project.clone())?,
            path,
            state.path(),
            registry,
        )?;
        let calls = std::cell::Cell::new(0);
        assert!(
            crate::novel_assets::mount(&mut rt, &|| {
                calls.set(calls.get() + 1);
                calls.get() > 3
            })
            .is_err()
        );
        let initial = VfsPath::new(Mount::Asset, "Scripts/start.txt")?;
        assert!(!rt.host.storage(ClientId(1))?.exists(&initial));
        let mut core = crate::core::prepare_resources(rt, &plan, || false)?;
        let rt = core.rt();
        let storage = rt.host.storage(ClientId(1))?;
        assert!(storage.exists(&initial));
        assert!(
            storage
                .list(Mount::Asset, "scripts")?
                .iter()
                .any(|s| s == "Part.txt")
        );
        assert!(!rt.host.fs.installation(ClientId(1))?.exists(&initial));
        for _ in 0..300 {
            rt.tick(16, InputFrame::default())?;
            if rt.all_halted() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(rt.all_halted());
        fs::copy(path.join("Data/1.vndat"), path.join("Data/2.vndat"))?;
        let err = super::super::detect(path).unwrap_err();
        assert!(
            err.downcast_ref::<RecognitionOnly>().unwrap().evidence["reason"]
                .as_str()
                .unwrap()
                .contains("ambiguous")
        );
        Ok(())
    }

    #[test]
    fn unsafe_script_path_is_rejected() -> Result<()> {
        let game = tempfile::tempdir()?;
        let dir = SourcePath::local(game.path());
        fs::create_dir(game.path().join("Config"))?;
        fs::create_dir(game.path().join("Scripts"))?;
        fs::write(game.path().join("Config/settings.xml"),br#"<BasketNovel><Settings Width="640" Height="480" InitialScript="../outside.txt"/></BasketNovel>"#)?;
        let err = detect(&dir, &listing(&dir)?, "test", None).unwrap_err();
        assert!(
            err.to_string().contains("path") || err.to_string().contains("traversal"),
            "{err}"
        );
        Ok(())
    }
}
