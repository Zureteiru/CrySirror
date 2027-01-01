// SPDX-License-Identifier: MPL-2.0
//! LikeC layer slots and the packed menu rectangles from the official
//! _okm.SNX patch. CrySirror owns all hit testing, focus and composition.
use super::*;
use crate::dispatch::submit;
use Operand::{Bool, Int, Object};

use std::collections::BTreeMap;

pub(super) const GRID: u32 = 0x6000;
const MAX_SLOTS: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Graphic {
    asset: String,
    size: [u32; 2],
    #[serde(default)]
    pos: [i32; 2],
    #[serde(default)]
    crop: Option<[i32; 4]>,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub(super) struct Graphics {
    slots: BTreeMap<u32, Graphic>,
    // Camera shake moves the entire cast, including vacant image slots.
    #[serde(default)]
    pending_pos: BTreeMap<u32, [i32; 2]>,
    capacity: Option<u32>,
    mask_capacity: Option<u32>,
    masks: BTreeMap<u32, Graphic>,
    enabled: Vec<bool>,
    bindings: BTreeMap<u32, u32>,
    visible: BTreeMap<u32, bool>,
    #[serde(default)]
    message: std::collections::BTreeSet<u32>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    steps: Option<u32>,
    #[serde(default)]
    grid_atlas: Option<u32>,
    #[serde(default)]
    grid_cells: Vec<[u32; 6]>,
    #[serde(default)]
    previews: Vec<Option<[u32; 6]>>,
    #[serde(default)]
    hover: Option<usize>,
    #[serde(default)]
    pub(super) grid_audio: Option<crate::hud::Sounds>,
}

fn resolve_image(
    h: &mut dyn HostServices,
    id: ClientId,
    path: &VfsPath,
) -> Result<(String, [u32; 2])> {
    let base = path.relative();
    ensure!(base.len() <= 1020, "SNX image path too long");
    let name = if base.rsplit('/').next().is_some_and(|f| f.contains('.')) {
        base.to_owned()
    } else {
        let png = format!("{base}.PNG");
        // Stock LikeC scripts use extensionless names. Most UI assets
        // are PNG while character art may be BMP in a separate volume.
        if let Ok(size) = h.image_size(id, &png) {
            return Ok((png, size));
        }
        format!("{base}.BMP")
    };
    let size = h.image_size(id, &name)?;
    Ok((name, size))
}

fn mask_filter(asset: &str) -> serde_json::Value {
    json!({"mask":{"asset":asset,"channel":"red","offset":255,"scale":-1,"source_space":true}})
}

impl Graphics {
    pub(super) fn atlas(&self, id: u32) -> Option<(&str, [u32; 2])> {
        self.slots.get(&id).map(|s| (s.asset.as_str(), s.size))
    }
    pub(super) fn reserve(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        op: u32,
        count: u32,
    ) -> Result<()> {
        ensure!(
            count > 0 && count <= MAX_SLOTS as u32,
            "invalid SNX layer capacity"
        );
        if op == 16 {
            ensure!(
                self.enabled.is_empty(),
                "cannot resize SNX layers beneath an active menu"
            );
            if !self.slots.is_empty() {
                let remove: Vec<_> = self
                    .slots
                    .keys()
                    .map(|slot| json!({"op":"remove","id":slot+2}))
                    .collect();
                submit(h, id, json!({"layers":remove}))?;
            }
            *self = Self {
                capacity: Some(count),
                ..Default::default()
            };
        } else {
            ensure!(self.bindings.is_empty(), "cannot resize active SNX masks");
            self.masks.clear();
            self.mask_capacity = Some(count);
        }
        Ok(())
    }
    fn check_slot(&self, slot: u32) -> Result<()> {
        ensure!(
            slot < self.capacity.unwrap_or(0x4000),
            "SNX slot outside layer range"
        );
        Ok(())
    }
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.previews.len() == self.grid_cells.len()
                && self.hover.is_none_or(|i| i < self.previews.len()),
            "invalid SNX preview metadata"
        );
        ensure!(
            self.grid_cells.len() == self.enabled.len() && self.message.len() <= MAX_SLOTS,
            "invalid SNX graphics metadata"
        );
        ensure!(
            self.steps.is_none_or(|n| (1..=4096).contains(&n)),
            "invalid SNX transition steps"
        );
        ensure!(
            self.pending_pos.len() <= MAX_SLOTS,
            "invalid SNX pending coordinates"
        );
        for &slot in self.pending_pos.keys() {
            self.check_slot(slot)?;
            ensure!(
                !self.slots.contains_key(&slot),
                "duplicate SNX slot coordinates"
            );
        }
        for &slot in &self.message {
            self.check_slot(slot)?;
        }
        ensure!(
            self.grid_atlas.is_some() == !self.grid_cells.is_empty(),
            "inconsistent SNX menu"
        );
        if let Some(a) = self.grid_atlas {
            ensure!(self.slots.contains_key(&a), "missing SNX grid atlas");
        }
        for count in [self.capacity, self.mask_capacity].into_iter().flatten() {
            ensure!(
                (1..=MAX_SLOTS as u32).contains(&count),
                "invalid saved layer capacity"
            );
        }
        for &slot in self
            .slots
            .keys()
            .chain(self.visible.keys())
            .chain(self.bindings.keys())
        {
            self.check_slot(slot)?;
        }
        ensure!(
            self.enabled.len() <= MAX_STACK / 7 && self.slots.len() <= MAX_SLOTS,
            "invalid SNX graphics count"
        );
        ensure!(
            self.bindings.len() <= MAX_SLOTS
                && self.visible.len() <= MAX_SLOTS
                && self
                    .bindings
                    .keys()
                    .chain(self.visible.keys())
                    .all(|&slot| slot < GRID - 2),
            "invalid SNX layer bindings"
        );
        ensure!(
            self.masks.len() <= MAX_SLOTS
                && self
                    .bindings
                    .values()
                    .chain(self.masks.keys())
                    .all(|&i| i < self.mask_capacity.unwrap_or(GRID - 2)),
            "invalid saved SNX mask slots"
        );
        for (&slot, g) in self.slots.iter().chain(self.masks.iter()) {
            ensure!(
                slot < GRID - 2
                    && g.asset.len() <= 1024
                    && g.size.iter().all(|n| (1..=65536).contains(n))
                    && VfsPath::new(Mount::Asset, &g.asset)?.relative() == g.asset,
                "invalid saved SNX graphic"
            );
        }
        Ok(())
    }
    fn filter(&self, slot: u32) -> Option<serde_json::Value> {
        self.bindings
            .get(&slot)
            .and_then(|m| self.masks.get(m))
            .map(|g| mask_filter(&g.asset))
    }
    pub(super) fn load(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        slot: u32,
        path: &VfsPath,
    ) -> Result<()> {
        ensure!(
            self.slots.len() < MAX_SLOTS || self.slots.contains_key(&slot),
            "SNX layer limit"
        );
        self.check_slot(slot)?;
        let (name, size) = resolve_image(h, id, path)?;
        ensure!(
            size.iter().all(|n| (1..=65536).contains(n)),
            "invalid SNX image size"
        );
        let mut g = Graphic {
            asset: name,
            size,
            pos: self.pending_pos.get(&slot).copied().unwrap_or_default(),
            crop: None,
        };
        if let Some(old) = self.slots.get(&slot) {
            g.pos = old.pos;
            g.crop = old.crop;
        }
        submit(h, id, json!({"layers":[self.put(slot,&g)]}))?;
        self.pending_pos.remove(&slot);
        self.slots.insert(slot, g);
        Ok(())
    }

    // A suspended stage has no published layers. Its mask replacement
    // belongs to that stage and takes effect when the owner restores it.
    pub(super) fn detached_mask(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        slot: u32,
        path: &VfsPath,
    ) -> Result<()> {
        ensure!(
            slot < self.mask_capacity.unwrap_or(GRID - 2)
                && (self.masks.len() < MAX_SLOTS || self.masks.contains_key(&slot)),
            "invalid SNX suspended mask"
        );
        let (asset, size) = resolve_image(h, id, path)?;
        ensure!(
            size.iter().all(|n| (1..=65536).contains(n)),
            "invalid SNX suspended mask size"
        );
        self.masks.insert(
            slot,
            Graphic {
                asset,
                size,
                pos: [0, 0],
                crop: None,
            },
        );
        Ok(())
    }
    pub(super) fn mask(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        slot: u32,
        path: &VfsPath,
    ) -> Result<()> {
        ensure!(
            slot < self.mask_capacity.unwrap_or(GRID - 2)
                && (self.masks.len() < MAX_SLOTS || self.masks.contains_key(&slot)),
            "SNX mask slot outside range"
        );
        let (name, size) = resolve_image(h, id, path)?;
        ensure!(
            size.iter().all(|n| (1..=65536).contains(n)),
            "invalid SNX mask dimensions"
        );
        let mut commands = Vec::new();
        for (&target, &binding) in &self.bindings {
            if binding == slot && self.slots.contains_key(&target) {
                commands.push(json!({"op":"set_filter","id":target+2,"filter":mask_filter(&name)}));
            }
        }
        if !commands.is_empty() {
            submit(h, id, json!({"layers":commands}))?;
        }
        self.masks.insert(
            slot,
            Graphic {
                asset: name,
                size,
                pos: [0, 0],
                crop: None,
            },
        );
        Ok(())
    }
    pub(super) fn update(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        op: u32,
        args: &[Operand],
    ) -> Result<()> {
        let [Object(slot) | Int(slot), args @ ..] = args else {
            bail!("missing SNX layer object")
        };
        self.check_slot(*slot)?;
        let layer = slot + 2;
        // INIT assigns visibility and IDs before some slots acquire an image.
        match (op, args) {
            (61, [Bool(is_message)]) => {
                ensure!(
                    self.message.len() < MAX_SLOTS || self.message.contains(slot),
                    "SNX message layer limit"
                );
                if self.slots.contains_key(slot) && self.hidden {
                    let visible = self.shown(*slot) && !*is_message;
                    submit(
                        h,
                        id,
                        json!({"layers":[{"op":"set_visible","id":layer,"visible":visible}]}),
                    )?;
                }
                if *is_message {
                    self.message.insert(*slot);
                } else {
                    self.message.remove(slot);
                }
                return Ok(());
            }
            (106, []) => {
                ensure!(self.grid_atlas != Some(*slot), "SNX menu still owns image");
                if self.slots.contains_key(slot) {
                    submit(h, id, json!({"layers":[{"op":"remove","id":layer}]}))?;
                }
                self.slots.remove(slot);
                self.pending_pos.remove(slot);
                self.visible.remove(slot);
                self.bindings.remove(slot);
                self.message.remove(slot);
                return Ok(());
            }
            (111, []) => {
                let commands: Vec<_> = self
                    .bindings
                    .iter()
                    .filter(|(image, binding)| *binding == slot && self.slots.contains_key(image))
                    .map(|(image, _)| json!({"op":"set_filter","id":image+2,"filter":null}))
                    .collect();
                if !commands.is_empty() {
                    submit(h, id, json!({"layers":commands}))?;
                }
                self.masks.remove(slot);
                self.bindings.retain(|_, m| m != slot);
                return Ok(());
            }
            (20, [Bool(visible)]) => {
                ensure!(
                    self.visible.contains_key(slot) || self.visible.len() < MAX_SLOTS,
                    "SNX visibility limit"
                );
                if self.slots.contains_key(slot) {
                    submit(
                        h,
                        id,
                        json!({"layers":[{"op":"set_visible","id":layer,"visible":*visible && !(self.hidden&&self.message.contains(slot))}]}),
                    )?;
                }
                self.visible.insert(*slot, *visible);
                return Ok(());
            }
            (23, [Int(mask) | Object(mask)]) => {
                // INIT can bind a slot before its image or mask has loaded.
                // A negative ID disconnects the mask, as seen in RCLICK.
                ensure!(
                    *mask == u32::MAX
                        || (*mask < self.mask_capacity.unwrap_or(GRID - 2)
                            && (self.bindings.contains_key(slot)
                                || self.bindings.len() < MAX_SLOTS)),
                    "invalid SNX mask binding"
                );
                if self.slots.contains_key(slot) {
                    let filter = self.masks.get(mask).map(|g| mask_filter(&g.asset));
                    submit(
                        h,
                        id,
                        json!({"layers":[{"op":"set_filter","id":layer,"filter":filter}]}),
                    )?;
                }
                if *mask == u32::MAX {
                    self.bindings.remove(slot);
                } else {
                    self.bindings.insert(*slot, *mask);
                }
                return Ok(());
            }
            _ => {}
        }
        if let (21, [x, y]) = (op, args)
            && !self.slots.contains_key(slot)
        {
            ensure!(
                self.pending_pos.len() < MAX_SLOTS || self.pending_pos.contains_key(slot),
                "SNX pending coordinates limit"
            );
            self.pending_pos
                .insert(*slot, [x.int()? as i32, y.int()? as i32]);
            return Ok(());
        }
        let g = self.slots.get_mut(slot).context("unbound SNX layer")?;
        match (op, args) {
            (21, [x, y]) => {
                let pos = [x.int()? as i32, y.int()? as i32];
                let [w, height] = g.size;
                submit(
                    h,
                    id,
                    json!({"layers":[{"op":"set_rect","id":layer,"rect":[pos[0],pos[1],w,height]}]}),
                )?;
                g.pos = pos;
            }
            (22, [x, y, w, height]) => {
                let to_extent = |v: Operand, full: u32| -> Result<i32> {
                    let n = v.int()?;
                    if n == u32::MAX {
                        return Ok(full as i32);
                    }
                    ensure!((1..=65536).contains(&n), "invalid SNX crop extent");
                    Ok(n as i32)
                };
                let crop = [
                    x.int()? as i32,
                    y.int()? as i32,
                    to_extent(*w, g.size[0])?,
                    to_extent(*height, g.size[1])?,
                ];
                submit(
                    h,
                    id,
                    json!({"layers":[{"op":"set_source_crop","id":layer,"crop":crop}]}),
                )?;
                g.crop = Some(crop);
            }
            _ => bail!("unsupported SNX layer SYS {op} operands"),
        }
        Ok(())
    }
    fn shown(&self, slot: u32) -> bool {
        self.visible
            .get(&slot)
            .copied()
            .unwrap_or(self.capacity.is_none())
    }
    fn put(&self, slot: u32, g: &Graphic) -> serde_json::Value {
        let visible = self.shown(slot)
            && !(self.hidden && self.message.contains(&slot))
            && self.grid_atlas != Some(slot);
        json!({"op":"put","layer":{
            "id":slot+2,"order":[0,-(slot as i32)],"filter":self.filter(slot),
            "visible":visible,"source_crop":g.crop,"rect":[g.pos[0],g.pos[1],g.size[0],g.size[1]],
            "paint":{"kind":"image","asset":g.asset,"tint":[255,255,255,255]}
        }})
    }
    pub(super) fn message_shown(&self) -> bool {
        !self.hidden
            && self
                .message
                .iter()
                .any(|s| self.slots.contains_key(s) && self.shown(*s))
    }
    pub(super) fn message_visibility(&self, hide: bool) -> Vec<serde_json::Value> {
        self.message
            .iter()
            .filter(|s| self.slots.contains_key(s))
            .map(|s| json!({"op":"set_visible","id":s+2,"visible":!hide&&self.shown(*s)}))
            .collect()
    }
    pub(super) fn set_hidden(&mut self, hide: bool) {
        self.hidden = hide;
    }
    pub(super) fn steps(&mut self, n: u32) -> Result<()> {
        ensure!((1..=4096).contains(&n), "invalid transition steps");
        self.steps = Some(n);
        Ok(())
    }
    pub(super) fn transition(
        &self,
        args: &[Operand],
        enabled: bool,
    ) -> Result<(u32, serde_json::Value)> {
        let (n, rule) = match args {
            [Int(u32::MAX), Int(1)] => (0, None),
            [Int(0), Int(speed @ 1..=600), Bool(false), Int(3)] => (*speed, None),
            [
                Int(1),
                Int(speed @ 1..=600),
                Object(m) | Int(m),
                Bool(false),
                Int(4),
            ] => (
                *speed,
                Some(self.masks.get(m).context("missing SNX rule mask")?),
            ),
            _ => bail!("unsupported SNX effect operands"),
        };
        if n == 0 || !enabled {
            return Ok((0, json!({"op":"end_transition"})));
        }
        let steps = self.steps.unwrap_or(24);
        let duration_ms = (n * 1000).div_ceil(60);
        let effect = match rule {
            None => json!({"kind":"crossfade"}),
            Some(g) => {
                // The scene clock takes integral millisecond steps. Scale
                // the byte phase by elapsed time at each step so rounding
                // cannot leave a large unrevealed tail on a short wipe.
                let step_ms = duration_ms.div_ceil(steps);
                json!({
                    "kind":"byte_rule", "asset":g.asset, "invert":false, "soft":false,
                    "numerator":255 * step_ms, "denominator":duration_ms, "step_ms":step_ms
                })
            }
        };
        Ok((
            duration_ms,
            json!({"op":"transition","transition":{"effect":effect,"duration_ms":duration_ms}}),
        ))
    }
    pub(super) fn restore(
        &self,
        canvas: [u32; 2],
        layers: &mut Vec<serde_json::Value>,
        ui: &mut Vec<serde_json::Value>,
    ) -> Result<()> {
        layers.extend(self.slots.iter().map(|(&slot, g)| self.put(slot, g)));
        if let Some(atlas) = self.grid_atlas {
            self.grid_commands(atlas, &self.grid_cells, &self.enabled, canvas, layers, ui)?;
            if let Some(rect) = self.hover.and_then(|i| self.previews[i]) {
                layers.push(self.sprite(atlas, rect, PREVIEW, None, false, false)?.0);
            }
        }
        Ok(())
    }
    pub(super) fn clear(
        &self,
        layers: &mut Vec<serde_json::Value>,
        ui: &mut Vec<serde_json::Value>,
    ) {
        layers.extend(self.slots.keys().map(|s| json!({"op":"remove","id":s+2})));
        if self.grid_atlas.is_some() {
            layers.extend(self.grid_remove());
            ui.push(json!({"op":"remove","id":GRID}));
        }
    }
    pub(super) fn create_menu(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        canvas: [u32; 2],
        s: strings::View<'_>,
        args: &[Operand],
        extended: bool,
    ) -> Result<()> {
        ensure!(self.enabled.is_empty(), "SNX menu already active");
        let [Object(atlas), audio @ .., Int(count)] = args else {
            bail!("invalid SNX menu header")
        };
        ensure!(
            audio.len() >= 11 && *count as usize == audio.len() + 1,
            "invalid SNX menu length"
        );
        self.check_slot(*atlas)?;
        let sounds = hud::Sounds::parse(s, &audio[..4])?;
        let cells = &audio[4..];
        let width = if extended { 13 } else { 7 };
        ensure!(cells.len() % width == 0, "partial SNX cell");
        let mut previews = Vec::new();
        let mut all = Vec::new();
        let mut enabled = Vec::new();
        for v in cells.chunks_exact(width) {
            let (cell, active, preview) = parse_cell(v)?;
            if let Some(rect) = preview {
                self.sprite(*atlas, rect, PREVIEW, None, false, false)?;
            }
            previews.push(preview);
            all.push(cell);
            enabled.push(active);
        }
        let mut layers = vec![json!({"op":"set_visible","id":atlas+2,"visible":false})];
        let mut ui = Vec::new();
        self.grid_commands(*atlas, &all, &enabled, canvas, &mut layers, &mut ui)?;
        submit(h, id, json!({"layers":layers,"ui":ui}))?;
        self.previews = previews;
        self.grid_atlas = Some(*atlas);
        self.enabled = enabled;
        self.grid_cells = all;
        self.grid_audio = Some(sounds);
        Ok(())
    }
    fn grid_commands(
        &self,
        atlas: u32,
        cells: &[[u32; 6]],
        enabled: &[bool],
        canvas: [u32; 2],
        layers: &mut Vec<serde_json::Value>,
        ui: &mut Vec<serde_json::Value>,
    ) -> Result<()> {
        ensure!(
            enabled.iter().any(|&active| active),
            "SNX grid has no active cells"
        );
        ui.push(json!({"op":"put","widget":{"id":GRID,"rect":[0,0,canvas[0],canvas[1]],"kind":"panel","interaction_only":true,"modal":true}}));
        for (i, &cell) in cells.iter().enumerate() {
            let key = GRID + 1 + i as u32;
            let (layer, widget) = self.sprite(
                atlas,
                cell,
                key,
                Some(GRID),
                enabled[i],
                self.hover == Some(i),
            )?;
            layers.push(layer);
            // Keep disabled cells visible. Some are noninteractive number
            // displays updated by SYS 71.
            if enabled[i] {
                ui.push(widget);
            }
        }
        Ok(())
    }
    pub(super) fn sprite(
        &self,
        atlas: u32,
        cell: [u32; 6],
        key: u32,
        parent: Option<u32>,
        enabled: bool,
        hovered: bool,
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        let [x, y, sx, sy, w, h] = cell;
        let (asset, [sw, sh]) = self.atlas(atlas).context("SNX missing atlas")?;
        ensure!(
            w > 0 && h > 0 && sx <= sw && sy <= sh && w <= sw - sx && h <= sh - sy,
            "SNX sprite outside atlas"
        );
        // A native button names the leftmost frame. The next two columns
        // are idle and highlighted. Single-frame cells keep the base UV.
        let frame = if !enabled {
            0
        } else if hovered {
            2
        } else {
            1
        };
        let sx = w
            .checked_mul(frame)
            .and_then(|shift| sx.checked_add(shift))
            .filter(|&left| left <= sw - w)
            .unwrap_or(sx);
        let rect = [x as i32, y as i32, w as i32, h as i32];
        let uv = [
            sx as f32 / sw as f32,
            sy as f32 / sh as f32,
            (sx + w) as f32 / sw as f32,
            (sy + h) as f32 / sh as f32,
        ];
        Ok((
            json!({"op":"put","layer":{"id":key,"order":[2,key],"rect":rect,"uv":uv,"filter":self.filter(atlas),"paint":{"kind":"image","asset":asset,"tint":[255,255,255,255]}}}),
            json!({"op":"put","widget":{"id":key,"kind":"button","parent":parent,"enabled":enabled,"interaction_only":true,"rect":rect,"activate_on_press":true}}),
        ))
    }
    pub(super) fn update_cell(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        index: u32,
        args: &[Operand],
    ) -> Result<()> {
        let (cell, active, preview) = parse_cell(args)?;
        let old = *self.enabled.get(index as usize).context("SNX grid index")?;
        let key = GRID + 1 + index;
        let (layer, widget) = self.sprite(
            self.grid_atlas.context("SNX menu closed")?,
            cell,
            key,
            Some(GRID),
            active,
            false,
        )?;
        let ui = if active {
            vec![widget]
        } else if old {
            vec![json!({"op":"remove","id":key})]
        } else {
            vec![]
        };
        let mut layers = vec![layer];
        if let Some(rect) = preview {
            self.sprite(self.grid_atlas.unwrap(), rect, PREVIEW, None, false, false)?;
        }
        if self.hover == Some(index as usize) && self.previews[index as usize].is_some() {
            layers.push(json!({"op":"remove","id":PREVIEW}));
        }
        submit(h, id, json!({"layers":layers,"ui":ui}))?;
        if self.hover == Some(index as usize) {
            self.hover = None;
        }
        self.previews[index as usize] = preview;
        self.enabled[index as usize] = active;
        self.grid_cells[index as usize] = cell;
        Ok(())
    }
    fn grid_remove(&self) -> Vec<serde_json::Value> {
        let mut out: Vec<_> = (0..self.enabled.len())
            .map(|i| json!({"op":"remove","id":GRID+1+i as u32}))
            .collect();
        if self.hover.is_some_and(|i| self.previews[i].is_some()) {
            out.push(json!({"op":"remove","id":PREVIEW}));
        }
        out
    }
    pub(super) fn check_menu(&self) -> Result<()> {
        ensure!(self.enabled.iter().any(|x| *x), "no active SNX menu");
        Ok(())
    }
    pub(super) fn remove_menu(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        ensure!(self.grid_atlas.is_some(), "no SNX menu");
        submit(
            h,
            id,
            json!({"layers":self.grid_remove(),"ui":[{"op":"remove","id":GRID}]}),
        )?;
        self.enabled.clear();
        self.grid_cells.clear();
        self.grid_atlas = None;
        self.grid_audio = None;
        self.previews.clear();
        self.hover = None;
        Ok(())
    }
    pub(super) fn selection(
        &self,
        h: &mut dyn HostServices,
        id: ClientId,
    ) -> Result<Option<hud::Event>> {
        self.check_menu()?;
        hud::event(h, id, GRID, |i| self.enabled.get(i) == Some(&true))
    }
}

