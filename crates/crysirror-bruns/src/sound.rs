// SPDX-License-Identifier: MPL-2.0
//! 52OKZ100, libscr 0x53a50..0x540aa. UMUT stream indices and
//! effect indices are disjoint namespaces even for the same integer.
use super::*;
use crysirror_core::service::{AudioAsset, AudioParameters, AudioRequest, PcmBus};
use userfunc::Effect;
use vm::Value;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Sound {
    music: i32,
    effect: i32,
    voice_volume: BTreeMap<i32, i32>,
    voice_next: BTreeMap<i32, i32>,
    pub last_voice: Option<[i32; 3]>,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            music: 100,
            effect: 100,
            voice_volume: Default::default(),
            voice_next: Default::default(),
            last_voice: None,
        }
    }
}
impl Sound {
    pub fn valid(&self) -> bool {
        self.voice_volume.len() <= 65536 && self.voice_next.len() <= 65536
    }
}

fn music_channel(n: i32) -> Result<u32> {
    // umut_stream_play rejects indices > 7. Channels 0,1 in CrySirror
    // are reserved for the separate effect and voice slots.
    ensure!((0..=7).contains(&n), "invalid Bruns stream {n}");
    Ok(2 + n as u32)
}

// Integer attenuation tables from 0x35940, 0x35a10, 0x35ae0, 0x97904.
// In a standalone scene, absent configuration values use unity gain.
fn gain(flags: &BTreeMap<i32, i32>, bus: PcmBus, volume: i32, speaker: i32) -> f32 {
    let (mute, scale) = match bus {
        PcmBus::Music => (0x10a, 0x132),
        PcmBus::Sfx => (0x10c, 0x133),
        PcmBus::Voice => (0x10e, 0x134),
        _ => unreachable!(),
    };
    attenuate(
        flags,
        mute,
        scale,
        volume,
        matches!(bus, PcmBus::Voice).then_some(speaker),
    )
}
fn attenuate(
    flags: &BTreeMap<i32, i32>,
    mute: i32,
    scale: i32,
    volume: i32,
    speaker: Option<i32>,
) -> f32 {
    let flag = |id| flags.get(&id).copied().unwrap_or(100);
    let level = |key| {
        [0, 11, 22, 33, 44, 55, 66, 77, 88, 100]
            .get(flag(key) as usize)
            .copied()
            .unwrap_or(100)
    };
    if flags.get(&mute).is_some_and(|n| *n != 0) {
        return 0.;
    }
    let mut master = flag(scale);
    let mut attenuation: i32 = level(mute + 1);
    if let Some(speaker) = speaker {
        master = master.wrapping_mul(flag(speaker.wrapping_add(0x13c))) / 100;
        attenuation = attenuation.wrapping_mul(level(speaker.wrapping_add(0x114))) / 100;
    }
    let v = master.wrapping_mul(attenuation).wrapping_mul(volume) / 10000;
    v.clamp(0, 400) as f32 / 100.
}

// 0x35870 shares the music level and mute switch, but uses flag
// 0x135 for movies. 0xb490 computes the DirectShow hundredths of dB.
pub(crate) fn movie_gain(flags: &BTreeMap<i32, i32>, percent: i32) -> f32 {
    let volume = attenuate(flags, 0x10a, 0x135, percent, None).min(1.0) as f64;
    if volume <= 0.0 {
        return 0.0;
    }
    let db = (1250.0 * (volume * volume).log10())
        .trunc()
        .clamp(-10000.0, 0.0);
    10.0f64.powf(db / 2000.0) as f32
}
fn play(channel: u32, name: String, bus: PcmBus, gain: f32) -> Result<Effect> {
    let name = name.replace('\\', "/");
    Ok(Effect::Play(Box::new(AudioRequest::PlayAsset {
        channel,
        source: AudioAsset {
            path: VfsPath::new(Mount::Asset, &name)?,
            frame_limit: None,
        },
        intro: None,
        parameters: AudioParameters {
            gain,
            looping: matches!(bus, PcmBus::Music),
            bus,
            ..Default::default()
        },
    })))
}

