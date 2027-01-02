// SPDX-License-Identifier: MPL-2.0
//! Per-file wrappers of several scenario engines. They apply to loose files
//! and archive members alike, after the container has been opened. All keys
//! are engine constants or stored in the file.
use anyhow::{Context, Result, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::AssetReader,
};
use crysirror_resource::{io, read_exact_at};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Arc, Mutex},
};

type Reader = Arc<dyn AssetReader>;
type Check<'a> = &'a dyn Fn() -> Result<()>;

/// Return a reader of the unwrapped data, or `source` itself if the file has
/// no known wrapper. `limit` bounds files that must be held in memory.
pub fn open(
    engine: &str,
    path: &str,
    source: Reader,
    limit: u64,
    check: Check<'_>,
) -> Result<Reader> {
    let len = source.len()?;
    let ext = path
        .rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
    let mut head = [0; 16];
    let head = &mut head[..len.min(16) as usize];
    read_exact_at(source.as_ref(), 0, head)?;
    match engine {
        "bruns" => bruns(source, len, head, limit, check),
        "lightvn" => {
            if path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("0.mcdat"))
                && let Some(index) = mcdat_table(source.clone(), len)?
            {
                return Ok(index);
            }
            lightvn(source, len, head)
        }
        "saisys" if ext == "scn" => saisys(source, limit, check),
        "ikura" if matches!(ext.as_str(), "isf" | "snr") => ikura(source, limit, check),
        _ => Ok(source),
    }
}

/// XOR every byte with a function of its position, without buffering files.
struct Masked<F> {
    source: Reader,
    mask: F,
}
impl<F: Fn(u64) -> u8 + Send + Sync> AssetReader for Masked<F> {
    fn len(&self) -> crysirror_core::Result<u64> {
        self.source.len()
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let n = self.source.read_at(offset, out)?;
        for (i, v) in out[..n].iter_mut().enumerate() {
            *v ^= (self.mask)(offset + i as u64);
        }
        Ok(n)
    }
}

/// EENC masks a file with one word, EENZ also deflates it first. The word at
/// offset 4 is the plain size and, combined with a constant, the key. UM3 is
/// Ogg with the first 2048 bytes inverted.
fn bruns(source: Reader, len: u64, head: &[u8], limit: u64, check: Check<'_>) -> Result<Reader> {
    if head.starts_with(&[0xb0, 0x98, 0x98, 0xac]) {
        let mask = |at| if at < 0x800 { 0xff } else { 0 };
        return Ok(Arc::new(Masked { source, mask }));
    }
    let packed = head.starts_with(b"EENZ");
    if !packed && !head.starts_with(b"EENC") {
        return Ok(source);
    }
    let size = u32::from_le_bytes(head.get(4..8).context("short EENC header")?.try_into()?);
    let key = (size ^ 0xdead_beef).to_le_bytes();
    let body: Reader = Arc::new(Masked {
        source: crysirror_resource::subrange(source, 8, len - 8)?,
        mask: move |at| key[(at & 3) as usize],
    });
    if !packed {
        ensure!(u64::from(size) == len - 8, "EENC size mismatch");
        return Ok(body);
    }
    ensure!(u64::from(size) <= limit, "EENZ byte limit");
    let data = io::read_all_checked(body.as_ref(), limit, check)?;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data.as_slice())
        .take(u64::from(size) + 1)
        .read_to_end(&mut out)
        .context("EENZ stream")?;
    ensure!(out.len() == size as usize, "EENZ size mismatch");
    Ok(io::memory(out))
}

const LIGHTVN_KEY: &[u8; 25] = b"d6c5fKI3GgBWpZF3Tz6ia3kF0";

/// Unmask `0.mcdat`, the name table of an MCDAT installation. Unlike the
/// other files it is masked in both directions over its whole length.
/// Returns `None` if the result does not start a JSON object.
fn mcdat_table(source: Reader, len: u64) -> Result<Option<Reader>> {
    let mask = move |at: u64| {
        let mut v = LIGHTVN_KEY[(at % 25) as usize];
        if at > 0 && at < len {
            v ^= LIGHTVN_KEY[((len - at) % 25) as usize];
        }
        v
    };
    let table: Reader = Arc::new(Masked { source, mask });
    let mut head = [0; 16];
    let head = &mut head[..len.min(16) as usize];
    read_exact_at(table.as_ref(), 0, head)?;
    let json = head.first() == Some(&b'{')
        && head[1..]
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .is_none_or(|b| matches!(b, b'"' | b'}'));
    Ok(json.then_some(table))
}

