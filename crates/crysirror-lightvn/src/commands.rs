// SPDX-License-Identifier: MPL-2.0
//! Read the installation's ScriptStrings dictionary. Its declarations describe
//! accepted spellings and argument syntax, not whether the VM can execute them.
//! Discard the XML tree and help text before returning the worker result.
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 2 << 20;
// Each alias maps to its canonical ID. Bound expansion when one declaration
// supplies a large number of alternative spellings.
const MAX_ID_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Command,
    Function,
    TextMarker,
}

/// One localized form of a command. Argument syntax is intentionally verbatim:
/// numbered alternatives, nested optional groups, and variadic argument lists
/// are not interchangeable with fixed arity. Some translations omit syntax.
#[derive(Debug, PartialEq, Eq)]
pub struct Signature {
    pub language: String,
    pub spelling: String,
    pub syntax: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Declaration {
    pub category: Category,
    pub signatures: Vec<Signature>,
}

/// Keyword types, command options and executable tokens have separate scopes.
/// A repeated spelling may be an overload or a conflicting translation.
#[derive(Debug, Default)]
struct Names {
    ids: BTreeSet<String>,
    aliases: BTreeMap<String, Option<String>>,
}

impl Names {
    fn alias(&mut self, name: &str, id: &str) {
        if name != id && !name.is_empty() {
            self.aliases
                .entry(name.to_owned())
                .and_modify(|value| {
                    if value.as_deref() != Some(id) {
                        *value = None;
                    }
                })
                .or_insert_with(|| Some(id.to_owned()));
        }
    }

    fn resolve(&self, token: &str) -> Option<&str> {
        // Several shipped dictionaries use a neighboring ID in a translated
        // display field (e.g. cg for ninecg). An exact ID always wins.
        self.ids
            .get(token)
            .map(String::as_str)
            .or_else(|| self.aliases.get(token)?.as_deref())
    }

