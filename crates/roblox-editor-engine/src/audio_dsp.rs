//! Stereo DSP graph used by both the device and the silent WAV renderer.
//! Reverb is a Schroeder approximation, not FMOD's proprietary SFX implementation.
use rodio::{ChannelCount, SampleRate, Source};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const RATE: u32 = 48000;
/// Master limiter ceiling (-0.5 dBFS). Signals with peak <= CEILING pass through
/// bit-for-bit unchanged; hotter sums are smoothly gain-reduced instead of hard-clipping.
pub const LIMITER_CEILING: f32 = 0.9440609;

/// Transparent stereo peak limiter (instant attack, ~50 ms release).
#[derive(Clone, Debug, Default)]
pub struct LimiterState {
    env: f32,
}

impl LimiterState {
    pub fn new() -> Self {
        Self { env: 0.0 }
    }

    #[inline]
    pub fn process_frame(&mut self, x: [f32; 2]) -> [f32; 2] {
        // (-1.0 / (0.05 * 48000.0)).exp()
        const RELEASE: f32 = 0.9995834;
        let l = if x[0].is_finite() { x[0] } else { 0.0 };
        let r = if x[1].is_finite() { x[1] } else { 0.0 };
        let peak = l.abs().max(r.abs());
        self.env = if peak > self.env {
            peak
        } else {
            self.env * RELEASE + peak * (1.0 - RELEASE)
        };
        if self.env > LIMITER_CEILING {
            let g = LIMITER_CEILING / self.env;
            [(l * g).clamp(-1.0, 1.0), (r * g).clamp(-1.0, 1.0)]
        } else {
            [l, r]
        }
    }
}

pub use crate::runtime::domains::media::dsp::pan_amount;
pub use crate::audio_settings::{db, rolloff, Effect, Settings};
pub type Control = Arc<Mutex<Settings>>;

/// Frames over which a changed volume, position or loss is reached: a jump
/// within one sample is a click.
const RAMP: u32 = 512;

/// A playing voice's own volume and whether it runs, set by the game and read
/// by the mixer.
pub struct Voice {
    volume: AtomicU32,
    state: AtomicU32,
}
const RUN: u32 = 0;
const HOLD: u32 = 1;
const STOP: u32 = 2;
/// Its input has ended, its effects sound on.
const RING: u32 = 3;
impl Voice {
    pub fn new(volume: f32, held: bool) -> Arc<Voice> {
        Arc::new(Voice {
            volume: AtomicU32::new(volume.to_bits()),
            state: AtomicU32::new(if held { HOLD } else { RUN }),
        })
    }
    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }
    /// Held: silent, and its position stays.
    pub fn hold(&self, on: bool) {
        // (only the game's thread writes it)
        if self.state.load(Ordering::Relaxed) < STOP {
            self.state.store(if on { HOLD } else { RUN }, Ordering::Relaxed);
        }
    }
    /// Its recording fades out and it ends with its effects ("SoundEffects
    /// attached to a Sound no longer cut out the moment the Sound stops
    /// playing", DevForum 5003368). A held one ends at once.
    pub fn ring_out(&self) {
        let next = if self.state.load(Ordering::Relaxed) == RUN { RING } else { STOP };
        self.state.fetch_max(next, Ordering::Relaxed);
    }
    /// Fades out and ends.
    pub fn stop(&self) {
        self.state.store(STOP, Ordering::Relaxed);
    }
}