/// Read the name table of a Light.vn MCDAT installation from the raw
/// `Data/_/0.mcdat`. Maps each logical path, such as `scripts/title.txt`, to
/// its numbered file, such as `Data/_/9455.mcdat`. Both are canonical asset
/// paths with the stored letter case. The numbered files keep their own mask,
/// which [`open`] removes.
pub fn mcdat_index(source: Reader, check: Check<'_>) -> Result<BTreeMap<String, String>> {
    const LIMIT: u64 = 64 << 20;
    let len = source.len()?;
    ensure!(len <= LIMIT, "MCDAT name table byte limit");
    let table = mcdat_table(source, len)?.context("0.mcdat is not a name table")?;
    let data = io::read_all_checked(table.as_ref(), LIMIT, check)?;
    let stored: BTreeMap<String, String> =
        serde_json::from_slice(&data).context("MCDAT name table")?;
    let canonical = |path: &str| -> Result<String> {
        let path = path.replace('\\', "/");
        ensure!(
            VfsPath::new(Mount::Asset, &path)?.relative() == path,
            "noncanonical MCDAT path {path}"
        );
        Ok(path)
    };
    let mut index = BTreeMap::new();
    for (name, file) in stored {
        check()?;
        let name = canonical(&name)?;
        ensure!(!index.contains_key(&name), "duplicate MCDAT name {name}");
        index.insert(name, canonical(&file)?);
    }
    Ok(index)
}

/// Light.vn masks the first 100 bytes and, counted from the end, bytes 1–99.
/// In files under 199 bytes the two ranges overlap.
fn lightvn(source: Reader, len: u64, head: &[u8]) -> Result<Reader> {
    // Projects can also ship plain files.
    let plain = head.is_empty()
        || media_extension(head).is_some()
        || head.get(4..8) == Some(b"ftyp".as_slice())
        || [b"PK\x03\x04".as_slice(), b"\0\x01\0\0", b"\0\0\x01\xba"]
            .iter()
            .any(|magic| head.starts_with(magic));
    if plain {
        return Ok(source);
    }
    let mask = move |at: u64| {
        let mut v = 0;
        if at < 100 {
            v ^= LIGHTVN_KEY[(at % 25) as usize];
        }
        if at > 0 && at < len && len - at < 100 {
            v ^= LIGHTVN_KEY[((len - at) % 25) as usize];
        }
        v
    };
    // Masked text has control bytes; plain text gains them when masked.
    let mut raw = [0; 100];
    let raw = &mut raw[..len.min(100) as usize];
    read_exact_at(source.as_ref(), 0, raw)?;
    let readable = |b: &[u8]| {
        !b.iter()
            .any(|&v| v < 32 && !matches!(v, 0 | b'\t' | b'\r' | b'\n'))
            && std::str::from_utf8(b).map_or_else(|e| e.error_len().is_none(), |_| true)
    };
    let masked: Vec<u8> = (0..).zip(raw.iter()).map(|(at, v)| v ^ mask(at)).collect();
    if readable(raw) && !readable(&masked) {
        return Ok(source);
    }
    Ok(Arc::new(Masked { source, mask }))
}

/// State of the traditional PKWARE cipher (APPNOTE 6.1).
#[derive(Clone, Copy)]
struct ZipKeys([u32; 3]);

const CRC32: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut bit = 0;
        while bit < 8 {
            v = if v & 1 != 0 { v >> 1 ^ 0xedb8_8320 } else { v >> 1 };
            bit += 1;
        }
        table[i] = v;
        i += 1;
    }
    table
};

impl ZipKeys {
    fn new(password: &[u8]) -> Self {
        let mut keys = Self([0x1234_5678, 0x2345_6789, 0x3456_7890]);
        password.iter().for_each(|&b| keys.update(b));
        keys
    }
    fn update(&mut self, plain: u8) {
        let crc = |k: u32, b: u8| k >> 8 ^ CRC32[usize::from(k as u8 ^ b)];
        let [a, b, c] = &mut self.0;
        *a = crc(*a, plain);
        *b = b
            .wrapping_add(*a & 0xff)
            .wrapping_mul(0x0808_8405)
            .wrapping_add(1);
        *c = crc(*c, (*b >> 24) as u8);
    }
    fn decrypt(&mut self, data: &mut [u8]) {
        for v in data {
            let t = self.0[2] | 2;
            *v ^= (t.wrapping_mul(t ^ 1) >> 8) as u8;
            self.update(*v);
        }
    }
}

