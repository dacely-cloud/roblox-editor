//! Engine API domain: media. See crates/roblox-editor-engine/src/domains/mod.rs for the hook contract.
//!
//! The Audio* API as a real processing graph: Wires connect pins
//! (GetInputPins / GetOutputPins / GetConnectedWires, Wire.Connected,
//! WiringChanged), AudioPlayers decode their asset and play it, effects
//! process it (media_dsp.rs), AudioEmitters are heard by AudioListeners
//! through their distance / angle curves and panning, AudioAnalyzers measure
//! what reaches them (RmsLevel, PeakLevel, GetSpectrum) and
//! AudioDeviceOutput plays it (audio::graph_output; silent under
//! ROBLOX_EDITOR_NO_AUDIO). The graph renders once per frame at 48 kHz.
//!
//! Studio's rules, measured in an offline Studio (checks/parity/media.md):
//! - A wire's validity is decided when its SourceInstance / TargetInstance /
//!   SourceName / TargetName are set: unknown pin, a loop (target already
//!   reaches source, or source == target) and a duplicate of a connected
//!   wire are refused, with an error in Output only when the wire is in the
//!   DataModel at that moment. Parenting doesn't re-check, so wires built
//!   outside the DataModel (or loaded from a file) all connect.
//! - Connected = valid and wire, source and target all in the DataModel.
//! - WiringChanged(connected, pin, wire, other) fires on the source, then on
//!   the target, for every change of Connected.
//! - AudioPlayer: Play() with no asset still sets IsPlaying; the asset loads
//!   (IsReady false → true, TimeLength) and plays then. At the end IsPlaying
//!   turns false without a Changed signal, Ended fires and TimePosition goes
//!   back to the start the next frame; Looping fires Looped per wrap.
//!   Stop() keeps TimePosition.
//!
//! Where Studio has no backend offline (text-to-speech, speech-to-text,
//! recording, voice, video capture), Roblox editor does what Studio does then:
//! see media_misc.rs.
#![allow(unused_imports, unused_variables)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use mlua::{Lua, MultiValue, Table, Value};
use rbx_dom_weak::types::{Content, Enum, Ref, Variant, VariantType};
use rbx_dom_weak::ustr;

use roblox_editor_core::log::Level;
use crate::audio::Pcm;
use roblox_editor_core::doc::Document;
use roblox_editor_core::math::Xform;
use crate::runtime::*;

#[path = "media_dsp.rs"]
pub mod dsp;
#[path = "media_misc.rs"]
mod misc;
#[path = "media_sound.rs"]
mod sound;
#[path = "media_video.rs"]
pub mod video;

use dsp::Buf;

// ------------------------------------------------------------------ tables

/// Classes with pins.
///
/// AudioStreamReader / AudioStreamWriter carry samples through their wires:
/// see "stream pair" below.
pub const WIRABLE: [&str; 29] = [
    "AudioPlayer", "AudioEmitter", "AudioListener", "AudioAnalyzer", "AudioRecorder",
    "AudioFader", "AudioDeviceInput", "AudioDeviceOutput", "AudioChannelMixer",
    "AudioChannelSplitter", "AudioChorus", "AudioCompressor", "AudioDistortion", "AudioEcho",
    "AudioEqualizer", "AudioFilter", "AudioFlanger", "AudioGate", "AudioLimiter",
    "AudioPitchShifter", "AudioReverb", "AudioTremolo", "AudioWindSynthesizer",
    "AudioSpeechToText", "AudioTextToSpeech", "VideoPlayer", "VideoDisplay",
    "AudioStreamReader", "AudioStreamWriter",
];

const MIXER_IN: [&str; 13] = [
    "BackLeft", "BackRight", "Center", "Input", "Left", "Right", "Sub", "SurroundLeft",
    "SurroundRight", "TopBackLeft", "TopBackRight", "TopLeft", "TopRight",
];
const SPLITTER_OUT: [&str; 13] = [
    "BackLeft", "BackRight", "Center", "Left", "Output", "Right", "Sub", "SurroundLeft",
    "SurroundRight", "TopBackLeft", "TopBackRight", "TopLeft", "TopRight",
];

