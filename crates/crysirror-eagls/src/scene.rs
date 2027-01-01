// SPDX-License-Identifier: MPL-2.0
//! Windows 2014 Gra slots at 141dbc0, resource names at 728934, dynamic
//! extents at 728484. The VM stores references to images and source regions.
//! All decoding, sampling, clipping and blending belong to CrySirror.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
#[path = "layers.rs"]
pub(crate) mod layers;

#[derive(Clone, Serialize, Deserialize)]
struct Region {
    asset: Option<String>,
    #[serde(default)]
    green: bool,
    // A separate Gra alpha plane follows the unmodified image sampling.
    #[serde(default)]
    alpha: Option<String>,
    #[serde(default)]
    view: Option<BackgroundView>,
    #[serde(default)]
    mask: Option<String>,
    #[serde(default)]
    text: Option<Text>,
    size: [u32; 2],
    at: [i32; 2],
    origin: [i32; 2],
    extent: [u32; 2],
    opacity: u8,
}

#[derive(Clone, Serialize, Deserialize)]
struct Text {
    content: String,
    font: i32,
    size: u16,
    color: [u8; 4],
    edge: [u8; 4],
    alternate: bool,
    owner: Option<u8>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct BackgroundView {
    uv: [f64; 4],
    rotation: [i32; 3],
}

impl Region {
    fn is_owned_text(&self) -> bool {
        self.text.as_ref().is_some_and(|t| t.owner.is_some())
    }
    fn outside(&self, [x, y, right, bottom]: [i32; 4]) -> Vec<Self> {
        let [left, top] = self.at;
        let r = left.saturating_add(self.extent[0] as i32);
        let b = top.saturating_add(self.extent[1] as i32);
        let [x, y, right, bottom] = [x.max(left), y.max(top), right.min(r), bottom.min(b)];
        if right <= x || bottom <= y {
            return vec![self.clone()];
        }
        [
            [left, top, r, y],
            [left, bottom, r, b],
            [left, y, x, bottom],
            [right, y, r, bottom],
        ]
        .into_iter()
        .filter_map(|[x, y, r, b]| {
            if r <= x || b <= y {
                return None;
            }
            let mut part = self.clone();
            part.origin = [self.origin[0] + (x - left), self.origin[1] + (y - top)];
            part.at = [x, y];
            part.extent = [(r - x) as u32, (b - y) as u32];
            Some(part)
        })
        .collect()
    }

    fn paint(&self) -> serde_json::Value {
        if let Some(t) = &self.text {
            json!({"kind":"text","font":"default","size":t.size,"color":t.color,"text":t.content})
        } else if let Some(asset) = &self.asset {
            json!({"kind":"image","asset":asset})
        } else if self.green {
            json!({"kind":"solid","color":[0,255,0,255]})
        } else {
            json!({"kind":"solid","color":[0,0,0,255]})
        }
    }
    // 42558c stores independent source and destination bounds. Keep the
    // atlas coordinates so later Gra copies can still crop this view.
    fn project(&self, params: [i32; 14]) -> Option<Self> {
        let [_, x, y, w, h, u, v, sw, sh, angle, px, py, alpha, _] = params;
        let mut result = self.clone();
        let mut view = BackgroundView {
            uv: [0.; 4],
            rotation: [angle, px, py],
        };
        for (i, (dst, width, src, span)) in [(x, w, u, sw), (y, h, v, sh)].into_iter().enumerate() {
            let [src, at, span, width] = [src, self.at[i], span, width].map(i64::from);
            let first = src.max(at);
            let last = (src + span).min(at + i64::from(self.extent[i]));
            if first >= last || width <= 0 {
                return None;
            }
            let offset = (first - src) * width / span;
            let end = (last - src) * width / span;
            if offset >= end {
                return None;
            }
            let origin = i64::from(self.origin[i]) - at;
            let mut a = (origin + first) as f64 / f64::from(self.size[i]);
            let mut b = (origin + last) as f64 / f64::from(self.size[i]);
            if let Some(prev) = &self.view {
                let span = prev.uv[i + 2] - prev.uv[i];
                a = prev.uv[i] + a * span;
                b = prev.uv[i] + b * span;
            }
            view.uv[i] = a;
            view.uv[i + 2] = b;
            view.rotation[i + 1] = view.rotation[i + 1].saturating_sub(offset as i32);
            result.at[i] = dst.saturating_add(offset as i32);
            result.extent[i] = (end - offset) as u32;
        }
        result.size = result.extent;
        result.origin = [0, 0];
        result.view = Some(view);
        result.opacity = ((i32::from(self.opacity) * alpha.clamp(0, 255) + 127) / 255) as u8;
        Some(result)
    }