    fn keywords(&mut self, group: Node<'_, '_>, element: &str) -> Result<()> {
        for item in group.children().filter(|n| n.has_tag_name(element)) {
            let id = item.attribute("name").unwrap_or_default().trim();
            ensure!(
                (1..=MAX_ID_BYTES).contains(&id.len()),
                "invalid Light.vn {element} name"
            );
            self.ids.insert(id.to_owned());
            for term in item.children().filter(|n| n.has_tag_name("val")) {
                let name = term.attribute("value").context("Light.vn keyword value")?;
                self.alias(name.trim(), id);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct Dictionary {
    names: Names,
    kinds: Names,
    options: Names,
    entries: BTreeMap<String, Declaration>,
}

impl Dictionary {
    pub fn parse(xml: &[u8]) -> Result<Self> {
        ensure!(
            xml.len() <= MAX_BYTES,
            "Light.vn command dictionary too large"
        );
        let xml = std::str::from_utf8(xml).context("Light.vn Commands.xml UTF-8")?;
        let doc = Document::parse_with_options(
            xml,
            ParsingOptions {
                allow_dtd: false,
                nodes_limit: 32_768,
                ..Default::default()
            },
        )?;
        let root = doc.root_element();
        ensure!(
            root.has_tag_name("ScriptStrings"),
            "expected Light.vn ScriptStrings"
        );
        let mut dict = Self::default();
        for group in root.children().filter(Node::is_element) {
            if group.has_tag_name("Keywords") {
                for section in group.children().filter(Node::is_element) {
                    if section.has_tag_name("Types") {
                        dict.kinds.keywords(section, "type")?;
                    } else if section.has_tag_name("CmdOptions") {
                        dict.options.keywords(section, "option")?;
                    }
                }
            } else if group.has_tag_name("Commands") {
                for node in group.children().filter(|n| n.has_tag_name("Command")) {
                    dict.insert(node)?;
                }
            }
        }
        ensure!(!dict.is_empty(), "Light.vn dictionary contains no commands");
        Ok(dict)
    }

    fn insert(&mut self, node: Node<'_, '_>) -> Result<()> {
        let forms = node.children().filter(|n| n.has_tag_name("explanation"));
        let (category, id) = match (node.attribute("cmd"), node.attribute("name")) {
            (Some(""), _) => {
                // New and continued text use punctuation instead of a name.
                let marker = forms
                    .clone()
                    .find_map(|f| {
                        let syntax = f.attribute("syntax")?.trim_start();
                        ["\"", "-\""].into_iter().find(|m| syntax.starts_with(m))
                    })
                    .context("Light.vn missing text marker")?;
                (Category::TextMarker, marker)
            }
            // Early dictionaries write the spelling here, not in the help text.
            (Some(id), _) => (Category::Command, id.trim()),
            (None, Some(name)) if name.starts_with("--[") && name.ends_with("]--") => return Ok(()),
            (None, Some(name)) => (Category::Function, name.trim()),
            (None, None) => anyhow::bail!("Light.vn expected cmd or name on Command"),
        };
        ensure!(
            (1..=MAX_ID_BYTES).contains(&id.len()) && !id.contains(char::is_whitespace),
            "invalid Light.vn command ID"
        );
        self.names.ids.insert(id.to_owned());
        let entry = self
            .entries
            .entry(id.to_owned())
            .or_insert_with(|| Declaration {
                category,
                signatures: Vec::new(),
            });
        ensure!(
            entry.category == category,
            "conflicting Light.vn declarations for {id}"
        );
        for form in forms {
            let language = form
                .attribute("lang")
                .context("Light.vn missing language")?;
            let spelling = form
                .attribute("name")
                .or(node.attribute("name"))
                .context("Light.vn missing spelling")?
                .trim();
            if category != Category::TextMarker {
                // Japanese editor captions can append a parenthetical gloss.
                let token = spelling.split_once(" （").map_or(spelling, |(s, _)| s);
                self.names.alias(token, id);
            }
            entry.signatures.push(Signature {
                language: language.to_owned(),
                spelling: spelling.to_owned(),
                syntax: form.attribute("syntax").unwrap_or_default().to_owned(),
            });
        }
        Ok(())
    }

    /// Canonical command, function or text marker ID. Ambiguous aliases fail.
    pub fn resolve(&self, token: &str) -> Option<&str> {
        self.names.resolve(token)
    }

    pub fn kind(&self, token: &str) -> Option<&str> {
        self.kinds.resolve(token)
    }

    pub fn option(&self, token: &str) -> Option<&str> {
        self.options.resolve(token)
    }

    pub fn get(&self, token: &str) -> Option<&Declaration> {
        self.entries.get(self.resolve(token)?)
    }

    /// Stable ID order allows a caller to compare two installation profiles.
    pub fn declarations(&self) -> impl Iterator<Item = (&str, &Declaration)> {
        self.entries.iter().map(|(id, entry)| (id.as_str(), entry))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_markers_and_overloads() -> Result<()> {
        let dict = Dictionary::parse(
            r#"<ScriptStrings>
          <Keywords>
            <Types><type name="sprite"><val lang="jap" value="絵"/></type></Types>
            <CmdOptions><option name="drawing"><val lang="jap" value="絵"/></option></CmdOptions>
          </Keywords>
          <Commands>
            <Command name="--[editor]--"/>
            <Command cmd="cg"><explanation lang="jap" name="絵 （注）" syntax="絵 [x]"/></Command>
            <Command cmd="cg"><explanation lang="eng" name="cg" syntax="cg (a (b))"/></Command>
            <Command name="lvMath::abs"><explanation lang="eng" name="lvMath::abs"/></Command>
            <Command cmd=""><explanation lang="eng" name="page" syntax="&quot;[a]"/></Command>
            <Command cmd=""><explanation lang="eng" name="more" syntax="-&quot;[a]"/></Command>
          </Commands>
        </ScriptStrings>"#
                .as_bytes(),
        )?;
        assert_eq!(dict.len(), 4);
        assert_eq!(dict.kind("絵"), Some("sprite"));
        assert_eq!(dict.option("絵"), Some("drawing"));
        assert_eq!(dict.resolve("絵"), Some("cg"));
        assert_eq!(dict.resolve("page"), None);
        assert_eq!(
            dict.get("lvMath::abs").unwrap().category,
            Category::Function
        );
        assert_eq!(dict.get("-\"").unwrap().category, Category::TextMarker);
        assert_eq!(dict.get("cg").unwrap().signatures[1].syntax, "cg (a (b))");
        Ok(())
    }

    #[test]
    fn early_dictionaries_name_the_command_itself() -> Result<()> {
        let dict = Dictionary::parse(
            "<ScriptStrings><Commands>
            <Command name=\"--[images]--\"/>
            <Command cmd=\"cg\" name=\"絵\"><explanation lang=\"Jap\" syntax=\"絵 [a]\"/></Command>
            <Command cmd=\"\" name=\"続く文章\"><explanation lang=\"Jap\" syntax=\"-&quot;[a]\"/></Command>
        </Commands></ScriptStrings>"
                .as_bytes(),
        )?;
        assert_eq!(dict.len(), 2);
        assert_eq!(dict.resolve("絵"), Some("cg"));
        assert_eq!(dict.get("-\"").unwrap().category, Category::TextMarker);
        Ok(())
    }

    #[test]
    fn wrong_translations_cannot_override_ids() -> Result<()> {
        let dict = Dictionary::parse(
            br#"<ScriptStrings><Commands>
            <Command cmd="first"><explanation lang="eng" name="second"/></Command>
            <Command cmd="second"><explanation lang="eng" name="duplicate"/></Command>
            <Command cmd="third"><explanation lang="eng" name="duplicate"/></Command>
        </Commands></ScriptStrings>"#,
        )?;
        assert_eq!(dict.resolve("second"), Some("second"));
        assert_eq!(dict.resolve("duplicate"), None);
        assert_eq!(dict.resolve("FIRST"), None);
        Ok(())
    }

    #[test]
    fn rejects_invalid_or_unbounded_inputs() {
        assert!(Dictionary::parse(b"<ScriptStrings/>").is_err());
        assert!(Dictionary::parse(b"<Other/>").is_err());
        assert!(Dictionary::parse(&vec![0; MAX_BYTES + 1]).is_err());
        assert!(
            Dictionary::parse(
                br#"<ScriptStrings><Commands><Command cmd=""/></Commands></ScriptStrings>"#
            )
            .is_err()
        );
        assert!(Dictionary::parse(br#"<!DOCTYPE ScriptStrings [<!ENTITY x "x">]><ScriptStrings><Commands><Command cmd="&x;"/></Commands></ScriptStrings>"#).is_err());
    }
}
