// SPDX-License-Identifier: MPL-2.0
//! 0042A420 loads palette **indices** into the interaction map. Displaying
//! the palette and reading its RGB values back would merge equal colours.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};
use crysirror_core::region_map::{LabelPlane, RegionMap, alpha_to_labels};
#[derive(Serialize, Deserialize)]
enum Overlay {
    Palette(String),
    Mask {
        size: [u32; 2],
        ops: Vec<u8>,
        end: [i32; 2],
        label: u8,
        keep: bool,
    },
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Regions {
    sources: Vec<(Overlay, [i32; 2])>,
    #[serde(skip)]
    shot: Option<ImageJob>,
    #[serde(skip)]
    map: Option<RegionMap>,
    #[serde(skip)]
    done: usize,
    #[serde(skip)]
    loading: Option<Task<LabelPlane>>,
}

impl Regions {
    pub fn push(&mut self, name: String, at: [i32; 2]) -> Result<()> {
        ensure!(self.sources.len() < 32, "too many active region overlays");
        self.sources.push((Overlay::Palette(name), at));
        Ok(())
    }
    pub fn mask(
        &mut self,
        drawing: &drawing::Drawing,
        vm: &mut Machine,
        a: &mut Args<'_>,
    ) -> Result<()> {
        ensure!(self.sources.len() < 32, "too many active region overlays");
        let page = vm.value(a)? % 128;
        let [x, y, w, h] = drawing::rect(vm, a)?;
        let at = [vm.value(a)?, vm.value(a)?];
        let label = vm.value(a)? as u8;
        let keep = vm.value(a)? != 0;
        let (size, ops) = drawing.capture(page)?;
        // 0042A658 subtracts the destination y origin only. The source
        // column uses the screen x coordinate without translation.
        ensure!(at[0] >= 0 && at[1] >= 0, "negative ISF region origin");
        let end = [
            x.saturating_add(w).min(640).min(size[0] as i32),
            y.saturating_add(h)
                .min(480)
                .min(at[1].saturating_add(size[1] as i32)),
        ];
        if at[0] < end[0] && at[1] < end[1] {
            self.sources.push((
                Overlay::Mask {
                    size,
                    ops,
                    end,
                    label,
                    keep,
                },
                at,
            ));
        }
        Ok(())
    }
    pub fn pending(&self) -> bool {
        self.done < self.sources.len()
    }
    pub fn prepare(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        pool: &TaskPool,
    ) -> Result<bool> {
        ensure!(self.sources.len() <= 32, "invalid region overlays");
        let Some((source, at)) = self.sources.get(self.done) else {
            return Ok(true);
        };
        if let Some(task) = self.loading.as_mut() {
            if let Some(plane) = task.poll_owner()? {
                let map = match &mut self.map {
                    Some(m) => m,
                    None => self.map.insert(RegionMap::new(id.0, [640, 480])?),
                };
                map.paint_plane(id.0, at.map(i64::from), Arc::new(plane))?;
                self.done += 1;
                self.loading = None;
            }
        } else if let Overlay::Mask {
            size,
            ops,
            end,
            label,
            keep,
        } = source
        {
            let Some(job) = self.shot.as_mut() else {
                self.shot = Some(h.begin_detached_layers_image(id, *size, [i32::MAX; 2], ops)?);
                return Ok(false);
            };
            let image = match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(err) => bail!("ISF region image: {err}"),
                ImageProcessState::Ready(image) => image,
            };
            ensure!(
                image.client() == id && image.size() == *size,
                "invalid ISF region capture owner or size"
            );
            self.shot = None;
            let (size, x, y, label, keep, end) = (*size, at[0], at[1], *label, *keep, *end);
            ensure!(
                x >= 0 && y >= 0 && end[0] > x && end[1] > y && end[0] <= 640 && end[1] <= 480,
                "invalid ISF mask rectangle"
            );
            let map = self.map.clone();
            self.loading = Some(pool.spawn(move |cancel| {
                cancel.check()?;
                let (w, h) = ((end[0] - x) as u32, (end[1] - y) as u32);
                let bytes = image.rgba();
                let mut mask = Vec::with_capacity((w * h) as usize);
                for row in 0..h {
                    cancel.check()?;
                    let start = ((u64::from(row) * u64::from(size[0]) + x as u64) * 4) as usize;
                    let line = bytes
                        .get(start..start + w as usize * 4)
                        .context("short ISF region image")?;
                    mask.extend(
                        line.chunks_exact(4)
                            .map(|p| u8::from(p[3] != 0 && p[..3] != [0, 0, 0])),
                    );
                }
                let old = match map {
                    Some(m) if keep => m.labels(id.0, [x as u32, y as u32, w, h])?,
                    _ => vec![0; mask.len()],
                };
                let labels = alpha_to_labels(
                    &mask,
                    &old,
                    Some(1),
                    i64::from(label),
                    if keep { -1 } else { 0 },
                )
                .context("invalid mask policy")?;
                Ok(LabelPlane::new(id.0, [w, h], labels)?)
            })?);
        } else if let Overlay::Palette(name) = source {
            let fs = h.storage(id)?;
            let path = VfsPath::new(Mount::Asset, name)?;
            self.loading = Some(pool.spawn(move |cancel| {
                cancel.check()?;
                let file = fs.open_asset(&path)?;
                let raw =
                    crysirror_resource::io::read_all_checked(file.as_ref(), 4 << 20, &|| {
                        cancel.check()
                    })?;
                // Check the native plane budget before inflating index data.
                ensure!(raw.len() >= 16, "short Ikura label header");
                let width = u32::from_le_bytes(raw[8..12].try_into()?);
                let height = i32::from_le_bytes(raw[12..16].try_into()?).unsigned_abs();
                ensure!(width <= 640 && height <= 480, "oversized Ikura label plane");
                let (size, labels) = crysirror_formats_arc::ikura_labels(&raw)?;
                ensure!(
                    size[0] <= 640 && size[1] <= 480,
                    "oversized Ikura label plane"
                );
                cancel.check()?;
                Ok(LabelPlane::new(id.0, size, labels)?)
            })?);
        }
        Ok(!self.pending())
    }
    pub fn sample(&self, id: ClientId, input: InputFrame) -> Result<Option<u8>> {
        let (x, y) = (input.pointer_x, input.pointer_y);
        if !(0..640).contains(&x) || !(0..480).contains(&y) {
            return Ok(None);
        }
        match &self.map {
            Some(map) => Ok(Some(map.get(id.0, [x.into(), y.into()])? as u8)),
            None => Ok(None),
        }
    }
}