/// An encrypted stored member. The cipher depends on all bytes before the
/// current one, so the reader keeps its state at fixed steps and at the end
/// of the last read.
struct ZipMember {
    source: Reader,
    marks: Mutex<(Vec<ZipKeys>, (u64, ZipKeys))>,
}
impl ZipMember {
    const HEADER: u64 = 12;
    const STEP: u64 = 64 << 10;
}
impl AssetReader for ZipMember {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.source.len()? - Self::HEADER)
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let len = self.len()?;
        let end = len.min(offset.saturating_add(out.len() as u64));
        if offset >= end {
            return Ok(0);
        }
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        let (steps, last) = &mut *marks;
        let step = (offset / Self::STEP).min(steps.len() as u64 - 1);
        let (mut at, mut keys) = (step * Self::STEP, steps[step as usize]);
        if (at..=offset).contains(&last.0) {
            (at, keys) = *last;
        }
        let mut block = [0; 4096];
        while at < end {
            // Stop at each step to keep the state there.
            let next = (at / Self::STEP + 1) * Self::STEP;
            let size = (end.min(next) - at).min(block.len() as u64) as usize;
            let part = &mut block[..size];
            read_exact_at(self.source.as_ref(), Self::HEADER + at, part)
                .map_err(|e| crysirror_core::Error::Io(format!("{e:#}")))?;
            keys.decrypt(part);
            let skip = offset.saturating_sub(at).min(size as u64) as usize;
            if skip < size {
                let to = (at + skip as u64 - offset) as usize;
                out[to..to + size - skip].copy_from_slice(&part[skip..]);
            }
            at += size as u64;
            if at == steps.len() as u64 * Self::STEP {
                steps.push(keys);
            }
        }
        *last = (at, keys);
        Ok((end - offset) as usize)
    }
}

/// Open a stored member of an early Light.vn bank. These releases encrypt
/// the members of the ZIP file and have no mask. `source` starts with the
/// encryption header, whose last byte is the high byte of `crc`.
pub fn lightvn_zip_member(source: Reader, crc: u32) -> Result<Reader> {
    let mut head = [0; ZipMember::HEADER as usize];
    read_exact_at(source.as_ref(), 0, &mut head)?;
    let mut keys = ZipKeys::new(LIGHTVN_KEY);
    keys.decrypt(&mut head);
    ensure!(head[11] == (crc >> 24) as u8, "unknown VNDAT password");
    let marks = Mutex::new((vec![keys], (0, keys)));
    Ok(Arc::new(ZipMember { source, marks }))
}

/// TScenario text masked with a single byte. Line ends identify the byte.
fn saisys(source: Reader, limit: u64, check: Check<'_>) -> Result<Reader> {
    let data = io::read_all_checked(source.as_ref(), limit, check)?;
    let ends = |key: u8| {
        data.windows(2)
            .filter(|p| p[0] ^ key == b'\r' && p[1] ^ key == b'\n')
            .count()
    };
    let readable = |key: u8| {
        !data.iter().any(|b| {
            let b = b ^ key;
            b < 32 && !matches!(b, b'\t' | b'\r' | b'\n')
        })
    };
    // The known build uses 0x68. Prefer it and plain text over a search.
    let key = [0, 0x68]
        .into_iter()
        .chain(1..=255)
        .find(|&key| ends(key) > 0 && readable(key))
        .context("unknown SCN encoding")?;
    if key == 0 {
        return Ok(source);
    }
    Ok(Arc::new(Masked {
        source,
        mask: move |_| key,
    }))
}

