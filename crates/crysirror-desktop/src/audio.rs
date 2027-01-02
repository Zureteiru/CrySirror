// SPDX-License-Identifier: MPL-2.0
//! Desktop lifecycle glue. Voice scheduling/buses and devices belong to the engine.
use anyhow::Result;
use crysirror_runtime::Runtime;

#[cfg(all(any(target_os = "macos", target_os = "windows", target_os = "linux"), feature = "audio"))]
mod debug_speed;

// WASAPI can request more than a frame at startup. Leave room for that
// initial pull and a synchronous window/surface change before the next mix.
#[cfg(all(windows, feature = "audio"))]
const START_FRAMES: usize = crysirror_audio::pcm_output::OUTPUT_RATE as usize * 60 / 1000;

#[cfg(all(windows, feature = "audio"))]
fn startup_buffer(pending: &mut bool, frames: &[[f32; 2]]) -> Option<Vec<[f32; 2]>> {
    // Match PcmOutput's lazy open. Silent projects must stay device-free.
    if !*pending || !frames.iter().flatten().any(|s| s.is_finite() && *s != 0.) {
        return None;
    }
    *pending = false;
    if frames.len() >= START_FRAMES {
        return None;
    }
    let mut buffer = Vec::with_capacity(START_FRAMES);
    buffer.resize(START_FRAMES - frames.len(), [0.; 2]);
    buffer.extend_from_slice(frames);
    Some(buffer)
}

pub struct Audio {
    #[cfg(all(windows, feature = "audio"))]
    buffer_start: bool,
    muted: bool,
    scene_audio: crysirror_audio::scene::SceneAudio,
    mixer: crysirror_audio::mixer::Mixer,
    #[cfg(feature = "audio")]
    mixer_output: crysirror_audio::pcm_output::PcmOutput,
    #[cfg(all(any(target_os = "macos", target_os = "windows", target_os = "linux"), feature = "audio"))]
    speed: debug_speed::Playback,
    mixer_restored: Option<u64>,
    /// Set once the platform output fails terminally (a worker panic or a
    /// broken callback). A lost device is reopened by the output worker and
    /// never reaches this latch. Audio becomes silent; gameplay and the VM keep
    /// running.
    #[cfg(feature = "audio")]
    output_failed: bool,
    /// Reopens already reported to the log. A device that stays missing is
    /// retried indefinitely, so each reason is reported once.
    #[cfg(feature = "audio")]
    reported_restarts: u64,
    #[cfg(feature = "audio")]
    reported_loss: Option<String>,
    #[cfg(feature = "audio")]
    recovering: bool,
    remainder: u64,
    frame: Option<(u64, crysirror_audio::render_job::MixFrame)>,
    pause_pending: Option<bool>,
    /// Offline recording: mixed PCM is appended here instead of reaching an
    /// output device (nothing is played).
    capture: Option<Vec<[f32; 2]>>,
}
impl Audio {
    /// Mix exactly as the desktop does, but keep the 48 kHz stereo result for
    /// an offline recording instead of opening an output device.
    pub fn capturing() -> Self {
        let mut audio = Self::new(false);
        audio.capture = Some(Vec::new());
        audio
    }
    /// Drain the PCM recorded since the previous call.
    pub fn take_captured(&mut self) -> Vec<[f32; 2]> {
        self.capture.as_mut().map(std::mem::take).unwrap_or_default()
    }
    pub fn new(muted: bool) -> Self {
        Self {
            muted,
            #[cfg(all(windows, feature = "audio"))]
            buffer_start: false,
            scene_audio: Default::default(),
            mixer: crysirror_audio::mixer::Mixer::new(crysirror_audio::mixer::MixerConfig {
                max_voices: crysirror_core::state::Limits::default().voice_count,
                ..Default::default()
            })
            .expect("canonical mixer limits"),
            #[cfg(feature = "audio")]
            mixer_output: Default::default(),
            #[cfg(all(any(target_os = "macos", target_os = "windows", target_os = "linux"), feature = "audio"))]
            speed: Default::default(),
            mixer_restored: None,
            #[cfg(feature = "audio")]
            output_failed: false,
            #[cfg(feature = "audio")]
            reported_restarts: 0,
            #[cfg(feature = "audio")]
            reported_loss: None,
            #[cfg(feature = "audio")]
            recovering: false,
            remainder: 0,
            frame: None,
            pause_pending: None,
            capture: None,
        }
    }

