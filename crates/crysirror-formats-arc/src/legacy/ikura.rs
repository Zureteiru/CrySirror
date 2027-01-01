// SPDX-License-Identifier: MPL-2.0
//! Ikura GDL volume directories. Old DRS has an extra anonymous end row.
//! SM2MPX10 instead records lengths individually and pads payloads.
use super::*;

pub(super) static FORMATS: &[Legacy] = &[Legacy {
    id: "ikura/drs",
    probe: Some(|s| Ok(directory(s)?.is_some())),
    open,
}];

// Disc WMSC volumes can have a two-sector preamble. The offsets in
// both the header and the rows are relative to the SM2MPX10 signature.
fn directory(s: &dyn AssetReader) -> Result<Option<u64>> {
    if magic(s, 0, b"SM2MPX10")? {
        return Ok(Some(0));
    }
    if magic(s, 0, &[0; 8])? && magic(s, 4096, b"SM2MPX10")? {
        return Ok(Some(4096));
    }
    Ok(None)
}

fn open(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let len = length(s)?;
    let mut rows = Vec::new();
    if let Some(base) = directory(s)? {
        let h = bytes(s, base, 32, 32)?;
        let n = le32(&h, 8)? as usize;
        limits(cx, n)?;
        let end = 32 + n as u64 * 20;
        ensure!(
            le32(&h, 28)? == 32 && u64::from(le32(&h, 12)?) == end,
            "SM2MPX10 directory bounds"
        );
        let t = index(s, cx, base + 32, end - 32)?;
        for (i, p) in t.chunks_exact(20).enumerate() {
            cx.check_cancelled()?;
            let off = u64::from(le32(p, 12)?);
            let size = u64::from(le32(p, 16)?);
            ensure!(off >= end && off <= len - base, "invalid SM2MPX10 offset");
            let path = sjis(zstr(&p[..12]))?;
            let available = len - base - off;
            if size <= available {
                rows.push(Row::raw(path, base + off, size));
                continue;
            }
            // Some two-sector WMSC discs end at the aligned logical
            // length, excluding the preamble. Preserve earlier tracks.
            // The final RIFF is incomplete and must fail on direct access.
            ensure!(
                base == 4096
                    && i > 0
                    && i + 1 == n
                    && zstr(&h[16..28]).eq_ignore_ascii_case(b"wmsc")
                    && (off + size).next_multiple_of(16) == len
                    && available >= 12,
                "invalid SM2MPX10 range"
            );
            let riff = bytes(s, base + off, 12, 12)?;
            ensure!(
                &riff[..4] == b"RIFF"
                    && &riff[8..] == b"WAVE"
                    && u64::from(le32(&riff, 4)?) + 8 == size,
                "invalid final WMSC wave"
            );
            rows.push(Row::packed(
                path,
                base + off,
                available,
                size,
                Plan::Unsupported("truncated final WMSC wave"),
            ));
        }
    } else {
        let size = u16::from_le_bytes(bytes(s, 0, 2, 2)?.try_into().unwrap()) as usize;
        ensure!(size >= 32 && size % 16 == 0, "invalid DRS directory size");
        limits(cx, size / 16 - 1)?;
        let t = index(s, cx, 2, size as u64)?;
        ensure!(
            le32(&t, 12)? as usize == 2 + size
                && t[size - 16..size - 4] == [0; 12]
                && u64::from(le32(&t, size - 4)?) == len,
            "invalid DRS boundary rows"
        );
        for p in t.windows(32).step_by(16) {
            cx.check_cancelled()?;
            let from = u64::from(le32(p, 12)?);
            let to = u64::from(le32(p, 28)?);
            ensure!(from <= to && to <= len, "invalid DRS range");
            rows.push(Row::raw(sjis(zstr(&p[..12]))?, from, to - from));
        }
    }
    Ok(rows)
}
