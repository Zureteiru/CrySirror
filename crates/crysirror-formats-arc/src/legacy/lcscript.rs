// SPDX-License-Identifier: MPL-2.0
//! LC-Script (LikeC) volumes with a companion LST directory. The volume has
//! no header. The directory and the SNX scripts are masked with one byte.
use super::*;

pub(super) static FORMATS: &[Legacy] = &[Legacy {
    id: "lcscript/lst",
    probe: None,
    open,
}];

const EXTENSIONS: [&str; 6] = ["LST", "SNX", "BMP", "PNG", "WAV", "OGG"];
const SCRIPT: u32 = 1;

fn open(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let path = cx
        .source_name
        .as_deref()
        .context("LST volume requires source_name for companion lookup")?;
    let name = path.rsplit('/').next().unwrap_or(path);
    let table = cx.open_sibling(&format!("{name}.lst"))?;
    let table = index(table.as_ref(), cx, 0, length(table.as_ref())?)?;
    let head = le32(&table, 0)?;
    // The record count is far below 2^24, so its top byte is the mask itself.
    let typed = (head >> 24) as u8;
    let size = length(s)?;
    // The first engine generation has a fixed mask and untyped records.
    match records(&table[4..], head, 0xcc, 36, false, size, cx) {
        Ok(rows) => Ok(rows),
        Err(_) => records(&table[4..], head, typed, 64, true, size, cx),
    }
}

fn records(
    table: &[u8],
    head: u32,
    mask: u8,
    name: usize,
    typed: bool,
    limit: u64,
    cx: &DecodeContext,
) -> Result<Vec<Row>> {
    let word = u32::from_le_bytes([mask; 4]);
    let count = (head ^ word) as usize;
    let stride = 8 + name + if typed { 4 } else { 0 };
    ensure!(
        mask != 0 && count > 0 && count.checked_mul(stride) == Some(table.len()),
        "invalid LST directory size"
    );
    limits(cx, count)?;
    let mut rows = Vec::with_capacity(count);
    for p in table.chunks_exact(stride) {
        cx.check_cancelled()?;
        let offset = u64::from(le32(p, 0)? ^ word);
        let size = u64::from(le32(p, 4)? ^ word);
        // NUL and the mask value itself are stored unmasked.
        let raw: Vec<u8> = zstr(&p[8..8 + name])
            .iter()
            .map(|&b| if b == mask { b } else { b ^ mask })
            .collect();
        let mut path = sjis(&raw)?;
        ensure!(!path.is_empty(), "unnamed LST member");
        ensure!(
            offset <= limit && size <= limit - offset,
            "LST member outside volume: {path}"
        );
        let kind = if typed { le32(p, 8 + name)? } else { u32::MAX };
        if let Some(ext) = EXTENSIONS.get(kind as usize) {
            path = format!("{path}.{ext}");
        }
        let mut row = Row::raw(path, offset, size);
        if kind == SCRIPT {
            let key = mask.wrapping_add(1);
            row.plan = decode(move |data, _| Ok(data.iter().map(|b| b ^ key).collect()));
        }
        rows.push(row);
    }
    Ok(rows)
}