    #[cfg(all(windows, feature = "audio"))]
    pub(crate) fn with_startup_buffer(mut self, enabled: bool) -> Self {
        self.buffer_start = enabled;
        self
    }

    #[cfg(all(test, feature = "audio"))]
    pub(crate) fn with_output(output: crysirror_audio::pcm_output::PcmOutput) -> Self {
        let mut audio = Self::new(false);
        audio.mixer_output = output;
        audio
    }
    /// Only the startup open holds simulation. A later device loss reopens in
    /// the background and never shows up here.
    pub fn device_opening(&self) -> bool {
        if self.capture.is_some() {
            return false;
        }
        #[cfg(feature = "audio")]
        {
            !self.muted
                && self.mixer_output.status().phase
                    == crysirror_audio::pcm_output::OutputPhase::Opening
        }
        #[cfg(not(feature = "audio"))]
        {
            false
        }
    }
    pub fn device_opening_interval(
        &self,
        now: std::time::Instant,
    ) -> Option<std::ops::Range<std::time::Instant>> {
        #[cfg(feature = "audio")]
        if !self.muted && self.capture.is_none() {
            return self.mixer_output.opening_interval(now);
        }
        let _ = now;
        None
    }
    /// A lost output device is a capability loss, not a session failure: the
    /// output worker reopens the default device with backoff while the
    /// VM/render loop keeps running. A terminal failure latches silence, logs
    /// once and lets that loop continue. The host itself never switches devices.
    pub fn poll_device(&mut self) -> Result<()> {
        if self.capture.is_some() {
            return Ok(());
        }
        #[cfg(feature = "audio")]
        if !self.muted && !self.output_failed {
            match self.mixer_output.poll() {
                Ok(status) => self.report_recovery(&status),
                Err(error) => self.mark_output_failed(error),
            }
        }
        Ok(())
    }
    #[cfg(feature = "audio")]
    fn report_recovery(&mut self, status: &crysirror_audio::pcm_output::OutputStatus) {
        use crysirror_audio::pcm_output::OutputPhase;
        if status.restarts != self.reported_restarts {
            // The first loss of an episode always logs. While the same outage
            // keeps retrying, only a new reason does.
            if !self.recovering || status.last_error != self.reported_loss {
                log::warn!(
                    "audio output device lost; the default device is reopened with backoff (attempt {}): {}",
                    status.restarts,
                    status.last_error.as_deref().unwrap_or("unknown reason")
                );
            }
            self.reported_restarts = status.restarts;
            self.reported_loss.clone_from(&status.last_error);
        }
        let recovering = status.phase == OutputPhase::Recovering;
        if self.recovering && !recovering && status.phase == OutputPhase::Ready {
            log::info!("audio output device reopened; audio resumes at the current frame");
        }
        self.recovering = recovering;
    }
    #[cfg(feature = "audio")]
    fn mark_output_failed(&mut self, error: impl std::fmt::Display) {
        if !self.output_failed {
            self.output_failed = true;
            log::warn!(
                "audio output failed; continuing without a device: {error:#}"
            );
        }
        self.mixer_output.begin_close();
    }
    /// True after the output device failed; audio is intentionally silent.
    pub fn output_failed(&self) -> bool {
        #[cfg(feature = "audio")]
        {
            self.output_failed
        }
        #[cfg(not(feature = "audio"))]
        {
            false
        }
    }
    pub fn close_device(&mut self) {
        #[cfg(feature = "audio")]
        {
            self.mixer_output.begin_close();
        }
    }
    pub fn frame_pending(&self) -> bool {
        self.frame.is_some()
    }
    #[cfg(all(any(target_os = "macos", target_os = "windows", target_os = "linux"), feature = "audio"))]
    pub fn set_speed(&mut self, quarters: u32) {
        if self.speed.change(quarters) {
            self.mixer_output.reset();
        }
    }
    /// Called after runtime control/VM work. The two CPU mixers share one
    /// completion boundary; capacity retries never repeat simulation or input.
    pub fn begin_frame(&mut self, rt: &mut Runtime, delta_ms: u64) -> Result<()> {
        anyhow::ensure!(self.frame.is_none(), "desktop audio frame pending");
        anyhow::ensure!(
            delta_ms <= 2000,
            "desktop worker audio frame exceeds two seconds"
        );
        let pool = rt.assets.io_tasks();
        let live = rt.audio_is_nonblocking();
        self.scene_audio.sync(
            &mut self.mixer,
            &rt.host.scene,
            rt.restored,
            &pool,
            live,
            |client| {
                rt.host
                    .fs
                    .storage(client)
                    .map_err(|e| anyhow::anyhow!("{e}"))
            },
        )?;
        if self.mixer_restored != Some(rt.restored) {
            #[cfg(all(any(target_os = "macos", target_os = "windows", target_os = "linux"), feature = "audio"))]
            self.speed.clear();
            #[cfg(feature = "audio")]
            self.mixer_output.reset();
            self.mixer_restored = Some(rt.restored);
            self.remainder = 0;
        }
        let numerator = delta_ms
            .checked_mul(48_000)
            .and_then(|n| n.checked_add(self.remainder))
            .ok_or_else(|| anyhow::anyhow!("desktop audio clock overflow"))?;
        let count = (numerator / 1000) as usize;
        self.remainder = numerator % 1000;
        let native = rt.host.channel_audio.prepare_render(delta_ms)?;
        let extra = rt.host.take_pcm_output();
        self.frame = Some((
            rt.restored,
            crysirror_audio::render_job::MixFrame::new(
                rt.assets.cpu_tasks(),
                vec![count, native],
                extra,
            )?,
        ));
        Ok(())
    }
    pub fn poll_frame(&mut self, rt: &mut Runtime) -> Result<bool> {
        let Some((epoch, mut frame)) = self.frame.take() else {
            return Ok(true);
        };
        if epoch != rt.restored {
            frame.cancel(&mut [&mut self.mixer, &mut rt.host.channel_audio.mixer]);
            self.scene_audio.reset(&mut self.mixer);
            return Ok(true);
        }
        match frame.poll(&mut [&mut self.mixer, &mut rt.host.channel_audio.mixer]) {
            Ok(None) => {
                self.frame = Some((epoch, frame));
                Ok(false)
            }
            Ok(Some(pcm)) => {
                if let Some(paused) = self.pause_pending.take() {
                    self.scene_audio.set_paused(&mut self.mixer, paused)?;
                }
                self.sync_mixed(&pcm, !rt.host.scene.voices().is_empty(), epoch)?;
                Ok(true)
            }
            Err(e) => {
                frame.cancel(&mut [&mut self.mixer, &mut rt.host.channel_audio.mixer]);
                Err(e)
            }
        }
    }
    pub fn cancel_frame(&mut self, rt: &mut Runtime) {
        if let Some((_, mut frame)) = self.frame.take() {
            frame.cancel(&mut [&mut self.mixer, &mut rt.host.channel_audio.mixer]);
        }
        self.pause_pending = None;
    }
    pub fn pause(&mut self) -> Result<()> {
        if self.frame_pending() {
            self.pause_pending = Some(true);
        } else {
            self.scene_audio.set_paused(&mut self.mixer, true)?;
        }
        #[cfg(feature = "audio")]
        self.mixer_output.pause();
        Ok(())
    }
    pub fn resume(&mut self) -> Result<()> {
        if self.frame_pending() {
            self.pause_pending = Some(false);
        } else {
            self.scene_audio.set_paused(&mut self.mixer, false)?;
        }
        #[cfg(feature = "audio")]
        self.mixer_output.resume();
        Ok(())
    }
    pub fn sync_mixed(
        &mut self,
        frames: &[[f32; 2]],
        legacy_voices_present: bool,
        restored: u64,
    ) -> Result<()> {
        if self.muted {
            return Ok(());
        }
        if let Some(capture) = &mut self.capture {
            anyhow::ensure!(
                capture.len() + frames.len() <= 48_000 * 60 * 30,
                "recorded audio exceeds 30 minutes"
            );
            capture.extend(frames.iter().map(|f| [f[0].clamp(-4., 4.), f[1].clamp(-4., 4.)]));
            return Ok(());
        }
        #[cfg(feature = "audio")]
        {
            let _ = legacy_voices_present;
            if self.output_failed {
                return Ok(());
            }
            if self.mixer_restored != Some(restored) {
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                self.speed.clear();
                self.mixer_output.reset();
                self.mixer_restored = Some(restored);
            }
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            let frames = self.speed.device_frames(frames);
            // Prime the physical device after speed conversion. Resizing never
            // re-arms this buffer or alters already mixed samples.
            #[cfg(windows)]
            let startup = startup_buffer(&mut self.buffer_start, frames);
            #[cfg(windows)]
            let frames = startup.as_deref().unwrap_or(frames);
            // A device can disappear between the tick's poll and this submit;
            // keep the session alive and go silent instead of failing the VM.
            match self.mixer_output.submit(frames) {
                Ok(()) => Ok(()),
                Err(error) => {
                    self.mark_output_failed(error);
                    Ok(())
                }
            }
        }
        #[cfg(not(feature = "audio"))]
        {
            let _ = restored;
            anyhow::ensure!(
                !legacy_voices_present && !frames.iter().flatten().any(|v| *v != 0.),
                "audio feature disabled: rebuild with audio or explicitly pass --no-audio"
            );
            Ok(())
        }
    }
}

