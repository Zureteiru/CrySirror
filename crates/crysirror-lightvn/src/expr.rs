// SPDX-License-Identifier: MPL-2.0
//! Light.vn variable expressions. Operator and function references:
//! https://wikiwiki.jp/lightvn/commands/var, https://wikiwiki.jp/lightvn/funcs
//! and the function bridge at https://wikiwiki.jp/lightvn/lua.
//! Fractions survive intermediate calculations. The integer VM boundary
//! requires an explicit rounding operation for a fractional result.
use super::{ClientId, HostServices, Mount, State, VfsPath};
use crate::commands::{Category, Dictionary};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{random::Mt19937, service::EngineQuery};
use serde::{Deserialize, Serialize};

// One reproducible stream per VM. Preserve its full cursor and word array
// across rewinds. No ambient entropy, host clock or global RNG is involved.
#[derive(Clone)]
pub(super) struct Random(Box<Mt19937>);

impl Default for Random {
    fn default() -> Self {
        Self(Box::new(Mt19937::new(5489)))
    }
}
impl Serialize for Random {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let (words, cursor) = self.0.state();
        (words.as_slice(), cursor).serialize(s)
    }
}
impl<'de> Deserialize<'de> for Random {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let (words, cursor) = <(Vec<u32>, usize)>::deserialize(d)?;
        let words = words
            .try_into()
            .map_err(|_| serde::de::Error::custom("Light.vn random state length"))?;
        let mt = Mt19937::from_state(words, cursor).map_err(serde::de::Error::custom)?;
        Ok(Self(Box::new(mt)))
    }
}
impl Random {
    pub(super) fn range(&mut self, min: i32, max: i32) -> Result<i32> {
        ensure!(min <= max, "invalid lvRandom range");
        let span = (i64::from(max) - i64::from(min) + 1) as u64;
        let limit = (1u64 << 32) / span * span;
        // Rejection sampling avoids modulo bias, including full-width spans.
        for _ in 0..128 {
            let x = u64::from(self.0.next_u32());
            if x < limit {
                return Ok((i64::from(min) + (x % span) as i64) as i32);
            }
        }
        bail!("lvRandom draw budget exhausted")
    }
}

impl State {
    pub(super) fn evaluate(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
        dict: Option<&Dictionary>,
        input: &str,
    ) -> Result<i32> {
        eval(input, self, host, client, dict)?.integer()
    }
}

pub(super) fn eval(
    input: &str,
    state: &mut State,
    host: &mut dyn HostServices,
    client: ClientId,
    dict: Option<&Dictionary>,
) -> Result<Value> {
    ensure!(input.len() <= 8192, "Light.vn expression byte limit");
    let mut p = Parser {
        rest: input.trim(),
        state,
        host,
        client,
        dict,
        budget: 512,
    };
    let value = p.expr(0, 0, true)?;
    ensure!(
        p.rest.is_empty(),
        "unexpected expression suffix: {}",
        p.rest
    );
    ensure!(
        !matches!(value, Value::Missing(_) | Value::Skipped),
        "undefined expression {input}"
    );
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) enum Value {
    Num(f64),
    Bool(bool),
    Text(String),
    Ref(u32),
    Undefined,
    Missing(String),
    Skipped,
}
impl Value {
    fn checked(x: f64) -> Result<Self> {
        ensure!(x.is_finite(), "non-finite Light.vn arithmetic result");
        Ok(Self::Num(x))
    }
    pub(super) fn boolean(b: bool) -> Self {
        Self::Bool(b)
    }
    pub(super) fn num(&self) -> Result<f64> {
        match self {
            Self::Num(n) => Ok(*n),
            Self::Bool(b) => Ok(f64::from(u8::from(*b))),
            Self::Missing(name) => bail!("unknown variable {name}"),
            _ => bail!("expected a Light.vn number"),
        }
    }
    pub(super) fn integer(&self) -> Result<i32> {
        let n = self.num()?;
        ensure!(
            n.fract() == 0.0 && (i32::MIN as f64..=i32::MAX as f64).contains(&n),
            "expected a signed 32-bit integer, got {n}"
        );
        Ok(n as i32)
    }

    pub(super) fn binary(self, op: &str, rhs: Self) -> Result<Self> {
        if matches!(op, "==" | "!=") {
            let same = match (&self, &rhs) {
                (Self::Undefined, other) | (other, Self::Undefined) => {
                    matches!(other, Self::Undefined | Self::Missing(_))
                }
                (Self::Missing(_), _) | (_, Self::Missing(_)) => false,
                (Self::Text(a), Self::Text(b)) => a == b,
                // A numeric argument can be stored via "{{arg}}" and then
                // compared with the original. Keep formatted IDs textual.
                (Self::Text(a), Self::Num(b)) | (Self::Num(b), Self::Text(a)) => {
                    *a == b.to_string()
                }
                (Self::Ref(a), Self::Ref(b)) => a == b,
                _ => self.num()? == rhs.num()?,
            };
            return Ok(Self::boolean(same == (op == "==")));
        }
        if let ("+", Self::Text(mut left), Self::Text(right)) = (op, self.clone(), &rhs) {
            ensure!(left.len() + right.len() <= 65536, "concatenation limit");
            left.push_str(right);
            return Ok(Self::Text(left));
        }
        let (a, b) = (self.num()?, rhs.num()?);
        Self::checked(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            "%" => a % b,
            "**" => a.powf(b),
            "<" => return Ok(Self::boolean(a < b)),
            "<=" => return Ok(Self::boolean(a <= b)),
            ">" => return Ok(Self::boolean(a > b)),
            ">=" => return Ok(Self::boolean(a >= b)),
            "&" => f64::from(self.integer()? & rhs.integer()?),
            "|" => f64::from(self.integer()? | rhs.integer()?),
            "<<" | ">>" => {
                let bits = self.integer()? as u32;
                let shift = rhs.integer()?;
                ensure!((0..32).contains(&shift), "invalid Light.vn shift");
                let result = if op == "<<" {
                    bits << shift
                } else {
                    bits >> shift
                };
                f64::from(result as i32)
            }
            _ => bail!("unsupported Light.vn operator {op}"),
        })
    }
}

