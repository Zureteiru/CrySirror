// SPDX-License-Identifier: MPL-2.0
//! Native texture definitions use retained sublayers. Neither compositing nor
//! image decoding is implemented by the script interpreter.
use super::*;
use crysirror_core::service::EngineQuery;
use crysirror_scene::layer::{LayerSpec, Paint};
use serde_json::Value as Json;
#[derive(Clone, Serialize, Deserialize)]
struct Composite {
    size: [u32; 2],
    layers: Vec<LayerSpec>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Effects {
    composites: BTreeMap<String, Composite>,
    masks: BTreeMap<u32, String>,
    // None detaches on the next scene update, even if an ID was reused.
    #[serde(default)]
    bindings: BTreeMap<u32, Option<(u32, bool)>>,
    automatic: Option<(u32, bool)>,
    linear: Option<bool>,
    quality: BTreeMap<u32, bool>,
    opacity: BTreeMap<u32, u8>,
}
impl Effects {
    pub(super) fn remove(&mut self, id: u32) {
        self.bindings.remove(&id);
        if self.masks.remove(&id).is_some() {
            for binding in self.bindings.values_mut() {
                if binding.is_some_and(|(mask, _)| mask == id) {
                    *binding = None;
                }
            }
        }
        if self.automatic.is_some_and(|(a, _)| a == id) {
            self.automatic = None;
        }
        self.quality.remove(&id);
        self.opacity.remove(&id);
    }
    pub(super) fn clear_texture(&mut self, name: &str) {
        self.composites.remove(name);
    }
    pub(super) fn valid(&self) -> bool {
        // Galleries can register hundreds of frame names. Keep the
        // shared layer budget across all their retained recipes.
        self.bindings.len() <= 1024
            && self.bindings.iter().all(|(id, b)| {
                (10..1034).contains(id)
                    && b.is_none_or(|(m, _)| m != *id && self.masks.contains_key(&m))
            })
            && self.composites.len() <= 1024
            && self
                .composites
                .values()
                .map(|c| c.layers.len())
                .sum::<usize>()
                <= 2048
            && self.composites.values().all(|c| {
                c.size.iter().all(|n| (1..=8192).contains(n))
                    && c.layers
                        .iter()
                        .all(|l| matches!(l.paint, Paint::Image { .. } | Paint::Solid { .. }))
            })
            && self
                .automatic
                .is_none_or(|(id, _)| self.masks.contains_key(&id))
    }
    pub(super) fn lookup(&self, name: &str) -> Option<(Json, [u32; 2])> {
        self.composites.get(name).map(|c| {
            (
                json!({"kind":"snapshot","size":c.size,"layers":c.layers}),
                c.size,
            )
        })
    }
    fn filter(&self, mask: u32, invert: bool) -> Result<Json> {
        let asset = self.masks.get(&mask).context("missing alpha mask")?;
        Ok(
            json!({"asset":asset,"source_space":true,"channel":"alpha","scale":if invert{-1.0}else{1.0},"offset":if invert{255}else{0},"preserve_source_alpha":true}),
        )
    }
    pub(super) fn prepare(
        &self,
        h: &mut dyn HostServices,
        c: ClientId,
        layer: &mut Json,
    ) -> Result<()> {
        if layer["paint"]["kind"] == "image" {
            if let Some(linear) = self.linear {
                layer["sampling"] = json!({"linear":linear});
            }
            if let Some((id, invert)) = self.automatic {
                let mask = objects::read(h, c, id)?;
                ensure!(
                    layer["rect"][0].as_f64() == Some(mask.rect[0] as f64)
                        && layer["rect"][1].as_f64() == Some(mask.rect[1] as f64),
                    "automatic mask requires aligned source origins"
                );
                layer["filter"] = json!({"mask":self.filter(id,invert)?});
            }
        }
        Ok(())
    }
}
fn nine(asset: &str, size: [u32; 2], bounds: [u32; 4], dest: [u32; 2]) -> Result<Json> {
    let [x1, x2, y1, y2] = bounds;
    let [w, h] = size;
    ensure!(
        x1 < x2 && x2 <= w && y1 < y2 && y2 <= h && dest.iter().all(|n| (1..=8192).contains(n)),
        "invalid ninecg bounds"
    );
    let caps = [x1, y1, w - x2, h - y2].map(|n| n as f32);
    let size = size.map(|n| n as f32);
    let layers=crysirror_image::nine_slice::slices(size,caps,dest.map(|n|n as f32)).into_iter().enumerate().map(|(i,p)|{
        let [x,y,w,h]=p.src;
        json!({"id":i+1,"parent":(i>0).then_some(1),"order":[0,i+1],"rect":p.dst,"uv":[x/size[0],y/size[1],(x+w)/size[0],(y+h)/size[1]],"paint":{"kind":"image","asset":asset}})
    }).collect::<Vec<_>>();
    Ok(json!({"kind":"snapshot","size":dest,"layers":layers}))
}
impl Player {
    // The host samples motion before the VM tick. Compose in target-local
    // pixels so the mask affects only its coverage and keeps its own pivot.
    pub(super) fn poll_masks(&mut self, h: &mut dyn HostServices) -> Result<()> {
        use crysirror_scene::layer::Blend;
        let mut ops = Vec::new();
        for (&id, &binding) in &self.s.effects.bindings {
            let layer = objects::read(h, self.id, id)?;
            let (original, previous) = match &layer.paint {
                Paint::Image { .. } => (&layer.paint, None),
                Paint::Snapshot { layers, .. }
                    if layers.len() == 2
                        && matches!(
                            layers[1].blend,
                            Blend::DestinationIn | Blend::DestinationOut
                        ) =>
                {
                    (&layers[0].paint, Some(&layers[1]))
                }
                _ => bail!("mask requires a bitmap"),
            };
            let Some((m, invert)) = binding else {
                if previous.is_some() {
                    ops.push(json!({"op":"set_paint","id":id,"paint":original}));
                }
                continue;
            };
            let source = objects::read(h, self.id, m)?;
            let [x, y, w, height] = layer.rect;
            ensure!(
                [w, height]
                    .iter()
                    .all(|v| (1.0..=8192.).contains(v) && v.fract() == 0.),
                "invalid mask target dimensions"
            );
            let [mx, my, mw, mh] = source.rect;
            let rect = [mx - x, my - y, mw, mh];
            let mut transform = source.transform;
            transform.z = 0.;
            let blend = if invert {
                Blend::DestinationOut
            } else {
                Blend::DestinationIn
            };
            if previous.is_some_and(|old|old.rect==rect && old.transform==transform && old.blend==blend && matches!(&old.paint,Paint::Image{asset,..} if asset==&self.s.effects.masks[&m])) {
                continue
            }
            let size = [w as u32, height as u32];
            let paint = json!({"kind":"snapshot","size":size,"layers":[
                {"id":1,"rect":[0,0,w,height],"paint":original,"sampling":layer.sampling},
                {"id":2,"parent":1,"order":[0,1],"rect":rect,"transform":transform,"paint":source.paint,"blend":blend,"sampling":source.sampling}
            ]});
            ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        self.s.effects.bindings.retain(|_, v| v.is_some());
        Ok(())
    }
    pub(super) fn effect(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
        hidden: bool,
        sync: bool,
    ) -> Result<()> {
        let mut ops = Vec::new();
        let lookup = |k: &str| {
            self.s
                .pictures
                .get(k)
                .map(|p| p.id)
                .with_context(|| format!("unknown picture {k}"))
        };
        match (op, a) {
            ("textureCreate", [name, base, items @ ..])
                if !items.is_empty() && items.len() % 3 == 0 =>
            {
                ensure!(name.len() <= 256, "texture name");
                let mut layers = Vec::new();
                let mut add = |file: &str, x: &str, y: &str| -> Result<[u32; 2]> {
                    let x = self.s.evaluate(h, self.id, self.dict.as_deref(), x)?;
                    let y = self.s.evaluate(h, self.id, self.dict.as_deref(), y)?;
                    ensure!(
                        !self.s.effects.composites.contains_key(file),
                        "nested texture composition"
                    );
                    let (paint, [w, height]) = self.s.image(h, self.id, file)?;
                    let id = layers.len() + 1;
                    layers.push(serde_json::from_value(
                        json!({"id":id,"parent":(id>1).then_some(1),"order":[0,id],"rect":[x,y,w,height],"paint":paint}),
                    )?);
                    Ok([w, height])
                };
                let size = add(base, "0", "0")?;
                for v in items.chunks_exact(3) {
                    add(v[0], v[1], v[2])?;
                }
                self.s.textures.remove(*name);
                self.s
                    .effects
                    .composites
                    .insert(name.to_string(), Composite { size, layers });
                ensure!(self.s.effects.valid(), "composite limits");
            }
            (
                "ninecg",
                [name, file, x, y, r, x1, x2, y1, y2, w, height]
                | [name, file, x, y, r, x1, x2, y1, y2, w, height, "0"],
            ) => {
                let asset = path("Images", file)?;
                let size = h.image_size(self.id, &asset)?;
                let dest = [w.parse()?, height.parse()?];
                let paint = nine(
                    &asset,
                    size,
                    [x1.parse()?, x2.parse()?, y1.parse()?, y2.parse()?],
                    dest,
                )?;
                self.picture(h, "empty", &[name, x, y, r], hidden, false)?;
                let id = self.s.pictures[*name].id;
                ops.push(json!({"op":"set_rect","id":id,"rect":[x.parse::<i32>()?,y.parse::<i32>()?,dest[0],dest[1]]}));
                ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
            }
            ("mask", [name, file, _, _, _] | [name, file, _, _, _, "表示画像"]) => {
                let asset = path("Images", file)?;
                ensure!(
                    !self.s.textures.contains_key(*file)
                        && !self.s.effects.composites.contains_key(*file),
                    "mask requires an image asset"
                );
                self.picture(h, "cg", &a[..5], hidden || a.len() == 5, false)?;
                let id = self.s.pictures[*name].id;
                self.s.effects.masks.insert(id, asset);
            }
            ("autoApplyMask" | "autoApplyMask2", ["false"]) => self.s.effects.automatic = None,
            ("autoApplyMask" | "autoApplyMask2", ["true", name]) => {
                let id = lookup(name)?;
                ensure!(self.s.effects.masks.contains_key(&id), "not a mask");
                self.s.effects.automatic = Some((id, op.ends_with('2')));
            }
            ("applyMask" | "applyMask2", args) => {
                let (args, scope) = objects::ScreenScope::split(args, self.dict.as_deref());
                let (mask, names) = args.split_last().context("missing mask")?;
                ensure!(!names.is_empty(), "missing mask target");
                let m = lookup(mask)?;
                ensure!(self.s.effects.masks.contains_key(&m), "not a mask");
                for name in names
                    .iter()
                    .flat_map(|s| s.split(','))
                    .filter(|s| !s.is_empty())
                {
                    let pattern = objects::pattern_regex(name)?;
                    for (k, p) in &self.s.pictures {
                        if pattern.is_match(k)
                            && self.s.shaders.in_scope(p.id, &self.s.spaces, scope)
                        {
                            ensure!(
                                !self.s.effects.masks.contains_key(&p.id)
                                    && !self.s.videos.contains_key(&p.id),
                                "mask requires a static picture"
                            );
                            self.s
                                .effects
                                .bindings
                                .insert(p.id, Some((m, op.ends_with('2'))));
                        }
                    }
                }
                self.poll_masks(h)?;
            }
            ("imageDefaultQuality", ["0" | "1"]) | ("imageQuality", [_, "0" | "1"]) => {
                let linear = a.last() == Some(&"1");
                let ids = if op == "imageQuality" {
                    let id = lookup(a[0])?;
                    self.s.effects.quality.insert(id, linear);
                    vec![id]
                } else {
                    self.s.effects.linear = Some(linear);
                    self.s
                        .pictures
                        .values()
                        .map(|p| p.id)
                        .filter(|id| !self.s.effects.quality.contains_key(id))
                        .collect()
                };
                for id in ids {
                    let mut layer = objects::read(h, self.id, id)?;
                    if !matches!(layer.paint, Paint::Image { .. }) {
                        ensure!(op == "imageDefaultQuality", "quality needs a bitmap");
                        continue;
                    }
                    if layer.sampling.linear != linear {
                        let status: Json = serde_json::from_slice(
                            &h.query_engine(self.id, EngineQuery::LayerMotion(id))?,
                        )?;
                        ensure!(
                            status["complete"] == true,
                            "cannot replace image sampling during motion"
                        );
                        layer.sampling.linear = linear;
                        ops.push(json!({"op":"put","layer":layer}));
                    }
                }
            }
            ("screenIn" | "screenOut", [] | [_]) => {
                let duration = a
                    .first()
                    .map(|v| v.parse::<u64>())
                    .transpose()?
                    .unwrap_or(0);
                let mut ids = self
                    .s
                    .pictures
                    .values()
                    .map(|p| p.id)
                    .chain(self.s.choices.layer_ids())
                    .collect::<Vec<_>>();
                if self.s.window_visible {
                    ids.push(1);
                }
                if self.s.text_visible {
                    ids.push(2);
                }
                for id in ids {
                    if objects::read(h, self.id, id)?.parent.is_some() {
                        continue;
                    }
                    let to = if op == "screenOut" {
                        let opacity = objects::read(h, self.id, id)?.opacity;
                        self.s.effects.opacity.entry(id).or_insert(opacity);
                        0
                    } else {
                        self.s.effects.opacity.remove(&id).unwrap_or(255)
                    };
                    ops.push(json!({"op":"begin_motion","id":id,"track":{"property":"opacity","to":to,"duration":duration}}));
                }
                if sync && duration > 0 {
                    self.s.wait = Some(h.now_ms().saturating_add(duration));
                }
            }
            _ => bail!("unsupported {op} operands"),
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        Ok(())
    }
}
#[test]
fn ninecg_host_geometry() -> Result<()> {
    let paint = nine("Images/frame.png", [100, 90], [20, 80, 10, 80], [320, 180])?;
    assert_eq!(paint["layers"][4]["rect"], json!([20., 10., 280., 160.]));
    let mut system = crysirror_scene::layer::LayerSystem::default();
    system.apply_batch(
        ClientId(1),
        &[serde_json::from_value(
            json!({"op":"put","layer":{"id":3,"rect":[1,2,320,180],"paint":paint}}),
        )?],
    )?;
    assert!(nine("a", [1, 2], [3, 2, 0, 1], [100, 100]).is_err());
    Ok(())
}