/// (input pins, output pins), as Studio lists them (sorted).
pub fn pins(class: &str) -> (&'static [&'static str], &'static [&'static str]) {
    const IN: &[&str] = &["Input"];
    const OUT: &[&str] = &["Output"];
    const NONE: &[&str] = &[];
    match class {
        "AudioPlayer" | "AudioListener" | "AudioDeviceInput" | "AudioWindSynthesizer"
        | "AudioTextToSpeech" | "VideoPlayer" | "AudioStreamWriter" => (NONE, OUT),
        "AudioEmitter" | "AudioAnalyzer" | "AudioRecorder" | "AudioDeviceOutput"
        | "AudioSpeechToText" | "VideoDisplay" | "AudioStreamReader" => (IN, NONE),
        "AudioChannelMixer" => (&MIXER_IN, OUT),
        "AudioChannelSplitter" => (IN, &SPLITTER_OUT),
        "AudioCompressor" => (&["Input", "Sidechain"], OUT),
        c if WIRABLE.contains(&c) => (IN, OUT),
        _ => (NONE, NONE),
    }
}

/// Studio's ranges (setter clamps), measured by writing ±1e9.
const CLAMPS: &[(&str, &str, f32, f32)] = &[
    ("AudioCompressor", "Attack", 0.0001, 0.5),
    ("AudioCompressor", "MakeupGain", -30.0, 30.0),
    ("AudioCompressor", "Ratio", 1.0, 50.0),
    ("AudioCompressor", "Release", 0.01, 5.0),
    ("AudioCompressor", "Threshold", -60.0, 0.0),
    ("AudioFlanger", "Depth", 0.01, 1.0),
    ("AudioFlanger", "Mix", 0.0, 1.0),
    ("AudioFlanger", "Rate", 0.0, 20.0),
    ("AudioChorus", "Depth", 0.0, 1.0),
    ("AudioChorus", "Mix", 0.0, 1.0),
    ("AudioChorus", "Rate", 0.0, 20.0),
    ("AudioWindSynthesizer", "Volume", 0.0, 3.0),
    ("AudioReverb", "DecayRatio", 0.1, 1.0),
    ("AudioReverb", "DecayTime", 0.1, 20.0),
    ("AudioReverb", "Density", 0.1, 1.0),
    ("AudioReverb", "Diffusion", 0.1, 1.0),
    ("AudioReverb", "DryLevel", -80.0, 20.0),
    ("AudioReverb", "EarlyDelayTime", 0.0, 0.3),
    ("AudioReverb", "HighCutFrequency", 20.0, 20000.0),
    ("AudioReverb", "LateDelayTime", 0.0, 0.1),
    ("AudioReverb", "LowShelfFrequency", 20.0, 20000.0),
    ("AudioReverb", "LowShelfGain", -36.0, 12.0),
    ("AudioReverb", "ReferenceFrequency", 20.0, 20000.0),
    ("AudioReverb", "WetLevel", -80.0, 20.0),
    ("AudioPitchShifter", "Pitch", 0.5, 2.0),
    ("AudioEqualizer", "HighGain", -80.0, 10.0),
    ("AudioEqualizer", "LowGain", -80.0, 10.0),
    ("AudioEqualizer", "MidGain", -80.0, 10.0),
    ("AudioEcho", "DelayTime", 0.001, 5.0),
    ("AudioEcho", "DryLevel", -80.0, 10.0),
    ("AudioEcho", "Feedback", 0.0, 1.0),
    ("AudioEcho", "RampTime", 0.0, 60000.0),
    ("AudioEcho", "WetLevel", -80.0, 10.0),
    ("AudioGate", "Attack", 0.001, 5.0),
    ("AudioGate", "Release", 0.001, 5.0),
    ("AudioTremolo", "Depth", 0.0, 1.0),
    ("AudioTremolo", "Duty", 0.0, 1.0),
    ("AudioTremolo", "Frequency", 0.0, 20.0),
    ("AudioTremolo", "Shape", 0.0, 1.0),
    ("AudioTremolo", "Skew", -1.0, 1.0),
    ("AudioTremolo", "Square", 0.0, 1.0),
    ("AudioFader", "Volume", 0.0, 3.0),
    ("AudioLimiter", "MaxLevel", -12.0, 0.0),
    ("AudioLimiter", "Release", 0.001, 1.0),
    ("AudioTextToSpeech", "Pitch", -12.0, 12.0),
    ("AudioTextToSpeech", "PlaybackSpeed", 0.0, 20.0),
    ("AudioTextToSpeech", "Speed", 0.5, 2.0),
    ("AudioTextToSpeech", "Volume", 0.0, 3.0),
    ("AudioDistortion", "Level", 0.0, 1.0),
    ("AudioPlayer", "Volume", 0.0, 10.0),
    ("VideoFrame", "Volume", 0.0, 10.0),
    ("AudioPlayer", "PlaybackSpeed", 0.0, 20.0),
    // (REE sound_group_volume: 0..10, a NaN ignored; sound_pitch and
    // sound_transport: PlaybackSpeed and its alias Pitch 0..20)
    ("Sound", "Volume", 0.0, 10.0),
    ("SoundGroup", "Volume", 0.0, 10.0),
    ("Sound", "PlaybackSpeed", 0.0, 20.0),
    ("Sound", "Pitch", 0.0, 20.0),
    ("AudioFilter", "Frequency", 20.0, 22000.0),
    ("AudioFilter", "Gain", -30.0, 30.0),
    ("AudioFilter", "Q", 0.1, 10.0),
    ("AudioDeviceInput", "Volume", 0.0, 3.0),
];

