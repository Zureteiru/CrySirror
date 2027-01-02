// SPDX-License-Identifier: MPL-2.0
//! Explicit mounts for Electron ASAR and NW.js ZIP (including an executable prefix).
use crate::common::{Cursor, bytes, length, limits, range};
use anyhow::{Context, Result, ensure};
use crysirror_core::service::AssetReader;
use crysirror_resource::{
    Archive, ArchiveEntry, ArchiveFormat, AssetIo, DecodeContext, Probe, subrange,
};
use serde_json::Value;
use std::{
    io::Read,
    sync::{Arc, Mutex},
};

/// An executable is only a candidate when it ends in a ZIP directory.
pub fn has_zip_end(source: &dyn AssetReader) -> Result<bool> {
    Ok(directory(source)?.is_some())
}

fn directory(source: &dyn AssetReader) -> Result<Option<(u64, u64)>> {
    let len = length(source)?;
    let size = len.min(65535 + 22);
    let tail = bytes(source, len - size, size, size)?;
    for (i, h) in tail.windows(22).enumerate().rev() {
        if h.starts_with(b"PK\x05\x06")
            && i + 22 + usize::from(u16::from_le_bytes([h[20], h[21]])) == tail.len()
        {
            let mut c = Cursor::new(&h[8..]);
            let count = c.le16()?;
            ensure!(
                h[4..8] == [0; 4] && c.le16()? == count,
                "multi-disk ZIP unsupported"
            );
            let bytes = u64::from(c.le32()?);
            let offset = u64::from(c.le32()?);
            ensure!(
                offset + bytes <= len - size + i as u64,
                "invalid ZIP directory range"
            );
            return Ok(Some((count.into(), bytes)));
        }
    }
    Ok(None)
}

pub struct Package;
enum Storage {
    Stored(u64),
    Deflate(u64),
    Outside,
}
struct Index {
    source: Arc<dyn AssetReader>,
    entries: Vec<ArchiveEntry>,
    storage: Vec<Storage>,
    ranges: Vec<(u64, u64)>,
}

impl Archive for Index {
    fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }
    fn open(&self, id: u32, cx: &DecodeContext) -> Result<Arc<dyn AssetReader>> {
        let e = self
            .entries
            .get(id as usize)
            .context("unknown package entry")?;
        match self.storage[id as usize] {
            Storage::Stored(at) => subrange(self.source.clone(), at, e.size),
            Storage::Outside => {
                let name = cx.source_name.as_deref().context("missing ASAR source")?;
                let file = cx
                    .resolver
                    .as_ref()
                    .context("missing ASAR resolver")?
                    .open(&format!("{name}.unpacked/{}", e.path))?;
                ensure!(
                    length(file.as_ref())? == e.size,
                    "ASAR sidecar size mismatch: {}",
                    e.path
                );
                Ok(file)
            }
            Storage::Deflate(at) => {
                let data = subrange(self.source.clone(), at, e.stored_size)?;
                if e.size > cx.limits.max_entry_size {
                    return Ok(Arc::new(Inflate::new(data, e.size)?));
                }
                let mut out = Vec::new();
                flate2::read::DeflateDecoder::new(AssetIo::new(data)?)
                    .take(e.size.saturating_add(1))
                    .read_to_end(&mut out)?;
                ensure!(out.len() as u64 == e.size, "ZIP size mismatch: {}", e.path);
                cx.memory(out)
            }
        }
    }
}

type Inflater = flate2::read::DeflateDecoder<AssetIo>;
/// A compressed member that is too large to hold, such as a film. It is
/// decoded while it is read; a step back starts again at its beginning.
struct Inflate {
    data: Arc<dyn AssetReader>,
    size: u64,
    at: Mutex<(u64, Inflater)>,
}
impl Inflate {
    fn new(data: Arc<dyn AssetReader>, size: u64) -> Result<Self> {
        let at = Mutex::new((0, Self::start(&data)?));
        Ok(Self { data, size, at })
    }
    fn start(data: &Arc<dyn AssetReader>) -> Result<Inflater> {
        Ok(Inflater::new(AssetIo::new(data.clone())?))
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> Result<usize> {
        let size = self.size.saturating_sub(offset).min(out.len() as u64) as usize;
        if size == 0 {
            return Ok(0);
        }
        let mut state = self.at.lock().unwrap_or_else(|e| e.into_inner());
        let (at, inflater) = &mut *state;
        if *at > offset {
            (*at, *inflater) = (0, Self::start(&self.data)?);
        }
        let skip = offset - *at;
        // A failed read leaves the position unknown: the next one starts again.
        *at = u64::MAX;
        let skipped = std::io::copy(&mut inflater.take(skip), &mut std::io::sink())?;
        ensure!(skipped == skip, "ZIP member ends early");
        inflater.read_exact(&mut out[..size])?;
        *at = offset + size as u64;
        Ok(size)
    }
}
impl AssetReader for Inflate {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.size)
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        self.read(offset, out)
            .map_err(|e| crysirror_core::Error::Io(format!("{e:#}")))
    }
}

