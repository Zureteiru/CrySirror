// SPDX-License-Identifier: MPL-2.0
//! R8 extensions operate on VM state and mounted data only. No TCM code
//! is run, and the original memory offsets are local object identifiers.
use super::{Adv98vAssets, Adv98vSaves, Vm};

fn reg(s: &str) -> Result<usize, String> {
    match s.as_bytes() {
        [c] if c.is_ascii_alphabetic() => Ok((c.to_ascii_uppercase() - b'A') as usize),
        _ => Err("expected register letter".into()),
    }
}
impl Vm {
    pub(super) fn acte(&mut self, cmd: &str) -> Result<(), String> {
        for line in cmd.split(',') {
            let mut words = line.split_ascii_whitespace();
            let op = words.next().unwrap_or("").to_ascii_uppercase();
            let params = words
                .map(str::parse::<usize>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| format!("invalid ACTE {op}"))?;
            match (op.as_str(), params.as_slice()) {
                ("INIT", []) | ("EXIT", []) => {
                    self.back.pixels.fill(0);
                    self.access_back = false;
                    self.acte_debug = false;
                }
                ("DEBUG", [mode]) => self.acte_debug = *mode != 0,
                ("ACCESS", [p @ 0..=1]) => self.access_back = *p != 0,
                ("COPY", [sp @ 0..=1, sx, sy, w, h, dp @ 0..=1, dx, dy]) => {
                    if [sx, dx, w].iter().any(|&&v| v > 80) || [sy, dy, h].iter().any(|&&v| v > 400)
                    {
                        return Err("invalid ACTE rectangle".into());
                    }
                    let src = [sx * 8, *sy, w * 8, *h];
                    let dst = [dx * 8, *dy];
                    match (sp, dp) {
                        (0, 0) => self.page.copy_region(None, src, dst),
                        (1, 1) => self.back.copy_region(None, src, dst),
                        (0, 1) => self.back.copy_region(Some(&self.page), src, dst),
                        _ => self.page.copy_region(Some(&self.back), src, dst),
                    }
                    if *dp == 0 {
                        self.graphics_dirty = true;
                        self.frame_dirty = true
                    }
                }
                _ => self.warn(format!("unsupported ACTE {op}")),
            }
        }
        Ok(())
    }
    pub(super) fn hover(&mut self, idx: Option<usize>) {
        if self.hovered != idx {
            self.hovered = idx;
            self.graphics_dirty = true;
            self.frame_dirty = true;
        }
    }
    pub(super) fn extension(
        &mut self,
        plugin: &str,
        nums: &[u16],
        args: &[String],
        assets: &dyn Adv98vAssets,
        saves: &mut dyn Adv98vSaves,
    ) -> Result<bool, String> {
        let file = plugin.rsplit(['\\', '/']).next().unwrap_or(plugin);
        let arg = || args.first().map(String::as_str).ok_or("missing TCM string");
        match (file, nums) {
            ("pushpalh.tcm", [mode @ (0 | 1), entries @ ..]) => {
                if entries.len() > 16 || entries.iter().any(|&n| n >= 16) {
                    return Err("PUSHPALH index outside palette".into());
                }
                for i in 0..16 {
                    if !entries.is_empty() && !entries.contains(&(i as u16)) {
                        continue;
                    }
                    if *mode == 0 {
                        self.palette_backup[i] = self.page.palette[i]
                    } else {
                        self.page.palette[i] = self.palette_backup[i]
                    }
                }
                if *mode == 1 {
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                }
            }
            ("putnameh.tcm", [index, address]) if *index < 64 => {
                if !self
                    .loaded_tcm
                    .get(address)
                    .is_some_and(|p| p.ends_with("exreg.tcm"))
                {
                    return Err("PUTNAMEH requires EXREG".into());
                }
                let name = self.ext.string(*index as usize)?;
                if name.len() > 32 {
                    return Err("NAME.DEF string too long".into());
                }
                let mut data = [255; 256];
                data[..name.len()].copy_from_slice(name);
                saves.write_name_def(&data)?;
                self.name_def = name.to_vec();
            }
            ("operator.tcm", []) => match args {
                [letter] => self.operator_result = reg(letter)?,
                [a, op, b] => {
                    let value = |s: &str| -> Result<u16, String> {
                        if let Some(flag) = s.strip_prefix('#') {
                            let n = flag.parse::<usize>().map_err(|_| "bad flag")?;
                            if n >= 1024 {
                                return Err("bad flag".into());
                            }
                            return Ok(Self::flag(&self.flags, n + 1).into());
                        }
                        if let Ok(value) = s.parse() {
                            return Ok(value);
                        }
                        Ok(self.get_reg(reg(s)?).into())
                    };
                    let (x, y) = (value(a)?, value(b)?);
                    let out = match op.as_str() {
                        "+" => x.saturating_add(y),
                        "-" => x.saturating_sub(y),
                        "*" => x.saturating_mul(y),
                        "/" => x.checked_div(y).ok_or("division by zero")?,
                        "m" | "M" => x.checked_rem(y).ok_or("remainder by zero")?,
                        "==" => {
                            if x == y {
                                0
                            } else if x < y {
                                1
                            } else {
                                2
                            }
                        }
                        "=" => {
                            if let Some(n) = a.strip_prefix('#') {
                                self.set_flag(
                                    n.parse::<usize>().map_err(|_| "bad flag")? + 1,
                                    y & 1 != 0,
                                )
                            } else {
                                self.set_reg(reg(a)?, y as u8)
                            }
                            return Ok(true);
                        }
                        _ => return Ok(false),
                    };
                    self.set_reg(self.operator_result, out.min(255) as u8)
                }
                _ => return Ok(false),
            },
            ("exsl.tcm", [0, base]) if *base <= 768 => self.extended_base = usize::from(*base),
            ("exsl.tcm", [3]) => {
                for id in 0..=255 {
                    let valid = saves
                        .read_extended(id)
                        .is_some_and(|r| r.len() == 256 && (r[254] != 0 || r[255] != 0));
                    self.set_flag(self.extended_base + usize::from(id) + 1, valid)
                }
            }
            ("exsl.tcm", [op @ (1 | 2)]) if args.len() == 2 => {
                let id = self.get_reg(reg(&args[0])?);
                let slot = args[1]
                    .to_ascii_uppercase()
                    .strip_prefix("FLAG")
                    .and_then(|s| s.parse::<u8>().ok())
                    .filter(|&i| i <= 9)
                    .ok_or("EXSL requires a FLAG slot")?;
                let result = if *op == 1 {
                    saves.read_extended(id).map(|b| saves.write_flag(slot, &b))
                } else {
                    saves.read_flag(slot).map(|b| saves.write_extended(id, &b))
                }
                .transpose()?;
                self.set_flag(self.extended_base + usize::from(id) + 1, result.is_some())
            }
            ("mousecsr.tcm", [101, l, t, r, b]) if l <= r && t <= b => {
                self.cursor.bounds = Some([*l, *t, *r, *b].map(i32::from));
                self.update_cursor()
            }
            ("mousecsr.tcm", [105]) => {
                let bytes = assets
                    .read_asset(arg()?, None)
                    .ok_or("missing cursor bank")?;
                self.cursor.load(bytes)?;
            }
            ("mousecsr.tcm", [106]) => {
                self.cursor = Cursor::default();
                self.update_cursor()
            }
            ("mousecsr.tcm", [id, bank]) if *id < 100 => {
                if self.cursor.id != (*id, *bank) {
                    self.cursor.id = (*id, *bank);
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                }
            }

            ("acte.tcm", _) => self.acte(arg()?)?,
            ("cappear.tcm", [l, t, r, b]) => {
                let [l, t, r, b] = [*l, *t, *r, *b].map(usize::from);
                if r < l || b < t || r >= 80 || b >= 400 {
                    return Err("invalid CAPPEAR region".into());
                }
                self.page.copy_region(
                    Some(&self.back),
                    [8 * l, t, (r - l + 1) * 8, b - t + 1],
                    [8 * l, t],
                );
                self.frame_dirty = true;
                self.graphics_dirty = true;
            }
            ("datctr.tcm", [0 | 1]) => self.map_backup = None,
            ("datctr.tcm", [2, _, address]) => {
                let path = self
                    .loaded_tcm
                    .get(address)
                    .ok_or("DATCTR map not loaded")?;
                self.map_backup = Some(path.clone());
            }
            ("datctr.tcm", [3, _, address]) => {
                if let Some(path) = &self.map_backup {
                    self.loaded_tcm.insert(*address, path.clone());
                }
            }
            ("getnameh.tcm", [index, address]) if *index < 64 => {
                if !self
                    .loaded_tcm
                    .get(address)
                    .is_some_and(|p| p.ends_with("exreg.tcm"))
                {
                    return Err("GETNAMEH requires EXREG".into());
                }
                let raw = saves
                    .read_name_def()
                    .or_else(|| assets.read_asset("NAME.DEF", None))
                    .ok_or("missing NAME.DEF")?;
                let name = raw
                    .split(|&b| b == 255 || b == 0)
                    .next()
                    .unwrap_or_default();
                self.ext.put(*index as usize, name)?;
            }
            ("clib.tcm", [mode, start, end, rest @ ..]) if start <= end && *end < 1024 => {
                let count = (*start..=*end)
                    .filter(|&n| Self::flag(&self.flags, n as usize + 1))
                    .count();
                if *mode == 0 {
                    let out = *rest.first().ok_or("missing CLIB output")?;
                    self.set_flag(out as usize + 1, count != 0);
                } else {
                    let n = if *mode == 1 {
                        usize::from(end - start) + 1 - count
                    } else {
                        count
                    };
                    self.set_reg(reg(arg()?)?, n as u8);
                }
            }
            ("omake.tcm", [start, end, rest @ ..]) if start <= end && *end < 10 => {
                let (lo, hi) = match rest {
                    [] => (0, 127),
                    [l, r] if l <= r && *r < 1024 => (*l as usize / 8, *r as usize / 8),
                    _ => return Err("invalid OMAKE flag range".into()),
                };
                for slot in *start..=*end {
                    if let Some(record) = saves.read_flag(slot as u8).filter(|b| b.len() == 256) {
                        for (to, &bits) in self.flags[lo..=hi].iter_mut().zip(&record[lo..=hi]) {
                            *to |= bits;
                        }
                    }
                }
            }
            ("loadhelp.tcm", [0]) => {
                self.help = assets
                    .read_asset(arg()?, None)
                    .ok_or("missing help table")?
            }
            ("loadhelp.tcm", [1]) => self.help_text(self.get_reg(reg(arg()?)?))?,
            ("loadhelp.tcm", [2]) => {
                let path = arg()?;
                let n = reg(args.get(1).ok_or("missing help register")?)?;
                let slot = path
                    .as_bytes()
                    .last()
                    .and_then(|c| c.checked_sub(b'0'))
                    .filter(|&v| v < 10)
                    .ok_or("invalid help slot")?;
                if let Some(data) = saves.read_flag(slot).filter(|b| b.len() == 256) {
                    self.help_text(data[128 + n])?
                }
            }
            ("loadhelp.tcm", [3]) => self.help.clear(),
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn help_text(&mut self, id: u8) -> Result<(), String> {
        let pos = id as usize * 2;
        let word = self
            .help
            .get(pos..pos + 2)
            .ok_or("help index outside table")?;
        let start = usize::from(u16::from_le_bytes([word[0], word[1]]));
        let bytes = self.help.get(start..).ok_or("invalid help offset")?;
        let end = bytes
            .iter()
            .position(|&c| c == 0)
            .ok_or("unterminated help entry")?;
        let text = encoding_rs::SHIFT_JIS.decode(&bytes[..end]).0.into_owned();
        self.emit_str(&text);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    bounds: Option<[i32; 4]>,
    id: (u16, u16),
    bank: Vec<u8>,
    position: Option<(i32, i32)>,
}
impl Cursor {
    fn load(&mut self, data: Vec<u8>) -> Result<(), String> {
        let header = data.get(..2).ok_or("short CSR header")?;
        let count = u16::from_le_bytes([header[0], header[1]]) as usize;
        if data.len() < 2 + count * 2 {
            return Err("short CSR directory".into());
        }
        self.bank = data;
        Ok(())
    }
    pub(super) fn paint(&self, out: &mut [u8], page: &crysirror_pc98::Page, input: super::VmInput) {
        if self.id.1 != 1 || self.id.0 == 0 || self.bank.len() < 2 {
            return;
        }
        let id = usize::from(self.id.0);
        if id > usize::from(u16::from_le_bytes([self.bank[0], self.bank[1]])) {
            return;
        }
        let ptr = id * 2;
        let at = u16::from_le_bytes([self.bank[ptr], self.bank[ptr + 1]]) as usize;
        let Some(header) = self.bank.get(at..at + 10) else {
            return;
        };
        if &header[2..4] != b"MC" {
            return;
        }
        let stride = usize::from(header[8]);
        let rows = usize::from(header[9]);
        let plane = stride * rows;
        let Some(pixels) = self.bank.get(at + 10..at + 10 + 4 * plane) else {
            return;
        };
        for y in 0..rows {
            for x in 0..stride * 8 {
                let dx = i64::from(input.pointer_x) + x as i64 - i64::from(header[0]);
                let dy = i64::from(input.pointer_y) + y as i64 - i64::from(header[1]);
                if !(0..640).contains(&dx) || !(0..400).contains(&dy) {
                    continue;
                }
                let offset = y * stride + x / 8;
                let mut color = 0;
                for n in 0..4 {
                    color |= usize::from((pixels[n * plane + offset] >> (7 - x % 8)) & 1) << n;
                }
                if color != 0 {
                    let i = (dy * 640 + dx) as usize * 4;
                    out[i..i + 3].copy_from_slice(&page.palette[color])
                }
            }
        }
    }
}

pub(super) struct Blink {
    pub(super) next: u64,
    period: u64,
    deadline: Option<u64>,
    result: Option<usize>,
    glyph: super::TextDraw,
    visible: bool,
}
impl Vm {
    pub(super) fn update_cursor(&mut self) {
        if let Some([l, t, r, b]) = self.cursor.bounds {
            self.input.pointer_x = self.input.pointer_x.clamp(l, r);
            self.input.pointer_y = self.input.pointer_y.clamp(t, b);
        }
        if self.cursor.id.1 == 1
            && self
                .cursor
                .position
                .replace((self.input.pointer_x, self.input.pointer_y))
                != self.cursor.position
        {
            self.graphics_dirty = true;
            self.frame_dirty = true;
        }
    }
    pub(super) fn begin_blink(&mut self, nums: &[u16], args: &[String]) -> Result<(), String> {
        let [ticks, interval, rest @ ..] = nums else {
            return Err("short BLNKCSR2".into());
        };
        let period = u64::from(*interval).max(1) * 16;
        let glyph = super::TextDraw {
            x: rest
                .first()
                .copied()
                .filter(|&v| v < 80)
                .unwrap_or(self.cursor_col)
                * 8,
            y: rest
                .get(1)
                .copied()
                .filter(|&v| v < 400)
                .unwrap_or(self.cursor_y),
            text: args.first().ok_or("missing wait cursor")?.clone(),
            color: self.text_color,
            emphasized: false,
        };
        self.flush_text();
        self.text_draws.push(glyph.clone());
        self.frame_dirty = true;
        let deadline = (*ticks != 0).then_some(self.now_ms + u64::from(*ticks) * 16);
        let next = deadline.unwrap_or(u64::MAX).min(self.now_ms + period);
        self.blink = Some(Blink {
            next,
            period,
            deadline,
            result: rest
                .get(3)
                .filter(|&&v| v < 1024)
                .map(|&v| usize::from(v) + 1),
            glyph,
            visible: true,
        });
        Ok(())
    }
    pub(super) fn advance_blink(&mut self) -> bool {
        let Some(mut b) = self.blink.take() else {
            return true;
        };
        let pressed = self.input.confirm || self.input.click_left;
        let done = pressed
            || self.input.cancel
            || self.input.click_right
            || b.deadline.is_some_and(|t| self.now_ms >= t);
        if done || self.now_ms >= b.next {
            if b.visible && self.text_draws.last() == Some(&b.glyph) {
                self.text_draws.pop();
            }
            b.visible = !b.visible;
            if !done && b.visible {
                self.text_draws.push(b.glyph.clone())
            }
            self.frame_dirty = true;
            b.next = b.deadline.unwrap_or(u64::MAX).min(self.now_ms + b.period);
        }
        if done {
            if let Some(n) = b.result {
                self.set_flag(n, pressed)
            }
            self.input.click_left = false;
            self.input.confirm = false;
        } else {
            self.blink = Some(b)
        }
        done
    }
    pub(super) fn start_palette(&mut self, bytes: &[u8]) -> Result<(), String> {
        // COCKTAIL contains two 16-colour ramps followed by single-entry
        // updates to palette index fourteen. The display advances at VSync.
        let word = |p: usize| {
            bytes
                .get(p..p + 2)
                .map(|v| u16::from_le_bytes([v[0], v[1]]))
                .ok_or("short palette table")
        };
        let rgb = |w: u16| {
            [
                ((w >> 4) & 15) as u8 * 17,
                ((w >> 8) & 15) as u8 * 17,
                (w & 15) as u8 * 17,
            ]
        };
        let mut frames = vec![];
        let mut pal = self.page.palette;
        for (offset, count, hold) in [(0xa8, 12, 10), (0x22a, 20, 20), (0x4ac, 8, 0)] {
            if word(offset)? != count {
                return Err("unsupported COCKTAIL palette layout".into());
            }
            let mut pos = offset + 2;
            for _ in 0..count {
                if hold != 0 {
                    for v in &mut pal {
                        *v = rgb(word(pos)?);
                        pos += 2;
                    }
                } else {
                    pal[14] = rgb(word(pos)?);
                    pos += 2;
                }
                frames.extend(std::iter::repeat_n(pal, if hold == 0 { 3 } else { 2 }));
            }
            frames.extend(std::iter::repeat_n(pal, hold));
        }
        self.effect = Some(super::ActiveEffect::Palette {
            frames,
            start: self.now_ms,
        });
        Ok(())
    }
}
