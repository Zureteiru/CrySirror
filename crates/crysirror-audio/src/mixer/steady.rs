// Copyright (c) 2026 CrySirror contributors. MPL-2.0.
//! Runs of output frames in which no control moves: every ramp is at rest, no
//! transport deadline is near and the source frames are already in the voice
//! buffers. They are mixed voice by voice with the gains taken once. The sample
//! arithmetic is the one of `Mixer::render`, in the same order, so the result is
//! bit-identical.
use super::*;

fn at_rest(ramp: &Ramp) -> bool {
    ramp.left == 0
}
impl Voice {
    /// `Some(true)` plays, `Some(false)` is paused; `None` needs the full path.
    fn steady(&self) -> Option<bool> {
        let moving = self.rewind_hold
            || self.stepped_gain.is_some()
            || self.resume_after.is_some()
            || self.stop_after_fade
            || self.pause_after_fade
            || self.gain_stop_after_fade
            || !at_rest(&self.doppler);
        if moving {
            return None;
        }
        if self.spec.paused {
            return Some(false);
        }
        let shaped = self.echo.is_some()
            || self.stereo_effect.is_some()
            || self.reflections.is_some()
            || self.reflection_pending
            || self.binaural.is_some()
            || self.binaural_pending
            || self.acoustic.is_some()
            || self.source_meter.is_some()
            || self.pcm16_gain.is_some()
            || self.cursor.gains.is_some();
        let plays = self.spec.transport_active
            && !self.source_ended
            && self.seek.as_ref().is_none_or(|s| !s.pending && s.error.is_none())
            && [&self.gain, &self.envelope, &self.pan].into_iter().all(at_rest)
            && self.stereo_gain.iter().all(at_rest);
        (plays && !shaped).then_some(true)
    }
    /// Output frames whose source frames, and the ones they interpolate with,
    /// are in the buffer and before the end of the source or of the loop.
    fn buffered_run(&self, step: f64) -> usize {
        let Some(mut end) = self.cursor.source.frame_count() else {
            return 0;
        };
        if let Some(points) = self.spec.loop_points.filter(|_| self.spec.looping) {
            end = end.min(points.end);
        }
        let end = end.min(self.cursor.start + self.cursor.count as u64);
        if end == 0 || step < 1e-3 || self.position < self.cursor.start as f64 {
            return 0;
        }
        (((end - 1) as f64 - self.position) / step).max(0.) as usize
    }
}
impl Mixer {
    /// Length of the steady run that starts now, at most `limit`; 0 when the
    /// next output frame needs the full path.
    pub(super) fn steady_run(
        &mut self,
        limit: usize,
        live: &[usize],
        spatial: &[Option<SpatialMix>],
        rates: &[f64],
    ) -> usize {
        #[cfg(test)]
        if tests::FULL_PATH_ONLY.get() {
            return 0;
        }
        if !self.groups.at_rest() {
            return 0;
        }
        let mut run = limit;
        for &index in live {
            let Some(v) = &self.voices[index] else {
                continue;
            };
            match v.steady() {
                None => return 0,
                Some(false) => {}
                Some(true) if spatial[index].is_some() => return 0,
                Some(true) => run = run.min(v.buffered_run(rates[index] * f64::from(v.doppler.value))),
            }
            if run == 0 {
                return 0;
            }
        }
        self.groups.step();
        for c in self.clients.values_mut() {
            c.dialogue_voices = 0;
        }
        for v in live.iter().filter_map(|&i| self.voices[i].as_ref()) {
            let c = self
                .clients
                .get_mut(&v.handle.client)
                .expect("registered voice client");
            if v.spec.bus == Bus::Voice
                && !v.spec.paused
                && v.spec.gain > 0.
                && c.level(Bus::Voice) > 0.
                && self.groups.output(v.mix_group) > 0.
            {
                c.dialogue_voices += 1;
            }
        }
        let steady = self.clients.values().all(|c| {
            let target = if c.dialogue_voices > 0 { c.ducking.gain } else { 1. };
            c.reverb.is_none() && at_rest(&c.duck) && c.duck.target == target
        });
        if steady { run } else { 0 }
    }
    /// Mixes the output frames `run`, which `steady_run` has accepted.
    pub(super) fn mix_steady(
        &mut self,
        out: &mut [StereoFrame],
        run: std::ops::Range<usize>,
        live: &[usize],
        rates: &[f64],
        taps: &[usize; 4],
    ) -> Result<()> {
        for c in self.clients.values_mut() {
            c.duck_output = c.duck.value;
        }
        let first = run.start;
        let out = &mut out[run];
        for &index in live {
            let Some(v) = &mut self.voices[index] else {
                continue;
            };
            v.age_frames = v.age_frames.saturating_add(out.len() as u64);
            if v.spec.paused {
                continue;
            }
            v.transport_frames = v.transport_frames.saturating_add(out.len() as u64);
            let c = &self.clients[&v.handle.client];
            let master_gain = c.level(Bus::Master);
            let mut gain = v.gain.value
                * v.envelope.value
                * c.level(v.spec.bus)
                * self.groups.output(v.mix_group);
            if v.spec.bus == Bus::Music {
                gain *= c.duck_output;
            }
            let pan = v.pan.value;
            let pan = (pan != 0.5).then(|| {
                [
                    (1. - pan).sqrt() * std::f32::consts::SQRT_2,
                    pan.sqrt() * std::f32::consts::SQRT_2,
                ]
            });
            let stereo = [v.stereo_gain[0].value, v.stereo_gain[1].value];
            let balance = v.balance.gains;
            let step = rates[index] * f64::from(v.doppler.value);
            let start = v.cursor.start;
            let buffer = &v.cursor.buffer[..v.cursor.count];
            for (offset, sample) in out.iter_mut().enumerate() {
                let index = v.position as u64;
                let t = (v.position - index as f64) as f32;
                let at = (index - start) as usize;
                let a = buffer[at];
                let b = if t == 0. { a } else { buffer[at + 1] };
                let mut s = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                v.source_peak = v.source_peak.max(s[0].abs()).max(s[1].abs());
                for (tap, &at) in v.source_taps.iter_mut().zip(taps) {
                    if at / 2 == first + offset {
                        *tap = s[at % 2];
                    }
                }
                if v.spec.swap_channels {
                    s.swap(0, 1);
                }
                if let Some(pan) = pan {
                    s[0] *= pan[0];
                    s[1] *= pan[1];
                }
                sample[0] += s[0] * gain * stereo[0] * balance[0] * master_gain;
                sample[1] += s[1] * gain * stereo[1] * balance[1] * master_gain;
                v.position += step;
            }
        }
        for sample in out {
            ensure!(
                sample.iter().all(|x| x.is_finite()),
                "non-finite mixed audio"
            );
            self.stats.peak = self.stats.peak.max(sample[0].abs()).max(sample[1].abs());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::open_pcm;
    use crysirror_core::service::PcmAudio;
    use std::cell::Cell;

    thread_local! {
        pub(super) static FULL_PATH_ONLY: Cell<bool> = const { Cell::new(false) };
    }
    fn source(rate: u32, frames: usize, tone: f32) -> Box<dyn AudioSource> {
        let samples = (0..frames).map(|i| {
            let x = (i as f32 * tone).sin() * 0.3;
            [x, x * -0.7 + 0.01]
        });
        open_pcm(PcmAudio::new(rate, samples.collect::<Vec<_>>()).unwrap())
    }
    /// A session with loops, resampling, a voice that ends, ducking, fades,
    /// pauses, a group and a second client.
    fn session(full_path_only: bool) -> (Vec<[u32; 2]>, Vec<(bool, u64)>, f32) {
        FULL_PATH_ONLY.set(full_path_only);
        let mut m = Mixer::default();
        let music = VoiceSpec { bus: Bus::Music, looping: true, gain: 0.6, fade_in_ms: 30., ..Default::default() };
        let music = m.play(1, source(44100, 50_000, 0.013), music).unwrap();
        let points = LoopPoints { start: 900, end: 7_300 };
        let ambience = VoiceSpec { bus: Bus::Sfx, looping: true, loop_points: Some(points), ..Default::default() };
        let ambience = m.play(2, source(22050, 9_000, 0.02), ambience).unwrap();
        m.set_pan(2, ambience, 0.3, 0.).unwrap();
        let (mut out, mut states) = (Vec::new(), Vec::new());
        let mut line = None;
        for block in 0..90 {
            match block {
                10 => line = Some(m.play(1, source(48000, 12_345, 0.05), VoiceSpec { bus: Bus::Voice, ..Default::default() }).unwrap()),
                35 => m.fade_gain(1, music, 0.2, 50.).unwrap(),
                45 => m.pause(2, ambience, true).unwrap(),
                50 => m.set_bus(1, Bus::Master, BusSettings { gain: 0.8, ..Default::default() }).unwrap(),
                55 => m.pause(2, ambience, false).unwrap(),
                60 => m.set_pan(1, music, 0.8, 20.).unwrap(),
                75 => m.stop(1, music, 100.).unwrap(),
                _ => {}
            }
            let mut frames = vec![[0.; 2]; 700 + block % 3 * 101];
            m.render(&mut frames).unwrap();
            out.extend(frames.iter().map(|f| f.map(f32::to_bits)));
            for (client, handle) in [(1, Some(music)), (2, Some(ambience)), (1, line)] {
                let Some(handle) = handle else { continue };
                let voice = m.voices[handle.slot as usize].as_ref().filter(|v| v.handle == handle);
                states.push((m.is_playing(client, handle), voice.map_or(0, |v| v.position.to_bits() ^ v.age_frames ^ v.transport_frames << 20)));
            }
        }
        FULL_PATH_ONLY.set(false);
        (out, states, m.stats().peak)
    }

    #[test]
    fn a_steady_run_is_bit_identical_to_the_full_path() {
        let (full, full_states, full_peak) = session(true);
        let (fast, fast_states, fast_peak) = session(false);
        assert!(full.iter().any(|f| f[0] != 0));
        assert_eq!(full.iter().zip(&fast).position(|(a, b)| a != b), None);
        assert_eq!((full_states, full_peak), (fast_states, fast_peak));
    }

    #[test]
    fn a_block_without_changes_takes_the_steady_path() {
        let mut m = Mixer::default();
        m.play(1, source(48000, 48_000, 0.01), VoiceSpec { looping: true, ..Default::default() }).unwrap();
        m.render(&mut [[0.; 2]; 8]).unwrap();
        assert_eq!(m.steady_run(500, &[0], &[None], &[1.]), 500);
        assert_eq!(m.steady_run(5000, &[0], &[None], &[1.]), 1024 - 1 - 8, "the rest of the buffer");
    }
}