/// NumberRange setters: (class, property, lowest, highest).
const RANGE_CLAMPS: &[(&str, &str, f32, f32)] = &[
    ("AudioGate", "Threshold", -80.0, 30.0),
    ("AudioEqualizer", "MidRange", 200.0, 20000.0),
];

/// Studio's defaults, for parameters the reflection database may lack.
const DEFAULTS: &[(&str, &str, f32)] = &[
    ("AudioChorus", "Depth", 0.45), ("AudioChorus", "Mix", 0.85), ("AudioChorus", "Rate", 5.0),
    ("AudioFlanger", "Depth", 0.45), ("AudioFlanger", "Mix", 0.85), ("AudioFlanger", "Rate", 5.0),
    ("AudioCompressor", "Attack", 0.1), ("AudioCompressor", "MakeupGain", 0.0),
    ("AudioCompressor", "Ratio", 40.0), ("AudioCompressor", "Release", 0.1),
    ("AudioCompressor", "Threshold", -40.0),
    ("AudioDistortion", "Level", 0.5),
    ("AudioEcho", "DelayTime", 1.0), ("AudioEcho", "DryLevel", 0.0), ("AudioEcho", "Feedback", 0.5),
    ("AudioEcho", "RampTime", 0.0), ("AudioEcho", "WetLevel", 0.0),
    ("AudioEqualizer", "HighGain", 0.0), ("AudioEqualizer", "LowGain", 0.0), ("AudioEqualizer", "MidGain", 0.0),
    ("AudioFilter", "Frequency", 2000.0), ("AudioFilter", "Gain", 0.0), ("AudioFilter", "Q", 0.707),
    ("AudioGate", "Attack", 0.01), ("AudioGate", "Release", 0.1),
    ("AudioLimiter", "MaxLevel", 0.0), ("AudioLimiter", "Release", 0.01),
    ("AudioPitchShifter", "Pitch", 1.25),
    ("AudioReverb", "DecayRatio", 0.5), ("AudioReverb", "DecayTime", 1.5), ("AudioReverb", "Density", 1.0),
    ("AudioReverb", "Diffusion", 1.0), ("AudioReverb", "DryLevel", 0.0), ("AudioReverb", "EarlyDelayTime", 0.02),
    ("AudioReverb", "HighCutFrequency", 20000.0), ("AudioReverb", "LateDelayTime", 0.04),
    ("AudioReverb", "LowShelfFrequency", 250.0), ("AudioReverb", "LowShelfGain", 0.0),
    ("AudioReverb", "ReferenceFrequency", 5000.0), ("AudioReverb", "WetLevel", -6.0),
    ("AudioTremolo", "Depth", 1.0), ("AudioTremolo", "Duty", 0.5), ("AudioTremolo", "Frequency", 5.0),
    ("AudioTremolo", "Shape", 0.0), ("AudioTremolo", "Skew", 0.0), ("AudioTremolo", "Square", 0.0),
    ("AudioFader", "Volume", 1.0),
    ("AudioWindSynthesizer", "Volume", 1.0),
    ("AudioPlayer", "Volume", 1.0), ("AudioPlayer", "PlaybackSpeed", 1.0),
    ("AudioDeviceInput", "Volume", 1.0),
];

