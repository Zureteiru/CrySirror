// SPDX-License-Identifier: MPL-2.0
//! Map and actor semantics. See https://wikiwiki.jp/lightvn/commands/Map
//! and https://wikiwiki.jp/lightvn/Map for Tiled export and character rows.
use super::*;
use serde_json::Value as Json;
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Tiles {
    layers: BTreeMap<String, Layer>,
    actors: BTreeMap<String, Actor>,
    selected: String,
    speed: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Layer {
    pub origin: [i32; 2],
    pub size: [u32; 2],
    pub cell: [u32; 2],
    pub data: Vec<u32>,
    map: String,
    id: u32,
    z: i32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Actor {
    id: u32,
    area: String,
    pos: [i32; 2],
    face: [i32; 2],
    speed: u64,
    offset: [i32; 2],
    sheet: Option<Json>,
    size: [u32; 2],
    frame: u64,
    motion: Option<(u64, [i32; 2], String)>,
}
pub(super) struct Load(Vec<(String, Layer, Json)>);
impl Tiles {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.layers.len() <= 128 && self.actors.len() <= 1024,
            "tile budget"
        );
        ensure!(
            self.speed <= 86_400_000
                && (self.selected.is_empty() || self.layers.contains_key(&self.selected)),
            "invalid walk selection"
        );
        for layer in self.layers.values() {
            ensure!(
                layer
                    .size
                    .iter()
                    .chain(&layer.cell)
                    .all(|n| (1..=8192).contains(n))
                    && layer.data.len() == (layer.size[0] * layer.size[1]) as usize
                    && (0..2).all(|i| layer.size[i] * layer.cell[i] <= 8192),
                "invalid tile grid"
            );
        }
        for a in self.actors.values() {
            let l = self.layers.get(&a.area).context("missing actor grid")?;
            ensure!(
                (1..=86400000).contains(&a.speed)
                    && l.walk(a.pos)
                    && a.size.iter().all(|n| (1..=8192).contains(n))
                    && matches!(a.face, [0, 1] | [0, -1] | [-1, 0] | [1, 0])
                    && a.motion
                        .as_ref()
                        .is_none_or(|(_, p, cmd)| l.walk(*p) && cmd.len() <= 4096),
                "invalid tile actor"
            );
        }
        Ok(())
    }
    pub(super) fn remove(&mut self, id: u32) {
        self.layers.retain(|_, l| l.id != id);
        if !self.layers.contains_key(&self.selected) {
            self.selected.clear();
        }
        self.actors
            .retain(|_, a| a.id != id && self.layers.contains_key(&a.area))
    }
    pub(super) fn cell(&self, name: &str) -> Option<[i32; 2]> {
        Some(self.actors.get(name)?.pos)
    }
    pub(super) fn position(&self, name: &str) -> Option<[f64; 2]> {
        Some(self.cell(name)?.map(f64::from))
    }
    pub(super) fn facing(&self, name: &str) -> Option<[i32; 2]> {
        Some(self.actors.get(name)?.face)
    }
    pub(super) fn layer(&self, name: &str) -> Option<&Layer> {
        self.layers.get(name)
    }
    pub(super) fn exists(&self, name: &str) -> bool {
        self.layers.values().any(|l| l.map == name) || self.layers.contains_key(name)
    }
}
fn direction(s: &str) -> Result<[i32; 2]> {
    Ok(match s {
        "down" | "下" => [0, 1],
        "up" | "上" => [0, -1],
        "left" | "左" => [-1, 0],
        "right" | "右" => [1, 0],
        _ => bail!("invalid tile direction"),
    })
}
impl Player {
    pub(super) fn face_tile(
        &mut self,
        h: &mut dyn HostServices,
        name: &str,
        dir: &str,
    ) -> Result<()> {
        let a = self
            .s
            .tiles
            .actors
            .get_mut(name)
            .context("not a tile character")?;
        a.face = direction(dir)?;
        a.frame = u64::MAX;
        self.tile_step(h)
    }
}

