// SPDX-License-Identifier: MPL-2.0
//! Staff-roll controllers: 004360cc, 00444ab8, 0045aeb0 (Marble64),
//! 00438768, 00447d54, 0042f278 (Marble65). Native WAIT uses tenths
//! of a second. ENDROLL has its own two-pixel timer and image cue list.
use super::*;
use std::collections::VecDeque;

pub(super) enum Kind {
    End,
    Roll,
    Scrolling,
    Fixed,
}
enum Event {
    Picture(String),
    Music(i32),
    Text(Vec<String>),
    Clear,
    Window([i32; 4]),
    Align(u8, bool),
    Scroll(u32),
    Fade(u64),
}
#[derive(Default)]
pub(super) struct Roll {
    start: u64,
    duration: u64,
    cues: VecDeque<(u64, Event)>,
    rect: [i32; 4],
    align: (u8, bool),
    line: i32,
    scroll: Option<(u64, u32)>,
    text: Vec<String>,
    picture: Option<String>,
    side: bool,
    offset: i32,
    pub(super) fade_ms: Option<u64>,
}
fn picture(name: &str) -> Result<Event> {
    Ok(Event::Picture(format!("gra/{}", component(name)?)))
}
impl Roll {
    pub(super) fn parse(kind: Kind, script: Script, start: u64) -> Result<Self> {
        let mut out = Self {
            start,
            rect: [200, 200, 400, 400],
            line: 32,
            ..Self::default()
        };
        match kind {
            Kind::End => {
                let mut lines = script.lines.into_iter();
                let ms = lines.next().context("empty ENDROLL")?.parse::<u32>()?;
                ensure!(ms > 0, "ENDROLL delay must be positive");
                let mut points = Vec::new();
                loop {
                    let line = lines.next().context("missing ENDROLL image terminator")?;
                    if line.starts_with('*') {
                        break;
                    }
                    let (name, at) = line.split_once(',').context("invalid ENDROLL image cue")?;
                    let at = at.parse::<u32>()?;
                    ensure!(points.len() < 100 && at <= 65536, "ENDROLL cue limit");
                    points.push((name.to_owned(), at));
                }
                loop {
                    let line = lines.next().context("missing ENDROLL text terminator")?;
                    if line.starts_with('*') {
                        break;
                    }
                    out.text.push(line);
                }
                for (i, (name, at)) in points.into_iter().enumerate() {
                    out.cues.push_back((
                        if i == 0 {
                            0
                        } else {
                            u64::from(ms) * u64::from(at) * 16
                        },
                        picture(&name)?,
                    ));
                }
                out.rect = [544, 0, 256, 600];
                out.align = (1, false);
                out.side = true;
                out.scroll = Some((0, ms));
                out.duration = (600 + out.text.len() as u64 * 32) / 2 * u64::from(ms);
            }
            Kind::Fixed => {
                let mut lines = script.lines.into_iter();
                loop {
                    let line = lines.next().context("missing SROLL terminator")?;
                    if line.starts_with('}') {
                        break;
                    }
                    if !line.starts_with('{') {
                        out.text.push(line);
                    }
                }
                out.rect = [190, 0, 420, 600];
                out.line = 24;
                out.align = (1, false);
                out.scroll = Some((0, 30));
                out.duration = (600 + out.text.len() as u64 * 24) * 15;
            }
            Kind::Roll | Kind::Scrolling => {
                let scrolling = matches!(kind, Kind::Scrolling);
                if scrolling {
                    out.rect = [150, 0, 500, 600];
                    out.line = 36;
                }
                let mut text = Vec::new();
                let mut base = 0u64;
                let mut at = 0;
                let mut wait = 0u64;
                let mut align = (0, false);
                let mut reset = true;
                let mut text_bytes = 0usize;
                for row in script.lines {
                    if scrolling && row.starts_with('{') {
                        text.clear();
                        continue;
                    }
                    if scrolling && row.starts_with('}') {
                        out.cues
                            .push_back((at, Event::Text(std::mem::take(&mut text))));
                        continue;
                    }
                    let Some(op) = row.strip_prefix(['@', '*']) else {
                        if reset {
                            text.clear();
                            reset = false;
                        }
                        text.push(row);
                        continue;
                    };
                    let (op, arg) = op
                        .split_once([' ', '\t'])
                        .map_or((op, ""), |(op, v)| (op, v.trim()));
                    let mut fade = 0;
                    let event = match op.to_ascii_uppercase().as_str() {
                        "WAIT" => {
                            let ticks = u64::from(arg.parse::<u32>()?) * 100;
                            if scrolling {
                                wait = wait.saturating_add(ticks)
                            } else {
                                wait = ticks
                            }
                            at = at.max(base.saturating_add(wait));
                            continue;
                        }
                        "GRA" => {
                            // 00445754 / 004489f0 increment alpha by 16 or
                            // 8 per 30 ms interval. The default GRA mode is 1.
                            let (name, fx) = arg
                                .split_once(',')
                                .unwrap_or((arg, if scrolling { "0" } else { "1" }));
                            fade = match fx.trim() {
                                "0" => 0,
                                "1" if !scrolling => 480,
                                "2" if !scrolling => 960,
                                _ => bail!("invalid Marble roll transition {fx}"),
                            };
                            picture(name.trim())?
                        }
                        "MUSIC" if !scrolling => Event::Music(arg.parse()?),
                        "WIN" if !scrolling => {
                            let coords = arg
                                .split(',')
                                .map(|x| x.trim().parse::<i16>().map(i32::from))
                                .collect::<std::result::Result<Vec<_>, _>>()?;
                            let &[x, y, r, b] = coords.as_slice() else {
                                bail!("roll WIN expects four corners")
                            };
                            ensure!(
                                x < r && y < b && r - x <= 4096 && b - y <= 4096,
                                "invalid roll WIN bounds"
                            );
                            Event::Window([x, y, r - x, b - y])
                        }
                        "RESET" | "HOOK" if !scrolling => {
                            base = at;
                            continue;
                        }
                        "CENTER" if !scrolling => {
                            for ch in arg.to_ascii_uppercase().chars() {
                                match ch {
                                    'X' => align.0 = 1,
                                    'Y' => align.1 = true,
                                    'R' => align.0 = 2,
                                    _ => bail!("invalid roll alignment"),
                                }
                            }
                            Event::Align(align.0, align.1)
                        }
                        "PUT" if !scrolling => {
                            ensure!(matches!(arg, "" | "0" | "1"), "unsupported roll PUT effect");
                            if arg == "1" {
                                fade = 960;
                            }
                            text_bytes += text.iter().map(|s| s.len() + 24).sum::<usize>();
                            ensure!(text_bytes <= 8 << 20, "Marble roll text budget");
                            reset = true;
                            Event::Text(text.clone())
                        }
                        "ERA" if !scrolling => {
                            ensure!(matches!(arg, "" | "0" | "1"), "unsupported roll ERA effect");
                            if arg == "1" {
                                fade = 960;
                            }
                            Event::Clear
                        }
                        "MOJ" if scrolling => Event::Scroll(arg.parse()?),
                        "END" if scrolling => break,
                        _ => bail!("unsupported Marble roll command {op}"),
                    };
                    out.cues.push_back((at, event));
                    if fade != 0 {
                        out.cues.push_back((at, Event::Fade(fade)));
                        at = at.saturating_add(fade);
                    }
                }
                out.duration = at.saturating_add(1);
            }
        }
        Ok(out)
    }
    pub(super) fn draw(&self, put: &mut impl FnMut(u32, [i32; 4], Option<serde_json::Value>)) {
        if let Some(asset) = &self.picture {
            put(
                501,
                [0, 0, if self.side { 544 } else { 800 }, 600],
                Some(json!({"kind":"image","asset":asset})),
            );
        }
        let [x, y, w, h] = self.rect;
        let origin = if self.scroll.is_some() {
            600 - self.offset
        } else if self.align.1 {
            (h - self.text.len() as i32 * self.line) / 2
        } else {
            0
        };
        let first = (-origin).max(0) / self.line;
        for (i, text) in self.text.iter().enumerate().skip(first as usize).take(32) {
            let pos = origin + i as i32 * self.line;
            if pos >= h {
                break;
            }
            if text.is_empty() {
                continue;
            }
            let size = self.line - 4;
            let width = encoding_rs::SHIFT_JIS.encode(text).0.len() as i32 * size / 2;
            let dx = match self.align.0 {
                1 => (w - width) / 2,
                2 => w - width,
                _ => 0,
            }
            .max(0);
            let alpha = if self.side {
                (pos.min(h - pos) * 2).clamp(0, 255)
            } else {
                255
            };
            put(
                502 + (i - first as usize) as u32,
                [x + dx, y + pos, w - dx, self.line],
                Some(
                    json!({"kind":"text","font":"default","color":[255,255,255,alpha],"size":size,"text":text}),
                ),
            );
        }
    }
}
impl Player {
    pub(super) fn roll_tick(&mut self, h: &mut dyn HostServices, edges: u64) -> Result<VmYield> {
        let now = h.now_ms();
        let mut roll = self.roll.take().unwrap();
        let elapsed = now.saturating_sub(roll.start);
        self.dirty = true;
        if edges & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0 {
            return Ok(VmYield::BudgetExhausted);
        }
        for _ in 0..64 {
            if !roll.cues.front().is_some_and(|(at, _)| *at <= elapsed) {
                break;
            }
            let (at, cue) = roll.cues.pop_front().unwrap();
            match cue {
                Event::Picture(path) => roll.picture = Some(path),
                Event::Music(n) => {
                    if n > 0 {
                        self.play(h, 0, &format!("M{n:02}"), true)?;
                    } else {
                        self.audio.stop(h, 0, n.unsigned_abs() as f32)?;
                    }
                    self.state.music = n.max(0);
                    if self.sound.is_some() {
                        break;
                    }
                }
                Event::Text(lines) => roll.text = lines,
                Event::Window(rect) => roll.rect = rect,
                Event::Align(x, y) => roll.align = (x, y),
                Event::Clear => roll.text.clear(),
                Event::Fade(ms) => {
                    let remaining = at.saturating_add(ms).saturating_sub(elapsed);
                    roll.fade_ms = (remaining != 0).then_some(remaining);
                }
                Event::Scroll(ms) => roll.scroll = (ms != 0).then_some((at, ms)),
            }
        }
        if elapsed >= roll.duration && roll.cues.is_empty() {
            return Ok(VmYield::BudgetExhausted);
        }
        let mut next = roll.cues.front().map_or(roll.duration, |(at, _)| *at);
        if let Some((from, ms)) = roll.scroll {
            let step = elapsed.saturating_sub(from) / u64::from(ms);
            roll.offset = step.min(2_000_000) as i32 * 2;
            next = next.min(from.saturating_add((step + 1).saturating_mul(ms.into())));
        }
        let deadline = roll.start.saturating_add(next);
        self.roll = Some(roll);
        Ok(if deadline <= now {
            VmYield::BudgetExhausted
        } else {
            VmYield::WaitUntil(deadline)
        })
    }
}
