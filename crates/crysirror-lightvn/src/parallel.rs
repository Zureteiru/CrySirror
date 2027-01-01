// SPDX-License-Identifier: MPL-2.0
//! Each parallel script gets one statement per tick, sharing the owner's
//! instruction budget. File jobs are dropped and reacquired on restore.
use super::*;
use std::mem::swap;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Scripts {
    jobs: BTreeMap<u32, Job>,
    machines: BTreeMap<u32, Machine>,
    serial: u32,
    pause: Option<u32>,
    #[serde(skip)]
    current: Option<u32>,
    #[serde(skip)]
    current_owner: Option<u32>,
    #[serde(skip)]
    pub done: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Machine {
    file: String,
    prefix: String,
    state: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Job {
    owner: Option<u32>,
    at: Location,
    stack: Vec<Location>,
    click: bool,
    blocked: bool,
    wait: Option<u64>,
    tail: Option<String>,
    #[serde(skip)]
    code: Code,
}
#[derive(Default)]
struct Code {
    script: Option<Arc<Script>>,
    loading: Option<Task<(Script, Option<Arc<Dictionary>>)>>,
}
impl Clone for Code {
    fn clone(&self) -> Self {
        Self {
            script: self.script.clone(),
            loading: None,
        }
    }
}
impl Job {
    fn exchange(&mut self, p: &mut Player) {
        swap(&mut self.at, &mut p.s.at);
        swap(&mut self.stack, &mut p.s.stack);
        swap(&mut self.click, &mut p.s.click);
        swap(&mut self.blocked, &mut p.s.events.blocked);
        swap(&mut self.wait, &mut p.s.wait);
        swap(&mut self.tail, &mut p.s.continuation);
        swap(&mut self.code.script, &mut p.script);
        swap(&mut self.code.loading, &mut p.loading);
    }
}
impl Scripts {
    pub fn active(&self) -> bool {
        !self.jobs.is_empty() || !self.machines.is_empty()
    }
    pub fn in_job(&self) -> bool {
        self.current.is_some()
    }
    pub fn paused(&self) -> bool {
        self.pause.is_some()
    }
    pub fn state(&self, id: u32) -> Option<&str> {
        self.machines.get(&id).map(|m| m.state.as_str())
    }
    pub fn remove(&mut self, id: u32) {
        self.machines.remove(&id);
        self.jobs.retain(|_, j| j.owner != Some(id));
        self.pause = self
            .pause
            .filter(|k| self.jobs.contains_key(k) || self.current == Some(*k));
    }
    pub fn valid(&self, root: &str) -> bool {
        let valid = |file: &str| {
            file.starts_with(&format!("{root}/"))
                && VfsPath::new(Mount::Asset, file).is_ok_and(|p| p.relative() == file)
        };
        self.jobs.len() <= 32
            && self.machines.len() <= 32
            && self.pause.is_none_or(|k| self.jobs.contains_key(&k))
            && self
                .machines
                .values()
                .all(|m| valid(&m.file) && m.prefix.len() + m.state.len() <= 1024)
            && self.jobs.iter().all(|(&k, j)| {
                k <= self.serial
                    && j.stack.len() <= 128
                    && j.stack.iter().chain([&j.at]).all(|a| {
                        valid(&a.file)
                            && a.repeats.len() <= 16
                            && a.locals.len() <= 4096
                            && a.repeats
                                .iter()
                                .all(|r| r.index <= r.end && r.command.len() <= 4096)
                    })
            })
    }
    fn launch(&mut self, file: String, label: Option<String>, owner: Option<u32>) -> Result<()> {
        ensure!(self.jobs.len() < 32, "parallel script limit");
        self.serial = self.serial.checked_add(1).context("script serial")?;
        self.jobs.insert(
            self.serial,
            Job {
                owner,
                at: Location {
                    entry_mode: EntryMode::Normal,
                    pause_through: None,
                    chain: None,
                    params: vec![],
                    shadows: Default::default(),
                    fixed: false,
                    file,
                    label,
                    locals: Default::default(),
                    pc: 0,
                    condition: None,
                    repeats: vec![],
                    disable_macros: false,
                },
                stack: vec![],
                click: false,
                blocked: false,
                wait: None,
                tail: None,
                code: Default::default(),
            },
        );
        Ok(())
    }
}
impl State {
    pub fn leave_scope(&mut self) {
        for key in std::mem::take(&mut self.at.locals) {
            self.vars.remove(&key);
            self.tracks.forget(&key);
            if let Some(old) = self.at.shadows.remove(&key) {
                self.vars.insert(key, old);
            }
        }
    }
}
impl Player {
    pub(super) fn parallel_control(&mut self, op: &str, a: &[&str]) -> Result<()> {
        let native = |file: &str| {
            if matches!(file, "現在" | "current") {
                Ok(self.s.at.file.clone())
            } else {
                path(&self.c.scripts, file)
            }
        };
        let jobs = &mut self.s.parallel;
        match (op, a) {
            ("parallel_script", [file] | [file, _]) => {
                jobs.launch(native(file)?, a.get(1).map(|s| s.to_string()), None)?
            }
            ("stateLoop", [name, file, prefix, state]) => {
                let id = self
                    .s
                    .pictures
                    .get(*name)
                    .context("unknown state owner")?
                    .id;
                ensure!(
                    prefix.len() + state.len() <= 1024 && jobs.machines.len() < 32,
                    "state loop limit"
                );
                jobs.machines.insert(
                    id,
                    Machine {
                        file: native(file)?,
                        prefix: prefix.to_string(),
                        state: state.to_string(),
                    },
                );
            }
            ("state", [name, state]) => {
                let id = self
                    .s
                    .pictures
                    .get(*name)
                    .context("unknown state owner")?
                    .id;
                let m = jobs.machines.get_mut(&id).context("state loop missing")?;
                ensure!(state.len() + m.prefix.len() <= 1024, "state name limit");
                if m.state != *state {
                    m.state = state.to_string();
                    jobs.jobs.retain(|_, j| j.owner != Some(id));
                    if jobs.current_owner == Some(id) {
                        jobs.done = true;
                    }
                    jobs.pause = jobs
                        .pause
                        .filter(|k| jobs.jobs.contains_key(k) || jobs.current == Some(*k));
                }
            }
            ("pauseLowerScripts", [value]) => {
                let Some(id) = jobs.current else {
                    // A foreground dialog owns its pause only for this call.
                    // Jobs launched above it must still be able to complete.
                    let paused = value.parse::<bool>()?;
                    ensure!(
                        paused
                            || self.s.at.pause_through.is_some()
                            || self.s.stack.iter().all(|s| s.pause_through.is_none()),
                        "another script owns pause"
                    );
                    self.s.at.pause_through = paused.then_some(jobs.serial);
                    return Ok(());
                };
                ensure!(
                    jobs.pause.is_none_or(|owner| id == owner),
                    "another script owns pause"
                );
                jobs.pause = value.parse::<bool>()?.then_some(id);
            }
            _ => bail!("invalid {op} operands"),
        }
        Ok(())
    }
    pub(super) fn poll_parallel(
        &mut self,
        h: &mut dyn HostServices,
        budget: &mut u32,
    ) -> Result<()> {
        let p = &mut self.s.parallel;
        let mut launch = vec![];
        for (&id, m) in &p.machines {
            if !p.jobs.values().any(|j| j.owner == Some(id)) {
                launch.push((id, m.file.clone(), format!("{}{}", m.prefix, m.state)));
            }
        }
        for (id, file, label) in launch {
            p.launch(file, Some(label), Some(id))?;
        }
        let cutoff = self
            .s
            .stack
            .iter()
            .chain([&self.s.at])
            .filter_map(|at| at.pause_through)
            .max()
            .unwrap_or(0);
        let keys = p
            .jobs
            .keys()
            .rev()
            .copied()
            .take_while(|k| *k > cutoff)
            .collect::<Vec<_>>();
        let mut loading = p.jobs.values().any(|j| j.code.loading.is_some());
        for key in keys {
            if *budget == 0 || self.s.parallel.pause.is_some_and(|owner| key < owner) {
                break;
            }
            let Some(mut job) = self.s.parallel.jobs.remove(&key) else {
                continue;
            };
            if job.code.script.is_none()
                && job.code.loading.is_none()
                && job.at.file == self.s.at.file
            {
                job.code.script = self.script.clone();
            }
            if loading && job.code.script.is_none() && job.code.loading.is_none() {
                self.s.parallel.jobs.insert(key, job);
                continue;
            }
            *budget -= 1;
            self.s.parallel.current = Some(key);
            self.s.parallel.current_owner = job.owner;
            self.s.parallel.done = false;
            job.exchange(self);
            let result = self.parallel_step(h);
            let done = self.s.parallel.done || self.s.parallel.current != Some(key);
            if done {
                self.s.leave_scope();
            }
            job.exchange(self);
            self.s.parallel.current = None;
            self.s.parallel.current_owner = None;
            result.with_context(|| format!("parallel {}:{}", job.at.file, job.at.pc))?;
            if done {
                if self.s.parallel.pause == Some(key) {
                    self.s.parallel.pause = None;
                }
            } else {
                loading |= job.code.loading.is_some();
                self.s.parallel.jobs.insert(key, job);
            }
            if self.s.dialog || self.s.halted {
                break;
            }
        }
        Ok(())
    }
    fn parallel_step(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if self.s.events.blocked || self.s.wait.is_some_and(|due| due > h.now_ms()) {
            return Ok(());
        }
        self.s.wait = None;
        if self.s.click {
            if self.s.pressed & (buttons::MOUSE_LEFT | buttons::ENTER | buttons::SPACE) == 0 {
                return Ok(());
            }
            self.s.click = false;
        }
        if let Some(t) = self.s.continuation.take() {
            return self.line_text(h, &t, true, false);
        }
        if !self.ready(h)? {
            return Ok(());
        }
        let code = self.script.clone().unwrap();
        let expanded;
        let line = if let Some(r) = self.s.at.repeats.last_mut() {
            expanded = r.command.replace("{}", &r.index.to_string());
            if r.index == r.end {
                self.s.at.repeats.pop();
            } else {
                r.index += 1;
            }
            &expanded
        } else if let Some(line) = code.line(self.s.at.pc) {
            self.s.at.pc += 1;
            line
        } else {
            self.s.parallel.done = true;
            return Ok(());
        };
        self.execute(h, line)?;
        ensure!(
            self.pending.is_none() && self.table.is_none(),
            "asynchronous command inside parallel script"
        );
        Ok(())
    }
}