/// The simulated room all voices of one output share. Voices add to `send`
/// for the frame being mixed and `RoomSource`, in the same mixer, takes it
/// (one thread pulls them all, so plain loads and stores do).
#[derive(Default)]
pub struct RoomBus {
    send: AtomicU32,
    /// The level of each Sound and SoundGroup a compressor follows, by
    /// `Settings::own`, as of the last frame mixed.
    levels: Mutex<HashMap<u64, Arc<AtomicU32>>>,
    pub room: Mutex<crate::acoustics::Room>,
}
impl RoomBus {
    fn follow(&self, own: u64) -> Arc<AtomicU32> {
        let mut levels = self.levels.lock().unwrap();
        // (only the map holds one nobody follows or feeds)
        levels.retain(|k, v| *k == own || Arc::strong_count(v) > 1);
        levels.entry(own).or_default().clone()
    }
    fn followed(&self, own: u64) -> Option<Arc<AtomicU32>> {
        self.levels.lock().unwrap().get(&own).cloned()
    }
}
pub struct RoomSource {
    bus: Arc<RoomBus>,
    verb: crate::runtime::domains::media::dsp::RoomVerb,
    send: Vec<f32>,
    out: [Vec<f32>; 2],
    at: usize,
    right: Option<f32>,
}
const ROOM_BLOCK: usize = 128;
impl RoomSource {
    pub fn new(bus: Arc<RoomBus>) -> Self {
        Self {
            bus,
            verb: Default::default(),
            send: vec![0.; ROOM_BLOCK],
            out: [vec![0.; ROOM_BLOCK], vec![0.; ROOM_BLOCK]],
            at: 0,
            right: None,
        }
    }
}
impl Iterator for RoomSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if let Some(r) = self.right.take() {
            return Some(r);
        }
        let i = self.at;
        let (l, r) = (self.out[0][i], self.out[1][i]);
        self.send[i] = f32::from_bits(self.bus.send.swap(0, Ordering::Relaxed));
        self.at = (i + 1) % ROOM_BLOCK;
        if self.at == 0 {
            let room = *self.bus.room.lock().unwrap();
            let [left, right] = &mut self.out;
            left.fill(0.);
            right.fill(0.);
            if !self.verb.idle(&room, &self.send) {
                self.verb.process(&self.send, &room, left, right);
            }
        }
        self.right = Some(r);
        Some(l)
    }
}
impl Source for RoomSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// Everything a voice multiplies by, so one ramp serves all: the 2x2 matrix
/// from input to output channels, the bands, the room's share.
type Mix = [f32; 8];
fn mix_of(s: &Settings, volume: f32) -> Mix {
    let g = if s.gain.is_finite() { s.gain.max(0.) * volume } else { 0. };
    let m = match s.pan {
        Some(pan) if pan.is_finite() => {
            let angle = (pan.clamp(-1., 1.) + 1.) * std::f32::consts::FRAC_PI_4;
            // Fold stereo to mono at constant power, then pan. The same
            // ramp also smooths gain, acoustic losses and the room send.
            let mono = std::f32::consts::FRAC_1_SQRT_2 * g;
            let (l, r) = (angle.cos() * mono, angle.sin() * mono);
            [l, l, r, r]
        }
        _ => [g, 0., 0., g],
    };
    [m[0], m[1], m[2], m[3], s.bands[0], s.bands[1], s.bands[2], s.send * volume]
}
struct State {
    spec: Effect,
    delay: Vec<[f32; 2]>,
    cursor: usize,
    env: f32,
    low: [f32; 2],
    high: [f32; 2],
    phase: f32,
    /// The level it follows in place of its input's.
    side: Option<Arc<AtomicU32>>,
}
impl State {
    fn new(spec: Effect) -> Self {
        let n = match spec.kind.as_str() {
            "EchoSoundEffect" => {
                let delay_s = spec.p.first().copied().unwrap_or(1.0).clamp(0.001, 5.0);
                ((delay_s * RATE as f32).ceil() as usize + 2).min(RATE as usize * 5 + 2)
            }
            "ReverbSoundEffect" => RATE as usize / 5 * 4,
            "ChorusSoundEffect" | "FlangeSoundEffect" | "PitchShiftSoundEffect" => {
                RATE as usize / 10
            }
            _ => 0,
        };
        Self {
            spec,
            delay: vec![[0.; 2]; n],
            cursor: 0,
            env: 0.,
            low: [0.; 2],
            high: [0.; 2],
            phase: 0.,
            side: None,
        }
    }
    fn process(&mut self, mut x: [f32; 2]) -> [f32; 2] {
        let p = &self.spec.p;
        let v = |i: usize, d: f32| p.get(i).copied().unwrap_or(d);
        match self.spec.kind.as_str() {
            "EchoSoundEffect" => {
                let n = (v(0, 1.).clamp(0.001, 5.) * RATE as f32) as usize;
                let need = (n + 2).min(RATE as usize * 5 + 2);
                if self.delay.len() < need {
                    self.delay.resize(need, [0.; 2]);
                }
                let j = (self.cursor + self.delay.len() - n.min(self.delay.len() - 1))
                    % self.delay.len();
                let old = self.delay[j];
                for c in 0..2 {
                    self.delay[self.cursor][c] = x[c] + old[c] * v(1, 0.5).clamp(0., 0.99);
                    x[c] = x[c] * db(v(3, 0.)) + old[c] * db(v(2, -6.));
                }
                self.cursor = (self.cursor + 1) % self.delay.len();
            }
            "ReverbSoundEffect" => {
                let decay = v(0, 1.5).clamp(0.1, 20.0);
                let density = v(1, 1.).clamp(0., 1.);
                let diffusion = v(2, 1.).clamp(0., 1.);
                let dry = db(v(4, -6.).clamp(-80., 20.));
                let wet = db(v(3, -6.).clamp(-80., 20.));
                let mut sum = [0.; 2];
                for (i, t) in [0.0297, 0.0371, 0.0411, 0.0437].iter().enumerate() {
                    let n = ((*t * RATE as f32 * (0.7 + 0.3 * density)) as usize).max(1);
                    let j = i * (RATE as usize / 5) + self.cursor % n;
                    let g = 10f32.powf(-3. * *t / decay).clamp(0., 0.995);
                    // Normalize comb-filter input energy so long DecayTime / wet presets
                    // produce a smooth tail instead of +20..30 dB resonant clipping.
                    let in_scale = (1.0 - g * g).max(0.01).sqrt() * 0.5;
                    for c in 0..2 {
                        let y = self.delay[j][c];
                        sum[c] += y * 0.25;
                        self.delay[j][c] = x[c] * in_scale
                            + g * (y * (1. - 0.15 * diffusion) + self.low[c] * 0.15 * diffusion);
                    }
                }
                for c in 0..2 {
                    self.low[c] += 0.2 * (sum[c] - self.low[c]);
                    x[c] = x[c] * dry + sum[c] * wet;
                }
                self.cursor = self.cursor.wrapping_add(1);
            }
            "EqualizerSoundEffect" => {
                let a = 1. - (-std::f32::consts::TAU * 400. / RATE as f32).exp();
                let b = 1. - (-std::f32::consts::TAU * 4000. / RATE as f32).exp();
                let low_g = db(v(0, 0.).clamp(-80., 10.));
                let mid_g = db(v(1, 0.).clamp(-80., 10.));
                let high_g = db(v(2, 0.).clamp(-80., 10.));
                for c in 0..2 {
                    self.low[c] += a * (x[c] - self.low[c]);
                    self.high[c] += b * (x[c] - self.high[c]);
                    x[c] = self.low[c] * low_g
                        + (self.high[c] - self.low[c]) * mid_g
                        + (x[c] - self.high[c]) * high_g;
                }
            }
            "CompressorSoundEffect" => {
                let peak = match &self.side {
                    Some(level) => f32::from_bits(level.load(Ordering::Relaxed)),
                    None => x[0].abs().max(x[1].abs()),
                }
                .max(1e-12);
                let seconds = if peak > self.env {
                    v(2, 0.1)
                } else {
                    v(3, 0.1)
                }
                .max(0.0001);
                let a = (-1. / (seconds * RATE as f32)).exp();
                self.env = a * self.env + (1. - a) * peak;
                let level = 20. * self.env.max(1e-12).log10();
                let reduction = (level - v(0, -40.)).max(0.) * (1. - 1. / v(1, 40.).max(1.));
                let gain = db(v(4, 0.) - reduction);
                x = x.map(|s| s * gain);
            }
            "ChorusSoundEffect" | "FlangeSoundEffect" => {
                self.phase = (self.phase + v(0, 0.5).clamp(0., 20.) / RATE as f32).fract();
                let flange = self.spec.kind == "FlangeSoundEffect";
                let base = if flange { 0.002 } else { 0.02 };
                let depth = v(1, 0.15).clamp(0., 1.);
                let mix = v(2, 0.5).clamp(0., 1.);
                for c in 0..2 {
                    let phase =
                        self.phase * std::f32::consts::TAU + c as f32 * std::f32::consts::FRAC_PI_2;
                    let delay = base * (1. + depth * phase.sin()) * RATE as f32;
                    let at = (self.cursor as f32 + self.delay.len() as f32 - delay)
                        .rem_euclid(self.delay.len() as f32);
                    let a = at as usize;
                    let b = (a + 1) % self.delay.len();
                    let wet = self.delay[a][c] * (1. - at.fract()) + self.delay[b][c] * at.fract();
                    self.delay[self.cursor][c] = x[c] + if flange { wet * 0.5 } else { 0. };
                    x[c] = x[c] * (1. - mix) + wet * mix;
                }
                self.cursor = (self.cursor + 1) % self.delay.len();
            }
            "PitchShiftSoundEffect" => {
                let pitch = v(0, 1.).clamp(0.5, 2.);
                let window = (self.delay.len() / 2) as f32;
                self.phase = (self.phase + (1. - pitch) / window).rem_euclid(1.);
                for c in 0..2 {
                    self.delay[self.cursor][c] = x[c];
                    let mut wet = 0.;
                    for phase in [self.phase, (self.phase + 0.5).fract()] {
                        let at =
                            (self.cursor as f32 + self.delay.len() as f32 - 1. - phase * window)
                                .rem_euclid(self.delay.len() as f32);
                        let i = at as usize;
                        let y = self.delay[i][c] * (1. - at.fract())
                            + self.delay[(i + 1) % self.delay.len()][c] * at.fract();
                        wet += y * (1. - (2. * phase - 1.).abs());
                    }
                    x[c] = if (pitch - 1.).abs() < 1e-6 { x[c] } else { wet };
                }
                self.cursor = (self.cursor + 1) % self.delay.len();
            }
            "DistortionSoundEffect" => {
                // FMOD_DSP_TYPE_DISTORTION waveshaper: level in 0..1 maps to
                // k = 2*level/(1-level), keeping mild levels (e.g. 0.25) warm
                // rather than boosting quiet tails by +25 dB into square waves.
                let level = v(0, 0.5).clamp(0., 0.9999);
                if level > 0. {
                    let k = 2. * level / (1. - level);
                    x = x.map(|s| (1. + k) * s / (1. + k * s.abs()));
                }
            }
            "TremoloSoundEffect" => {
                self.phase = (self.phase + v(0, 5.) / RATE as f32).fract();
                let g = 1.
                    - v(1, 1.).clamp(0., 1.)
                        * (0.5 + 0.5 * (self.phase * std::f32::consts::TAU).sin());
                x = x.map(|s| s * g);
            }
            _ => {}
        }
        x
    }
}
/// Variable-speed stereo linear resampler at `RATE` Hz. Reads `speed`
/// (`f32::to_bits()` in an `AtomicU32`) live on every frame so initial
/// `PlaybackSpeed` is exact from sample 0, live speed changes never click or
/// reset phase, downstream `SoundEffect` DSPs run at true `RATE` Hz, and
/// `rodio::SampleRateConverter` (which starts at speed 1.0 for the first 512
/// samples and can overflow `u32` on coprime rates) is bypassed.
pub struct Resample<S> {
    inner: S,
    speed: Arc<AtomicU32>,
    cur: Option<[f32; 2]>,
    next: Option<[f32; 2]>,
    phase: f64,
    started: bool,
    right: Option<f32>,
}