fn default_f(class: &str, k: &str) -> f32 {
    DEFAULTS.iter().find(|(c, p, _)| *c == class && *p == k).map_or(0.0, |x| x.2)
}

// --------------------------------------------------------- property access

fn pf(d: &Document, r: Ref, k: &str, def: f32) -> f32 {
    match d.prop(r, k) {
        Some(Variant::Float32(f)) => f,
        Some(Variant::Float64(f)) => f as f32,
        Some(Variant::Int32(i)) => i as f32,
        Some(Variant::Int64(i)) => i as f32,
        _ => def,
    }
}
fn pd(d: &Document, r: Ref, k: &str, def: f64) -> f64 {
    match d.prop(r, k) {
        Some(Variant::Float32(f)) => f as f64,
        Some(Variant::Float64(f)) => f,
        Some(Variant::Int32(i)) => i as f64,
        _ => def,
    }
}
fn pb(d: &Document, r: Ref, k: &str, def: bool) -> bool {
    match d.prop(r, k) {
        Some(Variant::Bool(b)) => b,
        _ => def,
    }
}
fn pe(d: &Document, r: Ref, k: &str, def: u32) -> u32 {
    match d.prop(r, k) {
        Some(Variant::Enum(e)) => e.to_u32(),
        _ => def,
    }
}
fn prange(d: &Document, r: Ref, k: &str, def: (f32, f32)) -> (f32, f32) {
    match d.prop(r, k) {
        Some(Variant::NumberRange(n)) => (n.min, n.max),
        _ => def,
    }
}
fn pref(d: &Document, r: Ref, k: &str) -> Option<Ref> {
    match d.prop(r, k) {
        Some(Variant::Ref(x)) if !x.is_none() && d.exists(x) => Some(x),
        _ => None,
    }
}
fn pstr(d: &Document, r: Ref, k: &str) -> String {
    match d.prop(r, k) {
        Some(Variant::String(s)) => s,
        Some(Variant::ContentId(c)) => c.as_str().to_string(),
        Some(Variant::Content(c)) => c.as_uri().unwrap_or("").to_string(),
        _ => String::new(),
    }
}
fn class_of(d: &Document, r: Ref) -> String {
    d.class_of(r).map(|c| c.to_string()).unwrap_or_default()
}
fn name_of(d: &Document, r: Ref) -> String {
    d.dom.get_by_ref(r).map(|i| i.name.clone()).unwrap_or_default()
}

/// In the DataModel (a descendant of the root).
fn in_dm(d: &Document, r: Ref) -> bool {
    let root = d.dom.root_ref();
    let mut cur = r;
    for _ in 0..4096 {
        if cur == root {
            return true;
        }
        match d.dom.get_by_ref(cur) {
            Some(i) => cur = i.parent(),
            None => return false,
        }
        if cur.is_none() {
            return false;
        }
    }
    false
}

/// Effect parameters read straight from the instance.
struct NodeParams<'a> {
    d: &'a Document,
    r: Ref,
    class: &'a str,
}

