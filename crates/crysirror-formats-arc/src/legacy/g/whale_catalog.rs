// SPDX-License-Identifier: MPL-2.0
//! Resolve a bounded, client-scoped list independently of the script profile size.
use anyhow::{Context, Result, ensure};
use crysirror_core::path::{Mount, VfsPath};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn catalog(bytes: &[u8], titled: bool) -> Result<Value> {
    let mut lines = std::str::from_utf8(bytes)?
        .trim_start_matches('\u{feff}')
        .lines();
    if titled {
        let title = lines.next().context("Whale catalog title missing")?;
        ensure!(
            !title.trim().is_empty() && title.len() <= 1024 && !title.chars().any(char::is_control),
            "invalid Whale catalog title"
        );
    }
    let mut names = BTreeSet::from(["script/0.txt", "script/1.txt"]);
    let mut unknown = BTreeSet::new();
    for line in lines.filter(|s| !s.is_empty()) {
        ensure!(
            line.len() <= 1024 && names.len() + unknown.len() < 100_000,
            "Whale catalog size limit"
        );
        if let Some(id) = line.strip_prefix("unk:") {
            ensure!(
                id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()),
                "invalid unidentified Whale entry"
            );
            unknown.insert(id.to_ascii_lowercase());
            continue;
        }
        VfsPath::new(Mount::Asset, line)?;
        names.insert(line);
    }
    Ok(json!({"file_names":names,"unavailable_entries":unknown}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_catalog_metadata() -> Result<()> {
        let options = catalog(
            "\u{feff}見本\r\nbg/a.dat\r\nbg/a.dat\r\nunk:0011223344556677\r\n".as_bytes(),
            true,
        )?;
        assert_eq!(
            catalog(b"bg/a.dat", false)?["file_names"],
            options["file_names"]
        );
        assert_eq!(
            options["file_names"],
            json!(["bg/a.dat", "script/0.txt", "script/1.txt"])
        );
        assert_eq!(options["unavailable_entries"], json!(["0011223344556677"]));
        assert!(catalog(b"test\n../file", true).is_err());
        assert!(catalog(b"test\nunk:garbage", true).is_err());
        assert!(catalog(b"\nfile", true).is_err());
        Ok(())
    }
}