/// Combine CPU producers before the one output device applies its final clamp.
#[cfg(test)]
fn mix_pcm(first: &[[f32; 2]], second: &[[f32; 2]]) -> Result<Vec<[f32; 2]>> {
    anyhow::ensure!(
        first.len().max(second.len()) <= 480_000,
        "mixed audio frame exceeds ten seconds"
    );
    let mut frames = vec![[0.; 2]; first.len().max(second.len())];
    for source in [first, second] {
        for (target, frame) in frames.iter_mut().zip(source) {
            for channel in 0..2 {
                target[channel] += frame[channel];
                anyhow::ensure!(target[channel].is_finite(), "non-finite mixed audio sample");
            }
        }
    }
    Ok(frames)
}
#[cfg(test)]
mod tests {
    use super::mix_pcm;

    #[cfg(all(windows, feature = "audio"))]
    #[test]
    fn only_short_audible_live_starts_need_padding() {
        let mut pending = true;
        assert!(super::startup_buffer(&mut pending, &[[f32::NAN, 0.]]).is_none());
        assert!(pending);
        let full = vec![[0.25; 2]; super::START_FRAMES];
        assert!(super::startup_buffer(&mut pending, &full).is_none());
        assert!(!pending);
        assert!(super::startup_buffer(&mut pending, &full[..1]).is_none());
    }