impl<S> Resample<S> {
    pub fn new(inner: S, speed: Arc<AtomicU32>) -> Self {
        Self {
            inner,
            speed,
            cur: None,
            next: None,
            phase: 0.0,
            started: false,
            right: None,
        }
    }
}

impl<S: Iterator<Item = f32>> Resample<S> {
    #[inline]
    fn read_frame(inner: &mut S) -> Option<[f32; 2]> {
        let l = inner.next()?;
        let r = inner.next().unwrap_or(0.0);
        Some([l, r])
    }
}

impl<S: Source> Iterator for Resample<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(r) = self.right.take() {
            return Some(r);
        }
        if !self.started {
            self.started = true;
            self.cur = Self::read_frame(&mut self.inner);
            self.next = if self.cur.is_some() {
                Self::read_frame(&mut self.inner)
            } else {
                None
            };
        }
        let c = self.cur?;
        let out = match self.next {
            Some(n) => {
                let t = self.phase as f32;
                [c[0] + (n[0] - c[0]) * t, c[1] + (n[1] - c[1]) * t]
            }
            None => c,
        };
        let sp = f32::from_bits(self.speed.load(Ordering::Relaxed));
        let step = if sp.is_finite() { sp.clamp(0.01, 100.0) } else { 1.0 } as f64;
        self.phase += step;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.cur = self.next;
            if self.cur.is_some() {
                self.next = Self::read_frame(&mut self.inner);
            } else {
                break;
            }
        }
        self.right = Some(out[1]);
        Some(out[0])
    }
}

