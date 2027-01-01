// SPDX-License-Identifier: MPL-2.0
//! The scene reader compiles token lists into statement slots. Numeric tags
//! below belong to the interpreter, not a byte offset into the source.
use super::*;
use crate::vm::Value;

pub(crate) const MAX_SOURCE: u64 = 8 << 20;
pub(crate) const MAX_LOCALS: usize = 65536;

enum Form {
    List(Vec<Form>),
    Atom(String),
    Literal(String),
}
impl Form {
    fn list(&self) -> Result<&[Form]> {
        if let Self::List(v) = self {
            Ok(v)
        } else {
            bail!("expected A3 list")
        }
    }
    fn atom(&self) -> Result<&str> {
        if let Self::Atom(v) = self {
            Ok(v)
        } else {
            bail!("expected A3 symbol")
        }
    }
    fn number(&self) -> Result<i32> {
        let v = self.atom()?;
        if let Some(h) = v.strip_prefix("0x").or_else(|| v.strip_prefix("#x")) {
            Ok(u32::from_str_radix(h, 16)? as i32)
        } else {
            Ok(v.parse()
                .with_context(|| format!("invalid A3 integer {v}"))?)
        }
    }
}
struct Reader<'a> {
    rest: &'a str,
    count: usize,
}
impl Reader<'_> {
    fn skip(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            if !self.rest.starts_with(';') {
                return;
            }
            self.rest = self.rest.split_once(['\r', '\n']).map_or("", |v| v.1);
        }
    }
    fn read(&mut self, depth: usize) -> Result<Form> {
        ensure!(
            depth < 64 && self.count < 180_000,
            "A3 nesting or node limit"
        );
        self.count += 1;
        self.skip();
        if let Some(tail) = self.rest.strip_prefix('(') {
            self.rest = tail;
            let mut out = Vec::new();
            loop {
                self.skip();
                if let Some(tail) = self.rest.strip_prefix(')') {
                    self.rest = tail;
                    return Ok(Form::List(out));
                }
                out.push(self.read(depth + 1)?);
            }
        }
        if let Some(tail) = self.rest.strip_prefix('"') {
            let mut s = String::new();
            let mut chars = tail.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => {
                        self.rest = chars.as_str();
                        return Ok(Form::Literal(s));
                    }
                    '\\' => {
                        let escaped = match chars.next().context("unterminated A3 escape")? {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            c @ ('"' | '\\') => c,
                            c => {
                                s.push('\\');
                                c
                            }
                        };
                        s.push(escaped);
                    }
                    _ => s.push(ch),
                }
            }
            bail!("unterminated A3 string")
        }
        let n = self
            .rest
            .find(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ';' | '"'))
            .unwrap_or(self.rest.len());
        ensure!(n > 0, "unexpected A3 delimiter or EOF");
        let (s, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(Form::Atom(s.to_owned()))
    }
}

pub(crate) enum Expr {
    Const(Value),
    Op(u8, Vec<Expr>),
}

// libscr 52OKZ100, expression builder 0x4a70 and execution table 0x7a68.
const NAMES: [&str; 49] = [
    "minus",
    "bitwise-not",
    "boolean-not",
    "bop-add",
    "bop-sub",
    "bop-mul",
    "bop-div",
    "bop-mod",
    "bop-shift-left",
    "bop-shift-right",
    "bop-shift-right-unsigned",
    "bop-less?",
    "bop-great?",
    "bop-less-equal?",
    "bop-great-equal?",
    "bop-equal?",
    "bop-not-equal?",
    "bop-bit-and",
    "bop-bit-or",
    "bop-bit-xor",
    "bop-logical-and",
    "bop-logical-or",
    "bop-logical-xor",
    "three-op",
    "idref-acc",
    "idref-reflag",
    "idref-sce",
    "idref-bit",
    "idref-flag",
    "idref-word",
    "idref-local",
    "assign-acc",
    "assign-reflag",
    "assign-bit",
    "assign-flag",
    "assign-word",
    "assign-local",
    "pre-incr-acc",
    "pre-incr-reflag",
    "pre-incr-bit",
    "pre-incr-flag",
    "pre-incr-word",
    "pre-incr-local",
    "pre-decr-acc",
    "pre-decr-reflag",
    "pre-decr-bit",
    "pre-decr-flag",
    "pre-decr-word",
    "pre-decr-local",
];

