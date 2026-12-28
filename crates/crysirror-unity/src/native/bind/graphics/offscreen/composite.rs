// SPDX-License-Identifier: MPL-2.0
//! Synchronous material blits. Evaluate straight-line D3D11 pixel programs
//! on 2x2 quads so transformed UVs supply the derivatives for mip selection.
//! Validate the whole pass before touching the target. Unsupported programs
//! still take the reported fallback in Graphics.Blit.
use super::*;
use crate::shader::{self, ParamKind, ShaderInfo, SubProgram};
use crysirror_dxbc::{
    Shader,
    decode::{Operand, RegType},
};

const TEMP: usize = 16;
const UV: usize = TEMP;
const OUT: usize = UV + 1;
type Registers = [Vec4; OUT + 1];

#[derive(Clone, Copy)]
enum Arg {
    Literal(Vec4),
    Reg(usize, [u8; 4], bool),
}

impl Arg {
    fn read(self, r: &Registers) -> Vec4 {
        match self {
            Self::Literal(v) => v,
            Self::Reg(i, s, neg) => {
                let v = Vec4::from_array(s.map(|k| r[i][k as usize]));
                if neg { -v } else { v }
            }
        }
    }
    fn new(o: &Operand, constants: &[Vec4]) -> Option<Self> {
        if o.abs {
            return None;
        }
        let s = o.swizzle();
        let v = match o.ty {
            RegType::Input if o.reg() == 1 => return Some(Self::Reg(UV, s, o.neg)),
            RegType::Temp if o.reg() < TEMP as u32 => {
                return Some(Self::Reg(o.reg() as usize, s, o.neg));
            }
            RegType::ConstantBuffer if o.reg() == 0 => {
                *constants.get(o.indices.get(1)?.imm as usize)?
            }
            RegType::Immediate32 if o.imm.len() == 1 => Vec4::splat(f32::from_bits(o.imm[0])),
            RegType::Immediate32 => Vec4::from_array(
                <[u32; 4]>::try_from(o.imm.as_slice())
                    .ok()?
                    .map(f32::from_bits),
            ),
            _ => return None,
        };
        let v = Vec4::from_array(s.map(|k| v[k as usize]));
        Some(Self::Literal(if o.neg { -v } else { v }))
    }
}