/// ISF records are rotated, inverted or masked depending on the header. The
/// later profile puts a `YUKI` marker before that header.
fn ikura(source: Reader, limit: u64, check: Check<'_>) -> Result<Reader> {
    let mut data = io::read_all_checked(source.as_ref(), limit, check)?;
    ensure!(
        !data.ends_with(b"SECRETFILTER100a"),
        "ISF member uses a title-specific SECRETFILTER table"
    );
    let start = if data.starts_with(b"YUKI") { 4 } else { 0 };
    let Some(&[a, b, key, _]) = data.get(start + 4..start + 8) else {
        return Ok(source);
    };
    let convert: Box<dyn Fn(u8) -> u8> = match [a, b] {
        [0x95, 0x97] => Box::new(|v| v.rotate_right(2)),
        [0x97, 0xd1] => Box::new(|v| !v),
        [0x89, 0xce] if key != 0 => Box::new(move |v| v ^ key),
        _ => return Ok(source),
    };
    for v in &mut data[start + 8..] {
        *v = convert(*v);
    }
    Ok(io::memory(data))
}

/// Usual extension of an unwrapped media file, for containers without names.
pub fn media_extension(head: &[u8]) -> Option<&'static str> {
    Some(match head {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "webp",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'A',
            b'V',
            b'E',
            ..,
        ] => "wav",
        [b'O', b'T', b'T', b'O', ..] => "otf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(engine: &str, path: &str, data: &[u8]) -> Result<Vec<u8>> {
        let source = io::memory(data.to_vec());
        let reader = open(engine, path, source, 1 << 20, &|| Ok(()))?;
        // Read in small pieces so masks must follow the file position.
        let mut out = vec![0; reader.len()? as usize];
        for (i, part) in out.chunks_mut(7).enumerate() {
            read_exact_at(reader.as_ref(), i as u64 * 7, part)?;
        }
        Ok(out)
    }
    #[test]
    fn bruns_wrappers() -> Result<()> {
        let plain = b"(a3:define-set (0 0) (a3:return))";
        let wrap = |magic: &[u8], body: &[u8]| {
            let key = (plain.len() as u32 ^ 0xdead_beef).to_le_bytes();
            let mut b = magic.to_vec();
            b.extend((plain.len() as u32).to_le_bytes());
            b.extend(body.iter().enumerate().map(|(i, v)| v ^ key[i % 4]));
            b
        };
        let mut z = flate2::read::ZlibEncoder::new(plain.as_slice(), Default::default());
        let mut packed = Vec::new();
        z.read_to_end(&mut packed)?;
        assert_eq!(run("bruns", "a.png", &wrap(b"EENC", plain))?, plain);
        assert_eq!(run("bruns", "a.bso", &wrap(b"EENZ", &packed))?, plain);
        assert_eq!(run("bruns", "a.bso", plain)?, plain);
        assert!(run("bruns", "a.png", &wrap(b"EENC", &plain[1..])).is_err());
        let mut ogg = b"OggS".repeat(1024);
        let expected = ogg.clone();
        ogg[..0x800].iter_mut().for_each(|v| *v = !*v);
        assert_eq!(run("bruns", "a.um3", &ogg)?, expected);
        Ok(())
    }
    #[test]
    fn lightvn_masks_both_ends() -> Result<()> {
        // Head and tail streams meet in the short file.
        let head = b"d6c5fKI3GgBWpZF3Tz6ia3kF0";
        for size in [1usize, 48, 83, 100, 150, 199, 1000] {
            let plain: Vec<u8> = (0..size).map(|i| b'a' + (i % 26) as u8).collect();
            let mut b = plain.clone();
            for i in 0..size.min(100) {
                b[i] ^= head[i % 25];
            }
            for i in 1..size.min(100) {
                b[size - i] ^= head[i % 25];
            }
            assert_eq!(run("lightvn", "a.txt", &b)?, plain, "{size}");
        }
        assert_eq!(run("lightvn", "a.ogg", b"OggS plain")?, b"OggS plain");
        let film = b"\0\0\0\x28ftypM4V \0\0\0\0";
        assert_eq!(run("lightvn", "a.mp4", film)?, film);
        let script = "\r\nscript system/start.txt\r\n// 開始\r\n".repeat(4);
        for text in [&script, "\u{feff}ground bg 0 0 1\r\n"] {
            assert_eq!(run("lightvn", "a.txt", text.as_bytes())?, text.as_bytes());
        }
        Ok(())
    }
    #[test]
    fn lightvn_zip_members_allow_random_access() -> Result<()> {
        // Written by 7-Zip: -mem=ZipCrypto -mx0.
        let member = [
            0xe0, 0x7c, 0xb6, 0x4f, 0x5c, 0xa6, 0x48, 0x46, 0x8a, 0xa3, 0x6e, 0x3d, 0x1d, 0x14,
            0x89, 0x46, 0x31, 0x1b, 0x82, 0x53, 0x63, 0xcc, 0xa3, 0x82, 0x84, 0x7f, 0x57, 0x06,
            0x2c, 0xcd, 0x41, 0x99, 0x85, 0x14, 0x19, 0xd9, 0x54, 0x50,
        ];
        let file = lightvn_zip_member(io::memory(member.to_vec()), 0xfe0f_205c)?;
        let data = io::read_all_checked(file.as_ref(), 64, &|| Ok(()))?;
        assert_eq!(data, b"bookmark start\nscript_end\n");
        assert!(lightvn_zip_member(io::memory(member.to_vec()), 0).is_err());

        let plain: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(i) >> 7) as u8).collect();
        let mut keys = ZipKeys::new(LIGHTVN_KEY);
        let mut data = [&[0; 12], plain.as_slice()].concat();
        for v in &mut data {
            let mut byte = [*v];
            // The key stream is the same in both directions.
            let before = keys;
            keys.decrypt(&mut byte);
            keys = before;
            keys.update(*v);
            *v = byte[0];
        }
        let file = lightvn_zip_member(io::memory(data), 0)?;
        for (at, size) in [
            (150_000, 10),
            (65_530, 20),
            (65_550, 5000),
            (0, 200_000),
            (199_990, 50),
            (131_072, 1),
            (200_000, 4),
        ] {
            let mut out = vec![0; size];
            let n = file.read_at(at as u64, &mut out)?;
            assert_eq!(out[..n], plain[at..(at + size).min(plain.len())]);
        }
        Ok(())
    }
    #[test]
    fn lightvn_name_table_is_masked_throughout() -> Result<()> {
        let mask = |plain: &[u8]| -> Vec<u8> {
            let n = plain.len();
            (0..n)
                .map(|i| {
                    let back = if i > 0 { LIGHTVN_KEY[(n - i) % 25] } else { 0 };
                    plain[i] ^ LIGHTVN_KEY[i % 25] ^ back
                })
                .collect()
        };
        let mut names: BTreeMap<String, String> = (1..40)
            .map(|i| (format!("bgm/{i:02}_夜.ogg"), format!("Data/_/{i}.mcdat")))
            .collect();
        let plain = serde_json::to_vec_pretty(&names)?;
        let raw = mask(&plain);
        assert_eq!(mcdat_index(io::memory(raw.clone()), &|| Ok(()))?, names);
        assert_eq!(run("lightvn", "Data/_/0.mcdat", &raw)?, plain);

        names.insert("../outside".into(), "Data/_/40.mcdat".into());
        let bad = mask(&serde_json::to_vec(&names)?);
        assert!(mcdat_index(io::memory(bad), &|| Ok(())).is_err());
        assert!(mcdat_index(io::memory(b"OggS plain".to_vec()), &|| Ok(())).is_err());
        // A numbered file that is not a table keeps the ordinary mask.
        assert_eq!(
            run("lightvn", "Data/_/0.mcdat", b"OggS plain")?,
            b"OggS plain"
        );
        Ok(())
    }
    #[test]
    fn saisys_and_ikura_scripts() -> Result<()> {
        let plain = b"##START\r\n!!cls\r\n";
        for key in [0u8, 0x68, 0x91] {
            let b: Vec<u8> = plain.iter().map(|v| v ^ key).collect();
            assert_eq!(run("saisys", "main.scn", &b)?, plain);
        }
        let body = [1u8, 2, 3, 0x80];
        let member = |prefix: &[u8], mark: [u8; 4], f: &dyn Fn(u8) -> u8| {
            [prefix, &[8, 0, 0, 0], &mark, &body.map(f)].concat()
        };
        for prefix in [b"".as_slice(), b"YUKI"] {
            for b in [
                member(prefix, [0x95, 0x97, 0, 0], &|v| v.rotate_left(2)),
                member(prefix, [0x97, 0xd1, 0, 0], &|v| !v),
                member(prefix, [0x89, 0xce, 0x5a, 0], &|v| v ^ 0x5a),
            ] {
                assert_eq!(run("ikura", "a.isf", &b)?[prefix.len() + 8..], body);
            }
        }
        assert!(run("ikura", "a.isf", b"........SECRETFILTER100a").is_err());
        Ok(())
    }
}
