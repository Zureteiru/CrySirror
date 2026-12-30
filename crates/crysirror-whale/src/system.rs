// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_resource::io::read_all_checked;

impl State {
    pub(super) fn flag(&self, k: &str) -> bool {
        self.settings.get(k).copied().unwrap_or(0) != 0
    }
    pub fn automatic(&self) -> bool {
        self.flag("auto") || self.flag("skip")
    }
    pub fn mode(&self, now: u64) -> bool {
        self.flag("skip") || self.flag("auto") && now >= self.auto_at
    }
    pub fn replace_text(&mut self, id: i32, lines: Vec<String>) -> Result<()> {
        let total = self
            .text
            .iter()
            .filter(|(key, _)| **key != id)
            .flat_map(|(_, v)| v)
            .chain(&lines);
        ensure!(
            self.text.len() < 128 || self.text.contains_key(&id),
            "text bank count"
        );
        ensure!(
            total.map(|s| s.len() + 24).sum::<usize>() <= 8 << 20,
            "text bank size"
        );
        self.text.insert(id, lines);
        Ok(())
    }
}
fn decode(bytes: &[u8]) -> Result<String> {
    ensure!(!bytes.contains(&0), "binary source");
    if let Some(b) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        return Ok(std::str::from_utf8(b)?.to_owned());
    }
    Ok(encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(bytes)
        .context("invalid CP932")?
        .into_owned())
}

