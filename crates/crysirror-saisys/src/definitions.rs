// SPDX-License-Identifier: MPL-2.0
//! TMap::define2 vocabulary. Record widths and field order come from the
//! comma counts and assignments at 0x42669C..0x42C304.
use super::*;
use registers::Registers;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Definitions {
    maps: BTreeMap<String, i32>,
    places: BTreeMap<String, i32>,
    graphics: BTreeMap<i32, [String; 4]>,
    pub(super) controls: Vec<(String, String, [i32; 4])>,
    pub(super) scenes: BTreeMap<String, Target>,
    pub(super) moves: BTreeMap<String, (i32, String)>,
    pub(super) replacements: BTreeMap<String, String>,
    initial: BTreeMap<String, i32>,
    events: Vec<Event>,
    clock_events: Vec<Event>,
}
pub(super) struct Target {
    pub(super) file: String,
    pub(super) entry: String,
    pub(super) duration: i32,
}
struct Event {
    marker: i32,
    key: String,
    place: String,
    day: String,
    time: String,
    condition: String,
    mask: i32,
}

fn bounds(text: &str, end: i32, parse: impl Fn(&str) -> Result<i32>) -> Result<(i32, i32)> {
    if matches!(text, "なし" | "") {
        return Ok((0, end));
    }
    if let Some((l, r)) = text.split_once('～') {
        return Ok((
            if l.is_empty() { 0 } else { parse(l)? },
            if r.is_empty() { end } else { parse(r)? },
        ));
    }
    let v = parse(text)?;
    Ok((v, v))
}

fn minute(text: &str) -> Result<i32> {
    let (h, m) = text.split_once(':').context("expected hour:minute")?;
    let (h, m) = (h.parse::<u16>()?, m.parse::<u16>()?);
    ensure!(m < 60 && (h < 24 || h == 24 && m == 0), "clock range");
    Ok(i32::from(h * 60 + m))
}

