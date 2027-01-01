// SPDX-License-Identifier: MPL-2.0
//! Script-defined options. Item identity is local to its parent group.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Options(BTreeMap<u8, Tab>);

#[derive(Serialize, Deserialize)]
struct Tab {
    name: String,
    groups: BTreeMap<u8, Group>,
}
#[derive(Serialize, Deserialize)]
struct Group {
    name: String,
    controls: BTreeMap<u8, Control>,
}
#[derive(Serialize, Deserialize)]
struct Control {
    enabled: bool,
    label: String,
    binding: u16,
    kind: Kind,
}

#[derive(Serialize, Deserialize)]
enum Kind {
    Radio,
    Toggle,
    Slider {
        orientation: u8,
        ends: [String; 2],
        steps: u8,
        range: [i32; 2],
        initial: i16,
        mode: u8,
        key: u16,
    },
}

fn string(a: &mut Args<'_>) -> Result<String> {
    let len =
        a.0.iter()
            .position(|&b| b == 0)
            .context("unterminated option label")?;
    ensure!(len <= 32, "option label too long");
    let label = sjis(a.take(len)?)?;
    a.byte()?;
    Ok(label)
}

impl Options {
    pub fn define(&mut self, vm: &mut Machine, op: u8, a: &mut Args<'_>) -> Result<()> {
        let tab = a.byte()?;
        if tab >= 5 {
            return Ok(());
        }
        if op == 0xe0 {
            self.0.insert(
                tab,
                Tab {
                    name: string(a)?,
                    groups: BTreeMap::new(),
                },
            );
            return Ok(());
        }
        let n = a.byte()?;
        let Some(t) = self.0.get_mut(&tab) else {
            return Ok(());
        };
        if n >= 6 {
            return Ok(());
        }
        if op == 0xe1 {
            t.groups.insert(
                n,
                Group {
                    name: string(a)?,
                    controls: BTreeMap::new(),
                },
            );
            return Ok(());
        }
        let index = a.byte()?;
        let Some(group) = t.groups.get_mut(&n) else {
            return Ok(());
        };
        if matches!(op, 0xe7 | 0xe8) {
            if let Some(c) = group.controls.get_mut(&index) {
                c.enabled = op == 0xe8
            }
            return Ok(());
        }
        let (label, binding, kind) = if op == 0xe4 {
            let orientation = a.byte()?;
            let label = string(a)?;
            let ends = [string(a)?, string(a)?];
            let steps = a.byte()?;
            let range = [vm.value(a)?, vm.value(a)?];
            let initial = vm.value(a)? as i16;
            let mode = a.byte()?;
            let key = a.word()?;
            let binding = a.word()?;
            // The Windows handler sign-extends the low word at 00435307.
            vm.set(binding, i32::from(initial));
            (
                label,
                binding,
                Kind::Slider {
                    orientation,
                    ends,
                    steps,
                    range,
                    initial,
                    mode,
                    key,
                },
            )
        } else {
            let binding = a.word()?;
            (
                string(a)?,
                binding,
                if op == 0xe2 {
                    Kind::Radio
                } else {
                    Kind::Toggle
                },
            )
        };
        group.controls.insert(
            index,
            Control {
                enabled: true,
                label,
                binding,
                kind,
            },
        );
        Ok(())
    }
}
