//! A recording owns the only speaker bus in its offscreen worker. Pull the
//! regular Sound mixer by simulation time, even when encoding stalls. Graph
//! nodes run on the client VM thread and contribute their block for that tick.
use super::{dsp, out_gain, ChannelCount, Mixer, SampleRate};
use rodio::mixer::MixerSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const RATE: u32 = dsp::RATE;
pub const PLAY_HZ: u32 = 60;
const FRAMES: usize = (RATE / PLAY_HZ) as usize;
const SAMPLES: usize = FRAMES * 2;

struct Bus {
    mixer: Mixer,
    graph: [f32; SAMPLES],
}

static BUS: Mutex<Option<Bus>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(super) fn mixer() -> Option<Mixer> {
    if !active() {
        return None;
    }
    BUS.lock().unwrap().as_ref().map(|bus| bus.mixer.clone())
}

pub(super) fn add_graph(samples: &[f32]) {
    let gain = out_gain();
    if let Some(bus) = BUS.lock().unwrap().as_mut() {
        for (sum, sample) in bus.graph.iter_mut().zip(samples) {
            *sum += sample * gain;
        }
    }
}

/// Held by the offscreen encoder from before app creation until teardown.
pub struct Speaker {
    sounds: MixerSource,
}

impl Speaker {
    pub fn start() -> Result<Self, String> {
        let mut bus = BUS.lock().unwrap();
        if bus.is_some() {
            return Err("an offscreen audio mix is already active".into());
        }
        let (mixer, sounds) = rodio::mixer::mixer(
            ChannelCount::new(2).unwrap(),
            SampleRate::new(RATE).unwrap(),
        );
        *bus = Some(Bus {
            mixer,
            graph: [0.0; SAMPLES],
        });
        ACTIVE.store(true, Ordering::Release);
        Ok(Self { sounds })
    }

    /// Append one Play tick of interleaved signed 16-bit PCM. Defer allocating
    /// silent prefixes until a real sample arrives. Never gate quiet effects.
    pub fn tick(&mut self, previous_ticks: u32, pcm: &mut Vec<u8>) {
        let graph = {
            let mut bus = BUS.lock().unwrap();
            std::mem::replace(&mut bus.as_mut().unwrap().graph, [0.0; SAMPLES])
        };
        let mut block = [0u8; SAMPLES * 2];
        for (sample, dest) in graph.iter().zip(block.chunks_exact_mut(2)) {
            let value = sample + self.sounds.next().unwrap_or(0.0);
            let quantized = (value * 32768.0).round() as i16;
            dest.copy_from_slice(&quantized.to_le_bytes());
        }
        if pcm.is_empty() {
            if block.iter().all(|byte| *byte == 0) {
                return;
            }
            pcm.resize(previous_ticks as usize * block.len(), 0);
        }
        pcm.extend_from_slice(&block);
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let mut bus = BUS.lock().unwrap();
        ACTIVE.store(false, Ordering::Release);
        *bus = None;
    }
}
