// SPDX-License-Identifier: MPL-2.0
use crate::script::Script;
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
struct Loop {
    key: String,
    start: usize,
    end: usize,
    last: i32,
    step: i32,
}
#[derive(Serialize, Deserialize)]
struct Frame {
    resume: bool,
    loops: usize,
    pc: usize,
    params: Vec<String>,
    next: usize,
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Flow {
    pub pc: usize,
    calls: Vec<Frame>,
    subs: BTreeMap<String, usize>,
    vars: BTreeMap<String, String>,
    #[serde(skip)]
    bytes: usize,
    seed: u32,
    pre: Option<usize>,
    post: Option<usize>,
    resume: bool,
    loops: Vec<Loop>,
    branch: Option<usize>,
}
impl Flow {
    pub fn validate(&mut self, s: &Script) -> Result<()> {
        let limit = s.lines.len();
        ensure!(
            self.pc <= limit
                && self.calls.len() <= 128
                && self.loops.len() <= 128
                && self.vars.len() <= 65536,
            "invalid saved flow"
        );
        self.bytes = self.vars.values().map(String::len).sum();
        ensure!(
            self.bytes <= 8 << 20 && self.vars.keys().all(|k| !k.is_empty() && k.len() <= 256),
            "invalid saved variables"
        );
        for f in &self.calls {
            ensure!(
                f.pc <= limit && f.next <= f.params.len() && f.loops <= self.loops.len(),
                "invalid saved call"
            );
        }
        for l in &self.loops {
            ensure!(
                l.start > 0
                    && l.end < limit
                    && s.blocks.get(&(l.start - 1)) == Some(&l.end)
                    && l.step != 0,
                "invalid saved loop"
            );
        }
        ensure!(
            self.subs.values().all(|v| *v <= limit)
                && [self.pre, self.post, self.branch]
                    .into_iter()
                    .flatten()
                    .all(|v| v <= limit),
            "invalid saved target"
        );
        Ok(())
    }
    pub fn change_script(&mut self, pc: usize) {
        let old = std::mem::take(self);
        *self = Self {
            vars: old.vars,
            bytes: old.bytes,
            seed: old.seed,
            pc,
            ..Default::default()
        };
    }
    fn condition(&self, args: &[String]) -> Result<bool> {
        if let [a, op, b] = args
            && matches!(op.as_str(), "=" | "==" | "!=" | "<>")
        {
            let (a, b) = (self.value(a)?, self.value(b)?);
            let eq = match (a.parse::<i32>(), b.parse::<i32>()) {
                (Ok(x), Ok(y)) => x == y,
                _ => a == b,
            };
            return Ok(eq == matches!(op.as_str(), "=" | "=="));
        }
        Ok(self.eval(&args.join(" "))? != 0)
    }
    pub fn before_message(&mut self) -> Result<bool> {
        if self.resume {
            self.resume = false;
            return Ok(false);
        }
        if let Some(pre) = self.pre {
            self.pc -= 1;
            self.call(pre, &[])?;
            self.calls.last_mut().unwrap().resume = true;
            return Ok(true);
        }
        Ok(false)
    }
    pub fn after_message(&mut self) -> Result<()> {
        if let Some(post) = self.post {
            self.call(post, &[])?
        }
        Ok(())
    }
    pub fn jump(&mut self, pc: usize) {
        let base = self.calls.last().map_or(0, |f| f.loops);
        while self.loops.len() > base
            && self
                .loops
                .last()
                .is_some_and(|l| pc < l.start || pc > l.end)
        {
            self.loops.pop();
        }
        self.branch = None;
        self.pc = pc;
    }

