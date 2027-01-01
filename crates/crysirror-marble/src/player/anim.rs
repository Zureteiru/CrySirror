// SPDX-License-Identifier: MPL-2.0
//! Marble 00407648 / 00408490 and 0040778c / 004085d4.
//! The five parallel arrays describe independently addressable JPEGs.
//! Expose subranges to the shared decoders instead of copying the movie.
use super::*;
use crysirror_core::{service::AssetReader, vfs::VfsProvider};
use crysirror_resource::io::{read_all, read_exact_at, subrange};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
struct Frame {
    range: (u32, u32),
    source: usize,
    previous: Option<usize>,
    origin: [i32; 2],
}
struct Clip {
    source: Arc<dyn AssetReader>,
    frames: Vec<Frame>,
    audio: Option<(u32, u32)>,
    size: [i32; 2],
    ms: u64,
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}
impl Clip {
    fn read_index(source: Arc<dyn AssetReader>) -> Result<Self> {
        let mut head = [0; 24];
        read_exact_at(source.as_ref(), 0, &mut head)?;
        let count = word(&head, 0) as usize;
        let ms = word(&head, 4);
        let size = [word(&head, 8) as i32, word(&head, 12) as i32];
        ensure!(
            (1..=65536).contains(&count) && ms > 0 && size.iter().all(|n| (1..=4096).contains(n)),
            "invalid Marble animation header"
        );
        let mut table = vec![0; count * 14];
        read_exact_at(source.as_ref(), 24, &mut table)?;
        let len = source.len()?;
        let inside = |start: u32, length: u32| {
            start as usize >= 24 + table.len()
                && length > 0
                && u64::from(start) + u64::from(length) <= len
        };
        let mut frames: Vec<Frame> = Vec::with_capacity(count);
        let mut deltas = 0;
        for i in 0..count {
            let kind = u16::from_le_bytes([table[i * 2], table[i * 2 + 1]]);
            match kind {
                0 | 1 => {
                    let pos = word(&table, count * 6 + i * 4);
                    let bytes = word(&table, count * 10 + i * 4);
                    ensure!(
                        inside(pos, bytes) && bytes <= 16 << 20,
                        "Marble animation frame {i} out of range"
                    );
                    let mut frame = Frame {
                        range: (pos, bytes),
                        source: i,
                        previous: None,
                        origin: [0, 0],
                    };
                    if kind == 1 {
                        // Signed X/Y in separate arrays. A delta overlays its
                        // predecessor, even after the presenter missed a tick.
                        deltas += 1;
                        ensure!(deltas <= 32, "Marble delta layer limit");
                        frame.previous = Some(
                            frames
                                .last()
                                .context("Marble animation begins with delta")?
                                .source,
                        );
                        for (axis, d) in frame.origin.iter_mut().enumerate() {
                            let off = 2 * ((axis + 1) * count + i);
                            *d = i16::from_le_bytes([table[off], table[off + 1]]).into();
                        }
                    } else {
                        deltas = 0;
                    }
                    frames.push(frame);
                }
                2 => frames.push(
                    *frames
                        .last()
                        .context("Marble animation begins with repeat")?,
                ),
                _ => bail!("unsupported Marble animation frame type {kind} at {i}"),
            }
        }
        let audio = match (word(&head, 20), word(&head, 16)) {
            (_, 0) => None,
            (pos, bytes) => {
                ensure!(
                    inside(pos, bytes) && bytes <= 128 << 20,
                    "Marble animation audio out of range"
                );
                Some((pos, bytes))
            }
        };
        Ok(Self {
            source,
            frames,
            audio,
            size,
            ms: ms.into(),
        })
    }
    fn range(&self, name: &str) -> Option<(u32, u32)> {
        if name == "audio.wady" {
            return self.audio;
        }
        let index = name.strip_suffix(".jpg")?.parse::<usize>().ok()?;
        self.frames.get(index).map(|v| v.range)
    }
}
impl VfsProvider for Clip {
    fn kind(&self) -> &'static str {
        "marble-anim"
    }
    fn exists(&self, name: &str) -> bool {
        self.range(name).is_some()
    }
    fn open(&self, name: &str) -> crysirror_core::Result<Arc<dyn AssetReader>> {
        let (pos, len) = self.range(name).ok_or(Error::NotFound)?;
        subrange(self.source.clone(), pos.into(), len.into()).map_err(|e| Error::Io(e.to_string()))
    }
    fn read(&self, name: &str) -> crysirror_core::Result<Vec<u8>> {
        read_all(self.open(name)?.as_ref(), 128 << 20).map_err(|e| Error::Io(e.to_string()))
    }
    fn list(&self) -> crysirror_core::Result<Vec<String>> {
        let mut names = (0..self.frames.len())
            .map(|i| format!("{i}.jpg"))
            .collect::<Vec<_>>();
        if self.audio.is_some() {
            names.push("audio.wady".to_owned());
        }
        Ok(names)
    }
}
struct Play {
    name: String,
    origin: [i32; 2],
    scale: i32,
    skip: bool,
    started: Option<u64>,
    audio: bool,
    frame: Option<usize>,
    layers: Vec<(usize, [i32; 2])>,
    patches: Option<Task<Vec<(usize, [i32; 2])>>>,
}
#[derive(Default)]
pub(super) struct Anim {
    mounts: BTreeMap<String, Arc<Clip>>,
    pending: Option<Task<Clip>>,
    play: Option<Play>,
}
impl Anim {
    pub fn active(&self) -> bool {
        self.play.is_some()
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some() || self.play.as_ref().is_some_and(|v| v.patches.is_some())
    }
    pub fn draw(&self, put: &mut impl FnMut(u32, [i32; 4], Option<serde_json::Value>)) {
        if let Some(p) = &self.play {
            for (i, &(index, [w, h])) in p.layers.iter().enumerate() {
                let [x, y] = self.mounts[&p.name].frames[index].origin;
                let asset = format!("marble-anim/{}/{index}.jpg", p.name);
                put(
                    500 + i as u32,
                    [
                        p.origin[0].saturating_add(x * p.scale),
                        p.origin[1].saturating_add(y * p.scale),
                        w * p.scale,
                        h * p.scale,
                    ],
                    Some(json!({"kind":"image","asset":asset})),
                );
            }
        }
    }
}
impl Player {
    pub(super) fn anim(&mut self, h: &mut dyn HostServices, arg: &str) -> Result<()> {
        let (scale, raw) = arg.strip_prefix("q ").map_or((1, arg), |rest| (2, rest));
        let mut args = raw.split(',').map(str::trim);
        let name = component(args.next().unwrap_or(""))?.to_owned();
        let mut origin = [0; 2];
        for n in &mut origin {
            *n = args
                .next()
                .filter(|v| !v.is_empty())
                .unwrap_or("0")
                .parse()?;
        }
        let skip = match args.next() {
            None | Some("") => false,
            Some(v) => self.state.vars.eval(v)? != 0,
        };
        ensure!(args.next().is_none(), "extra Marble animation operands");
        if !self.anim.mounts.contains_key(&name) {
            ensure!(
                self.anim.mounts.len() < 32,
                "too many Marble animation sources"
            );
            let fs = h.storage(self.id)?;
            let path = VfsPath::new(Mount::Asset, &format!("anim/{name}"))?;
            self.anim.pending = Some(self.pool.spawn(move |cancel| {
                cancel.check()?;
                Clip::read_index(fs.open_asset(&path)?)
            })?);
        }
        self.anim.play = Some(Play {
            name,
            origin,
            scale,
            skip,
            started: None,
            audio: false,
            frame: None,
            layers: Vec::new(),
            patches: None,
        });
        self.state.vars.system[36] = 0;
        Ok(())
    }
    pub(super) fn anim_tick(&mut self, h: &mut dyn HostServices, edges: u64) -> Result<VmYield> {
        let p = self.anim.play.as_mut().unwrap();
        if let Some(task) = &mut self.anim.pending {
            if let Some(clip) = task.poll_owner()? {
                let total = self
                    .anim
                    .mounts
                    .values()
                    .map(|c| c.frames.len())
                    .sum::<usize>()
                    + clip.frames.len();
                ensure!(total <= 262144, "Marble animation index budget");
                let clip = Arc::new(clip);
                h.mount_asset_provider(self.id, &format!("marble-anim/{}", p.name), clip.clone())?;
                self.anim.mounts.insert(p.name.clone(), clip);
                self.anim.pending = None;
            }
            // Renderer storage is refreshed at the next VM step.
            return Ok(VmYield::BudgetExhausted);
        }
        let clip = &self.anim.mounts[&p.name];
        if clip.audio.is_some() && !p.audio {
            let path = VfsPath::new(Mount::Asset, &format!("marble-anim/{}/audio.wady", p.name))?;
            p.audio = true;
            self.queue_sound(
                h,
                3,
                path,
                AudioParameters {
                    bus: PcmBus::Music,
                    ..Default::default()
                },
            )?;
            return Ok(VmYield::BudgetExhausted);
        }
        if self.audio.is_pending(3) {
            return Ok(VmYield::BudgetExhausted);
        }
        let now = h.now_ms();
        let start = *p.started.get_or_insert(now);
        let index = now.saturating_sub(start) / clip.ms;
        let skip = p.skip && edges & (buttons::ENTER | buttons::SPACE | buttons::MOUSE_LEFT) != 0;
        if skip || index >= clip.frames.len() as u64 {
            if p.audio {
                self.audio.stop(h, 3, 0.)?;
            }
            self.state.vars.system[36] = i32::from(skip);
            self.anim.play = None;
            self.dirty = true;
            return Ok(VmYield::BudgetExhausted);
        }
        let source = clip.frames[index as usize].source;
        if let Some(job) = &mut p.patches {
            let Some(layers) = job.poll_owner()? else {
                return Ok(VmYield::BudgetExhausted);
            };
            p.patches = None;
            p.frame = layers.last().map(|layer| layer.0);
            p.layers = layers;
            self.dirty = true;
            if p.frame != Some(source) {
                return Ok(VmYield::BudgetExhausted);
            }
        }
        if p.frame != Some(source) {
            if clip.frames[source].previous.is_some() {
                let metadata = h.image_metadata(self.id)?;
                let clip = clip.clone();
                let name = p.name.clone();
                p.patches = Some(self.pool.spawn(move |cancel| {
                    let mut layers = Vec::new();
                    let mut i = source;
                    while let Some(prev) = clip.frames[i].previous {
                        cancel.check()?;
                        let size = metadata.size(&format!("marble-anim/{name}/{i}.jpg"))?;
                        ensure!(
                            size.iter().all(|v| (1..=4096).contains(v)),
                            "Marble animation patch dimensions"
                        );
                        layers.push((i, size.map(|v| v as i32)));
                        i = prev;
                    }
                    layers.push((i, clip.size));
                    layers.reverse();
                    Ok(layers)
                })?);
                return Ok(VmYield::BudgetExhausted);
            }
            p.frame = Some(source);
            p.layers.clear();
            p.layers.push((source, clip.size));
            self.dirty = true;
        }
        Ok(VmYield::WaitUntil(
            start.saturating_add((index + 1) * clip.ms),
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn input(data: Vec<u8>) -> Arc<dyn AssetReader> {
        Arc::new(crysirror_core::service::MemoryAssetReader(data.into()))
    }
    #[test]
    fn deltas_keep_signed_offsets_across_repeat() {
        let mut bytes = [3u32, 33, 400, 300, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        bytes.extend(
            [0i16, 1, 2, 0, -2, 0, 0, 4, 0]
                .into_iter()
                .flat_map(i16::to_le_bytes),
        );
        bytes.extend(
            [66u32, 69, 0, 3, 2, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        bytes.extend(b"abcde");
        let clip = Clip::read_index(input(bytes.clone())).unwrap();
        assert_eq!(clip.frames[2].source, 1);
        assert_eq!(clip.frames[2].origin, [-2, 4]);
        assert_eq!(clip.frames[2].previous, Some(0));
        bytes[24] = 1;
        assert!(Clip::read_index(input(bytes)).is_err());
    }
    #[test]
    fn parallel_frame_table_and_audio_bounds() {
        let mut bytes = [2u32, 33, 400, 300, 4, 55]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        bytes.extend([0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend([52u32, 0, 3, 0].into_iter().flat_map(u32::to_le_bytes));
        bytes.extend(b"abcWADY");
        let clip = Clip::read_index(input(bytes.clone())).unwrap();
        assert_eq!(clip.read("1.jpg").unwrap(), b"abc");
        assert_eq!(clip.read("audio.wady").unwrap(), b"WADY");
        assert!(!clip.exists("2.jpg"));
        bytes.pop();
        assert!(Clip::read_index(input(bytes.clone())).is_err());
        bytes.push(0);
        bytes[36] = 51;
        assert!(Clip::read_index(input(bytes)).is_err());
    }
}
