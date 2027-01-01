//! Majiro native boot over shared archives. Never launches install/executable.
use super::*;
use std::io::Read;
pub(super) fn detect(dir: &SourcePath, names: &[String], name: &str) -> Result<Option<Plan>> {
    let root = dir.canonicalize()?;
    ensure!(names.len() <= 32768, "Majiro directory metadata budget");
    ensure!(
        with_ext(names, "arc").count() <= 64,
        "Majiro archive probe budget"
    );
    let mut archives = Vec::new();
    for file in with_ext(names, "arc") {
        let full = dir.join(file).canonicalize()?;
        ensure!(
            full.starts_with(&root),
            "Majiro archive probe escapes game root"
        );
        let mut f = crate::source_path::SourceFile::open(full)?;
        let mut h = [0; 16];
        if f.read_exact(&mut h).is_ok()
            && (h == *b"MajiroArcV1.000\0"
                || h == *b"MajiroArcV2.000\0"
                || h == *b"MajiroArcV3.000\0")
        {
            archives.push(file.clone());
        }
    }
    if archives.is_empty() {
        return Ok(None);
    }
    native_plan(dir, names, name, archives).map(Some)
}
fn native_plan(
    dir: &SourcePath,
    names: &[String],
    name: &str,
    archives: Vec<String>,
) -> Result<Plan> {
    use crysirror_core::{service::AssetReader, state::ClientId};
    use crysirror_resource::{ArchiveFormat, DecodeContext, read_all};
    use std::sync::{Arc, Mutex};
    struct File(Mutex<crate::source_path::SourceFile>);
    impl AssetReader for File {
        fn len(&self) -> crysirror_core::Result<u64> {
            self.0
                .lock()
                .map_err(|_| crysirror_core::Error::Invalid("poisoned Majiro reader"))?
                .metadata()
                .map(|m| m.len())
                .map_err(|e| crysirror_core::Error::Io(e.to_string()))
        }
        fn read_at(&self, at: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
            use std::io::{Seek, SeekFrom};
            let mut f = self
                .0
                .lock()
                .map_err(|_| crysirror_core::Error::Invalid("poisoned Majiro reader"))?;
            f.seek(SeekFrom::Start(at))
                .and_then(|_| f.read(out))
                .map_err(|e| crysirror_core::Error::Io(e.to_string()))
        }
    }
    ensure!(archives.len() <= 64, "Majiro archive mount budget");
    let mut cx = DecodeContext::new(ClientId(1));
    cx.limits.max_entry_size = 1024 * 1024 * 1024;
    let root = dir.canonicalize()?;
    let mut mounts = Vec::new();
    let loose = |key| {
        find(names, key)
            .filter(|file| dir.join(file).is_file())
            .cloned()
    };
    let mut environment = loose("majiro.env");
    let mut env = environment
        .as_deref()
        .map(|file| read_bounded(dir, file, 256 * 1024))
        .transpose()?;
    let mut script = loose("start.mjo");
    if let Some(path) = &script {
        metadata_file(dir, path)?;
    }
    // Keep the original mount identities. Use the same rank and mount-name
    // tie breaker as ModuleCatalog, independently for the two boot files.
    let mut providers: Vec<_> = archives
        .into_iter()
        .enumerate()
        .map(|(index, file)| {
            (
                crysirror_majiro::adapter::archive_search_rank(&file),
                format!("__majiro/{index}"),
                file,
            )
        })
        .collect();
    providers.sort();
    for (_, target, file) in providers {
        let full = dir.join(&file).canonicalize()?;
        ensure!(full.starts_with(&root), "Majiro archive escapes game root");
        let a = crysirror_formats_arc::MajiroArc.open(
            Arc::new(File(Mutex::new(crate::source_path::SourceFile::open(
                full,
            )?))),
            &cx,
        )?;
        for e in a.entries() {
            if env.is_none()
                && e.path.eq_ignore_ascii_case("majiro.env")
                && (file.to_ascii_lowercase().starts_with("fastdata")
                    || file.to_ascii_lowercase().starts_with("update"))
            {
                env = Some(read_all(a.open(e.id, &cx)?.as_ref(), 256 * 1024)?);
                environment = Some(format!("{target}/{}", e.path));
            }
            if script.is_none() && e.path.eq_ignore_ascii_case("start.mjo") {
                script = Some(format!("{target}/{}", e.path));
            }
        }
        mounts.push(ArchiveMount {
            fallback: false,
            source: file,
            target,
            options: json!({"format":"majiro/arc","profile":"game"}),
        });
    }
    let env = env.context("Majiro essential majiro.env absent from root or fastdata/update")?;
    let env = crysirror_majiro::environment::parse(&env)?;
    let mut config = json!({"script":script.context("original Majiro start.mjo absent")?,"run_mode":1,"keyboard_lock_policy":"engine_logical","environment":environment.context("original Majiro ENV provider")?,"settings_profile":"portable_client","font_fallback":"default","media_policy":"installed_resources"});
    // Native program lookup may include bin/, as on original installation media.
    if let Some(exe) = env.get("EXENAME") {
        let candidates = [dir.join(exe), dir.join("bin").join(exe)];
        if let Some(file) = candidates.iter().find(|p| p.is_file()) {
            let full = file.canonicalize()?;
            ensure!(
                full.starts_with(&root),
                "Majiro executable metadata escapes game root"
            );
            config["executable"] = json!(
                file.strip_prefix(dir)?
                    .to_str()
                    .context("Majiro executable name encoding")?
            );
        }
    }
    let width = env
        .get("CLIENT_WIDTH")
        .context("Majiro CLIENT_WIDTH")?
        .parse::<u32>()?;
    let height = env
        .get("CLIENT_HEIGHT")
        .context("Majiro CLIENT_HEIGHT")?
        .parse::<u32>()?;
    ensure!(
        (1..=8192).contains(&width) && (1..=8192).contains(&height),
        "Majiro canvas dimensions"
    );
    Ok(Plan {
        engine: "Majiro",
        project: project(name, [width, height], "majiro", config),
        profiles: std::collections::BTreeMap::from([(
            "game".into(),
            json!({"limits":{"max_entry_size":1024u64*1024*1024}}),
        )]),
        mounts,
        evidence: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // V2 uses a 12-byte index record followed by the names and payloads.
    fn archive(path: &Path, name: &str, payload: &[u8]) -> Result<()> {
        let mut bytes = b"MajiroArcV2.000\0".to_vec();
        let data = 40 + name.len() as u32 + 1;
        for n in [1, 40, data, 0, data, payload.len() as u32] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(name.as_bytes());
        bytes.push(0);
        bytes.extend(payload);
        std::fs::write(path, bytes)?;
        Ok(())
    }

    #[test]
    fn boot_uses_the_first_provider_of_each_file_and_keeps_other_mounts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        archive(&root.join("fastdata.arc"), "majiro.env", b"invalid")?;
        archive(&root.join("update.arc"), "majiro.env", b"invalid")?;
        archive(
            &root.join("UPDATE2.ARC"),
            "Majiro.ENV",
            b"CLIENT_WIDTH 800\nCLIENT_HEIGHT 600",
        )?;
        for name in [
            "scenario.arc",
            "scenario2.arc",
            "scenario10.arc",
            "data12.arc",
        ] {
            archive(&root.join(name), "Start.MJO", b"entry")?;
        }

        let plan = super::super::detect(root)?;
        assert_eq!(plan.mounts.len(), 7);
        let config = &plan.project["clients"][0]["config"];
        let mounted = |source: &str| {
            plan.mounts
                .iter()
                .find(|m| m.source == source)
                .unwrap()
                .target
                .clone()
        };
        assert_eq!(
            config["environment"],
            format!("{}/Majiro.ENV", mounted("UPDATE2.ARC"))
        );
        assert_eq!(
            config["script"],
            format!("{}/Start.MJO", mounted("scenario10.arc"))
        );
        assert_eq!(plan.project["canvas"], json!([800, 600]));

        std::fs::write(root.join("Start.mjo"), b"loose")?;
        std::fs::write(
            root.join("MAJIRO.env"),
            b"CLIENT_WIDTH 640\nCLIENT_HEIGHT 480",
        )?;
        let plan = super::super::detect(root)?;
        let config = &plan.project["clients"][0]["config"];
        assert_eq!(config["script"], "Start.mjo");
        assert_eq!(config["environment"], "MAJIRO.env");
        assert!(plan.evidence.iter().any(|e| e.path == "MAJIRO.env"));
        assert_eq!(plan.project["canvas"], json!([640, 480]));
        Ok(())
    }

    #[test]
    fn a_bad_winning_env_is_not_replaced_by_a_lower_priority_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        archive(
            &root.join("fastdata.arc"),
            "majiro.env",
            b"CLIENT_WIDTH 800\nCLIENT_HEIGHT 600",
        )?;
        archive(&root.join("update.arc"), "majiro.env", b"invalid")?;
        archive(&root.join("scenario.arc"), "start.mjo", b"entry")?;
        let error = super::super::detect(root)
            .err()
            .expect("invalid update must fail");
        assert!(format!("{error:#}").contains("Majiro ENV missing value"));
        Ok(())
    }
}
