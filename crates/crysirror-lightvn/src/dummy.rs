// SPDX-License-Identifier: MPL-2.0
//! Light.vn authoring command. The host renders the labels on a detached
//! canvas and the export worker writes only in the client save namespace.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};

pub(super) enum Output {
    Render(VfsPath, [u32; 2], ImageJob),
    Write(Task<()>),
}

fn output(name: &str) -> Result<VfsPath> {
    let name = name.replace('\\', "/");
    ensure!(
        !name.is_empty() && !name.ends_with('/'),
        "missing dummy image name"
    );
    let suffix = if name.to_ascii_lowercase().ends_with(".png") {
        ""
    } else {
        ".png"
    };
    let path = format!("DummyCG/{name}{suffix}");
    let out = VfsPath::new(Mount::Save, &path)?;
    ensure!(out.relative() == path, "invalid dummy image name");
    Ok(out)
}

fn labels(size: [u32; 2], font: &str, lines: &[&str]) -> Result<Vec<u8>> {
    let [w, height] = size;
    ensure!(
        (1..=4096).contains(&w) && (1..=4096).contains(&height),
        "invalid dummy image dimensions"
    );
    ensure!(
        (1..=32).contains(&lines.len()) && lines.iter().all(|s| s.len() <= 1024),
        "invalid dummy labels"
    );
    let row = height / (lines.len() as u32 + 1);
    let px = (row * 2 / 3).clamp(8, 36);
    let mut commands = vec![json!({"op":"put","layer":{
        "id":1,"rect":[0,0,w,height],"paint":{"kind":"solid","color":[76,92,110,255]}
    }})];
    for (i, line) in lines.iter().enumerate() {
        commands.push(json!({"op":"put","layer":{
            "id":i+2,"order":[1,i],"rect":[w/16,(i as u32+1)*row,w-w/16,row.max(1)],
            "paint":{"kind":"text","color":[255,255,255,255],"font":font,"size":px,"text":line}
        }}));
    }
    Ok(serde_json::to_vec(&commands)?)
}

impl Player {
    pub(super) fn dummy_cg(&mut self, h: &mut dyn HostServices, args: &[&str]) -> Result<()> {
        let [name, face, w, height, lines @ ..] = args else {
            bail!("missing createDummyCG arguments")
        };
        let out = output(name)?;
        let size = [w.parse()?, height.parse()?];
        let alias;
        let font = if fonts::is_font(face) {
            let Some(font) = self.request_font(h, face, Some(("createDummyCG", args, false)))?
            else {
                return Ok(());
            };
            alias = font;
            alias.as_str()
        } else {
            *face
        };
        let commands = labels(size, font, lines)?;
        let job = h.begin_detached_layers_image(self.id, size, [i32::MAX; 2], &commands)?;
        self.pending = Some(platform::Pending::Dummy(Output::Render(out, size, job)));
        Ok(())
    }

    pub(super) fn poll_dummy(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(platform::Pending::Dummy(job)) = self.pending.as_mut() else {
            unreachable!()
        };
        match job {
            Output::Render(path, size, job) => match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(err) => bail!("createDummyCG: {err}"),
                ImageProcessState::Ready(image) => {
                    ensure!(
                        image.client() == self.id && image.size() == *size,
                        "invalid dummy canvas receipt"
                    );
                    let storage = h.storage(self.id)?;
                    let path = path.clone();
                    let [w, height] = *size;
                    self.pending = Some(platform::Pending::Dummy(Output::Write(self.pool.spawn(
                        move |token| {
                            token.check()?;
                            let png = crysirror_image::encode_png_pixels(w, height, &image.rgba())?;
                            token.check()?;
                            Ok(storage.write_atomic(&path, &png)?)
                        },
                    )?)));
                    return Ok(false);
                }
            },
            Output::Write(task) => {
                if task.poll_owner()?.is_none() {
                    return Ok(false);
                }
            }
        }
        self.pending = None;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authoring_labels_use_detached_layers_and_scoped_png_paths() -> Result<()> {
        let data = labels([250, 450], "default", &["Name", "Pose", "Outfit"])?;
        let commands: Vec<crysirror_scene::layer::LayerCommand> = serde_json::from_slice(&data)?;
        assert_eq!(commands.len(), 4);
        assert_eq!(output(r"poses\test")?.relative(), "DummyCG/poses/test.png");
        assert!(output("../catalog").is_err());
        assert!(labels([9000, 200], "default", &["X"]).is_err());
        Ok(())
    }
}
