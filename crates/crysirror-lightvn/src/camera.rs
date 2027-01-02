// SPDX-License-Identifier: MPL-2.0
//! Light.vn Config/Commands.xml, transition and Map commands. Native camera
//! offsets are relative to drawing centres. Keep the sampled motion in world
//! space so a previous view never feeds back into the next tracking sample.
use super::*;
use crysirror_scene::{
    layer::{LayerSpec, Paint, PoseOffset, SpriteTransform},
    projection::sprite_model_matrix,
};
use std::collections::BTreeSet;
type Scene = BTreeMap<u32, LayerSpec>;

#[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub(super) enum View {
    #[default]
    Auto,
    Fixed,
    Flat,
    Perspective,
    LockY,
    LockXY,
}

pub(super) fn options<'a, 'b>(mut a: &'a [&'b str], fixed: bool) -> (&'a [&'b str], View) {
    let mut view = if fixed { View::Fixed } else { View::Auto };
    while a.len() > 1 {
        let v = match a.last().copied().unwrap() {
            "on_camera" | "カメラ付着" | "カメラ無視" | "nocamera" | "绑定视角" => {
                View::Fixed
            }
            "2DView" | "2D視点" | "2D视角" => View::Flat,
            "3DView" | "3D視点" | "3D视角" => View::Perspective,
            "lock_y" | "y軸固定" | "锁定Y轴" => View::LockY,
            "lock_xy" | "xy軸固定" | "锁定XY轴" => View::LockXY,
            _ => break,
        };
        if v == View::Fixed || (view != View::Fixed && !matches!(view, View::LockY | View::LockXY))
        {
            view = v
        }
        a = &a[..a.len() - 1];
    }
    (a, view)
}
#[derive(Clone, Serialize, Deserialize)]
struct Follow {
    id: u32,
    axes: [bool; 4],
    delta: [f32; 4],
    ms: f32,
    jump: bool,
    last: u64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Camera {
    mode3: bool,
    pose: [f32; 4],          // x, y, roll in degrees, z
    orbit: Option<[f32; 4]>, // distance, x/y/z angles
    follow: Option<Follow>,
    range: [Option<[f32; 2]>; 3],
    views: BTreeMap<u32, View>,
    filter: Option<(u32, f32)>,
    hidden: BTreeSet<u32>,
    sort: bool,
    depth: Option<bool>,
    orders: BTreeMap<u32, ([i32; 2], f32)>,
    dirty: bool,
}
fn world(scene: &Scene, id: u32) -> Result<[f32; 3]> {
    let mut layer = scene.get(&id).context("missing camera object")?;
    let mut p = [layer.rect[2] * 0.5, layer.rect[3] * 0.5, 0.];
    for _ in 0..64 {
        let mut t = layer.transform.clone();
        t.pose_offset = None;
        p = sprite_model_matrix(&t, layer.rect[0], layer.rect[1])
            .transform_point3(p.into())
            .to_array();
        ensure!(
            p.iter().all(|x| x.is_finite()),
            "invalid camera object position"
        );
        let Some(parent) = layer.parent else {
            return Ok(p);
        };
        layer = scene.get(&parent).context("missing camera parent")?;
    }
    bail!("camera parent cycle")
}
impl Camera {
    pub(super) fn valid(&self) -> bool {
        self.pose.iter().all(|x| x.is_finite())
            && self
                .range
                .iter()
                .flatten()
                .all(|r| r[0].is_finite() && r[1].is_finite() && r[0] <= r[1])
            && self.follow.as_ref().is_none_or(|f| {
                f.delta.iter().all(|x| x.is_finite()) && f.ms.is_finite() && f.ms >= 0.
            })
            && self
                .orbit
                .is_none_or(|o| o[0] > 0. && o.iter().all(|x| x.is_finite()))
            && self.filter.is_none_or(|(_, d)| d >= 0. && d.is_finite())
            && self.views.len() <= 8192
            && self.hidden.len() <= 8192
            && self.orders.len() <= 8192
            && self.orders.values().all(|(_, z)| z.is_finite())
    }
    pub(super) fn bind(&mut self, id: u32, view: View) {
        self.dirty |= self.mode3
            || self.depth.is_some()
            || self.pose != [0.; 4]
            || matches!(view, View::Perspective | View::LockY | View::LockXY);
        self.orders.remove(&id);
        self.hidden.remove(&id);
        if view == View::Auto {
            self.views.remove(&id);
        } else {
            self.views.insert(id, view);
        }
    }
    pub(super) fn remove(&mut self, id: u32) {
        self.bind(id, View::Auto);
        if self.follow.as_ref().is_some_and(|f| f.id == id) {
            self.follow = None;
        }
        if self.filter.is_some_and(|(i, _)| i == id) {
            self.filter = None;
            self.dirty = true;
        }
    }
    pub(super) fn active(&self) -> bool {
        self.follow.is_some() || self.dirty || self.filter.is_some() || self.sort
    }
    fn reset(&mut self) {
        self.pose = [0.; 4];
        self.orbit = None;
        self.follow = None;
        self.dirty = true
    }
    fn advance(&mut self, scene: &Scene, now: u64, cc: [f32; 2]) -> Result<()> {
        if let Some(f) = &mut self.follow {
            let [x, y, z] = world(scene, f.id)?;
            let target = if self.orbit.is_some() {
                [x - cc[0], y - cc[1], 0., z]
            } else {
                [x, y, scene[&f.id].transform.rotate.to_degrees(), z]
            };
            // The dictionary specifies approximate settling time, not the integrator.
            // Reach 99% of a static goal in that interval, independent of tick rate.
            let k = if f.jump || f.ms == 0. {
                1.
            } else {
                1. - 0.01f32.powf(now.saturating_sub(f.last) as f32 / f.ms)
            };
            f.last = now;
            f.jump = false;
            for (i, v) in self.pose.iter_mut().enumerate() {
                if f.axes[i] {
                    *v += (target[i] + f.delta[i] - *v) * k;
                }
            }
        }
        for (v, r) in self.pose.iter_mut().zip(self.range) {
            if let Some([lo, hi]) = r {
                *v = v.clamp(lo, hi)
            }
        }
        ensure!(self.valid(), "invalid camera state");
        Ok(())
    }
    pub(super) fn lens(&self, cc: [f32; 2]) -> SpriteTransform {
        let [x, y, r, z] = self.pose;
        let mut lens = SpriteTransform::default();
        let focal = cc[1] / (lens.camera_view_angle_deg.to_radians() * 0.5).tan();
        let [distance, rx, ry, rz] = self.orbit.unwrap_or([focal, 0., 0., 0.]);
        let m = sprite_model_matrix(
            &SpriteTransform {
                rotate_x: rx.to_radians(),
                rotate_y: ry.to_radians(),
                rotate: (rz + r).to_radians(),
                ..Default::default()
            },
            0.,
            0.,
        );
        lens.camera_target = [cc[0] + x, cc[1] + y, z];
        let d = m.transform_vector3([0., 0., distance].into()).to_array();
        lens.camera_eye = std::array::from_fn(|i| lens.camera_target[i] + d[i]);
        lens.camera_up = m.transform_vector3([0., -1., 0.].into()).to_array();
        lens
    }
    fn project(
        &self,
        l: &LayerSpec,
        view: View,
        cc: [f32; 2],
        lens: &SpriteTransform,
    ) -> SpriteTransform {
        let mut t = l.transform.clone();
        t.pose_offset = None;
        t.camera_enabled = false;
        t.billboard = false;
        if view == View::Fixed {
            return t;
        }
        if matches!(view, View::Perspective | View::LockY | View::LockXY)
            || (self.mode3 && view != View::Flat)
        {
            t.camera_enabled = true;
            t.camera_eye = lens.camera_eye;
            t.camera_up = lens.camera_up;
            t.camera_target = lens.camera_target;
            t.billboard = view == View::LockXY;
            if view == View::LockY {
                t.pose_offset = Some(PoseOffset {
                    rotation: [0., self.orbit.map_or(0., |o| o[2].to_radians()), 0.],
                    ..Default::default()
                })
            }
        } else if l.parent.is_none() && self.pose[..3] != [0.; 3] {
            let [x, y, r, _] = self.pose;
            let angle = -r.to_radians();
            let (sin, cos) = angle.sin_cos();
            let ax = l.rect[0] + if t.object_anchor { 0. } else { t.pivot_x };
            let ay = l.rect[1] + if t.object_anchor { 0. } else { t.pivot_y };
            let dx = ax - cc[0] - x;
            let dy = ay - cc[1] - y;
            t.pose_offset = Some(PoseOffset {
                translation: [
                    dx * cos - dy * sin + cc[0] - ax,
                    dx * sin + dy * cos + cc[1] - ay,
                    0.,
                ],
                rotation: [0., 0., angle],
                ..Default::default()
            });
        }
        t
    }
    fn batch(
        &mut self,
        scene: &Scene,
        now: u64,
        canvas: [u32; 2],
    ) -> Result<Vec<serde_json::Value>> {
        let cc = canvas.map(|v| v as f32 * 0.5);
        self.advance(scene, now, cc)?;
        let lens = self.lens(cc);
        let filter = self
            .filter
            .map(|(i, d)| world(scene, i).map(|p| (p, d)))
            .transpose()?;
        let mut ops = vec![];
        for (&id, l) in scene {
            let view = self.views.get(&id).copied().unwrap_or_default();
            let t = self.project(l, view, cc, &lens);
            if t != l.transform {
                t.validate()?;
                ops.push(json!({"op":"set_transform","id":id,"transform":t}));
            }
            let movable = view != View::Fixed;
            let p = if movable && (self.sort || filter.is_some()) {
                world(scene, id)?
            } else {
                [0.; 3]
            };
            let distance = |q: [f32; 3]| (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f32>().sqrt();
            let hide = movable && filter.is_some_and(|(q, d)| distance(q) > d);
            if hide && l.visible {
                self.hidden.insert(id);
                ops.push(json!({"op":"set_visible","id":id,"visible":false}));
            } else if !hide && self.hidden.remove(&id) && !l.visible {
                ops.push(json!({"op":"set_visible","id":id,"visible":true}));
            }
            if self.sort && movable {
                let z = -distance(lens.camera_eye);
                ensure!(z.is_finite(), "invalid camera sort distance");
                let order = [0, l.order[1]];
                let saved = self.orders.entry(id).or_insert((l.order, f32::NAN));
                if l.order != order {
                    saved.0 = l.order;
                    ops.push(json!({"op":"set_order","id":id,"order":order}));
                }
                if saved.1 != z {
                    saved.1 = z;
                    ops.push(json!({"op":"set_depth","id":id,"depth":z}));
                }
            } else if let Some((order, _)) = self.orders.remove(&id) {
                ops.push(json!({"op":"set_depth","id":id,"depth":null}));
                ops.push(json!({"op":"set_order","id":id,"order":order}));
            }
            if let Some(depth) = self.depth
                && let Paint::ProjectedMesh { frame, .. } = &l.paint
                && frame
                    .parts
                    .iter()
                    .any(|p| p.program.is_some() && p.depth_test != depth)
            {
                let mut paint = l.paint.clone();
                if let Paint::ProjectedMesh { frame, .. } = &mut paint {
                    for part in &mut Arc::make_mut(frame).parts {
                        if part.program.is_some() {
                            part.depth_test = depth;
                        }
                    }
                }
                ops.push(json!({"op":"set_paint","id":id,"paint":paint}));
            }
        }
        self.dirty = false;
        Ok(ops)
    }
}
fn follow_axes<'a, 'b>(mut args: &'a [&'b str]) -> Result<([bool; 4], &'a [&'b str])> {
    let mut axes = [false; 4];
    while let Some(token) = args.first() {
        let i = match *token {
            "x" => 0,
            "y" => 1,
            "r" => 2,
            _ => break,
        };
        ensure!(!axes[i], "duplicate camera axis");
        axes[i] = true;
        args = &args[1..];
    }
    if !axes.contains(&true) {
        axes = [true, true, false, false]
    }
    Ok((axes, args))
}
impl Player {
    fn camera_scene(&self, h: &mut dyn HostServices) -> Result<Scene> {
        self.s
            .pictures
            .values()
            .map(|p| Ok((p.id, objects::read(h, self.id, p.id)?)))
            .collect()
    }
    pub(super) fn poll_camera(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let c = &self.s.camera;
        // allowRender suspends presentation only. Owner-side tracking and
        // scene updates continue while the last displayed frame is held.
        if !c.active()
            && !c.mode3
            && c.depth.is_none()
            && c.pose == [0.; 4]
            && !c
                .views
                .values()
                .any(|v| matches!(v, View::Perspective | View::LockY | View::LockXY))
        {
            return Ok(());
        }
        let scene = self.camera_scene(h)?;
        let ops = self.s.camera.batch(&scene, h.now_ms(), self.c.canvas)?;
        if !ops.is_empty() {
            self.publish(h, json!(ops))?;
        }
        Ok(())
    }
    fn cam_num(&mut self, h: &mut dyn HostServices, s: &str) -> Result<f32> {
        let n = expr::eval(s, &mut self.s, h, self.id, self.dict.as_deref())?.num()? as f32;
        ensure!(n.is_finite(), "nonfinite camera operand");
        Ok(n)
    }
    pub(super) fn camera_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<()> {
        match (op, args) {
            ("cameraReset", []) => self.s.camera.reset(),
            ("camera_mode", [mode]) => {
                let three = match self.cam_num(h, mode)? {
                    0. => false,
                    3. => true,
                    _ => bail!("unknown camera mode"),
                };
                self.s.camera.reset();
                self.s.camera.mode3 = three;
            }
            ("cameraRangeReset", []) => self.s.camera.range = [None; 3],
            ("cameraRangeX" | "cameraRangeY" | "cameraRangeR", [min, max]) => {
                let (a, b) = (self.cam_num(h, min)?, self.cam_num(h, max)?);
                ensure!(a <= b, "inverted camera range");
                self.s.camera.range[match op {
                    "cameraRangeX" => 0,
                    "cameraRangeY" => 1,
                    _ => 2,
                }] = Some([a, b]);
            }
            ("cameraFollow" | "cameraFollow3D", ["false"]) => self.s.camera.follow = None,
            ("cameraFollow" | "cameraFollow3D", [name, rest @ ..]) => {
                let id = self
                    .s
                    .pictures
                    .get(*name)
                    .context("unknown camera target")?
                    .id;
                let jump = matches!(
                    rest.last(),
                    Some(&("startAtTarget" | "対象位置から" | "从目标位置" | "true"))
                );
                let rest = if jump { &rest[..rest.len() - 1] } else { rest };
                let mut delta = [0.; 4];
                let (axes, ms, orbit) = if op == "cameraFollow3D" {
                    ensure!(
                        (6..=7).contains(&rest.len()),
                        "cameraFollow3D expects distance, angles and pan"
                    );
                    let mut o = [0.; 4];
                    for (v, s) in o.iter_mut().chain(&mut delta[..2]).zip(rest) {
                        *v = self.cam_num(h, s)?;
                    }
                    ensure!(o[0] > 0., "invalid following distance");
                    ([true, true, false, true], rest.get(6), Some(o))
                } else {
                    let (mut axes, numbers) = follow_axes(rest)?;
                    let count = axes.iter().filter(|&&v| v).count();
                    if axes == [true, true, false, false] && numbers.len() == 4 {
                        axes[3] = true;
                    }
                    let n = count + usize::from(axes[3]);
                    ensure!(numbers.len() <= n + 1, "too many camera offsets");
                    for (i, s) in (0..4).filter(|&i| axes[i]).zip(numbers) {
                        delta[i] = self.cam_num(h, s)?;
                    }
                    (axes, numbers.get(n), None)
                };
                let ms = ms
                    .map(|s| self.cam_num(h, s))
                    .transpose()?
                    .unwrap_or_default();
                ensure!(ms >= 0., "negative camera follow time");
                let c = &mut self.s.camera;
                if orbit.is_some() {
                    c.mode3 = true;
                }
                c.orbit = orbit;
                c.follow = Some(Follow {
                    id,
                    axes,
                    delta,
                    ms,
                    jump,
                    last: h.now_ms(),
                });
            }
            ("objectSortByCameraZ" | "objectDepthTest", [v]) => {
                let on = match *v {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => bail!("expected render boolean"),
                };
                if op == "objectSortByCameraZ" {
                    self.s.camera.sort = on
                } else {
                    self.s.camera.depth = Some(on);
                }
            }
            ("renderFilterObj", [target, radius]) => {
                let id = self
                    .s
                    .pictures
                    .get(*target)
                    .context("missing render filter target")?
                    .id;
                let d = self.cam_num(h, radius)?;
                ensure!(d >= 0., "negative render filter radius");
                self.s.camera.filter = Some((id, d));
            }
            ("direction", [viewer, dir]) => return self.face_tile(h, viewer, dir),
            ("lookAt", [pattern, target]) => {
                let scene = self.camera_scene(h)?;
                let id = self
                    .s
                    .pictures
                    .get(*target)
                    .context("unknown lookAt target")?
                    .id;
                let [tx, ty, _] = world(&scene, id)?;
                let mut found = false;
                for name in self.s.names(pattern)? {
                    if self.s.tiles.facing(&name).is_none() {
                        continue;
                    }
                    found = true;
                    let viewer = self
                        .s
                        .pictures
                        .get(&name)
                        .context("missing tile character")?
                        .id;
                    let [x, y, _] = world(&scene, viewer)?;
                    let (dx, dy) = (tx - x, ty - y);
                    if dx == 0. && dy == 0. {
                        continue;
                    }
                    let dir = if dx.abs() > dy.abs() {
                        if dx > 0. { "right" } else { "left" }
                    } else if dy > 0. {
                        "down"
                    } else {
                        "up"
                    };
                    self.face_tile(h, &name, dir)?;
                }
                ensure!(found, "no tile viewers matched");
                return Ok(());
            }
            _ => bail!("unsupported {op} camera operands"),
        }
        self.s.camera.dirty = true;
        self.poll_camera(h)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn scene() -> Scene {
        [(1,650.),(2,850.)].into_iter().map(|(id,x)|{
            let layer=json!({"id":id,"rect":[x,350.,20.,20.],"order":[5,id],"paint":{"kind":"group"}});
            (id,serde_json::from_value(layer).unwrap())
        }).collect()
    }
    #[test]
    fn camera_tracks_world_once_and_clamps() -> Result<()> {
        let mut scene = scene();
        let mut c = Camera::default();
        c.follow = Some(Follow {
            id: 1,
            axes: [true, true, false, false],
            delta: [-640., -360., 0., 0.],
            ms: 200.,
            jump: true,
            last: 0,
        });
        c.range[0] = Some([-10., 10.]);
        let ops = c.batch(&scene, 1, [1280, 720])?;
        assert_eq!(c.pose, [10., 0., 0., 0.]);
        for op in ops {
            let id = op["id"].as_u64().unwrap() as u32;
            scene.get_mut(&id).unwrap().transform =
                serde_json::from_value(op["transform"].clone())?;
        }
        assert_eq!(world(&scene, 1)?, [660., 360., 0.]);
        assert!(c.batch(&scene, 202, [1280, 720])?.is_empty());
        c.range = [None; 3];
        c.batch(&scene, 402, [1280, 720])?;
        assert!((c.pose[0] - 19.9).abs() < 0.001);
        c.reset();
        assert_eq!(c.batch(&scene, 403, [1280, 720])?.len(), 2);
        Ok(())
    }
    #[test]
    fn camera_filter_restores_only_owned_visibility() -> Result<()> {
        let mut s = scene();
        let mut c = Camera::default();
        c.filter = Some((1, 150.));
        c.bind(2, View::Fixed);
        assert!(c.batch(&s, 0, [1280, 720])?.is_empty());
        c.bind(2, View::Auto);
        assert_eq!(c.batch(&s, 1, [1280, 720])?[0]["visible"], false);
        s.get_mut(&2).unwrap().visible = false;
        c.remove(1);
        assert_eq!(c.batch(&s, 2, [1280, 720])?[0]["visible"], true);
        assert!(c.batch(&s, 3, [1280, 720])?.is_empty());
        Ok(())
    }
    #[test]
    fn camera_projection_neutral_plane_and_range_validation() -> Result<()> {
        let mut c = Camera {
            mode3: true,
            ..Default::default()
        };
        let s = scene();
        let cc = [640., 360.];
        let lens = c.lens(cc);
        let t = c.project(&s[&1], View::Auto, cc, &lens);
        let p =
            crysirror_scene::projection::project_world_point(&t, [660., 360., 0.], [1280., 720.])
                .unwrap();
        assert!((p.x - 660.).abs() < 0.001 && (p.y - 360.).abs() < 0.001);
        assert!(!c.project(&s[&2], View::Flat, cc, &lens).camera_enabled);
        c.range[0] = Some([2., 1.]);
        assert!(!c.valid());
        assert!(follow_axes(&["x", "x"]).is_err());
        assert!(matches!(
            options(&["a", "b", "カメラ付着"], false),
            (["a", "b"], View::Fixed)
        ));
        Ok(())
    }

    #[test]
    fn camera_distance_order_round_trips_through_shared_scene() -> Result<()> {
        use crysirror_scene::layer::{LayerCommand, LayerSystem};
        let client = crysirror_core::state::ClientId(1);
        let mut layers = LayerSystem::default();
        let mut scene = scene();
        for layer in scene.values_mut() {
            layer.paint = Paint::Solid { color: [255; 4] };
            let cmd = serde_json::from_value(json!({"op":"put","layer":layer}))?;
            layers.apply_batch(client, &[cmd])?;
        }
        let mut c = Camera {
            sort: true,
            ..Default::default()
        };
        let canvas = [1280, 720];
        let ids = |l: &LayerSystem| -> Result<Vec<u32>> {
            Ok(l.frame(canvas)?.iter().map(|p| p.id).collect())
        };
        assert_eq!(ids(&layers)?, [1, 2]);
        for sort in [true, false] {
            c.sort = sort;
            let ops: Vec<LayerCommand> =
                serde_json::from_value(json!(c.batch(&scene, 1, canvas)?))?;
            layers.apply_batch(client, &ops)?;
            for (&id, l) in &mut scene {
                *l = layers.get(client, id).unwrap().clone();
            }
            assert_eq!(ids(&layers)?, if sort { [2, 1] } else { [1, 2] });
        }
        assert_eq!(scene[&1].order, [5, 1]);
        Ok(())
    }

    #[test]
    fn camera_orbit_follows_panned_group_and_hold_keeps_pose() -> Result<()> {
        let mut c = Camera {
            mode3: true,
            orbit: Some([350., 8., -35., 12.]),
            ..Default::default()
        };
        c.follow = Some(Follow {
            id: 2,
            axes: [true, true, false, true],
            delta: [0., -50., 0., 0.],
            ms: 100.,
            jump: true,
            last: 0,
        });
        let mut s = scene();
        s.get_mut(&2).unwrap().parent = Some(1);
        let canvas = [1280, 720];
        c.batch(&s, 5, canvas)?;
        let lens = c.lens([640., 360.]);
        assert_eq!(lens.camera_target, [1510., 660., 0.]);
        let radius = (0..3)
            .map(|i| (lens.camera_eye[i] - lens.camera_target[i]).powi(2))
            .sum::<f32>()
            .sqrt();
        assert!((radius - 350.).abs() < 0.001);
        c.follow = None;
        s.get_mut(&1).unwrap().rect[1] = 50.;
        c.batch(&s, 105, canvas)?;
        assert_eq!(lens, c.lens([640., 360.]));
        Ok(())
    }
}