impl dsp::Params for NodeParams<'_> {
    fn f(&self, k: &str) -> f32 {
        pf(self.d, self.r, k, default_f(self.class, k))
    }
    fn b(&self, k: &str) -> bool {
        pb(self.d, self.r, k, false)
    }
    fn range(&self, k: &str) -> (f32, f32) {
        let def = match (self.class, k) {
            ("AudioEqualizer", "MidRange") => (400.0, 4000.0),
            ("AudioGate", "Threshold") => (-36.0, -24.0),
            _ => (0.0, 0.0),
        };
        prange(self.d, self.r, k, def)
    }
    fn e(&self, k: &str) -> u32 {
        let def = match k {
            "WindowSize" => 1,
            _ => 0,
        };
        pe(self.d, self.r, k, def)
    }
}

// ------------------------------------------------------------------- state

#[derive(Clone, Default)]
struct WireRec {
    valid: bool,
    connected: bool,
    /// Whether the wire is currently listed on its source/target pin (GetConnectedWires).
    on_source: bool,
    on_target: bool,
    /// (source, source pin, target, target pin) while connected.
    ends: Option<(Ref, String, Ref, String)>,
    /// The four properties when validity was last decided: a change made
    /// elsewhere (replication) is re-validated quietly.
    seen: Option<(Option<Ref>, String, Option<Ref>, String)>,
}

/// (target, pin) → [(source, source pin)] over connected wires.
type Inputs = HashMap<(Ref, String), Vec<(Ref, String)>>;

/// A stream node's sample queue, one per channel: written at the back,
/// consumed from the front.
type Ring = Vec<VecDeque<f32>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SinkKind {
    DeviceOutput,
    Analyzer,
    StreamReader,
}

/// The frame's walks over `Media::nodes`, made once per change of it: each
/// node's place in it, and in its order the AudioPlayers, AudioEmitters and
/// sinks (AudioDeviceOutput, AudioAnalyzer, AudioStreamReader).
#[derive(Default)]
struct NodeLists {
    at: rustc_hash::FxHashMap<Ref, usize>,
    players: Vec<Ref>,
    video_frames: Vec<Ref>,
    emitters: Vec<Ref>,
    sinks: Vec<(Ref, SinkKind)>,
}

impl NodeLists {
    fn of(nodes: &[(Ref, String)]) -> Self {
        let mut l = NodeLists::default();
        for (i, (r, c)) in nodes.iter().enumerate() {
            l.at.insert(*r, i);
            match c.as_str() {
                "AudioPlayer" => l.players.push(*r),
                "VideoFrame" => l.video_frames.push(*r),
                "AudioEmitter" => l.emitters.push(*r),
                "AudioDeviceOutput" => l.sinks.push((*r, SinkKind::DeviceOutput)),
                "AudioAnalyzer" => l.sinks.push((*r, SinkKind::Analyzer)),
                "AudioStreamReader" => l.sinks.push((*r, SinkKind::StreamReader)),
                _ => {}
            }
        }
        l
    }

    fn has_output(&self) -> bool {
        self.sinks.iter().any(|(_, kind)| *kind == SinkKind::DeviceOutput)
    }
}

enum Load {
    Preview(roblox_editor_core::studio_vfs::PreviewWait, u64, bool),
    Fetch(u64, bool),
    Decode(std::sync::mpsc::Receiver<Result<Arc<Pcm>, String>>),
    NextFrame(Arc<Pcm>),
    #[cfg(target_arch = "wasm32")]
    Vfs(bool),
    /// The page decodes it (audio::take_decoded).
    #[cfg(target_arch = "wasm32")]
    Page(u32),
}

enum SoundLoad {
    Preview(roblox_editor_core::studio_vfs::PreviewWait, u64, bool),
    Fetch(u64, bool),
    Probe(std::sync::mpsc::Receiver<Result<f64, String>>),
    #[cfg(target_arch = "wasm32")]
    Vfs(bool),
}

#[derive(Default)]
struct PlayerState {
    asset: String,
    pcm: Option<Arc<Pcm>>,
    loading: Option<Load>,
    pos: f64,
    playing: bool,
    reset_next: bool,
    failed: bool,
    /// A client's copy of the server's: "AutoPlay … does not apply to
    /// AudioPlayers generated via replication", it plays as the server's does.
    from_server: bool,
}

