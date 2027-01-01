// SPDX-License-Identifier: MPL-2.0
//! Config/Commands.xml (both profiles), Putrika SGS_Stage/src.txt effect IDs
//! and native uniform meanings. Only fixed profiles can reach the presenter.
//! Filenames select data, never source code. Saves hold no shader strings.
use super::*;
use crysirror_scene::{
    animation::ScalarTween,
    layer::{Distortion, Easing, LayerFilter, LayerProgram},
};
use serde_json::Value;
const MATRIX: &str = include_str!("../../crysirror-shaders/glsl/rgb_mix.glsl");
const BLUR: &str = include_str!("../../crysirror-shaders/glsl/weighted_ring.glsl");
const LINE: &str = include_str!("../../crysirror-shaders/glsl/line_blur.glsl");

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
enum Effect {
    Gray,
    Invert,
    Sepia,
    Warm,
    Blur,
    Reverse,
    Night,
    Pixel,
    Line,
}
fn profile(input: &str) -> Result<Option<Effect>> {
    let path = input.replace('\\', "/").to_ascii_lowercase();
    let file = path
        .strip_prefix("/plugins/sgs_stage/shaders/")
        .unwrap_or(&path);
    Ok(Some(match file {
        "none" | "無" | "无" => return Ok(None),
        "frag_bw_time.txt" | "grayscale.txt" => Effect::Gray,
        "rgbinverse.txt" => Effect::Invert,
        "frag_sepia_time.txt" | "sepia.txt" => Effect::Sepia,
        "sepia2.txt" => Effect::Warm,
        "blur.txt" => Effect::Blur,
        "blurinv.txt" => Effect::Reverse,
        "nightblur.txt" => Effect::Night,
        "frag_pixelate_time.txt" => Effect::Pixel,
        "frag_blur_time.txt" => Effect::Line,
        _ => bail!("unsupported Light.vn shader profile {input}"),
    }))
}
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Params {
    effect: Effect,
    ms: u64,
    values: [f32; 2],
}
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Run {
    config: Params,
    start: u64,
}
impl Params {
    fn validate(self) -> Result<()> {
        ensure!(
            self.ms <= 86_400_000
                && self
                    .values
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=4096.).contains(v)),
            "invalid Light.vn shader parameter"
        );
        if self.effect == Effect::Pixel {
            ensure!(self.values[0] <= 0.999, "unsupported pixelation scale");
        }
        Ok(())
    }
}
fn program(src: &str, words: &[f32]) -> LayerProgram {
    LayerProgram {
        glsl: src.to_owned(),
        params: words.iter().map(|v| v.to_bits()).collect(),
        images: vec![],
        nearest: false,
    }
}
impl Run {
    fn sample(&self, now: u64, size: [f32; 2], f: &mut LayerFilter) -> Result<bool> {
        self.config.validate()?;
        let tween = ScalarTween::new(0., 1., self.start, self.config.ms, Easing::Linear)?;
        let t = tween.sample(now);
        let [a, b] = self.config.values;
        let effect = self.config.effect;
        match effect {
            Effect::Gray => {
                f.mono = t;
                f.luma_weights = Some([0.299, 0.587, 0.114]);
            }
            Effect::Invert => f.invert = t,
            Effect::Sepia | Effect::Warm => {
                let mut rows = [
                    0.393, 0.769, 0.189, t, 0.349, 0.686, 0.168, 0., 0.272, 0.534, 0.131, 0.,
                ];
                if effect == Effect::Warm {
                    for (row, scale) in rows.chunks_exact_mut(4).zip([1.07, 0.74, 0.43]) {
                        row[..3].copy_from_slice(&[0.299 * scale, 0.587 * scale, 0.114 * scale]);
                    }
                }
                f.program = Some(program(MATRIX, &rows));
            }
            Effect::Pixel => {
                f.distortion = Some(Distortion::Quantized {
                    steps: [1. / (a * t + 0.001); 2],
                    phase: [0.5; 2],
                })
            }
            Effect::Line => {
                f.program = Some(program(
                    LINE,
                    &[
                        0.19459459,
                        0.12162162,
                        0.054054055,
                        0.016216217,
                        t * a,
                        t * a,
                        0.22702703,
                        0.,
                    ],
                ))
            }
            Effect::Blur | Effect::Reverse | Effect::Night => {
                ensure!(
                    size.iter().all(|n| n.is_finite() && *n > 0.),
                    "invalid Light.vn blur size"
                );
                let mix = if effect == Effect::Reverse { 1. - t } else { t };
                let (radius, tint) = if effect == Effect::Night {
                    (b, [0.6745, 0.7373, 0.8627])
                } else {
                    (3., [1.; 3])
                };
                f.program = Some(program(
                    BLUR,
                    &[
                        mix,
                        1. / size[0],
                        1. / size[1],
                        radius,
                        a * a,
                        a,
                        1.,
                        a.sqrt(),
                        tint[0],
                        tint[1],
                        tint[2],
                        1.,
                    ],
                ));
            }
        }
        f.validate()?;
        Ok(tween.complete(now))
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Shaders {
    auto: Option<(i32, i32, Params)>,
    running: BTreeMap<u32, Run>,
    owned: BTreeMap<u32, Effect>,
    spaces: BTreeMap<u32, Vec<String>>,
}
impl Shaders {
    pub(super) fn in_scope(
        &self,
        id: u32,
        current: &[(String, bool)],
        scope: objects::ScreenScope,
    ) -> bool {
        let space = self.spaces.get(&id).map(Vec::as_slice).unwrap_or_default();
        scope.includes(space, current)
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.spaces.len() <= 1024 && self.owned.len() <= 1024 && self.running.len() <= 1024,
            "Light.vn shader state limit"
        );
        for space in self.spaces.values() {
            ensure!(
                space.len() <= 64 && space.iter().all(|n| n.len() <= 256),
                "invalid shader space"
            )
        }
        if let Some((lo, hi, c)) = self.auto {
            ensure!(lo <= hi, "invalid shader range");
            c.validate()?;
        }
        for (id, r) in &self.running {
            ensure!(
                self.owned.get(id) == Some(&r.config.effect),
                "inconsistent Light.vn shader"
            );
            r.config.validate()?;
        }
        Ok(())
    }
    pub(super) fn active(&self) -> bool {
        !self.running.is_empty()
    }
    pub(super) fn remove(&mut self, id: u32) {
        self.running.remove(&id);
        self.owned.remove(&id);
        self.spaces.remove(&id);
    }
    fn change(
        &mut self,
        id: u32,
        now: u64,
        config: Option<Params>,
        size: [f32; 2],
        f: &mut LayerFilter,
    ) -> Result<()> {
        if let Some(old) = self.owned.remove(&id) {
            match old {
                Effect::Gray => {
                    f.mono = 0.;
                    f.luma_weights = None;
                }
                Effect::Invert => f.invert = 0.,
                Effect::Pixel => f.distortion = None,
                _ => f.program = None,
            }
        }
        self.running.remove(&id);
        if let Some(config) = config {
            let run = Run { config, start: now };
            if !run.sample(now, size, f)? {
                self.running.insert(id, run);
            }
            self.owned.insert(id, config.effect);
        }
        Ok(())
    }
    pub(super) fn prepare(
        &mut self,
        layer: &mut Value,
        space: &[(String, bool)],
        now: u64,
    ) -> Result<()> {
        let id = serde_json::from_value(layer["id"].clone())?;
        if !space.is_empty() {
            self.spaces
                .insert(id, space.iter().map(|v| v.0.clone()).collect());
        }
        if let Some((lo, hi, c)) = self.auto {
            let order: i32 = serde_json::from_value(layer["order"][0].clone())?;
            if (lo..=hi).contains(&order) {
                let mut f = serde_json::from_value::<Option<LayerFilter>>(layer["filter"].clone())?
                    .unwrap_or_default();
                let [_, _, w, h]: [f32; 4] = serde_json::from_value(layer["rect"].clone())?;
                self.change(id, now, Some(c), [w, h], &mut f)?;
                layer["filter"] = json!(f);
            }
        }
        Ok(())
    }
}
impl Player {
    pub(super) fn poll_shaders(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if !self.s.shaders.active() {
            return Ok(());
        }
        let mut ops = vec![];
        let mut done = vec![];
        for (&id, r) in &self.s.shaders.running {
            let l = objects::read(h, self.id, id)?;
            let mut f = l.filter.unwrap_or_default();
            if r.sample(h.now_ms(), [l.rect[2], l.rect[3]], &mut f)? {
                done.push(id);
            }
            ops.push(json!({"op":"set_filter","id":id,"filter":f}));
        }
        self.publish(h, json!(ops))?;
        for id in done {
            self.s.shaders.running.remove(&id);
        }
        Ok(())
    }
    pub(super) fn shader_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
        sync: bool,
    ) -> Result<()> {
        let auto = op == "shaderEffectAuto";
        if auto && matches!(args, ["none" | "無" | "无"]) {
            self.s.shaders.auto = None;
            return Ok(());
        }
        let (args, scope) = objects::ScreenScope::split(args, self.dict.as_deref());
        let pos = if auto {
            2
        } else {
            args.iter()
                .enumerate()
                .skip(1)
                .rfind(|(_, s)| {
                    matches!(**s, "none" | "無" | "无") || s.to_ascii_lowercase().ends_with(".txt")
                })
                .context("missing shader filename")?
                .0
        };
        let effect = profile(args.get(pos).context("missing Light.vn shader file")?)?;
        let tail = &args[pos + 1..];
        let permitted = match effect {
            Some(Effect::Night) => 3,
            Some(Effect::Blur | Effect::Reverse | Effect::Line | Effect::Pixel) => 2,
            _ => 1,
        };
        ensure!(
            tail.len() <= permitted,
            "unsupported Light.vn shader arguments"
        );
        let dict = self.dict.as_deref();
        let ms = if let Some(v) = tail.first() {
            u64::try_from(self.s.evaluate(h, self.id, dict, v)?)?
        } else {
            0
        };
        let mut values = [0.; 2];
        for (i, v) in tail.iter().skip(1).enumerate() {
            values[i] = expr::eval(v, &mut self.s, h, self.id, dict)?.num()? as f32;
        }
        let config = effect.map(|effect| Params { effect, ms, values });
        if let Some(c) = config {
            c.validate()?;
        }
        if auto {
            let lo = self.s.evaluate(h, self.id, dict, args[0])?;
            let hi = self.s.evaluate(h, self.id, dict, args[1])?;
            ensure!(lo <= hi, "invalid shader layer range");
            self.s.shaders.auto = config.map(|c| (lo, hi, c));
            return Ok(());
        }
        let mut next = self.s.shaders.clone();
        let mut ids = std::collections::BTreeSet::new();
        for key in args[..pos]
            .iter()
            .flat_map(|s| s.split(','))
            .filter(|v| !v.is_empty())
        {
            if matches!(key, "all" | "全部") {
                ids.extend(self.s.pictures.values().map(|p| p.id));
            } else {
                ids.insert(
                    self.s
                        .pictures
                        .get(key)
                        .with_context(|| format!("missing Light.vn shader target {key}"))?
                        .id,
                );
            }
        }
        let mut ops = vec![];
        for id in ids {
            if !next.in_scope(id, &self.s.spaces, scope) {
                continue;
            }
            let l = objects::read(h, self.id, id)?;
            let mut f = l.filter.unwrap_or_default();
            next.change(id, h.now_ms(), config, [l.rect[2], l.rect[3]], &mut f)?;
            ops.push(json!({"op":"set_filter","id":id,"filter":f}));
        }
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        self.s.shaders = next;
        if sync && ms > 0 {
            self.s.wait = Some(h.now_ms().saturating_add(ms));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_fixed_profiles_validate_at_both_endpoints() -> Result<()> {
        for name in [
            "frag_bw_time",
            "frag_sepia_time",
            "grayscale",
            "rgbinverse",
            "sepia",
            "sepia2",
            "blur",
            "blurinv",
            "nightblur",
            "frag_pixelate_time",
            "frag_blur_time",
        ] {
            let effect = profile(&format!("{name}.txt"))?.unwrap();
            let config = Params {
                effect,
                ms: 100,
                values: [0.1, 2.],
            };
            for t in [0, 50, 100] {
                let mut f = LayerFilter::default();
                assert_eq!(
                    Run { config, start: 0 }.sample(t, [800., 600.], &mut f)?,
                    t == 100
                );
                f.validate()?;
            }
        }
        assert!(profile("untrusted/sepia.txt").is_err());
        assert!(profile("texture2D(uSampler, uv)").is_err());
        assert_eq!(
            profile("/Plugins/SGS_Stage/shaders/grayScale.txt")?,
            Some(Effect::Gray)
        );
        Ok(())
    }
    #[test]
    fn automatic_range_and_cancel_preserve_mask() -> Result<()> {
        let mut s = Shaders {
            auto: Some((
                3,
                5,
                Params {
                    effect: Effect::Gray,
                    ms: 20,
                    values: [0.; 2],
                },
            )),
            ..Default::default()
        };
        for id in 2..=6 {
            let mut layer = json!({"id":id,"order":[id,1],"rect":[0,0,80,60],"filter":{"mask":{"asset":"Images/mask.png"}}});
            s.prepare(&mut layer, &[], 0)?;
            assert_eq!(s.running.contains_key(&id), (3..=5).contains(&id));
            if let Some(run) = s.running.get(&id) {
                let mut f: LayerFilter = serde_json::from_value(layer["filter"].clone())?;
                run.sample(10, [80., 60.], &mut f)?;
                assert_eq!(f.mono, 0.5);
                s.change(id, 10, None, [80., 60.], &mut f)?;
                assert_eq!(f.mono, 0.);
                assert!(f.mask.is_some());
            }
        }
        assert!(!s.active());
        s.validate()
    }
}
