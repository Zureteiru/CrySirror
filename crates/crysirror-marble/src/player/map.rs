// SPDX-License-Identifier: MPL-2.0
//! MAPCTRL differs across the two profiles. Marble64 uses :POS and
//! numbered marker rows (0044e0a8, 0044ee5c, 0044f2c8). Marble65 walks
//! a directed route graph (00450e58, 00452694, 00452abc).
use super::*;
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(super) enum Destination {
    Marker(u8),
    Route {
        place: u8,
        route: u8,
        script: String,
    },
    Leave,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Point {
    pub rect: [i32; 4],
    pub destination: Destination,
}
impl Point {
    fn valid(&self) -> bool {
        let [x, y, w, h] = self.rect;
        (-32776..=32767).contains(&x)
            && (-32776..=32767).contains(&y)
            && (1..=65536).contains(&w)
            && (1..=65536).contains(&h)
            && match &self.destination {
                Destination::Marker(n) => (1..=20).contains(n),
                Destination::Route {
                    place,
                    route,
                    script,
                } => *place < 30 && *route < 100 && component(script).is_ok(),
                Destination::Leave => true,
            }
    }
}
#[derive(Serialize, Deserialize)]
pub(super) struct Board {
    pub points: Vec<Point>,
    base: Option<u16>,
}
impl Board {
    pub fn valid(&self) -> bool {
        (1..=20).contains(&self.points.len()) && self.points.iter().all(Point::valid)
    }
    pub fn draw(
        &self,
        selected: usize,
        put: &mut impl FnMut(u32, [i32; 4], Option<serde_json::Value>),
    ) {
        let base = self
            .base
            .map_or_else(|| "gra/map1".to_owned(), |n| format!("gra/mapbase{n}"));
        put(
            290,
            [0, 0, 800, 600],
            Some(json!({"kind":"image","asset":base})),
        );
        for (i, p) in self.points.iter().enumerate() {
            let [x, y, _, _] = p.rect;
            if i == selected {
                put(
                    291,
                    p.rect,
                    Some(json!({"kind":"solid","color":[255,255,255,48]})),
                );
            }
            if self.base.is_some() {
                put(
                    300 + i as u32,
                    [x + 8, y + 8, 24, 24],
                    Some(json!({"kind":"image","asset":"gra/map_ball"})),
                );
            }
        }
    }
}
fn section<'a>(script: &'a Script, name: &str) -> Result<impl Iterator<Item = &'a str>> {
    Ok(script
        .lines
        .iter()
        .skip(script.label(name)?)
        .take_while(|v| !v.starts_with(':'))
        .map(String::as_str)
        .filter(|v| !v.is_empty() && !v.starts_with(';')))
}
fn fields(line: &str) -> Vec<&str> {
    line.split(',').map(str::trim).collect()
}
fn int(v: &str) -> Result<i32> {
    Ok(v.parse::<i16>()?.into())
}

