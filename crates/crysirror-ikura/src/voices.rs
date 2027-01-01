// SPDX-License-Identifier: MPL-2.0
//! Voice groups declared by D7, selected by inline text command 13.
//! See ISF.md for the evidence and limitations of the EF layout.
use super::*;

type Groups = BTreeMap<i32, Vec<String>>;

#[derive(Serialize, Deserialize)]
pub(crate) struct Voices {
    primary: u8,
    collections: u8,
    muted: u8,
    editor: Option<(u8, u8)>,
    // The host checkpoint retains these layers. Closing on the first
    // restored tick must remove them even without an intervening redraw.
    #[serde(default)]
    drawn: bool,
}

impl Voices {
    pub fn new(selector: u8, primary: u32, collections: u32, groups: &Groups) -> Result<Self> {
        // Only accept the layout corroborated by the option screen, D7
        // registrations and speaker prefixes in the dialogue stream.
        let mut prefixes = std::collections::BTreeSet::new();
        ensure!(
            (selector, primary, collections) == (7, 5, 2)
                && groups.len() == 7
                && (0..7).all(|i| groups.get(&i).is_some_and(|names| names.len()
                    == if i < 5 { 1 } else { 7 }
                    && names.iter().all(|name| name.len() == 3
                        && name.bytes().all(|b| b.is_ascii_alphanumeric())
                        && prefixes.insert(name.to_ascii_uppercase())))),
            "unsupported YUKI EF selector {selector:#04x} with fields {primary:#x}, {collections:#x} or mismatched D7 groups"
        );
        Ok(Self {
            primary: primary as u8,
            collections: collections as u8,
            muted: 0,
            editor: None,
            drawn: false,
        })
    }

    pub fn checked(&self, groups: &Groups) -> bool {
        Self::new(7, self.primary.into(), self.collections.into(), groups).is_ok()
            && self.muted < 128
            && match self.editor {
                Some((focus, mask)) => focus < 9 && mask < 128,
                None => !self.drawn,
            }
    }

    pub fn muted(&self, groups: &Groups, asset: &str) -> bool {
        let file = asset.rsplit('/').next().unwrap_or(asset);
        let stem = file.split('.').next().unwrap_or(file);
        // Intermission voices put the registered prefix after an underscore.
        let key = stem.rsplit('_').next().unwrap_or(stem);
        groups.iter().any(|(&slot, names)| {
            (0..7).contains(&slot)
                && self.muted & (1 << slot) != 0
                && names.iter().any(|name| {
                    key.get(..name.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(name))
                })
        })
    }

    pub fn open(&mut self) {
        self.editor = Some((0, self.muted));
        self.drawn = false;
    }

    pub fn poll(
        &mut self,
        groups: &Groups,
        id: ClientId,
        h: &mut dyn HostServices,
        input: InputFrame,
        keys: u64,
    ) -> Result<bool> {
        let Some((mut focus, mut mask)) = self.editor else {
            return Ok(false);
        };
        ensure!(
            self.primary == 5 && self.collections == 2 && focus < 9,
            "invalid voice settings"
        );
        let n = self.primary + self.collections;
        let previous = (focus, mask);
        let clicked = keys & buttons::MOUSE_LEFT != 0
            && (80..560).contains(&input.pointer_x)
            && (75..390).contains(&input.pointer_y);
        if keys & buttons::UP != 0 {
            focus = (focus + n + 1) % (n + 2)
        }
        if keys & (buttons::DOWN | buttons::TAB) != 0 {
            focus = (focus + 1) % (n + 2)
        }
        if clicked {
            focus = ((input.pointer_y - 75) / 35) as u8
        }
        let activate = clicked || keys & (buttons::ENTER | buttons::SPACE) != 0;
        let cancel = keys & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        if cancel || (activate && focus >= n) {
            if !cancel && focus == n {
                self.muted = mask
            }
            self.editor = None;
            if self.drawn {
                let ops = (10040..10060)
                    .map(|k| json!({"op":"remove","id":k}))
                    .collect::<Vec<_>>();
                h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
            }
            self.drawn = false;
            return Ok(true);
        }
        if activate {
            mask ^= 1 << focus
        }
        self.editor = Some((focus, mask));
        if !self.drawn || previous != (focus, mask) {
            let mut ops = vec![];
            let mut put = |rect: [i32; 4], paint: Value| {
                let k = 10040 + ops.len();
                ops.push(json!({"op":"put","layer":{"id":k,"order":[10000,k],"rect":rect,"paint":paint}}));
            };
            let text = |s: &str| json!({"kind":"text","font":"default","size":18,"text":s,"color":[255,255,255,255]});
            put(
                [68, 26, 504, 378],
                json!({"kind":"solid","color":[24,27,39,250]}),
            );
            put([92, 41, 450, 28], text("Voice playback by character"));
            for row in 0..n + 2 {
                let label = if row == n {
                    "OK".to_owned()
                } else if row == n + 1 {
                    "Cancel".to_owned()
                } else {
                    let aliases = groups.get(&i32::from(row)).context("missing voice group")?;
                    let kind = if row < self.primary {
                        "Character"
                    } else {
                        "Group"
                    };
                    let value = if mask & (1 << row) == 0 { "On" } else { "Off" };
                    format!("{value}    {kind}    {}", aliases.join(" "))
                };
                let y = 75 + 35 * i32::from(row);
                let color = if row == focus {
                    [38, 93, 183, 255]
                } else {
                    [50, 53, 69, 255]
                };
                put([80, y, 480, 33], json!({"kind":"solid","color":color}));
                put([92, y + 5, 464, 28], text(&label));
            }
            h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
            self.drawn = true;
        }
        Ok(true)
    }
}
