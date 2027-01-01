// SPDX-License-Identifier: MPL-2.0
//! 52OKZ100 UserfuncImpl. The emitted selector is evaluated separately
//! from the vector of APValues. Numeric gaps are not accepted.
use super::*;
use vm::{State, Value};

pub(crate) const MAX_MESSAGE: usize = 64 << 10;

// Slots assigned by UserfuncImpl's constructor helper at RVA 0x4dd70.
// Keep aliases explicit. A registered selector is not an implemented effect.
fn registered(id: i32) -> bool {
    matches!(id,-1|1000..=1004|1006..=1017|1020..=1022|1030..=1033
        |2000..=2003|2010..=2015|2020..=2026|2030..=2031|2050..=2051|2053..=2064
        |2070..=2072|2080..=2081|2090..=2092|2100..=2103|2120..=2121|2123..=2135
        |2150..=2152|3000..=3002|3010..=3012|3020..=3024|4000..=4002|4100
        |4110..=4113|4120..=4121|4130..=4132|4200..=4205|4300..=4301|4310..=4315
        |4320..=4321|4400..=4401|4410..=4412|4421|4430|4500..=4501|5000..=5005
        |5100|5200..=5201|6000..=6007|7000..=7001|8000..=8002|30001..=30003)
}

pub(crate) enum Effect {
    Continue,
    Message,
    Visual(Box<visual::Command>),
    Wait,
    Stop(u32),
    Play(Box<crysirror_core::service::AudioRequest>),
    Gain(u32, f32, i32),
    FadeStop(u32, i32, bool),
    QueryClock,
    Plane(i32, Vec<Value>),
    History(i32, [i32; 4]),
    Pointer,
    Frame,
    Desktop(i32),
    Storage(i32, Vec<Value>),
    Gl(i32),
    Profile(i32),
    WaitEvents(i32, i32),
}
#[derive(Debug, Serialize, Deserialize, Default)]
pub(crate) struct Services {
    pub flags: BTreeMap<i32, i32>,
    strings: BTreeMap<i32, String>,
    pub saved: BTreeMap<i32, String>,
    sound: sound::Sound,
    backlog: Vec<(String, [i32; 3])>,
    last_mark: i32,
    flushed_mark: i32,
    random: i32,
    pub hidden: bool,
    #[serde(default)]
    pub window: Option<[i32; 2]>,
    #[serde(default)]
    pub message_live: bool,
    #[serde(default)]
    pub planes: planes::Planes,
    #[serde(default)]
    pub gl: gl::Graphics,
    #[serde(default)]
    date: Option<[i32; 3]>,
    #[serde(default)]
    pub keywait: [u32; 4],
    pub pointer: Option<[i32; 2]>,
    #[serde(default)]
    pub skip: bool,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub erased: bool,
    pub cascade: Option<i32>,
    #[serde(default)]
    pub advance_at: u64,
    pub clock: bool,
    pub wait: Option<(i32, Option<u64>)>,
}
impl Services {
    pub fn history(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        op: i32,
        args: [i32; 4],
    ) -> Result<()> {
        self.planes.history(h, id, op, args, &self.backlog)
    }
    pub fn finish_clock(&mut self, t: crysirror_core::service::CivilTime) -> Result<i32> {
        let Some([slot, seconds, mode]) = self.date.take() else {
            return Ok(t.unix_ms.div_euclid(1000) as i32);
        };
        let d = crysirror_core::service::CivilTime::from_unix_ms(
            t.client,
            i64::from(seconds) * 1000,
            t.utc_offset_seconds,
        )
        .context("invalid Bruns civil date")?;
        let mut text = if matches!(mode, 0 | 1) {
            String::new()
        } else {
            format!("{:4}/", d.year)
        };
        text.push_str(&format!("{:2}/{:2}", d.month, d.day));
        if !matches!(mode, 0 | 2) {
            text.push_str(&format!("/{:2}:{:02}", d.hour, d.minute));
        }
        let length = text.len() as i32;
        self.store(slot, text, false)?;
        Ok(length)
    }
    pub fn new() -> Self {
        Self {
            random: 0x32d5,
            keywait: [u32::MAX; 4],
            last_mark: -1,
            flushed_mark: -1,
            ..Default::default()
        }
    }
    // 0x50410 flushes changed text into the same history accessed by
    // 4301/4310. A page separator has no voice metadata (0x56820).
    fn clear_page(&mut self, message: &mut String) -> Result<Effect> {
        if self.last_mark != self.flushed_mark {
            let count = message.lines().count();
            ensure!(
                self.backlog.len() + count + 1 <= 4096
                    && self.text_bytes() + message.len() <= 4 << 20,
                "Bruns backlog limit"
            );
            for line in message.lines() {
                self.backlog.push((
                    line.to_owned(),
                    self.sound.last_voice.take().unwrap_or([-1; 3]),
                ));
            }
            self.sound.last_voice = None;
            self.backlog.push((String::new(), [-1; 3]));
            self.flushed_mark = self.last_mark;
        }
        message.clear();
        Ok(Effect::Message)
    }
    fn text_bytes(&self) -> usize {
        self.strings
            .values()
            .chain(self.saved.values())
            .map(String::len)
            .sum::<usize>()
            + self.backlog.iter().map(|v| v.0.len()).sum::<usize>()
    }
    pub fn valid(&self) -> bool {
        self.flags.len() <= 65536
            && self.sound.valid()
            && self.planes.valid()
            && self.gl.valid()
            && (self.date.is_none() || self.clock)
            && self.backlog.len() <= 4096
            && self.strings.len() + self.saved.len() <= 8192
            && self.text_bytes() <= 4 << 20
    }
    pub(crate) fn resolve<'a>(&'a self, v: &'a Value) -> &'a str {
        match v {
            Value::Text(t) => t,
            Value::Int(k) => self.strings.get(k).map_or("", String::as_str),
        }
    }
    pub fn inherit(&mut self, other: &mut Self) {
        self.saved = std::mem::take(&mut other.saved);
        self.flags = std::mem::take(&mut other.flags);
    }
    pub fn store(&mut self, key: i32, text: String, persist: bool) -> Result<()> {
        let bytes = self.text_bytes();
        let count = self.strings.len() + self.saved.len();
        let dest = if persist {
            &mut self.saved
        } else {
            &mut self.strings
        };
        ensure!(
            (count < 8192 || dest.contains_key(&key))
                && bytes - dest.get(&key).map_or(0, String::len) + text.len() <= 4 << 20,
            "Bruns string storage limit"
        );
        dest.insert(key, text);
        Ok(())
    }
}
fn text(v: &Value) -> &str {
    if let Value::Text(t) = v { t } else { "" }
}
fn number_text(n: i32, width: i32, style: i32) -> String {
    let w = width.unsigned_abs().min(63) as usize;
    let mut s = match style {
        0 => n.to_string(),
        1 if width >= 0 => format!("{n:0w$}"),
        2 if width >= 0 => format!("{n:>w$}"),
        1..=3 => format!("{n:<w$}"),
        _ => "0".into(),
    };
    s.truncate(63);
    s
}
// A3 send-string embeds palette changes and explicit line breaks. The
// shared text layer currently uses the base color for all runs.
fn dialogue(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['$', '#']) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut input = text.chars().peekable();
    while let Some(c) = input.next() {
        match (c, input.peek()) {
            ('$', Some('N' | 'B' | 'C' | 'G' | 'K')) => {
                input.next();
            }
            ('#', Some('R')) => {
                input.next();
                out.push('\n');
            }
            ('$', Some('$')) | ('#', Some('#')) => {
                input.next();
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

pub(crate) fn dispatch(s: &mut State, values: &[Value]) -> Result<Effect> {
    let Some((Value::Int(id), args)) = values.split_first() else {
        bail!("expected integer Userfunc selector")
    };
    ensure!(registered(*id), "undefined Bruns Userfunc {id}");
    let mut result = 0;
    let svc = &mut s.services;
    let arg = |n: usize| args.get(n).context("missing Bruns Userfunc argument");
    let num = |n: usize| arg(n).map(Value::int);
    let effect = match *id {
        1000..=1004 | 1006..=1016 | 1020..=1022 | 1030..=1031 | 1033 => {
            gl::arity(*id, args)?;
            Effect::Gl(*id)
        }
        1017 | 1032 | 4500 => Effect::Storage(*id, args.to_vec()),
        2000..=2003 | 2031 | 2080..=2081 | 2090..=2092 | 7000 => {
            let mut op = visual::command(&s.config, svc, *id, args)?;
            op.apply_skip(s.profile.system, &mut svc.skip);
            if let (2000, Some(Value::Int(index))) = (*id, args.first())
                && *index >= 0
            {
                ensure!(s.read_marks.len() < 1 << 20, "Bruns read history limit");
                s.read_marks.insert((1, *index));
            }
            Effect::Visual(Box::new(op))
        }
        2010..=2015
        | 2050..=2051
        | 2053..=2064
        | 2070..=2072
        | 2103
        | 2120..=2121
        | 2123..=2135
        | 2150..=2152 => {
            let mut a: Vec<_> = args.iter().take(20).cloned().collect();
            if matches!(*id, 2063 | 2133) || (*id == 2135 && num(2)? != 0) {
                let text = svc.resolve(arg(1)?).to_owned();
                a[1] = Value::Text(text);
            }
            if *id == 2135 && num(3)? == 2 {
                ensure!(args.len() >= 9, "missing Bruns storage crop");
                Effect::Storage(*id, a)
            } else {
                Effect::Plane(*id, a)
            }
        }
        2026 => {
            svc.window = match num(0)? {
                0 => None,
                n if n < 0 => Some([num(1)?, num(2)?]),
                n => bail!("Bruns window position preset {n} unavailable"),
            };
            Effect::Message
        }
        2021 => {
            svc.hidden = num(0)? == 0;
            Effect::Message
        }
        // Userfunc 2023 and send-string control -1 both call 0x50410.
        2023 => svc.clear_page(&mut s.message)?,
        -1 | 2022 => {
            // 0x51390 forwards exactly the first two values to 0x4f640.
            // Save/load dialogs append an unused third argument.
            let [part, number, ..] = args else {
                bail!("send-string needs text/control and mark")
            };
            let mark = number.int();
            // 0x51390 resolves a nonnegative integer as a temporary
            // string index. Negative controls pass through unchanged.
            match part {
                Value::Text(_) | Value::Int(0..)
                    if *id == 2022 || matches!(part, Value::Text(_)) =>
                {
                    let original = svc.resolve(part);
                    let text = if *id == -1 {
                        dialogue(original)
                    } else {
                        std::borrow::Cow::Borrowed(original)
                    };
                    ensure!(
                        s.message.len() + text.len() <= MAX_MESSAGE,
                        "Bruns text window limit"
                    );
                    s.message.push_str(&text);
                    svc.last_mark = mark;
                    if mark >= 0 && !s.profile.system {
                        ensure!(s.read_marks.len() < 1 << 20, "Bruns read history limit");
                        s.read_marks
                            .insert((s.frame.scene.wrapping_add(10000), mark));
                    }
                    Effect::Message
                }
                Value::Int(-1) => svc.clear_page(&mut s.message)?,
                Value::Int(-2 | -3) => {
                    s.waiting = true;
                    Effect::Wait
                }
                _ => bail!("invalid Bruns text control {part:?}"),
            }
        }
        // All of these point to 0x51330, which constructs UFResult(0).
        2020 | 2024 | 2025 | 2030 | 2100..=2102 | 4311 | 4315 | 4501 | 5002 => Effect::Continue,
        3000..=3002 | 3010..=3012 | 3020..=3024 => {
            sound::dispatch(&s.config.settings, &mut svc.sound, &svc.flags, *id, args)?
        }
        4000 => {
            let (mask, ms, mode) = (num(0)?, num(1)?, num(2)?);
            ensure!(
                mask & !0xed07 == 0 && (mask != 0 || ms >= 0),
                "unsupported Bruns event mask {mask:#x}"
            );
            // 0x540b0 checks skip before constructing the wait. Mode 3
            // releases latched skip through 0x4ed80. Auto is independent.
            if !s.profile.system && svc.skip && mode == 1 {
                Effect::Continue
            } else {
                if !s.profile.system && svc.skip && mode == 3 {
                    svc.skip = false;
                }
                Effect::WaitEvents(mask, ms)
            }
        }
        4001 => Effect::Frame,
        4002 => {
            let k = num(0)? as usize;
            if k <= 100 {
                let bit = 1 << (k % 32);
                let word = &mut svc.keywait[k / 32];
                if num(1)? != 0 {
                    *word |= bit;
                } else {
                    *word &= !bit;
                }
            }
            if svc.message_live {
                Effect::Message
            } else {
                Effect::Continue
            }
        }
        4100 => {
            svc.store(num(0)?, text(arg(1)?).to_owned(), false)?;
            Effect::Continue
        }
        4110 => {
            result = svc.flags.get(&num(0)?).copied().unwrap_or(0);
            Effect::Continue
        }
        4111 => {
            let key = num(0)?;
            ensure!(
                svc.flags.len() < 65536 || svc.flags.contains_key(&key),
                "Bruns flag map limit"
            );
            svc.flags.insert(key, num(1)?);
            Effect::Continue
        }
        4112 => {
            let data = svc.saved.get(&num(0)?).cloned().unwrap_or_default();
            svc.store(num(1)?, data, false)?;
            Effect::Continue
        }
        4113 => {
            svc.store(num(0)?, svc.resolve(arg(1)?).to_owned(), true)?;
            Effect::Continue
        }
        4120 => {
            result = s.config.settings.flags.get(&num(0)?).copied().unwrap_or(0);
            Effect::Continue
        }
        4121 => {
            let value = s
                .config
                .settings
                .strings
                .get(&num(0)?)
                .cloned()
                .unwrap_or_default();
            svc.store(num(1)?, value, false)?;
            Effect::Continue
        }
        4130 => {
            result = i32::from(s.read_marks.contains(&(num(0)?, num(1)?)));
            Effect::Continue
        }
        4131 => {
            let key = (num(0)?, num(1)?);
            if num(2)? != 0 {
                ensure!(s.read_marks.len() < 1 << 20, "Bruns read history limit");
                s.read_marks.insert(key);
            } else {
                s.read_marks.remove(&key);
            }
            Effect::Continue
        }
        4132 => {
            let start = num(0)?;
            let end = num(1)?.max(start);
            s.read_marks
                .retain(|(group, _)| *group < start || *group > end);
            Effect::Continue
        }
        4200..=4205 | 4400..=4401 | 4410..=4412 | 4430 | 6000..=6005 | 6007 => Effect::Profile(*id),
        4300 => {
            svc.backlog.clear();
            svc.last_mark = -1;
            svc.flushed_mark = -1;
            svc.sound.last_voice = None;
            Effect::Continue
        }
        4301 => {
            let name = text(arg(0)?);
            ensure!(
                svc.backlog.len() < 4096 && svc.text_bytes() + name.len() <= 4 << 20,
                "Bruns backlog limit"
            );
            svc.backlog
                .push((name.to_owned(), [num(1)?, num(2)?, num(3)?]));
            Effect::Continue
        }
        4310 => {
            result = svc.backlog.len() as i32;
            Effect::Continue
        }
        4312..=4314 => {
            result = svc
                .backlog
                .get(num(0)? as usize)
                .map_or(-2, |v| v.1[(*id - 4312) as usize]);
            Effect::Continue
        }
        4421 => {
            let (point, field, dest) = (num(0)?, num(1)?, num(2)?);
            result = if let Some(p) = s.config.settings.points.get(&point) {
                match field {
                    0 => p.kind,
                    1 => 0,
                    2 => p.x,
                    3 => p.y,
                    4 => p.page,
                    5 => p.image,
                    6..=8 => {
                        let text = p
                            .text
                            .get((field - 6) as usize)
                            .cloned()
                            .unwrap_or_default();
                        let length = text.encode_utf16().count() as i32;
                        svc.store(dest, text, false)?;
                        length
                    }
                    _ => -1,
                }
            } else {
                -1
            };
            Effect::Continue
        }
        4320 | 4321 => Effect::History(*id, [num(0)?, num(1)?, num(2)?, num(3)?]),
        5000 => {
            result = text(arg(0)?).encode_utf16().count() as i32;
            Effect::Continue
        }
        // Both operator== and operator< are called. Only the less-than
        // flag is consumed by the native NEG/SBB/AND/ADD sequence.
        5001 => {
            result = if text(arg(0)?)
                .encode_utf16()
                .lt(text(arg(1)?).encode_utf16())
            {
                -1
            } else {
                1
            };
            Effect::Continue
        }
        5003 => {
            let key = num(0)?;
            let mut data = String::new();
            for v in args.iter().skip(1).take(5) {
                if *v == Value::Int(-1) {
                    break;
                }
                let t = svc.resolve(v);
                ensure!(data.len() + t.len() <= 4 << 20, "Bruns concatenation limit");
                data.push_str(t);
            }
            result = data.encode_utf16().count() as i32;
            svc.store(key, data, false)?;
            Effect::Continue
        }
        5004 => {
            let data = number_text(num(1)?, num(2)?, num(3)?);
            result = data.len() as i32;
            svc.store(num(0)?, data, false)?;
            Effect::Continue
        }
        5005 => {
            svc.date = Some([num(0)?, num(1)?, num(2)?]);
            svc.clock = true;
            Effect::QueryClock
        }
        6006 | 7001 | 8000 | 8001 | 30001 | 30003 => Effect::Desktop(*id),
        // RVA 0x72130 checks membership in the local Administrators group.
        // The scoped VM has no privileged OS identity.
        30002 => {
            result = 1;
            Effect::Continue
        }
        8002 => Effect::Pointer,
        5100 => {
            svc.clock = true;
            Effect::QueryClock
        }
        5200 => {
            let modulus = num(0)?;
            svc.random = svc.random.wrapping_mul(0x10dcd).wrapping_abs();
            if !matches!(modulus, -1..=1) {
                result = (svc.random >> 8) % modulus;
            }
            Effect::Continue
        }
        5201 => {
            let seed = num(0)?;
            svc.random = if seed >= 8000 { seed } else { 0x32d5 };
            Effect::Continue
        }
        _ => bail!(
            "unimplemented Bruns Userfunc {id} with {} arguments",
            args.len()
        ),
    };
    s.reflag = result;
    Ok(effect)
}
#[test]
fn registry_shape() {
    assert_eq!((-1..=30003).filter(|n| registered(*n)).count(), 162);
    assert!(!registered(1005) && !registered(2052) && !registered(2122) && !registered(4420));
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Int as I, Text as T};
    fn fresh() -> State {
        State::new(Config {
            directory: "scene".into(),
            scene: 3,
            set: 0,
            canvas: [800, 600],
            settings: Default::default(),
        })
    }
    fn run(s: &mut State, args: &[Value]) -> i32 {
        assert!(matches!(dispatch(s, args).unwrap(), Effect::Continue));
        s.reflag
    }
    #[test]
    fn every_native_selector_reaches_a_semantic_dispatch() {
        let mut count = 0;
        for id in (-1..=30003).filter(|id| registered(*id)) {
            let mut values = vec![I(0); 32];
            values[0] = I(id);
            match id {
                -1 | 2022 => {
                    values.truncate(3);
                    values[1] = T("sample".into());
                }
                2031 => {
                    values[1] = I(1);
                    values[2] = T("choose".into());
                }
                2090 => values[1] = T("movie.webm".into()),
                _ => (),
            }
            let mut s = fresh();
            dispatch(&mut s, &values).unwrap_or_else(|e| panic!("selector {id}: {e}"));
            count += 1;
        }
        assert_eq!(count, 162);
    }
    #[test]
    fn date_widths_and_flow_fields() {
        let mut s = fresh();
        let now = crysirror_core::service::CivilTime::from_unix_ms(ClientId(1), 0, 3600).unwrap();
        for (mode, expected) in [
            (0, " 1/ 1"),
            (1, " 1/ 1/ 1:00"),
            (2, "1970/ 1/ 1"),
            (3, "1970/ 1/ 1/ 1:00"),
        ] {
            dispatch(&mut s, &[I(5005), I(12), I(0), I(mode)]).unwrap();
            assert_eq!(s.services.finish_clock(now).unwrap(), expected.len() as i32);
            assert_eq!(s.services.strings[&12], expected);
        }
        let cfg = Config::from_settings(
            "scene".into(),
            Some(br#"(:flowmode (spMap ((3 (type 2) (x 5) (page 7) (text1 "first")))))"#),
        )
        .unwrap();
        s.config = cfg;
        assert_eq!(run(&mut s, &[I(4421), I(3), I(2), I(0)]), 5);
        assert_eq!(run(&mut s, &[I(4421), I(3), I(6), I(2)]), 5);
        assert_eq!(s.services.strings[&2], "first");
        assert_eq!(run(&mut s, &[I(4421), I(9), I(6), I(2)]), -1);
    }
    #[test]
    fn system_text_ignores_trailing_operand_and_does_not_mark_user_history() {
        let mut s = fresh();
        s.profile.system = true;
        run(&mut s, &[I(4100), I(1045), T("slot".into())]);
        assert!(matches!(
            dispatch(&mut s, &[I(2022), I(1045), I(1), I(-1)]).unwrap(),
            Effect::Message
        ));
        assert_eq!(s.message, "slot");
        assert!(s.read_marks.is_empty());
    }
    #[test]
    fn strings_are_utf16_and_index_resolution_is_per_call() {
        let mut s = fresh();
        run(&mut s, &[I(4100), I(1), T("🌐".into())]);
        assert_eq!(run(&mut s, &[I(5000), T("🌐".into())]), 2);
        assert_eq!(run(&mut s, &[I(5000), I(1)]), 0);
        assert_eq!(run(&mut s, &[I(5001), T("A".into()), T("B".into())]), -1);
        assert_eq!(run(&mut s, &[I(5001), T("A".into()), T("A".into())]), 1);
        assert_eq!(run(&mut s, &[I(5004), I(2), I(-2), I(4), I(1)]), 4);
        assert_eq!(
            run(&mut s, &[I(5003), I(2), I(1), I(2), I(-1), T("x".into())]),
            6
        );
        assert_eq!(s.services.strings[&2], "🌐-002");
        run(&mut s, &[I(4113), I(4), I(2)]);
        run(&mut s, &[I(4112), I(4), I(3)]);
        assert_eq!(s.services.strings[&3], "🌐-002");
        assert!(matches!(
            dispatch(&mut s, &[I(2022), I(3), I(6)]).unwrap(),
            Effect::Message
        ));
        assert_eq!(s.message, "🌐-002");
        assert_eq!(run(&mut s, &[I(4130), I(10003), I(6)]), 1);
        dispatch(&mut s, &[I(2021), I(0)]).unwrap();
        assert!(s.services.hidden);
        assert_eq!(s.message, "🌐-002");
        dispatch(&mut s, &[I(2023)]).unwrap();
        assert_eq!(s.message, "");
    }
    #[test]
    fn save_restores_flags_backlog_random_read_marks() {
        let mut s = fresh();
        run(&mut s, &[I(4111), I(4), I(75)]);
        run(&mut s, &[I(4131), I(8), I(7), I(1)]);
        run(&mut s, &[I(4131), I(9), I(7), I(1)]);
        run(&mut s, &[I(4132), I(8), I(8)]);
        run(&mut s, &[I(4301), T("text".into()), I(1), I(2), I(3)]);
        run(&mut s, &[I(5201), I(1)]);
        let mut copy: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(copy.valid());
        assert_eq!(run(&mut copy, &[I(4110), I(4)]), 75);
        assert_eq!(run(&mut copy, &[I(4130), I(8), I(7)]), 0);
        assert_eq!(run(&mut copy, &[I(4130), I(9), I(7)]), 1);
        assert_eq!(run(&mut copy, &[I(4310)]), 1);
        for n in 0..3 {
            assert_eq!(run(&mut copy, &[I(4312 + n), I(0)]), 1 + n);
        }
        run(&mut copy, &[I(4300)]);
        assert_eq!(run(&mut copy, &[I(4312), I(0)]), -2);
        assert_eq!(copy.services.random, 0x32d5);
        assert_eq!(
            run(&mut copy, &[I(5200), I(13)]),
            ((0x32d5 * 0x10dcd) >> 8) % 13
        );
        assert_eq!(run(&mut copy, &[I(5200), I(0)]), 0);
    }
    #[test]
    fn wait_mode_can_bypass_or_cancel_latched_skip() {
        let mut s = fresh();
        s.services.skip = true;
        assert_eq!(run(&mut s, &[I(4000), I(1), I(100), I(1)]), 0);
        assert!(s.services.skip);
        s.profile.system = true;
        assert!(matches!(
            dispatch(&mut s, &[I(4000), I(1), I(100), I(1)]).unwrap(),
            Effect::WaitEvents(1, 100)
        ));
        s.profile.system = false;
        assert!(matches!(
            dispatch(&mut s, &[I(4000), I(1), I(100), I(3)]).unwrap(),
            Effect::WaitEvents(1, 100)
        ));
        assert!(!s.services.skip);
    }
    #[test]
    fn effects_and_unsupported_selectors_are_distinct() {
        let mut s = fresh();
        assert!(matches!(
            dispatch(&mut s, &[I(5100)]).unwrap(),
            Effect::QueryClock
        ));
        assert!(s.services.clock);
        assert!(matches!(
            dispatch(&mut s, &[I(4000), I(2), I(150), I(0)]).unwrap(),
            Effect::WaitEvents(2, 150)
        ));
        assert!(dispatch(&mut s, &[I(4000), I(65536), I(150), I(0)]).is_err());
        assert!(matches!(
            dispatch(&mut s, &[I(3011)]).unwrap(),
            Effect::Stop(0)
        ));
        assert!(matches!(
            dispatch(&mut s, &[I(3021)]).unwrap(),
            Effect::Stop(1)
        ));
        run(&mut s, &[I(3023), I(12), I(80)]);

        for n in [
            2020, 2024, 2025, 2030, 2100, 2101, 2102, 4311, 4315, 4501, 5002,
        ] {
            s.reflag = 77;
            assert_eq!(run(&mut s, &[I(n)]), 0);
        }
        assert!(
            dispatch(&mut s, &[I(1005)])
                .err()
                .unwrap()
                .to_string()
                .contains("undefined")
        );
        assert!(dispatch(&mut s, &[I(4111)]).is_err());
    }

    #[test]
    fn native_config_constants_and_resource_patterns() {
        let bytes = br#"((:window (:window-width 1280) (:window-height 720))
            (:resource (:sound-basename "fx") (:sound-extension "ogg")
              (:voice-scene-num-digits 3) (:voice-voice-prefix "S"))
            (:flag-constants (1 . 900) (-1 . 100))
            (:string-constants (2 . "Hi")))"#;
        let cfg = Config::from_settings("scene".into(), Some(bytes)).unwrap();
        assert_eq!(cfg.canvas, [1280, 720]);
        assert_eq!(cfg.settings.numbered(false, 3), "effect/fx0003.ogg");
        assert_eq!(cfg.settings.voice(5, 11), "voice/005/S00500011.um3");
        let mut s = State::new(cfg);
        assert_eq!(run(&mut s, &[I(4120), I(1)]), 900);
        assert_eq!(run(&mut s, &[I(4120), I(-1)]), 0);
        run(&mut s, &[I(4121), I(2), I(9)]);
        assert_eq!(s.services.strings[&9], "Hi");
        assert!(
            Config::from_settings("scene".into(), Some(b"(:window (:window-height 2))")).is_err()
        );
    }

    #[test]
    fn clear_records_voice_and_page_break_once() {
        let mut s = fresh();
        dispatch(&mut s, &[I(3020), I(2), I(99)]).unwrap();
        dispatch(&mut s, &[I(-1), T("line".into()), I(8)]).unwrap();
        dispatch(&mut s, &[I(-1), I(-1), I(-1)]).unwrap();
        dispatch(&mut s, &[I(2023)]).unwrap();
        assert_eq!(run(&mut s, &[I(4310)]), 2);
        for (id, val) in [(4312, 2), (4313, 99), (4314, 100)] {
            assert_eq!(run(&mut s, &[I(id), I(0)]), val);
            assert_eq!(run(&mut s, &[I(id), I(1)]), -1);
        }
    }
}
