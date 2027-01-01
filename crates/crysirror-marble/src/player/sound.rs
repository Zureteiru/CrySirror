// SPDX-License-Identifier: MPL-2.0
//! Marble MBL stems have no extensions. Ogg voices go directly to the
//! mixer. WADY is normalized by the shared archive codec on the serial
//! worker before publishing an immutable WAV to the host.
use super::*;
use crysirror_core::service::EncodedAudio;
use crysirror_resource::{DecodeContext, FileRegistry};

impl Player {
    pub(super) fn queue_sound(
        &mut self,
        h: &mut dyn HostServices,
        channel: u32,
        path: VfsPath,
        parameters: AudioParameters,
    ) -> Result<()> {
        if channel == 1 && self.state.vars.system[6] == 0 {
            self.audio.begin(
                h,
                AudioRequest::PlayAsset {
                    channel,
                    source: AudioAsset {
                        path,
                        frame_limit: None,
                    },
                    intro: None,
                    parameters,
                },
            )?;
            return Ok(());
        }
        ensure!(self.sound.is_none(), "Marble audio worker already occupied");
        let fs = h.storage(self.id)?;
        let id = self.id;
        self.sound = Some(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let mut path = path;
            // 0043d695 / 004403ed try the alternate voice first for a
            // renamed protagonist. The original stem remains the fallback.
            if channel == 1 {
                let alternate = VfsPath::new(Mount::Asset, &format!("{}X", path.relative()))?;
                if fs.exists(&alternate) {
                    path = alternate;
                }
            }
            if channel == 2 && !fs.exists(&path) {
                let name = path
                    .relative()
                    .strip_prefix("se/")
                    .context("invalid SE path")?;
                for dir in ["se2", "se0"] {
                    let alt = VfsPath::new(Mount::Asset, &format!("{dir}/{name}"))?;
                    if fs.exists(&alt) {
                        path = alt;
                        break;
                    }
                }
            }
            let reader = fs
                .open_asset(&path)
                .with_context(|| format!("Marble sound {}", path.relative()))?;
            let mut magic = [0; 4];
            crysirror_resource::read_exact_at(reader.as_ref(), 0, &mut magic)?;
            if &magic != b"WADY" {
                return Ok(AudioRequest::PlayAsset {
                    channel,
                    source: AudioAsset {
                        path,
                        frame_limit: None,
                    },
                    intro: None,
                    parameters,
                });
            }
            let mut formats = FileRegistry::default();
            crysirror_formats_arc::register_audio(&mut formats)?;
            let mut cx = DecodeContext::new(id).with_cancellation(cancel.clone());
            cx.limits.max_entry_size = 128 << 20;
            let (_, wave) = formats.decode(path.relative(), reader, Some("ivory/wady"), &cx)?;
            let bytes = crysirror_resource::io::read_all_checked(
                wave.reader.as_ref(),
                cx.limits.max_entry_size,
                &|| cancel.check(),
            )?;
            Ok(AudioRequest::Play {
                channel,
                source: EncodedAudio {
                    bytes: bytes.into(),
                    frame_limit: None,
                },
                intro: None,
                parameters,
            })
        })?);
        Ok(())
    }
}