#[derive(Deserialize)]
struct Map {
    width: u32,
    height: u32,
    tilewidth: u32,
    tileheight: u32,
    layers: Vec<Plane>,
    tilesets: Vec<Atlas>,
    orientation: String,
}
#[derive(Deserialize)]
struct Plane {
    name: String,
    data: Vec<u32>,
    width: u32,
    height: u32,
    visible: bool,
    opacity: f32,
    #[serde(default)]
    offsetx: i32,
    #[serde(default)]
    offsety: i32,
}
#[derive(Deserialize)]
struct Atlas {
    firstgid: u32,
    image: String,
    imagewidth: u32,
    imageheight: u32,
    tilewidth: u32,
    tileheight: u32,
    columns: u32,
    #[serde(default)]
    margin: u32,
    #[serde(default)]
    spacing: u32,
}
impl Layer {
    fn walk(&self, [x, y]: [i32; 2]) -> bool {
        x >= 0
            && y >= 0
            && (x as u32) < self.size[0]
            && (y as u32) < self.size[1]
            && self
                .data
                .get(y as usize * self.size[0] as usize + x as usize)
                .is_some_and(|g| *g != 0)
    }
    fn pixel(&self, i: usize, t: i32, offset: i32) -> Result<i32> {
        Ok(i32::try_from(
            i64::from(self.origin[i]) + i64::from(t) * i64::from(self.cell[i]) + i64::from(offset),
        )?)
    }
}
fn load(data: &[u8], name: &str, dir: &str, [x, y, z, step]: [i32; 4]) -> Result<Load> {
    let mut map: Map = serde_json::from_slice(data)?;
    let (w, h) = (map.tilewidth, map.tileheight);
    ensure!(
        map.orientation == "orthogonal"
            && (1..=128).contains(&map.layers.len())
            && (1..=128).contains(&map.tilesets.len())
            && [w, h, map.width, map.height]
                .iter()
                .all(|i| (1..=8192).contains(i)),
        "unsupported Tiled map"
    );
    let size = [w * map.width, h * map.height];
    ensure!(
        size.iter().all(|i| *i <= 8192)
            && u64::from(map.width) * u64::from(map.height) * map.layers.len() as u64 <= 262144,
        "map bounds"
    );
    map.tilesets.sort_by_key(|a| a.firstgid);
    let mut out = vec![];
    let mut used = 0;
    for (i, plane) in map.layers.into_iter().enumerate() {
        ensure!(
            [plane.width, plane.height] == [map.width, map.height]
                && plane.data.len() == (map.width * map.height) as usize
                && (0.0..=1.).contains(&plane.opacity),
            "invalid Tiled layer"
        );
        let key = format!("{name}_{}", plane.name);
        let mut parts = vec![
            json!({"id":1,"order":[0,1],"rect":[0,0,size[0],size[1]],"paint":{"kind":"solid","color":[0,0,0,0]}}),
        ];
        for (pos, gid) in plane.data.iter().copied().enumerate() {
            if gid == 0 || !plane.visible {
                continue;
            }
            let a = map
                .tilesets
                .iter()
                .rev()
                .find(|s| s.firstgid <= gid)
                .context("unknown tile ID")?;
            ensure!(
                a.columns > 0
                    && a.tilewidth == w
                    && a.tileheight == h
                    && a.spacing < 8192
                    && gid < 0x10000000
                    && a.image.len() <= 512,
                "unsupported tileset"
            );
            let index = gid - a.firstgid;
            let left =
                u64::from(index % a.columns) * u64::from(w + a.spacing) + u64::from(a.margin);
            let top = u64::from(index / a.columns) * u64::from(h + a.spacing) + u64::from(a.margin);
            ensure!(
                left + u64::from(w) <= a.imagewidth.into()
                    && top + u64::from(h) <= a.imageheight.into(),
                "tile outside atlas"
            );
            let crop = [left, top, w.into(), h.into()];
            let asset = path(dir, &a.image)?;
            let id = parts.len() + 1;
            used += 1;
            ensure!(id <= 4096 && used <= 16384, "map render budget");
            parts.push(json!({"id":id,"parent":1,"order":[1,id],"rect":[pos as u32%map.width*w,pos as u32/map.width*h,w,h],"source_crop":crop,"paint":{"kind":"image","asset":asset}}));
        }
        let layer = Layer {
            map: name.into(),
            id: 0,
            data: plane.data,
            cell: [w, h],
            origin: [
                x.checked_add(plane.offsetx).context("tile x")?,
                y.checked_add(plane.offsety).context("tile y")?,
            ],
            size: [map.width, map.height],
            z: i32::try_from(i64::from(z) + i as i64 * i64::from(step))?,
        };
        let spec = json!({"rect":[layer.origin[0],layer.origin[1],size[0],size[1]],"opacity":(255.*plane.opacity)as u8,"transform":{"z":layer.z as f64*100.},"paint":{"kind":"snapshot","size":size,"layers":parts}});
        out.push((key, layer, spec));
    }
    Ok(Load(out))
}