// The second six-value rectangle in SYS 107/110 is a preview on the same
// atlas. Action-only cells use the sentinel size (-1,-1).
const PREVIEW: u32 = GRID + 0x400;
fn parse_cell(args: &[Operand]) -> Result<([u32; 6], bool, Option<[u32; 6]>)> {
    let [x, y, sx, sy, w, h, dx, dy, u, v, pw, ph, enabled] = args else {
        let (rect, enabled) = hud::cell(args)?;
        return Ok((rect, enabled, None));
    };
    let (rect, active) = hud::cell(&[*x, *y, *sx, *sy, *w, *h, *enabled])?;
    let size = [pw.int()?, ph.int()?];
    let preview = if size == [u32::MAX; 2] {
        None
    } else {
        Some([dx.int()?, dy.int()?, u.int()?, v.int()?, size[0], size[1]])
    };
    Ok((rect, active, preview))
}

impl Vm {
    pub(super) fn grid_hover(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let g = &mut self.state.graphics;
        let cue = g.grid_audio.as_ref().and_then(|s| s.hover.clone());
        let mut next = None;
        for (i, &active) in g.enabled.iter().enumerate() {
            if !active {
                continue;
            }
            let data = h.query_engine(
                self.id,
                crysirror_core::service::EngineQuery::UiInteraction(GRID + 1 + i as u32),
            )?;
            let status: serde_json::Value = serde_json::from_slice(&data)?;
            if status["hovered"] == true {
                next = Some(i);
                break;
            }
        }
        if next == g.hover {
            return Ok(());
        }
        let command = if let Some(cell) = next.and_then(|i| g.previews[i]) {
            Some(
                g.sprite(
                    g.grid_atlas.context("SNX preview outside menu")?,
                    cell,
                    PREVIEW,
                    None,
                    false,
                    false,
                )?
                .0,
            )
        } else if g.hover.and_then(|i| g.previews[i]).is_some() {
            Some(json!({"op":"remove","id":PREVIEW}))
        } else {
            None
        };
        let mut layers: Vec<_> = command.into_iter().collect();
        for i in [g.hover, next].into_iter().flatten() {
            layers.push(
                g.sprite(
                    g.grid_atlas.context("SNX hover outside menu")?,
                    g.grid_cells[i],
                    GRID + 1 + i as u32,
                    Some(GRID),
                    g.enabled[i],
                    next == Some(i),
                )?
                .0,
            );
        }
        submit(h, self.id, json!({"layers":layers}))?;
        g.hover = next;
        if next.is_some() {
            self.ui_sound(h, cue)?;
        }
        Ok(())
    }
}

#[test]
fn short_rule_wipes_advance_through_the_entire_byte_range() -> Result<()> {
    let mut graphics = Graphics::default();
    graphics.masks.insert(
        0,
        Graphic {
            asset: "rule.png".into(),
            size: [32, 32],
            pos: [0; 2],
            crop: None,
        },
    );
    for (ticks, steps) in [(4, 48), (48, 48), (12, 24), (60, 50)] {
        graphics.steps(steps)?;
        let args = [Int(1), Int(ticks), Object(0), Bool(false), Int(4)];
        let (ms, command) = graphics.transition(&args, true)?;
        let effect = &command["transition"]["effect"];
        let step = effect["step_ms"].as_u64().unwrap();
        let phase = |t: u64| {
            t / step * effect["numerator"].as_u64().unwrap()
                / effect["denominator"].as_u64().unwrap()
        };
        let end = u64::from(ms);
        assert_eq!(phase(0), 0);
        assert!(phase(end - 1) < 255);
        assert!(phase(end - 1) >= 255 * (end - step) / end);
        assert!(phase(end - 1 + step) >= 255);
        assert_eq!(graphics.transition(&args, false)?.0, 0);
    }
    Ok(())
}
