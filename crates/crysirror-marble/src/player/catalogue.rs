// SPDX-License-Identifier: MPL-2.0
//! SELTREE's loader survives in Marble65 at 0043cdec, the two menu
//! consumers are 0043a664 / 0043d304. SYS_FLASHBAK instead uses parallel
//! caption and script lists (00413cd8). The script load hook 0041426c
//! unlocks the matching script and its preceding heading.
use super::*;

const PAGE: usize = 15;
#[derive(Serialize, Deserialize)]
pub(super) struct Catalogue {
    replay: bool,
    items: Vec<(String, String)>,
    page: usize,
}
impl Catalogue {
    pub fn valid(&self) -> bool {
        self.items.len() <= 2000
            && self.page <= self.items.len().saturating_sub(1) / PAGE
            && self
                .items
                .iter()
                .all(|(caption, target)| caption.len() <= 256 && valid_target(target))
    }
    fn visible(&self) -> &[(String, String)] {
        let start = self.page * PAGE;
        &self.items[start..self.items.len().min(start + PAGE)]
    }
    pub fn len(&self) -> usize {
        self.visible().len() + usize::from(self.items.len() > PAGE) + 1
    }
    pub fn caption(&self, i: usize) -> String {
        if let Some((caption, _)) = self.visible().get(i) {
            caption.clone()
        } else if i + 1 == self.len() {
            "Cancel".into()
        } else {
            "Next page".into()
        }
    }
}
fn valid_target(s: &str) -> bool {
    let (file, label) = s.split_once(':').unwrap_or((s, ""));
    component(file).is_ok()
        && !file.starts_with('$')
        && !file.contains(char::is_whitespace)
        && label.len() <= 128
}
fn stem(file: &str) -> String {
    let mut name = file.to_ascii_uppercase();
    if name.ends_with(".S") {
        name.truncate(name.len() - 2);
    }
    name
}
impl State {
    pub(super) fn unlock(&mut self) -> Result<()> {
        let name = stem(&self.cursor.path);
        ensure!(
            self.visited.len() < 2000 || self.visited.contains(&name),
            "Marble visited script limit"
        );
        self.visited.insert(name);
        Ok(())
    }
    pub(super) fn catalogue(&mut self, script: Script, tree: Option<u8>) -> Result<()> {
        let mut items = Vec::new();
        if let Some(group) = tree {
            ensure!(group < 7, "SELTREE group limit");
            let mut current = 0;
            let mut rows = 0;
            let mut visible = [false; 10];
            for line in script.lines {
                if line.eq_ignore_ascii_case("ALLEND") {
                    break;
                }
                if line.eq_ignore_ascii_case("END") {
                    current += 1;
                    if current > group {
                        break;
                    }
                    continue;
                }
                if current != group || line.is_empty() || line.starts_with(';') {
                    continue;
                }
                let row = line.trim_start_matches(' ');
                let depth = line.len() - row.len();
                let mut columns = row.split(',').map(str::trim);
                let name = columns.next().unwrap_or("");
                let bit = columns.next().unwrap_or("0").parse::<u16>()?;
                let target = columns.next().unwrap_or("");
                ensure!(
                    depth < 10 && bit < 10000 && columns.next().is_none() && rows < 500,
                    "invalid SELTREE row"
                );
                rows += 1;
                if rows == 1 {
                    continue;
                }
                visible[depth] = (depth == 0 || visible[depth - 1])
                    && self.vars.eval(&format!("T{bit:04}"))? != 0;
                visible[depth + 1..].fill(false);
                if visible[depth] && !target.is_empty() {
                    items.push((format!("{}{name}", "  ".repeat(depth)), target.to_owned()));
                }
            }
            ensure!(rows > 0, "missing SELTREE group {group}");
        } else {
            let mut settings = false;
            for line in script.lines {
                if line.eq_ignore_ascii_case(":END") {
                    break;
                }
                if line.starts_with(':') {
                    settings = line.eq_ignore_ascii_case(":SETTING");
                    continue;
                }
                if settings || line.is_empty() || line.starts_with(['*', ';']) {
                    continue;
                }
                let (caption, file) = line.split_once(',').context("invalid SYS_FLASHBAK row")?;
                let file = component(file.trim())?;
                if self.visited.contains(&stem(file)) {
                    ensure!(items.len() < 2000, "Marble replay limit");
                    items.push((caption.trim().to_owned(), format!("k_{file}")));
                }
            }
        }
        let catalogue = Catalogue {
            replay: tree.is_none(),
            items,
            page: 0,
        };
        ensure!(catalogue.valid(), "invalid Marble catalogue target");
        self.menu = Some(Menu::Catalogue(catalogue));
        self.selected = 0;
        Ok(())
    }
}
// 00415c44 saves the return context outside the scenario stack. VEND
// (00417350) must also return after a chain replaced that stack.
pub(super) struct Replay {
    cursor: Cursor,
    calls: Vec<Cursor>,
    music: i32,
    viewer: Option<Box<viewer::Viewer>>,
}
impl Player {
    pub(super) fn end_replay(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some(Replay {
            cursor,
            calls,
            music,
            viewer,
        }) = self.replay.take()
        {
            self.state.cursor = cursor;
            self.state.calls = calls;
            self.script = None;
            self.audio.shutdown(h)?;
            self.state.music = music;
            if music > 0 {
                self.play(h, 0, &format!("M{music:02}"), true)?;
            }
            if let Some(viewer) = viewer {
                self.modal = Some(modal::Modal::Viewer(viewer));
                self.dirty = true;
            } else {
                self.companion(h, "SYS_FLASHBAK", sidecar::Action::Catalogue(None))?;
            }
        }
        Ok(())
    }
    pub(super) fn enter_replay(
        &mut self,
        target: &str,
        viewer: Option<Box<viewer::Viewer>>,
    ) -> Result<()> {
        ensure!(self.replay.is_none(), "nested Marble replay");
        self.replay = Some(Replay {
            cursor: std::mem::take(&mut self.state.cursor),
            calls: std::mem::take(&mut self.state.calls),
            music: self.state.music,
            viewer,
        });
        self.transfer(target, false)
    }
    pub(super) fn choose_catalogue(&mut self, i: usize) -> Result<()> {
        let Some(Menu::Catalogue(menu)) = &mut self.state.menu else {
            bail!("missing Marble catalogue")
        };
        self.state.selected = 0;
        if let Some((_, target)) = menu.visible().get(i) {
            let target = target.clone();
            let replay = menu.replay;
            self.state.menu = None;
            if replay {
                self.enter_replay(&target, None)?;
            } else {
                self.transfer(&target, true)?;
            }
        } else if i + 1 == menu.len() {
            self.state.menu = None;
        } else {
            menu.page = (menu.page + 1) % menu.items.len().div_ceil(PAGE);
        }
        Ok(())
    }
}
