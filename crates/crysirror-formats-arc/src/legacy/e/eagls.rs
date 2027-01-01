// SPDX-License-Identifier: MPL-2.0
//! EAGLS PAK volumes. The companion IDX is XORed with an engine-wide key and
//! followed by its seed. Script members are decrypted here; GR members keep
//! their stored form because the shared image decoder identifies the cipher.
use super::*;

const INDEX_KEY: &[u8] = b"1qaz2wsx3edc4rfv5tgb6yhn7ujm8ik,9ol.0p;/-@:^[]";
/// Label table of a Windows event: 100 records of 36 bytes.
const EVENT_HEADER: usize = 3600;
/// Header of the older script container.
const ADVSYS_HEADER: usize = 136_000;

pub(super) fn open(s: &dyn AssetReader, cx: &DecodeContext) -> Result<Vec<Row>> {
    let params = cx.parameters.get("eagls/pak");
    let name = match params.and_then(|p| p.get("table")).and_then(|p| p.as_str()) {
        Some(name) => name.to_owned(),
        None => profiles::sibling_name(cx, "idx")?,
    };
    let table = cx.open_sibling(&name)?;
    let len = length(table.as_ref())?;
    ensure!(len >= 4, "short EAGLS index");
    let mut data = index(table.as_ref(), cx, 0, len - 4)?;
    let seed = le32(&bytes(table.as_ref(), len - 4, 4, 4)?, 0)?;
    let custom = match params.and_then(|p| p.get("key_id")) {
        Some(_) => Some(profiles::key(cx, "eagls/pak")?),
        None => None,
    };
    let key = custom.as_deref().unwrap_or(INDEX_KEY);
    ensure!(!key.is_empty(), "empty EAGLS index key");
    let mut random = crate::eagls::crt(seed);
    for v in &mut data {
        *v ^= key[random() % key.len()];
    }
    // Both layouts reserve 10000 records. Try the one that fits the reserved
    // size first, then let the record bounds decide.
    let size = length(s)?;
    let wide_first = data.len() >= 400_000;
    let mut rows = match records(&data, wide_first, size, cx) {
        Ok(rows) => rows,
        Err(first) => records(&data, !wide_first, size, cx).map_err(|_| first)?,
    };
    if let Some(cipher) = script_cipher(s, &rows, cx)? {
        let scripts = rows
            .iter_mut()
            .filter(|r| has_ext(&r.path, "dat") && r.stored > EVENT_HEADER as u64);
        for row in scripts {
            // The final stored byte is the seed, not part of the text.
            if cipher == Cipher::Event {
                row.size -= 1;
            }
            row.plan = decode(move |data, _| cipher.decrypt(data));
        }
    }
    checked_rows(s, cx, rows)
}

/// Records are a name, an offset and a length. The first layout uses a
/// 20-byte name and 32-bit offset, the later one 24 bytes and 64 bits.
fn records(data: &[u8], wide: bool, limit: u64, cx: &DecodeContext) -> Result<Vec<Row>> {
    let (stride, name) = if wide { (40, 24) } else { (28, 20) };
    let mut rows = Vec::new();
    for p in data.chunks(stride) {
        if p[0] == 0 {
            break;
        }
        ensure!(p.len() == stride, "truncated EAGLS index record");
        limits(cx, rows.len() + 1)?;
        let path = sjis(zstr(&p[..name]))?;
        ensure!(
            !path.chars().any(char::is_control),
            "invalid EAGLS member name"
        );
        let (offset, size) = if wide {
            (
                u64::from_le_bytes(p[24..32].try_into()?),
                u64::from(le32(p, 32)?),
            )
        } else {
            (u64::from(le32(p, 20)?), u64::from(le32(p, 24)?))
        };
        rows.push(Row::raw(path, offset, size));
    }
    // Offsets carry a constant bias, equal to the position of the first member.
    let bias = rows
        .iter()
        .map(|r| r.offset)
        .min()
        .context("empty EAGLS index")?;
    for r in &mut rows {
        r.offset -= bias;
        ensure!(
            r.offset <= limit && r.stored <= limit - r.offset,
            "EAGLS member outside volume: {}",
            r.path
        );
    }
    Ok(rows)
}

#[derive(Clone, Copy, PartialEq)]
enum Cipher {
    Plain,
    Event,
    AdvSys,
}
impl Cipher {
    fn decrypt(self, data: &[u8]) -> Result<Vec<u8>> {
        let mut out = data.to_vec();
        match self {
            Self::Plain => {}
            Self::Event => {
                ensure!(out.len() > EVENT_HEADER, "short EAGLS event");
                // The runtime seeds from a signed char.
                let seed = out.pop().unwrap() as i8;
                let mut random = crate::eagls::crt(i32::from(seed) as u32);
                for v in out[EVENT_HEADER..].iter_mut().step_by(2) {
                    *v ^= crate::eagls::KEY[random() % 12];
                }
            }
            Self::AdvSys => {
                for (v, k) in out
                    .iter_mut()
                    .skip(ADVSYS_HEADER)
                    .zip(b"ADVSYS".iter().cycle())
                {
                    *v ^= k;
                }
            }
        }
        Ok(out)
    }
    fn header(self) -> usize {
        match self {
            Self::AdvSys => ADVSYS_HEADER,
            _ => EVENT_HEADER,
        }
    }
}

/// The volume does not name its script cipher. Decrypted scripts are CP932
/// text, while a wrong cipher leaves control characters behind. Compare the
/// candidates over several members and refuse a volume that none explains.
fn script_cipher(s: &dyn AssetReader, rows: &[Row], cx: &DecodeContext) -> Result<Option<Cipher>> {
    const SAMPLES: usize = 8;
    let mut total = 0;
    let mut faults = [0usize; 3];
    let ciphers = [Cipher::Event, Cipher::Plain, Cipher::AdvSys];
    let scripts = rows
        .iter()
        .filter(|r| has_ext(&r.path, "dat") && r.stored > EVENT_HEADER as u64 + 1);
    for row in scripts.take(SAMPLES) {
        cx.check_cancelled()?;
        let data = bytes(s, row.offset, row.stored, cx.limits.max_entry_size)?;
        total += data.len();
        for (cipher, faults) in ciphers.iter().zip(&mut faults) {
            *faults += match data.len() > cipher.header() {
                true => text_faults(&cipher.decrypt(&data)?[cipher.header()..]),
                false => data.len(),
            };
        }
    }
    if total == 0 {
        return Ok(None);
    }
    let best = (0..3).min_by_key(|&i| faults[i]).unwrap();
    ensure!(
        faults[best] * 200 < total,
        "unknown EAGLS script encryption"
    );
    Ok(Some(ciphers[best]))
}
fn text_faults(text: &[u8]) -> usize {
    let end = text.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
    text[..end]
        .iter()
        .filter(|&&b| (b < 32 && !matches!(b, b'\t' | b'\r' | b'\n')) || b == 127)
        .count()
}
