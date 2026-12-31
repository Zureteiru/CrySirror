// SPDX-License-Identifier: MPL-2.0
#![forbid(unsafe_code)]
mod agf;
#[path = "age_edit.rs"]
mod edit;
mod pajamas;
mod pj_buttons;
mod pj_cursor;
mod pj_mark;
mod pj_planes;
mod pj_scroll;
mod pj_text;
mod pj_thumb;
mod pj_transition;
mod pj_weather;
mod player;
mod scene;

use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
    state::ClientId,
};
use crysirror_resource::io::read_all;
use crysirror_runtime::{AdapterRegistry, model::ClientSpec, runtime::VmFactory};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const PJ_HEADER: &[u8] = b"PJADV_SF0001";

/// Paths are client-relative, including any package mount prefix.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Path to the PJADV scenario.
    pub entry: String,
    /// PJADV text table.
    #[serde(default)]
    pub text: Option<String>,
    /// PJADV filename table.
    #[serde(default)]
    pub names: Option<String>,
    /// Mounted game data roots, in lookup order.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Logical canvas size in pixels.
    pub canvas: [u32; 2],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Engine {
    Pajamas,
}
impl Engine {
    fn id(self) -> &'static str {
        match self {
            Self::Pajamas => "pajamas",
        }
    }
}
impl VmFactory for Engine {
    fn create(
        &self,
        id: ClientId,
        spec: &ClientSpec,
    ) -> Result<Box<dyn crysirror_core::vm::VmAdapter>> {
        ensure!(spec.program.is_empty(), "native script required");
        let c: Config = serde_json::from_value(spec.config.clone())?;
        ensure!(
            c.canvas.iter().all(|v| (200..=8192).contains(v)),
            "invalid ADV canvas"
        );
        Ok(Box::new(player::Player::new(*self, id, c)))
    }
}
pub fn register_pajamas(r: &mut AdapterRegistry) -> Result<()> {
    r.register(Engine::Pajamas.id(), Arc::new(Engine::Pajamas))
}

const MAX_FILE: u64 = 64 << 20;
fn read(fs: &dyn ClientStorage, name: &str) -> Result<Vec<u8>> {
    let src = fs
        .open_asset(&VfsPath::new(Mount::Asset, name)?)
        .with_context(|| name.to_string())?;
    read_all(src.as_ref(), MAX_FILE)
}
fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(at..)
            .and_then(|v| v.get(..4))
            .context("truncated script word")?
            .try_into()
            .unwrap(),
    ))
}
fn sjis(b: &[u8]) -> Result<String> {
    let b = b.split(|x| *x == 0).next().unwrap_or_default();
    ensure!(b.len() <= 65536, "oversized string");
    Ok(encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(b)
        .context("invalid CP932")?
        .replace("\r\n", "\n"))
}

#[cfg(test)]
mod tests;

pub(crate) fn picture_size(fs: &dyn ClientStorage, path: &str) -> Result<[i32; 2]> {
    let source = fs.open_asset(&VfsPath::new(Mount::Asset, path)?)?;
    let mut b = [0u8; 26];
    let tga = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("tga"));
    crysirror_resource::io::read_exact_at(&*source, 0, &mut b[..16])?;
    let len = if tga {
        18
    } else if b.starts_with(b"EP") {
        16
    } else if b.starts_with(b"BM") {
        26
    } else {
        24
    };
    if len > 16 {
        crysirror_resource::io::read_exact_at(&*source, 16, &mut b[16..len])?;
    }
    let dims = if tga && matches!(b[2],1..=3|9..=11) {
        [
            u16::from_le_bytes([b[12], b[13]]) as u32,
            u16::from_le_bytes([b[14], b[15]]) as u32,
        ]
    } else if b.starts_with(b"EP") {
        [word(&b, 8)?, word(&b, 12)?]
    } else if b.starts_with(b"BM") {
        [word(&b, 18)?, (word(&b, 22)? as i32).unsigned_abs()]
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        [word(&b, 16)?.swap_bytes(), word(&b, 20)?.swap_bytes()]
    } else {
        anyhow::bail!("unrecognized sprite header {path} {:02x?}", &b[..4]);
    };
    ensure!(
        dims.iter().all(|v| (1..=16384).contains(v)),
        "invalid sprite size"
    );
    Ok(dims.map(|n| n as i32))
}
