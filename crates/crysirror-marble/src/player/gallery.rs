// SPDX-License-Identifier: MPL-2.0
//! VIEW catalog scanner at 0040f03c. CG flags use a 2000-bit table at
//! offset 089e, indexed by the first matching stem in registration order.
use super::*;

pub(super) fn catalog(script: &Script, section: Option<&str>) -> Result<Vec<String>> {
    let mut assets = Vec::new();
    let mut found = false;
    for name in ["VIEW_1", "VIEW_2"] {
        if section.is_some_and(|label| !label.eq_ignore_ascii_case(name)) {
            continue;
        }
        let Ok(start) = script.label(name) else {
            continue;
        };
        if script
            .lines
            .iter()
            .skip(start)
            .take_while(|s| !s.starts_with('}'))
            .any(|s| s.starts_with("TYPE:") && s != "TYPE:0")
        {
            continue;
        }
        found = true;
        let mut lines = script
            .lines
            .iter()
            .skip(start)
            .take_while(|l| !l.starts_with(':'));
        let count = lines
            .by_ref()
            .take_while(|l| !l.starts_with('}'))
            .find_map(|s| {
                s.split_once(':')
                    .filter(|(k, _)| k.eq_ignore_ascii_case("SET"))
                    .map(|(_, n)| n.trim())
            })
            .context("missing Marble VIEW SET count")?
            .parse::<usize>()?;
        ensure!(count <= 2000, "VIEW page count exceeds gallery");
        if count == 0 {
            continue;
        }
        // Native records follow the closing brace of the SET block.
        let mut pages = 0;
        let mut header = true;
        for line in script
            .lines
            .iter()
            .skip(start)
            .take_while(|l| !l.starts_with(':'))
        {
            if header {
                if line.starts_with('}') {
                    header = false;
                }
                continue;
            }
            if line.starts_with('}') {
                pages += 1;
                if pages == count {
                    break;
                }
            } else if let Some((key, names)) = line.split_once(':')
                && key.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                for asset in names.split(',').take(50) {
                    if asset.is_empty() {
                        break;
                    }
                    ensure!(assets.len() < 2000, "Marble gallery exceeds 2000 entries");
                    assets.push(component(asset.trim())?.to_owned());
                }
            }
        }
        ensure!(pages == count, "incomplete Marble VIEW page group");
    }
    ensure!(found, "missing Marble VIEW section");
    Ok(assets)
}

impl Player {
    pub(super) fn gallery(
        &mut self,
        h: &mut dyn HostServices,
        section: Option<&str>,
    ) -> Result<()> {
        let fs = h.storage(self.id)?;
        let section = section.map(|s| {
            if s.is_empty() {
                "VIEW_1".to_owned()
            } else {
                s.to_ascii_uppercase()
            }
        });
        self.slots = Some(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let path = fs
                .list(Mount::Asset, "")?
                .into_iter()
                .find(|p| p.eq_ignore_ascii_case("VIEW.S"))
                .context("missing Marble gallery VIEW.S")?;
            let reader = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
            let bytes =
                crysirror_resource::io::read_all_checked(reader.as_ref(), 4 << 20, &|| {
                    cancel.check()
                })?;
            let script = Script::parse(&bytes)?;
            if let Some(entry) = &section
                && script.label("VIEW_0").is_ok()
            {
                return Ok(Receipt::Viewer(Box::new(viewer::Viewer::parse(
                    &script, entry,
                )?)));
            }
            let names = catalog(&script, section.as_deref())?;
            Ok(Receipt::Gallery {
                names,
                unlock: section.is_none(),
            })
        })?);
        Ok(())
    }
}