#[derive(Default)]
struct AnalyzerState {
    ring: Vec<Vec<f32>>,
    rms: f32,
    peak: f32,
    spectrum: Vec<f32>,
    active: bool,
}

struct Action {
    id: i64,
    target: Ref,
    play: bool,
    at: f64,
}

// The player selects one audible client. Keep simulating all clients, but
// never mix the parked clients' AudioDeviceOutput or VideoFrame samples.
struct MutedOutput;

pub fn set_output_muted(lua: &Lua, muted: bool) {
    if muted {
        lua.set_app_data(MutedOutput);
    } else {
        lua.remove_app_data::<MutedOutput>();
    }
}

pub struct Media {
    /// (Fx hashing: looked up for every wire several times a frame.)
    wires: rustc_hash::FxHashMap<Ref, WireRec>,
    wire_order: Vec<Ref>,
    /// Reverse index mapping each Wire's `SourceInstance`/`TargetInstance` to
    /// the wires in `wire_order` referencing it, so `on_parent_changed` skips
    /// non-wire/non-endpoint subtrees in O(descendants) with zero allocations.
    endpoint_wires: rustc_hash::FxHashMap<Ref, Vec<Ref>>,
    /// Wirable instances (and VideoFrames) in the DataModel at the last scan,
    /// by class. Shared: the step reads it every frame without copying it.
    nodes: Arc<[(Ref, String)]>,
    /// What the frame's walks read off `nodes`, made with it (`NodeLists`).
    lists: Arc<NodeLists>,
    /// Wires in the index at the last scan (with `nodes`: unchanged while
    /// the index is).
    indexed_wires: Vec<Ref>,
    /// Moves whenever what `render` maps the connected wires into can
    /// change: a wire's validity or Connected, its four properties (checked
    /// by `validate`), the wire list, a wire leaving the document. The map
    /// is kept with the number it was made at.
    graph_rev: u64,
    wire_count: usize,
    inputs: Option<(u64, Arc<Inputs>)>,
    /// Sounds in the DataModel's index at the last scan. Kept apart from
    /// `nodes`: a place's thousands of Sounds were copied with it, with
    /// their class names, several times a frame on each side (2 ms a frame
    /// in a large game).
    sounds: Vec<Ref>,
    scanned_at: f64,
    /// Wires and wirable instances, kept from the document's change journal.
    index: Option<roblox_editor_core::doc::ClassIndex>,
    players: HashMap<Ref, PlayerState>,
    fx: HashMap<Ref, dsp::Fx>,
    /// Stateful tail effects (AudioReverb / AudioEcho) still ringing out after input stops (node -> channels).
    fx_tail: HashMap<Ref, usize>,
    wind: HashMap<Ref, dsp::Wind>,
    analyzers: HashMap<Ref, AnalyzerState>,
    /// AudioStreamWriter -> frames written and not yet consumed by the graph.
    writers: HashMap<Ref, Ring>,
    /// AudioStreamReader -> frames received from its Input and not yet Read.
    readers: HashMap<Ref, Ring>,
    /// (emitter, listener) → the L/R gains the last block ended on.
    pans: HashMap<(Ref, Ref), (f32, f32)>,
    listener: Option<listener::DefaultListener>,
    /// The acoustic simulation, while SoundService has it on.
    acoustics: Option<Box<acoustics::State>>,
    access: HashMap<Ref, Vec<i64>>,
    carry: f64,
    actions: Vec<Action>,
    next_action: i64,
    /// Last SoundId seen for each Sound, including failed and empty ids.
    sound_assets: HashMap<Ref, String>,
    /// Sounds whose SoundId is probing duration for Sound.Loaded / TimeLength.
    sound_loads: HashMap<Ref, (String, Option<SoundLoad>)>,
    /// Playing sounds whose scripts explicitly read `Sound.PlaybackLoudness`.
    loudness_loads: HashMap<String, Option<Load>>,
    /// Last `assets::prefetch_rev()` at which pending `Fetch` entries in `sound_loads` / `loudness_loads` were polled.
    sound_prefetch_rev: u64,
    pub misc: misc::MiscState,
    /// Deferred `Wire.Changed("Connected")` events fired on the next audio step (`audio_wires`).
    later_connected: Vec<Ref>,
    /// Deferred `WiringChanged(false)` on the remaining end when one end left the DataModel.
    later_apart: Vec<(Ref, String, Ref, Ref)>,
}

