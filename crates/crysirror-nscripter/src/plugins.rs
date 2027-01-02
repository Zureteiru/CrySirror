//! Native implementations of NScripter plug-in messages. No dynamic loading.
use super::*;
use crysirror_core::service::MediaRequest;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Plugins {
    pub result: i32,
    keys: BTreeMap<u8, u8>,
    #[serde(skip)]
    down: u64,
    layers: BTreeMap<i32, PluginLayer>,
    cursor_timeout: Option<u32>,
    pub gaiji: BTreeMap<char, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PluginLayer {
    name: String,
    sprite: Option<u32>,
    file: Option<String>,
    looping: bool,
    active: bool,
    xy: [i32; 2],
    size: Option<u16>,
}

fn button(key: u8) -> u64 {
    use buttons::*;
    match key {
        1 => MOUSE_LEFT,
        2 => MOUSE_RIGHT,
        4 => MOUSE_MIDDLE,
        8 => BACKSPACE,
        9 => TAB,
        13 => ENTER,
        16 => SHIFT,
        17 => CTRL,
        18 => ALT,
        27 => ESCAPE,
        32 => SPACE,
        33 => PAGE_UP,
        34 => PAGE_DOWN,
        35 => END,
        36 => HOME,
        37 => LEFT,
        38 => UP,
        39 => RIGHT,
        40 => DOWN,
        45 => INSERT,
        46 => DELETE,
        48..=57 => KEY_0 << (key - 48),
        65 => KEY_A,
        66 => KEY_B,
        67 => KEY_C,
        68 => KEY_D,
        69 => KEY_E,
        70 => KEY_F,
        72 => KEY_H,
        73 => KEY_I,
        74 => KEY_J,
        76 => KEY_L,
        77 => KEY_M,
        78 => KEY_N,
        81 => KEY_Q,
        82 => KEY_R,
        83 => KEY_S,
        84 => KEY_T,
        86 => KEY_V,
        87 => KEY_W,
        90 => KEY_Z,
        112..=123 => F1 << (key - 112),
        _ => 0,
    }
}

impl Plugins {
    pub fn input(&mut self, input: &mut InputFrame) {
        self.down = input.buttons_down;
        for mask in [&mut input.buttons_down, &mut input.buttons_pressed] {
            let original = *mask;
            let mut added = 0;
            for (&from, &to) in &self.keys {
                if original & button(from) != 0 {
                    *mask &= !button(from);
                    added |= button(to);
                }
            }
            *mask |= added;
        }
    }

    fn key(&mut self, msg: &str) -> Result<i32> {
        let parts: Vec<_> = msg.split(',').collect();
        match parts.as_slice() {
            ["Init"] => self.keys.clear(),
            ["Filter", k] => {
                self.keys.insert(k.parse()?, 0);
            }
            ["Trans", k, v] => {
                self.keys.insert(k.parse()?, v.parse()?);
            }
            ["IsDown", k] => return Ok(i32::from(self.down & button(k.parse()?) != 0)),
            _ => bail!("unsupported getkey.dll message {msg:?}"),
        }
        Ok(0)
    }
}

fn save_path(name: &str) -> Result<VfsPath> {
    let path = asset(name)?;
    let file = path
        .strip_prefix("savedata/")
        .context("fileutil copy requires savedata/")?;
    if let Some(slot) = file
        .strip_prefix("save")
        .and_then(|s| s.strip_suffix(".dat"))
    {
        let n: i32 = slot.parse()?;
        ensure!((1..=commands::SAVE_SLOTS).contains(&n), "invalid save slot");
        return Ok(VfsPath::new(Mount::Save, &format!("save{n}.json"))?);
    }
    Ok(VfsPath::new(Mount::Save, &path)?)
}

impl NscripterVm {
    pub(super) fn bind_plugin(&mut self, id: i32, no: u32, visible: bool) -> Result<()> {
        // A hidden layer sprite can reserve a slot before the optional
        // provider exists. Messages still require an actual declaration.
        if let Some(layer) = self.state.native.plugins.layers.get_mut(&id) {
            layer.sprite = Some(no);
        } else {
            ensure!(!visible && (0..=999).contains(&id), "undeclared setlayer ID {id}");
        }
        self.layer(SPRITE+no,json!({"id":SPRITE+no,"rect":[0,0,1,1],"order":[1000-no,0],"visible":visible,"paint":{"kind":"solid","color":[0,0,0,0]}}));
        Ok(())
    }

    pub(super) fn plugin_command(
        &mut self,
        cmd: &str,
        t: &mut Tokens,
        host: &mut dyn HostServices,
    ) -> Result<()> {
        let id = if cmd != "exec_dll" {
            let id = number(t, &self.state.vars, 0, 999)?;
            t.comma()?;
            if cmd == "setlayer" {
                number(t, &self.state.vars, 1, i32::MAX)?;
                t.comma()?;
            }
            id
        } else {
            0
        };
        let arg = t.expr(&self.state.vars)?.string()?;
        t.end()?;
        let plugins = &mut self.state.native.plugins;
        plugins.result = 0;
        if cmd == "setlayer" {
            let name = arg.replace('\\', "/").to_ascii_lowercase();
            let name = name.strip_prefix("dll/").unwrap_or(&name);
            ensure!(
                matches!(
                    name,
                    "anm.dll" | "screen.dll" | "nsfukuro.dll" | "wcmpg.dll"
                ),
                "unsupported setlayer DLL {arg:?}"
            );
            plugins.layers.insert(
                id,
                PluginLayer {
                    name: name.into(),
                    ..Default::default()
                },
            );
            return Ok(());
        }
        if cmd == "exec_dll" {
            let arg = arg.replace('\\', "/");
            let arg = if arg.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("dll/")) {
                &arg[4..]
            } else {
                &arg
            };
            let (dll, msg) = arg
                .split_once('/')
                .context("exec_dll requires DLL/function")?;
            match dll.to_ascii_lowercase().as_str() {
                "getkey.dll" => plugins.result = plugins.key(msg)?,
                "fileutil.dll" => {
                    let storage = host.storage(self.client)?;
                    if let Some(dir) = msg.strip_prefix("mkdir ") {
                        let path = VfsPath::new(Mount::Save, &asset(dir)?)?;
                        if let Some(meta) = storage.metadata(Mount::Save, path.relative())? {
                            ensure!(meta.is_directory, "fileutil mkdir target is a file");
                        } else {
                            storage.create_directory(&path)?;
                        }
                    } else if let Some(files) = msg.strip_prefix("filecopy ") {
                        let (src, dst) = files
                            .split_once('|')
                            .context("filecopy source|destination")?;
                        let (src, dst) = (save_path(src)?, save_path(dst)?);
                        if storage.metadata(Mount::Save, src.relative())?.is_some() {
                            storage.write_atomic(&dst, &storage.read(&src)?)?;
                            plugins.result = 1;
                        }
                    } else {
                        bail!("unsupported fileutil.dll message {msg:?}")
                    }
                }
                "nsfukuro.dll" => match msg {
                    "mdeloff" => plugins.cursor_timeout = None,
                    _ if msg.starts_with("mdelon,") => {
                        plugins.cursor_timeout = Some(msg[7..].parse()?)
                    }
                    _ if msg.starts_with('#') => {
                        self.state.native.color = Some(native::color(msg)?)
                    }
                    _ if msg.starts_with("gaiji,") => {
                        let (key, path) =
                            msg[6..].split_once(',').context("gaiji character,path")?;
                        ensure!(key.chars().count() == 1, "gaiji needs one character");
                        plugins
                            .gaiji
                            .insert(key.chars().next().unwrap(), asset(path)?);
                    }
                    _ => bail!("unsupported NSFukuro.dll message {msg:?}"),
                },
                _ => bail!("unsupported exec_dll {arg:?}"),
            }
            return Ok(());
        }
        let layer = plugins
            .layers
            .get_mut(&id)
            .with_context(|| format!("undeclared layer {id}"))?;
        match (layer.name.as_str(), arg.as_str()) {
            ("nsfukuro.dll", "clear" | "fOff" | "fOn") => {
                if arg != "fOn" {
                    layer.size = None;
                }
            }
            ("nsfukuro.dll", msg) if msg.starts_with("fontsize,") => {
                layer.size = Some(msg[9..].parse()?)
            }
            ("anm.dll", "free 1") => layer.file = None,
            ("screen.dll", _) => {}
            ("wcmpg.dll", msg) => {
                let media = 1000 + id as u32;
                let (op, value) = msg.split_once('/').unwrap_or((msg, ""));
                match (op, value) {
                    ("setx" | "sety", v) => layer.xy[usize::from(op == "sety")] = v.parse()?,
                    ("setloop", "0" | "1") => layer.looping = value == "1",
                    ("getvideowidth" | "getvideoheight", "") if msg == op => {
                        if layer.active {
                            plugins.result = host
                                .media_info(self.client, media)?
                                .size
                                .unwrap_or_default()[usize::from(op == "getvideoheight")]
                                as i32;
                        }
                    }
                    ("open", v) if !v.is_empty() => {
                        layer.file = Some(asset(v)?);
                        if layer.active {
                            host.media_request(self.client, MediaRequest::Remove { id: media })?;
                            layer.active = false;
                        }
                    }
                    ("pause" | "play", "") if msg == op && layer.active => {
                        host.media_request(
                            self.client,
                            if op == "pause" {
                                MediaRequest::Pause { id: media }
                            } else {
                                MediaRequest::Resume { id: media }
                            },
                        )?;
                    }
                    ("play", "") if msg == op => {
                        let file = layer.file.clone().context("wcmpg play before open")?;
                        let no = layer.sprite.context("wcmpg needs a bound sprite")?;
                        let looping = layer.looping;
                        let [x, y] = layer.xy;
                        let asset = self
                            .resolve_asset(&file, host)?
                            .with_context(|| format!("wcmpg movie missing: {file}"))?;
                        let path = host.media_request(
                            self.client,
                            MediaRequest::Play {
                                id: media,
                                asset,
                                looping,
                                audio: true,
                                gain: self.state.native.movie_gain(),
                            },
                        )?;
                        self.state
                            .native
                            .plugins
                            .layers
                            .get_mut(&id)
                            .unwrap()
                            .active = true;
                        let sprite = self
                            .state
                            .layers
                            .get_mut(&(SPRITE + no))
                            .context("wcmpg sprite removed")?;
                        sprite["rect"] =
                            json!([x, y, self.config.canvas[0], self.config.canvas[1]]);
                        sprite["paint"] = json!({"kind":"image","asset":path.relative()});
                        self.state.dirty.insert(SPRITE + no);
                        self.flush(host)?;
                    }
                    ("close", "") if msg == op => {
                        if layer.active {
                            host.media_request(self.client, MediaRequest::Remove { id: media })?;
                        }
                        layer.active = false;
                        layer.file = None;
                        if let Some(no) = layer.sprite.take() {
                            if let Some(sprite) = self.state.layers.get_mut(&(SPRITE + no)) {
                                sprite["paint"] = json!({"kind":"solid","color":[0,0,0,0]});
                                self.state.dirty.insert(SPRITE + no);
                                self.flush(host)?;
                            }
                        }
                    }
                    _ => bail!("unsupported wcmpg.dll message {msg:?}"),
                }
            }
            (name, msg) => bail!("unsupported {name} layer message {msg:?}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simultaneous_keys_do_not_cascade() -> Result<()> {
        let mut p = Plugins::default();
        p.key("Trans,37,39")?;
        p.key("Trans,39,37")?;
        p.key("Filter,17")?;
        let mut frame = InputFrame {
            buttons_pressed: buttons::LEFT,
            buttons_down: buttons::CTRL | buttons::RIGHT,
            ..Default::default()
        };
        p.input(&mut frame);
        assert_eq!(frame.buttons_pressed, buttons::RIGHT);
        assert_eq!(frame.buttons_down, buttons::LEFT);
        assert_eq!(p.key("IsDown,17")?, 1);
        assert!(p.key("Other").is_err());
        Ok(())
    }
    #[test]
    fn copies_stay_in_save_mount() {
        assert_eq!(
            save_path("savedata/save01.dat").unwrap().relative(),
            "save1.json"
        );
        for bad in [
            "../evil",
            "savedata/../escape",
            "C:/escape",
            "/root",
            "savedata/save0.dat",
        ] {
            assert!(save_path(bad).is_err());
        }
    }
}
