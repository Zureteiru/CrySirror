// SPDX-License-Identifier: MPL-2.0
use super::Profile;
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

// The x86 dispatch index is the *position* of the first matching prefix.
// Trailing spaces are significant. Only 35 and 64 differ across these builds.
// VAs refer to the two non-relocated PE32 images, not serialized VM pointers.
//   version    names      code targets       "special" targets
//   64         0052eb20   0043d440           00435a25
//   65         00530294   00440194           004380c1
pub(crate) const COMMANDS: [&str; 65] = [
    "gra ",
    "music ",
    "cv ",
    "go ",
    "clrb",
    "select",
    "clickmap ",
    "switch",
    "chain ",
    "wait_v_end",
    "spr ",
    "calc ",
    "if ",
    "ptset ",
    "call ",
    "end",
    "mode ",
    "load",
    "gameinit",
    "grb ",
    "win_close",
    "special ",
    "gameclr",
    "partsload ",
    "movie ",
    "mark ",
    "bg ",
    "fix",
    "sleep ",
    "seltree",
    "string ",
    "direct ",
    "save",
    "break",
    "win_open",
    "stitle ",
    "backto",
    "map",
    "bg_anim",
    "roll ",
    "anim",
    "shake",
    "cjmp",
    "setname",
    "ovr",
    "viewer",
    "se ",
    "seloop ",
    "seoff",
    "exitgame",
    "rec",
    "tw_set ",
    "exit",
    "obj_",
    "sroll",
    "scroll ",
    "kaisou",
    "chgprm",
    "cgfull",
    "effect",
    "vend",
    "manpu ",
    "sprmv ",
    "efxanim ",
    "wipeset ",
];

pub(crate) fn prefix(profile: Profile, index: usize) -> Option<&'static str> {
    match (profile, index) {
        (Profile::Marble64, 64) => None,
        (Profile::Marble65, 35) => Some("title "),
        _ => COMMANDS.get(index).copied(),
    }
}

pub(crate) fn opcode(profile: Profile, line: &str) -> Result<(usize, &str)> {
    let raw = line
        .strip_prefix(['@', '*'])
        .context("expected Marble command")?;
    for i in 0..COMMANDS.len() {
        if let Some(prefix) = prefix(profile, i)
            && raw
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        {
            return Ok((i, raw[prefix.len()..].trim_start()));
        }
    }
    bail!(
        "unknown Marble command {:?}",
        raw.split_whitespace().next().unwrap_or("")
    )
}

pub(crate) struct Script {
    pub(crate) lines: Vec<String>,
    pub(crate) offsets: Vec<usize>,
    labels: BTreeMap<String, usize>,
}
impl Script {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_rows(bytes, false)
    }
    pub(crate) fn parse_rows(bytes: &[u8], preserve_indent: bool) -> Result<Self> {
        ensure!(!bytes.is_empty(), "empty Marble script");
        // Packaged scripts end each line with NUL, editor files with CRLF.
        let separator = if bytes.contains(&0) { 0 } else { b'\n' };
        ensure!(
            separator == b'\n' || bytes.last() == Some(&0),
            "unterminated Marble script"
        );
        let mut lines = Vec::new();
        let mut offsets = Vec::new();
        let mut offset = 0;
        let mut labels = BTreeMap::new();
        for raw in bytes.split(|&c| c == separator) {
            ensure!(
                lines.len() < 65536 && raw.len() <= 2048,
                "Marble script or line exceeds limits"
            );
            let decoded = encoding_rs::SHIFT_JIS
                .decode_without_bom_handling_and_without_replacement(raw)
                .context("invalid CP932 script")?;
            let line = decoded.trim_end_matches('\r');
            let line = if preserve_indent {
                line
            } else {
                line.trim_start_matches([' ', '\t'])
            };
            if line.starts_with(";;") || line.starts_with("//") {
                continue;
            }
            if let Some(label) = line.strip_prefix(':') {
                labels
                    .entry(label.to_ascii_lowercase())
                    .or_insert(lines.len() + 1);
            }
            // Editor accepts the spelling "if(" and inserts the separator.
            let line = if line
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("@if(") || s.eq_ignore_ascii_case("*if("))
            {
                format!("{} {}", &line[..3], &line[3..])
            } else {
                line.to_owned()
            };
            offsets.push(offset);
            offset += encoding_rs::SHIFT_JIS.encode(&line).0.len() + 1;
            lines.push(line);
        }
        Ok(Self {
            lines,
            labels,
            offsets,
        })
    }
    pub(crate) fn label(&self, name: &str) -> Result<usize> {
        self.labels
            .get(&name.to_ascii_lowercase())
            .copied()
            .with_context(|| format!("missing label {name}"))
    }
    // 0043f27c / 00441fcc search the full closing name (up to a guard).
    // A named group may contain ordinary choices and other named groups.
    pub(crate) fn group_end(&self, pc: usize, name: &str) -> Result<usize> {
        ensure!(
            !name.is_empty()
                && !name.contains(['(', ')'])
                && encoding_rs::SHIFT_JIS.encode(name).0.len() < 128,
            "invalid Marble switch name"
        );
        self.lines
            .iter()
            .enumerate()
            .skip(pc)
            .find(|(_, line)| line.strip_prefix("}:") == Some(name))
            .map(|(i, _)| i + 1)
            .with_context(|| format!("missing closing marker for Marble switch {name}"))
    }
    /// A single closing marker ends a cjmp group. A subsequent opening
    /// marker reached by fall-through skips the remainder of that group.
    pub(crate) fn branch(&self, pc: usize, which: Option<usize>) -> Result<usize> {
        let mut index = 0;
        for (i, line) in self.lines.iter().enumerate().skip(pc) {
            if line.starts_with('}') {
                return Ok(i + 1);
            }
            if line.starts_with('{') {
                if Some(index) == which {
                    return Ok(i + 1);
                }
                index += 1;
            }
        }
        bail!("missing closing brace after line {pc}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_tables_match_every_native_slot() {
        for (p, count) in [(Profile::Marble64, 64), (Profile::Marble65, 65)] {
            for i in 0..count {
                let name = prefix(p, i).unwrap();
                for marker in ['*', '@'] {
                    let line = format!("{marker}{} 1", name.to_uppercase());
                    assert_eq!(opcode(p, &line).unwrap(), (i, "1"), "{line}");
                }
            }
            assert!(prefix(p, count).is_none());
        }
        assert!(opcode(Profile::Marble64, "@wipeset 1").is_err());
        assert!(opcode(Profile::Marble65, "@stitle Test").is_err());
        assert!(opcode(Profile::Marble64, "@graffiti").is_err());
    }
    #[test]
    fn editor_labels_and_block_navigation() {
        let s = Script::parse(b"// note\r\n:a\r\n@if(1=1)@go a\r\n{\nA\n{\nB\n}\n@end").unwrap();
        assert_eq!(s.label("A").unwrap(), 1);
        assert_eq!(s.lines[1], "@if (1=1)@go a");
        assert_eq!(s.branch(2, Some(1)).unwrap(), 5);
        assert_eq!(s.branch(2, None).unwrap(), 7);
        assert!(Script::parse(b"invalid\0script").is_err());
        let s = Script::parse(b"*gra A\0text\0").unwrap();
        assert_eq!(s.lines, ["*gra A", "text", ""]);
        assert_eq!(s.offsets, [0, 7, 12]);
    }
}
