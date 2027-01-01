// SPDX-License-Identifier: MPL-2.0
//! ScriptStrings defines command macros as whole command names and regular
//! macros as single-pass substitutions. Never interpret output as another macro.
use super::*;
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Macros {
    exact: BTreeMap<String, String>,
    substitutions: Vec<Rule>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Rule {
    source: String,
    replacement: String,
    #[serde(skip)]
    compiled: Option<Regex>,
}

fn compile(source: &str) -> Result<Regex> {
    ensure!(
        !source.is_empty() && source.len() <= 1024,
        "invalid macro pattern"
    );
    Ok(RegexBuilder::new(source)
        .size_limit(128 << 10)
        .dfa_size_limit(64 << 10)
        .build()?)
}

impl Macros {
    pub fn restore(&mut self) -> Result<()> {
        ensure!(
            self.exact.len() <= 256 && self.substitutions.len() <= 64,
            "macro count"
        );
        for rule in &mut self.substitutions {
            ensure!(rule.replacement.len() <= 4096, "macro replacement limit");
            rule.compiled = Some(compile(&rule.source)?);
        }
        for (name, body) in &self.exact {
            ensure!(
                !name.is_empty() && name.len() <= 256 && body.len() <= 4096,
                "invalid command macro"
            );
        }
        Ok(())
    }

    pub fn define(&mut self, op: &str, source: &str, body: &str) -> Result<()> {
        ensure!(!source.is_empty() && body.len() <= 4096, "macro size");
        if op == "commandMacro" {
            ensure!(
                source.len() <= 256
                    && !source.contains(char::is_whitespace)
                    && (self.exact.len() < 256 || self.exact.contains_key(source)),
                "invalid command macro"
            );
            self.exact.insert(source.into(), body.into());
        } else {
            let compiled = Some(compile(source)?);
            let rule = Rule {
                source: source.into(),
                replacement: body.into(),
                compiled,
            };
            if let Some(old) = self.substitutions.iter_mut().find(|r| r.source == source) {
                *old = rule;
            } else {
                ensure!(self.substitutions.len() < 64, "macro count");
                self.substitutions.push(rule);
            }
        }
        Ok(())
    }

    pub fn command_body(&self, name: &str) -> Option<String> {
        self.exact.get(name).cloned()
    }
    pub fn expand<'s>(&self, line: &'s str, dict: Option<&Dictionary>) -> Result<Cow<'s, str>> {
        let original = line.trim_start_matches(['~', '～']);
        let token = original.split_whitespace().next().unwrap_or("");
        if matches!(
            command(dict, token),
            "macro" | "commandMacro" | "stringMacro" | "macroApply"
        ) {
            return Ok(Cow::Borrowed(line));
        }
        if let Some(body) = self.exact.get(token) {
            let suffix = &original[token.len()..];
            ensure!(body.len() + suffix.len() <= 65536, "macro expansion size");
            return Ok(Cow::Owned(format!("{body}{suffix}")));
        }
        for rule in &self.substitutions {
            let re = rule.compiled.as_ref().context("uncompiled macro")?;
            if let Some(groups) = re.captures(line) {
                let found = groups.get(0).unwrap();
                let references = rule.replacement.matches('$').count();
                ensure!(
                    references * found.len() + line.len() - found.len() + rule.replacement.len()
                        <= 65536,
                    "macro expansion size"
                );
                let mut out = line[..found.start()].to_owned();
                groups.expand(&rule.replacement, &mut out);
                out.push_str(&line[found.end()..]);
                return Ok(Cow::Owned(out));
            }
        }
        Ok(Cow::Borrowed(line))
    }
}

#[test]
fn replacements_are_bounded_single_pass_and_restorable() -> Result<()> {
    let mut m = Macros::default();
    m.define("commandMacro", "again", "jump")?;
    m.define("macro", "^~【(.*)】$", "again $1")?;
    assert_eq!(m.expand("~【home】", None)?, "again home");
    assert_eq!(m.expand("again home", None)?, "jump home");
    assert_eq!(m.expand("again2 home", None)?, "again2 home");
    assert!(m.define("macro", "(", "x").is_err());
    let mut loaded: Macros = serde_json::from_slice(&serde_json::to_vec(&m)?)?;
    loaded.restore()?;
    assert_eq!(loaded.expand("~【end】", None)?, "again end");
    Ok(())
}
