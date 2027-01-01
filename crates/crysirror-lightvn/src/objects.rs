// SPDX-License-Identifier: MPL-2.0
//! Native z is 100 units per laye(r). Geometry is sampled from the retained
//! scene, including the current value of in-flight host motion tracks.
use super::*;
use crysirror_core::service::EngineQuery;
use crysirror_scene::{layer::LayerSpec, projection::sprite_model_matrix};
use serde_json::Value as Json;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Rectangle {
    size: [u32; 2],
    colour: [u8; 4],
}
pub(super) fn read(h: &mut dyn HostServices, c: ClientId, id: u32) -> Result<LayerSpec> {
    let layer: LayerSpec = serde_json::from_slice(&h.query_engine(c, EngineQuery::Layer(id))?)?;
    ensure!(layer.id == id, "wrong scene layer");
    Ok(layer)
}
pub(super) fn transform(
    h: &mut dyn HostServices,
    c: ClientId,
    id: u32,
    vector: Option<[f32; 3]>,
) -> Result<[f64; 3]> {
    transform_local(h, c, id, vector, vector.is_some())
}

pub(super) fn transform_local(
    h: &mut dyn HostServices,
    c: ClientId,
    id: u32,
    local: Option<[f32; 3]>,
    direction: bool,
) -> Result<[f64; 3]> {
    let mut layer = read(h, c, id)?;
    let mut p = local.unwrap_or([layer.rect[2] / 2., layer.rect[3] / 2., 0.]);
    for _ in 0..64 {
        let m = sprite_model_matrix(&layer.transform, layer.rect[0], layer.rect[1]);
        p = if direction {
            m.transform_vector3(p.into())
        } else {
            m.transform_point3(p.into())
        }
        .to_array();
        ensure!(p.iter().all(|n| n.is_finite()), "invalid scene point");
        let Some(parent) = layer.parent else {
            return Ok(p.map(f64::from));
        };
        layer = read(h, c, parent)?;
    }
    bail!("object hierarchy limit")
}
impl State {
    pub fn center(&self, h: &mut dyn HostServices, c: ClientId, name: &str) -> Result<[f64; 3]> {
        transform(
            h,
            c,
            self.pictures.get(name).context("unknown object")?.id,
            None,
        )
    }
    pub fn image(
        &self,
        h: &mut dyn HostServices,
        c: ClientId,
        name: &str,
    ) -> Result<(Json, [u32; 2])> {
        if let Some(preview) = self.saves.preview(h, c, name)? {
            return Ok(preview);
        }
        if let Some(c) = self.effects.lookup(name) {
            return Ok(c);
        }
        if let Some(rect) = self.textures.get(name) {
            return Ok((json!({"kind":"solid","color":rect.colour}), rect.size));
        }
        let asset = path("Images", name)?;
        let size = h
            .image_size(c, &asset)
            .with_context(|| format!("Light.vn image {asset}"))?;
        Ok((
            json!({"kind":"image","asset":asset,"tint":[255,255,255,255]}),
            size,
        ))
    }
    pub fn names(&self, pattern: &str) -> Result<Vec<String>> {
        let re = pattern_regex(pattern)?;
        let names = self
            .pictures
            .keys()
            .chain(self.channels.keys())
            .chain(self.choices.names())
            .chain(self.events.names())
            .filter(|k| re.is_match(k))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        Ok(names.into_iter().collect())
    }
}
pub(super) struct NamePattern {
    include: regex::Regex,
    exclude: Option<regex::Regex>,
}
impl NamePattern {
    pub(super) fn is_match(&self, name: &str) -> bool {
        self.include.is_match(name) && !self.exclude.as_ref().is_some_and(|re| re.is_match(name))
    }
}

pub(super) fn pattern_regex(pattern: &str) -> Result<NamePattern> {
    ensure!(pattern.len() <= 512, "name pattern limit");
    let compile = |source: &str| {
        regex::RegexBuilder::new(source)
            .size_limit(128 << 10)
            .dfa_size_limit(64 << 10)
            .build()
    };
    // A fixed prefix gives a single position at which to evaluate a
    // negative lookahead. Both expressions stay anchored and bounded.
    let (exclude, include) = if let Some((prefix, rest)) = pattern.split_once("(?!") {
        ensure!(
            regex::escape(prefix) == prefix,
            "variable prefix before name exclusion"
        );
        let mut alternatives = Vec::new();
        let mut remaining = rest;
        let body = loop {
            let (test, tail) = remaining
                .split_once(')')
                .context("unclosed name exclusion")?;
            alternatives.push(test);
            let Some(next) = tail.strip_prefix("(?!") else {
                break tail;
            };
            remaining = next;
        };
        let test = alternatives.join("|");
        (
            Some(compile(&format!("^{prefix}(?:{test})"))?),
            compile(&format!("^{prefix}(?:{body})$"))?,
        )
    } else {
        (None, compile(&format!("^(?:{pattern})$"))?)
    };
    Ok(NamePattern { include, exclude })
}