impl Player {
    pub fn system(
        &mut self,
        h: &mut dyn HostServices,
        cmd: &str,
        a: &[String],
        input: InputFrame,
    ) -> Result<bool> {
        let arg = |i: usize| {
            a.get(i)
                .map(String::as_str)
                .with_context(|| format!("{cmd} missing argument {}", i + 1))
        };
        let f = &self.state.flow;
        let num = |i: usize| f.eval(arg(i)?);
        let val = |i: usize| f.value(arg(i)?);
        match cmd {
            "setfilelist" => {
                let dir = val(0)?.replace('\\', "/");
                if !dir.is_empty() {
                    VfsPath::new(Mount::Asset, &dir)?;
                }
                let store = h.storage(self.id)?;
                let volumes = self.config.volumes;
                self.job = Some(self.pool.spawn(move |cancel| {
                    let mut names = std::collections::BTreeSet::new();
                    let mut error = None;
                    let mut found = false;
                    let mut bytes = 0usize;
                    for i in 0..=volumes {
                        cancel.check()?;
                        let base = if i == volumes {
                            dir.clone()
                        } else {
                            format!("__whale/{i}/{dir}").trim_end_matches('/').into()
                        };
                        match store.list(Mount::Asset, &base) {
                            Ok(items) => {
                                found = true;
                                for item in items {
                                    bytes += item.len();
                                    ensure!(
                                        bytes < 4 << 20 && names.len() < 65536,
                                        "directory budget"
                                    );
                                    names.insert(item);
                                }
                            }
                            Err(e) => error = Some(e),
                        }
                    }
                    if !found {
                        bail!("file list {dir}: {error:?}")
                    }
                    Ok(Loaded::Files(names.into_iter().collect()))
                })?)
            }
            "getfilelist" => {
                let index = num(0)?;
                let value = if index == -1 {
                    self.state.files.len().to_string()
                } else {
                    self.state
                        .files
                        .get(usize::try_from(index)?)
                        .context("file list index")?
                        .clone()
                };
                self.state.flow.assign(arg(1)?, value)?;
            }
            "split" | "splitu" | "regexp_split" => {
                let source = val(1)?;
                let separator = val(2)?;
                let fields: Vec<String> = if cmd == "regexp_split" {
                    let re = regex::RegexBuilder::new(separator)
                        .size_limit(1 << 20)
                        .dfa_size_limit(1 << 20)
                        .build()?;
                    re.split(source).take(65537).map(String::from).collect()
                } else if separator.is_empty() {
                    source.chars().map(|ch| ch.to_string()).collect()
                } else {
                    source
                        .split(separator)
                        .take(65537)
                        .map(String::from)
                        .collect()
                };
                ensure!(fields.len() <= 65536, "split count");
                if a.len() == 3 && !arg(0)?.starts_with(['%', '$']) {
                    self.state.replace_text(num(0)?, fields)?;
                } else {
                    self.state.flow.assign(arg(0)?, fields.len().to_string())?;
                    for (idx, out) in a[3..].iter().enumerate() {
                        self.state
                            .flow
                            .assign(out, fields.get(idx).cloned().unwrap_or_default())?
                    }
                }
            }
            "getpushkey" => {
                use crysirror_core::service::buttons::*;
                let mask = match num(0)? {
                    1 => MOUSE_LEFT,
                    2 => MOUSE_RIGHT,
                    13 => ENTER,
                    27 => ESCAPE,
                    32 => SPACE,
                    37 => LEFT,
                    38 => UP,
                    39 => RIGHT,
                    40 => DOWN,
                    other => bail!("unsupported virtual key {other}"),
                };
                self.state.flow.assign(
                    arg(1)?,
                    i32::from((input.buttons_down | input.buttons_pressed) & mask != 0).to_string(),
                )?;
            }
            "filejump" => {
                let name = val(0)?.replace('\\', "/");
                let line = usize::try_from(num(1)?)?;
                ensure!(line > 0, "fileJump requires a positive line");
                let path = if name.contains('/') {
                    name
                } else {
                    format!("script/{name}")
                };
                let entry = self.path(h, &path)?.relative().to_owned();
                self.load_script(h, entry, line)?;
            }
            "execsqu" | "execlua" => {
                let src = val(0)?.to_owned();
                self.guest
                    .scoped(&mut self.state.flow, self.config.canvas, |vm| {
                        vm.run(cmd == "execlua", &src)
                    })?
            }
            "loadsqu" | "loadlua" => {
                let path = self.path(h, val(0)?)?;
                let store = h.storage(self.id)?;
                let lua = cmd == "loadlua";
                self.job = Some(self.pool.spawn(move |cancel| {
                    let bytes =
                        read_all_checked(store.open_asset(&path)?.as_ref(), 1 << 20, &|| {
                            cancel.check()
                        })?;
                    let source = match std::str::from_utf8(&bytes) {
                        Ok(s) => s.trim_start_matches('\u{feff}').to_owned(),
                        Err(_) => decode(&bytes)?,
                    };
                    ensure!(!source.contains('\0'), "expected guest source text");
                    Ok(Loaded::Guest(lua, source))
                })?)
            }
            "funclua" | "funcsqu" => {
                let output = arg(0)?.starts_with(['%', '$']);
                let i = usize::from(output);
                let name = val(i)?.to_owned();
                let values = f.resolve(&a[i + 1..])?;
                let result = self
                    .guest
                    .scoped(&mut self.state.flow, self.config.canvas, |vm| {
                        vm.invoke(cmd == "funclua", &name, &values)
                    })?;
                if output {
                    self.state.flow.assign(arg(0)?, result)?
                }
            }
            "pushsave" | "makesave" | "clearsave" | "popsave" | "savesave" | "loadsave"
            | "deletesave" | "existsave" | "setsaveprotect" | "getsaveprotect" | "setsavetext"
            | "getsavetext" | "loadsavetext" => self.save_command(h, cmd, a)?,
            "setauto" | "setskip" => {
                let v = num(0)?;
                if v != 0 {
                    self.state
                        .settings
                        .remove(if cmd == "setauto" { "skip" } else { "auto" });
                }
                self.state.settings.insert(cmd[3..].into(), v);
            }
            "stopmode" => {
                self.state.settings.remove("auto");
                self.state.settings.remove("skip");
            }
            "getmode" | "getskip" | "getlogcount" | "getpage" | "getscreenwidth"
            | "getscreenheight" | "gettimer" | "timegettime" | "gettotaltime" => {
                let v = match cmd {
                    "getmode" => {
                        if self.state.flag("auto") {
                            1
                        } else if self.state.flag("skip") {
                            2
                        } else {
                            0
                        }
                    }
                    "getskip" => i32::from(self.state.flag("skip")),
                    "getlogcount" => self.state.log.len() as i32,
                    "getpage" => self.state.messages as i32,
                    "getscreenwidth" => self.state.layout.width,
                    "getscreenheight" => self.state.layout.height,
                    _ => h.now_ms() as i32,
                };
                self.state.flow.assign(arg(0)?, v.to_string())?;
            }
            "getcursorpos" => {
                self.state
                    .flow
                    .assign(arg(0)?, input.pointer_x.to_string())?;
                self.state
                    .flow
                    .assign(arg(1)?, input.pointer_y.to_string())?
            }
            "getlog" | "getlogline" => {
                let v = self
                    .state
                    .log
                    .iter()
                    .rev()
                    .nth(usize::try_from(num(0)?)?)
                    .context("log index")?;
                self.state.flow.assign(arg(1)?, v.clone())?;
            }
            "loadtext" | "savetext" => {
                let id = num(0)?;
                let name = val(1)?.replace('\\', "/");
                let path = VfsPath::new(Mount::Save, &format!("whale/text/{name}"))?;
                let store = h.storage(self.id)?;
                if cmd == "savetext" {
                    let lines = self.state.text.get(&id).context("missing text bank")?;
                    let txt = lines.iter().map(|s| format!("{s}\r\n")).collect::<String>();
                    let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(&txt);
                    ensure!(!bad, "cannot encode text as CP932");
                    let data = bytes.into_owned();
                    self.job = Some(self.pool.spawn(move |cancel| {
                        cancel.check()?;
                        store.write_atomic(&path, &data)?;
                        Ok(Loaded::Written)
                    })?);
                } else {
                    let path = if store.exists(&path) {
                        path
                    } else {
                        self.path(h, &name)?
                    };
                    self.job = Some(self.pool.spawn(move |cancel| {
                        let data =
                            read_all_checked(store.open_read(&path)?.as_ref(), 4 << 20, &|| {
                                cancel.check()
                            })?;
                        let text = decode(&data)?;
                        ensure!(text.lines().count() <= 65536, "text lines limit");
                        Ok(Loaded::Text(id, text.lines().map(str::to_owned).collect()))
                    })?);
                }
            }
            "gettext" | "settext" | "inserttext" | "addtext" | "sorttext" | "cleartext" => {
                let id = num(0)?;
                let mut lines = self.state.text.get(&id).cloned().unwrap_or_default();
                match cmd {
                    "gettext" => {
                        let s = lines
                            .get(usize::try_from(num(1)?)?)
                            .context("text line")?
                            .clone();
                        self.state.flow.assign(arg(2)?, s)?;
                        return Ok(true);
                    }
                    "settext" | "inserttext" => {
                        let idx = usize::try_from(num(1)?)?;
                        ensure!(idx <= lines.len(), "text line out of range");
                        if cmd == "inserttext" || idx == lines.len() {
                            lines.insert(idx, val(2)?.into())
                        } else {
                            lines[idx] = val(2)?.into()
                        }
                    }
                    "addtext" => lines.push(val(1)?.into()),
                    "sorttext" => {
                        lines.sort();
                        if a.len() > 1 && num(1)? != 0 {
                            lines.reverse()
                        }
                    }
                    _ => lines.clear(),
                }
                self.state.replace_text(id, lines)?;
            }
            "existfile" | "existfile2" => {
                let name = val(0)?;
                VfsPath::new(Mount::Asset, &name.replace('\\', "/"))?;
                let yes = self.path(h, name).is_ok();
                self.state.flow.assign(arg(1)?, u8::from(yes).to_string())?;
            }
            "sd_load" | "sd_getfile" | "sd_status" | "sd_nowsample" | "sd_nowtime"
            | "sd_totalsample" | "sd_totaltime" | "sd_seeksample" | "sd_seektime" | "sd_panpot" => {
                let ch = u32::try_from(num(0)?)?;
                ensure!(ch < 128, "audio channel");
                if cmd == "sd_load" {
                    let asset = self.path(h, val(1)?)?.relative().to_owned();
                    self.state.sounds.insert(ch, asset);
                } else if cmd == "sd_getfile" {
                    self.state.flow.assign(
                        arg(1)?,
                        self.state.sounds.get(&ch).cloned().unwrap_or_default(),
                    )?;
                } else if self.audio.is_pending(ch) {
                    self.state.flow.pc -= 1;
                    self.state.wait = Wait::Sleep(h.now_ms());
                } else if cmd == "sd_panpot" {
                    let pan = (num(1)?.clamp(-100, 100) as f32 + 100.) / 200.;
                    if let Some(v) = self.state.playing.get_mut(&ch) {
                        v.pan = pan
                    }
                    h.submit_audio(
                        self.id,
                        AudioRequest::SetPan {
                            channel: ch,
                            pan,
                            fade_ms: 0.,
                        },
                    )?;
                } else {
                    let info = h.audio_info(self.id, ch)?;
                    let val = if cmd == "sd_status" {
                        info.map_or(0, |v| {
                            if v.paused {
                                2
                            } else {
                                u64::from(v.source_playing)
                            }
                        })
                    } else {
                        let info = info.context("no audio transport")?;
                        let rate = u64::from(info.source_rate);
                        ensure!(rate > 0, "missing audio rate");
                        if cmd.starts_with("sd_seek") {
                            let mut pos = u64::try_from(num(1)?)?;
                            if cmd.ends_with("time") {
                                pos = pos * rate / 1000
                            }
                            self.seek = Some(h.begin_audio_seek(self.id, ch, pos)?);
                            return Ok(true);
                        }
                        let frames = if cmd.starts_with("sd_total") {
                            info.source_frames.context("unknown audio length")?
                        } else {
                            info.position_frames
                        };
                        if cmd.ends_with("time") {
                            frames.saturating_mul(1000) / rate
                        } else {
                            frames
                        }
                    };
                    self.state.flow.assign(arg(1)?, val.to_string())?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
