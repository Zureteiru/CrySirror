// SPDX-License-Identifier: MPL-2.0
//! Signed Whale integer expressions, independent of the host's pointer width.
use super::flow::Flow;
use anyhow::{Context, Result, bail, ensure};

struct Parser<'a> {
    rest: &'a str,
    vars: &'a Flow,
    tokens: usize,
}

impl Flow {
    pub fn eval(&self, text: &str) -> Result<i32> {
        if let Ok(v) = text.parse() {
            return Ok(v);
        }
        let mut parser = Parser {
            rest: text,
            vars: self,
            tokens: 0,
        };
        let n = parser.expr(0, 0, true)?;
        ensure!(
            parser.rest.trim().is_empty(),
            "unexpected expression suffix {}",
            parser.rest
        );
        Ok(n)
    }
}

impl Parser<'_> {
    fn eat(&mut self, text: &str) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(tail) = self.rest.strip_prefix(text) {
            self.rest = tail;
            true
        } else {
            false
        }
    }
    fn expr(&mut self, min: u8, depth: u8, live: bool) -> Result<i32> {
        self.tokens += 1;
        ensure!(depth < 48 && self.tokens <= 2048, "expression budget");
        let mut left = if self.eat("(") {
            let n = self.expr(0, depth + 1, live)?;
            ensure!(self.eat(")"), "missing close parenthesis");
            n
        } else if self.eat("!") {
            i32::from(self.expr(11, depth + 1, live)? == 0)
        } else if self.eat("~") {
            !self.expr(11, depth + 1, live)?
        } else if self.eat("-") {
            self.expr(11, depth + 1, live)?.wrapping_neg()
        } else if self.eat("+") {
            self.expr(11, depth + 1, live)?
        } else {
            let s = self.rest;
            let prefix = usize::from(s.starts_with(['%', '$']));
            let end = s[prefix..]
                .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                .map_or(s.len(), |i| prefix + i);
            ensure!(end > prefix, "expected operand at {s}");
            self.rest = &s[end..];
            let word = &s[..end];
            if !live {
                0
            } else if let Some(digits) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X"))
            {
                u32::from_str_radix(digits, 16)? as i32
            } else {
                self.vars
                    .value(word)?
                    .parse()
                    .with_context(|| format!("expected integer {word}"))?
            }
        };
        loop {
            self.rest = self.rest.trim_start();
            let Some((op, prec)) = [
                ("||", 1),
                ("&&", 2),
                ("==", 6),
                ("!=", 6),
                ("<>", 6),
                (">=", 7),
                ("<=", 7),
                ("<<", 8),
                (">>", 8),
                ("|", 3),
                ("^", 4),
                ("&", 5),
                ("=", 6),
                ("<", 7),
                (">", 7),
                ("+", 9),
                ("-", 9),
                ("*", 10),
                ("/", 10),
                ("%", 10),
            ]
            .into_iter()
            .find(|(op, _)| self.rest.starts_with(op)) else {
                break;
            };
            if prec < min {
                break;
            }
            self.rest = &self.rest[op.len()..];
            let run = live && !(op == "&&" && left == 0 || op == "||" && left != 0);
            let r = self.expr(prec + 1, depth + 1, run)?;
            if !live {
                continue;
            }
            left = match op {
                "+" => left.wrapping_add(r),
                "-" => left.wrapping_sub(r),
                "*" => left.wrapping_mul(r),
                "/" if r != 0 => left.wrapping_div(r),
                "%" if r != 0 => left.wrapping_rem(r),
                "/" | "%" => bail!("division by zero"),
                "<<" => left.wrapping_shl(r as u32),
                ">>" => left.wrapping_shr(r as u32),
                "&" => left & r,
                "|" => left | r,
                "^" => left ^ r,
                "==" | "=" => (left == r).into(),
                "!=" | "<>" => (left != r).into(),
                "<" => (left < r).into(),
                ">" => (left > r).into(),
                "<=" => (left <= r).into(),
                ">=" => (left >= r).into(),
                "&&" => (left != 0 && r != 0).into(),
                "||" => (left != 0 || r != 0).into(),
                _ => unreachable!(),
            }
        }
        Ok(left)
    }
}