impl<S: Source> Source for Resample<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// Always stereo/48 kHz. A bus remains alive when its input mixer is empty
/// until retired via `stop`.
pub struct Process<S> {
    inner: S,
    control: Control,
    settings: Settings,
    states: Vec<State>,
    right: Option<f32>,
    frames: u32,
    continuous: bool,
    voice: Option<Arc<Voice>>,
    room: Arc<RoomBus>,
    split: [crate::runtime::domains::media::dsp::Split; 2],
    now: Mix,
    goal: Mix,
    left: u32,
    started: bool,
    midway: bool,
    /// Where its own level goes, when a compressor follows it.
    level: Option<Arc<AtomicU32>>,
    /// Frames its effects sound on for, once its input has ended.
    ring: Option<u32>,
    /// What of its input is still heard while it fades out.
    input: f32,
    stop: Option<Arc<AtomicBool>>,
    key: Option<u64>,
    energy: f64,
    peak: f32,
}
impl<S> Process<S> {
    /// A Sound's own stream: its volume and state, and the room it adds to.
    /// `midway`: it starts inside the recording, where a sudden start clicks.
    pub fn voice(mut self, voice: Arc<Voice>, midway: bool) -> Self {
        self.midway = midway;
        self.voice = Some(voice);
        self
    }
    pub fn new(inner: S, control: Control, room: Arc<RoomBus>, continuous: bool) -> Self {
        Self {
            inner,
            control,
            settings: Settings::default(),
            states: vec![],
            right: None,
            frames: 0,
            continuous,
            voice: None,
            room,
            split: Default::default(),
            now: [0.; 8],
            goal: [0.; 8],
            left: 0,
            started: false,
            midway: false,
            level: None,
            ring: None,
            input: 1.,
            stop: None,
            key: None,
            energy: 0.,
            peak: 0.,
        }
    }
    pub fn tagged(mut self, key: u64) -> Self {
        self.key = Some(key);
        self
    }
    pub fn stoppable(mut self, stop: Arc<AtomicBool>) -> Self {
        self.stop = Some(stop);
        self
    }
}
impl<S> Process<S> {
    /// From here on only what its effects still hold is heard.
    fn end_input(&mut self) {
        if self.ring.is_none() {
            let seconds: f32 = self.settings.effects.iter().map(crate::audio_settings::ring_seconds).sum();
            let frames = (seconds * RATE as f32) as u32;
            self.ring = Some(if frames > 0 { frames + RAMP } else { 0 });
        }
    }
}
impl<S> Drop for Process<S> {
    fn drop(&mut self) {
        if let Some(level) = &self.level {
            level.store(0, Ordering::Relaxed);
        }
    }
}
impl<S: Source> Iterator for Process<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if let Some(r) = self.right.take() {
            return Some(r);
        }
        if self.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
            return None;
        }
        const BLOCK: u32 = 128;
        if self.frames % BLOCK == 0 {
            let settings = self.control.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if settings.effects != self.settings.effects {
                let mut old = std::mem::take(&mut self.states);
                self.states = settings
                    .effects
                    .iter()
                    .map(|e| {
                        if let Some(i) = old
                            .iter()
                            .position(|s| s.spec.id == e.id && s.spec.kind == e.kind)
                        {
                            let mut state = old.remove(i);
                            state.spec = e.clone();
                            state
                        } else {
                            State::new(e.clone())
                        }
                    })
                    .collect();
            }
            for state in &mut self.states {
                state.side = (state.spec.side != 0).then(|| {
                    state.side.take().filter(|_| self.settings.effects == settings.effects)
                        .unwrap_or_else(|| self.room.follow(state.spec.side))
                });
            }
            self.level = if settings.own == 0 { None } else { self.room.followed(settings.own) };
            self.settings = settings;
        }
        let mut state = self.voice.as_ref().map_or(RUN, |v| v.state.load(Ordering::Relaxed));
        if state == RING {
            if self.ring.is_none() {
                self.end_input();
            }
            state = if self.ring == Some(0) { STOP } else { RUN };
        }
        if self.frames % 128 == 0 || state != RUN {
            let volume = match &self.voice {
                Some(_) if state != RUN => 0.,
                Some(v) => f32::from_bits(v.volume.load(Ordering::Relaxed)),
                None => 1.,
            };
            let goal = mix_of(&self.settings, volume);
            if !self.started {
                self.started = state == RUN;
                (self.now, self.goal) = (goal, goal);
                if self.started && self.midway {
                    self.now = [0., 0., 0., 0., goal[4], goal[5], goal[6], 0.];
                    self.left = RAMP;
                }
            } else if goal != self.goal {
                self.goal = goal;
                self.left = RAMP;
            }
        }
        if state != RUN && self.left == 0 {
            if state == STOP {
                return None;
            }
            self.frames = self.frames.wrapping_add(1);
            self.right = Some(0.);
            return Some(0.);
        }
        if self.left > 0 {
            let k = 1. / self.left as f32;
            for (now, goal) in self.now.iter_mut().zip(self.goal) {
                *now += (goal - *now) * k;
            }
            self.left -= 1;
        }
        let mut x = [0.; 2];
        if self.input > 0. {
            match self.inner.next() {
                Some(left) => x = [left, self.inner.next().unwrap_or(0.)],
                None if self.continuous => {}
                None => {
                    self.end_input();
                    self.input = 0.;
                }
            }
        }
        // (a stopped one with nothing to ring out fades as a whole below)
        if self.ring == Some(0) && state != STOP {
            return None;
        }
        if let Some(left) = self.ring.as_mut().filter(|left| **left > 0) {
            *left -= 1;
            x = x.map(|s| s * self.input);
            self.input = (self.input - 1. / RAMP as f32).max(0.);
        }
        for s in &mut self.states {
            x = s.process(x);
        }
        let m = &self.now;
        if m[7] > 0. {
            let sum = f32::from_bits(self.room.send.load(Ordering::Relaxed));
            let add = (x[0] + x[1]) * 0.5 * m[7];
            self.room.send.store((sum + add).to_bits(), Ordering::Relaxed);
        }
        let bands = [m[4], m[5], m[6]];
        if bands != [1.; 3] {
            x = [self.split[0].tick(x[0], bands), self.split[1].tick(x[1], bands)];
        }
        x = [m[0] * x[0] + m[1] * x[1], m[2] * x[0] + m[3] * x[1]];
        if let Some(level) = &self.level {
            level.store(x[0].abs().max(x[1].abs()).to_bits(), Ordering::Relaxed);
        }
        self.energy += x.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
        self.peak = self.peak.max(x[0].abs()).max(x[1].abs());
        if self.frames % RATE == RATE - 1 {
            if let (Some(key), Some(path)) = (self.key, std::env::var_os("ROBLOX_EDITOR_AUDIO_RMS")) {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(
                        f,
                        "key={key} frames={} rms={} peak={} gain={} pan={:?} effects={:?}",
                        self.frames + 1,
                        (self.energy / (2. * RATE as f64)).sqrt(),
                        self.peak,
                        self.settings.gain,
                        self.settings.pan,
                        self.settings.effects
                    );
                }
            }
            self.energy = 0.;
            self.peak = 0.;
        }
        self.frames = self.frames.wrapping_add(1);
        self.right = Some(x[1]);
        Some(x[0])
    }
}
impl<S: Source> Source for Process<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// Master output stage (stereo/48 kHz) placed after all SoundGroup / AmbientReverb buses:
/// applies live master volume + mute smoothly on the audio thread and runs the peak limiter.
pub struct MasterOut<S> {
    inner: S,
    local_muted: Arc<AtomicBool>,
    gain_fn: fn() -> f32,
    limit: bool,
    limiter: LimiterState,
    right: Option<f32>,
    frames: u32,
    cur_gain: f32,
    step_gain: f32,
    ramp_left: u32,
    initialized: bool,
}