    #[cfg(all(windows, feature = "audio"))]
    #[test]
    fn live_start_survives_a_device_pull_and_resize_without_repeated_padding() {
        use crysirror_audio::pcm_output::{
            OpenedOutput, OutputConsumer, OutputFormat, OutputSignals, OutputStream, PcmOutput,
        };
        struct Stream;
        impl OutputStream for Stream {}
        let (tx, rx) = std::sync::mpsc::channel();
        let output = PcmOutput::with_backend(move |consumer: OutputConsumer, _: OutputSignals| {
            tx.send(consumer.configure(48_000, 2)?)?;
            OpenedOutput::new(
                OutputFormat {
                    sample_rate: 48_000,
                    channels: 2,
                    sample_format: "f32".into(),
                },
                Stream,
            )
        });
        let mut audio = super::Audio::with_output(output).with_startup_buffer(true);
        let first = [0.25, -0.25];
        let next = [0.75, -0.75];
        audio.sync_mixed(&[[0.; 2]; 288], false, 0).unwrap();
        assert!(audio.mixer_output.opening_interval(std::time::Instant::now()).is_none());
        // Initial 6 ms mix, 22 ms first device pull, then a 38 ms resize.
        audio.sync_mixed(&[first; 288], false, 0).unwrap();
        let mut consumer = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let mut samples = vec![1.; (22 + 38) * 48 * 2];
        let (pull, rest) = samples.split_at_mut(22 * 48 * 2);
        consumer.fill(pull, |s| s).unwrap();
        consumer.fill(rest, |s| s).unwrap();
        assert_eq!(audio.mixer_output.status().underrun_frames, 0);
        let (lead, pcm) = samples.split_at(samples.len() - 288 * 2);
        assert!(lead.iter().all(|&s| s == 0.));
        assert!(pcm.chunks_exact(2).all(|frame| frame == first));
        audio.sync_mixed(&[next; 480], false, 0).unwrap();
        assert_eq!(audio.mixer_output.status().queued_frames, 480);
        audio.sync_mixed(&[first], false, 1).unwrap();
        let mut out = [0.; 2];
        consumer.fill(&mut out, |s| s).unwrap();
        assert_eq!(out, first);
    }

