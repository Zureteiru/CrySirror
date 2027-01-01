// SPDX-License-Identifier: MPL-2.0
//! GL storage is separate from game assets and the slot table. Every generated
//! thumbnail uses a private Save path. A script cannot pass a filesystem path
//! to the range-delete handler.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState, ImageResource};
use vm::Value;

fn path(value: &Value) -> Result<VfsPath> {
    let key = match value {
        Value::Int(n) if *n >= 0 => n.to_string(),
        Value::Text(s)
            if s.len() <= 96
                && !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) =>
        {
            format!("name-{s}")
        }
        _ => bail!("invalid Bruns storage key"),
    };
    Ok(VfsPath::new(
        Mount::Save,
        &format!("bruns-a3-capture-{key}.png"),
    )?)
}
pub(crate) enum Capture {
    Rendering(ImageJob, VfsPath, [i32; 2]),
    Modifying(ImageJob, i32, i32),
    Upload(i32, Task<crysirror_core::image_processing::RgbaImage>),
    Writing(Task<()>),
    Reading(Task<Vec<u8>>, Vec<Value>),
}
fn encode(image: &dyn ImageResource, [w, h]: [i32; 2]) -> Result<Vec<u8>> {
    use crysirror_image::{
        ImageSurface,
        composition::{FloatBlend, FloatDraw, FloatSampling, ImageView},
        encode_png_pixels, rgba_len,
    };
    let [width, height] = image.size();
    let pixels = image.rgba();
    let source = ImageView {
        width,
        height,
        rgba: &pixels,
    };
    source.validate()?;
    if w <= 0 || h <= 0 || [w as u32, h as u32] == image.size() {
        return encode_png_pixels(width, height, &pixels);
    }
    ensure!(
        w <= 8192 && h <= 8192 && w * h <= 16_777_216,
        "Bruns capture size"
    );
    let mut dst = ImageSurface {
        width: w as u32,
        height: h as u32,
        rgba: vec![0; rgba_len(w as u32, h as u32)?],
    };
    dst.draw_image(
        source,
        FloatDraw {
            destination: [0., 0., w as f32, h as f32],
            source: [0., 0., width as f32, height as f32],
            opacity: 1.,
            ignore_source_alpha: false,
            blend: FloatBlend::ConstantInterpolation256,
            quad: None,
            sampling: FloatSampling::NearestClamp,
            clip: None,
        },
    )?;
    encode_png_pixels(dst.width, dst.height, &dst.rgba)
}
impl Player {
    pub fn capture_call(&mut self, h: &mut dyn HostServices, op: i32, a: &[Value]) -> Result<()> {
        let n = |i: usize| {
            a.get(i)
                .map(Value::int)
                .context("missing Bruns storage argument")
        };
        let task = match op {
            1017 => {
                let (kind, number) = (n(0)?, n(1)?);
                let name = path(a.get(2).context("missing Bruns storage index")?)?;
                let size = [n(3)?, n(4)?];
                ensure!(
                    n(5)? != 0 || n(6)? != 0,
                    "Bruns capture needs a storage destination"
                );
                let job = if kind == 1 && number == -1 {
                    h.begin_frame_capture(self.id)?
                } else {
                    let Some((extent, commands)) = self.state.services.gl.detached(kind, number)?
                    else {
                        self.state.reflag = -1;
                        return Ok(());
                    };
                    h.begin_detached_layers_image(self.id, extent, [i32::MAX; 2], &commands)?
                };
                Capture::Rendering(job, name, size)
            }
            1032 => {
                let (kind, index, parameter) = (n(0)?, n(1)?, n(3)?);
                let Some((key, extent, commands)) =
                    self.state.services.gl.modify_source(kind, index)?
                else {
                    self.state.reflag = -1;
                    return Ok(());
                };
                ensure!(
                    u64::from(extent[0]) * u64::from(extent[1]) <= 16_777_216,
                    "Bruns VRAM modify limit"
                );
                let job =
                    h.begin_detached_layers_image(self.id, extent, [i32::MAX; 2], &commands)?;
                Capture::Modifying(job, key, parameter)
            }
            4500 => {
                let (first, last) = (n(0)?, n(1)?);
                ensure!(
                    first >= 0 && last.saturating_sub(first) <= 1024,
                    "invalid Bruns storage range"
                );
                let fs = h.storage(self.id)?;
                Capture::Writing(self.pool()?.spawn(move |cancel| {
                    for index in first..=last {
                        cancel.check()?;
                        let p = path(&Value::Int(index))?;
                        if fs.exists(&p) {
                            fs.remove(&p)?;
                        }
                    }
                    Ok(())
                })?)
            }
            2135 => {
                let p = path(a.get(1).context("missing Bruns storage key")?)?;
                let fs = h.storage(self.id)?;
                Capture::Reading(
                    self.pool()?.spawn(move |cancel| {
                        let reader = fs.open_read(&p)?;
                        crysirror_resource::io::read_all_checked(reader.as_ref(), 64 << 20, &|| {
                            cancel.check()
                        })
                    })?,
                    a.to_vec(),
                )
            }
            _ => bail!("bad Bruns storage selector {op}"),
        };
        self.capture = Some(task);
        Ok(())
    }
    pub fn poll_capture(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(mut task) = self.capture.take() else {
            return Ok(false);
        };
        match &mut task {
            Capture::Modifying(job, key, parameter) => match job.poll()? {
                ImageProcessState::Pending => (),
                ImageProcessState::Failed(reason) => bail!("Bruns GL modify: {reason}"),
                ImageProcessState::Ready(image) => {
                    ensure!(image.client() == self.id, "Bruns modify ownership");
                    let mode = *parameter;
                    task = Capture::Upload(
                        *key,
                        self.pool()?.spawn(move |cancel| {
                            cancel.check()?;
                            let image = modify(image.as_ref(), mode)?;
                            cancel.check()?;
                            Ok(image)
                        })?,
                    );
                }
            },
            Capture::Upload(key, job) => {
                if let Some(image) = job.poll_owner()? {
                    let uploaded = h.publish_image_resource(
                        self.id,
                        0x42530000_u32.wrapping_add(*key as u32),
                        std::sync::Arc::new(image),
                    )?;
                    self.state
                        .services
                        .gl
                        .replace_vram(*key, uploaded.path.relative().to_owned())?;
                    return Ok(false);
                }
            }
            Capture::Rendering(job, path, size) => match job.poll()? {
                ImageProcessState::Pending => (),
                ImageProcessState::Failed(reason) => bail!("Bruns GL capture: {reason}"),
                ImageProcessState::Ready(image) => {
                    ensure!(image.client() == self.id, "Bruns capture ownership");
                    let path = path.clone();
                    let size = *size;
                    let fs = h.storage(self.id)?;
                    task = Capture::Writing(self.pool()?.spawn(move |cancel| {
                        cancel.check()?;
                        let bytes = encode(image.as_ref(), size)?;
                        cancel.check()?;
                        fs.write_atomic(&path, &bytes)?;
                        Ok(())
                    })?);
                }
            },
            Capture::Writing(job) => {
                if job.poll_owner()?.is_some() {
                    return Ok(false);
                }
            }
            Capture::Reading(job, args) => {
                if let Some(bytes) = job.poll_owner()? {
                    let uploaded = h.upload_encoded_image(
                        self.id,
                        0x42520000_u32.wrapping_add(args[0].int() as u32),
                        "capture.png",
                        &bytes,
                    )?;
                    args[1] = Value::Text(uploaded.path.relative().to_owned());
                    args[3] = Value::Int(3);
                    self.state
                        .services
                        .planes
                        .apply(h, self.id, &self.state.config, 2135, args)?;
                    return Ok(false);
                }
            }
        }
        self.capture = Some(task);
        Ok(true)
    }
}

