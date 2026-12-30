// SPDX-License-Identifier: MPL-2.0
//! CP932 line records. Parse separators only *after* decoding multibyte text.
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Message {
    pub speaker: String,
    pub tags: Vec<String>,
    pub text: String,
}
impl Message {
    pub fn parse(line: &str) -> Result<Self> {
        let mut speaker = String::new();
        let mut tags = Vec::new();
        let mut body = line;
        if let Some(rest) = line.strip_prefix('【') {
            let (head, tail) = rest.split_once('】').context("unterminated speaker")?;
            let mut items = head.split(',');
            speaker = items.next().unwrap_or_default().to_owned();
            tags.extend(items.map(str::to_owned));
            body = tail;
        }
        Ok(Self {
            speaker,
            tags,
            text: body.replace("[n]", "\n"),
        })
    }
}

#[derive(Debug)]
pub(crate) struct Choice {
    pub caption: String,
    pub label: String,
}
#[derive(Debug)]
pub(crate) enum Op {
    Message(Message),
    Select(Vec<Choice>),
    Command(String, Vec<String>),
}
#[derive(Debug)]
pub(crate) struct Line {
    pub number: usize,
    pub op: Op,
}
#[derive(Debug)]
pub(crate) struct Script {
    pub lines: Vec<Line>,
    pub labels: BTreeMap<String, usize>,
    pub blocks: BTreeMap<usize, usize>,
    pub checksum: u32,
}

fn args(mut rest: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        if rest.is_empty() {
            break;
        }
        ensure!(out.len() < 256, "argument limit");
        if let Some(quoted) = rest.strip_prefix('"') {
            let (value, tail) = quoted.split_once('"').context("unterminated argument")?;
            ensure!(
                tail.is_empty() || tail.starts_with([' ', '\t', ',']),
                "missing separator"
            );
            out.push(value.to_owned());
            rest = tail;
        } else {
            let end = rest.find([',', ' ', '\t']).unwrap_or(rest.len());
            out.push(rest[..end].to_owned());
            rest = &rest[end..];
        }
    }
    Ok(out)
}

fn record(s: &str) -> Result<Op> {
    if !s.starts_with(|c: char| c.is_ascii()) {
        return Ok(Op::Message(Message::parse(s)?));
    }
    let cut = s.find([' ', '\t']).unwrap_or(s.len());
    let name = s[..cut].to_ascii_lowercase();
    let rest = s[cut..].trim();
    let rest = if matches!(name.as_str(), "if" | "elseif" | "else" | "for") {
        rest.trim_end_matches('{')
    } else {
        rest
    };
    let fields = args(rest)?;
    match name.as_str() {
        "select" => {
            ensure!((1..=64).contains(&fields.len()), "invalid choice count");
            Ok(Op::Select(
                fields
                    .into_iter()
                    .map(|a| {
                        let (caption, label) =
                            a.rsplit_once(',').context("choice requires a label")?;
                        ensure!(
                            label.starts_with('*') && label.len() > 1 && !caption.is_empty(),
                            "invalid choice"
                        );
                        Ok(Choice {
                            caption: caption.replace("[n]", "\n"),
                            label: label.to_owned(),
                        })
                    })
                    .collect::<Result<_>>()?,
            ))
        }
        "cs" | "ms.hs" => {
            if fields.len() == 1 {
                return Ok(Op::Message(Message::parse(&fields[0])?));
            }
            let mut messages = fields.iter().filter(|f| f.chars().any(|c| c as u32 > 255));
            let text = messages.next().context("expected a message argument")?;
            ensure!(
                messages.next().is_none(),
                "ambiguous multi-message command {name}"
            );
            Ok(Op::Message(Message::parse(text)?))
        }
        _ => Ok(Op::Command(name, fields)),
    }
}
impl Script {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= 16 << 20 && !bytes.contains(&0),
            "invalid script size or binary script"
        );
        let text = if let Some(utf) = bytes.strip_prefix(b"\xef\xbb\xbf") {
            std::borrow::Cow::Borrowed(std::str::from_utf8(utf)?)
        } else {
            encoding_rs::SHIFT_JIS
                .decode_without_bom_handling_and_without_replacement(bytes)
                .context("invalid CP932 script")?
        };
        let mut lines = Vec::new();
        let mut labels = BTreeMap::new();
        for (i, line) in text.lines().enumerate() {
            let number = i + 1;
            ensure!(
                number <= 500_000 && line.len() <= 65536,
                "line budget at {number}"
            );
            let s = line.trim_matches([' ', '\t']);
            let s = if s == "}" {
                "endif"
            } else if let Some(t) = s.strip_prefix('}') {
                t.trim_start()
            } else {
                s
            };
            if s == "{" {
                continue;
            }
            if s.is_empty() || s.starts_with(';') || s.starts_with("//") {
                continue;
            }
            if s.starts_with('*') {
                ensure!(
                    s.len() > 1 && labels.insert(s.to_owned(), lines.len()).is_none(),
                    "invalid or duplicate label on line {number}"
                );
            } else {
                lines.push(Line {
                    number,
                    op: record(s).with_context(|| format!("line {number}"))?,
                });
            }
        }
        ensure!(!lines.is_empty(), "empty Whale script");
        let mut blocks = BTreeMap::new();
        let mut open: Vec<(usize, &str)> = vec![];
        for (pc, line) in lines.iter().enumerate() {
            let Op::Command(cmd, _) = &line.op else {
                continue;
            };
            let cmd = cmd.as_str();
            match cmd {
                "if" | "for" => open.push((pc, cmd)),
                "elseif" | "else" | "endif" | "next" => {
                    let (prev, kind) = open
                        .pop()
                        .with_context(|| format!("unexpected {cmd} on line {}", line.number))?;
                    ensure!(
                        (cmd == "next") == (kind == "for") && (kind != "else" || cmd == "endif"),
                        "mismatched block on line {}",
                        line.number
                    );
                    blocks.insert(prev, pc);
                    if matches!(cmd, "elseif" | "else") {
                        open.push((pc, cmd))
                    }
                }
                _ => {}
            }
            ensure!(open.len() <= 128, "block nesting limit");
        }
        if let Some((pc, _)) = open.last() {
            anyhow::bail!("unterminated block on line {}", lines[*pc].number)
        }
        Ok(Self {
            lines,
            labels,
            blocks,
            checksum: crc32fast::hash(bytes),
        })
    }
    pub fn target(&self, label: &str) -> Result<usize> {
        self.labels
            .get(label)
            .copied()
            .with_context(|| format!("unknown label {label}"))
    }
}

/// Require a characteristic script record before accepting a loose 0.txt.
pub fn recognizes(bytes: &[u8]) -> Result<bool> {
    let script = Script::parse(bytes)?;
    for l in &script.lines {
        match &l.op {
            Op::Select(items) => {
                for item in items {
                    script.target(&item.label)?;
                }
                return Ok(true);
            }
            Op::Command(name, _)
                if matches!(
                    name.as_str(),
                    "filejump"
                        | "setbtnrect"
                        | "sp_axy"
                        | "setmesscreate"
                        | "setmessline"
                        | "setmessxy"
                        | "newscriptinteger"
                        | "newscriptstring"
                        | "premessgosub"
                        | "sufmessgosub"
                        | "setscriptinteger"
                        | "setscriptstring"
                        | "sp_xy"
                        | "sp_wh"
                        | "sd_play"
                ) =>
            {
                return Ok(true);
            }
            _ => {}
        }
    }
    Ok(false)
}
