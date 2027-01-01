// SPDX-License-Identifier: MPL-2.0
//! Scenario CSV rows are zero-based below the header. Only the current
//! translated fragments, cursors and historical text belong to the save.
use super::*;
use std::collections::{BTreeSet, VecDeque};

const MAX_HISTORY: usize = 1 << 20;
const MAX_TABLE: usize = 4 << 20;
const VOICE_LAYER: u32 = 6100;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Tables {
    column: String,
    cursors: BTreeMap<String, usize>,
    pub(super) displayed: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(skip)]
    cache: Option<Arc<(String, Csv)>>,
}

struct Csv {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Csv {
    fn parse(src: &str) -> Result<Self> {
        ensure!(src.len() <= MAX_TABLE, "Light.vn CSV size");
        let mut it = src.trim_start_matches('\u{feff}').chars().peekable();
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut field = String::new();
        let mut quoted = false;
        let mut closed = false;
        let mut cells = 0;
        while let Some(c) = it.next() {
            match c {
                '"' if quoted && it.peek() == Some(&'"') => {
                    field.push('"');
                    it.next();
                }
                '"' if quoted => {
                    quoted = false;
                    closed = true;
                }
                _ if quoted => field.push(c),
                '"' if field.is_empty() && !closed => quoted = true,
                ',' | '\r' | '\n' => {
                    row.push(std::mem::take(&mut field));
                    cells += 1;
                    ensure!(row.len() <= 256 && cells <= 262144, "Light.vn CSV cells");
                    closed = false;
                    if c != ',' {
                        if c == '\r' && it.peek() == Some(&'\n') {
                            it.next();
                        }
                        rows.push(std::mem::take(&mut row));
                    }
                }
                _ => {
                    ensure!(!closed && c != '"', "invalid Light.vn CSV quote");
                    field.push(c);
                }
            }
            ensure!(field.len() <= 65536, "Light.vn CSV field");
        }
        ensure!(!quoted, "unterminated Light.vn CSV field");
        if !row.is_empty() || !field.is_empty() || closed {
            row.push(field);
            rows.push(row);
        }
        ensure!(!rows.is_empty(), "empty Light.vn CSV");
        let headers = rows.remove(0);
        let unique = headers.iter().collect::<BTreeSet<_>>();
        ensure!(
            headers.len() <= 256
                && unique.len() == headers.len()
                && headers.iter().all(|s| s.len() <= 256),
            "invalid Light.vn CSV header"
        );
        ensure!(
            rows.iter().all(|r| r.len() == headers.len()),
            "Light.vn CSV row width"
        );
        Ok(Self { headers, rows })
    }
    fn record(&self, row: usize) -> Result<BTreeMap<String, String>> {
        let fields = self
            .rows
            .get(row)
            .context("Light.vn CSV row out of range")?;
        Ok(self
            .headers
            .iter()
            .cloned()
            .zip(fields.iter().map(|v| v.replace("\\n", "\n")))
            .collect())
    }
}

struct Request {
    file: String,
    row: usize,
    append: bool,
    load: bool,
    target: Option<String>,
}
pub(crate) struct TableTask {
    request: Request,
    job: Task<Csv>,
}

impl Tables {
    pub(super) fn valid(&self) -> bool {
        self.column.len() <= 256
            && self.cursors.len() <= 256
            && self.cursors.keys().all(|n| n.len() <= 1024)
            && self.displayed.len() <= 1025
            && self.displayed.values().all(|m| {
                m.len() <= 256 && m.iter().all(|(k, v)| k.len() <= 256 && v.len() <= 65536)
            })
            && self
                .displayed
                .values()
                .flat_map(|m| m.values())
                .map(String::len)
                .sum::<usize>()
                <= MAX_TABLE
    }
    pub(super) fn forget(&mut self, target: Option<&str>) {
        self.displayed.remove(target.unwrap_or(""));
    }
}

impl Player {
    pub(super) fn table_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        if op == "textTableColumn" {
            let [column] = args else {
                bail!("textTableColumn expects a header")
            };
            ensure!(
                !column.is_empty() && column.len() <= 256,
                "invalid table column"
            );
            let updates = self
                .s
                .letters
                .tables
                .displayed
                .iter()
                .map(|(name, m)| {
                    Ok((
                        name.clone(),
                        m.get(*column)
                            .context("missing Light.vn CSV column")?
                            .clone(),
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            self.s.letters.tables.column = column.to_string();
            for (name, s) in updates {
                let target = (!name.is_empty()).then_some(name.as_str());
                *self.label_text(target)? = s;
                self.refresh_label(h, target, usize::MAX)?;
            }
            return Ok(());
        }
        let load = op == "textTableLoad";
        let (target, args) = if !load
            && args
                .first()
                .is_some_and(|v| self.s.letters.labels.contains_key(*v))
        {
            (Some(args[0].to_owned()), &args[1..])
        } else {
            (self.s.letters.active.clone(), args)
        };
        let [name, rest @ ..] = args else {
            bail!("missing CSV path")
        };
        ensure!(
            name.len() <= 1024 && !self.s.letters.tables.column.is_empty(),
            "Light.vn table needs a column and bounded path"
        );
        let file = path(&self.c.scripts, name)?;
        let row = match rest {
            [n] => self
                .s
                .evaluate(h, self.id, self.dict.as_deref(), n)?
                .try_into()?,
            [] if !load => *self
                .s
                .letters
                .tables
                .cursors
                .get(&file)
                .context("textTableLoad required before sequential reads")?,
            _ => bail!("invalid {op} operands"),
        };
        let request = Request {
            file: file.clone(),
            row,
            load,
            target,
            append: matches!(op, "textTableLineCont" | "textTableCont"),
        };
        if let Some(cached) = self.s.letters.tables.cache.clone().filter(|v| v.0 == file) {
            return self.apply_table(h, request, &cached.1);
        }
        ensure!(self.table.is_none(), "concurrent Light.vn table request");
        let fs = h.storage(self.id)?;
        let job = self.pool.spawn(move |token| {
            token.check()?;
            let asset = fs.open_asset(&VfsPath::new(Mount::Asset, &file)?)?;
            let bytes = crysirror_resource::io::read_all_checked(
                asset.as_ref(),
                MAX_TABLE as u64,
                &|| token.check(),
            )?;
            Csv::parse(std::str::from_utf8(&bytes)?)
        })?;
        self.table = Some(TableTask { request, job });
        Ok(())
    }

    pub(crate) fn poll_table(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(task) = &mut self.table else {
            return Ok(true);
        };
        let Some(csv) = task.job.poll_owner()? else {
            return Ok(false);
        };
        let request = self.table.take().unwrap().request;
        let data = Arc::new((request.file.clone(), csv));
        self.apply_table(h, request, &data.1)?;
        self.s.letters.tables.cache = Some(data);
        Ok(true)
    }

    fn apply_table(&mut self, h: &mut dyn HostServices, request: Request, csv: &Csv) -> Result<()> {
        let Request {
            file,
            row,
            load,
            target,
            append,
        } = request;
        let mut record = csv.record(row)?;
        let column = self.s.letters.tables.column.clone();
        let text = record
            .get(&column)
            .with_context(|| format!("missing Light.vn CSV column {column}"))?
            .clone();
        ensure!(
            self.s.letters.tables.cursors.len() < 256
                || self.s.letters.tables.cursors.contains_key(&file),
            "Light.vn table limit"
        );
        if !load {
            let key = target.clone().unwrap_or_default();
            if append {
                let previous = self.label_text(target.as_deref())?.clone();
                let map = self.s.letters.tables.displayed.get(&key);
                for (k, v) in &mut record {
                    let prefix = map.and_then(|m| m.get(k)).unwrap_or(&previous);
                    ensure!(prefix.len() + v.len() <= 65536, "Light.vn table line limit");
                    v.insert_str(0, prefix);
                }
            }
            let saved = std::mem::replace(&mut self.s.letters.active, target);
            let result = self.line_text(h, &text, append, false);
            self.s.letters.active = saved;
            result?;
            self.s.letters.tables.displayed.insert(key, record);
            ensure!(
                self.s.letters.tables.valid(),
                "Light.vn table display limit"
            );
        }
        self.s
            .letters
            .tables
            .cursors
            .insert(file, row + usize::from(!load));
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
struct Entry {
    body: String,
    voice: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Backlog {
    pub(super) target: Option<String>,
    entries: VecDeque<Entry>,
    enabled: bool,
    speaker: String,
    prefix: String,
    offset: [i32; 2],
    buttons: Vec<String>,
    overwrite: bool,
    pub(super) open: bool,
    scroll: usize,
    icons: Vec<([i32; 4], String)>,
    hovered: Option<usize>,
    /// Mark of the position in the early releases: image, left, top, travel.
    ball: Option<(String, [i32; 3])>,
}
impl Default for Backlog {
    fn default() -> Self {
        Self {
            target: None,
            entries: Default::default(),
            enabled: true,
            speaker: String::new(),
            prefix: "\n".into(),
            offset: [0; 2],
            buttons: vec![],
            overwrite: true,
            open: false,
            scroll: 0,
            icons: vec![],
            hovered: None,
            ball: None,
        }
    }
}
impl Backlog {
    pub(super) fn clear_icons(&mut self, ops: &mut Vec<Json>) {
        for i in 0..self.icons.len() {
            ops.push(json!({"op":"remove","id":VOICE_LAYER+i as u32}));
        }
        self.icons.clear();
        self.hovered = None;
    }
    pub(super) fn valid(&self) -> bool {
        self.entries.len() <= 4096
            && self.entries.iter().map(|e| e.body.len()).sum::<usize>() <= MAX_HISTORY
            && self.icons.len() <= 129
            && self.hovered.is_none_or(|i| i < self.icons.len())
            && self.buttons.len() <= 2
            && self.buttons.iter().all(|s| s.len() <= 1024)
            && self
                .entries
                .iter()
                .all(|e| e.voice.as_ref().is_none_or(|s| s.len() <= 1024))
            && self.speaker.len() <= 4096
            && self.prefix.len() <= 4096
    }
    pub(super) fn add(&mut self, body: &str, append: bool, voice: Option<String>) {
        if !append || self.entries.is_empty() {
            let mut text = if self.entries.is_empty() {
                String::new()
            } else {
                self.prefix.clone()
            };
            text.push_str(&self.speaker);
            self.entries.push_back(Entry { body: text, voice });
        }
        let entry = self.entries.back_mut().unwrap();
        entry.body.push_str(body);
        let mut size = self.entries.iter().map(|e| e.body.len()).sum::<usize>();
        while self.entries.len() > 4096 || size > MAX_HISTORY {
            size -= self.entries.pop_front().unwrap().body.len();
        }
    }
    pub(super) fn record(&mut self, body: &str, append: bool, voice: Option<String>) {
        if self.enabled && !self.open {
            self.add(body, append, voice);
        }
    }
    pub(super) fn detach(&mut self, name: &str) {
        if self.target.as_deref() == Some(name) {
            self.target = None;
            self.open = false;
        }
    }
}

impl Player {
    pub(super) fn backlog_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        a: &[&str],
    ) -> Result<()> {
        let b = &mut self.s.letters.history;
        match (op, a) {
            ("backlogConfig", [name, files @ ..]) if files.len() <= 2 => {
                ensure!(
                    self.s.letters.labels.get(*name).is_some_and(|l| l.window),
                    "backlog needs a textbox"
                );
                b.target = Some(name.to_string());
                b.buttons = files.iter().map(|s| s.to_string()).collect();
                b.open = false;
                b.scroll = 0;
                if self.s.letters.active.as_deref() == Some(name) {
                    self.s.letters.active = None;
                }
            }
            ("backlogConfig", [name, ball, x, y, travel, files @ ..]) => {
                let place = [x.parse()?, y.parse()?, travel.parse()?];
                b.ball = Some((ball.to_string(), place));
                let args: Vec<_> = std::iter::once(*name)
                    .chain(files.iter().copied())
                    .collect();
                return self.backlog_command(h, op, &args);
            }
            ("backlogShow", []) => {
                ensure!(b.target.is_some(), "backlog needs a textbox");
                b.open = true;
                b.scroll = 0;
            }
            ("backlogHide", []) => b.open = false,
            ("backlogVoiceOffset", [x, y]) => b.offset = [x.parse()?, y.parse()?],
            ("backlogVoiceOverwrite", [flag]) => b.overwrite = flag.parse()?,
            ("backlogCurSpeaker", [s]) => b.speaker = s.replace("\\n", "\n"),
            ("backlogNewPagePrefix", [s]) => b.prefix = s.replace("\\n", "\n"),
            ("backlogAddLines", [flag]) => b.enabled = flag.parse()?,
            ("backlogAddLineCont", [s]) => b.add(&s.replace("\\n", "\n"), true, None),
            ("backlogReset", []) => {
                b.entries.clear();
                b.scroll = 0;
            }
            ("backlog_scroll", [n]) => {
                let n = n.parse::<i32>()?;
                b.scroll = b.scroll.saturating_add_signed(-(i64::from(n)) as isize);
                if n > 0 && b.scroll == 0 {
                    self.s.events.blocked = false;
                    self.s.click = false;
                    self.s.wait = None;
                }
            }
            _ => bail!("invalid {op} operands"),
        }
        ensure!(b.valid(), "invalid Light.vn backlog");
        if b.target.is_some() && (b.open || matches!(op, "backlogConfig" | "backlogHide")) {
            self.render_history(h, None)?;
        }
        Ok(())
    }

    pub(crate) fn scroll_history_to(
        &mut self,
        h: &mut dyn HostServices,
        percent: f64,
    ) -> Result<()> {
        if self.s.letters.history.open {
            self.render_history(h, Some(percent))?;
        }
        Ok(())
    }
    fn render_history(&mut self, h: &mut dyn HostServices, percent: Option<f64>) -> Result<()> {
        let history = &self.s.letters.history;
        let button = history
            .buttons
            .first()
            .filter(|_| history.open)
            .map(|f| self.s.image(h, self.id, f))
            .transpose()?;
        let ball = history
            .ball
            .as_ref()
            .filter(|_| history.open)
            .map(|(f, place)| anyhow::Ok((self.s.image(h, self.id, f)?, *place)))
            .transpose()?;
        let b = &mut self.s.letters.history;
        let name = b.target.as_ref().context("backlog needs a textbox")?;
        let id = self
            .s
            .pictures
            .get(name)
            .context("missing backlog layer")?
            .id;
        let label = self
            .s
            .letters
            .labels
            .get_mut(name)
            .context("missing backlog textbox")?;
        let mut ops = vec![json!({"op":"set_opacity","id":id,"opacity":if b.open{255}else{0}})];
        b.clear_icons(&mut ops);
        if b.open {
            let [x, y, _, height] = label.rect;
            let line = i32::from(if label.style.line == 0 {
                label.style.size
            } else {
                label.style.line
            })
            .saturating_add(label.style.gap[1])
            .max(1);
            let capacity = (height / line).clamp(1, 128) as usize;
            let mut rows = vec![];
            for entry in &b.entries {
                let mut voice = entry.voice.as_ref();
                let body = entry.body.strip_prefix('\n').unwrap_or(&entry.body);
                for part in body.split('\n') {
                    rows.push((part, if part.is_empty() { None } else { voice.take() }));
                }
            }
            let limit = rows.len().saturating_sub(capacity);
            b.scroll = if let Some(percent) = percent {
                ((1. - percent.clamp(0., 100.) / 100.) * limit as f64).round() as usize
            } else {
                b.scroll.min(limit)
            };
            let at = if limit == 0 {
                100.
            } else {
                100. - 100. * b.scroll as f64 / limit as f64
            };
            self.s
                .vars
                .insert("vn_backlog_pos".into(), expr::Value::Num(at));
            let end = rows.len() - b.scroll;
            let visible = &rows[end.saturating_sub(capacity)..end];
            label.content = visible
                .iter()
                .map(|(s, _)| *s)
                .collect::<Vec<_>>()
                .join("\n");
            ensure!(
                label.content.len() <= 65536,
                "Light.vn visible backlog limit"
            );
            let paint =
                label
                    .style
                    .paint(h, self.id, &label.content, label.rect, false, usize::MAX)?;
            ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
            if let Some(((paint, [w, hgt]), [left, top, travel])) = ball {
                let top = top.saturating_add((f64::from(travel) * at / 100.) as i32);
                let rect = [
                    left.saturating_sub(x),
                    top.saturating_sub(y),
                    w as i32,
                    hgt as i32,
                ];
                let i = VOICE_LAYER;
                ops.push(json!({"op":"put","layer":{"id":i,"parent":id,"order":[label.order,i],"rect":rect,"paint":paint}}));
                // No file: the mark does not react.
                b.icons
                    .push(([left, top, w as i32, hgt as i32], String::new()));
            }
            if let Some((paint, [w, hgt])) = button {
                for (n, (_, voice)) in visible.iter().enumerate() {
                    let Some(file) = voice else { continue };
                    let dx = b.offset[0];
                    let dy = (n as i32 + 1)
                        .saturating_mul(line)
                        .saturating_add(b.offset[1]);
                    let i = VOICE_LAYER + b.icons.len() as u32;
                    ops.push(json!({"op":"put","layer":{"id":i,"parent":id,"order":[label.order,i],"rect":[dx,dy,w,hgt],"paint":paint}}));
                    b.icons.push((
                        [
                            x.saturating_add(dx),
                            y.saturating_add(dy),
                            w as i32,
                            hgt as i32,
                        ],
                        file.to_string(),
                    ));
                }
            }
        }
        self.publish(h, json!(ops))
    }

    pub(super) fn poll_history(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
    ) -> Result<()> {
        if !self.s.letters.history.open {
            return Ok(());
        }
        let pressed = self.s.pressed;
        if pressed & (buttons::WHEEL_UP | buttons::WHEEL_DOWN) != 0 {
            let direction = if pressed & buttons::WHEEL_UP != 0 {
                "-1"
            } else {
                "1"
            };
            self.backlog_command(h, "backlog_scroll", &[direction])?;
        }
        let b = &self.s.letters.history;
        let hover = b.icons.iter().position(|([x, y, w, h], file)| {
            !file.is_empty()
                && input.pointer_x >= *x
                && input.pointer_x < x.saturating_add(*w)
                && input.pointer_y >= *y
                && input.pointer_y < y.saturating_add(*h)
        });
        if hover != b.hovered && b.buttons.len() == 2 {
            let mut ops = vec![];
            for i in b.hovered.into_iter().chain(hover) {
                let (paint, _) =
                    self.s
                        .image(h, self.id, &b.buttons[usize::from(Some(i) == hover)])?;
                ops.push(json!({"op":"set_paint","id":VOICE_LAYER+i as u32,"paint":paint}));
            }
            self.publish(h, json!(ops))?;
        }
        if let Some(i) = hover
            && pressed & buttons::MOUSE_LEFT != 0
        {
            let file = b.icons[i].1.clone();
            let exclusive = b.overwrite;
            if exclusive {
                for voice in self.s.sound.voice_names() {
                    if let Some(ch) = self.s.channels.get(&voice) {
                        self.audio.stop(h, *ch, 0.)?;
                    }
                }
            }
            let name = format!("_lv_backlog_{i}");
            self.sound(
                h,
                if exclusive { "voice" } else { "bgvoice" },
                &[&name, &file],
                false,
            )?;
            self.s.pressed &= !buttons::MOUSE_LEFT;
        }
        self.s.letters.history.hovered = hover;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Host, player};
    use super::*;
    #[test]
    fn csv_translation_cursor_append_and_restore() -> Result<()> {
        let csv = Csv::parse("\u{feff}en,ja\r\n\"One, \"\"two\"\"\",甲\nThree,乙\n")?;
        assert_eq!(csv.record(0)?["en"], "One, \"two\"");
        assert!(Csv::parse("a,a\na,b").is_err());
        assert!(Csv::parse("en,ja\n\"x").is_err());
        let mut p = player()?;
        let mut h = Host::default();
        p.s.letters.tables.cache = Some(Arc::new(("Scripts/a.csv".into(), csv)));
        p.table_command(&mut h, "textTableColumn", &["en"])?;
        p.table_command(&mut h, "textTableLoad", &["a.csv", "0"])?;
        p.table_command(&mut h, "textTableLine", &["a.csv"])?;
        p.table_command(&mut h, "textTableLineCont", &["a.csv"])?;
        assert_eq!(p.s.text, "One, \"two\"Three");
        let state = serde_json::to_vec(&p.s.letters)?;
        p.s.letters = serde_json::from_slice(&state)?;
        assert!(p.s.letters.tables.cache.is_none());
        assert_eq!(p.s.letters.tables.cursors["Scripts/a.csv"], 2);
        p.table_command(&mut h, "textTableColumn", &["ja"])?;
        assert_eq!(p.s.text, "甲乙");
        assert!(p.table_command(&mut h, "textTableColumn", &["fr"]).is_err());
        Ok(())
    }
    #[test]
    fn history_config_page_scroll_and_voice_hit_area() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.letter_command(
            &mut h,
            "textbox",
            &["history", "1", "2", "8", "250", "20", "default", "20"],
            false,
        )?;
        p.backlog_command(
            &mut h,
            "backlogConfig",
            &["history", "play.png", "hover.png"],
        )?;
        p.backlog_command(&mut h, "backlogCurSpeaker", &["A "])?;
        p.s.letters
            .history
            .record("one", false, Some("clip.ogg".into()));
        p.s.letters.history.record("two", false, None);
        p.backlog_command(&mut h, "backlogShow", &[])?;
        assert_eq!(p.s.letters.labels["history"].content, "A two");
        p.backlog_command(&mut h, "backlog_scroll", &["-1"])?;
        assert_eq!(p.s.letters.labels["history"].content, "A one");
        assert_eq!(p.s.letters.history.icons[0].0, [1, 22, 8, 6]);
        p.scroll_history_to(&mut h, 100.)?;
        assert_eq!(p.s.letters.labels["history"].content, "A two");
        p.scroll_history_to(&mut h, 0.)?;
        assert_eq!(p.s.letters.labels["history"].content, "A one");
        p.backlog_command(&mut h, "backlogHide", &[])?;
        assert!(p.s.letters.history.icons.is_empty());
        let args = [
            "history",
            "ball.png",
            "90",
            "10",
            "30",
            "play.png",
            "hover.png",
        ];
        p.backlog_command(&mut h, "backlogConfig", &args)?;
        p.backlog_command(&mut h, "backlogShow", &[])?;
        assert_eq!(
            p.s.letters.history.icons[0],
            ([90, 40, 8, 6], String::new())
        );
        p.scroll_history_to(&mut h, 0.)?;
        assert_eq!(p.s.letters.history.icons[0].0[1], 10);
        p.backlog_command(&mut h, "backlogHide", &[])?;
        p.backlog_command(&mut h, "backlogReset", &[])?;
        assert!(p.s.letters.history.entries.is_empty());
        Ok(())
    }
}