#[test]
fn scoped_capture_names_and_scaling() {
    use crysirror_core::image_processing::RgbaImage;
    assert!(path(&Value::Text("../../save".into())).is_err());
    let image = RgbaImage::new(ClientId(1), [2, 2], vec![255; 16].into()).unwrap();
    let bytes = encode(&image, [4, 3]).unwrap();
    assert_eq!(
        crysirror_image::encoded_dimensions_hint(&bytes),
        Some([4, 3])
    );
}

// 0x40a80 applies the first parameter (not the preceding command word).
// 0x16810 sets up monochrome and sepia matrices. Other codes republish unchanged.
fn modify(
    source: &dyn ImageResource,
    mode: i32,
) -> Result<crysirror_core::image_processing::RgbaImage> {
    use crysirror_core::image_processing::RgbaImage;
    use crysirror_image::fixed_raster::{Px, PxMut, color_matrix};
    let size = source.size();
    let [w, h] = size.map(|n| n as usize);
    let bytes = source.rgba();
    ensure!(
        crysirror_image::rgba_len(size[0], size[1])? == bytes.len() && bytes.len() <= 64 << 20,
        "invalid Bruns VRAM payload"
    );
    if !matches!(mode, 1 | 2) {
        return Ok(RgbaImage::new(source.client(), size, bytes)?);
    }
    let gray = [0.3, 0.59, 0.11, 0., 0.];
    let matrix = if mode == 1 {
        [gray, gray, gray, [0., 0., 0., 1., 0.]]
    } else {
        [
            gray,
            [0.2824, 0.5553, 0.1035, 0., 0.],
            [0.2118, 0.4165, 0.0776, 0., 0.],
            [0., 0., 0., 1., 0.],
        ]
    };
    let mut output = vec![0; bytes.len()];
    color_matrix(
        &Px { w, h, data: &bytes },
        &mut PxMut {
            w,
            h,
            data: &mut output,
        },
        &matrix,
    )?;
    Ok(RgbaImage::new(source.client(), size, output.into())?)
}
#[test]
fn matrix_retains_alpha() {
    let src = crysirror_core::image_processing::RgbaImage::new(
        ClientId(1),
        [1, 1],
        vec![255, 0, 0, 11].into(),
    )
    .unwrap();
    assert_eq!(&*modify(&src, 1).unwrap().rgba(), &[76, 76, 76, 11]);
    assert_eq!(&*modify(&src, 2).unwrap().rgba(), &[76, 72, 54, 11]);
}
