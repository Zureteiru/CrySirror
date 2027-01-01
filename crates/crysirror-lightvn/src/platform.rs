// SPDX-License-Identifier: MPL-2.0
//! Only the host may change a game window or publish a pointer shape.
use super::*;
use crysirror_core::image_processing::{ImageInput, ImageJob, ImageProcessState};
use serde_json::Value as Json;

pub(super) enum Pending {
    Open(Box<dyn crysirror_core::service::DesktopRequestJob>),
    Dummy(dummy::Output),
    Sky(Task<Vec<u8>>),
    Tiles(Task<tiles::Load>),
    Slots(save::Pending),
    Font(fonts::Load),
    Clock(clock::Sample),
    Cursor(ImageJob),
    Button(usize, ImageJob),
    Metadata(String),
    Preload(Task<(VfsPath, Vec<u8>)>),
    Title(Task<String>),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Display {
    #[serde(skip)]
    pub(super) fonts: BTreeMap<String, Arc<fonts::Face>>,
    pub canvas: [u32; 2],
    pub stretch: bool,
    #[serde(default)]
    pub freeze_read: bool,
    idle: Option<u64>,
    pointer: Option<(u64, [i32; 2])>,
    last_motion: u64,
    hidden: bool,
    pub(super) cache_limit: Option<usize>,
    initial_title: Option<String>,
}
impl Display {
    pub fn new(canvas: [u32; 2]) -> Self {
        Self {
            canvas,
            ..Default::default()
        }
    }
    pub fn active(&self) -> bool {
        self.idle.is_some() && !self.hidden
    }
}
impl Player {
    fn ui(&self, h: &mut dyn HostServices, actions: Vec<Json>) -> Result<()> {
        h.submit_engine(self.id, 1, &serde_json::to_vec(&json!({"ui":actions}))?)?;
        Ok(())
    }
    pub(super) fn platform(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
    ) -> Result<()> {
        match (op, a) {
            ("screen", ["0" | "1" | "2"] | ["1", _, _]) => {
                let stretch = a[0] == "0";
                let mut ops = vec![
                    json!({"op":"set_presentation_scale","mode":if stretch{"stretch"}else{"fit"}}),
                    json!({"op":"set_fullscreen","enabled":a[0]!="1"}),
                ];
                if let [_, w, height] = a {
                    let size = [w.parse::<u32>()?, height.parse()?];
                    ensure!(size.iter().all(|v| (1..=16384).contains(v)), "window size");
                    ops.push(json!({"op":"set_window_size","size":size}));
                }
                self.ui(h, ops)?;
                self.s.display.stretch = stretch;
            }
            ("setTitleSuffix", [suffix]) => {
                ensure!(suffix.len() <= 1024, "window title suffix limit");
                if let Some(title) = &self.s.display.initial_title {
                    self.ui(
                        h,
                        vec![json!({"op":"set_title","text":format!("{title}{suffix}")})],
                    )?;
                } else {
                    let fs = h.storage(self.id)?;
                    let dir = self
                        .c
                        .commands
                        .as_ref()
                        .and_then(|s| s.rsplit_once('/'))
                        .map_or("Config", |v| v.0);
                    let path = VfsPath::new(Mount::Asset, &path(dir, "settings.xml")?)?;
                    let suffix = suffix.to_string();
                    self.pending = Some(Pending::Title(self.pool.spawn(move |token| {
                        let file = fs.open_asset(&path)?;
                        let data = crysirror_resource::io::read_all_checked(
                            file.as_ref(),
                            1 << 20,
                            &|| token.check(),
                        )?;
                        let doc = roxmltree::Document::parse(std::str::from_utf8(&data)?)?;
                        let title = doc
                            .root_element()
                            .children()
                            .find(|n| n.has_tag_name("Settings"))
                            .and_then(|n| n.attribute("NovelTitle"))
                            .context("missing title")?;
                        Ok(format!("{title}\0{suffix}"))
                    })?));
                }
            }
            ("clearRGB", _) => {
                self.s.saves_background = true;
                let [w, height] = self.c.canvas;
                let color = lettering::colour(a)?;
                self.publish(h,json!([{"op":"put","layer":{"id":3,"rect":[0,0,w,height],"order":[-999999,0],"paint":{"kind":"solid","color":color}}}]))?;
            }
            ("windowClearRGB", _) => {
                let color = lettering::colour(a)?;
                h.set_presentation_background(self.id, Some(([1, 1], Arc::from(color))))?;
            }
            ("mouseCursor", ["none"]) => self.ui(
                h,
                vec![json!({"op":"set_cursor","cursor":{"kind":"standard","shape":"default"}})],
            )?,
            ("mouseCursor", [name]) => {
                let path = path("Images", name)?;
                let size = h.image_size(self.id, &path)?;
                ensure!(size.iter().all(|n| (1..=256).contains(n)), "cursor size");
                let input = ImageInput::Asset {
                    path,
                    size,
                    fingerprint: None,
                };
                self.pending = Some(Pending::Cursor(
                    h.image_metadata(self.id)?
                        .begin_process(input, Arc::from(&b"[]"[..]))?,
                ));
            }
            ("mouseCursorAutoHide", [s]) => {
                self.s.display.idle = if *s == "false" {
                    None
                } else {
                    Some(s.parse()?)
                };
                self.s.display.pointer = None;
                self.s.display.last_motion = h.now_ms();
                if self.s.display.hidden {
                    self.ui(h, vec![json!({"op":"set_cursor_visible","visible":true})])?;
                    self.s.display.hidden = false;
                }
            }
            ("preLoad", [name] | [name, "永久" | "forever"]) => {
                let file = name
                    .strip_prefix('/')
                    .context("expected a project-relative absolute path")?;
                let path = VfsPath::new(Mount::Asset, file)?;
                ensure!(path.relative() == file, "invalid preload path");
                if fonts::is_font(file) {
                    self.request_font(h, name, None)?;
                } else if file.starts_with("Images/") {
                    self.pending = Some(Pending::Metadata(file.into()));
                } else {
                    let fs = h.storage(self.id)?;
                    self.pending = Some(Pending::Preload(self.pool.spawn(move |token| {
                        let file = fs.open_asset(&path)?;
                        let data = crysirror_resource::io::read_all_checked(
                            file.as_ref(),
                            64 << 20,
                            &|| token.check(),
                        )?;
                        Ok((path, data))
                    })?));
                }
            }
            ("releaseUnusedMemoryAutoBound", [mb]) => {
                self.s.display.cache_limit = Some(
                    mb.parse::<usize>()?
                        .checked_mul(1 << 20)
                        .context("cache bound")?,
                );
            }
            ("releaseUnusedMemory", []) => {
                h.image_metadata(self.id)?.trim_image_cache(0);
                h.storage(self.id)?.release_asset_bytes(None)?;
                self.s.animations.refresh_cache();
            }
            _ => bail!("unsupported {op} arguments"),
        }
        Ok(())
    }
    pub(super) fn poll_platform(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<bool> {
        if let Some(max) = self.s.display.cache_limit {
            h.image_metadata(self.id)?.trim_image_cache(max);
        }
        if let Some(ms) = self.s.display.idle {
            let p = (
                h.pointer_activity(self.id)?.unwrap_or_default(),
                [input.pointer_x, input.pointer_y],
            );
            if self.s.display.pointer != Some(p) {
                self.s.display.last_motion = h.now_ms();
                self.s.display.pointer = Some(p);
            }
            let hidden = h.now_ms().saturating_sub(self.s.display.last_motion) >= ms;
            if self.s.display.hidden != hidden {
                self.ui(
                    h,
                    vec![json!({"op":"set_cursor_visible","visible":!hidden})],
                )?;
                self.s.display.hidden = hidden;
            }
        }
        match self.pending.as_mut() {
            Some(Pending::Open(job)) => {
                use crysirror_core::service::{DesktopRequestState, DesktopResponse};
                match job.poll()? {
                    DesktopRequestState::Pending => return Ok(false),
                    DesktopRequestState::Ready(DesktopResponse::Opened) => {}
                    _ => bail!("unexpected desktop response to Light.vn open"),
                }
            }
            Some(Pending::Dummy(_)) => return self.poll_dummy(h),
            Some(Pending::Sky(_)) => return self.poll_sky(h),
            Some(Pending::Tiles(_)) => return self.poll_tiles(h),
            None => return Ok(true),
            Some(Pending::Font(_)) => return self.poll_font(h),
            Some(Pending::Slots(_)) => return self.poll_slots(h),
            Some(Pending::Clock(sample)) => {
                let Some((time, source)) = sample.poll(self.id)? else {
                    return Ok(false);
                };
                self.pending = None;
                self.s.local_time = Some(time);
                let result = self.execute(h, &source);
                self.s.local_time = None;
                result?;
                return Ok(self.pending.is_none());
            }
            Some(Pending::Title(job)) => {
                let Some(text) = job.poll_owner()? else {
                    return Ok(false);
                };
                let (title, suffix) = text.split_once('\0').context("missing suffix")?;
                self.ui(
                    h,
                    vec![json!({"op":"set_title","text":format!("{title}{suffix}")})],
                )?;
                self.s.display.initial_title = Some(title.to_string());
            }
            Some(Pending::Metadata(path)) => {
                let meta = h.image_metadata(self.id)?;
                if !meta.prepare_metadata(path)? {
                    return Ok(false);
                }
                meta.size(path)?;
            }
            Some(Pending::Preload(job)) => {
                let Some((path, data)) = job.poll_owner()? else {
                    return Ok(false);
                };
                h.storage(self.id)?.retain_asset_bytes(
                    &path,
                    data.into(),
                    self.s.display.cache_limit.unwrap_or(64 << 20).min(64 << 20) as u64,
                )?;
            }
            Some(Pending::Button(index, job)) => match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(e) => bail!("button alpha mask: {e}"),
                ImageProcessState::Ready(resource) => {
                    ensure!(resource.client() == self.id, "wrong button mask owner");
                    self.s.choices.set_mask(*index, resource.as_ref())?;
                }
            },
            Some(Pending::Cursor(job)) => match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(e) => bail!("cursor: {e}"),
                ImageProcessState::Ready(res) => {
                    ensure!(res.client() == self.id, "wrong cursor owner");
                    let [w, height] = res.size();
                    ensure!(w <= 256 && height <= 256, "cursor size");
                    self.ui(h,vec![json!({"op":"define_cursor","id":1,"cursor":{"frames":[{"width":w,"height":height,"hotspot":[0,0],"rgba":res.rgba().as_ref()}],"steps":[[0,0]]}}),
                        json!({"op":"set_cursor","cursor":{"kind":"custom","id":1}})])?;
                }
            },
        }
        self.pending = None;
        Ok(true)
    }
}
