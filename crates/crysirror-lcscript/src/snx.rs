// SPDX-License-Identifier: MPL-2.0
//! Plain SNX wire format. Reference: cqjjjzr/LCSELocalizationTools,
//! 432ee5db025909914223517c924eb293bd2c3172, LCSESNXUtility raw/ and
//! parsed/. LikeC variants follow tsuku4/scenario-extractor
//! 3420f8c9ddab443a01cd15dd1f412ab105698c6d (lcse/README.md) and
//! ryutasu/YumeTrans 19f7b34b267c8316873a1dcd9d61de40a7730077
//! (galtl/engines/lcse/snx.py). The string operand points to the length word, not to the bytes.
use crate::cpu::{Address, Op};
use anyhow::{Context, Result, ensure};
use crysirror_tasks::Cancellation;
use serde::{Deserialize, Serialize};

pub const MAX_SCRIPT: usize = 8 << 20;
const MAX_STRINGS: usize = 131_072;
const MAX_STRING: usize = 16 << 10;
pub(crate) const MAX_STACK: usize = 1024;
const WIDTH: usize = 12;
const HEADER: usize = 8;

fn word(bytes: &[u8]) -> usize {
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize
}

/// Classify a header without reading any strings on the launcher thread.
pub fn valid_size(header: &[u8], len: u64) -> bool {
    if header.len() < HEADER || len > MAX_SCRIPT as u64 {
        return false;
    }
    let n = word(header);
    n > 0 && HEADER as u64 + n as u64 * WIDTH as u64 + word(&header[4..]) as u64 == len
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Instruction {
    Core(Op),
    End,
    Return,
    Load { call: bool },
    Timer { skippable: bool },
    Push(Operand),
    Layer(u32),
    Capacity(u32),
    Sound(u32),
    Progress(u32),
    Hud(u32),
    Dialogue(u32),
    Movie(u32),
    Steps,
    TextStyle(u32),
    StringOp(u32),
    GraphicsEffect,
    Title,
    EffectWait,
    SequenceWait,
    MainMask,
    Mask,
    Grid(u32),
    Background,
    Font,
    Text,
    Dialog,
    Choice,
    MenuEntry,
    Unknown([u32; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Operand {
    Int(u32),
    Str(u32),
    Bool(bool),
    Object(u32),
    Ref(Address),
    Discard,
}

#[derive(Default, Serialize)]
pub(crate) struct Inventory {
    core: u32,
    transfers: u32,
    timers: u32,
    sound: u32,
    progress: u32,
    hud: u32,
    dialogue: u32,
    movie: u32,
    strings: u32,
    booleans: u32,
    integers: u32,
    references: u32,
    graphics: u32,
    backgrounds: u32,
    fonts: u32,
    messages: u32,
    dialogs: u32,
    choices: u32,
    menu_entries: u32,
    unknown: u32,
}

impl Instruction {
    fn parse(row: &[u8]) -> Self {
        let fields = [
            word(row) as u32,
            word(&row[4..]) as u32,
            word(&row[8..]) as u32,
        ];
        if let Some(op) = Op::parse(fields) {
            return Self::Core(op);
        }
        match fields {
            [0, 0, 0] | [13, 1, 0] => Self::End,
            [14, 0, 0] | [13, 2, 0] => Self::Return,
            [13, s @ 10..=11, 0] => Self::Load { call: s == 11 },
            [13, s @ 14..=15, 0] => Self::Timer { skippable: s == 15 },
            [17, 1, n @ 0..=1] => Self::Push(Operand::Bool(n != 0)),
            [0x11, 0, value] => Self::Push(Operand::Int(value)),
            [0x11, 2, offset] => Self::Push(Operand::Str(offset)),
            [13, op @ (16 | 17), 0] => Self::Capacity(op),
            [13, op @ (20..=23 | 61 | 106 | 111), 0] => Self::Layer(op),
            [13, op @ (45..=51 | 62..=67 | 74 | 119 | 125 | 131 | 132), 0] => Self::Sound(op),
            [13, op @ (29 | 31..=43 | 52 | 75 | 128 | 129), 0] => Self::TextStyle(op),
            [13, op @ (105 | 115 | 116 | 123), 0] => Self::StringOp(op),
            [13, op @ (91 | 92 | 94..=100 | 126), 0] => Self::Progress(op),
            [13, op @ (54..=59 | 87 | 88), 0] => Self::Hud(op),
            [
                13,
                op @ (60 | 73 | 76 | 80..=86 | 89 | 90 | 112 | 114 | 121),
                0,
            ] => Self::Dialogue(op),
            [13, op @ (101 | 104), 0] => Self::Movie(op),
            [13, 27, 0] => Self::Steps,
            [13, 12, 0] => Self::Title,
            [13, 13, 0] => Self::EffectWait,
            [13, 134, 0] => Self::SequenceWait,
            [13, 135, 0] => Self::MainMask,
            [13, 19, 0] => Self::Mask,
            [13, 26, 0] => Self::GraphicsEffect,
            [13, op @ (68..=71 | 107..=110), 0] => Self::Grid(op),
            [0x0d, 18, 0] => Self::Background,
            [0x0d, 30, 0] => Self::Font,
            [0x0d, 77, 0] => Self::Dialog,
            [0x0d, 93, 0] => Self::MenuEntry,
            [0x0d, 0x2c, 0] => Self::Text,
            [0x0d, 0x4f, 0] => Self::Choice,
            other => Self::Unknown(other),
        }
    }
}

struct StringRecord {
    offset: u32,
    length: u16,
}

pub(crate) struct Script {
    pub(super) memory: Option<crate::memory::Memory>,
    data: Vec<u8>,
    table: usize,
    starts: Vec<StringRecord>,
    pub(crate) fingerprint: [u8; 32],
    pub(crate) counts: Inventory,
}

impl Script {
    pub(crate) fn read(data: Vec<u8>, cancel: &Cancellation) -> Result<Self> {
        ensure!(
            valid_size(&data, data.len() as u64),
            "invalid SNX body length"
        );
        let table = HEADER + WIDTH * word(&data);
        let mut starts = Vec::new();
        let mut at = table;
        while at < data.len() {
            cancel.check()?;
            ensure!(starts.len() < MAX_STRINGS, "SNX string count limit");
            ensure!(data.len() - at >= 4, "truncated SNX string length");
            let len = word(&data[at..]);
            ensure!(
                len > 0 && len <= MAX_STRING && len <= data.len() - at - 4,
                "invalid SNX string size {len}"
            );
            let content = &data[at + 4..at + 4 + len];
            let end = content
                .iter()
                .position(|&b| b == 0)
                .context("unterminated SNX string")?;
            starts.push(StringRecord {
                offset: (at - table) as u32,
                length: end as u16,
            });
            at += 4 + len;
        }
        let fingerprint = *blake3::hash(&data).as_bytes();
        let mut script = Self {
            memory: None,
            data,
            table,
            starts,
            fingerprint,
            counts: Inventory::default(),
        };
        for pc in 0..script.len() {
            if pc % 1024 == 0 {
                cancel.check()?;
            }
            match script.instruction(pc) {
                Instruction::Push(Operand::Int(_)) => script.counts.integers += 1,
                Instruction::Push(Operand::Str(offset)) => {
                    script
                        .raw_string(offset)
                        .with_context(|| format!("SNX record {pc}"))?;
                    script.counts.references += 1;
                }
                Instruction::Push(Operand::Bool(_)) => script.counts.booleans += 1,
                Instruction::Push(_) => unreachable!(),
                Instruction::Core(_) => script.counts.core += 1,
                Instruction::Load { .. } | Instruction::End | Instruction::Return => {
                    script.counts.transfers += 1
                }
                Instruction::Timer { .. } | Instruction::EffectWait | Instruction::SequenceWait => {
                    script.counts.timers += 1
                }
                Instruction::StringOp(_) => script.counts.strings += 1,
                Instruction::Hud(_) => script.counts.hud += 1,
                Instruction::Dialogue(_) => script.counts.dialogue += 1,
                Instruction::Movie(_) => script.counts.movie += 1,
                Instruction::Steps => script.counts.graphics += 1,
                Instruction::Progress(_) => script.counts.progress += 1,
                Instruction::Sound(_) => script.counts.sound += 1,
                Instruction::Text => script.counts.messages += 1,
                Instruction::Choice => script.counts.choices += 1,
                Instruction::Unknown(_) => script.counts.unknown += 1,
                Instruction::MenuEntry => script.counts.menu_entries += 1,
                Instruction::Dialog => script.counts.dialogs += 1,
                Instruction::TextStyle(_) | Instruction::Font => script.counts.fonts += 1,
                Instruction::Capacity(_)
                | Instruction::Title
                | Instruction::MainMask
                | Instruction::Mask
                | Instruction::Layer(..)
                | Instruction::Grid(..)
                | Instruction::GraphicsEffect => script.counts.graphics += 1,
                Instruction::Background => script.counts.backgrounds += 1,
            }
        }
        Ok(script)
    }

    pub(crate) fn len(&self) -> usize {
        (self.table - HEADER) / WIDTH
    }
    pub(crate) fn instruction(&self, pc: usize) -> Instruction {
        Instruction::parse(&self.data[HEADER + pc * WIDTH..self.table])
    }
    fn record(&self, offset: u32) -> Result<&StringRecord> {
        self.starts
            .binary_search_by_key(&offset, |r| r.offset)
            .map(|i| &self.starts[i])
            .map_err(|_| anyhow::anyhow!("SNX reference {offset:#x} is not a string boundary"))
    }
    // Message interpolation carries little-endian words containing zeros.
    // Only SYS 44 consumes the whole length-prefixed payload.
    pub(super) fn message_bytes(&self, offset: u32) -> Result<&[u8]> {
        self.record(offset)?;
        let at = self.table + offset as usize;
        let len = word(&self.data[at..]);
        Ok(&self.data[at + 4..at + 4 + len])
    }
    pub(crate) fn raw_string(&self, offset: u32) -> Result<&[u8]> {
        if offset & (1 << 31) != 0 {
            return self
                .memory
                .as_ref()
                .context("missing NECEMEM string bank")?
                .string(offset);
        }
        let item = self.record(offset)?;
        let start = self.table + offset as usize + 4;
        Ok(&self.data[start..start + item.length as usize])
    }
}
