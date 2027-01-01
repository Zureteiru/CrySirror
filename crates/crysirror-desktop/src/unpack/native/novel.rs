// SPDX-License-Identifier: MPL-2.0
//! Directory-only reads and lazy subranges for the desktop export worker.
use super::*;

pub(super) fn bank(
    source: &Source,
    path: &str,
    file: Reader,
    cancel: &Cancellation,
) -> Result<Option<Provider>> {
    let len = file.len()?;
    let engine = source.engine.as_str();
    let key = path.to_ascii_lowercase();
    if engine == "ikura" && key == "wmsc" && len == 0 {
        return Ok(None);
    }
    if engine == "lightvn" {
        return Ok(Some(vndat(path, file, cancel)?));
    }
    let (format, ext) = if engine == "ikura" {
        ("ikura/drs", "")
    } else {
        if len == 0 || (len == 8 && word(&table(&file, 0, 4)?) == 0) {
            return Ok(None);
        }
        // Marble stores the stem in a fixed field. The suffix after its NUL
        // can be truncated or absent even for adjacent entries in one bank.
        let ext = match key.as_str() {
            "mg_gra.mbl" => ".prs",
            p if p.starts_with("mg_ogg") => ".ogg",
            p if p.starts_with("mg_se") || p.starts_with("mg_bgm") => ".way",
            _ => "",
        };
        ("ivory/mbl", ext)
    };
    let cx = direct::context(source, path, cancel);
    let archive = crysirror_formats_arc::legacy_archive(format)
        .context("missing archive reader")?
        .open(file, &cx)?;
    let mut members = Vec::new();
    for entry in archive.entries() {
        cancel.check()?;
        let mut name = entry.path.clone();
        if extension(&name).is_empty() {
            name.push_str(ext);
        }
        members.push((name, entry.id));
    }
    Ok(Some(Members::indexed(path, members, move |id| {
        archive.open(*id, &cx)
    })?))
}

fn vndat(path: &str, file: Reader, cancel: &Cancellation) -> Result<Provider> {
    let mut members = crysirror_launch::novel_assets::vndat(file, &|| cancel.check())?;
    members.retain(|(name, _)| {
        !name
            .split('/')
            .any(|s| super::super::discovery::private(&s.to_ascii_lowercase()))
    });
    Members::indexed(path, members, |data| Ok(data.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vndat_preserves_stored_bytes_and_bounds_the_directory() -> Result<()> {
        use crysirror_resource::zip::{Method, Writer};
        let mut writer = Writer::new();
        writer.add(b"Scripts/title.txt", b"abc", Method::Store, (0, 0), true)?;
        writer.add(b"Fonts/face.ttf", b"private", Method::Store, (0, 0), true)?;
        let mut bytes = writer.finish()?;
        let cancel = Cancellation::default();
        let p = vndat("Data/data1.vndat", memory(bytes.clone()), &cancel)?;
        assert_eq!(p.list()?, ["Scripts/title.txt"]);
        assert_eq!(p.read("Scripts/title.txt")?, b"abc");
        let index = bytes.len() - 10;
        bytes[index..index + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(vndat("invalid", memory(bytes), &cancel).is_err());
        Ok(())
    }

    #[test]
    fn vndat_rejects_parent_components() -> Result<()> {
        use crysirror_resource::zip::{Method, Writer};
        let mut writer = Writer::new();
        writer.add(b"../file", b"abc", Method::Store, (0, 0), true)?;
        assert!(vndat("bad", memory(writer.finish()?), &Cancellation::default()).is_err());
        Ok(())
    }
}
