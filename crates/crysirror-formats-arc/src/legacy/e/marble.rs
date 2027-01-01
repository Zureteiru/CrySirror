// SPDX-License-Identifier: MPL-2.0
//! Marble MBL volumes. Scenario members are XORed with a title passphrase
//! stored as a C string in the installed engine image. The reader finds it
//! there by trial, so no passphrase table is distributed.
use super::*;
use std::collections::BTreeSet;

const PROGRAM_LIMIT: u64 = 16 << 20;

pub(super) fn open(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let h = bytes(s, 0, 8, 8)?;
    let n = le32(&h, 0)? as usize;
    limits(cx, n)?;
    ensure!(n > 0, "empty MBL");
    for (start, name) in [(4, 16), (8, le32(&h, 4)? as usize), (4, 56)] {
        if name == 0 || name > 16384 {
            continue;
        }
        if let Ok((mut rows, scripts)) = records(s, cx, n, start, name) {
            decrypt_scripts(s, cx, &mut rows, &scripts)?;
            return Ok(rows);
        }
    }
    bail!("unsupported MBL layout")
}

/// Rows and the positions of scenario members.
fn records(
    s: &dyn AssetReader,
    cx: &DecodeContext,
    n: usize,
    start: u64,
    name: usize,
) -> Result<(Vec<Row>, Vec<usize>)> {
    let t = index(s, cx, start, n as u64 * (name as u64 + 8))?;
    let source = cx.source_name.as_deref().unwrap_or_default();
    let data_volume = source
        .rsplit_once('.')
        .is_some_and(|(stem, _)| stem.to_ascii_lowercase().ends_with("_data"));
    let mut rows = Vec::new();
    let mut scripts = Vec::new();
    for (i, p) in t.chunks_exact(name + 8).enumerate() {
        let field = &p[..name];
        let stem = zstr(field);
        // The suffix follows the NUL. The rest of the field is uninitialized.
        let suffix = zstr(field.get(stem.len() + 1..).unwrap_or_default());
        let mut path = sjis(stem)?;
        let named = has_ext(&path, "s");
        if named || data_volume || suffix.eq_ignore_ascii_case(b"s") {
            if !named {
                path.push_str(".S");
            }
            scripts.push(i);
        }
        rows.push(Row::raw(
            path,
            u64::from(le32(p, name)?),
            u64::from(le32(p, name + 4)?),
        ));
    }
    let e = rows.last().context("empty MBL")?;
    ensure!(
        e.offset + e.stored == length(s)?,
        "MBL final entry mismatch"
    );
    Ok((checked_rows(s, cx, rows)?, scripts))
}

#[derive(Clone)]
enum Cipher {
    Plain,
    Negate,
    Xor(Arc<[u8]>),
}
impl Cipher {
    fn apply(&self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Plain => data.to_vec(),
            Self::Negate => data.iter().map(|b| b.wrapping_neg()).collect(),
            Self::Xor(key) => data
                .iter()
                .zip(key.iter().cycle())
                .map(|(b, k)| b ^ k)
                .collect(),
        }
    }
}

fn decrypt_scripts(
    s: &dyn AssetReader,
    cx: &DecodeContext,
    rows: &mut [Row],
    scripts: &[usize],
) -> Result<()> {
    // Evenly spread members. Enough text separates the real key from chance.
    let mut samples = Vec::new();
    let mut total = 0;
    for &i in scripts.iter().step_by((scripts.len() / 16).max(1)) {
        cx.check_cancelled()?;
        let row = &rows[i];
        let data = bytes(s, row.offset, row.stored.min(4096), 4096)?;
        total += data.len();
        samples.push(data);
    }
    if total == 0 {
        return Ok(());
    }
    let mut best = (usize::MAX, Cipher::Plain);
    let mut consider = |cipher: Cipher| {
        let mut faults = 0;
        for data in &samples {
            // Most candidates fail within the first few bytes.
            for size in [data.len().min(64), data.len()] {
                let found = text_faults(&cipher.apply(&data[..size]));
                if faults + found > best.0 {
                    return;
                }
                if size == data.len() {
                    faults += found;
                    break;
                }
            }
        }
        if faults < best.0 {
            best = (faults, cipher);
        }
    };
    consider(Cipher::Plain);
    consider(Cipher::Negate);
    for key in keys(cx)? {
        cx.check_cancelled()?;
        consider(Cipher::Xor(key.into()));
    }
    let (faults, cipher) = best;
    for &i in scripts {
        let cipher = cipher.clone();
        rows[i].plan = if faults * 200 < total {
            decode(move |data, _| Ok(cipher.apply(data)))
        } else {
            Plan::Unsupported("Marble script passphrase not found in EXE.DAT")
        };
    }
    Ok(())
}

/// A caller key, or every C string in the engine image beside the volume.
fn keys(cx: &DecodeContext) -> Result<BTreeSet<Vec<u8>>> {
    let params = cx.parameters.get("ivory/mbl");
    if params.and_then(|p| p.get("key_id")).is_some() {
        return Ok([profiles::key(cx, "ivory/mbl")?]
            .into_iter()
            .filter(|k| !k.is_empty())
            .collect());
    }
    let program = params
        .and_then(|p| p.get("program"))
        .and_then(|p| p.as_str())
        .unwrap_or("EXE.DAT");
    if cx.source_name.is_none() || cx.resolver.is_none() {
        return Ok(BTreeSet::new());
    }
    let Ok(image) = cx.open_sibling(program) else {
        return Ok(BTreeSet::new());
    };
    let image = bytes(image.as_ref(), 0, length(image.as_ref())?, PROGRAM_LIMIT)?;
    Ok(image
        .split(|&b| b == 0)
        .filter(|s| (1..=64).contains(&s.len()) && text_faults(s) == 0)
        .map(<[u8]>::to_vec)
        .collect())
}

/// Bytes that cannot occur in NUL-delimited CP932 lines.
fn text_faults(text: &[u8]) -> usize {
    let mut faults = 0;
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            0 | b'\t' | b'\r' | b'\n' | 0x20..=0x7e | 0xa1..=0xdf => {}
            0x81..=0x9f | 0xe0..=0xfc => {
                i += 1;
                // A sample can end inside a character.
                if text
                    .get(i)
                    .is_some_and(|b| !matches!(b, 0x40..=0x7e | 0x80..=0xfc))
                {
                    faults += 1;
                }
            }
            _ => faults += 1,
        }
        i += 1;
    }
    faults
}
