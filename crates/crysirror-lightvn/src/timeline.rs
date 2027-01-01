// SPDX-License-Identifier: MPL-2.0
//! Delayed commands count time from the start of the previous command.
//! Tracks and animation clocks remain owned by the shared scene and player.
use super::*;
use crysirror_core::service::EngineQuery;
use std::collections::VecDeque;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Timeline {
    actions: BTreeMap<u32, VecDeque<(u64, String)>>,
    waiting: Option<(String, Vec<String>)>,
}
impl Timeline {
    pub fn active(&self) -> bool {
        !self.actions.is_empty() || self.waiting.is_some()
    }
    pub fn waiting(&self) -> bool {
        self.waiting.is_some()
    }
    pub fn remove(&mut self, id: u32) {
        self.actions.remove(&id);
    }
    pub fn valid(&self) -> bool {
        self.actions.len() <= 1024
            && self.actions.values().map(|v| v.len()).sum::<usize>() <= 512
            && self
                .actions
                .values()
                .flatten()
                .all(|(_, cmd)| cmd.len() <= 4096)
            && self.waiting.as_ref().is_none_or(|(kind, n)| {
                kind.len() <= 64 && n.len() <= 256 && n.iter().all(|s| s.len() <= 512)
            })
    }
}
impl Player {
    pub(super) fn schedule(&mut self, h: &mut dyn HostServices, args: &[&str]) -> Result<()> {
        let [name, delay, cmd @ ..] = args else {
            bail!("invalid tweenListAdd")
        };
        let id = self
            .s
            .pictures
            .get(*name)
            .context("missing tweenListAdd owner")?
            .id;
        let ms = u64::try_from(self.s.evaluate(h, self.id, self.dict.as_deref(), delay)?)?;
        let actions = self.s.timeline.actions.entry(id).or_default();
        let due = actions
            .back()
            .map_or(h.now_ms(), |p| p.0)
            .checked_add(ms)
            .context("invalid tweenListAdd duration")?;
        actions.push_back((due, events::action(cmd)?));
        ensure!(self.s.timeline.valid(), "tweenListAdd limit");
        Ok(())
    }
    pub(super) fn poll_timeline(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let now = h.now_ms();
        let mut due = vec![];
        self.s.timeline.actions.retain(|id, q| {
            while q.front().is_some_and(|(t, _)| *t <= now) {
                due.push((q.pop_front().unwrap(), *id));
            }
            !q.is_empty()
        });
        due.sort_by_key(|((t, _), id)| (*t, *id));
        self.s
            .events
            .queue
            .extend(due.into_iter().map(|((_, cmd), _)| cmd));
        ensure!(self.s.events.queue.len() <= 512, "delayed command overflow");
        let Some((kind, names)) = self.s.timeline.waiting.as_ref() else {
            return Ok(());
        };
        for name in names {
            let pic = self.s.pictures.get(name);
            let button = self.s.choices.targets(name);
            match kind.as_str() {
                "animation_finish" | "アニメ終了" => {
                    if pic.is_some_and(|p| self.s.animations.finishing(p.id)) {
                        return Ok(());
                    }
                }
                "obj_destroy" | "個体消滅" => {
                    if pic.is_some() || button.is_some() {
                        return Ok(());
                    }
                    if let Some(&ch) = self.s.channels.get(sound::key(name))
                        && (self.audio.is_pending(ch) || h.audio_playing(self.id, ch)?)
                    {
                        return Ok(());
                    }
                }
                "tween_finish" | "演出終了" => {
                    for id in pic
                        .map(|p| p.id)
                        .into_iter()
                        .chain(button.into_iter().flatten())
                    {
                        let status: serde_json::Value = serde_json::from_slice(
                            &h.query_engine(self.id, EngineQuery::LayerMotion(id))?,
                        )?;
                        if self.s.timeline.actions.contains_key(&id)
                            || status["tracks"]
                                .as_array()
                                .context("motion status")?
                                .iter()
                                .any(|t| t["repeat"].as_i64() != Some(-1) && t["complete"] != true)
                        {
                            return Ok(());
                        }
                    }
                }
                _ => bail!("invalid wait mode"),
            }
        }
        self.s.timeline.waiting = None;
        Ok(())
    }
    pub(super) fn target_wait(&mut self, h: &mut dyn HostServices, args: &[&str]) -> Result<()> {
        let names = args[1..]
            .iter()
            .flat_map(|s| s.split(','))
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        self.s.timeline.waiting = Some((args[0].into(), names));
        ensure!(self.s.timeline.valid(), "invalid wait targets");
        self.poll_timeline(h)
    }
}
