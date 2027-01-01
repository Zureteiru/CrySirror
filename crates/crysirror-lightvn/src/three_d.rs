// SPDX-License-Identifier: MPL-2.0
//! Config/Commands.xml image commands. Native r is one hundred depth units.
//! Scene geometry keeps its authored materials; lightApply selects receivers.
use super::*;
use crysirror_asset::{interchange::glb, shapes::box_geometry};
use serde_json::Value;
const SKY: u32 = 20000;
#[derive(Clone, Serialize, Deserialize)]
struct Object {
    id: u32,
    position: [f32; 3],
    asset: Option<String>,
    lit: bool,
    hidden: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Scene {
    objects: BTreeMap<String, Object>,
    enabled: bool,
    sky: Option<String>,
    sky_hidden: bool,
    #[serde(skip)]
    last: Option<Value>,
}
fn sky_model(images: Vec<(Vec<u8>, &'static str)>) -> Result<Vec<u8>> {
    ensure!(images.len() == 6, "six Light.vn sky images required");
    let mut doc = glb::Document {
        images,
        generator: "CrySirror".into(),
        ..Default::default()
    };
    for i in 0..6 {
        let mut material = crysirror_asset::pbr::PbrMaterial::default();
        material.unlit = true;
        material.double_sided = true;
        material.base_color_texture = Some(i);
        doc.materials.push(glb::Material {
            engine: Some(material),
            base_color_texture: Some(i),
            double_sided: true,
            ..Default::default()
        });
    }
    // Native top, bottom, front, back, left, right to +X,-X,+Y,-Y,+Z,-Z.
    let mut shape = box_geometry(100000., 100000., 100000., [1.; 3]);
    for uv in &mut shape.uvs {
        uv[0] = 1. - uv[0]
    }
    doc.meshes.push((
        "sky".into(),
        shape.to_primitives(&[5, 4, 0, 1, 3, 2].map(Some)),
    ));
    let mut node = glb::Node::named("sky");
    node.mesh = Some(0);
    doc.nodes.push(node);
    doc.roots.push(0);
    doc.to_glb()
}
impl Scene {
    pub(super) fn validate(&self) -> Result<()> {
        let mut ids = std::collections::BTreeSet::new();
        for (name, o) in &self.objects {
            ensure!(
                !name.is_empty()
                    && name.len() <= 128
                    && (SKY + 1..=SKY + 256).contains(&o.id)
                    && ids.insert(o.id)
                    && o.position.iter().all(|n| n.is_finite()),
                "invalid Light.vn scene object"
            );
            if let Some(file) = &o.asset {
                ensure!(
                    VfsPath::new(Mount::Asset, file)?.relative() == file,
                    "invalid model path"
                )
            }
        }
        if let Some(s) = &self.sky {
            ensure!(
                s.starts_with("__crysirror/20000-")
                    && VfsPath::new(Mount::Asset, s)?.relative() == s,
                "invalid sky path"
            );
        }
        Ok(())
    }
    fn spawn(&self, name: &str) -> Value {
        let o = &self.objects[name];
        let mut entity = json!({"name":name,"id":o.id,"visible":!o.hidden,"transform":{"translation":o.position}});
        if let Some(asset) = &o.asset {
            entity["geometry"] = json!({"kind":"scene","asset":asset});
            entity["light_layers"] = if o.lit { json!([1, 1]) } else { json!([2, 2]) };
        } else {
            entity["light"] = json!({"enabled":self.enabled&&!o.hidden,"range":100.});
            entity["light_layers"] = json!([1, 1]);
        }
        json!({"op":"spawn","entity":entity})
    }
}
impl Player {
    fn world(&self, h: &mut dyn HostServices, ops: Vec<Value>) -> Result<()> {
        if !ops.is_empty() {
            h.submit_engine(self.id, 1, &serde_json::to_vec(&json!({"world":ops}))?)?;
        }
        Ok(())
    }
    fn camera_data(&self) -> Value {
        let lens = self.s.camera.lens(self.c.canvas.map(|v| v as f32 / 2.));
        json!({"op":"set_camera","camera":{"eye":lens.camera_eye,"target":lens.camera_target,"up":lens.camera_up,"near":0.1,"far":120000.,"fov_y_degrees":lens.camera_view_angle_deg}})
    }
    pub(super) fn camera_three_d(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let s = &self.s.three_d;
        if s.objects.is_empty() && s.sky.is_none() {
            return Ok(());
        }
        let camera = self.camera_data();
        if s.last.as_ref() == Some(&camera) {
            return Ok(());
        }
        let mut ops = vec![camera.clone()];
        if s.sky.is_some() {
            ops.push(json!({"op":"set_transform","id":SKY,"transform":{"translation":camera["camera"]["eye"]}}));
        }
        self.world(h, ops)?;
        self.s.three_d.last = Some(camera);
        Ok(())
    }
    pub(super) fn clear_three_d(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let s = &self.s.three_d;
        let mut ops: Vec<_> = s
            .objects
            .values()
            .map(|o| json!({"op":"despawn","id":o.id}))
            .collect();
        if s.sky.is_some() {
            ops.push(json!({"op":"despawn","id":SKY}));
        }
        self.world(h, ops)?;
        if let Some(p) = &s.sky {
            h.release_model(self.id, &VfsPath::new(Mount::Asset, p)?)?;
        }
        self.s.three_d = Scene::default();
        Ok(())
    }
    pub(super) fn poll_sky(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(platform::Pending::Sky(job)) = &mut self.pending else {
            bail!("no pending sky")
        };
        let Some(bytes) = job.poll_owner()? else {
            return Ok(false);
        };
        self.pending = None;
        let path = h.upload_model(self.id, SKY, &bytes)?;
        let old = self.s.three_d.sky.as_deref();
        let camera = self.camera_data();
        let mut ops = vec![camera.clone()];
        if old.is_some() {
            ops.push(json!({"op":"despawn","id":SKY}));
        }
        ops.push(json!({"op":"spawn","entity":{"id":SKY,"name":"sky","visible":!self.s.three_d.sky_hidden,"geometry":{"kind":"scene","asset":path.relative()},"transform":{"translation":camera["camera"]["eye"]}}}));
        if let Err(e) = self.world(h, ops) {
            if old != Some(path.relative()) {
                h.release_model(self.id, &path)?;
            }
            return Err(e);
        }
        if let Some(p) = old
            && p != path.relative()
        {
            h.release_model(self.id, &VfsPath::new(Mount::Asset, p)?)?;
        }
        self.s.three_d.sky = Some(path.relative().into());
        self.s.three_d.last = Some(camera);
        Ok(true)
    }
    pub(super) fn three_d_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        hidden: bool,
    ) -> Result<bool> {
        if !matches!(op, "sky" | "model" | "light" | "lightMode" | "lightApply") {
            return Ok(false);
        }
        let mut s = self.s.three_d.clone();
        let mut ops = vec![];
        let mut num = |v: &str| -> Result<f32> {
            Ok(self.s.evaluate(h, self.id, self.dict.as_deref(), v)? as f32)
        };
        match (op, args) {
            ("sky", faces) if faces.len() == 6 => {
                let names = faces
                    .iter()
                    .map(|f| path("Images", f))
                    .collect::<Result<Vec<_>>>()?;
                let fs = h.storage(self.id)?;
                self.pending = Some(platform::Pending::Sky(self.pool.spawn(move |token| {
                    let mut images = vec![];
                    let mut remaining = 64u64 << 20;
                    for file in names {
                        token.check()?;
                        let reader = fs.open_asset(&VfsPath::new(Mount::Asset, &file)?)?;
                        let data = crysirror_resource::io::read_all_checked(
                            reader.as_ref(),
                            remaining.min(16 << 20),
                            &|| token.check(),
                        )?;
                        remaining -= data.len() as u64;
                        let mime = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                            "image/png"
                        } else if data.starts_with(&[255, 216, 255]) {
                            "image/jpeg"
                        } else {
                            bail!("unsupported sky image format")
                        };
                        images.push((data, mime));
                    }
                    sky_model(images)
                })?));
                self.s.three_d.sky_hidden = hidden;
                return Ok(true);
            }
            ("lightMode", [v]) => {
                s.enabled = match *v {
                    "0" => false,
                    "1" => true,
                    _ => bail!("unsupported light mode"),
                };
                for o in s.objects.values().filter(|o| o.asset.is_none()) {
                    ops.push(json!({"op":"set_light","id":o.id,"light":{"enabled":s.enabled&&!o.hidden,"range":100.}}));
                }
            }
            ("lightApply", [targets @ .., flag]) if !targets.is_empty() => {
                let lit = match *flag {
                    "true" => true,
                    "false" => false,
                    _ => bail!("invalid lightApply flag"),
                };
                for name in targets {
                    let o = s
                        .objects
                        .get_mut(*name)
                        .context("lightApply requires a 3D model")?;
                    ensure!(o.asset.is_some(), "expected a model");
                    if o.lit == lit {
                        continue;
                    }
                    o.lit = lit;
                    ops.push(json!({"op":"despawn","id":o.id}));
                    ops.push(s.spawn(name));
                }
            }
            ("model" | "light", [name, rest @ ..]) => {
                let (file, params) = if op == "model" {
                    let (file, p) = rest.split_first().context("missing model file")?;
                    (Some(*file), p)
                } else {
                    (None, rest)
                };
                let [x, y, r] = params else {
                    bail!("unsupported 3D camera attachment or coordinates")
                };
                let position = [num(x)?, num(y)?, num(r)? * 100.];
                let asset = if let Some(file) = file {
                    ensure!(
                        file.to_ascii_lowercase().ends_with(".glb")
                            || file.to_ascii_lowercase().ends_with(".gltf"),
                        "unsupported model format"
                    );
                    let fs = h.storage(self.id)?;
                    let p = path("Models", file)?;
                    let p = if fs.exists(&VfsPath::new(Mount::Asset, &p)?) {
                        p
                    } else {
                        path("Images", file)?
                    };
                    ensure!(
                        fs.exists(&VfsPath::new(Mount::Asset, &p)?),
                        "missing model {file}"
                    );
                    Some(p)
                } else {
                    None
                };
                let id = if let Some(old) = s.objects.get(*name) {
                    ops.push(json!({"op":"despawn","id":old.id}));
                    old.id
                } else {
                    SKY + 1 + s.objects.len() as u32
                };
                s.objects.insert(
                    name.to_string(),
                    Object {
                        id,
                        asset,
                        position,
                        hidden,
                        lit: true,
                    },
                );
                ops.push(self.camera_data());
                ops.push(s.spawn(name));
            }
            _ => bail!("invalid {op} operands"),
        }
        s.validate()?;
        self.world(h, ops)?;
        self.s.three_d = s;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn six_face_sky_uses_native_image_order() -> Result<()> {
        let img = crysirror_image::encode_png_pixels(1, 1, &[127, 128, 129, 255])?;
        assert!(sky_model(vec![(img.clone(), "image/png"); 5]).is_err());
        let glb = sky_model(vec![(img, "image/png"); 6])?;
        let n = u32::from_le_bytes(glb[12..16].try_into()?) as usize;
        let doc: Value = serde_json::from_slice(&glb[20..20 + n])?;
        let faces = doc["meshes"][0]["primitives"].as_array().unwrap();
        let order: Vec<_> = faces
            .iter()
            .map(|p| p["material"].as_u64().unwrap())
            .collect();
        assert_eq!(order, [5, 4, 0, 1, 3, 2]);
        Ok(())
    }
    #[test]
    fn receiver_masks_preserve_model_and_point_light() -> Result<()> {
        let mut s = Scene {
            enabled: true,
            ..Default::default()
        };
        for (i, name) in ["lamp", "mesh"].into_iter().enumerate() {
            s.objects.insert(
                name.into(),
                Object {
                    id: SKY + 1 + i as u32,
                    position: [2., 1., 0.],
                    asset: (i == 1).then(|| "Models/a.glb".into()),
                    lit: false,
                    hidden: false,
                },
            );
        }
        s.validate()?;
        let ops = [s.spawn("lamp"), s.spawn("mesh")];
        assert_eq!(ops[0]["entity"]["light"]["enabled"], true);
        assert_eq!(ops[1]["entity"]["light_layers"], json!([2, 2]));
        assert_eq!(ops[1]["entity"]["geometry"]["asset"], "Models/a.glb");
        let mut world = crysirror_scene::World::default();
        let commands: Vec<crysirror_scene::WorldCommand> = serde_json::from_value(json!(ops))?;
        world.apply_batch(ClientId(1), &commands)?;
        world.validate()
    }
}