impl Actor {
    fn paint(&self, frame: u64) -> Result<Json> {
        let row = match self.face {
            [0, 1] => 0,
            [0, -1] => 1,
            [-1, 0] => 2,
            [1, 0] => 3,
            _ => bail!("invalid tile facing"),
        } + if self.motion.is_some() { 4 } else { 0 };
        let [w, h] = self.size;
        let crop = [(frame % 4) as u32 * w, row * h, w, h];
        Ok(
            json!({"kind":"snapshot","size":self.size,"layers":[{"id":1,"order":[0,1],"rect":[0,0,w,h],"source_crop":crop,"paint":self.sheet}]}),
        )
    }
}
impl Player {
    pub(super) fn poll_tiles(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        let Some(platform::Pending::Tiles(task)) = self.pending.as_mut() else {
            bail!("missing tile task")
        };
        let Some(Load(layers)) = task.poll_owner()? else {
            return Ok(false);
        };
        self.pending = None;
        let mut ops = vec![];
        for (name, mut l, mut spec) in layers {
            ensure!(
                !self.s.pictures.contains_key(&name),
                "duplicate map layer {name}"
            );
            let id = self.s.layer_id(&name)?;
            l.id = id;
            spec["id"] = json!(id);
            spec["order"] = json!([l.z, id]);
            ops.push(json!({"op":"put","layer":spec}));
            self.s.pictures.insert(name.clone(), Picture { id });
            self.s.tiles.layers.insert(name, l);
        }
        self.s.tiles.validate()?;
        self.publish(h, json!(ops))?;
        Ok(true)
    }
    pub(super) fn tile_step(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        let mut ops = vec![];
        for a in self.s.tiles.actors.values_mut() {
            if a.motion.as_ref().is_some_and(|m| m.0 <= now) {
                let (_, p, cmd) = a.motion.take().unwrap();
                a.pos = p;
                a.frame = u64::MAX;
                if !cmd.is_empty() {
                    self.s.events.queue.push_back(cmd);
                }
            }
            if a.sheet.is_some() {
                let frame = now / a.speed.max(1) % 4;
                if frame != a.frame {
                    a.frame = frame;
                    ops.push(json!({"op":"set_paint","id":a.id,"paint":a.paint(frame)?}));
                }
            }
        }
        ensure!(self.s.events.queue.len() <= 512, "tile event limit");
        if !ops.is_empty() {
            self.publish(h, json!(ops))?
        }
        Ok(())
    }
    pub(super) fn tile_command(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[&str],
    ) -> Result<bool> {
        macro_rules! number {
            ($v:expr) => {
                self.s.evaluate(h, self.id, self.dict.as_deref(), $v)?
            };
        }
        match (op, args) {
            ("tilemap", [name, file, x, y, z, gap]) => {
                let xyz = [number!(x), number!(y), number!(z), number!(gap)];
                let fs = h.storage(self.id)?;
                let file = path("Maps", file)?;
                let name = name.to_string();
                ensure!(
                    self.pending.is_none()
                        && !self.s.tiles.exists(&name)
                        && !name.is_empty()
                        && name.len() <= 128,
                    "invalid tilemap request"
                );
                self.pending = Some(platform::Pending::Tiles(self.pool.spawn(move |token| {
                    let reader = fs.open_asset(&VfsPath::new(Mount::Asset, &file)?)?;
                    let data = crysirror_resource::io::read_all_checked(
                        reader.as_ref(),
                        4 << 20,
                        &|| token.check(),
                    )?;
                    let map = load(
                        &data,
                        &name,
                        file.rsplit_once('/').context("missing map folder")?.0,
                        xyz,
                    )?;
                    token.check()?;
                    Ok(map)
                })?));
            }
            ("walkArea", [name]) => {
                ensure!(
                    self.s.tiles.layers.contains_key(*name),
                    "unknown walk area {name}"
                );
                self.s.tiles.selected = name.to_string();
            }
            ("defaultWalkSpeed", [speed]) | ("walkSpeed", [_, speed]) => {
                let ms = u64::try_from(number!(speed))?;
                ensure!((1..=86400000).contains(&ms), "invalid walk speed");
                if op == "walkSpeed" {
                    self.s
                        .tiles
                        .actors
                        .get_mut(args[0])
                        .context("unknown walker")?
                        .speed = ms;
                } else {
                    self.s.tiles.speed = ms
                }
            }
            ("walkAreaCG" | "walkAreaTileChar", [name, file, rest @ ..]) => {
                let id = self.s.layer_id(name)?;
                let (sheet, rest, face) = match (op, rest) {
                    ("walkAreaCG", [_, _, _, _, _]) => (None, rest, [0, 1]),
                    ("walkAreaTileChar", [w, ht, _, _, _, _, _, dir]) => (
                        Some([u32::try_from(number!(w))?, u32::try_from(number!(ht))?]),
                        &rest[2..7],
                        direction(dir)?,
                    ),
                    _ => bail!("invalid walker arguments"),
                };
                let pos = [
                    number!(rest[0]).checked_sub(1).context("invalid x")?,
                    number!(rest[1]).checked_sub(1).context("invalid y")?,
                ];
                let z = number!(rest[2]);
                let delta = [number!(rest[3]), number!(rest[4])];
                let (paint, source) = if sheet.is_none()
                    && let Some(value) = self.animated_image(h, id, file)?
                {
                    value
                } else {
                    self.s.image(h, self.id, file)?
                };
                let size = sheet.unwrap_or(source);
                ensure!(
                    size.iter().all(|n| (1..=8192).contains(n)),
                    "invalid walker size"
                );
                if sheet.is_some() {
                    ensure!(
                        source == [4 * size[0], 8 * size[1]] && paint["kind"] == "image",
                        "tile character requires a 4 by 8 sheet"
                    )
                }
                let area = self.s.tiles.selected.clone();
                let l = self
                    .s
                    .tiles
                    .layers
                    .get(&area)
                    .context("walkArea must be selected first")?;
                ensure!(l.walk(pos), "walker outside walkable tiles");
                let z = l.z.checked_add(z).context("invalid depth")?;
                let mut offset = [0; 2];
                let mut xy = [0; 2];
                for i in 0..2 {
                    offset[i] = delta[i]
                        .checked_add((l.cell[i] as i32 - size[i] as i32) / 2)
                        .context("invalid offset")?;
                    xy[i] = l.pixel(i, pos[i], offset[i])?
                }
                let mut actor = Actor {
                    id,
                    area,
                    pos,
                    face,
                    speed: if self.s.tiles.speed == 0 {
                        250
                    } else {
                        self.s.tiles.speed
                    },
                    offset,
                    sheet: sheet.map(|_| paint.clone()),
                    size,
                    frame: 0,
                    motion: None,
                };
                actor.frame = h.now_ms() / actor.speed % 4;
                let paint = if sheet.is_some() {
                    actor.paint(actor.frame)?
                } else {
                    paint
                };
                self.publish(h,json!([{"op":"put","layer":{"id":id,"order":[z,id],"rect":[xy[0],xy[1],size[0],size[1]],"transform":{"z":z as f64*100.},"paint":paint}}]))?;
                self.s.pictures.insert(name.to_string(), Picture { id });
                self.s.tiles.actors.insert(name.to_string(), actor);
            }
            ("tileMoveX" | "tileMoveY" | "tileMoveX2" | "tileMoveY2", [name, value, rest @ ..]) => {
                let rest = rest.strip_suffix(&["skipNone"]).unwrap_or(rest);
                let (time, start, end) = match rest {
                    [a, b] => (None, *a, *b),
                    [t, a, b] => (Some(*t), *a, *b),
                    _ => bail!("invalid tile movement"),
                };
                let i = usize::from(op.contains('Y'));
                let shift = number!(value);
                let a = self.s.tiles.actors.get(*name).context("unknown walker")?;
                let mut dest = a.pos;
                dest[i] = if op.ends_with('2') {
                    dest[i].checked_add(shift).context("invalid tile target")?
                } else {
                    shift
                };
                let distance = dest[i].abs_diff(a.pos[i]);
                let sign = dest[i].cmp(&a.pos[i]) as i32;
                let l = self
                    .s
                    .tiles
                    .layers
                    .get(&a.area)
                    .context("missing walk area")?;
                let can = a.motion.is_none()
                    && distance != 0
                    && distance <= l.size[i]
                    && (1..=distance).all(|d| {
                        let mut p = a.pos;
                        p[i] += sign * d as i32;
                        l.walk(p)
                    });
                ensure!(
                    start.len() <= 4096 && end.len() <= 4096 && self.s.events.queue.len() < 511,
                    "tile action budget"
                );
                if !can {
                    if !end.is_empty() {
                        self.s.events.queue.push_back(end.into())
                    }
                    return Ok(true);
                }
                let target = l.pixel(i, dest[i], a.offset[i])?;
                let id = a.id;
                let ms = match time {
                    Some(t) if t.ends_with("ups") => {
                        let rate = t.trim_end_matches("ups").parse::<f64>()?;
                        ensure!(rate > 0. && rate.is_finite(), "invalid tile rate");
                        (1000. * f64::from(distance) / rate).round() as u64
                    }
                    Some(t) => u64::try_from(number!(t))?,
                    None => u64::from(distance) * a.speed,
                };
                ensure!(ms <= 86400000, "invalid tile duration");
                let a = self.s.tiles.actors.get_mut(*name).unwrap();
                a.face = [0, 0];
                a.face[i] = sign;
                a.frame = u64::MAX;
                a.motion = Some((h.now_ms().saturating_add(ms), dest, end.into()));
                if !start.is_empty() {
                    self.s.events.queue.push_back(start.into())
                }
                self.publish(h,json!([{"op":"begin_motion","id":id,"track":{"property":(["x","y"][i]),"to":target,"duration":ms}}]))?;
                self.tile_step(h)?;
            }
            (
                "tilemap" | "walkArea" | "walkAreaCG" | "walkAreaTileChar" | "defaultWalkSpeed"
                | "walkSpeed" | "tileMoveX" | "tileMoveY" | "tileMoveX2" | "tileMoveY2",
                _,
            ) => bail!("invalid {op} operands"),
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{Result as Io, service::FileSystem, state::Command};
    use crysirror_scene::layer::{LayerCommand, LayerSystem};
    #[derive(Default)]
    struct Host(u64, LayerSystem);
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> Io<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Io<()> {
            unreachable!()
        }
    }
    impl HostServices for Host {
        fn submit(&mut self, _: ClientId, _: &[Command]) -> Io<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            self.0
        }
        fn image_size(&mut self, _: ClientId, _: &str) -> Io<[u32; 2]> {
            Ok([128, 384])
        }
        fn submit_engine(&mut self, c: ClientId, _: u32, b: &[u8]) -> Io<()> {
            let msg: Json = serde_json::from_slice(b).unwrap();
            let commands: Vec<LayerCommand> =
                serde_json::from_value(msg["layers"].clone()).unwrap();
            self.1.apply_batch(c, &commands).unwrap();
            Ok(())
        }
    }
    fn map() -> Json {
        json!({"width":3,"height":1,"tilewidth":16,"tileheight":16,"orientation":"orthogonal",
 "tilesets":[{"firstgid":1,"image":"atlas.png","imagewidth":32,"imageheight":16,"tilewidth":16,"tileheight":16,"columns":2}],
 "layers":[{"name":"walk","width":3,"height":1,"visible":true,"opacity":1,"data":[1,2,0]}]})
    }
    #[test]
    fn map_checks_atlas_and_scene_bounds() -> Result<()> {
        let mut m = map();
        let parse = |m: &Json| load(&serde_json::to_vec(m)?, "map", "Maps", [100, 22, 4, 2]);
        let (name, layer, mut spec) = parse(&m)?.0.pop().unwrap();
        assert_eq!(name, "map_walk");
        assert_eq!(layer.pixel(0, 1, 2)?, 118);
        spec["id"] = json!(10);
        spec["order"] = json!([4, 10]);
        let mut h = Host::default();
        h.submit_engine(
            ClientId(1),
            1,
            &serde_json::to_vec(&json!({"layers":[{"op":"put","layer":spec}]}))?,
        )?;
        m["layers"][0]["data"] = json!([1, 3, 0]);
        assert!(parse(&m).is_err());
        m["layers"][0]["data"] = json!([1]);
        assert!(parse(&m).is_err());
        Ok(())
    }
    #[test]
    fn actor_timing_callbacks_and_tile_queries() -> Result<()> {
        let mut h = Host::default();
        let id = ClientId(1);
        let c = Config {
            scripts: "Scripts".into(),
            entry: "start.txt".into(),
            commands: None,
            canvas: [640, 480],
        };
        let mut p = Player {
            id,
            s: State::new(&c)?,
            c,
            dict: None,
            script: None,
            loading: None,
            table: None,
            pending: None,
            pool: TaskPool::new("tile-test", 1, 3)?,
            audio: PreparedAudioChannels::new(id),
        };
        let (name, l, _) = load(&serde_json::to_vec(&map())?, "map", "Maps", [0; 4])?
            .0
            .pop()
            .unwrap();
        p.s.tiles.layers.insert(name, l);
        assert!(p.s.tiles.exists("map"));
        p.tile_command(&mut h, "walkArea", &["map_walk"])?;
        p.tile_command(&mut h, "defaultWalkSpeed", &["200"])?;
        p.tile_command(
            &mut h,
            "walkAreaTileChar",
            &["npc", "a.png", "32", "48", "1", "1", "1", "0", "0", "down"],
        )?;
        p.face_tile(&mut h, "npc", "up")?;
        assert_eq!(p.s.tiles.facing("npc"), Some([0, -1]));
        p.tile_command(
            &mut h,
            "tileMoveX2",
            &["npc", "1", "5ups", "begin", "finish"],
        )?;
        assert_eq!(p.s.events.queue.pop_front().as_deref(), Some("begin"));
        h.0 = 199;
        p.tile_step(&mut h)?;
        assert!(p.s.events.queue.is_empty());
        h.0 = 200;
        p.tile_step(&mut h)?;
        assert_eq!(p.s.events.queue.pop_front().as_deref(), Some("finish"));
        assert_eq!(p.s.evaluate(&mut h, id, None, r#"lvTileX("npc")"#)?, 1);
        assert_eq!(p.s.evaluate(&mut h, id, None, r#"lvTileY("npc")"#)?, 0);
        p.tile_command(&mut h, "tileMoveX2", &["npc", "1", "begin", "blocked"])?;
        assert_eq!(p.s.events.queue.pop_front().as_deref(), Some("blocked"));
        Ok(())
    }
}
