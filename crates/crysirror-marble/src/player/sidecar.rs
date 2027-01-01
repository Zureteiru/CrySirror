// SPDX-License-Identifier: MPL-2.0
//! Companion scripts share the primary scenario's storage and CP932 reader.
//! The worker returns data only. Resolving guards must use the owner VM.
use super::*;

pub(super) enum Action {
    Click(String),
    Catalogue(Option<u8>),
    Board(Option<String>),
    Effect(String),
    Roll(roll::Kind),
}
impl Player {
    pub(super) fn companion(
        &mut self,
        h: &mut dyn HostServices,
        stem: &str,
        action: Action,
    ) -> Result<()> {
        let stem = component(stem)?;
        let name = if stem.to_ascii_lowercase().ends_with(".s") {
            stem.to_owned()
        } else {
            format!("{stem}.S")
        };
        let fs = h.storage(self.id)?;
        self.slots = Some(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let file = fs
                .list(Mount::Asset, "")?
                .into_iter()
                .find(|f| f.eq_ignore_ascii_case(&name))
                .with_context(|| format!("missing Marble companion {name}"))?;
            let source = fs.open_asset(&VfsPath::new(Mount::Asset, &file)?)?;
            let bytes =
                crysirror_resource::io::read_all_checked(source.as_ref(), 4 << 20, &|| {
                    cancel.check()
                })?;
            let script = Script::parse_rows(&bytes, matches!(action, Action::Catalogue(Some(_))))?;
            Ok(Receipt::Script(action, script))
        })?);
        Ok(())
    }
    pub(super) fn apply_companion(
        &mut self,
        action: Action,
        script: Script,
        now: u64,
    ) -> Result<()> {
        match action {
            Action::Effect(label) => {
                self.state.effects = Some(timeline::Effects::parse(&script, &label, now)?)
            }
            Action::Board(label) => self.state.board(&script, label.as_deref())?,
            Action::Catalogue(group) => self.state.catalogue(script, group)?,
            Action::Roll(kind) => self.roll = Some(roll::Roll::parse(kind, script, now)?),
            Action::Click(label) => {
                self.pointer_missed = false;
                self.hover = [-1; 2];
                self.state.click_map(
                    &script,
                    &label,
                    self.script.as_ref().context("missing clickmap caller")?,
                    now,
                )?
            }
        }
        self.dirty = true;
        Ok(())
    }
}