impl<S> MasterOut<S> {
    pub fn new(
        inner: S,
        local_muted: Arc<AtomicBool>,
        gain_fn: fn() -> f32,
        limit: bool,
    ) -> Self {
        Self {
            inner,
            local_muted,
            gain_fn,
            limit,
            limiter: LimiterState::new(),
            right: None,
            frames: 0,
            cur_gain: 1.0,
            step_gain: 0.0,
            ramp_left: 0,
            initialized: false,
        }
    }
}

impl<S: Source> Iterator for MasterOut<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(r) = self.right.take() {
            return Some(r);
        }
        const BLOCK: u32 = 128;
        if self.frames % BLOCK == 0 {
            let target = if self.local_muted.load(Ordering::Relaxed) {
                0.0
            } else {
                let g = (self.gain_fn)();
                if g.is_finite() { g.max(0.0) } else { 0.0 }
            };
            if !self.initialized {
                self.initialized = true;
                self.cur_gain = target;
                self.step_gain = 0.0;
                self.ramp_left = 0;
            } else {
                self.step_gain = (target - self.cur_gain) / BLOCK as f32;
                self.ramp_left = BLOCK;
            }
        }
        let left = self.inner.next().unwrap_or(0.0);
        let right = self.inner.next().unwrap_or(0.0);
        if self.ramp_left > 0 {
            self.cur_gain += self.step_gain;
            self.ramp_left -= 1;
        }
        let mut x = [left * self.cur_gain, right * self.cur_gain];
        if self.limit {
            x = self.limiter.process_frame(x);
        }
        self.frames = self.frames.wrapping_add(1);
        self.right = Some(x[1]);
        Some(x[0])
    }
}