// 0x42C99C chooses a two-character operator before testing '<' and '>'.
pub(super) fn condition(text: &str, r: &Registers) -> Result<bool> {
    for test in text.split(',').map(str::trim) {
        if matches!(test, "なし" | "") {
            continue;
        }
        let (op, lhs, rhs) = ["==", "!=", ">=", "<=", ">", "<", "&&", "!&", "~~", "!~"]
            .into_iter()
            .find_map(|op| test.split_once(op).map(|(a, b)| (op, a, b)))
            .context("unsupported map condition")?;
        let (x, y) = (r.get(lhs.trim())?, r.get(rhs.trim())?);
        if !match op {
            "==" => x == y,
            "!=" => x != y,
            ">=" => x >= y,
            "<=" => x <= y,
            ">" => x > y,
            "<" => x < y,
            "&&" => x & y != 0,
            "!&" => x & y == 0,
            "~~" => x & 1i32.wrapping_shl(y as u32) != 0,
            _ => x & 1i32.wrapping_shl(y as u32) == 0,
        } {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Definitions {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        let (text, _, bad) = encoding_rs::SHIFT_JIS.decode(data);
        ensure!(
            !bad && !text.contains('\0'),
            "expected readable CP932 definitions"
        );
        let mut d = Self::default();
        for (i, raw) in text.lines().enumerate() {
            let row = raw.split(';').next().unwrap_or("").trim();
            if row.is_empty() || matches!(row, "##START" | "##END") {
                continue;
            }
            ensure!(i < 8192 && row.len() <= 8192, "definition size limit");
            let (op, args) = row.split_at_checked(5).context("invalid define2 row")?;
            let a: Vec<_> = args.split(',').map(str::trim).collect();
            ensure!(a.iter().all(|s| s.len() <= 255), "definition operand limit");
            match (op, a.len()) {
                ("##MAP", 10) | ("##PLC", 7) => {
                    let id = a[0].parse()?;
                    if op == "##MAP" {
                        let names = std::array::from_fn(|j| a[6 + j].replace('\\', "/"));
                        ensure!(d.graphics.insert(id, names).is_none(), "duplicate map id");
                    } else {
                        d.controls.push((
                            a[1].into(),
                            a[2].into(),
                            [a[3].parse()?, a[4].parse()?, a[5].parse()?, a[6].parse()?],
                        ));
                    }
                    let dst = if op == "##MAP" {
                        &mut d.maps
                    } else {
                        &mut d.places
                    };
                    ensure!(dst.insert(a[1].into(), id).is_none(), "duplicate location");
                }
                ("##VAL", 3) => {
                    a[0].parse::<i32>()?;
                    let n = match a[2] {
                        "on" | "true" => 1,
                        "off" | "false" => 0,
                        s => s.parse()?,
                    };
                    ensure!(
                        d.initial.insert(a[1].into(), n).is_none_or(|old| old == n),
                        "conflicting variable initializers"
                    );
                }
                ("##REG", 2) => d.define(a[0], a[1])?,
                ("##SCN", 4) => {
                    let file = a[2].replace('\\', "/");
                    ensure!(
                        !a[0].is_empty() && !d.moves.contains_key(a[0]) && valid_file(&file),
                        "invalid SCN target"
                    );
                    let target = Target {
                        file,
                        entry: a[3].into(),
                        duration: a[1].parse()?,
                    };
                    ensure!(
                        d.scenes.insert(a[0].into(), target).is_none(),
                        "duplicate SCN name"
                    );
                }
                // The second target kind (0x42809C, 0x42D0FD) returns a
                // destination map instead of a scenario file and entry.
                ("##MOV", 3) => {
                    ensure!(
                        !a[0].is_empty() && !a[2].is_empty() && !d.scenes.contains_key(a[0]),
                        "invalid map move"
                    );
                    ensure!(
                        d.moves
                            .insert(a[0].into(), (a[1].parse()?, a[2].into()))
                            .is_none(),
                        "duplicate map move"
                    );
                }
                ("##EVN" | "##WEK" | "##HOL" | "##ALL" | "##NOF" | "##GOD", 5..)
                | ("##GTO", 6..) => {
                    let (marker, a) = if op == "##GTO" {
                        (a[0].parse::<i32>()?, &a[1..])
                    } else {
                        (0, &a[..])
                    };
                    let default_mask = match op {
                        "##NOF" => 0x0f00,
                        "##ALL" | "##GTO" | "##GOD" => 0x7f00,
                        "##HOL" => 0x6000,
                        _ => 0x1f00,
                    };
                    // The three named groups override the directive's
                    // numeric-day default before 曜 is tested (0x4290CD).
                    let (mask, day) = if a[2].contains("月木") {
                        (0x0f00, "")
                    } else if a[2].contains("平日") {
                        (0x1f00, "")
                    } else if a[2].contains("休日") {
                        (0x6000, "")
                    } else {
                        (default_mask, a[2])
                    };
                    let events = if op == "##GOD" {
                        &mut d.clock_events
                    } else {
                        &mut d.events
                    };
                    events.push(Event {
                        marker,
                        key: a[0].into(),
                        place: a[1].into(),
                        day: day.into(),
                        time: a[3].into(),
                        condition: a[4..].join(","),
                        mask,
                    });
                }
                _ => bail!("unsupported define2 row {} ({op})", i + 1),
            }
        }
        Ok(d)
    }
    fn define(&mut self, name: &str, value: &str) -> Result<()> {
        ensure!(
            !name.is_empty()
                && name.len() <= 128
                && value.len() <= 128
                && (self.replacements.len() < 512 || self.replacements.contains_key(name)),
            "register size"
        );
        self.replacements.insert(name.into(), value.into());
        Ok(())
    }
    pub(super) fn local(&mut self, line: &str) -> Result<bool> {
        let Some(definition) = line.strip_prefix("##REG") else {
            return Ok(matches!(line, "##START" | "##END"));
        };
        let (name, value) = definition
            .split(';')
            .next()
            .unwrap()
            .split_once(',')
            .context("invalid local register")?;
        self.define(name.trim(), value.trim())?;
        Ok(true)
    }
    pub(super) fn init(&self) -> Result<Registers> {
        let mut r = Registers::default();
        for (name, n) in &self.initial {
            r.store(name, *n)?;
        }
        Ok(r)
    }
    pub(super) fn location(&self, map: bool, name: &str) -> Result<i32> {
        let id = if map {
            self.maps.get(name)
        } else {
            self.places.get(name)
        };
        id.copied()
            .filter(|n| *n > 0)
            .with_context(|| format!("unknown {} {name}", if map { "map" } else { "place" }))
    }
    // TForm 0x4180C4 -> TMap 0x425948 selects four adjacent image names.
    pub(super) fn map_image(&self, map: i32, minutes: i32) -> Result<&str> {
        let n = match minutes {
            300..=479 => 0,
            480..=959 => 1,
            960..=1139 => 2,
            _ => 3,
        };
        self.map_sheet(map, n)
    }
    pub(super) fn places_on(&self, map: i32) -> impl Iterator<Item = &(String, String, [i32; 4])> {
        self.controls
            .iter()
            .filter(move |(_, parent, _)| self.maps.get(parent) == Some(&map))
            .take(10)
    }
    pub(super) fn map_sheet(&self, map: i32, n: usize) -> Result<&str> {
        let file = self
            .graphics
            .get(&map)
            .and_then(|names| names.get(n))
            .context("missing navigation map")?;
        ensure!(valid_file(file), "invalid map image");
        Ok(file)
    }
    pub(super) fn clock_event(
        &self,
        day: i32,
        minutes: i32,
        r: &Registers,
    ) -> Result<Option<&str>> {
        if self.clock_events.is_empty() {
            return Ok(None);
        }
        // 0x417DA7 passes the current map register to 0x42D6C0,
        // which resolves the corresponding place ID before matching.
        let id = r.get("%マップ%")?;
        let place = self
            .controls
            .iter()
            .find_map(|(p, _, _)| (self.places.get(p) == Some(&id)).then_some(p.as_str()))
            .unwrap_or("");
        Ok(Self::matching(&self.clock_events, place, day, minutes, r)?.map(|(key, _)| key))
    }
    pub(super) fn event(
        &self,
        place: &str,
        day: i32,
        minutes: i32,
        r: &Registers,
    ) -> Result<Option<(&str, i32)>> {
        self.location(false, place)?;
        Self::matching(&self.events, place, day, minutes, r)
    }
    fn matching<'a>(
        events: &'a [Event],
        place: &str,
        day: i32,
        minutes: i32,
        r: &Registers,
    ) -> Result<Option<(&'a str, i32)>> {
        for e in events {
            if matches!(e.place.as_str(), "なし" | "") || e.place == place {
                if eligible(e.mask, &e.day, &e.time, &e.condition, day, minutes, r)? {
                    return Ok(Some((&e.key, e.marker)));
                }
            }
        }
        Ok(None)
    }
}

pub(super) fn valid_file(file: &str) -> bool {
    file.len() <= 255 && VfsPath::new(Mount::Asset, file).is_ok_and(|p| p.relative() == file)
}

// 0x42D2D4 uses the previous weekday before 05:00, but the day-range
// comparison still uses the current day byte.
pub(super) fn eligible(
    mask: i32,
    days: &str,
    time: &str,
    expr: &str,
    day: i32,
    minutes: i32,
    r: &Registers,
) -> Result<bool> {
    const BITS: [i32; 7] = [0x4000, 0x100, 0x200, 0x400, 0x800, 0x1000, 0x2000];
    let weekday = (day.rem_euclid(7) - i32::from(minutes < 300)).rem_euclid(7);
    let bit = BITS[weekday as usize];
    // Form callback 0x418CEE and map reader 0x42920B both test the
    // seven weekday characters in this order, with a wildcard day byte.
    let (mask, days) = if days.contains('曜') {
        let index = "日月火水木金土"
            .chars()
            .position(|c| days.contains(c))
            .context("invalid weekday")?;
        (BITS[index], "")
    } else {
        (mask, days)
    };
    let (d0, d1) = bounds(days, 255, |s| Ok(s.parse::<u8>()?.into()))?;
    let (t0, t1) = bounds(time, 1440, minute)?;
    if bit & mask == 0
        || (d0 != 255 && !(d0..=d1).contains(&(day & 255)))
        || !(t0..=t1).contains(&minutes)
    {
        return Ok(false);
    }
    condition(expr, r)
}

// Native area records are queued as the complete argument string (424D38).
// The UI consumes the tag, ID bias, Rect, button attribute and optional
// expression when building the controls (4249FD..424CCB).
#[derive(Serialize, Deserialize)]
pub(super) struct Area {
    tag: String,
    id: i32,
    edges: [i32; 4],
    attribute: i32,
    condition: String,
}
impl Area {
    pub(super) fn parse(a: &[&str]) -> Result<Self> {
        ensure!(
            a.len() >= 7,
            "area requires tag, id, rectangle and attribute"
        );
        let area = Self {
            tag: a[0].into(),
            id: a[1]
                .parse::<i32>()?
                .checked_add(100)
                .context("area ID overflow")?,
            edges: [a[2].parse()?, a[3].parse()?, a[4].parse()?, a[5].parse()?],
            attribute: a[6].parse()?,
            condition: a[7..].join(","),
        };
        ensure!(area.valid(), "invalid area");
        Ok(area)
    }
    pub(super) fn valid(&self) -> bool {
        let [l, t, r, b] = self.edges;
        !self.tag.is_empty()
            && self.tag.len() <= 255
            && self.condition.len() <= 255
            && l < r
            && t < b
    }
    pub(super) fn hit(&self, x: i32, y: i32, regs: &Registers) -> Result<Option<&str>> {
        let [l, t, r, b] = self.edges;
        Ok(
            if (l..r).contains(&x) && (t..b).contains(&y) && condition(&self.condition, regs)? {
                Some(&self.tag)
            } else {
                None
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn day_time_and_signed_conditions() -> Result<()> {
        let mut r = Registers::default();
        r.store("x", 10)?;
        assert!(condition(
            "x>1,x<11,x>=10,x<=10,x==10,x!=11,x&&2,x!&1,x~~3,x!~0",
            &r
        )?);
        assert!(!condition("x==10,x<4", &r)?);
        assert!(!eligible(0x1f00, "1～2", "0:00～23:59", "", 1, 299, &r)?);
        assert!(eligible(0x1f00, "1～2", "0:00～23:59", "", 1, 300, &r)?);
        assert!(!eligible(0x7f00, "0～99", "0:00～5:00", "", 1, 301, &r)?);
        assert!(condition("unknownOperand", &r).is_err());
        Ok(())
    }
    #[test]
    fn named_days_override_default_event_mask() -> Result<()> {
        let r = Registers::default();
        for (days, yes, no) in [
            ("月木", 4, 5),
            ("平日", 5, 6),
            ("休日", 0, 1),
            ("日曜", 7, 1),
            ("木曜", 4, 2),
        ] {
            let row = format!("##ALL test,gate,{days},なし,なし");
            let defs = Definitions::parse(&encoding_rs::SHIFT_JIS.encode(&row).0)?;
            let e = &defs.events[0];
            let check = |day| eligible(e.mask, &e.day, &e.time, &e.condition, day, 300, &r);
            assert!(check(yes)?);
            assert!(!check(no)?);
        }
        assert!(eligible(0x7f00, "月曜", "", "", 2, 299, &r)?);
        assert!(!eligible(0x7f00, "月曜", "", "", 2, 300, &r)?);
        assert!(eligible(0x7f00, "曜", "", "", 1, 300, &r).is_err());
        Ok(())
    }
    #[test]
    fn reject_malformed_tables() {
        for line in [
            "##SCN bad,3,../file,tag",
            "##PLC p,3",
            "##VAL 1,x,f",
            "##BAD",
        ] {
            assert!(Definitions::parse(line.as_bytes()).is_err(), "{line}");
        }
    }
}