    fn decorate(&self, layer: &mut serde_json::Value) {
        if let Some(view) = &self.view {
            for n in 0..4 {
                let i = n % 2;
                let first = view.uv[i];
                let delta = view.uv[i + 2] - first;
                let uv = layer["uv"][n].as_f64().unwrap();
                layer["uv"][n] = json!(first + delta * uv);
            }
            let [angle, x, y] = view.rotation;
            if angle != 0 {
                layer["transform"] = json!({"rotate":(angle as f64).to_radians(),"pivot_x":x.saturating_sub(self.origin[0]),"pivot_y":y.saturating_sub(self.origin[1])});
            }
        }
        // A text crop is a scissor on the original layout. Changing the
        // layout rectangle instead would reflow the remaining characters.
        if self.text.is_some() && (self.origin != [0, 0] || self.extent != self.size) {
            let rect = layer["rect"].clone();
            let [x, y] = [0, 1].map(|i| rect[i].as_f64().unwrap());
            layer["clip"] = rect;
            layer["rect"] = json!([
                x - self.origin[0] as f64,
                y - self.origin[1] as f64,
                self.size[0],
                self.size[1]
            ]);
        }
        if let Some(asset) = &self.alpha {
            if asset.is_empty() {
                layer["opacity"] = json!(0);
            } else {
                layer["filter"]["mask"] = json!({"asset":asset,"channel":"alpha"});
            }
        }
        if let Some(mask) = &self.mask {
            layer["filter"]["mask"] = json!({"asset":mask,"channel":"red"});
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Slot {
    size: [u32; 2],
    name: Option<String>,
    mask: bool,
    regions: Vec<Region>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Scene {
    canvas: [u32; 2],
    slots: BTreeMap<u8, Slot>,
    pub fonts: BTreeMap<i32, [i32; 8]>,
    pub text_items: BTreeMap<u8, [String; 2]>,
    pub dialogue: Option<[i32; 12]>,
    pub name_window: Option<[i32; 16]>,
    pub background: Option<[i32; 14]>,
    pub cursor: [i32; 2],
    pub transition: u32,
    pub screen: [i32; 4],
    pub window: [i32; 4],
    pub message_modes: [i32; 3],
    pub colors: [[u8; 3]; 4],
    pub menu_cursor: [i32; 2],
    pub layer_reset: BTreeMap<u8, i32>,
}

pub(crate) fn slot(n: i32) -> Result<u8> {
    ensure!((0..100).contains(&n), "EAGLS Gra slot {n}");
    Ok(n as u8)
}
fn size_ok([w, h]: [u32; 2]) -> bool {
    (1..=8192).contains(&w) && (1..=8192).contains(&h)
}

impl Scene {
    pub fn source(&self, id: u8) -> Option<(&str, [u32; 2])> {
        let slot = self.slots.get(&id)?;
        let region = slot.regions.first()?;
        Some((region.asset.as_deref()?, region.size))
    }
    pub fn new(canvas: [u32; 2]) -> Self {
        let bounds = [0, 0, canvas[0] as i32, canvas[1] as i32];
        Self {
            canvas,
            slots: BTreeMap::new(),
            fonts: Default::default(),
            text_items: Default::default(),
            dialogue: None,
            name_window: None,
            background: None,
            cursor: [1, 0],
            transition: 0,
            screen: bounds,
            window: bounds,
            message_modes: [0, 0, 255],
            colors: [[255; 3], [0; 3], [192; 3], [0; 3]],
            menu_cursor: [0; 2],
            layer_reset: BTreeMap::new(),
        }
    }

    pub fn validate(&self, canvas: [u32; 2]) -> Result<()> {
        ensure!(self.canvas == canvas, "EAGLS canvas mismatch");
        ensure!(
            self.slots.values().map(|s| s.regions.len()).sum::<usize>() <= 4096,
            "EAGLS total region limit"
        );
        for (&id, s) in &self.slots {
            ensure!(id <= 120, "EAGLS snapshot image slot");
            ensure!(
                s.regions.len() <= 256 && size_ok(s.size),
                "invalid EAGLS scene"
            );
            for r in &s.regions {
                ensure!(size_ok(r.size) && size_ok(r.extent), "invalid EAGLS region");
                for axis in 0..2 {
                    ensure!(
                        r.origin[axis] >= 0
                            && i64::from(r.origin[axis]) + i64::from(r.extent[axis])
                                <= i64::from(r.size[axis]),
                        "invalid EAGLS source origin"
                    );
                }
                if let Some(view) = &r.view {
                    ensure!(
                        view.uv.iter().all(|u| (0.0..=1.0).contains(u)),
                        "invalid EAGLS background view"
                    );
                }
                if let Some(text) = &r.text {
                    ensure!(
                        r.asset.is_none()
                            && r.mask.is_none()
                            && (1..=512).contains(&text.size)
                            && text.content.len() <= 65536
                            && text.owner.is_none_or(|i| i < 100),
                        "invalid EAGLS text"
                    );
                }
                if let Some(path) = r.alpha.as_deref().filter(|v| !v.is_empty()) {
                    let (folder, file) =
                        path.split_once('/').context("invalid EAGLS alpha plane")?;
                    ensure!(
                        folder.eq_ignore_ascii_case("CG"),
                        "invalid EAGLS alpha source"
                    );
                    crate::file_name(file)?;
                }
                if let Some(key) = &r.mask {
                    let (_, map) = crate::selection_mask::recipe(key)?;
                    ensure!(
                        matches!(map, crate::selection_mask::Map::Label(_)),
                        "invalid EAGLS mask"
                    );
                }
                if let Some(path) = &r.asset {
                    if path.starts_with(crate::selection_mask::PREFIX) {
                        let (_, map) = crate::selection_mask::recipe(path)?;
                        ensure!(
                            matches!(map,crate::selection_mask::Map::Ramp{size,..}|crate::selection_mask::Map::Gra{size,..} if size==r.size),
                            "invalid EAGLS generated image"
                        );
                        continue;
                    }
                    let (folder, file) = path.split_once('/').context("invalid EAGLS asset")?;
                    ensure!(folder.eq_ignore_ascii_case("cg"), "invalid EAGLS CG folder");
                    crate::file_name(file)?;
                }
            }
        }
        Ok(())
    }

    fn replace_text(
        &mut self,
        id: u8,
        owner: Option<u8>,
        rect: [i32; 4],
        next: Option<Text>,
    ) -> Result<()> {
        let [x, y, right, bottom] = rect;
        if right <= x || bottom <= y {
            return Ok(());
        }
        let mut kept = Vec::new();
        let total = self.slots.values().map(|s| s.regions.len()).sum::<usize>();
        let target = self.get(id);
        for r in &target.regions {
            if r.text.as_ref().is_some_and(|t| t.owner == owner) {
                kept.extend(r.outside(rect));
            } else {
                kept.push(r.clone());
            }
        }
        if let Some(t) = next.filter(|t| !t.content.is_empty()) {
            let size = [right.abs_diff(x), bottom.abs_diff(y)];
            ensure!(size_ok(size), "invalid EAGLS text rectangle");
            kept.push(Region {
                green: false,
                alpha: None,
                asset: None,
                mask: None,
                text: Some(t),
                view: None,
                size,
                at: [x, y],
                origin: [0, 0],
                extent: size,
                opacity: 255,
            });
        }
        ensure!(
            kept.len() <= 256 && total - target.regions.len() + kept.len() <= 4096,
            "EAGLS text region limit"
        );
        target.regions = kept;
        Ok(())
    }

    pub fn reserve(&mut self, id: u8, size: [u32; 2]) -> Result<()> {
        ensure!(size_ok(size), "invalid EAGLS surface extent");
        self.slots.insert(
            id,
            Slot {
                size,
                ..Default::default()
            },
        );
        Ok(())
    }
    pub(super) fn drop_image(&mut self, path: &str) {
        for s in self.slots.values_mut() {
            let count = s.regions.len();
            s.regions.retain(|r| r.asset.as_deref() != Some(path));
            if count > 0 && s.regions.is_empty() {
                s.name = None;
            }
        }
    }
    pub fn release(&mut self, id: u8) {
        self.slots.remove(&id);
    }
    pub fn clear(&mut self, id: u8) {
        let s = self.get(id);
        s.regions.clear();
        s.name = None;
    }
    fn get(&mut self, id: u8) -> &mut Slot {
        self.slots.entry(id).or_insert_with(|| Slot {
            size: self.canvas,
            ..Default::default()
        })
    }
    pub fn mask(&mut self, id: u8, value: bool) {
        self.get(id).mask = value;
    }
    pub fn picture(&mut self, id: u8, name: String, path: String, size: [u32; 2]) -> Result<()> {
        ensure!(size_ok(size), "invalid EAGLS CG size");
        let s = self.get(id);
        s.size = size;
        s.name = Some(name);
        s.regions = vec![Region {
            green: false,
            alpha: None,
            asset: Some(path),
            text: None,
            view: None,
            mask: None,
            size,
            at: [0; 2],
            origin: [0; 2],
            extent: size,
            opacity: 255,
        }];
        Ok(())
    }
    pub fn mask_at(&self, id: u8, [x, y]: [i32; 2]) -> Result<Option<String>> {
        let Some(s) = self.slots.get(&id) else {
            return Ok(None);
        };
        if x <= 0 || y <= 0 || x as u32 >= s.size[0] || y as u32 >= s.size[1] {
            return Ok(None);
        }
        ensure!(s.regions.len() <= 1, "EAGLS composite hit mask");
        Ok(s.regions.first().and_then(|r| r.asset.clone()))
    }
    pub(super) fn image_path(&self, id: u8) -> Result<String> {
        self.source(id)
            .map(|(p, _)| p.to_owned())
            .context("EAGLS Gra image unavailable")
    }
    pub(super) fn uses_mask(&self, path: &str) -> bool {
        self.slots.values().any(|s| {
            s.regions
                .iter()
                .any(|r| r.mask.as_deref() == Some(path) || r.asset.as_deref() == Some(path))
        })
    }
    pub(super) fn copy_masked(&mut self, copy: [i32; 9], key: String) -> Result<bool> {
        self.blit(true, copy, Some(key), None)
    }
    pub fn info(&self, id: u8) -> Option<(&str, [u32; 2])> {
        let s = self.slots.get(&id)?;
        Some((s.name.as_deref()?, s.size))
    }

    // 4148d0 and 4142e0 pass destination first. Negative destination
    // coordinates advance the source by the same number of pixels.
    pub fn copy(&mut self, alpha: bool, copy: [i32; 9]) -> Result<bool> {
        self.blit(alpha, copy, None, None)
    }
    pub(super) fn copy_processed(
        &mut self,
        dst: u8,
        [x, y, w, h]: [i32; 4],
        asset: String,
        size: [u32; 2],
    ) -> Result<bool> {
        ensure!(size_ok(size), "EAGLS processed image size");
        let image = Slot {
            size,
            regions: vec![Region {
                green: false,
                alpha: None,
                asset: Some(asset),
                text: None,
                view: None,
                mask: None,
                size,
                at: [0; 2],
                origin: [0; 2],
                extent: size,
                opacity: 255,
            }],
            ..Default::default()
        };
        self.blit(
            false,
            [dst.into(), x, y, w, h, 0, x, y, 0],
            None,
            Some(&image),
        )
    }
    fn blit(
        &mut self,
        alpha: bool,
        [d, x, y, w, h, s, sx, sy, mode]: [i32; 9],
        mask: Option<String>,
        processed: Option<&Slot>,
    ) -> Result<bool> {
        let (d, s) = (slot(d)?, slot(s)?);
        // 414aec/411f91 test the low byte in priority order. Horizontal
        // mirroring is only entered on a green-key or vertically flipped copy.
        let flags = if alpha { 0 } else { mode as u8 };
        let fill = flags & 0x88 != 0;
        let keyed = !fill && flags & 1 != 0;
        let fx = if fill || flags & 5 == 0 { 0 } else { flags & 7 };
        let opacity = if alpha {
            u8::try_from(mode).context("invalid EAGLS alpha")?
        } else {
            255
        };
        let dst = self.get(d).size;
        let masked = self.get(d).mask;
        let old = if masked && flags & 0x10 != 0 {
            self.get(d).regions.last().cloned()
        } else {
            None
        };
        let src = processed.unwrap_or_else(|| self.get(s));
        let mut bounds = Region {
            green: flags & 0x88 == 8,
            alpha: None,
            asset: None,
            text: None,
            view: None,
            mask: None,
            size: src.size,
            at: [0; 2],
            origin: [0; 2],
            extent: [0; 2],
            opacity,
        };
        for (axis, (dst_pos, src_pos, n)) in [(x, sx, w), (y, sy, h)].into_iter().enumerate() {
            let start = 0_i64.max(-i64::from(dst_pos)).max(-i64::from(src_pos));
            let end = i64::from(n)
                .min(i64::from(dst[axis]) - i64::from(dst_pos))
                .min(i64::from(src.size[axis]) - i64::from(src_pos));
            if end <= start {
                return Ok(false);
            }
            bounds.at[axis] = (i64::from(dst_pos) + start) as i32;
            bounds.origin[axis] = (i64::from(src_pos) + start) as i32;
            bounds.extent[axis] = (end - start) as u32;
        }
        // 414c26 and 414c7c affect just the separate 8-bit plane.
        if flags & 0x80 == 0 && flags & 0x60 != 0 {
            let clear = flags & 0x40 != 0;
            if (clear && !masked) || (!clear && (!src.mask || d == 0)) {
                return Ok(false);
            }
            let alpha = if clear {
                String::new()
            } else {
                ensure!(src.regions.len() == 1, "EAGLS composite alpha source");
                let layer = &src.regions[0];
                ensure!(
                    layer.at == [0; 2]
                        && layer.origin == [0; 2]
                        && layer.size == dst
                        && bounds.origin == bounds.at,
                    "misaligned EAGLS alpha planes"
                );
                layer
                    .alpha
                    .as_ref()
                    .or(layer.asset.as_ref())
                    .context("missing EAGLS alpha image")?
                    .clone()
            };
            let [left, top] = bounds.at;
            let right = left + bounds.extent[0] as i32;
            let bottom = top + bounds.extent[1] as i32;
            let previous = self.slots.values().map(|s| s.regions.len()).sum::<usize>();
            let target = self.get(d);
            let mut parts = Vec::new();
            for r in &target.regions {
                let mut c = r.clone();
                parts.extend(r.outside([left, top, right, bottom]));
                let x = left.max(r.at[0]);
                let y = top.max(r.at[1]);
                let x1 = right.min(r.at[0].saturating_add(r.extent[0] as i32));
                let y1 = bottom.min(r.at[1].saturating_add(r.extent[1] as i32));
                if x < x1 && y < y1 {
                    ensure!(
                        clear || (r.size == dst && r.origin == r.at && r.mask.is_none()),
                        "misaligned EAGLS destination alpha"
                    );
                    c.at = [x, y];
                    c.extent = [(x1 - x) as u32, (y1 - y) as u32];
                    c.origin = [r.origin[0] + (x - r.at[0]), r.origin[1] + (y - r.at[1])];
                    c.alpha = Some(alpha.clone());
                    parts.push(c);
                }
                ensure!(parts.len() <= 256, "EAGLS alpha region limit");
            }
            ensure!(
                previous - target.regions.len() + parts.len() <= 4096,
                "EAGLS alpha plane limit"
            );
            target.regions = parts;
            return Ok(d == 0);
        }
        // Capture the source references before modifying the destination:
        // overlapping self-blits and partial composite surfaces are legal.
        let clear = bounds.at == [0; 2] && bounds.extent == dst && !alpha && !keyed;
        let mut copies = Vec::new();
        if fill || src.regions.is_empty() {
            copies.push(bounds);
        } else {
            for r in &src.regions {
                let mut copy = r.clone();
                if let Some(t) = &mut copy.text {
                    t.owner = None;
                }
                for axis in 0..2 {
                    let origin = i64::from(bounds.origin[axis]);
                    let at = i64::from(r.at[axis]);
                    let start = origin.max(at);
                    let end = (origin + i64::from(bounds.extent[axis]))
                        .min(at + i64::from(r.extent[axis]));
                    if end <= start {
                        copy.extent = [0; 2];
                        break;
                    }
                    copy.at[axis] = bounds.at[axis] + (start - origin) as i32;
                    copy.origin[axis] = r.origin[axis] + (start - at) as i32;
                    copy.extent[axis] = (end - start) as u32;
                }
                if copy.extent[0] != 0 {
                    if copy.green && keyed {
                        continue;
                    }
                    if let Some(old) = &old {
                        ensure!(
                            copy.size == old.size && copy.origin == old.origin && copy.at == old.at,
                            "misaligned EAGLS preserved alpha"
                        );
                        copy.alpha = old.alpha.clone().or_else(|| old.asset.clone());
                    }
                    if fx != 0 {
                        ensure!(
                            copy.view.is_none() && copy.mask.is_none() && copy.text.is_none(),
                            "unsupported EAGLS transformed composite"
                        );
                        for i in 0..2 {
                            if fx & (2 << i) != 0 {
                                copy.at[i] = bounds.at[i]
                                    + (bounds.extent[i] - copy.extent[i]) as i32
                                    - (copy.at[i] - bounds.at[i]);
                                copy.origin[i] =
                                    (copy.size[i] - copy.extent[i]) as i32 - copy.origin[i];
                            }
                        }
                        if let Some(path) = &copy.asset {
                            copy.asset = Some(crate::selection_mask::logical(
                                path,
                                crate::selection_mask::Map::Gra {
                                    flags: fx,
                                    size: copy.size,
                                },
                            )?);
                        }
                    }
                    copy.opacity =
                        ((u16::from(opacity) * u16::from(copy.opacity) + 127) / 255) as u8;
                    copies.push(copy);
                }
            }
        }
        if copies.is_empty() {
            return Ok(false);
        }
        let mut total = self.slots.values().map(|s| s.regions.len()).sum::<usize>();
        let target = self.get(d);
        // Select only the regions added by this operation. Repeated
        // selection of the same rectangle replaces its previous mask, never
        // the unmasked backdrop. An empty clip has already returned above.
        if let Some(key) = mask {
            for r in &mut copies {
                ensure!(
                    r.asset.is_some(),
                    "EAGLS selection mask requires image regions"
                );
                r.mask = Some(key.clone());
            }
            if key.starts_with(crate::selection_mask::PREFIX) {
                // Changing highlighted buttons often alternates two sources.
                // Replacing the same label must keep other buttons intact.
                let before = target.regions.len();
                target.regions.retain(|old| {
                    old.mask.as_deref() != Some(&key)
                        || !copies.iter().any(|new| {
                            old.at == new.at
                                && old.extent == new.extent
                                && old.origin == new.origin
                                && new.opacity == 255
                        })
                });
                total -= before - target.regions.len();
            } else if let Some(start) = target.regions.len().checked_sub(copies.len()) {
                let prev = &mut target.regions[start..];
                if prev.iter().zip(&copies).all(|(a, b)| {
                    a.mask.is_some()
                        && a.asset == b.asset
                        && a.at == b.at
                        && a.origin == b.origin
                        && a.extent == b.extent
                        && a.opacity == b.opacity
                }) {
                    prev.clone_from_slice(&copies);
                    return Ok(d == 0);
                }
            }
        }
        let same_draw = !alpha
            && !keyed
            && target
                .regions
                .len()
                .checked_sub(copies.len())
                .is_some_and(|i| {
                    target.regions[i..]
                        .iter()
                        .zip(&copies)
                        .all(|(old, new)| old.at == new.at && old.extent == new.extent)
                });
        if same_draw {
            let start = target.regions.len() - copies.len();
            target.regions.truncate(start);
            total -= copies.len();
        }
        if clear {
            total -= target.regions.len();
        }
        ensure!(total + copies.len() <= 4096, "EAGLS total region limit");
        ensure!(
            clear || target.regions.len() + copies.len() <= 256,
            "EAGLS surface region limit"
        );
        if clear {
            target.regions.clear();
        }
        target.regions.extend(copies);
        Ok(d == 0)
    }

    pub fn background_to_screen(&mut self) -> Result<()> {
        let [w, h] = self.canvas.map(|v| v as i32);
        let [source, x, y, width, height, u, v, sw, sh, _, _, _, alpha, _] = self
            .background
            .unwrap_or([2, 0, 0, w, h, 0, 0, w, h, 0, 0, 0, 255, 0]);
        if let Some(params) = self
            .background
            .filter(|p| width != sw || height != sh || p[9] != 0)
        {
            ensure!(
                width <= 8192 && height <= 8192,
                "invalid EAGLS background dimensions"
            );
            let src = slot(source)?;
            let transformed = self
                .get(src)
                .regions
                .iter()
                .filter_map(|r| r.project(params))
                .collect::<Vec<_>>();
            self.clear(0);
            self.get(0).regions = transformed;
            return Ok(());
        }
        self.clear(0);
        self.copy(
            alpha != 255,
            [
                0,
                x,
                y,
                width,
                height,
                source,
                u,
                v,
                if alpha == 255 { 0 } else { alpha },
            ],
        )?;
        Ok(())
    }
    pub(super) fn screen_ops(&self) -> Vec<serde_json::Value> {
        let mut out = vec![];
        let regions = self.slots.get(&0).map_or(&[][..], |s| &s.regions);
        for (n, r) in regions.iter().filter(|r| !r.is_owned_text()).enumerate() {
            let at = [
                r.at[0].saturating_add(self.screen[0]),
                r.at[1].saturating_add(self.screen[1]),
            ];
            let [x, y] = r.origin.map(|v| v as f32);
            let [w, h] = r.extent.map(|v| v as f32);
            let [sw, sh] = r.size.map(|v| v as f32);
            let mut layer = json!({"id":n+2,"order":[0,n],
                "rect":[at[0],at[1],w,h],"uv":[x/sw,y/sh,(x+w)/sw,(y+h)/sh],
                "opacity":r.opacity,"paint":r.paint()});
            r.decorate(&mut layer);
            out.push(json!({"op":"put","layer":layer}));
        }
        out
    }
    #[cfg(test)]
    pub fn layers(&self, previous: usize) -> Result<(Vec<u8>, usize)> {
        let mut out = self.screen_ops();
        let count = out.len();
        for n in count..previous {
            out.push(json!({"op":"remove","id":n+2}));
        }
        if self.transition > 0 {
            out.push(json!({"op":"transition","transition":{"effect":{"kind":"crossfade"},"duration_ms":self.transition}}));
        }
        Ok((serde_json::to_vec(&json!({"layers":out}))?, count))
    }
}
#[test]
fn alpha_plane_updates_are_independent_of_rgb() -> Result<()> {
    let mut scene = Scene::new([100, 80]);
    for id in 1..=2 {
        scene.picture(id, format!("{id}"), format!("CG/{id}.bmp"), [100, 80])?;
        scene.mask(id, true);
    }
    scene.copy(false, [1, 0, 0, 100, 80, 2, 0, 0, 32])?;
    let r = &scene.slots[&1].regions[0];
    assert_eq!(r.asset.as_deref(), Some("CG/1.bmp"));
    assert_eq!(r.alpha.as_deref(), Some("CG/2.bmp"));
    scene.copy(false, [1, 0, 0, 100, 80, 2, 0, 0, 64])?;
    scene.copy(false, [1, 0, 0, 100, 80, 2, 0, 0, 16])?;
    let r = &scene.slots[&1].regions[0];
    assert_eq!(r.alpha.as_deref(), Some(""));
    assert_eq!(r.asset.as_deref(), Some("CG/2.bmp"));
    scene.copy(false, [0, 0, 0, 100, 80, 1, 0, 0, 8])?;
    assert_eq!(
        scene.screen_ops()[0]["layer"]["paint"]["color"],
        json!([0, 255, 0, 255])
    );
    scene.validate([100, 80])?;
    Ok(())
}
