// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_scene::layer::GlyphReveal;
use script::Message;

#[derive(Serialize, Deserialize)]
pub(super) struct Reveal {
    start: u64,
    interval: u64,
    shown: usize,
    total: usize,
}
impl State {
    pub fn show(&mut self, msg: &Message, now: u64, ops: &mut Vec<Value>) {
        self.page = Some(msg.clone());
        let total = msg.text.chars().count();
        let interval = if self.flag("skip") {
            0
        } else {
            self.settings
                .get("messspeed")
                .copied()
                .unwrap_or(0)
                .clamp(0, 60000) as u64
        };
        let hold = self
            .settings
            .get("autowait")
            .map_or(800 + 40 * total as u64, |v| *v as u64);
        self.auto_at = now
            .saturating_add(hold)
            .saturating_add(interval.saturating_mul(total as u64));
        if self.settings.get("messlog") != Some(&0) {
            while self.log.len() >= 256 {
                self.log.pop_front();
            }
            self.log.push_back(msg.text.clone());
        }
        self.reveal = (interval != 0 && total > 1).then_some(Reveal {
            start: now,
            interval,
            shown: 1,
            total,
        });
        self.redraw_page(ops)
    }
    pub fn redraw_page(&mut self, ops: &mut Vec<Value>) {
        if self.settings.get("windowvisible") == Some(&0) {
            self.layout.clear(ops);
            return;
        }
        if let Some(msg) = &self.page {
            if let Some(r) = &self.reveal {
                let mut part = msg.clone();
                if let Some((end, _)) = part.text.char_indices().nth(r.shown) {
                    part.text.truncate(end)
                }
                self.layout.message(&part, ops)
            } else {
                self.layout.message(msg, ops)
            }
        }
    }
    pub fn revealing(&mut self, now: u64, advance: bool, ops: &mut Vec<Value>) -> bool {
        let Some(r) = &mut self.reveal else {
            return false;
        };
        let clock = GlyphReveal {
            unit: Default::default(),
            interval_ms: r.interval,
            rate_per_second: None,
            initial_visible: 1,
            prefix_steps: None,
            elapsed_ms: now.saturating_sub(r.start),
            forced_complete: advance,
            paused: false,
        };
        let status = clock.status(r.total);
        let changed = status.visible != r.shown;
        let completed_without_input = advance
            && GlyphReveal {
                forced_complete: false,
                ..clock
            }
            .status(r.total)
            .complete;
        r.shown = status.visible;
        if status.complete {
            self.reveal = None;
        }
        if changed {
            self.redraw_page(ops)
        }
        // An advance that finishes the reveal must not also dismiss this page.
        !status.complete || advance && !completed_without_input
    }
    pub fn message_command(
        &mut self,
        cmd: &str,
        a: &[String],
        ops: &mut Vec<Value>,
    ) -> Result<bool> {
        let arg = |i: usize| {
            a.get(i)
                .map(String::as_str)
                .with_context(|| format!("{cmd} operand {}", i + 1))
        };
        match cmd {
            "setmessspeed" | "setautowait" | "setwindowvisible" | "setmesslog" | "setlog" => {
                let n = self.flow.eval(arg(0)?)?;
                ensure!((0..=60000).contains(&n), "message setting range");
                self.settings.insert(
                    if cmd == "setlog" {
                        "messlog"
                    } else {
                        &cmd[3..]
                    }
                    .into(),
                    n,
                );
                if cmd == "setwindowvisible" {
                    self.redraw_page(ops)
                }
            }
            "getmessspeed" | "getautowait" | "getwindowvisible" => {
                let default = match cmd {
                    "getwindowvisible" => 1,
                    "getautowait" => 800,
                    _ => 0,
                };
                let n = self.settings.get(&cmd[3..]).copied().unwrap_or(default);
                self.flow.assign(arg(0)?, n.to_string())?
            }
            "setfontcolor" => {
                let rgb = if a.len() == 1 {
                    let value = self.flow.eval(arg(0)?)? as u32;
                    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
                } else {
                    let c = |i| -> Result<u8> { Ok(self.flow.eval(arg(i)?)?.try_into()?) };
                    [c(0)?, c(1)?, c(2)?]
                };
                self.layout.color = Some([rgb[0], rgb[1], rgb[2], 255]);
            }
            "setmessline" => {
                let lines = self.flow.eval(arg(0)?)?;
                ensure!((1..=100).contains(&lines), "message line count");
                self.layout.lines = Some(lines)
            }
            "setmessindent" => self.layout.indent = self.flow.eval(arg(0)?)?.clamp(0, 8192),
            "setmesssxy" => {
                self.layout.inset = Some([
                    self.flow.eval(arg(0)?)?.clamp(0, 8192),
                    self.flow.eval(arg(1)?)?.clamp(0, 8192),
                ])
            }
            "getmessstr" | "getmesslast" | "gettag" => {
                let reply = match cmd {
                    "gettag" => {
                        let index = usize::try_from(self.flow.eval(arg(0)?)?)?;
                        self.page.as_ref().and_then(|p| p.tags.get(index)).cloned()
                    }
                    "getmesslast" => self.log.back().cloned(),
                    _ => self.page.as_ref().map(|m| m.text.clone()),
                };
                self.flow.assign(
                    arg(usize::from(cmd == "gettag"))?,
                    reply.unwrap_or_default(),
                )?
            }
            "setmessstr" => {
                let msg = Message::parse(self.flow.value(arg(0)?)?)?;
                self.page = Some(msg);
                self.reveal = None;
                self.redraw_page(ops)
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
