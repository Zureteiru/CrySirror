// SPDX-License-Identifier: MPL-2.0
//! Marble Engine. The VM owns the scenario cursor and native variables.
//! Files, layering, text shaping, channel playback and input belong to the host.
mod expression;
mod objects;
mod player;
mod script;

use anyhow::{Result, ensure};
use crysirror_core::{state::ClientId, vm::VmAdapter};
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Marble64,
    Marble65,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Config {
    /// Relative path to the original editor script, normally MAIN.S.
    pub entry: String,
    /// Command vocabulary selected by the engine executable.
    pub profile: Profile,
}

struct Factory;
impl VmFactory for Factory {
    fn create(&self, id: ClientId, spec: &ClientSpec) -> Result<Box<dyn VmAdapter>> {
        ensure!(spec.program.is_empty(), "Marble requires native .S scripts");
        let config: Config = serde_json::from_value(spec.config.clone())?;
        let mut vm = player::Player::new(id, config)?;
        vm.configure_text(&spec.config)?;
        Ok(Box::new(vm))
    }
}

/// Install the native editor-script adapter without resolving any game files.
pub fn register(registry: &mut AdapterRegistry) -> Result<()> {
    registry.register("marble", Arc::new(Factory))
}

impl Profile {
    /// Match the native command vocabulary without executing any game code.
    pub fn from_image(image: &[u8]) -> Option<Self> {
        if !image.starts_with(b"MZ") || !image.windows(12).any(|s| s == b"MARBLEENGINE") {
            return None;
        }
        let offset = u32::from_le_bytes(image.get(60..64)?.try_into().ok()?) as usize;
        if !image.get(offset..)?.starts_with(b"PE\0\0\x4c\x01") {
            return None;
        }
        for p in [Self::Marble64, Self::Marble65] {
            let mut words = Vec::new();
            for i in 0..script::COMMANDS.len() {
                if let Some(prefix) = script::prefix(p, i) {
                    words.extend(prefix.as_bytes());
                    words.push(0);
                }
            }
            if image.windows(words.len()).any(|s| s == words) {
                return Some(p);
            }
        }
        None
    }
}