impl State {
    pub(super) fn board(&mut self, data: &Script, label: Option<&str>) -> Result<()> {
        let mut points = Vec::new();
        let mut base = None;
        if let Some(label) = label {
            let mut coords = BTreeMap::new();
            for row in section(data, "POS")? {
                let f = fields(row);
                ensure!(matches!(f.len(), 3 | 5), "invalid MAPCTRL :POS");
                let index = f[0].parse::<usize>()?;
                ensure!(index < 50, "invalid MAPCTRL position");
                coords.insert(index, [int(f[1])?, int(f[2])?]);
            }
            let mut rows = section(data, label)?;
            let head = fields(rows.next().context("missing MAPCTRL header")?);
            ensure!(head.len() == 2, "invalid MAPCTRL header");
            base = Some(head[0].parse()?);
            if int(head[1])? == 0 {
                return Ok(());
            }
            for (i, row) in rows.enumerate() {
                let f = fields(row);
                ensure!(
                    i < 20 && (2..=3).contains(&f.len()),
                    "invalid MAPCTRL marker"
                );
                if let Some(guard) = f.get(2)
                    && !guard.is_empty()
                    && !self.vars.condition(guard)?
                {
                    continue;
                }
                let &[x, y] = coords
                    .get(&f[0].parse::<usize>()?)
                    .context("missing MAPCTRL position")?;
                points.push(Point {
                    rect: [x - 8, y - 8, 40, 40],
                    destination: Destination::Marker(i as u8 + 1),
                });
            }
        } else {
            let mut places = BTreeMap::new();
            let mut routes = BTreeMap::new();
            for row in section(data, "PLACE")? {
                let f = fields(row);
                ensure!((9..=14).contains(&f.len()), "invalid MAPCTRL place");
                let id = f[0].parse::<u8>()?;
                ensure!(id < 30, "MAPCTRL place limit");
                places.insert(id, f);
            }
            for row in section(data, "ROUTE")? {
                let f = fields(row);
                ensure!(
                    f.len() >= 3 && f.len() <= 63 && f.len() % 3 == 0,
                    "invalid MAPCTRL route"
                );
                let id = f[0].parse::<u8>()?;
                ensure!(id < 100, "MAPCTRL route limit");
                routes.insert(id, [f[1].parse::<u8>()?, f[2].parse::<u8>()?]);
            }
            let here = u8::try_from(self.vars.eval("V900")?)?;
            let current = places.get(&here).context("MAPCTRL missing current place")?;
            for token in &current[9..] {
                if token.is_empty() {
                    break;
                }
                let (value, reverse) = token
                    .strip_prefix('R')
                    .map_or((*token, false), |n| (n, true));
                let value = if let Some((n, guard)) = value.split_once('(') {
                    if !self.vars.condition(guard.trim_end_matches(')'))? {
                        continue;
                    }
                    n
                } else {
                    value
                };
                let route = value.parse::<u8>()?;
                if route == 0 {
                    continue;
                }
                let place =
                    routes.get(&route).context("MAPCTRL missing route")?[usize::from(!reverse)];
                let target = places.get(&place).context("MAPCTRL missing destination")?;
                let [x, y, r, b] = [
                    int(target[1])?,
                    int(target[2])?,
                    int(target[3])?,
                    int(target[4])?,
                ];
                ensure!(r > x && b > y, "MAPCTRL empty place bounds");
                let script = component(target[7])?.to_owned();
                points.push(Point {
                    rect: [x, y, r - x, b - y],
                    destination: Destination::Route {
                        place,
                        route,
                        script,
                    },
                });
            }
            points.push(Point {
                rect: [10, 535, 160, 60],
                destination: Destination::Leave,
            });
        }
        if !points.is_empty() {
            self.menu = Some(Menu::Board(Board { points, base }));
            self.selected = 0;
        }
        Ok(())
    }
}
impl Player {
    pub(super) fn choose_map(&mut self, h: &mut dyn HostServices, which: usize) -> Result<()> {
        let Some(Menu::Board(mut board)) = self.state.menu.take() else {
            bail!("Marble map not open")
        };
        match board.points.swap_remove(which).destination {
            Destination::Marker(n) => {
                self.state.vars.assign(&format!("V550={n}"))?;
                self.state.deadline = h.now_ms().saturating_add(500);
            }
            Destination::Leave => self.state.vars.assign("V022=0")?,
            Destination::Route {
                place,
                route,
                script,
            } => {
                let place_bit = 900 + u16::from(place);
                let route_bit = 800 + u16::from(route);
                self.state.vars.assign(&format!("V900={place}"))?;
                if self.state.vars.eval(&format!("F{place_bit}"))? != 0 {
                    self.companion(h, "MAPCTRL", sidecar::Action::Board(None))?;
                } else {
                    self.state
                        .vars
                        .assign(&format!("F{route_bit}=1;F{place_bit}=1;V022={place}"))?;
                    self.transfer(&script, true)?;
                }
            }
        }
        Ok(())
    }
}