fn component(name: &str) -> Result<()> {
    ensure!(
        !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':', '\0']),
        "unsafe package path component {name:?}"
    );
    Ok(())
}
fn number(v: &Value) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .context("invalid ASAR offset or size")
}
impl Index {
    fn add(&mut self, path: String, size: u64, stored_size: u64, storage: Storage) {
        self.entries.push(ArchiveEntry {
            id: self.entries.len() as u32,
            path,
            size,
            stored_size,
            metadata: Value::Null,
        });
        self.storage.push(storage);
    }
    fn tree(
        &mut self,
        node: &Value,
        prefix: &str,
        base: u64,
        end: u64,
        cx: &DecodeContext,
    ) -> Result<()> {
        for (key, item) in node["files"]
            .as_object()
            .context("invalid ASAR directory")?
        {
            component(key)?;
            let path = format!("{prefix}{key}");
            if item.get("files").is_some() {
                self.tree(item, &format!("{path}/"), base, end, cx)?;
                continue;
            }
            limits(cx, self.entries.len() + 1)?;
            let size = number(&item["size"])?;
            let storage = if item["unpacked"] == true {
                Storage::Outside
            } else {
                let at = base
                    .checked_add(number(&item["offset"])?)
                    .context("ASAR offset overflow")?;
                range(end, at, size)?;
                if size > 0 {
                    self.ranges.push((at, at + size));
                }
                Storage::Stored(at)
            };
            self.add(path, size, size, storage);
        }
        Ok(())
    }
    fn asar(&mut self, cx: &DecodeContext) -> Result<()> {
        let source = self.source.as_ref();
        let header = bytes(source, 0, 16, 16)?;
        let mut h = Cursor::new(&header);
        ensure!(h.le32()? == 4, "invalid ASAR header");
        let block = u64::from(h.le32()?);
        let payload = u64::from(h.le32()?);
        let size = u64::from(h.le32()?);
        ensure!(
            block == payload + 4 && payload == 4 + size.next_multiple_of(4),
            "invalid ASAR header lengths"
        );
        let end = length(source)?;
        range(end, 8, block)?;
        let json = bytes(source, 16, size, cx.limits.max_index_size)?;
        self.tree(&serde_json::from_slice(&json)?, "", 8 + block, end, cx)
    }
    fn nw(&mut self, cx: &DecodeContext) -> Result<()> {
        let (count, size) = directory(self.source.as_ref())?.context("missing ZIP directory")?;
        ensure!(
            size <= cx.limits.max_index_size && count * 46 <= size,
            "invalid ZIP directory size"
        );
        let mut zip = zip::ZipArchive::new(AssetIo::new(self.source.clone())?)?;
        limits(cx, zip.len())?;
        ensure!(
            zip.len() as u64 == count && !zip.has_duplicate_names(),
            "duplicate ZIP paths"
        );
        let end = zip.central_directory_start();
        for i in 0..zip.len() {
            cx.check_cancelled()?;
            let e = zip.by_index_raw(i)?;
            let path = e.name()?.replace('\\', "/");
            for part in path.strip_suffix('/').unwrap_or(&path).split('/') {
                component(part)?;
            }
            let at = e.data_start().context("missing ZIP data offset")?;
            range(end, at, e.compressed_size())?;
            let start = e.header_start();
            ensure!(start < at, "invalid ZIP local header");
            self.ranges.push((start, at + e.compressed_size()));
            if e.is_dir() {
                continue;
            }
            ensure!(!e.encrypted(), "encrypted NW.js member");
            let storage = match e.compression() {
                zip::CompressionMethod::Stored if e.size() == e.compressed_size() => {
                    Storage::Stored(at)
                }
                zip::CompressionMethod::DEFLATE => Storage::Deflate(at),
                _ => anyhow::bail!("invalid or unsupported ZIP storage for {path}"),
            };
            self.add(path, e.size(), e.compressed_size(), storage);
        }
        Ok(())
    }
}

