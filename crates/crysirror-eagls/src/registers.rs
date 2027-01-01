// SPDX-License-Identifier: MPL-2.0
//! CHANGE.exe 4019a0 (postfix), 42f870 (integer), 42f4b0 (string),
//! 4315a0 (assignment), 4401a0 (declaration), 430f40 (deletion).
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Register {
    Int(Vec<i32>),
    Char(String),
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(crate) struct Registers(BTreeMap<String, Register>);

fn system(key: &str) -> bool {
    key.strip_prefix(":optionnum")
        .is_some_and(|n| n.parse::<u16>().is_ok_and(|v| v < 100))
        || matches!(
            key,
            ":systemmenuflg"
                | ":mousewaitsleeptime"
                | ":localoptionnum"
                | ":optionnum"
                | ":selectendflg"
                | ":messpeed"
                | ":mouseautomoveflg"
                | ":effectspeedflg"
                | ":rightclickflg"
                | ":quicksaveflg"
                | ":hflg"
                | ":sceneflg"
                | ":autoflg"
                | ":skipflg"
                | ":superskipflg"
                | ":gamecount"
                | ":intlayerstop"
                | ":autointlayer"
                | ":meshistoryflg"
                | ":nameprefix"
                | ":namesuffix"
        )
}

impl Registers {
    pub fn persistent(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(k, _)| {
                    k.starts_with('@')
                        || matches!(k.as_str(), ":gamecount" | ":nameprefix" | ":namesuffix")
                        || k.starts_with(":optionnum")
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        )
    }
    pub fn clear_local(&mut self) {
        // 42b43d clears 0x797ec bytes at 682da8 through 6fc594.
        // Both the integer and Char banks lie in this range.
        self.0.retain(|key, _| !key.starts_with('_'));
    }
    pub fn declare(&mut self, name: &str, kind: i32) -> Result<()> {
        let name = name.to_ascii_lowercase();
        ensure!(
            name.starts_with(['@', '_']) && name.len() <= 63 && !name.contains(['[', ']']),
            "invalid EAGLS variable {name}"
        );
        ensure!(
            !self.0.contains_key(&name),
            "duplicate EAGLS variable {name}"
        );
        let reg = match kind {
            0 => Register::Int(vec![0; 100]),
            1 => Register::Char(String::new()),
            _ => bail!("unknown EAGLS variable type {kind}"),
        };
        let n = self
            .0
            .iter()
            .filter(|(key, v)| {
                key.as_bytes().first() == name.as_bytes().first()
                    && std::mem::discriminant(*v) == std::mem::discriminant(&reg)
            })
            .count();
        ensure!(
            n < if kind == 0 { 997 } else { 97 },
            "EAGLS register bank full"
        );
        self.0.insert(name, reg);
        Ok(())
    }
    pub fn delete(&mut self, name: &str) -> Result<()> {
        ensure!(
            name.starts_with(['@', '_']) && self.0.remove(&name.to_ascii_lowercase()).is_some(),
            "unknown EAGLS variable {name}"
        );
        Ok(())
    }
    pub fn exists(&self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        system(&n) || self.0.contains_key(&n)
    }
    fn key(&self, token: &str, depth: u8) -> Result<(String, usize)> {
        ensure!(depth < 16, "nested index depth");
        let (name, index) = if let Some((name, rest)) = token.split_once('[') {
            // 42f780 strips spaces and stops at the matching bracket.
            // A missing final ']' still leaves a NUL-terminated operand.
            let mut nesting = 1;
            let end = rest
                .find(|ch| {
                    match ch {
                        '[' => nesting += 1,
                        ']' => nesting -= 1,
                        _ => {}
                    }
                    nesting == 0
                })
                .unwrap_or(rest.len());
            let operand = &rest[..end];
            let index = if operand.contains(' ') {
                self.int_at(&operand.replace(' ', ""), depth + 1)?
            } else {
                self.int_at(operand, depth + 1)?
            };
            ensure!((0..100).contains(&index), "EAGLS array index {index}");
            (name, index as usize)
        } else {
            (token, 0)
        };
        Ok((name.to_ascii_lowercase(), index))
    }
    pub fn put(&mut self, dest: &str, value: i32) -> Result<()> {
        let (key, i) = self.key(dest, 0)?;
        if system(&key) && !matches!(key.as_str(), ":nameprefix" | ":namesuffix") {
            self.0
                .entry(key.clone())
                .or_insert_with(|| Register::Int(vec![0]));
        }
        let Some(Register::Int(v)) = self.0.get_mut(&key) else {
            bail!("undeclared EAGLS integer {key}")
        };
        *v.get_mut(i).context("invalid EAGLS index")? = value;
        Ok(())
    }
    pub fn write(&mut self, dest: &str, value: String) -> Result<()> {
        let key = dest.to_ascii_lowercase();
        ensure!(
            encoding_rs::SHIFT_JIS.encode(&value).0.len() <= 255,
            "EAGLS Char overflow"
        );
        if matches!(key.as_str(), ":nameprefix" | ":namesuffix") {
            self.0
                .entry(key.clone())
                .or_insert_with(|| Register::Char(String::new()));
        }
        let Some(Register::Char(dst)) = self.0.get_mut(&key) else {
            bail!("undeclared EAGLS Char {key}")
        };
        *dst = value;
        Ok(())
    }
    pub fn picture_name(&self, token: &str) -> Result<String> {
        // Older Gra commands quote the Char register itself, e.g.
        // 0("_Background",2). Other commands, including 50 and 52, use
        // a quoted register name literally.
        let name = self.string(token)?;
        if token.starts_with('"')
            && name.starts_with(['_', '@', ':'])
            && let Some(Register::Char(value)) = self.0.get(&name.to_ascii_lowercase())
        {
            return Ok(value.clone());
        }
        Ok(name)
    }
    pub fn string(&self, token: &str) -> Result<String> {
        if token.starts_with('"') {
            ensure!(
                token.len() >= 2 && token.ends_with('"'),
                "unterminated EAGLS string"
            );
            return Ok(token[1..token.len() - 1].to_owned());
        }
        if token.starts_with(['@', '_', ':']) {
            let Some(Register::Char(value)) = self.0.get(&token.to_ascii_lowercase()) else {
                if matches!(
                    token.to_ascii_lowercase().as_str(),
                    ":nameprefix" | ":namesuffix"
                ) {
                    return Ok(String::new());
                }
                bail!("undeclared EAGLS Char {token}")
            };
            return Ok(value.clone());
        }
        ensure!(token != "NULL", "null EAGLS string");
        Ok(token.to_owned())
    }
    // 427efa passes five typed fields to the C32 byte formatter.
    pub fn formatted(&self, template: &str, fields: &[String]) -> Result<String> {
        use crysirror_text::printf32::{Printf32Argument as Arg, format_printf32_bytes};
        let enc = |s: &str| encoding_rs::SHIFT_JIS.encode(s).0.into_owned();
        let fmt = enc(&self.string(template)?);
        let mut strings = Vec::new();
        for tok in fields {
            let key = tok.to_ascii_lowercase();
            if tok.starts_with('"') || matches!(self.0.get(&key), Some(Register::Char(_))) {
                strings.push(Some(enc(&self.string(tok)?)));
            } else {
                strings.push(None);
            }
        }
        let args = strings
            .iter()
            .zip(fields)
            .map(|(s, tok)| match s {
                Some(s) => Ok(Arg::Bytes(s.as_slice())),
                None => self.int(tok).map(|i| Arg::Word(i as u32)),
            })
            .collect::<Result<Vec<_>>>()?;
        let formatted = format_printf32_bytes(&fmt, &args, 255)?;
        crate::event::text(
            formatted
                .bytes
                .split(|&v| v == 0)
                .next()
                .unwrap_or_default(),
        )
    }
    pub fn int(&self, token: &str) -> Result<i32> {
        self.int_at(token, 0)
    }
    fn int_at(&self, token: &str, depth: u8) -> Result<i32> {
        match token {
            "TRUE" => Ok(1),
            "FALSE" => Ok(0),
            s if s.starts_with(['@', '_', ':']) => {
                let (key, i) = self.key(s, depth)?;
                let Some(Register::Int(v)) = self.0.get(&key) else {
                    if system(&key) && i == 0 {
                        return Ok(0);
                    }
                    bail!("undeclared EAGLS integer {key}")
                };
                v.get(i).copied().context("invalid EAGLS index")
            }
            _ => Ok(decimal(token)),
        }
    }
    pub fn eval(&self, expr: &str) -> Result<i32> {
        let mut stack = Vec::<i32>::new();
        for (i, t) in expr.split(',').enumerate() {
            ensure!(i < 4096 && t.len() < 255, "EAGLS expression limit");
            if t.is_empty() {
                break;
            }
            if !matches!(
                t,
                "!" | "%" | "&" | "*" | "+" | "-" | "/" | "<" | "=" | ">" | "^" | "|"
            ) {
                ensure!(stack.len() < 256, "EAGLS expression stack overflow");
                stack.push(self.int(t)?);
                continue;
            }
            let b = stack.pop().context("postfix underflow")?;
            let a = stack.pop().context("postfix underflow")?;
            stack.push(match t {
                "!" => i32::from(a != b),
                "=" => i32::from(a == b),
                "<" => i32::from(a < b),
                ">" => i32::from(a > b),
                "&" => i32::from(a != 0 && b != 0),
                "|" => i32::from(a != 0 || b != 0),
                // This byte selects x86 AND, despite its spelling.
                "^" => a & b,
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" | "%" if b == 0 => return Ok(-1),
                "/" => a.wrapping_div(b),
                "%" => a.wrapping_rem(b),
                _ => unreachable!(),
            });
        }
        stack.first().copied().context("empty EAGLS expression")
    }
}

pub(crate) fn decimal(token: &str) -> i32 {
    let s = token.trim_start();
    let negative = s.starts_with('-');
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let n = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, c| {
            n.saturating_mul(10).saturating_add((c - b'0') as i64)
        });
    (if negative { -n } else { n }).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[test]
fn nested_index_may_end_at_the_argument_boundary() -> Result<()> {
    let mut r = Registers::default();
    r.declare("_values", 0)?;
    r.declare("_i", 0)?;
    r.put("_i[1", 4)?;
    r.put("_values[4]", 86)?;
    assert_eq!(r.int("_values[_i[1]")?, 86);
    assert_eq!(r.int("_values[ _i [ 1 ] ]")?, 86);
    assert!(r.int("_values[100").is_err());
    assert!(r.int("_values[-1").is_err());
    Ok(())
}