    pub fn contains(&self, key: &str) -> bool {
        self.vars.contains_key(key)
    }
    pub fn erase(&mut self, key: &str) {
        if let Some(old) = self.vars.remove(key) {
            self.bytes -= old.len()
        }
    }
    pub fn depth(&self) -> usize {
        self.calls.len()
    }
    pub fn value<'a>(&'a self, s: &'a str) -> Result<&'a str> {
        if s.starts_with(['%', '$']) {
            Ok(self
                .vars
                .get(s)
                .with_context(|| format!("undefined variable {s}"))?)
        } else {
            Ok(s)
        }
    }
    pub fn assign(&mut self, key: &str, value: String) -> Result<()> {
        ensure!(!key.is_empty() && key.len() <= 256, "invalid variable name");
        ensure!(
            self.vars.len() < 65536 || self.vars.contains_key(key),
            "variable count limit"
        );
        let next = self.bytes - self.vars.get(key).map_or(0, String::len) + value.len();
        ensure!(next <= 8 << 20, "variable size limit");
        self.vars.insert(key.into(), value);
        self.bytes = next;
        Ok(())
    }
    pub fn resolve(&self, args: &[String]) -> Result<Vec<String>> {
        let mut size = 0;
        args.iter()
            .map(|a| {
                let s = self.value(a)?;
                size += s.len();
                ensure!(size <= 65536, "expanded command too long");
                Ok(s.to_owned())
            })
            .collect()
    }
    fn call(&mut self, pc: usize, args: &[String]) -> Result<()> {
        ensure!(self.calls.len() < 128, "script call depth");
        let params = self.resolve(args)?;
        self.calls.push(Frame {
            pc: self.pc,
            loops: self.loops.len(),
            resume: false,
            params,
            next: 0,
        });
        self.pc = pc;
        Ok(())
    }
    pub fn execute(&mut self, script: &Script, name: &str, args: &[String]) -> Result<bool> {
        let arg = |i: usize| {
            args.get(i)
                .map(String::as_str)
                .with_context(|| format!("{name} missing argument {}", i + 1))
        };
        if let Some(&pc) = self.subs.get(name) {
            self.call(pc, args)?;
            return Ok(true);
        }
        match name {
            "if" | "elseif" | "else" => {
                let pc = self.pc - 1;
                let skip = name != "if" && self.branch.take() != Some(pc);
                let take = !skip && (name == "else" || self.condition(args)?);
                if !take {
                    let target = *script.blocks.get(&pc).context("missing conditional end")?;
                    if !skip {
                        self.branch = Some(target)
                    }
                    self.pc = target;
                }
            }
            "endif" => self.branch = None,
            "for" => {
                ensure!(
                    (3..=4).contains(&args.len()) && self.loops.len() < 128,
                    "invalid for loop"
                );
                let init = self.eval(arg(1)?)?;
                let last = self.eval(arg(2)?)?;
                let step = if args.len() == 4 {
                    self.eval(arg(3)?)?
                } else {
                    1
                };
                ensure!(step != 0, "zero loop step");
                let end = script.blocks[&(self.pc - 1)];
                self.assign(arg(0)?, init.to_string())?;
                if step > 0 && init > last || step < 0 && init < last {
                    self.pc = end + 1
                } else {
                    self.loops.push(Loop {
                        key: args[0].clone(),
                        start: self.pc,
                        end,
                        last,
                        step,
                    });
                }
            }
            "next" | "break" | "continue" => {
                ensure!(
                    self.loops.len() > self.calls.last().map_or(0, |f| f.loops),
                    "{name} outside loop"
                );
                let l = self.loops.pop().unwrap();
                ensure!(
                    self.pc > l.start && self.pc <= l.end + 1,
                    "loop context mismatch"
                );
                self.pc = l.end + 1;
                if name != "break" {
                    let value = self
                        .vars
                        .get(&l.key)
                        .context("loop counter missing")?
                        .parse::<i32>()?;
                    if let Some(n) = value.checked_add(l.step) {
                        self.assign(&l.key, n.to_string())?;
                        if l.step > 0 && n <= l.last || l.step < 0 && n >= l.last {
                            self.pc = l.start;
                            self.loops.push(l)
                        }
                    }
                }
            }
            "cal" | "int" => {
                let text = args.get(1..).context("expected expression")?.join(" ");
                let v = self.eval(&text)?;
                self.assign(arg(0)?, v.to_string())?;
            }
            "rand" => {
                let a = self.eval(arg(1)?)?;
                let (lo, hi) = if args.len() > 2 {
                    (a, self.eval(arg(2)?)?)
                } else {
                    (0, a.checked_sub(1).context("invalid rand range")?)
                };
                ensure!(hi >= lo, "empty rand range");
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = i64::from(lo)
                    + ((u64::from(self.seed) * (i64::from(hi) - i64::from(lo) + 1) as u64) >> 32)
                        as i64;
                self.assign(arg(0)?, n.to_string())?;
            }
            "string" => {
                let s = self
                    .resolve(args.get(1..).context("string operands")?)?
                    .join("");
                self.assign(arg(0)?, s)?;
            }
            "itos16" | "stoi16" => {
                let value = if name == "itos16" {
                    format!("{:X}", self.eval(arg(1)?)? as u32)
                } else {
                    let text = self.value(arg(1)?)?;
                    (u32::from_str_radix(
                        text.trim_start_matches("0x").trim_start_matches("0X"),
                        16,
                    )? as i32)
                        .to_string()
                };
                self.assign(arg(0)?, value)?;
            }
            "mid" => {
                let s = self.value(arg(1)?)?;
                let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(s);
                ensure!(!bad, "mid source is not CP932");
                let start = usize::try_from(self.eval(arg(2)?)?)?.min(bytes.len());
                let end = if args.len() > 3 {
                    (start + usize::try_from(self.eval(arg(3)?)?)?).min(bytes.len())
                } else {
                    bytes.len()
                };
                let value = encoding_rs::SHIFT_JIS
                    .decode_without_bom_handling_and_without_replacement(&bytes[start..end])
                    .context("mid splits CP932 character")?;
                self.assign(arg(0)?, value.into_owned())?;
            }
            "match" | "regexp_match" | "count" | "countu" => {
                let text = self.value(arg(1)?)?;
                let needle = self.value(arg(2)?)?;
                let result = match name {
                    "regexp_match" => usize::from(
                        regex::RegexBuilder::new(needle)
                            .size_limit(1 << 20)
                            .dfa_size_limit(1 << 20)
                            .build()?
                            .is_match(text),
                    ),
                    "match" => usize::from(text.contains(needle)),
                    _ => text.matches(needle).count(),
                };
                self.assign(arg(0)?, result.to_string())?;
            }
            "premessgosub" | "sufmessgosub" => {
                let label = self.value(arg(0)?)?;
                let target = if label.is_empty() {
                    None
                } else {
                    Some(script.target(label)?)
                };
                if name == "premessgosub" {
                    self.pre = target
                } else {
                    self.post = target
                }
            }
            "goto" | "gosub" => {
                let pc = script.target(self.value(arg(0)?)?)?;
                if name == "goto" {
                    self.jump(pc)
                } else {
                    self.call(pc, &args[1..])?
                }
            }
            "return" => {
                let f = self.calls.pop().context("return outside subroutine")?;
                self.pc = f.pc;
                self.loops.truncate(f.loops);
                self.resume = f.resume;
            }
            "defsub" => {
                let key = arg(0)?.trim_start_matches('*');
                let label = args.get(1).cloned().unwrap_or_else(|| format!("*{key}"));
                let target = script.target(&label)?;
                self.subs.insert(key.to_ascii_lowercase(), target);
            }
            "undefsub" => {
                self.subs.remove(&arg(0)?.to_ascii_lowercase());
            }
            "getparam" => {
                ensure!(!args.is_empty(), "empty getParam");
                for key in args {
                    let f = self
                        .calls
                        .last_mut()
                        .context("getParam outside subroutine")?;
                    let value = f
                        .params
                        .get(f.next)
                        .context("missing subroutine argument")?
                        .clone();
                    f.next += 1;
                    self.assign(key, value)?;
                }
            }
            "newscriptinteger" | "newscriptstring" | "setscriptinteger" | "setscriptstring" => {
                let int = name.ends_with("integer");
                let value = if name.starts_with("new") && args.len() == 1 {
                    if int { "0" } else { "" }
                } else if int {
                    arg(1)?
                } else {
                    self.value(arg(1)?)?
                };
                let value = if int {
                    self.eval(value)?.to_string()
                } else {
                    value.to_owned()
                };
                self.assign(arg(0)?, value)?;
            }
            "getscriptinteger" | "getscriptstring" => {
                let value = self
                    .vars
                    .get(arg(1)?)
                    .context("undefined script variable")?
                    .clone();
                self.assign(arg(0)?, value)?;
            }
            "variableerase" => self.erase(arg(0)?),
            "variableexist" | "labelexist" => {
                let yes = if name == "variableexist" {
                    self.vars.contains_key(arg(1)?)
                } else {
                    script.labels.contains_key(arg(1)?)
                };
                self.assign(arg(0)?, u8::from(yes).to_string())?;
            }
            "upper" | "lower" | "len" => {
                let s = self.value(arg(1)?)?;
                let value = match name {
                    "upper" => s.to_ascii_uppercase(),
                    "lower" => s.to_ascii_lowercase(),
                    _ => encoding_rs::SHIFT_JIS.encode(s).0.len().to_string(),
                };
                self.assign(arg(0)?, value)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
