// SPDX-License-Identifier: MPL-2.0
//! Keep the logical binding scoped to one client. Only the asset name and
//! canonical string alias belong to persistent state, never a worker ticket.
use super::*;
use crysirror_core::service::{
    FontHandle, FontJob, FontLibrary, FontLoadSource, FontLoadSpec, FontLoadState,
};

pub(super) struct Face {
    library: Arc<dyn FontLibrary>,
    handle: FontHandle,
    alias: String,
}
impl Drop for Face {
    fn drop(&mut self) {
        let _ = self.library.release_font(self.handle);
    }
}
pub(super) struct Load {
    library: Arc<dyn FontLibrary>,
    job: FontJob,
    key: String,
    command: Option<(String, Vec<String>, bool)>,
}
impl Drop for Load {
    fn drop(&mut self) {
        let _ = self.library.release_job(self.job);
    }
}
impl Player {
    pub(super) fn request_font(
        &mut self,
        h: &mut dyn HostServices,
        file: &str,
        command: Option<(&str, &[&str], bool)>,
    ) -> Result<Option<String>> {
        let asset = path("Fonts", file)?;
        if let Some(face) = self.s.display.fonts.get(&asset) {
            return Ok(Some(face.alias.clone()));
        }
        let lib = h.font_library(self.id)?;
        let key = asset.strip_prefix("Fonts/").unwrap_or(&asset);
        if let Some(alias) = lib.resolve_alias(key)? {
            return Ok(Some(alias));
        }
        ensure!(
            self.s.display.fonts.len() < 64 && self.pending.is_none(),
            "font binding limit"
        );
        let job = lib.begin(FontLoadSpec {
            name: key.to_owned(),
            source: FontLoadSource::Storage(VfsPath::new(Mount::Asset, &asset)?),
            face_index: 0,
        })?;
        let command = command.map(|(op, args, hidden)| {
            (
                op.to_owned(),
                args.iter().map(|s| s.to_string()).collect(),
                hidden,
            )
        });
        self.pending = Some(platform::Pending::Font(Load {
            library: lib,
            job,
            key: asset,
            command,
        }));
        Ok(None)
    }
    pub(super) fn poll_font(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(platform::Pending::Font(load)) = self.pending.as_mut() else {
            unreachable!()
        };
        let info = match load.library.status(load.job)? {
            FontLoadState::Pending => return Ok(false),
            FontLoadState::Failed(e) => bail!("font {}: {e}", load.key),
            FontLoadState::Ready(info) => info,
        };
        ensure!(info.handle.owner == self.id, "font owner mismatch");
        self.s.display.fonts.insert(
            load.key.clone(),
            Arc::new(Face {
                library: load.library.clone(),
                handle: info.handle,
                alias: info.alias,
            }),
        );
        let command = load.command.take();
        self.pending = None;
        if let Some((op, args, hidden)) = command {
            let args = args.iter().map(String::as_str).collect::<Vec<_>>();
            if op == "createDummyCG" {
                self.dummy_cg(h, &args)?;
            } else {
                self.text_with_font(h, &op, &args, hidden)?;
            }
        }
        Ok(self.pending.is_none())
    }
    pub(super) fn text_with_font(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        hidden: bool,
    ) -> Result<()> {
        let index = match op {
            "text" => 4,
            "textbox" => 6,
            "textFont" => args.len().saturating_sub(1),
            "btnText" => 1,
            _ => usize::MAX,
        };
        let mut args = args.to_vec();
        let value;
        let alias;
        if let Some(file) = args.get(index).copied() {
            if file.starts_with('(') {
                value =
                    expr::eval(file, &mut self.s, h, self.id, self.dict.as_deref())?.display()?;
                args[index] = &value;
            }
            if is_font(args[index]) {
                let Some(resolved) =
                    self.request_font(h, args[index], Some((op, &args, hidden)))?
                else {
                    return Ok(());
                };
                alias = resolved;
                args[index] = &alias;
            }
        }
        if op == "btnText" {
            self.button(h, op, &args, hidden)
        } else {
            self.letter_command(h, op, &args, hidden)
        }
    }
}
pub(super) fn is_font(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, s)| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "ttf" | "otf" | "ttc" | "otc"
        )
    })
}