#[derive(Clone, Copy)]
struct Dest(usize, u8);
impl Dest {
    fn new(o: &Operand) -> Option<Self> {
        match o.ty {
            RegType::Output if o.reg() == 0 => Some(Self(OUT, o.mask())),
            RegType::Temp if o.reg() < TEMP as u32 => Some(Self(o.reg() as usize, o.mask())),
            _ => None,
        }
    }
    fn write(self, r: &mut Registers, v: Vec4) {
        if self.1 == 15 {
            r[self.0] = v;
            return;
        }
        for k in 0..4 {
            if self.1 & (1 << k) != 0 {
                r[self.0][k] = v[k];
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Op {
    Add,
    Div,
    Dot2,
    Less,
    Mad,
    Max,
    Mov,
    Select,
    Mul,
    Sample(usize),
    SinCos(Dest),
}
#[derive(Clone, Copy)]
struct Step {
    op: Op,
    dst: Dest,
    args: [Arg; 3],
    sat: bool,
}

fn compile(pixel: &Shader, ps: &SubProgram, constants: &[Vec4]) -> Option<Vec<Step>> {
    let ins = &pixel.program.instructions;
    if ins.len() > 256 || ins.last()?.opcode != 62 {
        return None;
    }
    let mut steps = vec![];
    let mut written = 0;
    for i in &ins[..ins.len() - 1] {
        if i.offsets.0 != [0; 3]
            || i.operands
                .iter()
                .flat_map(|o| &o.indices)
                .any(|x| x.rel.is_some())
        {
            return None;
        }
        let o = &i.operands;
        let (op, n) = match i.opcode {
            88..=90 | 98 | 101 | 104 | 106 => continue,
            0 => (Op::Add, 2),
            14 => (Op::Div, 2),
            15 => (Op::Dot2, 2),
            49 => (Op::Less, 2),
            50 => (Op::Mad, 3),
            52 => (Op::Max, 2),
            54 => (Op::Mov, 1),
            55 => (Op::Select, 3),
            56 => (Op::Mul, 2),
            69 if o.len() == 4
                && o[2].ty == RegType::Resource
                && o[3].ty == RegType::Sampler
                && o[2].swizzle() == [0, 1, 2, 3] =>
            {
                let slot = ps.textures.iter().position(|t| {
                    t.slot == o[2].reg() && t.sampler == Some(o[3].reg()) && t.dim == 2
                })?;
                (Op::Sample(slot), 1)
            }
            77 if o.len() == 3 && !i.saturate => (Op::SinCos(Dest::new(&o[1])?), 1),
            _ => return None,
        };
        let dst = Dest::new(o.first()?)?;
        let mut args = [Arg::Literal(Vec4::ZERO); 3];
        let start = if i.opcode == 77 { 2 } else { 1 };
        for (a, s) in args.iter_mut().zip(o.get(start..start + n)?) {
            *a = Arg::new(s, constants)?
        }
        if dst.0 == OUT {
            written |= dst.1
        }
        steps.push(Step {
            op,
            dst,
            args,
            sat: i.saturate,
        });
    }
    (written == 15).then_some(steps)
}

enum Input<'a> {
    Solid(Vec4),
    Texture(Sampler<'a>),
}

fn quad(steps: &[Step], images: &[Input<'_>], uv: Vec2, delta: Vec2) -> [Vec4; 4] {
    let mut regs = [[Vec4::ZERO; OUT + 1]; 4];
    for (i, r) in regs.iter_mut().enumerate() {
        r[UV] = (uv + delta * Vec2::new((i & 1) as f32, (i >> 1) as f32))
            .extend(0.)
            .extend(0.);
    }
    for &Step {
        op,
        dst,
        args: [a, b, c],
        sat,
    } in steps
    {
        if let Op::Sample(slot) = op {
            let p = regs.each_ref().map(|r| a.read(r).truncate().truncate());
            let dx = (p[1] - p[0]).to_array();
            let dy = (p[2] - p[0]).to_array();
            for (r, coord) in regs.iter_mut().zip(p) {
                let v = match &images[slot] {
                    Input::Solid(v) => *v,
                    Input::Texture(t) => Vec4::from_array(t.sample(coord.to_array(), dx, dy)),
                };
                dst.write(
                    r,
                    if sat {
                        v.max(Vec4::ZERO).min(Vec4::ONE)
                    } else {
                        v
                    },
                );
            }
            continue;
        }
        for r in &mut regs {
            let x = a.read(r);
            let v = match op {
                Op::Add => x + b.read(r),
                Op::Div => x / b.read(r),
                Op::Dot2 => {
                    Vec4::splat(x.truncate().truncate().dot(b.read(r).truncate().truncate()))
                }
                Op::Less => Vec4::select(
                    x.cmplt(b.read(r)),
                    Vec4::splat(f32::from_bits(u32::MAX)),
                    Vec4::ZERO,
                ),
                Op::Mad => x.mul_add(b.read(r), c.read(r)),
                Op::Max => x.max(b.read(r)),
                Op::Mov => x,
                Op::Select => {
                    let y = b.read(r);
                    let z = c.read(r);
                    Vec4::from_array(std::array::from_fn(|k| {
                        if x[k].to_bits() != 0 { y[k] } else { z[k] }
                    }))
                }
                Op::Mul => x * b.read(r),
                Op::SinCos(cos) => {
                    cos.write(r, Vec4::from_array(x.to_array().map(f32::cos)));
                    Vec4::from_array(x.to_array().map(f32::sin))
                }
                Op::Sample(_) => unreachable!(),
            };
            dst.write(
                r,
                if sat {
                    v.max(Vec4::ZERO).min(Vec4::ONE)
                } else {
                    v
                },
            );
        }
    }
    regs.map(|r| r[OUT])
}

fn uniforms(
    info: &ShaderInfo,
    ps: &SubProgram,
    m: &MaterialData,
    linear: bool,
) -> Option<Vec<Vec4>> {
    let [buf] = ps.buffers.as_slice() else {
        return None;
    };
    if buf.slot != 0 || buf.name != "$Globals" || buf.size > 65536 || !ps.loose.is_empty() {
        return None;
    }
    let mut constants = vec![Vec4::ZERO; buf.size.div_ceil(16) as usize];
    for p in &buf.params {
        let ParamKind::Vector { dim } = p.kind else {
            return None;
        };
        if p.array != 0 || !matches!(p.ty, 0 | 3) || p.offset % 4 != 0 || !(1..=4).contains(&dim) {
            return None;
        }
        let n = &p.name;
        let prop = info.properties.iter().find(|v| v.name == *n);
        let mut value = if let Some(base) = n.strip_suffix("_ST") {
            m.textures.get(base).map_or(Vec4::new(1., 1., 0., 0.), |t| {
                Vec4::new(t.scale.x, t.scale.y, t.offset.x, t.offset.y)
            })
        } else if let Some(c) = m.colors.get(n) {
            *c
        } else if let Some(f) = m.floats.get(n) {
            Vec4::splat(*f)
        } else {
            Vec4::from_array(prop?.default)
        };
        if linear
            && prop.is_some_and(|v| {
                v.ty == 0 || v.flags & 8 != 0 || v.attributes.iter().any(|s| s == "Gamma")
            })
        {
            for k in 0..3 {
                value[k] = crate::native::render::static_world::project_color(value[k], true)
            }
        }
        let start = (p.offset % 16 / 4) as usize;
        let out = constants.get_mut((p.offset / 16) as usize)?;
        if start + dim as usize > 4 {
            return None;
        }
        for k in 0..dim as usize {
            out[start + k] = value[k]
        }
    }
    Some(constants)
}

// Only the object-to-world / view-projection quad vertex stage with an
// unmodified TEXCOORD0 is compatible with the screen-space raster below.
fn passthrough(v: &Shader) -> bool {
    let ins = &v.program.instructions;
    if !ins.iter().map(|i| i.opcode).eq([
        89, 89, 95, 95, 103, 101, 104, 56, 50, 50, 0, 56, 50, 50, 50, 54, 62,
    ]) {
        return false;
    }
    let [dst, src] = ins[15].operands.as_slice() else {
        return false;
    };
    v.inputs
        .iter()
        .any(|i| i.register == 1 && i.semantic == "TEXCOORD" && i.index == 0)
        && dst.ty == RegType::Output
        && dst.reg() == 1
        && dst.mask() == 3
        && src.ty == RegType::Input
        && src.reg() == 1
        && src.swizzle()[..2] == [0, 1]
        && !src.abs
        && !src.neg
}

fn prepare_pass(
    e: &Engine,
    sid: i32,
    info: &ShaderInfo,
    m: &MaterialData,
) -> Option<(SubProgram, Vec<Step>, bool)> {
    let [pass] = info.sub_shaders.first()?.passes.as_slice() else {
        return None;
    };
    if pass.kind != 0 || pass.extra_stages {
        return None;
    }
    let b = pass.state.blend.first()?;
    let value = |n: &str| m.floats.get(n).copied();
    let blend = match (b.src.resolve(&value), b.dst.resolve(&value)) {
        (1., 0.) => false,
        (5., 10.) => true,
        _ => return None,
    };
    if b.op.resolve(&value) != 0.
        || b.op_alpha.resolve(&value) != 0.
        || b.src_alpha.resolve(&value) != b.src.resolve(&value)
        || b.dst_alpha.resolve(&value) != b.dst.resolve(&value)
        || b.mask.resolve(&value) != 15.
        || pass.state.separate_blend
    {
        return None;
    }
    let blob = props::with_fields(e, sid, |f, _| shader::d3d11_blob(f))
        .ok()?
        .ok()?;
    let keys = m.keywords.iter().cloned().collect();
    let vs = shader::select(&pass.vertex, &keys)?.resolved(&blob).ok()?;
    let vertex = Shader::parse(shader::program(&blob, vs.blob_index).ok()?).ok()?;
    if !passthrough(&vertex) {
        return None;
    }
    let ps = pass
        .fragment
        .iter()
        .find(|p| p.tier == vs.tier && p.keywords == vs.keywords)
        .or_else(|| shader::select(&pass.fragment, &vs.keywords))?
        .resolved(&blob)
        .ok()?;
    if ps.textures.is_empty() || ps.textures.len() > 16 || !ps.resources.is_empty() {
        return None;
    }
    let pixel = Shader::parse(shader::program(&blob, ps.blob_index).ok()?).ok()?;
    if !pixel
        .inputs
        .iter()
        .any(|i| i.semantic == "TEXCOORD" && i.index == 0 && i.register == 1 && i.used == 3)
    {
        return None;
    }
    let constants = uniforms(info, &ps, m, e.settings().ok()?.quality.color_space == 1)?;
    let ops = compile(&pixel, &ps, &constants)?;
    Some((ps, ops, blend))
}

fn paint(
    output: &mut [u8],
    width: usize,
    height: usize,
    steps: &[Step],
    inputs: &[Input<'_>],
    encode: bool,
    blend: bool,
) {
    let delta = Vec2::new(1. / width as f32, -1. / height as f32);
    // Give each band an integral number of quads, including helper lanes
    // outside the target on its last odd row or column.
    super::super::weather::bands(output, 2 * width, 8192, |start, lines| {
        for (pair, rows) in lines.chunks_mut(8 * width).enumerate() {
            let y = 2 * (start + pair);
            for x in (0..width).step_by(2) {
                let uv = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * delta + Vec2::Y;
                for (lane, v) in quad(steps, inputs, uv, delta).into_iter().enumerate() {
                    let col = x + (lane & 1);
                    if col >= width || y + (lane >> 1) >= height {
                        continue;
                    }
                    let index = 4 * ((lane >> 1) * width + col);
                    // Blend SrcAlpha OneMinusSrcAlpha applies to alpha too.
                    // Decode destination RGB only for an sRGB render target.
                    let v = if blend {
                        let old = Vec4::from_array(std::array::from_fn(|k| {
                            let b = rows[index + k];
                            if encode && k < 3 {
                                crysirror_image::color::srgb8_to_linear(b)
                            } else {
                                b as f32 / 255.
                            }
                        }));
                        old.lerp(v, v.w.clamp(0., 1.))
                    } else {
                        v
                    };
                    for k in 0..4 {
                        rows[index + k] = if encode && k < 3 {
                            crysirror_image::color::linear_to_srgb8(v[k])
                        } else {
                            (v[k].clamp(0., 1.) * 255.).round() as u8
                        };
                    }
                }
            }
        }
    })
}

pub(in crate::native::bind::graphics) fn try_blit(
    e: &Engine,
    vm: &mut Runtime,
    src: Option<i32>,
    mat: Option<i32>,
    dst: Option<i32>,
    pass: i32,
) -> R<bool> {
    let (Some(mat), Some(dst), -1 | 0) = (mat, dst, pass) else {
        return Ok(false);
    };
    let m = material::material(e, vm, mat)?;
    let Some(sid) = m.shader else {
        return Ok(false);
    };
    let Ok(info) = material::shader_info(e, sid) else {
        return Ok(false);
    };
    let Some((ps, steps, blend)) = prepare_pass(e, sid, &info, &m) else {
        return Ok(false);
    };
    rendertexture::ensure_pixels(e, dst)?;
    let (w, h) = {
        let g = e.gfx()?;
        let Some(p) = g.textures.get(&dst) else {
            return Ok(false);
        };
        (p.width, p.height)
    };
    if w == 0 || h == 0 {
        return Ok(false);
    }
    let mut textures = Vec::new();
    for t in &ps.textures {
        let source = src
            .filter(|_| t.name == "_MainTex")
            .or_else(|| m.textures.get(&t.name)?.texture);
        textures.push(source.map(|id| texture(e, Some(id))).transpose()?);
    }
    let mut inputs = vec![];
    for (binding, t) in ps.textures.iter().zip(&textures) {
        inputs.push(if let Some(t) = t {
            let mut sampler = Sampler::new(&t.levels).map_err(anyhow_err)?;
            sampler.wrap = t.wrap;
            sampler.filter = t.filter;
            sampler.border = t.border;
            sampler.bias = t.bias;
            sampler.bottom_up = t.bottom_up;
            sampler.srgb = t.srgb;
            Input::Texture(sampler)
        } else {
            let default = info
                .texture_defaults
                .get(&binding.name)
                .map_or("gray", String::as_str);
            Input::Solid(Vec4::from_array(shader::default_texture_value(default)))
        });
    }
    let size = crysirror_image::rgba_len(w, h).map_err(anyhow_err)?;
    let mut bytes = if blend {
        let gfx = e.gfx()?;
        let old = &gfx.textures[&dst].rgba;
        if old.len() != size {
            return Err(host("invalid material blit target size"));
        }
        old.to_vec()
    } else {
        vec![0; size]
    };
    let encode = sampling(e, dst)?.3;
    paint(
        &mut bytes, w as usize, h as usize, &steps, &inputs, encode, blend,
    );
    let auto = rendertexture::auto_mips(e, dst)?;
    let mut gfx = e.gfx()?;
    let revision = gfx.revision();
    gfx.textures.insert(
        dst,
        Pixels {
            width: w,
            height: h,
            rgba: bytes.into(),
            revision,
        },
    );
    if auto {
        gfx.mip_chains.remove(&dst);
    }
    gfx.texture_updated(dst);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_blit_tints_rgb_preserves_alpha_and_odd_edges() {
        let zero = Arg::Literal(Vec4::ZERO);
        let steps = [
            Step {
                op: Op::Sample(0),
                dst: Dest(0, 15),
                args: [Arg::Reg(UV, [0, 1, 2, 3], false), zero, zero],
                sat: false,
            },
            Step {
                op: Op::Mad,
                dst: Dest(OUT, 7),
                args: [
                    Arg::Reg(0, [0; 4], false),
                    Arg::Literal(Vec4::new(0.8, 0.2, -0.5, 0.)),
                    Arg::Literal(Vec4::new(0.3, 0.1, 0.8, 0.)),
                ],
                sat: true,
            },
            Step {
                op: Op::Mov,
                dst: Dest(OUT, 8),
                args: [Arg::Reg(0, [3; 4], false), zero, zero],
                sat: false,
            },
        ];
        let image = [ImageSurface {
            width: 3,
            height: 3,
            rgba: (0..9u8)
                .flat_map(|i| [if i < 4 { 255 } else { 0 }, 0, 0, i])
                .collect(),
        }];
        let mut sampler = Sampler::new(&image).unwrap();
        sampler.filter = Filter::Point;
        let mut bytes = [0; 36];
        paint(
            &mut bytes,
            3,
            3,
            &steps,
            &[Input::Texture(sampler)],
            false,
            false,
        );
        for (i, px) in bytes.chunks_exact(4).enumerate() {
            assert_eq!(
                &px[..3],
                if i < 4 {
                    &[255, 77, 77]
                } else {
                    &[77, 26, 204]
                }
            );
            assert_eq!(px[3], i as u8);
        }
    }

    #[test]
    fn blit_blends_over_existing_target_in_the_correct_color_space() {
        let steps = [Step {
            op: Op::Mov,
            dst: Dest(OUT, 15),
            args: [Arg::Literal(Vec4::new(1., 0., 0., 0.5)); 3],
            sat: false,
        }];
        for (encode, expected) in [(false, 128), (true, 188)] {
            let mut bytes = [0, 0, 255, 255];
            paint(&mut bytes, 1, 1, &steps, &[], encode, true);
            assert_eq!(bytes, [expected, 0, expected, 191]);
        }
    }
}