impl Default for Media {
    fn default() -> Self {
        Media {
            wires: Default::default(),
            wire_order: Vec::new(),
            endpoint_wires: Default::default(),
            nodes: Arc::from(Vec::new()),
            lists: Default::default(),
            indexed_wires: Vec::new(),
            graph_rev: 0,
            wire_count: 0,
            inputs: None,
            sounds: Vec::new(),
            scanned_at: f64::NEG_INFINITY,
            index: None,
            players: HashMap::new(),
            fx: HashMap::new(),
            fx_tail: HashMap::new(),
            wind: HashMap::new(),
            analyzers: HashMap::new(),
            writers: HashMap::new(),
            readers: HashMap::new(),
            pans: HashMap::new(),
            acoustics: None,
            listener: None,
            access: HashMap::new(),
            carry: 0.0,
            actions: Vec::new(),
            next_action: 0,
            sound_assets: HashMap::new(),
            sound_loads: HashMap::new(),
            loudness_loads: HashMap::new(),
            sound_prefetch_rev: 0,
            misc: Default::default(),
            later_connected: Vec::new(),
            later_apart: Vec::new(),
        }
    }
}

fn media(lua: &Lua) -> mlua::Result<mlua::AppDataRefMut<'_, Media>> {
    lua.app_data_mut::<Media>().ok_or_else(|| rt_err("media state missing"))
}

// ------------------------------------------------------------ decoded audio

struct PcmCache {
    entries: HashMap<String, (Arc<Pcm>, u64)>,
    tick: u64,
}

impl PcmCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, id: &str) -> Option<Arc<Pcm>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(id)?;
        entry.1 = tick;
        Some(entry.0.clone())
    }

    fn total_bytes(&self) -> usize {
        self.entries.values().map(|(p, _)| p.bytes()).sum()
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn remove(&mut self, id: &str) -> Option<Arc<Pcm>> {
        self.entries.remove(id).map(|(p, _)| p)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    fn insert_unbounded(&mut self, id: &str, p: Arc<Pcm>) {
        let tick = self.next_tick();
        self.entries.insert(id.to_string(), (p, tick));
    }

    /// Inserts `p` while enforcing `max_entry` and `max_total` via LRU eviction.
    /// Unused cached entries (`Arc::strong_count == 1`) are evicted oldest-first
    /// before touching actively playing/referenced sounds, keeping active and
    /// recently used cutscene audio intact instead of wiping the whole cache.
    fn insert_bounded(&mut self, id: &str, p: Arc<Pcm>, max_entry: usize, max_total: usize) {
        let entry_bytes = p.bytes();
        if entry_bytes > max_entry {
            return;
        }
        self.entries.remove(id);
        let mut cur_bytes = self.total_bytes();
        if cur_bytes.saturating_add(entry_bytes) > max_total {
            let mut candidates: Vec<(bool, u64, String, usize)> = self
                .entries
                .iter()
                .map(|(k, (v, last_used))| {
                    let in_use = Arc::strong_count(v) > 1;
                    (in_use, *last_used, k.clone(), v.bytes())
                })
                .collect();
            candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            for (_in_use, _ts, k, bytes) in candidates {
                if cur_bytes.saturating_add(entry_bytes) <= max_total {
                    break;
                }
                if self.entries.remove(&k).is_some() {
                    cur_bytes = cur_bytes.saturating_sub(bytes);
                }
            }
        }
        let tick = self.next_tick();
        self.entries.insert(id.to_string(), (p, tick));
    }
}

static PCM: Mutex<Option<PcmCache>> = Mutex::new(None);
/// Duration-only cache (8 bytes/entry) for legacy `Sound.TimeLength` / `Loaded`,
/// avoiding decoding every place `Sound` into hundreds of MiB of uncompressed f32 PCM.
static SOUND_LEN: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);

