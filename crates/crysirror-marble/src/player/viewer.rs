// SPDX-License-Identifier: MPL-2.0
//! Marble VIEW.S controller (00409e84 / 00409fc8). VIEW_0 specifies the
//! accessible tabs, not every numbered section is reachable. Page numbers
//! are zero based, thumbnail numbers one based. Only names and authored
//! canvas coordinates cross from the serial worker to the VM.
use super::*;
use std::collections::BTreeMap;

type Rect = [i32; 4];
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Tab(usize),
    Page(usize),
    Next,
    Prev,
    Exit,
    Slot(usize),
}
enum Entry {
    Images(Vec<String>),
    Scene(u16, String, String),
    Music(i32),
}
struct Page {
    art: Vec<String>,
    entries: BTreeMap<usize, Entry>,
}
struct Section {
    music: Option<i32>,
    pages: Vec<Page>,
    regions: Vec<(Target, Rect)>,
    plate: Option<String>,
    other: Option<String>,
    caption: Option<Rect>,
    percent: Option<[i32; 2]>,
}
pub(super) struct Viewer {
    sections: Vec<Section>,
    tabs: Vec<(Target, Rect)>,
    current: usize,
    page: usize,
    focus: Option<Target>,
    point: [i32; 2],
    picture: Option<(Vec<String>, usize)>,
    original_music: i32,
}
fn coords<const N: usize>(s: &str) -> Result<[i32; N]> {
    let mut values = s.split(',').map(str::trim);
    let mut a = [0; N];
    for n in &mut a {
        *n = i32::from(
            values
                .next()
                .context("missing VIEW coordinate")?
                .parse::<i16>()?,
        );
    }
    ensure!(values.next().is_none(), "extra VIEW coordinate");
    Ok(a)
}
fn bounds([x, y, w, h]: Rect) -> Result<Rect> {
    ensure!(
        x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= 800 && y + h <= 600,
        "VIEW rectangle exceeds canvas"
    );
    Ok([x, y, w, h])
}
fn rect(s: &str) -> Result<Rect> {
    let [x, y, r, b] = coords(s)?;
    bounds([x, y, r - x, b - y])
}
fn pairs<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<Vec<(&'a str, &'a str)>> {
    ensure!(lines.next() == Some("{"), "missing VIEW block");
    let mut fields = vec![];
    for row in lines {
        if row == "}" {
            return Ok(fields);
        }
        ensure!(fields.len() < 256, "VIEW record limit");
        let (key, value) = row.split_once(':').context("invalid VIEW field")?;
        fields.push((key, value.trim()));
    }
    bail!("unterminated VIEW block")
}
fn art(names: &str) -> Result<Vec<String>> {
    let names = names
        .split(',')
        .map(|v| component(v.trim()).map(|v| format!("gra/{v}")))
        .collect::<Result<Vec<_>>>()?;
    ensure!((1..=3).contains(&names.len()), "invalid VIEW page artwork");
    Ok(names)
}
fn rows<'a>(script: &'a Script, name: &str) -> Result<impl Iterator<Item = &'a str>> {
    Ok(script
        .lines
        .iter()
        .skip(script.label(name)?)
        .take_while(|s| !s.starts_with(':'))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with(';')))
}
impl Section {
    fn parse(script: &Script, name: &str) -> Result<Self> {
        let mut lines = rows(script, name)?;
        let fields = pairs(&mut lines)?;
        let value = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| *v)
                .with_context(|| format!("missing VIEW {key}"))
        };
        let mode = value("TYPE")?.parse::<u8>()?;
        let count = value("SET")?.parse::<usize>()?;
        ensure!(
            matches!(mode, 0 | 1) && (1..=128).contains(&count) || mode == 3 && count == 0,
            "invalid VIEW type or page count"
        );
        let [w, h] = coords(value("THM_SIZE")?)?;
        let mut section = Self {
            music: None,
            pages: vec![],
            regions: vec![],
            plate: None,
            other: None,
            caption: None,
            percent: None,
        };
        let mut keys = BTreeSet::new();
        for &(key, raw) in &fields {
            ensure!(keys.insert(key), "duplicate VIEW key {key}");
            let target = match key {
                "TYPE" | "SET" | "THM_SIZE" => continue,
                "GRA" if mode == 3 => continue,
                "MUSIC" => {
                    section.music = Some(raw.parse()?);
                    continue;
                }
                "PLATE" => {
                    section.plate = Some(format!("gra/{}", component(raw)?));
                    continue;
                }
                "PLATE2" => {
                    section.other = Some(format!("gra/{}", component(raw)?));
                    continue;
                }
                "CAPTION" => {
                    section.caption = Some(rect(raw)?);
                    continue;
                }
                "PER_NUM" => {
                    component(raw)?;
                    continue;
                }
                "PER_POS" => {
                    section.percent = Some(coords(raw)?);
                    continue;
                }
                "EXIT" => Target::Exit,
                "PREV" => Target::Prev,
                "NEXT" => Target::Next,
                key if key.starts_with('P') => {
                    let n = key[1..].parse()?;
                    ensure!(n < count, "invalid VIEW page shortcut");
                    Target::Page(n)
                }
                _ => {
                    let n = key.parse::<usize>()?;
                    ensure!((1..=64).contains(&n), "invalid VIEW slot");
                    let [x, y] = coords(raw)?;
                    section
                        .regions
                        .push((Target::Slot(n), bounds([x, y, w, h])?));
                    continue;
                }
            };
            section.regions.push((target, rect(raw)?));
        }
        if mode == 3 {
            let entries = section
                .regions
                .iter()
                .filter_map(|&(t, _)| match t {
                    Target::Slot(i) => Some((i, Entry::Music(i as i32))),
                    _ => None,
                })
                .collect();
            section.pages.push(Page {
                art: art(value("GRA")?)?,
                entries,
            });
        }
        let mut total = 0;
        for _ in 0..count {
            let mut artwork = None;
            let mut entries = BTreeMap::new();
            for (key, raw) in pairs(&mut lines)? {
                if key == "GRA" {
                    ensure!(artwork.is_none(), "duplicate VIEW page artwork");
                    artwork = Some(art(raw)?);
                    continue;
                }
                let n = key.parse::<usize>()?;
                ensure!(keys.contains(key) && n > 0, "missing VIEW slot geometry");
                let item = if mode == 0 {
                    let names = raw
                        .split(',')
                        .map(|x| component(x.trim()).map(|s| s.to_ascii_uppercase()))
                        .collect::<Result<Vec<_>>>()?;
                    total += names.len();
                    ensure!(names.len() <= 50 && total <= 2000, "VIEW image limit");
                    Entry::Images(names)
                } else {
                    let mut args = raw.splitn(3, ',');
                    let bit = args.next().unwrap().parse::<u16>()?;
                    let target =
                        component(args.next().context("missing VIEW replay script")?.trim())?;
                    ensure!(
                        bit < 1000
                            && !target.starts_with('$')
                            && !target.contains(char::is_whitespace),
                        "invalid VIEW replay target"
                    );
                    Entry::Scene(bit, target.to_owned(), args.next().unwrap_or("").to_owned())
                };
                ensure!(
                    entries.insert(n, item).is_none(),
                    "duplicate VIEW page slot"
                );
            }
            section.pages.push(Page {
                art: artwork.context("missing VIEW page graphics")?,
                entries,
            });
        }
        Ok(section)
    }
}
impl Viewer {
    pub(super) fn parse(script: &Script, entry: &str) -> Result<Self> {
        let mut tabs = vec![];
        let mut sections = vec![];
        let mut current = None;
        let mut names = BTreeSet::new();
        for (key, raw) in pairs(&mut rows(script, "VIEW_0")?)? {
            let id = key
                .strip_prefix('M')
                .context("invalid VIEW tab")?
                .parse::<u8>()?;
            ensure!(
                id > 0 && names.insert(id) && names.len() <= 8,
                "invalid VIEW tab index"
            );
            let label = format!("VIEW_{id}");
            let index = sections.len();
            if label.eq_ignore_ascii_case(entry) {
                current = Some(index);
            }
            tabs.push((Target::Tab(index), rect(raw)?));
            sections.push(Section::parse(script, &label)?);
        }
        Ok(Self {
            sections,
            tabs,
            current: current.context("unknown VIEW tab")?,
            page: 0,
            focus: None,
            point: [-1; 2],
            picture: None,
            original_music: 0,
        })
    }
    fn section(&self) -> &Section {
        &self.sections[self.current]
    }
    fn page(&self) -> &Page {
        &self.section().pages[self.page]
    }
    fn hit(&self, p: [i32; 2]) -> Option<Target> {
        self.tabs
            .iter()
            .chain(&self.section().regions)
            .find(|(_, [x, y, w, h])| {
                (*x..*x + *w).contains(&p[0]) && (*y..*y + *h).contains(&p[1])
            })
            .map(|&(target, _)| target)
    }
    fn unlocked(entry: &Entry, s: &State) -> bool {
        match entry {
            Entry::Images(names) => names.iter().any(|name| s.seen.contains(name)),
            Entry::Scene(bit, _, _) => s.vars.event(*bit),
            Entry::Music(_) => true,
        }
    }
    pub(super) fn draw(&self, s: &State, ops: &mut Vec<serde_json::Value>) {
        let page = self.page();
        let section = self.section();
        let mut id = 500;
        let mut put = |rect: Rect, paint: serde_json::Value, uv: [f32; 4]| {
            ops.push(json!({"op":"put","layer":{"id":id,"order":[id,id],"rect":rect,"paint":paint,"uv":uv}}));
            id += 1;
        };
        let whole = [0., 0., 1., 1.];
        if let Some((images, index)) = &self.picture {
            put(
                [0, 0, 800, 600],
                json!({"kind":"image","asset":format!("gra/{}",images[*index])}),
                whole,
            );
            return;
        }
        put(
            [0, 0, 800, 600],
            json!({"kind":"image","asset":page.art[0]}),
            whole,
        );
        for &(target, r) in self.tabs.iter().chain(&section.regions) {
            let [x, y, w, h] = r;
            let focused = self.focus == Some(target);
            if let Target::Slot(n) = target {
                let Some(entry) = page.entries.get(&n) else {
                    continue;
                };
                if !Self::unlocked(entry, s) {
                    let plate = if focused {
                        section.other.as_ref().or(section.plate.as_ref())
                    } else {
                        section.plate.as_ref()
                    };
                    if let Some(plate) = plate {
                        put(r, json!({"kind":"image","asset":plate}), [0., 0., 0.5, 1.])
                    } else {
                        put(r, json!({"kind":"solid","color":[0,0,0,255]}), whole)
                    }
                    continue;
                }
                if focused
                    && let Entry::Scene(_, _, caption) = entry
                    && !caption.is_empty()
                    && let Some(rect) = section.caption
                {
                    put(
                        rect,
                        json!({"kind":"text","font":"default","size":18,"text":caption}),
                        whole,
                    );
                }
            }
            if focused && let Some(art) = page.art.get(1) {
                put(
                    r,
                    json!({"kind":"image","asset":art}),
                    [
                        x as f32 / 800.,
                        y as f32 / 600.,
                        (x + w) as f32 / 800.,
                        (y + h) as f32 / 600.,
                    ],
                );
            }
        }
        if let Some([x, y]) = section.percent {
            let mut total = 0;
            let mut seen = 0;
            for page in &section.pages {
                for entry in page.entries.values() {
                    if let Entry::Images(images) = entry {
                        total += images.len();
                        seen += images.iter().filter(|k| s.seen.contains(*k)).count();
                    }
                }
            }
            let percent = 100 * seen / total.max(1);
            put(
                [x, y, 90, 32],
                json!({"kind":"text","font":"default","size":20,"text":format!("{percent}%")}),
                whole,
            );
        }
    }
}
impl Player {
    fn viewer_music(&mut self, h: &mut dyn HostServices, track: i32) -> Result<()> {
        if track == self.state.music {
            return Ok(());
        }
        if track > 0 {
            self.play(h, 0, &format!("M{track:02}"), true)?
        } else {
            self.audio.stop(h, 0, 0.)?;
        }
        self.state.music = track;
        Ok(())
    }
    pub(super) fn open_viewer(
        &mut self,
        h: &mut dyn HostServices,
        mut v: Box<Viewer>,
    ) -> Result<()> {
        v.original_music = self.state.music;
        if let Some(n) = v.section().music {
            self.viewer_music(h, n)?
        }
        self.modal = Some(modal::Modal::Viewer(v));
        self.dirty = true;
        Ok(())
    }
    pub(super) fn viewer_tick(
        &mut self,
        h: &mut dyn HostServices,
        input: InputFrame,
        edges: u64,
    ) -> Result<VmYield> {
        let Some(modal::Modal::Viewer(mut v)) = self.modal.take() else {
            bail!("missing Marble VIEW controller")
        };
        let back = edges & (buttons::ESCAPE | buttons::MOUSE_RIGHT) != 0;
        let confirm = edges & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) != 0;
        let left = edges & buttons::LEFT != 0;
        let right = edges & buttons::RIGHT != 0;
        self.dirty = true;
        if let Some((names, index)) = &mut v.picture {
            if back || (confirm && *index + 1 == names.len()) {
                v.picture = None;
            } else if left {
                *index = (*index + names.len() - 1) % names.len();
            } else if confirm || right {
                *index = (*index + 1) % names.len();
            }
        } else {
            let point = [input.pointer_x, input.pointer_y];
            if point != v.point || edges & buttons::MOUSE_LEFT != 0 {
                v.point = point;
                v.focus = v.hit(point);
            }
            if edges & (buttons::UP | buttons::DOWN) != 0 {
                let slots = v
                    .page()
                    .entries
                    .keys()
                    .map(|&n| Target::Slot(n))
                    .collect::<Vec<_>>();
                if !slots.is_empty() {
                    let len = slots.len();
                    let i = slots.iter().position(|t| Some(*t) == v.focus);
                    let next = if edges & buttons::UP != 0 {
                        (i.unwrap_or(0) + len - 1) % len
                    } else {
                        i.map_or(0, |n| (n + 1) % len)
                    };
                    v.focus = Some(slots[next]);
                }
            }
            let target = if back {
                Some(Target::Exit)
            } else if left {
                Some(Target::Prev)
            } else if right {
                Some(Target::Next)
            } else if edges & buttons::TAB != 0 {
                Some(Target::Tab((v.current + 1) % v.tabs.len()))
            } else if confirm {
                v.focus
            } else {
                None
            };
            let count = v.section().pages.len();
            match target {
                Some(Target::Exit) => {
                    self.viewer_music(h, v.original_music)?;
                    return Ok(VmYield::BudgetExhausted);
                }
                Some(Target::Tab(i)) => {
                    v.current = i;
                    v.page = 0;
                    v.focus = None;
                    if let Some(music) = v.section().music {
                        self.viewer_music(h, music)?
                    }
                }
                Some(Target::Prev) => v.page = (v.page + count - 1) % count,
                Some(Target::Next) => v.page = (v.page + 1) % count,
                Some(Target::Page(page)) => v.page = page,
                Some(Target::Slot(i)) => {
                    if let Some(entry) = v
                        .page()
                        .entries
                        .get(&i)
                        .filter(|e| Viewer::unlocked(e, &self.state))
                    {
                        match entry {
                            Entry::Images(names) => {
                                let unlocked = names
                                    .iter()
                                    .filter(|n| self.state.seen.contains(*n))
                                    .cloned()
                                    .collect();
                                v.picture = Some((unlocked, 0));
                            }
                            Entry::Scene(_, script, _) => {
                                let target = script.clone();
                                self.enter_replay(&target, Some(v))?;
                                return Ok(VmYield::BudgetExhausted);
                            }
                            Entry::Music(n) => self.viewer_music(h, *n)?,
                        }
                    }
                }
                None => {}
            }
        }
        self.modal = Some(modal::Modal::Viewer(v));
        Ok(if self.sound.is_some() {
            VmYield::BudgetExhausted
        } else {
            VmYield::WaitForInput
        })
    }
}
