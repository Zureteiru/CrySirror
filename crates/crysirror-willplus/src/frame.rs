// SPDX-License-Identifier: MPL-2.0
//! The retained layers of one frame. Each flush builds the whole frame and
//! compares it with the frame before; only changed layers go to the host.
use crysirror_core::service::HostServices;
use crysirror_core::state::ClientId;
use crysirror_scene::layer::{
    Blend, GlyphOutline, GlyphOutlineKernel, LayerCommand, LayerFilter, LayerSpec, Paint, PositionedGlyph, SpriteTransform,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FramePaint {
    Solid([u8; 4]),
    Image { asset: String, tint: [u8; 4] },
    /// Glyphs with an outline of one pixel.
    Glyphs { glyphs: Vec<PositionedGlyph>, size: f32, color: [u8; 4], outline: Option<[u8; 4]> },
    /// Mask picture: white shows the layers after it, black hides them.
    Coverage(String),
    CoverageReset,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameLayer {
    pub id: u32,
    pub parent: Option<u32>,
    pub rect: [f32; 4],
    pub order: [i32; 2],
    pub opacity: u8,
    pub scale: [f32; 2],
    pub rotate: f32,
    pub pivot: [f32; 2],
    pub clip: Option<[f32; 4]>,
    pub source_crop: Option<[f32; 4]>,
    pub viewport_clip: Option<[f32; 4]>,
    pub additive: bool,
    /// Screen tone of the script (21 is sepia, other values are grey).
    pub tone: Option<i32>,
    pub paint: FramePaint,
}
impl FrameLayer {
    pub fn new(id: u32, parent: Option<u32>, rect: [f32; 4], order: [i32; 2], paint: FramePaint) -> Self {
        Self {
            id,
            parent,
            rect,
            order,
            opacity: 255,
            scale: [1.; 2],
            rotate: 0.,
            pivot: [0.; 2],
            clip: None,
            source_crop: None,
            viewport_clip: None,
            additive: false,
            tone: None,
            paint,
        }
    }
    fn spec(&self) -> LayerSpec {
        let transform = SpriteTransform {
            scale_x: self.scale[0],
            scale_y: self.scale[1],
            rotate: self.rotate,
            pivot_x: self.pivot[0],
            pivot_y: self.pivot[1],
            ..Default::default()
        };
        let paint = match &self.paint {
            FramePaint::Solid(color) => Paint::Solid { color: *color },
            FramePaint::Image { asset, tint } => Paint::Image { asset: asset.clone(), tint: *tint },
            FramePaint::Glyphs { glyphs, size, color, outline } => Paint::GlyphRun {
                font: "default".into(),
                size: *size,
                color: *color,
                bold: false,
                glyphs: glyphs.clone(),
                reveal: None,
                blur: None,
                outline: outline.map(|color| GlyphOutline { radius: 1, color, kernel: GlyphOutlineKernel::Square }),
            },
            FramePaint::Coverage(asset) => {
                Paint::CoverageWrite { paint: Box::new(Paint::Image { asset: asset.clone(), tint: [255; 4] }) }
            }
            FramePaint::CoverageReset => Paint::CoverageReset { value: 255 },
        };
        let filter = self.tone.map(|tone| match tone {
            21 => LayerFilter { mono: 1., color_rate: 0.35, color: [0.44, 0.26, 0.08], ..Default::default() },
            _ => LayerFilter { mono: 0.6, ..Default::default() },
        });
        LayerSpec {
            pose_copies: None,
            clock_paused: false,
            id: self.id,
            parent: self.parent,
            rect: self.rect,
            paint,
            transform,
            order: self.order,
            tie_order: None,
            clip: self.clip,
            viewport_clip: self.viewport_clip,
            source_crop: self.source_crop,
            opacity: self.opacity,
            visible: true,
            blend: if self.additive { Blend::Add } else { Blend::default() },
            uv: None,
            sampling: Default::default(),
            filter,
        }
    }
}

/// Layer `order` is one flat [major, minor] space (parents are not sorting
/// fences), so the tree's sibling orders become a depth-first rank.
pub(crate) fn flatten_order(layers: &mut [FrameLayer]) {
    let mut children: BTreeMap<u32, Vec<([i32; 2], u32, usize)>> = BTreeMap::new();
    let mut stack = Vec::new();
    for (at, layer) in layers.iter().enumerate() {
        let key = (layer.order, layer.id, at);
        match layer.parent {
            Some(parent) => children.entry(parent).or_default().push(key),
            None => stack.push(key),
        }
    }
    stack.sort_by(|a, b| b.cmp(a));
    let mut rank = 0;
    while let Some((_, id, at)) = stack.pop() {
        layers[at].order = [0, rank];
        rank += 1;
        if let Some(mut list) = children.remove(&id) {
            list.sort_by(|a, b| b.cmp(a));
            stack.extend(list);
        }
    }
}

/// The layers that the host has.
#[derive(Default)]
pub(crate) struct Published(BTreeMap<u32, FrameLayer>);
impl Published {
    /// The commands from the last frame to `layers`, and the new state.
    fn change(&self, layers: Vec<FrameLayer>) -> (Vec<LayerCommand>, Self) {
        let next: BTreeMap<u32, FrameLayer> = layers.into_iter().map(|layer| (layer.id, layer)).collect();
        // A put does not move an existing layer to another parent, so an id
        // reused under a different parent is removed and created afresh.
        let gone: BTreeSet<u32> =
            self.0.iter().filter(|(id, old)| next.get(id).is_none_or(|new| new.parent != old.parent)).map(|(id, _)| *id).collect();
        // Ancestors of an old layer, and whether one of them goes away.
        let chain = |id: u32| {
            let (mut depth, mut lost, mut at) = (0, gone.contains(&id), self.0.get(&id).and_then(|l| l.parent));
            while let Some(parent) = at.filter(|_| depth < 64) {
                depth += 1;
                lost |= gone.contains(&parent);
                at = self.0.get(&parent).and_then(|l| l.parent);
            }
            (depth, lost)
        };
        // Children first: removing a parent also drops its subtree.
        let mut removes: Vec<u32> = gone.iter().copied().collect();
        removes.sort_by_key(|id| std::cmp::Reverse(chain(*id).0));
        let mut out: Vec<LayerCommand> = removes.into_iter().map(|id| LayerCommand::Remove { id }).collect();
        // Parents first, as the flat order has them.
        let mut puts: Vec<&FrameLayer> = next.values().filter(|new| self.0.get(&new.id) != Some(*new) || !gone.is_empty() && chain(new.id).1).collect();
        puts.sort_by_key(|layer| layer.order);
        out.extend(puts.into_iter().map(|layer| LayerCommand::Put { layer: layer.spec() }));
        (out, Self(next))
    }
    pub fn submit(&mut self, host: &mut dyn HostServices, client: ClientId, mut layers: Vec<FrameLayer>) -> anyhow::Result<()> {
        flatten_order(&mut layers);
        let (commands, next) = self.change(layers);
        if !commands.is_empty() {
            let batch = crysirror_scene::ServiceBatch { layers: commands, ..Default::default() };
            host.submit_engine(client, 1, &serde_json::to_vec(&batch)?)?;
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(id: u32, parent: Option<u32>, order: i32) -> FrameLayer {
        FrameLayer::new(id, parent, [0., 0., 10., 10.], [order, 0], FramePaint::Solid([0; 4]))
    }
    fn names(commands: &[LayerCommand]) -> Vec<String> {
        commands
            .iter()
            .map(|c| match c {
                LayerCommand::Put { layer } => format!("put {}", layer.id),
                LayerCommand::Remove { id } => format!("remove {id}"),
                _ => unreachable!(),
            })
            .collect()
    }
    fn frame(mut layers: Vec<FrameLayer>) -> Vec<FrameLayer> {
        flatten_order(&mut layers);
        layers
    }

    #[test]
    fn flat_order_follows_the_tree_depth_first() {
        let layers = frame(vec![solid(1, None, 0), solid(10, Some(1), 5), solid(11, Some(10), 9), solid(20, Some(1), 2), solid(21, Some(20), 99)]);
        let rank = |id| layers.iter().find(|l| l.id == id).unwrap().order[1];
        assert_eq!([rank(1), rank(20), rank(21), rank(10), rank(11)], [0, 1, 2, 3, 4]);
    }

    #[test]
    fn only_changed_layers_are_sent() {
        let first = frame(vec![solid(1, None, 0), solid(2, Some(1), 0), solid(3, Some(2), 0), solid(4, Some(1), 1)]);
        let (commands, state) = Published::default().change(first.clone());
        assert_eq!(names(&commands), ["put 1", "put 2", "put 3", "put 4"]);
        assert!(state.change(first.clone()).0.is_empty());
        let mut moved = first.clone();
        moved[3].rect[0] = 5.;
        assert_eq!(names(&state.change(moved).0), ["put 4"]);
        // Layer 2 gets another parent: its child is created again with it.
        let other = frame(vec![solid(1, None, 0), solid(4, Some(1), 0), solid(2, Some(4), 0), solid(3, Some(2), 0)]);
        assert_eq!(names(&state.change(other).0), ["remove 2", "put 4", "put 2", "put 3"]);
        // A removed subtree goes child by child.
        let fewer = frame(vec![solid(1, None, 0), solid(4, Some(1), 1)]);
        assert_eq!(names(&state.change(fewer).0), ["remove 3", "remove 2", "put 4"]);
    }
}