    #[cfg(feature = "audio")]
    #[test]
    fn async_device_failure_does_not_abort_or_poison_following_frames() {
        use crysirror_audio::pcm_output::{OutputConsumer, OutputSignals, PcmOutput};
        let mut audio = super::Audio::new(false);
        audio.mixer_output = PcmOutput::with_backend(|_: OutputConsumer, _: OutputSignals| {
            anyhow::bail!("authored desktop output failure")
        });
        audio.sync_mixed(&[[0.25; 2]], false, 0).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !audio.mixer_output.watch().is_closed() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(audio.poll_device().is_ok());
        assert!(audio.output_failed());
        // A failed device must not poison later PCM submission or the VM tick.
        audio.sync_mixed(&[[0.5; 2]], false, 0).unwrap();
        audio.close_device();
    }
    #[cfg(feature = "audio")]
    #[test]
    fn a_lost_output_device_reopens_without_latching_silence_or_holding_simulation() {
        use crysirror_audio::pcm_output::{
            OpenedOutput, OutputConsumer, OutputFormat, OutputPhase, OutputRecovery, OutputSignals,
            OutputStream, PcmOutput,
        };
        use std::sync::{Arc, Condvar, Mutex, atomic::AtomicUsize, mpsc};
        use std::time::{Duration, Instant};
        struct Stream;
        impl OutputStream for Stream {}
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let reopen_gate = gate.clone();
        let (tx, rx) = mpsc::channel();
        let (sig, signals) = mpsc::channel();
        let opens = Arc::new(AtomicUsize::new(0));
        let output = PcmOutput::with_recovery(
            move |consumer: OutputConsumer, signal: OutputSignals| {
                // Hold the reopen until audio was submitted without a device.
                if opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                    let held = reopen_gate
                        .1
                        .wait_timeout_while(
                            reopen_gate.0.lock().unwrap(),
                            Duration::from_secs(5),
                            |v| !*v,
                        )
                        .unwrap();
                    anyhow::ensure!(*held.0, "authored reopen gate timeout");
                }
                tx.send(consumer.configure(48000, 2)?)?;
                sig.send(signal)?;
                OpenedOutput::new(
                    OutputFormat {
                        sample_rate: 48000,
                        channels: 2,
                        sample_format: "f32".into(),
                    },
                    Stream,
                )
            },
            OutputRecovery::default(),
        );
        let mut audio = super::Audio::with_output(output);
        let deadline = Instant::now() + Duration::from_secs(5);
        let wait = |done: &dyn Fn() -> bool| {
            while !done() {
                assert!(Instant::now() < deadline, "authored recovery timeout");
                std::thread::yield_now();
            }
        };
        let phase = |audio: &super::Audio| audio.mixer_output.status().phase;
        // The startup open is still the one dependency before simulation.
        audio.sync_mixed(&[[0.25; 2]], false, 0).unwrap();
        wait(&|| !audio.device_opening());
        signals
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .lost("authored headset removal");
        wait(&|| phase(&audio) == OutputPhase::Recovering);
        audio.poll_device().unwrap();
        assert!(!audio.output_failed());
        // Recovery is not the startup open: simulation and submission continue.
        assert!(!audio.device_opening());
        audio.sync_mixed(&[[0.5; 2]], false, 0).unwrap();
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        wait(&|| phase(&audio) == OutputPhase::Ready);
        audio.poll_device().unwrap();
        assert!(!audio.output_failed());
        let mut consumer = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        audio.sync_mixed(&[[0.75; 2]], false, 0).unwrap();
        let mut out = [0.; 2];
        consumer.fill(&mut out, |s| s).unwrap();
        assert_eq!(out, [0.75; 2]);
        audio.close_device();
    }
    #[test]
    fn native_and_channel_pcm_add_in_stereo_before_final_clamp() {
        assert_eq!(
            mix_pcm(&[[0.75, -0.5], [0.2, 0.3]], &[[0.75, 0.25]]).unwrap(),
            [[1.5, -0.25], [0.2, 0.3]]
        );
        assert!(mix_pcm(&[[f32::NAN, 0.]], &[]).is_err());
    }
}