fn op(f: &Form) -> Result<(&str, &[Form])> {
    let (tag, args) = f.list()?.split_first().context("empty A3 instruction")?;
    Ok((
        tag.atom()?
            .strip_prefix("a3:")
            .context("missing a3: prefix")?,
        args,
    ))
}
fn expr(f: &Form) -> Result<Expr> {
    Ok(match f {
        Form::Atom(_) => Expr::Const(Value::Int(f.number()?)),
        Form::Literal(s) => Expr::Const(Value::Text(s.clone())),
        Form::List(_) => {
            let (name, args) = op(f)?;
            let code = NAMES
                .iter()
                .position(|n| *n == name)
                .with_context(|| format!("unknown A3 expression {name}"))?
                as u8
                + 16;
            let n = match code {
                40..=42 | 53 | 54 | 59 | 60 => 0,
                19..=38 | 49..=52 => 2,
                39 => 3,
                _ => 1,
            };
            ensure!(args.len() == n, "{name} expects {n} arguments");
            Expr::Op(code, args.iter().map(expr).collect::<Result<_>>()?)
        }
    })
}
pub(crate) enum Statement {
    Eval(Expr, bool),
    User(Vec<Expr>),
    Far(Expr, Expr),
    Sub(Expr),
    Jump(Expr),
    Return,
    Branch(Option<bool>, i32),
    Switch(BTreeMap<i32, i32>, i32),
    Label(i32),
}

fn statement(form: &Form, pc: usize) -> Result<Statement> {
    use Statement::*;
    let (name, args) = op(form)?;
    Ok(match (name, args) {
        ("eval" | "eval-noeffect", [arg]) => Eval(expr(arg)?, name == "eval"),
        ("call-user-func", [_, ..]) => {
            ensure!(args.len() <= 1024, "Userfunc argument limit");
            User(args.iter().map(expr).collect::<Result<_>>()?)
        }
        ("send-string", [command, mark]) => {
            let first = match command {
                Form::Literal(s) => Value::Text(s.clone()),
                _ => Value::Int(match command.atom()? {
                    "clear" => -1,
                    "wait-e" => -2,
                    "wait-w" => -3,
                    token => bail!("unknown send-string token {token}"),
                }),
            };
            User(vec![
                Expr::Const(Value::Int(-1)),
                Expr::Const(first),
                Expr::Const(Value::Int(mark.number()?)),
            ])
        }
        ("call-far", [p, s]) => Far(expr(p)?, expr(s)?),
        ("call-sub", [s]) => Sub(expr(s)?),
        ("jump", [p]) => Jump(expr(p)?),
        ("return", []) => Return,
        ("goto" | "if" | "ifnot", [label]) => Branch(
            match name {
                "if" => Some(true),
                "ifnot" => Some(false),
                _ => None,
            },
            label.number()?,
        ),
        ("label", [n]) => Label(n.number()?),
        ("switch", cases) => {
            let mut map = BTreeMap::new();
            let mut fallback = pc as i32;
            for pair in cases {
                let [key, label] = pair.list()? else {
                    bail!("invalid A3 switch case")
                };
                let label = label.number()?;
                if let Ok(n) = key.number() {
                    map.insert(n, label);
                } else {
                    key.atom()?;
                    fallback = label;
                }
            }
            Switch(map, fallback)
        }
        _ => bail!("unsupported A3 statement or arity {name}/{}", args.len()),
    })
}