impl ArchiveFormat for Package {
    fn id(&self) -> &'static str {
        "tyrano/package"
    }
    // These generic containers alone do not identify a game.
    fn probe(&self, _: &dyn AssetReader) -> Result<Probe> {
        Ok(Probe::NO)
    }
    fn open(&self, source: Arc<dyn AssetReader>, cx: &DecodeContext) -> Result<Box<dyn Archive>> {
        let mut index = Index {
            source,
            entries: vec![],
            storage: vec![],
            ranges: vec![],
        };
        if cx
            .source_name
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().ends_with(".asar"))
        {
            index.asar(cx)?;
        } else {
            index.nw(cx)?;
        }
        index.ranges.sort_unstable();
        ensure!(
            index.ranges.windows(2).all(|w| w[0].1 <= w[1].0),
            "overlapping package members"
        );
        index.ranges = Vec::new();
        Ok(Box::new(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::state::ClientId;
    use crysirror_resource::{io::memory, read_all};
    use serde_json::json;

    fn asar(files: Value) -> Arc<dyn AssetReader> {
        let json = json!({"files":files}).to_string();
        let n = json.len() as u32;
        let padded = n.next_multiple_of(4);
        let mut data: Vec<_> = [4, padded + 8, padded + 4, n]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        data.extend(json.bytes());
        data.resize(16 + padded as usize, 0);
        data.extend(b"abc");
        memory(data)
    }

    #[test]
    fn nested_and_external_asar_members() -> Result<()> {
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some("resources/app.asar".into());
        cx.resolver = Some(Arc::new(|path: &str| {
            assert_eq!(path, "resources/app.asar.unpacked/data/b");
            Ok(memory(b"xyz".to_vec()))
        }));
        let a = Package.open(
            asar(json!({"data":{"files":{
                "a":{"offset":"1","size":"2","integrity":{}},
                "b":{"size":3,"unpacked":true}
            }}})),
            &cx,
        )?;
        for e in a.entries() {
            let data = read_all(a.open(e.id, &cx)?.as_ref(), 4)?;
            assert_eq!(
                data,
                match e.path.as_str() {
                    "data/a" => b"bc".as_slice(),
                    "data/b" => b"xyz",
                    _ => panic!(),
                }
            );
        }
        assert_eq!(a.entries().len(), 2);
        Ok(())
    }

    #[test]
    fn rejects_invalid_asar_ranges_and_names() {
        let mut cx = DecodeContext::new(ClientId(1));
        cx.source_name = Some("app.asar".into());
        for files in [
            json!({"a":{"offset":"18446744073709551615","size":1}}),
            json!({"a":{"offset":1,"size":3}}),
            json!({"a":{"offset":0,"size":2},"b":{"offset":1,"size":1}}),
            json!({"..":{"unpacked":true,"size":1}}),
            json!({"/a":{"offset":0,"size":1}}),
        ] {
            assert!(Package.open(asar(files), &cx).is_err());
        }
    }

    fn appended(name: &str, method: u16) -> Vec<u8> {
        let mut data = b"MZstub".to_vec();
        let n = name.len() as u16;
        let payload: &[u8] = if method == 8 {
            b"\x4b\x4c\x4a\x06\x00"
        } else {
            b"abc"
        };
        let mut fields = vec![];
        for v in [20u16, 0, method, 0, 0] {
            fields.extend(v.to_le_bytes());
        }
        for v in [0x352441c2u32, payload.len() as u32, 3] {
            fields.extend(v.to_le_bytes());
        }
        fields.extend(n.to_le_bytes());
        fields.extend([0, 0]);
        data.extend(b"PK\x03\x04");
        data.extend(&fields);
        data.extend(name.bytes());
        data.extend(payload);
        let start = data.len();
        data.extend(b"PK\x01\x02\x14\0");
        data.extend(fields);
        data.extend([0; 14]);
        data.extend(name.bytes());
        let len = data.len() - start;
        data.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        data.extend((len as u32).to_le_bytes());
        data.extend(((start - 6) as u32).to_le_bytes());
        data.extend([0, 0]);
        data
    }

    #[test]
    fn zip_offsets_are_relative_to_executable_stub() -> Result<()> {
        let cx = DecodeContext::new(ClientId(1));
        let path = "www/Data/my%20file";
        let bytes = appended(path, 0);
        for data in [bytes[6..].to_vec(), bytes, appended(path, 8)] {
            let a = Package.open(memory(data), &cx)?;
            assert_eq!(a.entries()[0].path, path);
            let mut buf = [0; 2];
            assert_eq!(a.open(0, &cx)?.read_at(1, &mut buf)?, 2);
            assert_eq!(&buf, b"bc");
        }
        // A member above the limit is decoded while it is read.
        let mut cx = DecodeContext::new(ClientId(1));
        cx.limits.max_entry_size = 2;
        let file = Package.open(memory(appended(path, 8)), &cx)?.open(0, &cx)?;
        assert_eq!(file.len()?, 3);
        for (at, want) in [(1, b"bc".as_slice()), (0, b"abc"), (2, b"c"), (3, b"")] {
            let mut buf = [0; 4];
            let n = file.read_at(at, &mut buf)?;
            assert_eq!(&buf[..n], want);
        }
        for path in ["../file", "/file", "C:\\file"] {
            assert!(Package.open(memory(appended(path, 0)), &cx).is_err());
        }
        Ok(())
    }
}
