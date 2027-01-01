// SPDX-License-Identifier: MPL-2.0
//! LikeC record machine. Opcode references: minirop/lcsebody
//! caf76f22dd360e5188cb897d7ea8f4b6bf95ece5, bytecode notes and src/main.rs.
//! The public end_hantei.SNX and _okm.SNX patches use zero-based absolute
//! record targets, bank-tagged lvalues and a discard after system calls.
use super::*;
use Operand::{Bool, Int, Object, Ref};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Binary(u32),
    Negate,
    Compare(u32),
    Jump(usize),
    Branch {
        truth: bool,
        keep: bool,
        target: usize,
    },
    Assign,
    Pop,
    Read(u32, u32),
    Address(u32, u32),
    Change(i32),
    Label(u32),
    Marker(u32),
}

impl Op {
    pub(crate) fn parse(row: [u32; 3]) -> Option<Self> {
        Some(match row {
            [code @ 1..=5, 0, 0] => Self::Binary(code),
            [6, 0, 0] => Self::Negate,
            [7, kind @ 0..=5, 0] => Self::Compare(kind),
            [8, 0, to] => Self::Jump(to as usize),
            [code @ 9..=10, keep @ 0..=1, to] => Self::Branch {
                truth: code == 9,
                keep: keep != 0,
                target: to as usize,
            },
            [11, 0, 0] => Self::Assign,
            [12, 0, 0] => Self::Pop,
            [15, base, mode @ 0..=13] => Self::Read(base, mode),
            [16, base, mode @ 0..=13] => Self::Address(base, mode),
            [18, 0, 0] => Self::Change(1),
            [19, 0, 0] => Self::Change(-1),
            // Explicit labels are a separate per-file sequence. Branches
            // target the label record itself, then execution falls through.
            [20, id, 0] => Self::Label(id),
            [21, id, 0] => Self::Marker(id),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Address {
    pub(crate) bank: u8,
    pub(crate) index: u32,
}

impl Address {
    fn resolve(base: u32, mode: u32, index: Option<Operand>) -> Result<Self> {
        let offset = if mode & 1 != 0 {
            index.context("missing SNX array index")?.int()? as i32
        } else {
            0
        };
        let pos = base
            .checked_add_signed(offset)
            .context("invalid SNX array index")?;
        let addr = Self {
            bank: 3 + (mode / 2) as u8,
            index: pos,
        };
        addr.check()?;
        Ok(addr)
    }
    pub(crate) fn check(self) -> Result<()> {
        ensure!(
            (3..=9).contains(&self.bank) && self.index < 65536,
            "invalid SNX address {self:?}"
        );
        Ok(())
    }
    fn key(self) -> u32 {
        (u32::from(self.bank) << 16) | self.index
    }
    pub(crate) fn numeric(self) -> Result<()> {
        self.check()?;
        ensure!(
            matches!(self.bank, 3 | 9),
            "SNX expected integer register, got {self:?}"
        );
        Ok(())
    }
}

impl Operand {
    pub(super) fn int(self) -> Result<u32> {
        let (Int(value) | Object(value)) = self else {
            bail!("expected SNX integer, got {self:?}")
        };
        Ok(value)
    }
    fn truth(self) -> Result<bool> {
        match self {
            Bool(v) => Ok(v),
            Int(v) | Object(v) => Ok(v != 0),
            _ => bail!("invalid SNX condition {self:?}"),
        }
    }
    fn reference(self) -> Result<Address> {
        let Ref(addr) = self else {
            bail!("expected SNX lvalue, got {self:?}")
        };
        addr.check()?;
        Ok(addr)
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub(crate) struct Registers(pub(super) BTreeMap<u32, u32>);

impl Registers {
    const MAX: usize = 16384;
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(self.0.len() <= Self::MAX, "SNX register capacity");
        for (&key, &value) in &self.0 {
            ensure!(
                matches!(key >> 16, 3 | 9) || ((key >> 16) == 4 && value == 1),
                "invalid saved SNX register"
            );
        }
        Ok(())
    }
    pub(super) fn get(&self, a: Address) -> Result<Operand> {
        a.check()?;
        let value = self.0.get(&a.key()).copied().unwrap_or(0);
        match a.bank {
            3 | 9 => Ok(Int(value)),
            4 => Ok(Bool(value != 0)),
            // Resource slots belong to the client, never native pointers.
            6 => Ok(Object(a.index)),
            _ => bail!("unsupported SNX load from bank {}", a.bank),
        }
    }
    pub(super) fn can_write(&self, a: Address) -> Result<()> {
        a.check()?;
        ensure!(
            self.0.len() < Self::MAX || self.0.contains_key(&a.key()),
            "SNX register capacity"
        );
        Ok(())
    }
    pub(super) fn store(&mut self, a: Address, value: Operand) -> Result<()> {
        self.can_write(a)?;
        let value = match (a.bank, value) {
            (3 | 9, Int(v) | Object(v)) => v,
            (4, Bool(v)) => u32::from(v),
            (4, Int(v)) => u32::from(v == 1),
            _ => bail!("unsupported SNX assignment {a:?} <- {value:?}"),
        };
        if value == 0 {
            self.0.remove(&a.key());
        } else {
            self.0.insert(a.key(), value);
        }
        Ok(())
    }
}

impl State {
    pub(super) fn operate(&mut self, op: Op, script: &Script) -> Result<()> {
        let len = script.len();
        let n = self.stack.len();
        let get = |depth: usize| {
            self.stack
                .get(n.wrapping_sub(depth))
                .copied()
                .context("SNX operand underflow")
        };
        let target = |to: usize| -> Result<usize> {
            ensure!(to < len, "SNX branch target {to} outside {len} records");
            Ok(to)
        };
        let mut next = self.pc + 1;
        let (pop, push) = match op {
            Op::Binary(code) => {
                let (l, r) = (get(2)?.int()? as i32, get(1)?.int()? as i32);
                let out = match code {
                    1 => l.wrapping_add(r),
                    2 => l.wrapping_sub(r),
                    3 => l.wrapping_mul(r),
                    4 => l.checked_div(r).context("SNX invalid division")?,
                    5 => l.checked_rem(r).context("SNX invalid remainder")?,
                    _ => bail!("invalid binary opcode"),
                };
                (2, Some(Int(out as u32)))
            }
            Op::Negate => (1, Some(Int(get(1)?.int()?.wrapping_neg()))),
            Op::Compare(k) => {
                let (l, r) = match (get(2)?, get(1)?) {
                    (Int(l) | Object(l), Int(r) | Object(r)) => (l as i32, r as i32),
                    (Bool(l), Bool(r)) if k < 2 => (l as i32, r as i32),
                    (a, b) => bail!("unsupported SNX comparison {a:?}, {b:?}"),
                };
                let v = match k {
                    0 => l == r,
                    1 => l != r,
                    2 => l < r,
                    3 => l <= r,
                    4 => l > r,
                    5 => l >= r,
                    _ => bail!("invalid comparison"),
                };
                (2, Some(Bool(v)))
            }
            Op::Jump(to) => {
                next = target(to)?;
                (0, None)
            }
            Op::Branch {
                truth,
                keep,
                target: to,
            } => {
                let to = target(to)?;
                let taken = get(1)?.truth()? == truth;
                if taken {
                    next = to;
                }
                (1, (taken && keep).then_some(Bool(truth)))
            }
            Op::Assign => {
                let dest = get(2)?.reference()?;
                if dest.bank == 5 {
                    let Operand::Str(source) = get(1)? else {
                        bail!("expected SNX string assignment")
                    };
                    self.strings
                        .store(dest.index, script, source, &self.stack[..n - 2])?;
                } else {
                    self.regs.store(dest, get(1)?)?;
                }
                (2, Some(Int(1)))
            }
            Op::Pop => {
                get(1)?;
                (1, None)
            }
            Op::Read(base, mode) | Op::Address(base, mode) => {
                let a = Address::resolve(base, mode, self.stack.last().copied())?;
                let constant = script
                    .memory
                    .as_ref()
                    .map(|m| m.constant(a))
                    .transpose()?
                    .flatten();
                let value = match (op, constant) {
                    (Op::Read(..), Some(v)) => v,
                    (Op::Read(..), None) if a.bank == 5 => self.strings.get(a.index)?,
                    (Op::Read(..), None) => self.regs.get(a)?,
                    (_, Some(_)) => bail!("SNX reference to constant bank"),
                    _ => Ref(a),
                };
                ((mode & 1) as usize, Some(value))
            }
            Op::Change(delta) => {
                let a = get(1)?.reference()?;
                a.numeric()?;
                let new = Int(self.regs.get(a)?.int()?.wrapping_add_signed(delta));
                self.regs.store(a, new)?;
                (1, Some(new))
            }
            Op::Label(id) => {
                self.label = Some(id);
                (0, None)
            }
            Op::Marker(id) => {
                self.marker = Some(id);
                (0, None)
            }
        };
        ensure!(
            n - pop + usize::from(push.is_some()) <= MAX_STACK,
            "SNX stack overflow"
        );
        self.stack.truncate(n - pop);
        self.stack.extend(push);
        self.pc = next;
        Ok(())
    }
}
