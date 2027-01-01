// SPDX-License-Identifier: MPL-2.0
//! ISF name banks (0042AD50) and modal operations (004344F0..00434BE6).
//! Logical edit contents survive snapshots. The presenter handle never does.
use super::*;
use crysirror_core::service::{TextInputSessionHandle, TextInputSessionSpec};

#[derive(Serialize, Deserialize, Default)]
struct Bank {
    capacity: usize,
    slots: BTreeMap<u8, String>,
}
#[derive(Serialize, Deserialize)]
enum Modal {
    Export(String),
    Message {
        target: u16,
        prompt: String,
        mode: u8,
    },
    Edit {
        bank: u8,
        slot: u8,
        value: String,
        invalid: bool,
    },
}
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Dialogs {
    pub export_result: Option<i32>,
    banks: BTreeMap<u8, Bank>,
    modal: Option<Modal>,
    focus: usize,
    #[serde(skip)]
    handle: Option<TextInputSessionHandle>,
    #[serde(skip)]
    published: usize,
    #[serde(skip)]
    retired: Option<TextInputSessionHandle>,
    #[serde(skip)]
    preedit: Arc<String>,
}

type Button = (&'static str, i32);
fn choices(mode: u8) -> &'static [Button] {
    // The second dispatch table maps Win32 dialog result IDs into ISF.
    match mode {
        1 => &[("OK", 0), ("Cancel", 1)],
        2 => &[("Yes", 2), ("No", 3)],
        3 => &[("Yes", 2), ("No", 3), ("Cancel", 1)],
        4 => &[("Retry", 4), ("Cancel", 1)],
        5 => &[("Abort", 5), ("Retry", 4), ("Ignore", 6)],
        _ => &[("OK", 0)],
    }
}
fn full_width(s: &str, limit: usize) -> bool {
    let (bytes, _, bad) = encoding_rs::SHIFT_JIS.encode(s);
    !bad && !s.trim_matches('　').is_empty()
        && bytes.len() <= limit
        && bytes
            .chunks(2)
            .all(|p| p.len() == 2 && matches!(p[0],0x81..=0x9f|0xe0..=0xfc))
}
fn button_x(n: usize, i: usize) -> i32 {
    320 - (n as i32 * 136) / 2 + i as i32 * 136
}
fn panel(h: &mut dyn HostServices, id: ClientId, ops: Vec<Value>) -> Result<()> {
    if !ops.is_empty() {
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
    }
    Ok(())
}
impl Dialogs {
    pub fn export(&mut self, text: String) {
        self.focus = 0;
        self.export_result = None;
        self.modal = Some(Modal::Export(text));
    }
    pub fn start(
        &mut self,
        vm: &mut Machine,
        code: u8,
        a: &mut Args<'_>,
    ) -> Result<Option<VmYield>> {
        match code {
            0x24 => {
                let bank = a.byte()?;
                ensure!(bank < 5, "invalid ISF name window");
                let capacity = usize::from(a.byte()?) * 2;
                ensure!((2..=254).contains(&capacity), "invalid ISF name length");
                self.banks.insert(
                    bank,
                    Bank {
                        capacity,
                        ..Bank::default()
                    },
                );
                return Ok(None);
            }
            0xb1 => {
                let source = a.byte()?;
                let index = a.byte()?;
                let dest = a.byte()?;
                let slot = a.byte()?;
                let mut value = self
                    .banks
                    .get(&source)
                    .context("missing source name bank")?
                    .slots
                    .get(&index)
                    .cloned()
                    .unwrap_or_default();
                let bank = self
                    .banks
                    .get_mut(&dest)
                    .context("missing destination name bank")?;
                while value.chars().count() * 2 > bank.capacity {
                    value.pop();
                }
                bank.slots.insert(slot, value);
                return Ok(None);
            }
            0xb0 => {
                let bank = a.byte()?;
                let slot = a.byte()?;
                let value = self
                    .banks
                    .get(&bank)
                    .context("missing name bank")?
                    .slots
                    .get(&slot)
                    .cloned()
                    .unwrap_or_default();
                self.modal = Some(Modal::Edit {
                    bank,
                    slot,
                    value,
                    invalid: false,
                });
            }
            0xb3 => {
                let target =
                    u16::try_from(vm.value(a)?).context("invalid dialog result register")?;
                let n =
                    a.0.iter()
                        .position(|b| matches!(*b, 0 | 13))
                        .context("unterminated dialog")?;
                ensure!(n <= 255, "dialog too long");
                let prompt = sjis(a.take(n)?)?.replace("\\n", "\n");
                a.byte()?;
                self.modal = Some(Modal::Message {
                    target,
                    prompt,
                    mode: a.byte()?,
                });
            }
            _ => bail!("unsupported dialog {code:#x}"),
        }
        self.focus = 0;
        Ok(Some(VmYield::BudgetExhausted))
    }
    pub fn retire(&mut self, old: &mut Self) {
        self.retired = old.handle.take().or(old.retired.take());
    }
    pub fn release(&mut self, id: ClientId, h: &mut dyn HostServices) -> Result<()> {
        if let Some(handle) = self.handle.take() {
            h.release_text_input_session(id, handle)?;
        }
        Ok(())
    }
    pub fn poll(
        &mut self,
        id: ClientId,
        h: &mut dyn HostServices,
        vm: &mut Machine,
        input: InputFrame,
        keys: u64,
    ) -> Result<bool> {
        if let Some(handle) = self.retired.take() {
            let _ = h.release_text_input_session(id, handle);
        }
        let Some(modal) = self.modal.as_mut() else {
            return Ok(false);
        };
        let mut changed = self.published == 0;
        let mut prompt;
        let mut composing = false;
        let options: &[Button] = match modal {
            Modal::Export(text) => {
                prompt = text.clone();
                &[("Save BMP", 0), ("Background", 2), ("Cancel", 1)]
            }
            Modal::Message {
                prompt: text, mode, ..
            } => {
                prompt = text.clone();
                choices(*mode)
            }
            Modal::Edit { value, invalid, .. } => {
                let handle = if let Some(handle) = self.handle {
                    handle
                } else {
                    let handle = h.open_text_input_session(
                        id,
                        TextInputSessionSpec {
                            capture: true,
                            cursor_area: Some([104, 198, 432, 32]),
                            max_committed_bytes: 1024,
                            ..Default::default()
                        },
                    )?;
                    self.handle = Some(handle);
                    handle
                };
                let info = h.text_input_session_info(id, handle)?;
                composing = !info.preedit.is_empty();
                if self.preedit != info.preedit {
                    changed = true;
                    self.preedit = info.preedit.clone();
                }
                let committed = h.take_text_input_committed(id, handle)?;
                if !committed.is_empty() {
                    for ch in committed.chars().filter(|c| !c.is_control()) {
                        if value.len() + ch.len_utf8() <= 1024 {
                            value.push(ch)
                        }
                    }
                    *invalid = false;
                    changed = true;
                }
                if !composing && keys & buttons::BACKSPACE != 0 {
                    value.pop();
                    *invalid = false;
                    changed = true;
                }
                prompt = format!("Name\n{value}{}", info.preedit);
                if *invalid {
                    prompt.push_str("\nEnter a full-width name within the limit.")
                }
                choices(1)
            }
        };
        if keys & (buttons::LEFT | buttons::RIGHT | buttons::TAB) != 0 {
            let d = if keys & buttons::LEFT != 0 {
                options.len() - 1
            } else {
                1
            };
            self.focus = (self.focus % options.len() + d) % options.len();
            changed = true;
        }
        let select = if composing {
            None
        } else if keys & buttons::ENTER != 0 {
            options.get(self.focus)
        } else if keys & buttons::ESCAPE != 0 {
            options.iter().find(|(_, v)| *v == 1 || options.len() == 1)
        } else if keys & buttons::MOUSE_LEFT != 0 && (290..334).contains(&input.pointer_y) {
            options.iter().enumerate().find_map(|(i, b)| {
                let x = button_x(options.len(), i);
                (x..x + 128).contains(&input.pointer_x).then_some(b)
            })
        } else {
            None
        };
        if let Some(&(_, result)) = select {
            let close = match modal {
                Modal::Export(_) => {
                    self.export_result = Some(result);
                    true
                }
                Modal::Message { target, .. } => {
                    vm.set(*target, result);
                    true
                }
                Modal::Edit {
                    bank,
                    slot,
                    value,
                    invalid,
                } => {
                    let b = self.banks.get_mut(bank).context("invalid edit bank")?;
                    if result == 1 {
                        true
                    } else if full_width(value, b.capacity) {
                        b.slots.insert(*slot, value.clone());
                        true
                    } else {
                        *invalid = true;
                        changed = true;
                        prompt = format!(
                            "Name\n{value}\nUse 1–{} full-width characters.",
                            b.capacity / 2
                        );
                        false
                    }
                }
            };
            if close {
                self.release(id, h)?;
                panel(
                    h,
                    id,
                    (0..self.published)
                        .map(|n| json!({"op":"remove","id":10000+n}))
                        .collect(),
                )?;
                self.preedit = Default::default();
                self.published = 0;
                self.modal = None;
                return Ok(false);
            }
        }
        if changed {
            let mut ops = vec![];
            let mut add = |rect: [i32; 4], paint: Value| {
                let k = 10000 + ops.len();
                ops.push(json!({"op":"put","layer":{"id":k,"order":[10000,k],"rect":rect,"paint":paint}}))
            };
            let text = |s: &str| json!({"kind":"text","text":s,"font":"default","size":18,"color":[255,255,255,255]});
            add(
                [80, 132, 480, 222],
                json!({"kind":"solid","color":[24,27,39,250]}),
            );
            add([104, 155, 432, 125], text(&prompt));
            for (i, (title, _)) in options.iter().enumerate() {
                let x = button_x(options.len(), i);
                let color = if i == self.focus {
                    [38, 93, 183, 255]
                } else {
                    [65, 69, 78, 255]
                };
                add([x, 290, 128, 44], json!({"kind":"solid","color":color}));
                add([x + 22, 300, 104, 32], text(title));
            }
            self.published = ops.len();
            panel(h, id, ops)?;
        }
        Ok(true)
    }
}
