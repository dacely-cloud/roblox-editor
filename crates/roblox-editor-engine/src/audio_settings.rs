//! What a Sound or SoundGroup sounds like, for the native mixer and the
//! browser's alike.

#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub id: u64,
    pub kind: String,
    pub p: Vec<f32>,
    /// The Sound or SoundGroup whose level a compressor follows in place of
    /// its own (CompressorSoundEffect.SideChain); 0 for none.
    pub side: u64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Whose settings these are, as `Effect::side` names it.
    pub own: u64,
    pub gain: f32,
    pub pan: Option<f32>,
    pub effects: Vec<Effect>,
    /// Loss on the way through the world, per band (acoustic simulation).
    pub bands: [f32; 3],
    /// What the sound adds to the simulated room.
    pub send: f32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            own: 0,
            gain: 1.,
            pan: None,
            effects: vec![],
            bands: [1.; 3],
            send: 0.,
        }
    }
}
/// How long an effect sounds on after its input ends, in seconds: an echo
/// until 60 dB below (a minute at most, an estimate), a reverb its decay.
pub fn ring_seconds(e: &Effect) -> f32 {
    let p = |i: usize, d: f32| e.p.get(i).copied().unwrap_or(d);
    match e.kind.as_str() {
        "EchoSoundEffect" => {
            let feedback = p(1, 0.5).clamp(0., 0.99);
            let repeats = if feedback > 0.001 { (0.001f32.ln() / feedback.ln()).ceil() } else { 0. };
            (p(0, 1.).clamp(0.001, 5.) * (1. + repeats)).min(60.)
        }
        "ReverbSoundEffect" => p(0, 1.).clamp(0.1, 60.),
        "ChorusSoundEffect" | "FlangeSoundEffect" | "PitchShiftSoundEffect" => 0.1,
        _ => 0.,
    }
}
pub fn db(v: f32) -> f32 {
    10f32.powf(v / 20.)
}
/// Roblox enum: Inverse=0, Linear=1, LinearSquare=2, InverseTapered=3.
pub fn rolloff(mode: u32, distance: f32, min: f32, max: f32, scale: f32) -> f32 {
    let min = min.max(0.001);
    let max = max.max(min);
    if distance >= max {
        return 0.;
    }
    if distance <= min {
        return 1.;
    }
    let linear = ((max - distance) / (max - min)).clamp(0., 1.);
    let inverse = min / (min + (distance - min) * scale.max(0.));
    match mode {
        1 => linear,
        2 => linear * linear,
        3 => inverse.min(linear * linear),
        _ => inverse,
    }
}

/// How far ahead of the device the graph renders: at least FMOD's default
/// mixer buffer (4 × 1024 frames at 48 kHz, 85 ms; Roblox's mixer is FMOD),
/// so an ordinary hitch (equipping spawns a viewmodel: ~90 ms frames) plays
/// through, and 1.5× the longest recent game frame when frames are slower,
/// up to 200 ms (a longer stall is rendered and dropped instead). The recent
/// peak decays over about a second, so the render-ahead (and with it when
/// Ended fires) stays steady through ordinary jitter.
pub const GRAPH_LATENCY: f64 = 4.0 * 1024.0 / 48000.0;
pub const GRAPH_LATENCY_CAP: f64 = 0.2;
/// The longest stall made up for by rendering and dropping (and the queue's
/// bound when the device stalls).
pub const GRAPH_LATENCY_MAX: f64 = 0.25;

/// The recent peak frame time: jumps to a longer frame, decays ~2 %/frame.
pub fn graph_peak(peak: f64, frame: f64) -> f64 {
    (peak * 0.98).max(frame.min(1.0))
}

/// [`graph_demand`]'s arithmetic: `queued` frames waiting, `starved` frames
/// the device played from an empty queue, `frame` seconds since the last
/// call, `peak` the recent peak frame time ([`graph_peak`]).
pub fn graph_fill(queued: usize, starved: usize, fed: bool, frame: f64, peak: f64) -> (usize, usize) {
    let target = (1.5 * peak).clamp(GRAPH_LATENCY, GRAPH_LATENCY_CAP);
    let target = (target * 48000.0) as usize;
    // A gap over a second is a new session (or a paused one), not a stall.
    let drop = if fed && frame <= 1.0 {
        starved.min((GRAPH_LATENCY_MAX * 48000.0) as usize)
    } else {
        0
    };
    (drop, target.saturating_sub(queued))
}
