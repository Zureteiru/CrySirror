// SPDX-License-Identifier: MPL-2.0
//! Original Userfunc window requests translated into client-owned UI commands.
use super::*;
use crysirror_core::service::{TextInputSessionHandle, TextInputSessionSpec};
use serde_json::Value as Json;
use vm::Value;

#[derive(Default)]
pub(crate) struct Desktop {
    cursor: Option<Task<Vec<u8>>>,
    editing: Option<Editor>,
    folder: Option<Task<(i32, String)>>,
}
struct Editor {
    handle: TextInputSessionHandle,
    title: String,
    prompt: String,
    original: String,
    text: String,
    limit: usize,
    wide: bool,
    dest: i32,
    directory: bool,
}
impl Editor {
    fn draw(&self, h: &mut dyn HostServices, id: ClientId, [w, ht]: [u32; 2]) -> Result<()> {
        let value = format!("{}\n{}\n{}▏", self.title, self.prompt, self.text);
        visual::send(
            h,
            id,
            vec![
                json!({"op":"put","layer":{"id":44,"order":[300,0],"rect":[0,0,w,ht],"paint":{"kind":"solid","color":[0,0,0,210]}}}),
                json!({"op":"put","layer":{"id":45,"order":[301,0],"rect":[w/10,ht/3,w*4/5,ht/2],"paint":{"kind":"text","text":value,"font":"default","size":(ht/24).max(8)}}}),
            ],
        )
    }
}
fn ui(h: &mut dyn HostServices, id: ClientId, ops: Json) -> Result<()> {
    h.submit_engine(id, 1, &serde_json::to_vec(&json!({"ui":ops}))?)?;
    Ok(())
}
fn wide(input: &str) -> String {
    // Native conversion maps one code unit at a time, including kana marks.
    input
        .chars()
        .map(|c| match c {
            '"' => '”',
            '\'' => '’',
            _ => crysirror_text::width::to_full_width(c.encode_utf8(&mut [0; 4]))
                .chars()
                .next()
                .unwrap_or(c),
        })
        .collect()
}
impl Desktop {
    pub fn blocking(&self) -> bool {
        self.cursor.is_some() || self.editing.is_some() || self.folder.is_some()
    }
    pub fn close(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if let Some(e) = self.editing.take() {
            h.release_text_input_session(id, e.handle)?;
            visual::send(
                h,
                id,
                vec![
                    json!({"op":"remove","id":45}),
                    json!({"op":"remove","id":44}),
                ],
            )?;
        }
        Ok(())
    }
}
impl Player {
    pub fn pool(&mut self) -> Result<&TaskPool> {
        if self.pool.is_none() {
            self.pool = Some(TaskPool::new("bruns-scene", 1, 2)?);
        }
        Ok(self.pool.as_ref().unwrap())
    }
    pub fn desktop_call(
        &mut self,
        h: &mut dyn HostServices,
        op: i32,
        args: &[Value],
    ) -> Result<()> {
        let arg = |i: usize| args.get(i).context("missing Bruns window argument");
        let n = |i: usize| arg(i).map(Value::int);
        let svc = &self.state.services;
        let s = |i: usize| arg(i).map(|v| svc.resolve(v).to_owned());
        let id = self.id;
        match op {
            6006 => {
                if let mode @ 0..=1 = n(0)? {
                    ui(h, id, json!([{"op":"set_fullscreen","enabled":mode==1}]))?;
                }
            }
            8000 => {
                let visible = !matches!(arg(0)?, Value::Int(0));
                ui(
                    h,
                    id,
                    json!([{"op":"set_cursor_visible","visible":visible}]),
                )?;
            }
            8001 => {
                let name = match arg(0)? {
                    Value::Int(i) if *i >= 0 => self
                        .state
                        .config
                        .settings
                        .path("cursor", "cursor", "cursor", 4, "cur", *i),
                    Value::Int(_) => String::new(),
                    Value::Text(s) => s.replace('\\', "/"),
                };
                if name.is_empty() {
                    ui(
                        h,
                        id,
                        json!([{"op":"set_cursor","cursor":{"kind":"standard","shape":"default"}}]),
                    )?;
                } else {
                    let fs = h.storage(id)?;
                    let path = VfsPath::new(Mount::Asset, &name)?;
                    self.desktop.cursor=Some(self.pool()?.spawn(move |cancel|{
                        let source=fs.open_asset(&path)?;
                        let bytes=crysirror_resource::io::read_all_checked(source.as_ref(),4<<20,&||cancel.check())?;
                        let cursor=crysirror_image::cursor::decode_cursor(&bytes)?;
                        ensure!(cursor.frames.iter().map(|f|f.image.rgba.len()).sum::<usize>()<=1<<20,"Bruns cursor frame limit");
                        let mut frames=Vec::new();
                        for f in cursor.frames {
                            cancel.check()?;
                            frames.push(json!({"width":f.image.width,"height":f.image.height,"hotspot":f.hotspot,"rgba":f.image.rgba}));
                        }
                        Ok(serde_json::to_vec(&json!({"ui":[
                            {"op":"define_cursor","id":1,"cursor":{"frames":frames,"steps":cursor.steps}},
                            {"op":"set_cursor","cursor":{"kind":"custom","id":1}}
                        ]}))?)
                    })?);
                }
            }
            30001 => ui(
                h,
                id,
                json!([
                    {"op":"set_window_visible","visible":true},
                    {"op":"set_window_minimized","minimized":false},
                    {"op":"set_window_foreground","foreground":true}
                ]),
            )?,
            7001 | 30003 => {
                let directory = op == 30003;
                let (dest, text, limit, prompt, title, wide) = if directory {
                    (
                        n(3)?,
                        s(2)?,
                        1024,
                        s(0)?,
                        "Game asset directory".to_owned(),
                        false,
                    )
                } else {
                    (
                        n(0)?,
                        s(1)?,
                        n(2)?.clamp(1, 4096) as usize,
                        s(3)?,
                        s(4)?,
                        n(5)? != 0,
                    )
                };
                ensure!(
                    text.len() + prompt.len() + title.len() <= 65536,
                    "Bruns input dialog text limit"
                );
                let handle = h.open_text_input_session(
                    id,
                    TextInputSessionSpec {
                        capture: true,
                        ..Default::default()
                    },
                )?;
                self.desktop.editing = Some(Editor {
                    handle,
                    title,
                    prompt,
                    original: text.clone(),
                    text,
                    limit,
                    wide,
                    dest,
                    directory,
                });
                self.desktop
                    .editing
                    .as_ref()
                    .unwrap()
                    .draw(h, id, self.state.config.canvas)?;
            }
            _ => bail!("invalid Bruns desktop operation {op}"),
        }
        Ok(())
    }
    pub fn poll_desktop(&mut self, h: &mut dyn HostServices, edge: u64) -> Result<bool> {
        let id = self.id;
        if let Some(task) = &mut self.desktop.cursor {
            let Some(bytes) = task.poll_owner()? else {
                return Ok(true);
            };
            self.desktop.cursor = None;
            h.submit_engine(id, 1, &bytes)?;
        }
        if let Some(task) = &mut self.desktop.folder {
            let Some((index, value)) = task.poll_owner()? else {
                return Ok(true);
            };
            self.desktop.folder = None;
            self.state.services.store(index, value, false)?;
        }
        let Some(e) = &mut self.desktop.editing else {
            return Ok(false);
        };
        let text = h.take_text_input_committed(id, e.handle)?;
        let changed = !text.is_empty() || edge & buttons::BACKSPACE != 0;
        if edge & buttons::BACKSPACE != 0 {
            e.text.pop();
        }
        let mut len = e.text.encode_utf16().count();
        for c in text.chars().filter(|c| !c.is_control()) {
            len += c.len_utf16();
            if len > e.limit {
                break;
            }
            e.text.push(c);
        }
        let cancel = edge & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        if !cancel && edge & buttons::ENTER == 0 {
            if changed {
                e.draw(h, id, self.state.config.canvas)?;
            }
            return Ok(true);
        }
        let value = if cancel {
            e.original.clone()
        } else {
            e.text.clone()
        };
        let (dest, directory, wide_text, modified) =
            (e.dest, e.directory, e.wide, value != e.original);
        self.desktop.close(h, id)?;
        if directory {
            let fs = h.storage(id)?;
            self.desktop.folder = Some(self.pool()?.spawn(move |cancel| {
                cancel.check()?;
                let dir = value.replace('\\', "/");
                let selected = if !dir.is_empty()
                    && VfsPath::new(Mount::Asset, &dir).is_ok()
                    && fs.list(Mount::Asset, &dir).is_ok()
                {
                    dir
                } else {
                    String::new()
                };
                Ok((dest, selected))
            })?);
            return Ok(true);
        }
        self.state.reflag = i32::from(modified);
        if modified {
            self.state
                .services
                .store(dest, if wide_text { wide(&value) } else { value }, false)?;
        }
        Ok(false)
    }
}
#[test]
fn full_width_input_does_not_merge_marks() {
    assert_eq!(wide("A ｶﾞ!"), "Ａ　カ゛！");
}