pub fn pcm_cache_stats() -> (usize, usize) {
    let Ok(g) = PCM.lock() else { return (0, 0) };
    let Some(cache) = g.as_ref() else { return (0, 0) };
    (cache.total_bytes(), cache.len())
}

pub fn clear_pcm_cache() {
    if let Ok(mut g) = PCM.lock() {
        if let Some(cache) = g.as_mut() {
            cache.clear();
        }
    }
}

fn sound_len_cached(id: &str) -> Option<f64> {
    if !audio_allowed(id) {
        return None;
    }
    if let Some(secs) = SOUND_LEN.lock().ok()?.as_ref().and_then(|m| m.get(id).copied()) {
        return Some(secs);
    }
    pcm_cached(id).map(|p| p.len_secs())
}

fn sound_len_store(id: &str, secs: f64) {
    if let Ok(mut g) = SOUND_LEN.lock() {
        g.get_or_insert_with(HashMap::new).insert(id.to_string(), secs);
    }
}

fn pcm_cached(id: &str) -> Option<Arc<Pcm>> {
    if !audio_allowed(id) {
        return None;
    }
    PCM.lock().ok()?.as_mut()?.get(id)
}

fn pcm_store(id: &str, p: Arc<Pcm>) {
    if let Ok(mut g) = PCM.lock() {
        let cache = g.get_or_insert_with(PcmCache::new);
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
            const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
            cache.insert_bounded(id, p, MAX_ENTRY_BYTES, MAX_TOTAL_BYTES);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            cache.insert_unbounded(id, p);
        }
    }
}

#[cfg(test)]
#[path = "media_asset_tests.rs"]
mod asset_tests;
#[cfg(test)]
#[path = "media_curve_tests.rs"]
mod curve_tests;
#[cfg(test)]
#[path = "media_graph_tests.rs"]
mod graph_tests;
#[cfg(test)]
#[path = "media_sound_tests.rs"]
mod preview_sound;

#[path = "media_decode.rs"]
mod decode;
use decode::{
    audio_allowed, begin_frame_decodes, decode, poll_load, poll_sound_len, probe_len, start_load,
    start_sound_len, take_sync_decode, Got, GotLen,
};

#[path = "media_hooks.rs"]
mod hooks;
use hooks::one;
pub use hooks::{call, install, newindex, prop_get, write_acts, EVENTS, METHODS};

#[path = "media_wiring.rs"]
mod wiring;
pub use wiring::on_parent_changed;
use wiring::{
    connected_now, connected_wires, ends_are, pin_list, refresh, set_wire_prop, sync_wire,
    validate, wire_ends, wire_refs, wired_source,
};

#[path = "media_playback.rs"]
mod playback;
use playback::{
    asset_changed_opts, cancel, ensure_player, finish_load, loop_region, mixer_now, player_play,
    region, render_pcm, render_player, set_playing, sound_loudness, waveform,
};
pub(crate) use playback::{player_from_server, transport_from_server};

#[path = "media_mix.rs"]
mod mix;
use mix::{
    audibility, audibility_call, world_cframe, curve, gain_at, get_access, get_curve, get_spectrum, interacting,
    node_frame, set_access, set_curve, stream_capacity, stream_chans, stream_read, stream_space,
    stream_write, take_writer_blocks,
};
pub use mix::{audio_new_step, decode_curve, encode_curve};

#[path = "media_acoustics.rs"]
mod acoustics;
pub use acoustics::{simulates, simulating, step_sounds, SoundAt};

#[path = "media_listener.rs"]
mod listener;
pub use listener::set_sound_listener;

#[path = "media_timeline.rs"]
mod timeline;
pub use timeline::{clear_sound_asset, sound_length, step, touch_sound};
use timeline::{update_sound_asset, MAX_STEP_FRAMES};
