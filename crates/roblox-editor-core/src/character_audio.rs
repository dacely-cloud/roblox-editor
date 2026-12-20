//! Original, procedurally generated Foley for isolated players without Studio audio.
//! RbxCharacterSounds owns playback, including pitch, volume, loops and transitions.
//! No Roblox recording is embedded. Durations follow the built-in sound metadata
//! in roblox-editor-engine/src/domains/media_decode.rs.
use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};

const RATE: usize = 22_050;

#[derive(Clone, Copy)]
enum Cue {
    Steps,
    Jump,
    Land,
    Rise,
    Wind,
    Stroke,
    Splash,
    Death,
}

struct Sound {
    uri: &'static str,
    frames: usize,
    cue: Cue,
    bytes: OnceLock<Arc<Vec<u8>>>,
}

impl Sound {
    const fn new(uri: &'static str, frames: usize, cue: Cue) -> Self {
        Self {
            uri,
            frames,
            cue,
            bytes: OnceLock::new(),
        }
    }

    fn bytes(&self) -> Arc<Vec<u8>> {
        self.bytes
            .get_or_init(|| Arc::new(render(self.cue, self.frames)))
            .clone()
    }
}

// Exact content identifiers from the Studio PlayerScripts character sound table.
static SOUNDS: [Sound; 8] = [
    Sound::new(
        "rbxasset://sounds/action_footsteps_plastic.mp3",
        54720,
        Cue::Steps,
    ),
    Sound::new("rbxasset://sounds/action_jump.mp3", 7488, Cue::Jump),
    Sound::new("rbxasset://sounds/action_jump_land.mp3", 5760, Cue::Land),
    Sound::new("rbxasset://sounds/action_get_up.mp3", 12672, Cue::Rise),
    Sound::new("rbxasset://sounds/action_falling.ogg", 10 * RATE, Cue::Wind),
    Sound::new("rbxasset://sounds/action_swim.mp3", 107712, Cue::Stroke),
    Sound::new("rbxasset://sounds/impact_water.mp3", 52416, Cue::Splash),
    Sound::new("rbxasset://sounds/uuhhh.mp3", 7327, Cue::Death),
];

pub(super) fn offline_sound(uri: &str) -> Option<Arc<Vec<u8>>> {
    let sound = SOUNDS.iter().find(|s| uri.eq_ignore_ascii_case(s.uri))?;
    // Let native Studio content and its legacy aliases resolve as usual.
    #[cfg(not(target_arch = "wasm32"))]
    if crate::assets::resolve(sound.uri, None).is_some_and(|p| p.is_file()) {
        return None;
    }
    Some(sound.bytes())
}

// Mono PCM16 WAV. Each sound is generated once and the same bytes are used for
// playback and for ContentProvider / audio decoding, even in a networkless frame.
fn render(cue: Cue, frames: usize) -> Vec<u8> {
    let size = (frames * 2) as u32;
    let rate = RATE as u32;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(2 * rate).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&size.to_le_bytes());

    // Low-pass noise for cloth, sole and water transients. The oscillators
    // supply the resonant body of each impact. Short edge fades avoid clicks.
    let mut seed = 0x4321_8765u32;
    let mut low = 0.0;
    let mut mid = 0.0;
    for i in 0..frames {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (seed as i32) as f32 / 2147483648.0;
        low += 0.055 * (noise - low);
        mid += 0.42 * (noise - mid);
        let t = i as f32 / RATE as f32;
        let phase = i as f32 / frames as f32;
        let tone = |cycles: f32| (TAU * cycles).sin();
        let value = match cue {
            Cue::Steps | Cue::Land => {
                // Heel then toe. Alternate feet across a six-step loop.
                let (age, hz, decay) = if matches!(cue, Cue::Steps) {
                    let beat = phase * 6.0;
                    (
                        beat.fract() * frames as f32 / (6.0 * RATE as f32),
                        if beat as usize % 2 == 0 { 124.0 } else { 137.0 },
                        35.0,
                    )
                } else {
                    (t, 91.0, 19.0)
                };
                let thud = tone(age * (hz - 84.0 * age));
                let tap = (age - 0.046).abs();
                (0.55 * thud + 0.37 * mid) * (-decay * age).exp()
                    + (0.32 * mid + 0.2 * tone(385.0 * age)) * (-68.0 * tap).exp()
            }
            Cue::Jump | Cue::Rise => {
                let swish = tone(phase * 0.5) * (-3.0 * phase).exp();
                swish * (1.45 * low + 0.48 * mid + 0.36 * tone((125.0 + t * 340.0) * t))
            }
            Cue::Wind => (0.5 + 0.12 * tone(phase * 7.0)) * (low + 0.14 * mid),
            Cue::Stroke => {
                let stroke = (phase * 6.0).fract();
                (1.2 * low + 0.4 * mid) * tone(0.5 * stroke) * (1.0 - stroke)
            }
            Cue::Splash => (low + 0.64 * mid) * (-2.6 * t).exp(),
            Cue::Death => (0.46 * tone(t * (245.0 - 385.0 * t)) + 0.3 * low) * (-6.0 * t).exp(),
        };
        let edge = (i.min(frames - 1 - i) as f32 / 64.0).min(1.0);
        let sample = (value * edge * 30000.0) as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_sound_bank_contains_audible_cached_pcm() {
        for sound in &SOUNDS {
            let bytes = sound.bytes();
            assert!(Arc::ptr_eq(&bytes, &sound.bytes()));
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WAVE");
            assert_eq!(bytes.len(), 44 + 2 * sound.frames);
            assert_eq!(&bytes[24..28], &(RATE as u32).to_le_bytes());
            let peak = bytes[44..]
                .chunks_exact(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
                .max()
                .unwrap();
            assert!(peak > 1000 && peak < 32767, "{} peak {peak}", sound.uri);
        }
        assert!(offline_sound("rbxasset://sounds/unknown.mp3").is_none());
    }
}
