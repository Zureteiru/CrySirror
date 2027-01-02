// SPDX-License-Identifier: MPL-2.0
//! Register scenario commands, not native callbacks. Edges and timer deadlines
//! are sampled once per owner tick. Queued actions share the scenario budget.
use super::*;
use std::collections::{BTreeSet, VecDeque};

pub(super) fn key_mask(name: &str) -> Result<u64> {
    Ok(match name {
        "ctrl.l" | "ctrl.r" => buttons::CTRL,
        "wheel.down" => buttons::WHEEL_DOWN,
        "wheel.up" => buttons::WHEEL_UP,
        "l.click" => buttons::MOUSE_LEFT,
        "r.click" => buttons::MOUSE_RIGHT,
        "m.click" | "wheel.click" => buttons::MOUSE_MIDDLE,
        "shift.l" | "shift.r" => buttons::SHIFT,
        "alt.l" | "alt.r" => buttons::ALT,
        _ => {
            buttons::NAMES
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .with_context(|| format!("unrepresented Light.vn key {name}"))?
                .1
        }
    })
}
pub(super) fn action(args: &[&str]) -> Result<String> {
    let s = match args {
        [one] => one.to_string(),
        _ => args
            .iter()
            .map(|word| {
                if word.is_empty() || word.chars().any(char::is_whitespace) && !word.contains('"') {
                    format!("\"{word}\"")
                } else {
                    word.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    ensure!(
        !s.is_empty() && s.len() <= 4096,
        "invalid scheduled command"
    );
    Ok(s)
}
#[derive(Clone, Serialize, Deserialize)]
struct Timer {
    due: u64,
    period: Option<u64>,
    command: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Events {
    #[serde(default)]
    hooks: BTreeMap<String, String>,
    #[serde(default)]
    pub dialog_script: Option<String>,
    keys: [BTreeMap<u64, String>; 3],
    disabled: bool,
    pub locked: bool,
    pub blocked: bool,
    timers: BTreeMap<String, Timer>,
    pub queue: VecDeque<String>,
    prevented: BTreeSet<String>,
}

impl Events {
    pub(super) fn omit_from_slot(&mut self, re: &objects::NamePattern) {
        self.timers.retain(|name, _| !re.is_match(name));
    }
    pub fn trigger(&mut self, event: &str, phase: &str) {
        if let Some(cmd) = self.hooks.get(&format!("{event}:{phase}")) {
            self.queue.push_front(cmd.clone());
        }
    }
    pub fn clear_scene(&mut self) {
        *self = Self {
            hooks: std::mem::take(&mut self.hooks),
            dialog_script: self.dialog_script.take(),
            ..Default::default()
        };
    }
    pub fn valid(&self) -> bool {
        self.hooks.len() <= 256
            && self.hooks.values().all(|v| v.len() <= 4096)
            && self.queue.len() <= 512
            && self.queue.iter().all(|s| s.len() <= 4096)
            && self.timers.len() <= 128
            && self
                .timers
                .iter()
                .all(|(k, t)| k.len() <= 256 && t.period != Some(0) && t.command.len() <= 4096)
            && self.keys.iter().all(|map| {
                map.len() <= 64
                    && map
                        .iter()
                        .all(|(k, v)| k.is_power_of_two() && v.len() <= 4096)
            })
            && self.prevented.len() <= 128
            && self
                .prevented
                .iter()
                .all(|s| s.len() <= 1024 && !s.is_empty())
    }
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.timers.keys()
    }
    pub fn exists(&self, name: &str) -> bool {
        self.timers.contains_key(name)
    }
    pub fn allows(&self, name: &str) -> bool {
        !self.prevented.iter().any(|k| name.starts_with(k))
    }
    pub fn wake(&self, delay: VmYield) -> VmYield {
        if !self.queue.is_empty() {
            return VmYield::BudgetExhausted;
        }
        if let Some(next) = self.timers.values().map(|t| t.due).min() {
            match delay {
                VmYield::WaitForInput => return VmYield::WaitUntil(next),
                VmYield::WaitUntil(t) => return VmYield::WaitUntil(next.min(t)),
                _ => {}
            }
        }
        delay
    }
    pub fn sample(&mut self, now: u64, down: u64, pressed: u64, released: u64) -> Result<()> {
        if !self.locked && !self.disabled {
            for (map, mask) in self.keys.iter().zip([pressed, released, down]) {
                self.queue.extend(
                    map.iter()
                        .filter(|(key, _)| mask & **key != 0)
                        .map(|(_, s)| s.clone()),
                );
            }
        }
        self.timers.retain(|_, t| {
            if t.due > now {
                return true;
            }
            self.queue.push_back(t.command.clone());
            if let Some(period) = t.period {
                // Coalesce missed ticks while preserving the phase.
                t.due = now.saturating_add(period - (now - t.due) % period);
                true
            } else {
                false
            }
        });
        ensure!(self.queue.len() <= 512, "event queue limit");
        Ok(())
    }
    pub fn control(&mut self, op: &str, args: &[&str], now: u64) -> Result<()> {
        match (op, args) {
            ("event", [name, phase, cmd @ ..]) => {
                let phase = match *phase {
                    "前" | "before" => "before",
                    "後" | "after" => "after",
                    _ => bail!("invalid event phase"),
                };
                let key = format!("{name}:{phase}");
                if cmd.is_empty() {
                    self.hooks.remove(&key);
                } else {
                    ensure!(
                        name.len() <= 256
                            && (self.hooks.len() < 256 || self.hooks.contains_key(&key)),
                        "event hook limit"
                    );
                    self.hooks.insert(key, action(cmd)?);
                }
            }
            ("keyDown" | "keyUp" | "keyPress", [name, cmd @ ..]) => {
                let key = key_mask(name)?;
                let map = &mut self.keys[match op {
                    "keyDown" => 0,
                    "keyUp" => 1,
                    _ => 2,
                }];
                if cmd.is_empty() {
                    map.remove(&key);
                } else {
                    map.insert(key, action(cmd)?);
                }
            }
            ("keyTriggerReset", []) => self.keys = Default::default(),
            ("keyTriggersActive", [active]) => self.disabled = !active.parse::<bool>()?,
            ("inputLock", [locked]) => self.locked = locked.parse()?,
            ("scriptPrevent" | "scriptAllow", [name]) => {
                let prefix = name
                    .strip_prefix('/')
                    .context("expected absolute script prefix")?;
                ensure!(
                    !prefix.is_empty() && prefix.len() <= 1024,
                    "invalid script prefix"
                );
                if op == "scriptPrevent" {
                    self.prevented.insert(prefix.to_owned());
                    ensure!(self.prevented.len() <= 128, "script prefix limit");
                } else {
                    ensure!(self.prevented.remove(prefix), "unknown prevented prefix");
                }
            }
            ("scriptAllowAll", []) => self.prevented.clear(),
            ("timerEnd", [name]) => {
                self.timers.remove(*name);
            }
            ("timer", [name, ms, cmd @ ..]) => {
                let ms = ms.parse::<u64>()?;
                let (period, cmd) = match cmd {
                    ["反復" | "repeat", body @ ..] => (Some(ms), body),
                    _ => (None, cmd),
                };
                ensure!(
                    !name.is_empty() && name.len() <= 256 && period != Some(0),
                    "invalid timer"
                );
                self.timers.insert(
                    name.to_string(),
                    Timer {
                        due: now.saturating_add(ms),
                        period,
                        // A timer can also run out without a command.
                        command: if cmd.is_empty() {
                            String::new()
                        } else {
                            action(cmd)?
                        },
                    },
                );
                ensure!(self.timers.len() <= 128, "timer limit");
            }
            _ => bail!("invalid {op} operands"),
        }
        Ok(())
    }
}

#[test]
fn event_order_and_deadline_coalescing() -> Result<()> {
    let mut e = Events::default();
    e.control("keyDown", &["a", "jump", "label"], 0)?;
    e.control("keyUp", &["a", "var", "x", "=", "3"], 0)?;
    e.control("timer", &["slow", "15", "repeat", "wait 2"], 0)?;
    e.control("timer", &["once", "10", "endGame"], 0)?;
    assert_eq!(e.wake(VmYield::WaitForInput), VmYield::WaitUntil(10));
    e.sample(12, buttons::KEY_A, buttons::KEY_A, 0)?;
    assert_eq!(
        e.queue.drain(..).collect::<Vec<_>>(),
        ["jump label", "endGame"]
    );
    let mut e: Events = serde_json::from_slice(&serde_json::to_vec(&e)?)?;
    e.sample(61, 0, 0, buttons::KEY_A)?;
    assert_eq!(
        e.queue.drain(..).collect::<Vec<_>>(),
        ["var x = 3", "wait 2"]
    );
    assert_eq!(e.wake(VmYield::WaitUntil(100)), VmYield::WaitUntil(75));
    e.control("inputLock", &["true"], 65)?;
    e.sample(69, buttons::KEY_A, buttons::KEY_A, 0)?;
    assert!(e.queue.is_empty() && e.valid());
    e.control("scriptPrevent", &["/Scripts/test"], 69)?;
    assert!(!e.allows("Scripts/test.txt"));
    e.control("scriptAllow", &["/Scripts/test"], 69)?;
    assert!(e.allows("Scripts/test.txt"));
    Ok(())
}