struct Parser<'s, 'v> {
    rest: &'s str,
    state: &'v mut State,
    host: &'v mut dyn HostServices,
    client: ClientId,
    dict: Option<&'v Dictionary>,
    budget: u16,
}

// Longest punctuation match first. Exponentiation groups right-to-left.
const OPS: &[(&str, u8)] = &[
    ("||", 1),
    ("&&", 2),
    ("|", 3),
    ("&", 4),
    ("==", 5),
    ("!=", 5),
    ("<<", 7),
    (">>", 7),
    ("<=", 6),
    (">=", 6),
    ("<", 6),
    (">", 6),
    ("+", 8),
    ("-", 8),
    ("**", 10),
    ("*", 9),
    ("/", 9),
    ("%", 9),
];

impl<'s> Parser<'s, '_> {
    fn take(&mut self, c: char) -> bool {
        let Some(rest) = self.rest.strip_prefix(c) else {
            return false;
        };
        self.rest = rest.trim_start();
        true
    }

    fn expr(&mut self, min: u8, depth: u8, active: bool) -> Result<Value> {
        ensure!(
            depth < 32 && self.budget > 0,
            "Light.vn expression complexity limit"
        );
        self.budget -= 1;
        let mut left = self.atom(depth + 1, active)?;
        while self.take('[') {
            let key = self.expr(0, depth + 1, active)?;
            ensure!(self.take(']'), "missing closing subscript");
            if active {
                left = self.state.heap.at(&left, &key)?;
            }
        }
        while let Some(&(op, bp)) = OPS.iter().find(|(op, _)| self.rest.starts_with(op)) {
            if bp < min {
                break;
            }
            self.rest = self.rest[op.len()..].trim_start();
            let logical = matches!(op, "&&" | "||");
            let skip = active && logical && (left.num()? != 0.0) == (op == "||");
            // A short-circuited expression must still have valid grammar.
            let right = self.expr(bp + u8::from(op != "**"), depth + 1, active && !skip)?;
            left = if !active {
                Value::Skipped
            } else if skip {
                Value::boolean(op == "||")
            } else if logical {
                Value::boolean(right.num()? != 0.0)
            } else {
                left.binary(op, right)?
            };
        }
        Ok(left)
    }

    fn atom(&mut self, depth: u8, active: bool) -> Result<Value> {
        if self.take('(') {
            let v = self.expr(0, depth, active)?;
            ensure!(self.take(')'), "unclosed Light.vn expression");
            return Ok(v);
        }
        if let Some(op @ ('+' | '-' | '!')) = self.rest.chars().next() {
            self.take(op);
            let v = self.expr(10, depth, active)?;
            if !active {
                return Ok(Value::Skipped);
            }
            return match op {
                '!' => Ok(Value::boolean(v.num()? == 0.0)),
                '-' => Value::checked(-v.num()?),
                _ => Value::checked(v.num()?),
            };
        }
        if let Some(rest) = self.rest.strip_prefix('"') {
            let (s, tail) = rest.split_once('"').context("unclosed Light.vn string")?;
            self.rest = tail.trim_start();
            return Ok(Value::Text(s.into()));
        }
        let end = self
            .rest
            .find(|c: char| c.is_whitespace() || "[](),+-*/%<>=!&|\"".contains(c))
            .unwrap_or(self.rest.len());
        ensure!(end > 0, "expected Light.vn expression operand");
        let name = &self.rest[..end];
        self.rest = self.rest[end..].trim_start();
        if self.take('(') {
            let mut args = Vec::new();
            if !self.take(')') {
                loop {
                    ensure!(args.len() < 64, "Light.vn function argument limit");
                    args.push(self.expr(0, depth, active)?);
                    if self.take(')') {
                        break;
                    }
                    ensure!(
                        self.take(','),
                        "expected comma or closing parenthesis for {name}"
                    );
                }
            }
            if !active {
                return Ok(Value::Skipped);
            }
            let id = if let Some(dict) = self.dict {
                ensure!(
                    dict.get(name)
                        .is_some_and(|d| d.category == Category::Function),
                    "undeclared Light.vn function {name}"
                );
                dict.resolve(name).context("unresolved function")?
            } else {
                name
            };
            return self.call(id, &args);
        }
        if name.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return Value::checked(name.parse().context("invalid Light.vn number")?);
        }
        Ok(match name {
            "true" | "false" => Value::boolean(name == "true"),
            "undefined" => Value::Undefined,
            "vn_system_name" => {
                let info = self.host.host_information()?;
                Value::Text(
                    match info.os_name.as_str() {
                        "windows" => "Windows",
                        "macos" => "macOS",
                        "linux" => "Linux",
                        name => name,
                    }
                    .to_string(),
                )
            }
            "vn_sysTextSkipOn" | "vn_sysTextAutoOn" => {
                Value::boolean(self.state.letters.read_mode(name))
            }
            _ => self
                .state
                .vars
                .get(name)
                .cloned()
                .unwrap_or_else(|| Value::Missing(name.into())),
        })
    }
}

