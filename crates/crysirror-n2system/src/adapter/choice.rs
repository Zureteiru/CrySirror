// SPDX-License-Identifier: MPL-2.0
// NitroSharp legacy Graphics/Choice.cs + Entity.cs, 36701328 (MIT).
// Shared widgets own touch/pointer capture, focus and activation receipts.
use super::*;
use crysirror_scene::{layer::LayerSpec, projection::HierarchyFrame, ui::WidgetInteraction};
pub(super) const STATES: [&str; 4] = ["MouseUsual", "MouseOver", "MouseClick", "MouseLeave"];
#[derive(Default)]
pub(super) struct Choice {
    pub widget: bool,
    pub state: u8,
    pub activation: u32,
    pub next: [Option<u32>; 4],
    pub disabled: bool,
    /// What the shared widget was last told: area, order, visible, enabled.
    pub published: Option<([f32; 4], i32, bool, bool)>,
}
/// The box around every part of a button.
fn union(parts: impl Iterator<Item = ([f32; 4], i32, bool)>) -> Option<([f32; 4], i32, bool)> {
    parts.reduce(|(a, order, visible), (b, other, shown)| {
        let min = [a[0].min(b[0]), a[1].min(b[1])];
        let max = [(a[0] + a[2]).max(b[0] + b[2]), (a[1] + a[3]).max(b[1] + b[3])];
        let area = [min[0], min[1], max[0] - min[0], max[1] - min[1]];
        (area, order.max(other), visible || shown)
    })
}
impl N2SystemVm {
    pub(super) fn choice_owner(&self, mut id: u32) -> Option<u32> {
        for _ in 0..128 {
            if self.choices.contains_key(&id) {
                return Some(id);
            }
            id = self.entities.nodes.get(&id)?.parent?;
        }
        None
    }
    pub(super) fn create_choice(
        &mut self,
        host: &mut dyn HostServices,
        current: u32,
        path: &str,
    ) -> Result<()> {
        let id = self.create(host, current, path, Kind::Name, [0.; 2])?;
        for name in STATES {
            let child = self
                .entities
                .add(name.into(), Some(id), Kind::Name, [0.; 2])?;
            let mut op = self.entity_group(child)?;
            op["layer"]["visible"] = json!(name == "MouseUsual" || name == "MouseLeave");
            self.submit(host, vec![op], vec![])?;
        }
        self.choices.insert(id, Choice::default());
        Ok(())
    }
    /// Scripts build a button from several pictures and texts, and add a
    /// rectangle that they erase at once: it is never drawn and only widens
    /// the area. So every part of MouseUsual counts, drawn or not.
    fn button_area(
        &self,
        host: &mut dyn HostServices,
        groups: &mut BTreeMap<u32, LayerSpec>,
        id: u32,
    ) -> Result<Option<([f32; 4], i32, bool)>> {
        let Some(group) = self.entities.child(id, "MouseUsual") else {
            return Ok(None);
        };
        let mut parts = Vec::new();
        for part in self.entities.nodes.values() {
            if part.parent == Some(group) && matches!(part.kind, Kind::Visual) {
                parts.extend(self.canvas_rect(host, groups, part.id)?);
            }
        }
        Ok(union(parts.into_iter()))
    }
    fn layer_spec(&self, host: &mut dyn HostServices, id: u32) -> Result<LayerSpec> {
        serde_json::from_slice(&host.query_engine(self.client, EngineQuery::Layer(id))?)
            .with_context(|| format!("N2System UI layer {id}"))
    }
    /// Area, order, and whether every group around the layer is shown. The
    /// buttons of a screen share their groups, so `groups` keeps them.
    fn canvas_rect(
        &self,
        host: &mut dyn HostServices,
        groups: &mut BTreeMap<u32, LayerSpec>,
        id: u32,
    ) -> Result<Option<([f32; 4], i32, bool)>> {
        let layer = self.layer_spec(host, id)?;
        let mut ancestors = Vec::new();
        let mut parent = layer.parent;
        while let Some(id) = parent {
            ensure!(ancestors.len() < 128, "N2System UI parent depth");
            if !groups.contains_key(&id) {
                groups.insert(id, self.layer_spec(host, id)?);
            }
            parent = groups[&id].parent;
            ancestors.push(id);
        }
        let ancestors: Vec<_> = ancestors.iter().map(|id| &groups[id]).collect();
        let visible = ancestors.iter().all(|l| l.visible);
        let mut hierarchy = HierarchyFrame::default();
        for parent in ancestors.iter().rev() {
            hierarchy.push(&parent.transform, [parent.rect[0], parent.rect[1]])?;
        }
        let Some(quad) = hierarchy.quad(
            &layer.transform,
            [layer.rect[0], layer.rect[1]],
            [0., 0., layer.rect[2], layer.rect[3]],
            self.config.canvas.map(|n| n as f32),
        ) else {
            return Ok(None);
        };
        let min = [
            quad.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min),
            quad.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min),
        ];
        let max = [
            quad.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max),
            quad.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max),
        ];
        Ok(Some((
            [min[0], min[1], max[0] - min[0], max[1] - min[1]],
            layer.order[0],
            visible,
        )))
    }
    pub(super) fn refresh_choices(&mut self, host: &mut dyn HostServices) -> Result<()> {
        let ids: Vec<_> = self.choices.keys().copied().collect();
        let mut ui = Vec::new();
        let mut groups = BTreeMap::new();
        for id in ids {
            let area = self.button_area(host, &mut groups, id)?;
            let choice = self.choices.get_mut(&id).unwrap();
            let Some((rect, z, visible)) = area else {
                if choice.widget && choice.published.take().is_some() {
                    ui.push(json!({"op":"set_visible","id":id,"visible":false}));
                }
                continue;
            };
            let enabled = !choice.disabled;
            let state = Some((rect, z, visible, enabled));
            if choice.published == state && choice.widget {
                continue;
            }
            choice.published = state;
            if !choice.widget {
                choice.widget = true;
                ui.push(json!({"op":"put","widget":{"id":id,"rect":rect,"kind":"button","z":z,"visible":visible,
                    "enabled":enabled,
                    "interaction_only":true,"activate_on_press":true,"keyboard_navigation":false,"focus_follows_pointer":true}}));
            } else {
                ui.push(json!({"op":"set_rect","id":id,"rect":rect}));
                ui.push(json!({"op":"set_visible","id":id,"visible":visible}));
                ui.push(json!({"op":"set_enabled","id":id,"enabled":enabled}));
            }
        }
        if ui.is_empty() {
            return Ok(());
        }
        self.submit(host, vec![], ui)
    }
    pub(super) fn choice_input(
        &mut self,
        host: &mut dyn HostServices,
        current: u32,
        query: &str,
        input: &InputFrame,
    ) -> Result<bool> {
        let Some(id) = self
            .query(current, query)?
            .into_iter()
            .find_map(|id| self.choice_owner(id))
        else {
            return Ok(false);
        };
        if !self.choices[&id].widget || self.choices[&id].disabled {
            return Ok(false);
        }
        let interaction: WidgetInteraction = serde_json::from_slice(
            &host.query_engine(self.client, EngineQuery::UiInteraction(id))?,
        )?;
        if interaction.focused {
            let direction = [buttons::LEFT, buttons::UP, buttons::RIGHT, buttons::DOWN]
                .iter()
                .position(|button| input.buttons_pressed & button != 0);
            if let Some(target) = direction
                .and_then(|axis| self.choices[&id].next[axis])
                .filter(|target| {
                    self.choices
                        .get(target)
                        .is_some_and(|c| c.widget && !c.disabled)
                })
            {
                self.submit(host, vec![], vec![json!({"op":"focus","id":target})])?;
            }
        }
        let activated =
            interaction.activated && interaction.activation_serial != self.choices[&id].activation;
        if activated {
            self.choices.get_mut(&id).unwrap().activation = interaction.activation_serial;
        }
        let next = if interaction.pressed || activated {
            2
        } else if interaction.hovered || interaction.focused {
            1
        } else {
            0
        };
        let old = self.choices[&id].state;
        if next != old {
            self.choices.get_mut(&id).unwrap().state = next;
            let mut layers = Vec::new();
            for (index, name) in STATES[..3].iter().enumerate() {
                if let Some(group) = self.entities.child(id, name) {
                    layers.push(json!({"op":"set_visible","id":group,"visible":true}));
                    layers.push(json!({"op":"begin_motion","id":group,"track":{"property":"opacity","to":if index==next as usize{255}else{0},"duration":if next==2||index==2{0}else{200}}}));
                }
            }
            self.submit(host, layers, vec![])?;
            for (name, restart) in [("MouseOver", next == 1), ("MouseLeave", next == 0)] {
                if let Some(group) = self.entities.child(id, name) {
                    let children: Vec<_> = self
                        .entities
                        .nodes
                        .values()
                        .filter(|e| e.parent == Some(group) && matches!(e.kind, Kind::Thread))
                        .map(|e| e.id)
                        .collect();
                    for child in children {
                        if let Some(execution) = self.threads.get_mut(&child) {
                            if restart {
                                let entry = execution.entry.clone();
                                execution.thread = self.machine.start(
                                    &entry.module,
                                    Some(&entry.routine),
                                    execution.thread.name.clone(),
                                )?;
                                execution.enabled = true;
                                execution.wait = Wait::None;
                            } else {
                                execution.enabled = false;
                            }
                        }
                    }
                }
            }
        }
        Ok(activated)
    }
    pub(super) fn end_selection(&mut self, host: &mut dyn HostServices) -> Result<()> {
        let ui = self
            .choices
            .iter()
            .filter(|(_, c)| c.widget)
            .map(|(id, _)| json!({"op":"blur","id":id}))
            .collect();
        self.submit(host, vec![], ui)
    }
}

#[cfg(test)]
mod tests {
    use super::union;

    #[test]
    fn a_button_covers_all_of_its_parts() {
        let text = ([82., 436., 150., 47.], 30411, true);
        let erased = ([62., 444., 180., 35.], 30410, true);
        assert_eq!(union([text, erased].into_iter()), Some(([62., 436., 180., 47.], 30411, true)));
        assert_eq!(union([erased].into_iter()), Some(erased));
        assert_eq!(union(std::iter::empty()), None);
    }
}
