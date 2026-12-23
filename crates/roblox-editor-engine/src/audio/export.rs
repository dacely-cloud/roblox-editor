//! A recording owns the only speaker bus in its offscreen worker. Pull the
//! regular Sound mixer by simulation time, even when encoding stalls. Graph
//! nodes run on the client VM thread and contribute their block for that tick.
use super::{dsp, out_gain, ChannelCount, Mixer, SampleRate};
use rodio::mixer::MixerSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const RATE: u32 = dsp::RATE;
pub const PLAY_HZ: u32 = 60;

struct Bus {
    mixer: Mixer,
    graph: Vec<f32>,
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
    /// Samples of both channels in one tick.
    samples: usize,
}

impl Speaker {
    /// `hz`: Play ticks a second, a whole number of samples each.
    pub fn start(hz: u32) -> Result<Self, String> {
        if hz == 0 || RATE % hz != 0 {
            return Err(format!("no whole number of samples in a tick at {hz} Hz"));
        }
        let samples = (RATE / hz) as usize * 2;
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
            graph: vec![0.0; samples],
        });
        ACTIVE.store(true, Ordering::Release);
        Ok(Self { sounds, samples })
    }

    /// One Play tick of interleaved stereo, not clipped.
    pub fn block(&mut self) -> Vec<f32> {
        let mut block = {
            let mut bus = BUS.lock().unwrap();
            std::mem::replace(&mut bus.as_mut().unwrap().graph, vec![0.0; self.samples])
        };
        for sample in &mut block {
            *sample += self.sounds.next().unwrap_or(0.0);
        }
        block
    }

    /// Append one Play tick of interleaved signed 16-bit PCM. Defer allocating
    /// silent prefixes until a real sample arrives. Never gate quiet effects.
    pub fn tick(&mut self, previous_ticks: u32, pcm: &mut Vec<u8>) {
        let mixed = self.block();
        let mut block = vec![0u8; self.samples * 2];
        for (value, dest) in mixed.iter().zip(block.chunks_exact_mut(2)) {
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
