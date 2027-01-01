// SPDX-License-Identifier: MPL-2.0
//! Windows event 100 calls the seven-channel PlayWave front end. It
//! translates script selectors before the backend's independent switch.
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::{
        AudioAsset, AudioParameters, AudioRequest, HostServices, PcmBus, PreparedAudioChannels,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Channel {
    name: String,
    mode: u8,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Wave {
    Play {
        channel: u32,
        name: String,
        repeat: bool,
        fade: bool,
    },
    Pause(u32),
    Stop(u32, bool),
}
impl Channel {
    pub fn change(
        &mut self,
        channel: u32,
        name: String,
        selector: i32,
        skip: bool,
    ) -> Result<Option<Wave>> {
        ensure!(channel <= 6, "EAGLS Wave channel exceeds 6");
        let name = match name.split_once(['/', '\\']) {
            Some((folder, base)) if folder.eq_ignore_ascii_case("wave") => base.to_owned(),
            _ => name,
        };
        let mode = match selector {
            0..=3 => selector as u8 + 1,
            4..=6 if skip => [4, 1, 2][(selector - 4) as usize],
            4..=6 => selector as u8 + 1,
            7 | 8 => self.mode,
            9 => 4,
            _ => bail!("unsupported EAGLS wave mode {selector}"),
        };
        if self.mode == mode && self.name.eq_ignore_ascii_case(&name) && selector != 9 {
            return Ok(None);
        }
        let action = match mode {
            1 | 2 | 6 | 7 => {
                crate::file_name(&name)?;
                Wave::Play {
                    channel,
                    name: name.clone(),
                    repeat: matches!(mode, 2 | 7),
                    fade: mode >= 6,
                }
            }
            3 => Wave::Pause(channel),
            4 | 5 => Wave::Stop(channel, mode == 5),
            _ => bail!("uninitialized EAGLS wave channel mode"),
        };
        self.mode = mode;
        self.name = name;
        Ok(Some(action))
    }
}
pub(crate) type Files = BTreeMap<String, String>;
impl Wave {
    pub fn submit(
        self,
        host: &mut dyn HostServices,
        audio: &mut PreparedAudioChannels,
        files: &Files,
        fade_ms: u32,
    ) -> Result<()> {
        match self {
            Self::Stop(ch, fade) => audio.stop(host, ch, if fade { fade_ms as f32 } else { 0. })?,
            Self::Pause(ch) => audio.pause(host, ch, true, 0.)?,
            Self::Play { .. } => audio.begin(host, self.play_request(files, fade_ms)?)?,
        }
        Ok(())
    }
    pub fn play_request(self, files: &Files, fade_ms: u32) -> Result<AudioRequest> {
        let Self::Play {
            channel,
            name,
            repeat,
            fade,
        } = self
        else {
            bail!("expected EAGLS wave play command")
        };
        let key = name.to_ascii_lowercase();
        let path = files
            .get(&format!("{key}.wav"))
            .or_else(|| files.get(&format!("{key}.ogg")))
            .with_context(|| format!("missing EAGLS Wave resource {name}"))?;
        Ok(AudioRequest::PlayAsset {
            channel,
            source: AudioAsset {
                path: VfsPath::new(Mount::Asset, path)?,
                frame_limit: None,
            },
            intro: None,
            parameters: AudioParameters {
                looping: repeat,
                fade_ms: if fade { fade_ms as f32 } else { 0. },
                bus: match channel {
                    0 | 1 => PcmBus::Music,
                    6 => PcmBus::Voice,
                    _ => PcmBus::Sfx,
                },
                ..Default::default()
            },
        })
    }
}

// EGLS_Play 100029b3 keeps the embedded points when the supplied
// offset is zero. 100043d0 adds a nonzero offset to the data position
// in bytes. 100026db wraps before the next sample at the end marker.
pub(super) fn stream_loop(
    reader: &dyn crysirror_core::service::AssetReader,
    offset: u32,
    parameters: &mut AudioParameters,
) -> Result<()> {
    let marker = crysirror_resource::wave_forward_loop(reader)?;
    let start = if offset == 0 {
        marker.as_ref().map_or(0, |m| u64::from(m.start))
    } else {
        crysirror_resource::wave_pcm_frame_at_offset(reader, u64::from(offset))?
    };
    let end = marker.map(|m| u64::from(m.end)).filter(|v| *v > 0);
    ensure!(
        end.is_none_or(|n| start < n),
        "EAGLS stream loop starts after its end"
    );
    parameters.loop_start = start;
    parameters.loop_end = end;
    Ok(())
}

#[test]
fn streamed_wave_uses_a_loop_frame_without_seeking_or_clamping() -> Result<()> {
    let files = Files::from([("theme.wav".to_owned(), "Wave/Theme.wav".to_owned())]);
    let mut channel = Channel::default();
    let AudioRequest::PlayAsset {
        channel,
        source,
        mut parameters,
        ..
    } = channel
        .change(0, "theme".into(), 1, false)?
        .unwrap()
        .play_request(&files, 200)?
    else {
        panic!("expected an asset playback request")
    };
    let source_bytes = crysirror_resource::WaveSpec {
        channels: 2,
        ..Default::default()
    }
    .encode(&[0; 320])?;
    let reader = crysirror_core::service::MemoryAssetReader(source_bytes.into());
    stream_loop(&reader, 304, &mut parameters)?;
    assert_eq!(source.path.relative(), "Wave/Theme.wav");
    assert_eq!(channel, 0);
    assert!(parameters.looping);
    assert_eq!((parameters.loop_start, parameters.loop_end), (76, None));
    assert_eq!((parameters.start_frame, parameters.start_ms), (None, 0));
    assert!(!parameters.clamp_range);
    assert!(stream_loop(&reader, 305, &mut parameters).is_err());
    assert!(stream_loop(&reader, 320, &mut parameters).is_err());
    Ok(())
}

#[test]
fn stream_offsets_are_relative_to_pcm_data_and_preserve_intro() -> Result<()> {
    use crysirror_core::service::MemoryAssetReader;
    use crysirror_resource::{WaveLoop, WaveSpec};
    for (channels, bits) in [(1, 8), (2, 16), (2, 24), (1, 32)] {
        let stride = channels * bits / 8;
        let spec = WaveSpec {
            channels,
            bits_per_sample: bits,
            loops: vec![WaveLoop {
                start: 2,
                end: 10,
                play_count: 0,
            }],
            ..Default::default()
        };
        let reader = MemoryAssetReader(spec.encode(&vec![0; 16 * usize::from(stride)])?.into());
        let mut p = AudioParameters {
            looping: true,
            ..Default::default()
        };
        stream_loop(&reader, 0, &mut p)?;
        assert_eq!((p.loop_start, p.loop_end), (2, Some(10)));
        stream_loop(&reader, 5 * u32::from(stride), &mut p)?;
        assert_eq!((p.loop_start, p.loop_end), (5, Some(10)));
        assert_eq!((p.start_ms, p.start_frame), (0, None));
        if stride > 1 {
            assert!(stream_loop(&reader, 1, &mut p).is_err());
        }
        assert!(stream_loop(&reader, 10 * u32::from(stride), &mut p).is_err());
        assert!(stream_loop(&reader, 16 * u32::from(stride), &mut p).is_err());
        assert_eq!((p.loop_start, p.loop_end), (5, Some(10)));
    }
    let raw = MemoryAssetReader(b"OggS".to_vec().into());
    let mut p = AudioParameters::default();
    assert!(stream_loop(&raw, 128, &mut p).is_err());
    Ok(())
}

#[test]
fn selectors_replay_and_skip() -> Result<()> {
    let mut c = Channel::default();
    assert!(matches!(
        c.change(0, "intro".into(), 1, false)?,
        Some(Wave::Play {
            repeat: true,
            fade: false,
            ..
        })
    ));
    assert_eq!(c.change(0, "INTRO".into(), 1, false)?, None);
    assert_eq!(
        c.change(0, "0".into(), 4, false)?,
        Some(Wave::Stop(0, true))
    );
    assert_eq!(
        c.change(0, "0".into(), 4, true)?,
        Some(Wave::Stop(0, false))
    );
    assert_eq!(
        c.change(0, "0".into(), 9, true)?,
        Some(Wave::Stop(0, false))
    );
    assert!(matches!(
        c.change(0, "intro".into(), 5, true)?,
        Some(Wave::Play {
            repeat: false,
            fade: false,
            ..
        })
    ));
    assert_eq!(c.change(0, "intro".into(), 2, false)?, Some(Wave::Pause(0)));
    assert!(c.change(7, "0".into(), 1, false).is_err());
    Ok(())
}