impl<S: Source> Source for MasterOut<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audio_rolloff_curves() {
        for m in 0..4 {
            assert_eq!(rolloff(m, 0., 6., 120., 1.), 1.);
            assert_eq!(rolloff(m, 120., 6., 120., 1.), 0.);
            let mut prev = 1.;
            for d in 6..120 {
                let g = rolloff(m, d as f32, 6., 120., 1.);
                assert!(g <= prev);
                prev = g;
            }
        }
        assert!((rolloff(3, 60., 6., 120., 1.) - 0.1).abs() < 1e-6);
        assert!((rolloff(2, 63., 6., 120., 1.) - 0.25).abs() < 1e-6);
    }
    #[test]
    fn audio_echo_impulse() {
        let mut s = State::new(Effect {
            id: 1,
            kind: "EchoSoundEffect".into(),
            p: vec![0.01, 0.5, 0., 0.],
            side: 0,
        });
        assert_eq!(s.process([1.; 2]), [1.; 2]);
        for _ in 1..480 {
            assert_eq!(s.process([0.; 2]), [0.; 2]);
        }
        assert_eq!(s.process([0.; 2]), [1.; 2]);
        for _ in 481..960 {
            s.process([0.; 2]);
        }
        assert_eq!(s.process([0.; 2]), [0.5; 2]);
    }
    #[test]
    fn audio_compressor_settles() {
        let mut s = State::new(Effect {
            id: 1,
            kind: "CompressorSoundEffect".into(),
            p: vec![-20., 2., 0.01, 0.1, 0.],
            side: 0,
        });
        let mut y = [0.; 2];
        for _ in 0..48000 {
            y = s.process([1.; 2]);
        }
        assert!((y[0] - db(-10.)).abs() < 0.001);
    }
    fn tone(level: f32, seconds: f32) -> rodio::buffer::SamplesBuffer {
        rodio::buffer::SamplesBuffer::new(
            ChannelCount::new(2).unwrap(),
            SampleRate::new(RATE).unwrap(),
            vec![level; (seconds * RATE as f32) as usize * 2],
        )
    }
    fn control(own: u64, effect: Option<Effect>) -> Control {
        Arc::new(Mutex::new(Settings { own, effects: effect.into_iter().collect(), ..Settings::default() }))
    }
    #[test]
    fn a_compressor_follows_its_side_chain() {
        let room = Arc::new(RoomBus::default());
        let duck = Effect {
            id: 1,
            kind: "CompressorSoundEffect".into(),
            p: vec![-20., 2., 0.001, 0.05, 0.],
            side: 7,
        };
        let mut music = Process::new(tone(0.05, 2.), control(6, Some(duck)), room.clone(), false);
        let mut level = |side: Option<&mut Process<rodio::buffer::SamplesBuffer>>| {
            let mut last = 0.;
            let mut side = side;
            for _ in 0..RATE {
                last = music.next().unwrap();
                if let Some(s) = side.as_mut() {
                    s.next();
                }
            }
            last / 0.05
        };
        let mut voice = Process::new(tone(1., 1.), control(7, None), room.clone(), false);
        assert!((level(Some(&mut voice)) - db(-10.)).abs() < 0.001, "20 dB over the threshold at 2:1");
        drop(voice);
        assert!((level(None) - 1.).abs() < 0.001, "its own level is under the threshold");
    }
    #[test]
    fn a_stopped_sounds_echo_rings_out() {
        let echo = Effect { id: 1, kind: "EchoSoundEffect".into(), p: vec![0.1, 0.5, 0., 0.], side: 0 };
        for (effect, stop) in [(Some(echo.clone()), true), (Some(echo), false), (None, true)] {
            let rings = effect.is_some();
            let voice = Voice::new(1., false);
            let mut p = Process::new(tone(0.1, 0.5), control(1, effect), Default::default(), false).voice(voice.clone(), false);
            for _ in 0..RATE * if stop { 1 } else { 2 } / 2 {
                p.next().unwrap();
            }
            if stop {
                voice.ring_out();
            }
            let rest: Vec<f32> = p.collect();
            let seconds = rest.len() as f32 / 2. / RATE as f32;
            if rings {
                assert!((1. ..1.7).contains(&seconds), "{seconds}");
                assert!(rest[RATE as usize / 5].abs() > 0.02 && rest.last().unwrap().abs() < 1e-3);
            } else {
                assert!(seconds < 0.02, "{seconds}");
            }
        }
    }
    #[test]
    fn audio_reverb_has_tail_and_is_stable() {
        let mut s = State::new(Effect {
            id: 1,
            kind: "ReverbSoundEffect".into(),
            p: vec![1.5, 1., 0.9, 0., -80.],
            side: 0,
        });
        s.process([1.; 2]);
        let mut energy = 0.;
        for _ in 0..RATE * 5 {
            let y = s.process([0.; 2]);
            assert!(y[0].is_finite() && y[0].abs() < 2.);
            energy += y[0] * y[0];
        }
        assert!(energy > 0.01);
    }

    #[test]
    fn audio_distortion_fmod_curve_and_gain_bounds() {
        let mut bypass = State::new(Effect {
            id: 1,
            kind: "DistortionSoundEffect".into(),
            p: vec![0.0],
            side: 0,
        });
        assert_eq!(bypass.process([0.25, -0.5]), [0.25, -0.5]);

        let mut mild = State::new(Effect {
            id: 2,
            kind: "DistortionSoundEffect".into(),
            p: vec![0.25],
            side: 0,
        });
        let q = mild.process([0.01, -0.01]);
        assert!(q[0] > 0.01 && q[0] < 0.02, "quiet tail must not blow up: {q:?}");
        let m = mild.process([0.25, -0.25]);
        assert!((m[0] - 0.35714).abs() < 1e-3 && (m[1] + 0.35714).abs() < 1e-3, "{m:?}");

        let mut heavy = State::new(Effect {
            id: 3,
            kind: "DistortionSoundEffect".into(),
            p: vec![0.95],
            side: 0,
        });
        let h = heavy.process([0.25, -1.0]);
        assert!(h[0] > m[0] && h[0] <= 1.0 && h[1] >= -1.0 && h[1] < -0.99, "{h:?}");
    }

    #[test]
    fn audio_resample_exact_from_sample_zero_and_live_speed() {
        use rodio::buffer::SamplesBuffer;
        use std::num::NonZero;
        // 100 stereo frames: linear ramp 0.0..1.0 on L, -0.0..-1.0 on R.
        let mut data = Vec::with_capacity(200);
        for i in 0..100 {
            let v = i as f32 / 100.0;
            data.push(v);
            data.push(-v);
        }
        let buf = || SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(RATE).unwrap(), data.clone());

        // Speed 1.0: exact pass-through.
        let sp = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let out1: Vec<f32> = Resample::new(buf(), sp).collect();
        assert_eq!(out1.len(), 200);
        assert!((out1[20] - 0.1).abs() < 1e-6);

        // Speed 2.0: exact from sample 0 (50 frames = 100 samples, stepping by 2 frames).
        let sp2 = Arc::new(AtomicU32::new(2.0f32.to_bits()));
        let out2: Vec<f32> = Resample::new(buf(), sp2).collect();
        assert_eq!(out2.len(), 100);
        assert!((out2[0] - 0.0).abs() < 1e-6);
        assert!((out2[2] - 0.02).abs() < 1e-6);

        // Speed 0.5: 200 frames = 400 samples, linear midpoint at frame 1.
        let sp_half = Arc::new(AtomicU32::new(0.5f32.to_bits()));
        let out_half: Vec<f32> = Resample::new(buf(), sp_half.clone()).collect();
        assert_eq!(out_half.len(), 400);
        assert!((out_half[2] - 0.005).abs() < 1e-6);

        // Live speed change mid-stream takes effect immediately without clicks or NaN.
        let sp_live = Arc::new(AtomicU32::new(0.8f32.to_bits()));
        let mut r = Resample::new(buf(), sp_live.clone());
        let first_l = r.next().unwrap();
        let _first_r = r.next().unwrap();
        let second_l = r.next().unwrap();
        let _second_r = r.next().unwrap();
        assert!((first_l - 0.0).abs() < 1e-6);
        assert!((second_l - 0.008).abs() < 1e-5, "speed 0.8 must apply on frame 1, got {second_l}");
        sp_live.store(2.0f32.to_bits(), Ordering::Relaxed);
        let rest: Vec<f32> = r.collect();
        assert!(rest.iter().all(|s| s.is_finite()));
        assert!(rest.len() < 120, "live speedup should shorten remaining stream: {}", rest.len());
    }

    #[test]
    fn audio_limiter_preserves_quiet_and_clamps_hot_sums() {
        let mut lim = LimiterState::new();
        assert_eq!(lim.process_frame([0.25, -0.5]), [0.25, -0.5]);
        assert_eq!(lim.process_frame([0.9, -0.9]), [0.9, -0.9]);
        let hot = lim.process_frame([4.0, -2.0]);
        assert!(hot[0] <= LIMITER_CEILING + 1e-6 && hot[0] > 0.9, "{hot:?}");
        assert!(hot[1] >= -LIMITER_CEILING && hot[1] < 0.0, "{hot:?}");
        let bad = lim.process_frame([f32::NAN, f32::INFINITY]);
        assert_eq!(bad, [0.0, 0.0]);
    }

    #[test]
    fn audio_reverb_long_decay_does_not_blow_up() {
        // Hangar-like 10s decay with steady sine input must stay bounded (not +30 dB).
        let mut s = State::new(Effect {
            id: 1,
            kind: "ReverbSoundEffect".into(),
            p: vec![10.0, 1.0, 1.0, -7.4, 0.0],
            side: 0,
        });
        let mut peak = 0.0f32;
        for i in 0..RATE * 2 {
            let v = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin();
            let y = s.process([v, v]);
            assert!(y[0].is_finite() && y[1].is_finite());
            peak = peak.max(y[0].abs()).max(y[1].abs());
        }
        assert!(peak < 1.5, "long-decay reverb blew up: peak={peak}");
    }

    #[test]
    fn audio_pan_amount_collapses_near_field() {
        assert_eq!(pan_amount(0.0, 10.0), 0.0);
        assert!((pan_amount(20.0, 20.0) - 1.0).abs() < 1e-6);
        assert!((pan_amount(-20.0, 20.0) + 1.0).abs() < 1e-6);
        // At 0.25 studs right of listener, pan must collapse near center rather than hard-right.
        let near = pan_amount(0.25, 0.25);
        assert!(near > 0.0 && near < 0.1, "near-field pan should collapse: {near}");
    }
}