pub(crate) fn dispatch(
    settings: &a3::Settings,
    s: &mut Sound,
    flags: &BTreeMap<i32, i32>,
    id: i32,
    args: &[Value],
) -> Result<Effect> {
    use PcmBus::*;
    let arg = |i: usize| args.get(i).context("missing Bruns sound argument");
    let n = |i| arg(i).map(Value::int);
    Ok(match id {
        3000 | 3010 => {
            let music = id == 3000;
            let channel = if music { music_channel(n(0)?)? } else { 0 };
            let name = match arg(1)? {
                Value::Text(t) => t.to_owned(),
                Value::Int(k) if *k < 0 => bail!("negative Bruns sound index"),
                Value::Int(k) => settings.numbered(music, *k),
            };
            let (bus, v) = if music {
                (Music, s.music)
            } else {
                (Sfx, s.effect)
            };
            play(channel, name, bus, gain(flags, bus, v, 0))?
        }
        3001 => {
            let channel = music_channel(n(0)?)?;
            let ms = n(1)?.max(0);
            let wait = n(2)? != 0 && ms > 0;
            Effect::FadeStop(channel, ms, wait)
        }
        3002 => {
            let channel = music_channel(n(0)?)?;
            s.music = n(1)?;
            Effect::Gain(channel, gain(flags, Music, s.music, 0), n(2)?.max(0))
        }
        3011 => Effect::Stop(0),
        3012 => {
            s.effect = n(1)?;
            Effect::Gain(0, gain(flags, Sfx, s.effect, 0), 0)
        }
        3020 | 3024 => {
            let speaker = n(0)?;
            let index = if id == 3024 {
                let key = speaker.wrapping_add(256);
                ensure!(
                    s.voice_next.len() < 65536 || s.voice_next.contains_key(&key),
                    "Bruns voice index limit"
                );
                let current = s.voice_next.entry(key).or_default();
                let old = *current;
                *current = current.wrapping_add(1);
                old
            } else {
                n(1)?
            };
            let volume = s.voice_volume.get(&speaker).copied().unwrap_or(100);
            s.last_voice = Some([speaker, index, volume]);
            let path = settings.voice(speaker, index);
            play(1, path, Voice, gain(flags, Voice, volume, speaker))?
        }
        3021 => Effect::Stop(1),
        3022 | 3023 => {
            // Separate maps at +0x170 and +0x17c. 3024 reads and
            // post-increments the latter at 0x34f90.
            let (map, key) = if id == 3022 {
                (&mut s.voice_volume, n(0)?)
            } else {
                (&mut s.voice_next, n(0)?.wrapping_add(256))
            };
            ensure!(
                map.len() < 65536 || map.contains_key(&key),
                "Bruns voice map limit"
            );
            map.insert(key, n(1)?);
            Effect::Continue
        }
        _ => bail!("unknown Bruns sound selector {id}"),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use Value::Int as I;
    #[test]
    fn voice_slots_are_disjoint_and_autoincrement_on_3024_only() {
        let mut s = Sound::default();
        let f = BTreeMap::from([(0x10f, 9), (0x116, 5)]);
        dispatch(&Default::default(), &mut s, &f, 3022, &[I(2), I(80)]).unwrap();
        dispatch(&Default::default(), &mut s, &f, 3023, &[I(2), I(18)]).unwrap();
        for (id, expected) in [(3024, 18), (3020, 43), (3024, 19)] {
            let Effect::Play(audio) =
                dispatch(&Default::default(), &mut s, &f, id, &[I(2), I(43)]).unwrap()
            else {
                panic!()
            };
            let AudioRequest::PlayAsset {
                channel,
                source,
                parameters,
                ..
            } = *audio
            else {
                panic!()
            };
            assert_eq!(channel, 1);
            assert_eq!(
                source.path.relative(),
                format!("voice/02/K02{expected:05}.um3")
            );
            assert_eq!(parameters.gain, 0.44);
            assert!(!parameters.looping);
        }
    }
    #[test]
    fn native_channel_spaces_and_fades() {
        let mut s = Sound::default();
        let f = BTreeMap::new();
        assert!(dispatch(&Default::default(), &mut s, &f, 3000, &[I(8), I(0)]).is_err());
        assert!(
            dispatch(
                &Default::default(),
                &mut s,
                &f,
                3010,
                &[I(0), Value::Text("../x".into())]
            )
            .is_err()
        );
        assert!(matches!(
            dispatch(&Default::default(), &mut s, &f, 3002, &[I(0), I(25), I(7)]).unwrap(),
            Effect::Gain(2, 0.25, 7)
        ));
        assert!(matches!(
            dispatch(&Default::default(), &mut s, &f, 3001, &[I(0), I(99), I(1)]).unwrap(),
            Effect::FadeStop(2, 99, true)
        ));
        assert!(matches!(
            dispatch(&Default::default(), &mut s, &f, 3012, &[I(0), I(90)]).unwrap(),
            Effect::Gain(0, 0.9, 0)
        ));
    }
}
