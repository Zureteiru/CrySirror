// SPDX-License-Identifier: MPL-2.0
use crate::script::{Choice, Message};
use crysirror_core::service::{InputFrame, buttons};
use serde_json::{Value, json};

type Rect = [i32; 4];
pub(super) fn layer(id: u32, rect: Rect, paint: Value) -> Value {
    json!({"op":"put","layer":{"id":id,"order":[id,0],"rect":rect,"paint":paint}})
}
fn label(id: u32, r: Rect, size: i32, text: &str) -> Value {
    layer(
        id,
        r,
        json!({"kind":"text","font":"default","size":size,"text":text,"color":[255,255,255,255]}),
    )
}
fn panel(id: u32, r: Rect, active: bool) -> Value {
    let color = if active {
        [48, 100, 154, 245]
    } else {
        [12, 22, 36, 228]
    };
    layer(id, r, json!({"kind":"solid","color":color}))
}
const UI: u32 = 10000;
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Layout {
    pub width: i32,
    pub height: i32,
    pub window: Option<[i32; 2]>,
    pub origin: Option<[i32; 2]>,
    pub visible: usize,
    pub color: Option<[u8; 4]>,
    pub lines: Option<i32>,
    pub indent: i32,
    pub inset: Option<[i32; 2]>,
}
impl Layout {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (0..=8192).contains(&self.indent)
                && self.lines.is_none_or(|n| (1..=100).contains(&n))
                && self
                    .inset
                    .into_iter()
                    .flatten()
                    .all(|v| (0..=8192).contains(&v)),
            "invalid message layout"
        );
        Ok(())
    }
    pub fn clear(&mut self, ops: &mut Vec<Value>) {
        for i in 0..self.visible {
            ops.push(json!({"op":"remove","id":UI+i as u32}));
        }
        self.visible = 0;
    }
    pub fn message(&mut self, msg: &Message, ops: &mut Vec<Value>) {
        self.clear(ops);
        let (w, h) = (self.width, self.height);

        let [mw, mh] = self.window.unwrap_or([w * 9 / 10, h / 4]);
        let [x, y] = self.origin.unwrap_or([(w - mw) / 2, h - mh - h / 24]);
        ops.push(panel(UI, [x, y, mw, mh], false));
        let size = self.lines.map_or((h / 28).max(12), |lines| {
            (mh * 2 / (3 * lines + 1)).clamp(8, 256)
        });
        let [left, margin] = self.inset.unwrap_or([size, size / 2]);
        let mut top = y + margin;
        let start = ops.len();
        if !msg.speaker.is_empty() {
            ops.push(label(
                UI + 1,
                [x + size, top, (mw - size * 2).max(1), size * 3 / 2],
                size,
                &msg.speaker,
            ));
            top += size * 3 / 2;
        }
        let id = if msg.speaker.is_empty() {
            UI + 1
        } else {
            UI + 2
        };
        ops.push(label(
            id,
            [
                x + left + self.indent,
                top,
                (mw - left - size - self.indent).max(1),
                (y + mh - top).max(1),
            ],
            size,
            &msg.text,
        ));
        if let Some(color) = self.color {
            for op in &mut ops[start..] {
                op["layer"]["paint"]["color"] = json!(color)
            }
        }
        self.visible = (id - UI + 1) as usize;
    }
    fn choice_rect(&self, i: usize, n: usize) -> Rect {
        let h = self.height / 12;
        [
            self.width / 6,
            (self.height - h * n as i32) / 2 + i as i32 * h,
            self.width * 2 / 3,
            h - 4,
        ]
    }
    pub fn choices(&mut self, items: &[Choice], focus: usize, ops: &mut Vec<Value>) {
        self.clear(ops);
        let n = items.len().min(10);
        let start = focus.saturating_sub(5).min(items.len() - n);
        for (i, item) in items[start..start + n].iter().enumerate() {
            let [x, y, w, h] = self.choice_rect(i, n);
            let id = UI + 2 * i as u32;
            ops.push(panel(id, [x, y, w, h], i + start == focus));
            ops.push(label(
                id + 1,
                [x + h / 2, y + h / 6, w - h, h],
                h / 2,
                &item.caption,
            ));
        }
        self.visible = n * 2;
    }
    pub fn choose(&self, len: usize, focus: &mut usize, input: InputFrame) -> Option<usize> {
        let pressed = input.buttons_pressed;
        if pressed & buttons::MOUSE_LEFT != 0 {
            let n = len.min(10);
            let start = focus.saturating_sub(5).min(len - n);
            return (0..n)
                .find(|&i| {
                    let [x, y, w, h] = self.choice_rect(i, n);
                    (x..x + w).contains(&input.pointer_x) && (y..y + h).contains(&input.pointer_y)
                })
                .map(|i| i + start);
        }
        if pressed & buttons::UP != 0 {
            *focus = (*focus + len - 1) % len
        }
        if pressed & buttons::DOWN != 0 {
            *focus = (*focus + 1) % len
        }
        (pressed & (buttons::ENTER | buttons::SPACE) != 0).then_some(*focus)
    }
}