#[test]
fn exclusion_is_anchored_and_the_remainder_matches_the_full_name() -> Result<()> {
    let consecutive = pattern_regex(r"(?!OS\d)(?!vn_).*")?;
    assert!(!consecutive.is_match("OS1") && !consecutive.is_match("vn_label"));
    assert!(consecutive.is_match("OS_name"));
    let all = pattern_regex("(?!frame|cursor).*")?;
    assert!(!all.is_match("cursor2"));
    assert!(!all.is_match("frame"));
    assert!(all.is_match("ui_frame"));
    let exact = pattern_regex("(?!hud$)hud.*")?;
    assert!(exact.is_match("hud2"));
    assert!(!exact.is_match("hud"));
    assert!(!exact.is_match("other"));
    assert!(pattern_regex("(?!a").is_err());
    assert!(pattern_regex(".*(?!a)body").is_err());
    let cast = pattern_regex(r"actor_(?!alice|bob)\w+_body")?;
    assert!(!cast.is_match("actor_alice_body"));
    assert!(!cast.is_match("actor_bob_body"));
    assert!(cast.is_match("actor_mary_body"));
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum ScreenScope {
    Current,
    SameLevel,
    All,
}

impl ScreenScope {
    pub(super) fn includes(self, space: &[String], current: &[(String, bool)]) -> bool {
        match self {
            Self::All => true,
            Self::SameLevel => space.len() == current.len(),
            Self::Current => space.iter().eq(current.iter().map(|(name, _)| name)),
        }
    }
    pub(super) fn split<'a>(
        args: &'a [&'a str],
        dict: Option<&Dictionary>,
    ) -> (&'a [&'a str], Self) {
        let Some((last, rest)) = args.split_last() else {
            return (args, Self::Current);
        };
        match dict.and_then(|d| d.option(last)).unwrap_or(last) {
            "allScreenSpaces" | "全画面領域" | "全屏区域" => (rest, Self::All),
            "sameLevelScreenSpaces" | "同階層画面領域" | "同层级屏幕区域" => {
                (rest, Self::SameLevel)
            }
            _ => (args, Self::Current),
        }
    }
}

impl Player {
    pub(super) fn object_control(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        let mut ops = Vec::new();
        let get = |name: &str| {
            self.s
                .pictures
                .get(name)
                .map(|p| p.id)
                .with_context(|| format!("unknown object {name}"))
        };
        match (op, args) {
            ("textureCreateRect", [name, w, height, c @ ..]) => {
                let size = [w.parse()?, height.parse()?];
                ensure!(
                    size.iter().all(|n| (1..=65536).contains(n)) && name.len() <= 256,
                    "rectangle bounds"
                );
                self.s.effects.clear_texture(name);
                self.s.textures.insert(
                    name.to_string(),
                    Rectangle {
                        size,
                        colour: lettering::colour(c)?,
                    },
                );
                ensure!(self.s.textures.len() <= 256, "rectangle limit");
            }
            ("origin", [name, x, y] | [name, x, y, "0"]) => {
                let id = get(name)?;
                let layer = read(h, self.id, id)?;
                for (prop, n, size) in
                    [("pivot_x", x, layer.rect[2]), ("pivot_y", y, layer.rect[3])]
                {
                    let f = n.parse::<f32>()?;
                    ensure!((0.0..=1.0).contains(&f), "fractional origin");
                    ops.push(json!({"op":"begin_motion","id":id,"track":{"property":prop,"to":f*size,"duration":0}}));
                }
            }
            ("parentChild", [parent, children @ ..]) if !children.is_empty() => {
                let parent = get(parent)?;
                for name in children
                    .iter()
                    .flat_map(|s| s.split(','))
                    .filter(|s| !s.is_empty())
                {
                    let id = get(name)?;
                    ensure!(id != parent, "self parent");
                    self.s.parents.insert(id, parent);
                    ops.push(json!({"op":"set_parent","id":id,"parent":parent}));
                }
            }
            ("blendMode", [name, mode]) => {
                let blend = match *mode {
                    "BlendAlpha" => "normal",
                    "BlendAdd" => "add",
                    "BlendMultiply" => "multiply",
                    _ => bail!("unsupported blend mode {mode}"),
                };
                ops.push(json!({"op":"set_blend","id":get(name)?,"blend":blend}));
            }
            ("inverse" | "layer" | "layer2", args) => {
                let (names, tail) = self.motion_operands(args)?;
                let [value] = tail else {
                    bail!("invalid {op} operands")
                };
                let (token, operand) = match (op, *value) {
                    ("inverse", "左右" | "left.right") => ("rotatey2", "180"),
                    ("inverse", "上下" | "up.down") => ("rotatex2", "180"),
                    ("layer", v) => ("mover", v),
                    ("layer2", v) => ("mover2", v),
                    _ => bail!("unknown inverse direction"),
                };
                let ids = names
                    .iter()
                    .filter_map(|name| self.s.pictures.get(name).map(|p| p.id))
                    .collect::<Vec<_>>();
                for id in ids {
                    ops.extend(self.motion(h, id, token, &[operand])?.1);
                }
            }
            ("tweenEnd" | "finishTweens", _) => {
                let finish = op == "finishTweens";
                let (args, scope) = ScreenScope::split(args, self.dict.as_deref());
                ensure!(args.is_empty() == finish, "invalid {op} targets");
                let ids = if finish {
                    self.s.pictures.values().map(|p| p.id).collect::<Vec<_>>()
                } else {
                    args.iter()
                        .flat_map(|s| s.split(','))
                        .filter(|s| !s.is_empty())
                        .map(get)
                        .collect::<Result<_>>()?
                };
                ensure!(finish || !ids.is_empty(), "empty tween targets");
                for id in ids {
                    if !self.s.shaders.in_scope(id, &self.s.spaces, scope) {
                        continue;
                    }
                    ops.push(json!({"op":"end_motion","id":id,"finish":finish}));
                }
            }
            _ => bail!("invalid {op} arguments"),
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        Ok(())
    }
}