pub(crate) struct Routine {
    pub locals: usize,
    pub code: Vec<Statement>,
    pub labels: BTreeMap<i32, usize>,
}
pub(crate) struct Program(pub BTreeMap<(bool, i32), Routine>);
fn decode(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>> {
    ensure!(bytes.len() as u64 <= MAX_SOURCE, "oversized Bruns script");
    ensure!(
        !bytes.starts_with(b"EENZ") && !bytes.starts_with(b"EENC"),
        "Bruns asset mount did not provide a logical A3 stream"
    );
    let (encoding, skip) = encoding_rs::Encoding::for_bom(bytes).unwrap_or_else(|| {
        if std::str::from_utf8(bytes).is_ok() {
            (encoding_rs::UTF_8, 0)
        } else {
            (encoding_rs::SHIFT_JIS, 0)
        }
    });
    let text = encoding
        .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
        .context("malformed Bruns text encoding")?;
    Ok(text)
}
pub(crate) fn parse(bytes: &[u8]) -> Result<Program> {
    let text = decode(bytes)?;
    let mut reader = Reader {
        rest: text.trim_end_matches('\0'),
        count: 0,
    };
    let mut entries = BTreeMap::new();
    loop {
        reader.skip();
        if reader.rest.is_empty() {
            break;
        }
        let def = reader.read(0)?;
        let (tag, items) = op(&def)?;
        let sub = match tag {
            "define-set" => false,
            "define-sub" => true,
            _ => bail!("unknown A3 definition {tag}"),
        };
        let (header, statements) = items.split_first().context("empty A3 definition")?;
        let [id, locals] = header.list()? else {
            bail!("expected (number local-count)")
        };
        let id = id.number()?;
        let locals = usize::try_from(locals.number()?)?;
        ensure!(
            id >= 0 && locals <= MAX_LOCALS,
            "invalid A3 definition or locals"
        );
        let mut labels = BTreeMap::new();
        let mut code = Vec::new();
        for (pc, form) in statements.iter().enumerate() {
            let stmt = statement(form, pc).with_context(|| format!("{tag} {id}, PC {pc}"))?;
            if let Statement::Label(n) = stmt {
                ensure!(n >= 0, "negative label");
                labels.insert(n, pc);
            }
            code.push(stmt);
        }
        ensure!(
            entries
                .insert(
                    (sub, id),
                    Routine {
                        locals,
                        code,
                        labels
                    }
                )
                .is_none(),
            "duplicate A3 definition {id}"
        );
    }
    ensure!(!entries.is_empty(), "empty A3 program");
    Ok(Program(entries))
}

/// Check a logical entry scene without starting the VM or resolving assets.
pub fn entry_available(bytes: &[u8], set: i32) -> Result<bool> {
    Ok(parse(bytes)?.0.contains_key(&(false, set)))
}

// 0x24a00 dispatches config sections. Constants use dotted pairs (0x25ff0),
// while window and resource properties are ordinary two-item forms.
#[derive(Clone, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    #[serde(default)]
    pub points: BTreeMap<i32, FlowPoint>,
    #[serde(default)]
    pub parts: BTreeMap<i32, Part>,
    #[serde(default)]
    pub message: Option<MessageWindow>,
    #[serde(default)]
    pub colors: BTreeMap<i32, [u8; 4]>,
    pub flags: BTreeMap<i32, i32>,
    pub strings: BTreeMap<i32, String>,
    names: BTreeMap<String, String>,
    digits: BTreeMap<String, usize>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FlowPoint {
    pub kind: i32,
    pub initial: i32,
    pub x: i32,
    pub y: i32,
    pub page: i32,
    pub image: i32,
    pub text: [String; 2],
}
impl Settings {
    fn flow(&mut self, items: &[Form]) -> Result<()> {
        for item in items {
            let Some((tag, values)) = item.list()?.split_first() else {
                continue;
            };
            if tag.atom()?.trim_start_matches(':') != "spMap" {
                continue;
            }
            let entries = if let [Form::List(group)] = values
                && matches!(group.first(), Some(Form::List(_)))
            {
                group.as_slice()
            } else {
                values
            };
            for entry in entries {
                let Some((key, fields)) = entry.list()?.split_first() else {
                    continue;
                };
                let index = key.number()?;
                let fields = if let [Form::Atom(dot), Form::List(f)] = fields
                    && dot == "."
                {
                    f.as_slice()
                } else {
                    fields
                };
                let mut p = FlowPoint::default();
                for field in fields {
                    let f = field.list()?;
                    let Some((name, tail)) = f.split_first() else {
                        continue;
                    };
                    let value = tail.last().context("missing Bruns flow property")?;
                    match name.atom()?.trim_start_matches(':') {
                        "type" => p.kind = value.number()?,
                        "initialState" => p.initial = value.number()?,
                        "x" => p.x = value.number()?,
                        "y" => p.y = value.number()?,
                        "page" => p.page = value.number()?,
                        "imageNo" => p.image = value.number()?,
                        key @ ("text1" | "text2") => {
                            if let Form::Literal(t) = value {
                                p.text[usize::from(key == "text2")] = t.clone();
                            }
                        }
                        _ => (),
                    }
                }
                ensure!(self.points.len() < 4096, "Bruns flow point limit");
                self.points.insert(index, p);
            }
        }
        Ok(())
    }

    pub fn numbered(&self, music: bool, n: i32) -> String {
        let (kind, dir, prefix, width) = if music {
            ("music", "music", "bruns", 2)
        } else {
            ("sound", "effect", "efc", 4)
        };
        self.path(kind, dir, prefix, width, "um3", n)
    }
    pub fn graphic(&self, movie: bool, n: i32) -> Result<String> {
        if movie {
            let ext = self
                .names
                .get(":movie-extension")
                .context("numeric Bruns movie requires :movie-extension")?;
            let basename = self
                .names
                .get(":movie-basename")
                .context("numeric Bruns movie requires :movie-basename")?;
            let width = *self
                .digits
                .get(":movie-num-digits")
                .context("numeric Bruns movie requires :movie-num-digits")?;
            Ok(self.path("movie", "movie", basename, width, ext, n))
        } else {
            Ok(self.path("image", "image", "grp", 4, "png", n))
        }
    }
    pub(crate) fn path(
        &self,
        kind: &str,
        dir: &str,
        prefix: &str,
        width: usize,
        ext: &str,
        n: i32,
    ) -> String {
        let name = |key: &str, default: &str| {
            self.names
                .get(&format!(":{kind}-{key}"))
                .cloned()
                .unwrap_or_else(|| default.to_owned())
        };
        let w = self
            .digits
            .get(&format!(":{kind}-num-digits"))
            .copied()
            .unwrap_or(width)
            .min(12);
        format!(
            "{}/{}{n:0w$}.{}",
            name("basedir", dir),
            name("basename", prefix),
            name("extension", ext)
        )
    }
    pub fn voice(&self, speaker: i32, index: i32) -> String {
        let name = |key: &str, default: &str| {
            self.names
                .get(key)
                .cloned()
                .unwrap_or_else(|| default.to_owned())
        };
        let digits =
            |key: &str, default: usize| self.digits.get(key).copied().unwrap_or(default).min(12);
        let w = digits(":voice-scene-num-digits", 2);
        let v = digits(":voice-voice-num-digits", 5);
        format!(
            "{}/{speaker:0w$}/{}{speaker:0w$}{index:0v$}.{}",
            name(":voice-basedir", "voice"),
            name(":voice-voice-prefix", "K"),
            name(":voice-extension", "um3")
        )
    }
}

impl Config {
    /// Read logical window, constant and audio resource settings. None
    /// selects the standalone 52OKZ100 scene and numbering conventions.
    pub fn from_settings(directory: String, bytes: Option<&[u8]>) -> Result<Self> {
        let mut cfg = Self {
            directory,
            scene: 0,
            set: 0,
            canvas: [800, 600],
            settings: Default::default(),
        };
        let Some(bytes) = bytes else { return Ok(cfg) };
        let data = decode(bytes)?;
        let mut reader = Reader {
            rest: data.trim_end_matches('\0'),
            count: 0,
        };
        loop {
            reader.skip();
            if reader.rest.is_empty() {
                break;
            }
            let top = reader.read(0)?;
            if matches!(top.list()?.first(), Some(Form::List(_))) {
                for section in top.list()? {
                    cfg.section(section)?;
                }
            } else {
                cfg.section(&top)?
            }
        }
        Ok(cfg)
    }
    fn section(&mut self, section: &Form) -> Result<()> {
        let Some((name, items)) = section.list()?.split_first() else {
            return Ok(());
        };
        let tag = name.atom()?;
        if tag == ":message-window" {
            self.settings.message = Some(MessageWindow::read(items, self.canvas)?);
            return Ok(());
        }
        if tag == ":script" {
            if let Some(n) = property(items, "initial-script") {
                self.scene = n.number()?;
                ensure!(self.scene >= 0, "negative Bruns initial script");
            }
            return Ok(());
        }
        if tag == ":parts" {
            return self.settings.parts(items);
        }
        if tag == ":flowmode" {
            return self.settings.flow(items);
        }
        if tag == ":color-table" {
            for (i, item) in items.iter().enumerate() {
                let nums = item.list()?;
                let (key, rgba) = match nums {
                    [key, Form::Atom(dot), Form::List(c)] if dot == "." => {
                        (key.number()?, c.as_slice())
                    }
                    [key, _, _, _, _] => (key.number()?, &nums[1..]),
                    _ => (i as i32, nums),
                };
                if let [r, g, b, a] = rgba {
                    self.settings.colors.insert(
                        key,
                        [r.number()?, g.number()?, b.number()?, a.number()?]
                            .map(|n| n.clamp(0, 255) as u8),
                    );
                }
            }
            return Ok(());
        }
        if !matches!(
            tag,
            ":flag-constants" | ":string-constants" | ":window" | ":resource"
        ) {
            return Ok(());
        }
        for item in items {
            let pair = item.list()?;
            if matches!(tag, ":flag-constants" | ":string-constants") {
                let [key, Form::Atom(dot), value] = pair else {
                    bail!("expected Bruns dotted constant pair")
                };
                ensure!(dot == ".", "invalid Bruns constant pair");
                let index = key.number()?;
                if index < 0 {
                    continue;
                }
                if tag == ":flag-constants" {
                    self.settings.flags.insert(index, value.number()?);
                } else if let Form::Literal(s) = value {
                    self.settings.strings.insert(index, s.clone());
                } else {
                    bail!("invalid Bruns string constant")
                }
                continue;
            }
            let [property, value, ..] = pair else {
                bail!("missing Bruns property value")
            };
            let key = property.atom()?;
            if tag == ":window" && matches!(key, ":window-width" | ":window-height") {
                let n = value.number()?;
                ensure!((64..=8192).contains(&n), "invalid Bruns window dimensions");
                self.canvas[usize::from(key == ":window-height")] = n as u32;
            }
            if tag == ":resource"
                && [
                    ":voice-",
                    ":music-",
                    ":sound-",
                    ":image-",
                    ":streamanime-",
                    ":movie-",
                    ":cellimage-",
                    ":parts-",
                    ":cursor-",
                    ":storage-",
                ]
                .iter()
                .any(|s| key.starts_with(s))
            {
                if key.ends_with("-num-digits") {
                    let n = value.number()?;
                    ensure!((0..=12).contains(&n), "invalid Bruns resource digit count");
                    self.settings.digits.insert(key.to_owned(), n as usize);
                } else if let Form::Literal(s) = value {
                    ensure!(s.len() <= 4096, "Bruns resource string too long");
                    self.settings.names.insert(key.to_owned(), s.clone());
                }
            }
        }
        Ok(())
    }
}

fn undot(values: &[Form]) -> &[Form] {
    match values {
        [Form::Atom(dot), tail @ ..] if dot == "." => tail,
        _ => values,
    }
}

// StreamAnimeConfig, RVA 0x2a4d9. Each record owns a URL, an optional
// source rectangle, and a hold time. Only metadata is read on this worker.
pub(crate) fn stream(bytes: &[u8]) -> Result<gl::Stream> {
    let data = decode(bytes)?;
    let mut r = Reader {
        rest: data.trim_end_matches('\0'),
        count: 0,
    };
    let mut forms = Vec::new();
    loop {
        r.skip();
        if r.rest.is_empty() {
            break;
        }
        forms.push(r.read(0)?);
    }
    let sections = match forms.as_slice() {
        [Form::List(v)] if matches!(v.first(), Some(Form::List(_))) => v.as_slice(),
        v => v,
    };
    let mut basename = None;
    let mut digits = 0usize;
    let mut extension = None;
    let mut list = None;
    let mut start = 0;
    for item in sections {
        let Some((key, tail)) = item.list()?.split_first() else {
            continue;
        };
        let tail = undot(tail);
        match (key.atom()?.trim_start_matches(':'), tail) {
            ("image-basename", [Form::Literal(s)]) => basename = Some(s),
            ("image-extension", [Form::Literal(s)]) => extension = Some(s),
            ("image-num-digits", [n]) => digits = n.number()?.clamp(0, 12) as usize,
            ("loop-index", [n]) => start = n.number()?.max(0) as usize,
            ("piclist", values) => list = Some(values),
            _ => {}
        }
    }
    let records = match list.context("missing Bruns piclist")? {
        [Form::List(v)] if matches!(v.first(),Some(Form::List(row)) if matches!(row.first(),Some(Form::List(_)))) => {
            v.as_slice()
        }
        v => v,
    };
    ensure!(
        (1..=8192).contains(&records.len()) && start < records.len(),
        "invalid Bruns piclist length or loop index"
    );
    let mut frames = Vec::with_capacity(records.len());
    let mut end = 0;
    let mut bytes = 0;
    for item in records {
        let mut asset = None;
        let mut crop = [-1, 0, 0, 0];
        let mut ms = None;
        for field in item.list()? {
            let Some((key, values)) = field.list()?.split_first() else {
                continue;
            };
            let values = undot(values);
            match (key.atom()?.trim_start_matches(':'), values) {
                ("rect", [list @ Form::List(_)]) => crop = vector(list)?,
                ("url", [Form::Literal(name)]) => asset = Some(name.clone()),
                ("url", [n]) => {
                    let num = n.number()?;
                    let base = basename.context("missing Bruns stream image-basename")?;
                    let ext = extension.context("missing Bruns stream image-extension")?;
                    ensure!(
                        base.len() + ext.len() <= 4096 && num >= 0,
                        "invalid Bruns stream frame name"
                    );
                    asset = Some(format!("{base}{num:0digits$}.{ext}"));
                }
                ("rect", [x, y, w, h]) => {
                    crop = [x.number()?, y.number()?, w.number()?, h.number()?]
                }
                ("waittime", [n]) => ms = Some(n.number()?.max(1) as u64),
                _ => {}
            }
        }
        end += ms.context("missing Bruns waittime")?;
        let asset = asset.context("missing Bruns frame URL")?.replace('\\', "/");
        bytes += asset.len();
        ensure!(bytes <= 1 << 20, "Bruns stream name limit");
        frames.push(gl::Frame { asset, crop, end });
    }
    gl::Stream::new(frames, start)
}
impl Settings {
    pub fn stream_path(&self, n: i32) -> Result<String> {
        ensure!(n >= 0, "negative Bruns stream number");
        let base = self
            .names
            .get(":streamanime-basename")
            .context("missing Bruns stream basename")?;
        let ext = self
            .names
            .get(":streamanime-extension")
            .context("missing Bruns stream extension")?;
        Ok(self.path("streamanime", "streamanime", base, 0, ext, n))
    }
}

// :parts links script-facing part numbers to independent resource numbers.
// A button keeps the original pic0..pic3 indices even if an intermediate
// state is omitted. Animation entries inherit the preceding waittime.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Part {
    pub size: Option<[i32; 2]>,
    pub content: PartContent,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum PartContent {
    Image(PartPic),
    Button(BTreeMap<usize, PartPic>),
    Animation {
        frames: Vec<PartPic>,
        repeat: bool,
    },
    Text {
        size: i32,
        text: String,
        color: [u8; 4],
    },
    TouchMap(Option<Vec<[i32; 4]>>),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PartPic {
    pub url: Value,
    pub crop: [i32; 4],
    pub end: u64,
}
fn property<'a>(list: &'a [Form], key: &str) -> Option<&'a Form> {
    list.iter().rev().find_map(|p| match p.list().ok()? {
        [Form::Atom(k), tail @ ..] if k.trim_start_matches(':') == key => tail.last(),
        _ => None,
    })
}
fn vector<const N: usize>(item: &Form) -> Result<[i32; N]> {
    let values = item.list()?;
    ensure!(values.len() == N, "wrong Bruns vector dimension");
    let mut result = [0; N];
    for (dest, src) in result.iter_mut().zip(values) {
        *dest = src.number()?;
    }
    Ok(result)
}
impl PartPic {
    fn read(fields: &[Form], end: u64) -> Result<Self> {
        let url = match property(fields, "url").context("missing Bruns part URL")? {
            Form::Literal(s) => Value::Text(s.clone()),
            n => Value::Int(n.number()?),
        };
        let crop = property(fields, "rect")
            .map(vector)
            .transpose()?
            .unwrap_or([-1; 4]);
        Ok(Self { url, crop, end })
    }
}
impl Settings {
    fn parts(&mut self, entries: &[Form]) -> Result<()> {
        for entry in entries {
            let Some((id, fields)) = entry.list()?.split_first() else {
                continue;
            };
            let number = id.number()?;
            let Some(kind) = property(fields, "type") else {
                continue;
            };
            let get = |name| property(fields, name);
            let size = get("size").map(vector).transpose()?;
            let content = match kind.atom()? {
                "image" => PartContent::Image(PartPic::read(fields, 0)?),
                "button" => {
                    let mut states = BTreeMap::new();
                    for (index, k) in ["pic0", "pic1", "pic2", "pic3"].into_iter().enumerate() {
                        if let Some(p) = get(k) {
                            states.insert(index, PartPic::read(p.list()?, 0)?);
                        }
                    }
                    ensure!(states.contains_key(&0), "Bruns button {number} lacks pic0");
                    PartContent::Button(states)
                }
                "text" => {
                    let size = get("fontsize")
                        .map(Form::number)
                        .transpose()?
                        .unwrap_or(24)
                        .clamp(1, 512);
                    let text = match get("string") {
                        Some(Form::Literal(s)) => s.clone(),
                        _ => String::new(),
                    };
                    let color = match get("fontcolor") {
                        Some(Form::List(c)) if c.len() >= 3 => {
                            [c[0].number()?, c[1].number()?, c[2].number()?, 255]
                                .map(|m| m.clamp(0, 255) as u8)
                        }
                        Some(n) => self.colors.get(&n.number()?).copied().unwrap_or([255; 4]),
                        None => [255; 4],
                    };
                    PartContent::Text { size, text, color }
                }
                "animation" => {
                    let mut frames = vec![];
                    let (mut ms, mut end) = (1u64, 0u64);
                    let pics = get("piclist")
                        .context("missing Bruns animation frames")?
                        .list()?;
                    ensure!(
                        (1..=8192).contains(&pics.len()),
                        "Bruns animation frame count"
                    );
                    for p in pics {
                        let items = p.list()?;
                        if let Some(t) = property(items, "waittime") {
                            ms = t.number()?.max(1) as u64;
                        }
                        end += ms;
                        frames.push(PartPic::read(items, end)?);
                    }
                    let repeat =
                        get("loop").is_none_or(|v| !matches!(v.atom(), Ok("0" | "#f" | "false")));
                    PartContent::Animation { frames, repeat }
                }
                "touchmap" => {
                    let mut regions = vec![];
                    for record in get("map")
                        .context("missing Bruns touchmap entries")?
                        .list()?
                    {
                        let values = record.list()?;
                        if !matches!(values.first(),Some(Form::Literal(s)) if s=="rect")
                            || property(values, "event")
                                .map(Form::number)
                                .transpose()?
                                .unwrap_or(0)
                                != 0
                        {
                            regions.clear();
                            break;
                        }
                        let rect = vector(
                            property(values, "rect").context("missing Bruns touch rectangle")?,
                        )?;
                        ensure!(
                            regions.len() < 256 && rect[2] > 0 && rect[3] > 0,
                            "invalid Bruns touchmap"
                        );
                        regions.push(rect);
                    }
                    PartContent::TouchMap((!regions.is_empty()).then_some(regions))
                }
                _ => continue,
            };
            self.parts.insert(number, Part { size, content });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MessageWindow {
    pub rect: [i32; 4],
    pub text: [i32; 4],
    pub font: i32,
    pub background: Option<String>,
    pub controls: Vec<Control>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Control {
    pub cascade: Option<i32>,
    pub pos: [i32; 2],
    pub part: i32,
    pub event: String,
}
impl MessageWindow {
    fn read(items: &[Form], [w, h]: [u32; 2]) -> Result<Self> {
        let n = |key: &str, default| {
            property(items, key)
                .map(Form::number)
                .transpose()
                .map(|n| n.unwrap_or(default))
        };
        let rect = [
            n("window-position-x", 0)?,
            n("window-position-y", (h * 2 / 3) as i32)?,
            n("window-width", w as i32)?,
            n("window-height", (h / 3) as i32)?,
        ];
        let text = [
            n("ta-offset-x", 0)?,
            n("ta-offset-y", 0)?,
            n("ta-width", rect[2])?,
            n("ta-height", rect[3])?,
        ];
        let font = n("ta-font-size", 24)?;
        ensure!(
            (1..=512).contains(&font)
                && rect[2..]
                    .iter()
                    .chain(&text[2..])
                    .all(|v| (1..=65536).contains(v)),
            "invalid Bruns message dimensions"
        );
        let background = match property(items, "window-bg-imageUrl") {
            Some(Form::Literal(s)) if !s.is_empty() => Some(
                VfsPath::new(Mount::Asset, &s.replace('\\', "/"))?
                    .relative()
                    .to_string(),
            ),
            _ => None,
        };
        let mut controls = vec![];
        for item in items {
            let Some(Form::Atom(name)) = item.list()?.first() else {
                continue;
            };
            let Some(name) = name
                .strip_prefix("cp-")
                .and_then(|k| k.strip_suffix("-event"))
            else {
                continue;
            };
            let key = |tag| format!("cp-{name}-{tag}");
            let Some(Form::Literal(event)) = property(items, &key("event")) else {
                continue;
            };
            let cascade = name
                .strip_prefix('c')
                .and_then(|s| s.split_once('-'))
                .and_then(|(v, _)| v.parse().ok());
            let part = n(&key("parts"), -1)?;
            if part >= 0 && !event.is_empty() {
                ensure!(controls.len() < 128, "Bruns message control limit");
                controls.push(Control {
                    cascade,
                    part,
                    event: event.clone(),
                    pos: [n(&key("offset-x"), 0)?, n(&key("offset-y"), 0)?],
                });
            }
        }
        Ok(Self {
            rect,
            text,
            font,
            background,
            controls,
        })
    }
}
