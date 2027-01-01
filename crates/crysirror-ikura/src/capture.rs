// SPDX-License-Identifier: MPL-2.0
//! Desktop commands are scoped to the player. WALL files affect only the
//! presentation background. BMP exports use only the client save mount.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};

#[derive(Serialize, Deserialize)]
enum Request {
    Wall(String),
    Page {
        page: i32,
        prefix: String,
        width: usize,
        hex: bool,
        action: Option<i32>,
    },
}
enum Finished {
    Background([u32; 2], Arc<[u8]>),
    Saved,
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Capture {
    request: Option<Request>,
    #[serde(skip)]
    shot: Option<ImageJob>,
    #[serde(skip)]
    job: Option<Task<Finished>>,
}
impl Capture {
    pub fn pending(&self) -> bool {
        matches!(
            self.request,
            Some(
                Request::Wall(_)
                    | Request::Page {
                        action: Some(_),
                        ..
                    }
            )
        )
    }
    pub fn start(
        &mut self,
        code: u8,
        vm: &mut Machine,
        a: &mut Args<'_>,
        dialogs: &mut dialogs::Dialogs,
    ) -> Result<()> {
        self.request = Some(if code == 0xb2 {
            let n =
                a.0.iter()
                    .position(|b| matches!(*b, 0 | 13))
                    .unwrap_or(a.0.len());
            ensure!((1..=255).contains(&n), "invalid wallpaper filename");
            let name = sjis(a.take(n)?)?;
            ensure!(
                !name.contains(['/', '\\', ':']) && name != "." && name != "..",
                "invalid WALL member"
            );
            Request::Wall(format!("WALL/{name}"))
        } else {
            let page = vm.value(a)? % 128;
            let prefix = a.name()?;
            let width = usize::from(a.byte()?);
            let hex = a.byte()? != 0;
            ensure!(width <= 8 && prefix.len() <= 128, "invalid BMP numbering");
            let label = a.name()?;
            let caption = a.name()?;
            dialogs.export(format!("{label} — {caption}\n{prefix}"));
            Request::Page {
                page,
                prefix,
                width,
                hex,
                action: None,
            }
        });
        Ok(())
    }
    pub fn tick(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        pool: &TaskPool,
        drawing: &drawing::Drawing,
        dialogs: &mut dialogs::Dialogs,
    ) -> Result<bool> {
        let Some(request) = &mut self.request else {
            return Ok(true);
        };
        if let Some(job) = &mut self.job {
            let Some(result) = job.poll_owner()? else {
                return Ok(false);
            };
            if let Finished::Background(size, rgba) = result {
                h.set_presentation_background(id, Some((size, rgba)))?;
            }
            *self = Self::default();
            return Ok(true);
        }
        match request {
            Request::Wall(name) => {
                let path = VfsPath::new(Mount::Asset, name)?;
                let fs = h.storage(id)?;
                self.job = Some(pool.spawn(move |cancel| {
                    let f = fs.open_asset(&path)?;
                    let bytes =
                        crysirror_resource::io::read_all_checked(f.as_ref(), 32 << 20, &|| {
                            cancel.check()
                        })?;
                    let mut reader = image::io::Reader::new(std::io::Cursor::new(bytes))
                        .with_guessed_format()?;
                    let mut limits = image::io::Limits::default();
                    limits.max_alloc = Some(96 << 20);
                    limits.max_image_width = Some(8192);
                    limits.max_image_height = Some(8192);
                    reader.limits(limits);
                    let im = reader.decode()?.into_rgba8();
                    cancel.check()?;
                    Ok(Finished::Background(
                        [im.width(), im.height()],
                        im.into_raw().into(),
                    ))
                })?);
            }
            Request::Page {
                page,
                prefix,
                width,
                hex,
                action,
            } => {
                if action.is_none() {
                    *action = dialogs.export_result.take();
                }
                let choice = action.context("missing ISF export selection")?;
                if choice == 1 {
                    *self = Self::default();
                    return Ok(true);
                }
                if self.shot.is_none() {
                    let (size, ops) = drawing.capture(*page)?;
                    self.shot =
                        Some(h.begin_detached_layers_image(id, size, [i32::MAX; 2], &ops)?);
                    return Ok(false);
                }
                let im = match self.shot.as_mut().unwrap().poll()? {
                    ImageProcessState::Pending => return Ok(false),
                    ImageProcessState::Failed(err) => bail!("ISF screenshot: {err}"),
                    ImageProcessState::Ready(im) => im,
                };
                ensure!(im.client() == id, "foreign ISF screenshot");
                let fs = h.storage(id)?;
                let (prefix, width, hex) = (prefix.clone(), *width, *hex);
                ensure!(
                    width <= 8 && !prefix.contains(['/', '\\', ':']),
                    "invalid screenshot prefix"
                );
                self.job = Some(pool.spawn(move |cancel| {
                    cancel.check()?;
                    let [w, h] = im.size();
                    ensure!(
                        u64::from(w) * u64::from(h) <= 16 << 20,
                        "oversize screenshot"
                    );
                    let bytes = im.rgba();
                    if choice == 2 {
                        return Ok(Finished::Background([w, h], bytes));
                    }
                    ensure!(choice == 0, "unknown export selection");
                    let mut encoded = Vec::new();
                    image::codecs::bmp::BmpEncoder::new(&mut encoded).encode(
                        &bytes,
                        w,
                        h,
                        image::ColorType::Rgba8,
                    )?;
                    let limit = if hex { 16u64 } else { 10 }.pow(width as u32).min(10000);
                    for i in 0..limit {
                        cancel.check()?;
                        let number = if width == 0 {
                            String::new()
                        } else if hex {
                            format!("{i:0width$x}")
                        } else {
                            format!("{i:0width$}")
                        };
                        let path = VfsPath::new(Mount::Save, &format!("BMP/{prefix}{number}.bmp"))?;
                        match fs.open_read(&path) {
                            Ok(_) => continue,
                            Err(Error::NotFound) => {
                                fs.write_atomic(&path, &encoded)?;
                                return Ok(Finished::Saved);
                            }
                            Err(e) => return Err(e.into()),
                        }
                    }
                    bail!("no free BMP filename for {prefix}")
                })?);
                self.shot = None;
            }
        }
        Ok(false)
    }
}
