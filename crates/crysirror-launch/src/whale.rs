// SPDX-License-Identifier: MPL-2.0
//! Optional local Whale catalog. Keep large filename lists and caller material
//! out of the serializable launch plan. Only the mounted client can supply them.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::ClientStorage,
    state::ClientId,
};
use crysirror_resource::{MemoryKeyProvider, read_all};
use serde_json::Value;
use std::sync::Arc;

const MAX_LIST: u64 = 8 << 20;

pub(crate) fn configure(
    storage: &dyn ClientStorage,
    client: ClientId,
    profile: &Value,
) -> Result<Option<Arc<MemoryKeyProvider>>> {
    let raw = VfsPath::new(Mount::Asset, "whale.key")?;
    let bytes = if storage.exists(&raw) {
        read_all(storage.open_asset(&raw)?.as_ref(), 1 << 20)?
    } else if let Some(path) = profile["parameters"]["whale/dat"]["catalog"].as_str() {
        let list = VfsPath::new(Mount::Asset, path)?;
        let bytes = read_all(storage.open_asset(&list)?.as_ref(), MAX_LIST)?;
        let title = std::str::from_utf8(&bytes)?
            .trim_start_matches('\u{feff}')
            .lines()
            .next()
            .context("Whale catalog title missing")?;
        ensure!(
            !title.trim().is_empty() && title.len() <= 1024 && !title.chars().any(char::is_control),
            "invalid Whale catalog title"
        );
        let (encoded, _, bad) = encoding_rs::SHIFT_JIS.encode(title);
        ensure!(!bad, "Whale catalog title is not CP932");
        encoded.into_owned()
    } else {
        return Ok(None);
    };
    let provider = Arc::new(MemoryKeyProvider::default());
    provider.insert(client, "whale/dat.game_key", bytes)?;
    Ok(Some(provider))
}
