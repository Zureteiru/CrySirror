// SPDX-License-Identifier: MPL-2.0
//! Layer commands for an adapter that describes its whole screen each frame.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The screen as the scene has it: the last "put" of each layer.
#[derive(Default)]
pub struct ShownLayers(BTreeMap<u64, Value>);

impl ShownLayers {
    /// The commands that turn the shown layers into `frame`, the commands that
    /// make the whole screen. A layer that stays the same is not sent again:
    /// most frames change a few layers only, and the scene and the renderer
    /// keep what they made for the others.
    pub fn changes(&mut self, frame: Vec<Value>) -> Vec<Value> {
        let id_of = |op: &Value| if op["op"] == "put" { op["layer"]["id"].as_u64() } else { None };
        let live: BTreeSet<u64> = frame.iter().filter_map(id_of).collect();
        let shown = std::mem::take(&mut self.0);
        let gone: BTreeSet<u64> = shown.keys().filter(|id| !live.contains(id)).copied().collect();
        // Removing a layer removes its subtree.
        let under_gone = |mut id: u64| {
            while let Some(parent) = shown.get(&id).and_then(|op| op["layer"]["parent"].as_u64()) {
                if gone.contains(&parent) {
                    return true;
                }
                id = parent;
            }
            false
        };
        let mut changes: Vec<Value> = gone.iter().filter(|id| !under_gone(**id)).map(|id| json!({"op": "remove", "id": id})).collect();
        for op in frame {
            let Some(id) = id_of(&op) else {
                changes.push(op);
                continue;
            };
            if shown.get(&id) != Some(&op) || under_gone(id) {
                changes.push(op.clone());
            }
            self.0.insert(id, op);
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(id: u64, parent: Option<u64>, x: i32) -> Value {
        json!({"op": "put", "layer": {"id": id, "parent": parent, "x": x}})
    }

    #[test]
    fn only_changed_layers_are_sent() {
        let mut shown = ShownLayers::default();
        let frame = vec![put(1, None, 0), put(2, Some(1), 0), put(3, Some(1), 0)];
        assert_eq!(shown.changes(frame.clone()), frame);
        assert!(shown.changes(frame.clone()).is_empty());
        let moved = vec![put(1, None, 0), put(2, Some(1), 5), put(3, Some(1), 0)];
        assert_eq!(shown.changes(moved), [put(2, Some(1), 5)]);
        // Other commands are for one frame.
        let other = json!({"op": "rebind_image", "from": "a", "to": "b"});
        let mut frame = vec![put(1, None, 0), put(2, Some(1), 5), put(3, Some(1), 0), other.clone()];
        assert_eq!(shown.changes(frame.clone()), [other.clone()]);
        assert_eq!(shown.changes(std::mem::take(&mut frame)), [other]);
    }

    #[test]
    fn a_removed_layer_takes_its_subtree_along() {
        let mut shown = ShownLayers::default();
        shown.changes(vec![put(1, None, 0), put(2, Some(1), 0), put(3, Some(2), 0), put(4, Some(3), 0), put(5, None, 0)]);
        // Layer 3 has a new parent. Layer 4 is the same, but the scene lost it
        // with layer 1, so it is sent again.
        let frame = vec![put(5, None, 0), put(3, Some(5), 0), put(4, Some(3), 0)];
        let remove = json!({"op": "remove", "id": 1});
        assert_eq!(shown.changes(frame), [remove, put(3, Some(5), 0), put(4, Some(3), 0)]);
        assert_eq!(shown.changes(Vec::new()), [json!({"op": "remove", "id": 5})]);
    }
}