impl<'s> Parser<'s, '_> {
    fn call(&mut self, id: &str, args: &[Value]) -> Result<Value> {
        use Value::Text;
        let n = match (id, args) {
            ("lvTimeNow", [Text(pattern)]) => {
                let time = self
                    .state
                    .local_time
                    .context("lvTimeNow requires a clock sample")?;
                return Ok(Text(crate::clock::format(time, pattern)?));
            }
            (
                "lvSystem::InputType" | "lvSystem::IsFixedWindowSize" | "lvSystem::IsRunForever",
                [],
            ) => {
                // Platform traits, not the currently pressed device, fullscreen
                // state, or the current lifetime of this VM.
                let info = self.host.host_information()?;
                match (info.os_name.as_str(), id) {
                    ("windows" | "macos" | "linux", "lvSystem::InputType") => 0.,
                    ("windows" | "macos" | "linux", _) => return Ok(Value::boolean(false)),
                    (os, _) => bail!("unknown Light.vn window and input profile for {os}"),
                }
            }
            ("lvSystem::WindowMode", []) => {
                if !self
                    .host
                    .window_fullscreen(self.client)?
                    .context("host window mode unavailable")?
                {
                    1.
                } else if self.state.display.stretch {
                    0.
                } else {
                    2.
                }
            }
            ("lvSystem::WindowSize" | "lvSystem::ViewportSize", []) => {
                let size = if id == "lvSystem::ViewportSize" {
                    self.state.display.canvas
                } else {
                    self.host
                        .window_geometry(self.client)?
                        .context("host window size unavailable")?
                        .inner_size
                };
                return self.state.heap.list(size.map(|n| Value::Num(n.into())));
            }
            ("lvRandom", [a, b]) => f64::from(self.state.random.range(a.integer()?, b.integer()?)?),
            ("lvGetVar", [Text(name)]) => {
                return Ok(Text(
                    self.state
                        .vars
                        .get(name)
                        .context("missing lvGetVar variable")?
                        .display()?,
                ));
            }
            ("lvNumberToString", [n]) => return Ok(Text(n.num()?.to_string())),
            ("lvNumberToString", [n, places]) => {
                let places = places.integer()?;
                ensure!(
                    (0..=256).contains(&places),
                    "invalid lvNumberToString precision"
                );
                let n = n.num()?;
                return Ok(Text(format!(
                    "{n:.precision$}",
                    precision = places as usize
                )));
            }
            ("lvTileX" | "lvTileY", [Text(name)]) => {
                let cell = self
                    .state
                    .tiles
                    .position(name)
                    .context("object is not on a Light.vn tile")?;
                cell[usize::from(id == "lvTileY")]
            }
            ("lvSubstring", [Text(s), start, n]) => {
                let start = usize::try_from(start.integer()?)?;
                let n = usize::try_from(n.integer()?)?;
                return Ok(Text(s.chars().skip(start).take(n).collect()));
            }
            ("lvRemoveSuffix", [Text(s), Text(suffix)]) => {
                return Ok(Text(s.strip_suffix(suffix).unwrap_or(s).into()));
            }
            ("lvRemoveSuffix", [Text(s), n]) => {
                let n = usize::try_from(n.integer()?)?;
                return Ok(Text(
                    s.chars()
                        .take(s.chars().count().saturating_sub(n))
                        .collect(),
                ));
            }
            ("lvStringRemoveFormat", [Text(s)]) => {
                let mut output = String::new();
                let mut rest = s.as_str();
                while let Some((head, tail)) = rest.split_once('<') {
                    output.push_str(head);
                    rest = tail.split_once('>').context("unterminated format")?.1;
                }
                output.push_str(rest);
                return Ok(Text(output));
            }
            ("lvRandomName", [Text(prefix)]) => {
                for _ in 0..64 {
                    let name = format!("{}{}", prefix, self.state.random.range(0, i32::MAX)?);
                    if !self.state.pictures.contains_key(&name)
                        && !self.state.channels.contains_key(&name)
                        && !self.state.choices.contains(&name)
                    {
                        return Ok(Text(name));
                    }
                }
                bail!("random name collision limit")
            }
            ("lvText" | "lvTextBoundsW" | "lvTextBoundsH", [Text(name)]) => {
                let label = self
                    .state
                    .letters
                    .labels
                    .get(name)
                    .context("missing text")?;
                if id == "lvText" {
                    return Ok(Text(label.content.clone()));
                }
                f64::from(label.extent(self.host, self.client)?[usize::from(id == "lvTextBoundsH")])
            }
            ("lvTextureW" | "lvTextureH", [Text(file)]) => {
                let (_, size) = self.state.image(self.host, self.client, file)?;
                f64::from(size[usize::from(id == "lvTextureH")])
            }
            ("lvFileExists", [Text(file)]) => {
                let name = file.replace('\\', "/");
                let v = VfsPath::new(Mount::Asset, &name)?;
                ensure!(v.relative() == name, "invalid asset path");
                let meta = self
                    .host
                    .storage(self.client)?
                    .metadata(Mount::Asset, &name)?;
                return Ok(Value::boolean(meta.is_some_and(|m| !m.is_directory)));
            }
            (
                "lvSaveExists" | "lvSaveInfo" | "lvSaveImagePath" | "lvSaveGetDataVar"
                | "lvSaveSetDataVar",
                _,
            ) => return self.state.saves.function(id, args),
            ("lvState" | "lvHasState", [Text(name)]) => {
                let id_obj = self
                    .state
                    .pictures
                    .get(name)
                    .context("missing state owner")?
                    .id;
                let label = self.state.parallel.state(id_obj);
                if id == "lvState" {
                    return Ok(Text(label.context("no state loop")?.to_string()));
                }
                return Ok(Value::boolean(label.is_some()));
            }
            ("lvAnimationIsPlaying", [Text(name)]) => {
                let id = self.state.pictures.get(name).context("missing picture")?.id;
                return Ok(Value::boolean(self.state.animations.is_playing(id)));
            }
            ("lvMediaOffset", [Text(name)]) => {
                self.state
                    .audio_offset(self.host, self.client, name)?
                    .context("audio source not ready")? as f64
            }
            ("lvExistsObj", [Text(name)]) => {
                return Ok(Value::boolean(
                    self.state.pictures.contains_key(name)
                        || self.state.tracks.exists(name)
                        || self.state.sound.is_check(name)
                        || self.state.events.exists(name)
                        || self.state.choices.contains(name)
                        || self.state.channels.contains_key(name),
                ));
            }
            ("lvKeyDown" | "lvKeyPressed" | "lvKeyFree", [Text(name)]) => {
                let key = crate::events::key_mask(name)?;
                // Down is the leading edge. Pressed lasts while the key is held.
                return Ok(Value::boolean(match id {
                    "lvKeyDown" => self.state.pressed & key != 0,
                    "lvKeyPressed" => self.state.down & key != 0,
                    _ => self.state.down & key == 0,
                }));
            }
            ("lvPositionDeltaX" | "lvPositionDeltaY", [Text(name)]) => {
                let target = self
                    .state
                    .pictures
                    .get(name)
                    .context("unknown movement target")?
                    .id;
                self.state
                    .tracks
                    .delta(target, usize::from(id == "lvPositionDeltaY"))
            }
            ("lvSpeedX" | "lvSpeedY" | "lvSpeedZ", [Text(name)]) => {
                let target = self
                    .state
                    .pictures
                    .get(name)
                    .context("missing speed target")?
                    .id;
                self.state.tracks.speed(
                    target,
                    match id {
                        "lvSpeedX" => 0,
                        "lvSpeedY" => 1,
                        _ => 2,
                    },
                )
            }
            ("lvMath::r_to_z", [r]) => r.num()? * 100.,
            ("lvMath::z_to_r", [z]) => z.num()? / 100.,
            (
                "lvPositionCenter"
                | "lvPositionCenterXYZ"
                | "lvPositionCenterX"
                | "lvPositionCenterY"
                | "lvPositionCenterZ",
                [Text(name)],
            ) => {
                let mut xyz = self.state.center(self.host, self.client, name)?;
                match id {
                    "lvPositionCenterX" => xyz[0],
                    "lvPositionCenterY" => xyz[1],
                    "lvPositionCenterZ" => xyz[2],
                    _ => {
                        if id == "lvPositionCenter" {
                            xyz[2] /= 100.;
                        }
                        return self.state.heap.list(xyz.map(Value::Num));
                    }
                }
            }
            ("lvObjTransformVector" | "lvObjTransformPoint", [Text(name), x, y, z]) => {
                let layer = self.state.pictures.get(name).context("unknown object")?.id;
                let vector = crate::objects::transform_local(
                    self.host,
                    self.client,
                    layer,
                    Some([x.num()? as f32, y.num()? as f32, z.num()? as f32]),
                    id == "lvObjTransformVector",
                )?;
                return self.state.heap.list(vector.map(Value::Num));
            }
            ("lvGetNames", [Text(pattern)]) => {
                let names = self.state.names(pattern)?;
                return self.state.heap.list(names.into_iter().map(Text));
            }
            ("lvGetClosestObjWithName", [Text(origin), Text(pattern)]) => {
                let base = self.state.center(self.host, self.client, origin)?;
                let mut nearest = None;
                let mut dist = f64::INFINITY;
                for name in self.state.names(pattern)? {
                    if !self.state.pictures.contains_key(&name) {
                        continue;
                    }
                    let p = self.state.center(self.host, self.client, &name)?;
                    let d = p
                        .iter()
                        .zip(base)
                        .map(|(x, y)| (x - y).powi(2))
                        .sum::<f64>();
                    if d < dist {
                        nearest = Some(Text(name));
                        dist = d;
                    }
                }
                return self.state.heap.list(nearest);
            }
            ("lvRotationX" | "lvRotationY" | "lvRotationZ" | "lvPositionCenterR", [Text(name)]) => {
                let picture = self
                    .state
                    .pictures
                    .get(name)
                    .with_context(|| format!("missing picture {name}"))?;
                let layer: serde_json::Value = serde_json::from_slice(
                    &self
                        .host
                        .query_engine(self.client, EngineQuery::Layer(picture.id))?,
                )?;
                ensure!(layer["id"] == picture.id, "missing Light.vn layer");
                let transform = &layer["transform"];
                match id {
                    "lvPositionCenterR" => {
                        layer["order"][0].as_f64().context("missing layer order")?
                    }
                    _ => {
                        let key = match id {
                            "lvRotationX" => "rotate_x",
                            "lvRotationY" => "rotate_y",
                            _ => "rotate",
                        };
                        let radians = transform[key].as_f64().context("missing layer rotation")?;
                        let degrees = radians.to_degrees();
                        // A whole-degree script argument may not survive the
                        // LayerSpec f32 radian round trip exactly.
                        if degrees.round().to_radians() as f32 == radians as f32 {
                            degrees.round()
                        } else {
                            degrees
                        }
                    }
                }
            }
            ("lvMin" | "lvMax", [head, tail @ ..]) => {
                let mut x = head.num()?;
                for item in tail {
                    let y = item.num()?;
                    x = if id == "lvMin" { x.min(y) } else { x.max(y) };
                }
                x
            }
            ("lvFloor", [n]) => n.num()?.floor(),
            ("lvRoundToInteger", [n]) => n.num()?.round(),
            ("lvStringToNumber", [Text(s)]) => {
                s.trim().parse().context("invalid lvStringToNumber input")?
            }
            ("lvSubstringCount", [Text(s), Text(part)]) => {
                ensure!(!part.is_empty(), "empty lvSubstringCount needle");
                s.matches(part.as_str()).count() as f64
            }
            ("lvMath::pi", []) => std::f64::consts::PI,
            ("lvMath::abs", [n]) => n.num()?.abs(),
            ("lvMath::deg", [n]) => n.num()?.to_degrees(),
            ("lvMath::rad", [n]) => n.num()?.to_radians(),
            ("lvMath::sqrt", [n]) => n.num()?.sqrt(),
            ("lvMath::sin", [n]) => n.num()?.sin(),
            ("lvMath::cos", [n]) => n.num()?.cos(),
            ("lvMath::tan", [n]) => n.num()?.tan(),
            ("lvMath::asin", [n]) => n.num()?.asin(),
            ("lvMath::acos", [n]) => n.num()?.acos(),
            ("lvMath::atan", [n]) => n.num()?.atan(),
            // The function reference defines the argument of a + i*b.
            ("lvMath::atan2", [a, b]) => b.num()?.atan2(a.num()?),
            _ => return self.state.collection(self.host, self.client, id, args),
        };
        Value::checked(n)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crysirror_core::{
        Result as CoreResult,
        service::{FileSystem, buttons},
        state::Command,
    };
    pub(crate) struct Probe;
    impl FileSystem for Probe {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
            unreachable!()
        }
    }
    impl HostServices for Probe {
        fn host_information(&self) -> CoreResult<crysirror_core::service::HostInformation> {
            Ok(crysirror_core::service::HostInformation {
                os_name: "linux".into(),
                architecture: "aarch64".into(),
                logical_cpu_count: None,
                locale: None,
            })
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            0
        }
        fn query_engine(&mut self, c: ClientId, query: EngineQuery) -> CoreResult<Vec<u8>> {
            assert_eq!(c, ClientId(3));
            assert!(matches!(query, EngineQuery::Layer(42)));
            Ok(serde_json::to_vec(&serde_json::json!({
                "id":42,"order":[22,42],"rect":[12,1,4,6],"paint":{"kind":"group"},
                "transform":{"z":2200.0,"rotate":std::f32::consts::FRAC_PI_2,"rotate_x":0.0,"rotate_y":0.0}
            }))
            .unwrap())
        }
        fn image_size(&mut self, c: ClientId, name: &str) -> CoreResult<[u32; 2]> {
            assert_eq!(c, ClientId(3));
            assert_eq!(name, "Images/sample.png");
            Ok([25, 50])
        }
    }
    pub(crate) fn fixture() -> State {
        State::new(&crate::Config {
            scripts: "Scripts".into(),
            entry: "a.txt".into(),
            commands: None,
            canvas: [640, 480],
        })
        .unwrap()
    }
    #[test]
    fn random_snapshot_and_short_circuit() -> Result<()> {
        let mut s = fixture();
        let initial = serde_json::to_vec(&s.random)?;
        assert_eq!(
            s.evaluate(&mut Probe, ClientId(3), None, "true || lvRandom(-5,8)")?,
            1
        );
        assert_eq!(initial, serde_json::to_vec(&s.random)?);
        s.evaluate(&mut Probe, ClientId(3), None, "lvRandom(1,5)")?;
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        for _ in 0..700 {
            let draw = s.random.range(-4, 4)?;
            assert!((-4..=4).contains(&draw));
            assert_eq!(draw, restored.random.range(-4, 4)?);
        }
        assert!(serde_json::from_str::<Random>("[[1],0]").is_err());
        Ok(())
    }
    #[test]
    fn desktop_profile_uses_host_os_and_checks_arity() -> Result<()> {
        let mut s = fixture();
        for name in ["InputType", "IsFixedWindowSize", "IsRunForever"] {
            let cmd = format!("lvSystem::{name}");
            assert_eq!(
                s.evaluate(&mut Probe, ClientId(3), None, &format!("{cmd}()"))?,
                0
            );
            assert!(
                s.evaluate(&mut Probe, ClientId(3), None, &format!("{cmd}(1)"))
                    .is_err()
            );
        }
        Ok(())
    }
    #[test]
    fn host_observations_and_variables() -> Result<()> {
        let mut s = fixture();
        s.vars.insert("得点".into(), Value::Num(7.));
        s.pictures.insert("test".into(), crate::Picture { id: 42 });
        s.down = buttons::KEY_A;
        s.pressed = buttons::MOUSE_LEFT;
        let mut check = |input: &str| s.evaluate(&mut Probe, ClientId(3), None, input);
        assert_eq!(check(r#"lvStringToNumber(lvGetVar("得点"))"#)?, 7);
        assert_eq!(check(r#"lvGetVar("得点")=="7""#)?, 1);
        assert_eq!(check(r#"lvRotationZ("test")"#)?, 90);
        assert_eq!(check(r#"lvPositionCenterR("test")"#)?, 22);
        assert!(check(r#"lvRotationX("absent")"#).is_err());
        assert_eq!(check(r#"lvRoundToInteger(lvPositionCenterX("test"))"#)?, 9);
        assert_eq!(check(r#"lvPositionCenter("test")[2]"#)?, 22);
        assert_eq!(check(r#"lvPositionCenterXYZ("test")[2]"#)?, 2200);
        assert_eq!(check(r#"lvSize(lvGetNames("te.*"))"#)?, 1);
        assert_eq!(
            check(r#"lvRoundToInteger(lvObjTransformVector("test",1,0,0)[1])"#)?,
            1
        );
        assert_eq!(
            check(r#"lvTextureH("sample.png")-lvTextureW("sample.png")"#)?,
            25
        );
        assert_eq!(
            check(r#"lvExistsObj("test") && !lvExistsObj("another")"#)?,
            1
        );
        assert_eq!(
            check(
                r#"lvKeyDown("l.click") && lvKeyPressed("a") && !lvKeyDown("a") && lvKeyFree("z")"#
            )?,
            1
        );
        assert!(check(r#"lvKeyDown("unknown")"#).is_err());
        assert!(check(r#"lvTextureH("../outside")"#).is_err());
        Ok(())
    }
    fn calc(s: &str) -> Result<i32> {
        let mut state = fixture();
        state.vars.insert("得点".into(), Value::Num(7.));
        state.evaluate(&mut Probe, ClientId(3), None, s)
    }

    #[test]
    fn operators_and_short_circuit() -> Result<()> {
        assert_eq!(calc("1+得点 * 3 - 5%2")?, 21);
        assert_eq!(calc("2**3**2")?, 512);
        assert_eq!(calc("-2**2")?, -4);
        assert_eq!(calc("(得点 << 3 | 3) & 15")?, 11);
        assert_eq!(calc("-1 >> 31")?, 1);
        assert_eq!(
            calc("!(得点 >= 8) && (得点 != undefined) && (未設定 == undefined)")?,
            1
        );
        assert_eq!(calc("false && missing || true || (1 / 0)")?, 1);
        assert_eq!(calc("missing != 1")?, 1);
        assert_eq!(calc("missing == true")?, 0);
        assert_eq!(calc("missing == undefined")?, 1);
        assert!(calc("true || (1 + )").is_err());
        Ok(())
    }

    #[test]
    fn nested_calls_and_local_aliases() -> Result<()> {
        assert_eq!(calc("lvMax(1,lvMin(得点,3,8),lvFloor(-3.1))")?, 3);
        assert_eq!(
            calc("lvRoundToInteger(lvMath::sin(lvMath::pi()/2)*4.4)")?,
            4
        );
        assert_eq!(calc("lvMath::deg(lvMath::atan2(0,1))")?, 90);
        assert_eq!(
            calc(r#"lvStringToNumber("4") + lvSubstringCount("雲 雲","雲")"#)?,
            6
        );
        let xml = r#"<ScriptStrings><Commands>
        <Command name="lvMath::sqrt"><explanation name="平方根" lang="jap"/></Command>
        </Commands></ScriptStrings>"#;
        let dict = Dictionary::parse(xml.as_bytes())?;
        assert_eq!(
            fixture().evaluate(&mut Probe, ClientId(3), Some(&dict), "平方根(81)")?,
            9
        );
        assert!(
            fixture()
                .evaluate(&mut Probe, ClientId(3), Some(&dict), "lvMin(1,2)")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn unsupported_invalid_or_unbounded_inputs() {
        for s in [
            "1/0",
            "1%0",
            "lvMath::sqrt(-1)",
            "lvRandom(2,1)",
            "lvMax()",
            "lvFloor(1,)",
            "missing + 1",
            "1 << 32",
            "1.5",
            "2147483648",
            "1 2",
            "(1 + 2",
            "unknown(1)",
        ] {
            assert!(calc(s).is_err(), "{s}");
        }
        assert!(calc(&format!("{}0", "!".repeat(100))).is_err());
        assert!(calc(&format!("{}0", "1+".repeat(513))).is_err());
        assert!(calc(&format!("lvMin({}0)", "1,".repeat(64))).is_err());
    }
}

// The Light.vn Lua bridge exposes these calls only for their side effects.
// Admit one complete call, separate from value expressions, so a rejected
// suffix or a skipped expression cannot invoke host services.
impl crate::Player {
    pub(super) fn expression_statement(
        &mut self,
        h: &mut dyn HostServices,
        line: &str,
    ) -> Result<bool> {
        use Value::Text;
        let line = line.trim();
        if !line.contains('(') {
            return Ok(false);
        }
        let dict = self.dict.clone();
        let dict = dict.as_deref();
        let line = if let Some((prefix, body)) = line.split_once(char::is_whitespace)
            && crate::script::command(dict, prefix) == "lua"
        {
            body.trim()
        } else {
            line
        };
        let line = line.strip_suffix(';').unwrap_or(line).trim_end();
        let line = line
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(line)
            .trim();
        let Some((name, rest)) = line.split_once('(') else {
            return Ok(false);
        };
        let name = name.trim();
        let id = crate::script::command(dict, name);
        if !matches!(
            id,
            "lvCmd"
                | "lvLog"
                | "lvSetVar"
                | "lvSetDataVar"
                | "lvSetGlobalVar"
                | "lvSystemMessage"
                | "lvSystemError"
        ) {
            return Ok(false);
        }
        if let Some(d) = dict {
            ensure!(
                d.get(name)
                    .is_some_and(|v| v.category == Category::Function),
                "undeclared Light.vn bridge {name}"
            );
        }
        ensure!(line.len() <= 8192, "Light.vn bridge size");
        let mut parser = Parser {
            rest: rest.trim_start(),
            state: &mut self.s,
            host: h,
            client: self.id,
            dict,
            budget: 512,
        };
        let mut args = Vec::new();
        if !parser.take(')') {
            loop {
                ensure!(args.len() < 2, "argument limit for {name}");
                let value = if parser.rest.starts_with(['\'', '"']) {
                    Text(parser.bridge_literal()?)
                } else {
                    parser.expr(0, 0, true)?
                };
                args.push(value);
                if parser.take(')') {
                    break;
                }
                ensure!(parser.take(','), "unclosed Light.vn bridge call");
            }
        }
        ensure!(parser.rest.is_empty(), "trailing Light.vn bridge input");
        match (id, args.as_slice()) {
            ("lvCmd", [Text(command)]) => {
                ensure!(
                    !command.trim().is_empty() && !command.contains(['\n', '\r', '\0']),
                    "lvCmd expects one command"
                );
                let depth = self.s.expression_depth;
                ensure!(depth < 8, "lvCmd nesting limit");
                self.s.expression_depth = depth + 1;
                let result = self.dispatch(h, command.trim());
                self.s.expression_depth = depth;
                result?;
            }
            ("lvSetVar" | "lvSetDataVar" | "lvSetGlobalVar", [Text(key), Text(raw)]) => {
                let op = match id {
                    "lvSetVar" => "var",
                    "lvSetDataVar" => "datavar",
                    _ => "globalvar",
                };
                let value = match raw.as_str() {
                    "true" | "false" => Value::boolean(raw == "true"),
                    _ => match raw.parse::<f64>() {
                        Ok(n) if n.is_finite() => Value::Num(n),
                        _ => Text(raw.clone()),
                    },
                };
                self.s.set_scoped_value(op, key, value)?;
            }
            ("lvLog", [Text(msg)]) => {
                h.append_log(self.id, msg)?;
            }
            ("lvSystemMessage" | "lvSystemError", [Text(msg)]) => {
                let title = if id == "lvSystemError" {
                    "SystemError"
                } else {
                    "SystemMessage"
                };
                let payload = serde_json::json!({"ui":[{"op":"open_dialog","dialog":{
                    "id":1,"title":title,"message":msg,"buttons":[{"id":1,"label":"OK"}],
                    "default":1,"cancel":1,"font":"default","text_size":20
                }}]});
                h.submit_engine(self.id, 1, &serde_json::to_vec(&payload)?)?;
                self.s.yes_action = None;
                self.s.dialog = true;
            }
            _ => bail!("invalid arguments to {name}"),
        }
        Ok(true)
    }
}

impl Parser<'_, '_> {
    fn bridge_literal(&mut self) -> Result<String> {
        let mut chars = self.rest.chars();
        let quote = chars.next().context("Light.vn string expected")?;
        let mut text = String::new();
        while let Some(c) = chars.next() {
            if c == quote {
                self.rest = chars.as_str().trim_start();
                return Ok(text);
            }
            if c == '\\' {
                let escaped = chars.next().context("incomplete Light.vn string escape")?;
                text.push(match escaped {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '\\' | '\'' | '"' => escaped,
                    _ => bail!("unsupported Light.vn string escape"),
                });
            } else {
                text.push(c);
            }
        }
        bail!("incomplete Light.vn bridge string")
    }
}

#[cfg(test)]
mod bridge_tests {
    use super::*;
    use crate::{Config, Picture, Player};
    use crysirror_core::{
        Result as Io,
        service::{FileSystem, LogReceipt, PreparedAudioChannels},
        state::Command,
    };
    use crysirror_tasks::TaskPool;

    #[derive(Default)]
    struct Host {
        log: Vec<String>,
        dialog: serde_json::Value,
    }
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
    }
    impl HostServices for Host {
        fn now_ms(&self) -> u64 {
            0
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn append_log(&mut self, client: ClientId, msg: &str) -> Io<LogReceipt> {
            self.log.push(msg.to_owned());
            Ok(LogReceipt {
                client,
                sequence: self.log.len() as u64,
            })
        }
        fn submit_engine(&mut self, _: ClientId, _: u32, bytes: &[u8]) -> Io<()> {
            self.dialog =
                serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["ui"][0]["dialog"]
                    .take();
            Ok(())
        }
    }
    fn player() -> Result<Player> {
        let c = Config {
            entry: "a.txt".into(),
            scripts: "Scripts".into(),
            commands: None,
            canvas: [640, 480],
        };
        let id = ClientId(3);
        Ok(Player {
            id,
            s: State::new(&c)?,
            c,
            dict: None,
            script: None,
            loading: None,
            pending: None,
            table: None,
            audio: PreparedAudioChannels::new(id),
            pool: TaskPool::new("bridge-test", 1, 2)?,
        })
    }
    #[test]
    fn scoped_bridge_assignments_and_nested_command() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, r#"lua lvSetVar("n", "3")"#)?;
        p.execute(&mut h, r#"(lvSetDataVar("title", "Text here"))"#)?;
        p.execute(&mut h, r#"lvSetGlobalVar("done", "true")"#)?;
        assert_eq!(p.s.vars["done"].display()?, "true");
        assert!(p.s.at.locals.contains("n") && !p.s.at.locals.contains("title"));
        assert_eq!(p.s.vars["title"], Value::Text("Text here".into()));
        p.execute(&mut h, r#"lua lvCmd('var total = n + 5')"#)?;
        assert_eq!(p.s.vars["total"], Value::Num(8.));
        p.execute(&mut h, r#"lua lvLog(lvGetVar("done"))"#)?;
        assert_eq!(h.log, ["true"]);
        assert!(p.execute(&mut h, r#"lvLog("blocked") extra"#).is_err());
        assert_eq!(h.log.len(), 1);
        p.s.vars.insert(
            "loop".into(),
            Value::Text(r#"lvCmd(lvGetVar("loop"))"#.into()),
        );
        assert!(p.execute(&mut h, r#"lvCmd(lvGetVar("loop"))"#).is_err());
        assert_eq!(p.s.expression_depth, 0);
        Ok(())
    }
    #[test]
    fn log_and_dialog_bridge_routes_quoted_content_as_data() -> Result<()> {
        let mut p = player()?;
        let mut h = Host::default();
        p.execute(&mut h, r#"lua lvLog("note\n");"#)?;
        assert_eq!(h.log, ["note\n"]);
        for title in ["SystemMessage", "SystemError"] {
            p.s.dialog = false;
            p.execute(
                &mut h,
                &format!(r#"lua lv{title}('message with "quotes"')"#),
            )?;
            assert!(p.s.dialog);
            assert_eq!(h.dialog["title"], title);
            assert_eq!(h.dialog["message"], r#"message with "quotes""#);
        }
        Ok(())
    }
    #[test]
    fn point_has_translation_and_scalar_values_keep_their_kind() -> Result<()> {
        let mut s = tests::fixture();
        s.pictures.insert("test".into(), Picture { id: 42 });
        let mut run = |source: &str| eval(source, &mut s, &mut tests::Probe, ClientId(3), None);
        assert_eq!(
            run(r#"lvRoundToInteger(lvObjTransformPoint("test",1,0,0)[1])"#)?,
            Value::Num(2.)
        );
        assert_eq!(
            run(r#"lvObjTransformPoint("test",0,0,6)[2]"#)?,
            Value::Num(2206.)
        );
        assert_eq!(run("true && 3>1")?, Value::Bool(true));
        assert_eq!(run("false + 2")?, Value::Num(2.));
        assert_eq!(
            run("lvNumberToString(12.5,3)")?,
            Value::Text("12.500".into())
        );
        assert_eq!(run("lvNumberToString(12.8,0)")?, Value::Text("13".into()));
        assert!(run("lvNumberToString(1,-1)").is_err());
        assert!(run(r#"lvTileX("test")"#).is_err());
        assert!(run(r#"lvTileY("missing")"#).is_err());
        Ok(())
    }
}
