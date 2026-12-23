//! Browser (`wasm32`) Web Audio API backend and 3D spatial sound scene.
//! The Luau 745 VM, runtime, reflection, replication, and API domains run natively on WASM.

/// Smoke-tests the embedded Luau 745 VM + Wasm C++ exception handling (`pcall`/`error`).
pub fn luau_smoke_test() -> Result<String, String> {
    let lua = mlua::Lua::new();
    let sum: i64 = lua
        .load("return 40 + 2")
        .eval()
        .map_err(|e| format!("eval failed: {e}"))?;
    let (ok, msg): (bool, String) = lua
        .load(r#"return pcall(function() error("boom") end)"#)
        .eval()
        .map_err(|e| format!("pcall failed: {e}"))?;
    let clk: f64 = lua
        .load("return os.clock()")
        .eval()
        .map_err(|e| format!("os.clock failed: {e}"))?;
    Ok(format!("sum={sum}, pcall_ok={ok}, err={msg:?}, clock={clk:.4}"))
}

pub mod audio {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
    use std::sync::Arc;
    use wasm_bindgen::{JsCast as _, JsValue};

    // Re-exported here so downstream crates can reach `wasm_gamepad` via the
    // already-public `roblox_editor_engine::audio` path without modifying `lib.rs`.
    pub use super::wasm_gamepad;

    static MUTED: AtomicBool = AtomicBool::new(false);
    static MASTER: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

    pub use crate::audio_settings::GRAPH_LATENCY;
    use crate::audio_settings::{graph_fill, graph_peak, Effect, Settings};

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Region {
        pub play: Option<(f64, f64)>,
        pub looped: Option<(f64, f64)>,
    }

    #[derive(Clone, Debug)]
    pub struct Pcm {
        pub rate: u32,
        pub chans: Vec<Vec<f32>>,
    }

    impl Pcm {
        pub fn len_secs(&self) -> f64 {
            let frames = self.chans.first().map_or(0, Vec::len);
            if self.rate == 0 { 0.0 } else { frames as f64 / self.rate as f64 }
        }

        pub fn bytes(&self) -> usize {
            self.chans
                .iter()
                .map(|c| c.capacity().saturating_mul(std::mem::size_of::<f32>()))
                .sum()
        }
    }

    fn bridge() -> Option<JsValue> {
        let win = web_sys::window()?;
        let obj = js_sys::Reflect::get(&win, &JsValue::from_str("__rswAudio")).ok()?;
        (!obj.is_undefined() && !obj.is_null()).then_some(obj)
    }

    fn call(method: &str, args: &[JsValue]) -> Option<JsValue> {
        let obj = bridge()?;
        let fn_val = js_sys::Reflect::get(&obj, &JsValue::from_str(method)).ok()?;
        let func = fn_val.dyn_into::<js_sys::Function>().ok()?;
        let arr = js_sys::Array::new();
        for a in args {
            arr.push(a);
        }
        func.apply(&obj, &arr).ok()
    }

    /// Fast content hash for Web Audio `AudioBuffer` caching (length + FNV-1a over sampled bytes).
    fn hash_bytes(bytes: &[u8]) -> String {
        let mut h: u64 = 0xcbf29ce484222325 ^ (bytes.len() as u64);
        let step = (bytes.len() / 512).max(1);
        let mut i = 0usize;
        while i < bytes.len() {
            h ^= bytes[i] as u64;
            h = h.wrapping_mul(0x100000001b3);
            i += step;
        }
        for &b in bytes.iter().rev().take(32) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        format!("{:x}_{:x}", bytes.len(), h)
    }

    /// Fast synchronous duration extraction for uncompressed PCM WAV (`RIFF....WAVE`).
    // Web Audio plays the encoded file. Expose the same samples to Luau
    // when Sound.PlaybackLoudness or a waveform reader requests PCM.
    fn wav_chunks(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
        if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
            return None;
        }
        let mut chunks = &bytes[12..];
        let mut format = None;
        let mut data = None;
        loop {
            let tag = chunks.get(..4)?;
            let size = u32::from_le_bytes(chunks.get(4..8)?.try_into().ok()?) as usize;
            let body = &chunks[8..];
            let chunk = body.get(..size)?;
            if tag == b"fmt " && chunk.len() >= 16 {
                format = Some(chunk);
            } else if tag == b"data" && !chunk.is_empty() {
                data = Some(chunk);
            }
            if let (Some(format), Some(data)) = (format, data) {
                return Some((format, data));
            }
            chunks = body.get(size.checked_add(size & 1)?..)?;
        }
    }

    pub fn volume_gain(volume: f32) -> f32 {
        volume.max(0.0)
    }

    pub fn muted() -> bool {
        MUTED.load(Relaxed)
    }

    pub fn set_muted_global(on: bool) {
        MUTED.store(on, Relaxed);
        let _ = call("setMuted", &[JsValue::from_bool(on)]);
    }

    pub fn set_master_global(v: f32) {
        let clamped = v.clamp(0.0, 10.0);
        MASTER.store(clamped.to_bits(), Relaxed);
        let _ = call("setMaster", &[JsValue::from_f64(clamped as f64)]);
    }

    pub fn master_volume() -> f32 {
        f32::from_bits(MASTER.load(Relaxed))
    }

    pub fn set_studio_main(v: f32) {
        let _ = call("setStudioMain", &[JsValue::from_f64(v.clamp(0.0, 10.0) as f64)]);
    }

    pub fn decode_pcm(bytes: &Arc<Vec<u8>>) -> Result<Pcm, String> {
        let (format, data) = wav_chunks(bytes).ok_or("expected a WAV file")?;
        let rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
        let channels = u16::from_le_bytes([format[2], format[3]]) as usize;
        let width = channels * 2;
        if format[..2] != [1, 0] || format[14..16] != [16, 0] || rate == 0
            || width == 0 || data.len() % width != 0
            || u16::from_le_bytes([format[12], format[13]]) as usize != width
        {
            return Err("expected 16-bit PCM WAV".into());
        }
        let mut chans = vec![Vec::with_capacity(data.len() / width); channels];
        for frame in data.chunks_exact(width) {
            for (chan, sample) in chans.iter_mut().zip(frame.chunks_exact(2)) {
                chan.push(i16::from_le_bytes([sample[0], sample[1]]) as f32 / 32768.0);
            }
        }
        Ok(Pcm { rate, chans })
    }

    pub fn probe_duration_secs(bytes: &Arc<Vec<u8>>) -> Result<f64, String> {
        crate::audio_length::seconds(bytes).ok_or_else(|| "unknown audio format".into())
    }

    std::thread_local! {
        /// Files the page has decoded and nobody has taken yet.
        static DECODED: std::cell::RefCell<std::collections::HashMap<u32, Result<Pcm, String>>> = Default::default();
        /// (last graph_demand, recent peak frame time).
        static GRAPH: std::cell::Cell<(Option<f64>, f64)> = const { std::cell::Cell::new((None, 0.0)) };
    }

    /// Has the browser decode a compressed file; [`take_decoded`] has the samples.
    pub fn request_decode(bytes: &[u8]) -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Relaxed);
        let file = js_sys::Uint8Array::from(bytes);
        if call("decode", &[JsValue::from_f64(id as f64), file.into()]).is_none() {
            DECODED.with_borrow_mut(|d| d.insert(id, Err("no audio decoder".into())));
        }
        id
    }

    pub fn take_decoded(id: u32) -> Option<Result<Pcm, String>> {
        if let Some(files) = call("takeDecoded", &[]).and_then(|v| v.dyn_into::<js_sys::Array>().ok()) {
            for file in files.iter().filter_map(|v| v.dyn_into::<js_sys::Array>().ok()) {
                let id = file.get(0).as_f64().unwrap_or(0.0) as u32;
                let rate = file.get(1).as_f64().unwrap_or(0.0) as u32;
                let chans: Vec<Vec<f32>> = js_sys::Array::from(&file.get(2))
                    .iter()
                    .filter_map(|c| c.dyn_into::<js_sys::Float32Array>().ok())
                    .map(|c| c.to_vec())
                    .collect();
                let pcm = if rate == 0 || chans.is_empty() { Err("unknown audio format".into()) } else { Ok(Pcm { rate, chans }) };
                DECODED.with_borrow_mut(|d| d.insert(id, pcm));
            }
        }
        DECODED.with_borrow_mut(|d| d.remove(&id))
    }

    fn clock() -> f64 {
        js_sys::Date::now() / 1000.0
    }

    /// As the native mixer's: how many frames to render and drop, and to
    /// render and queue. None while the browser holds sound back (no click
    /// yet): the graph runs by game time then.
    pub fn graph_demand() -> Option<(usize, usize)> {
        let queued = call("graphQueued", &[])?.as_f64()?;
        let now = clock();
        let (last, peak) = GRAPH.get();
        let frame = last.map_or(0.0, |l| (now - l).max(0.0));
        let peak = graph_peak(peak, frame);
        GRAPH.set((Some(now), peak));
        Some(graph_fill(queued.max(0.0) as usize, (-queued).max(0.0) as usize, last.is_some(), frame, peak))
    }

    pub fn graph_output(stereo: &[f32]) {
        if !stereo.is_empty() {
            let _ = call("graph", &[js_sys::Float32Array::from(stereo).into()]);
        }
    }

    /// A number as JSON; the page compares these texts, so noise is rounded off.
    fn number(v: f32) -> String {
        if v.is_finite() { format!("{}", (v * 1e4).round() / 1e4) } else { "0".into() }
    }

    fn effects(list: &[Effect]) -> String {
        let one = |e: &Effect| {
            let p: Vec<String> = e.p.iter().map(|v| number(*v)).collect();
            format!("[\"{}\",\"{}\",[{}],{:.3},\"{}\"]", e.id, e.kind, p.join(","), crate::audio_settings::ring_seconds(e), e.side)
        };
        format!("[{}]", list.iter().map(one).collect::<Vec<_>>().join(","))
    }

    #[derive(Default)]
    pub struct Audio {
        room: [f32; 3],
    }

    impl Audio {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn play(
            &mut self,
            key: u64,
            bytes: Arc<Vec<u8>>,
            volume: f32,
            speed: f32,
            looped: bool,
            start: f64,
            region: Region,
        ) -> Result<(), String> {
            let hash = hash_bytes(&bytes);
            let u8_arr = js_sys::Uint8Array::from(bytes.as_slice());
            let (ps, pe) = region.play.unwrap_or((-1.0, -1.0));
            let (ls, le) = region.looped.unwrap_or((-1.0, -1.0));
            let _ = call(
                "play",
                &[
                    JsValue::from_str(&key.to_string()),
                    u8_arr.into(),
                    JsValue::from_str(&hash),
                    JsValue::from_f64(volume_gain(volume) as f64),
                    JsValue::from_f64(speed.max(0.01) as f64),
                    JsValue::from_bool(looped),
                    JsValue::from_f64(start.max(0.0)),
                    JsValue::from_f64(ps),
                    JsValue::from_f64(pe),
                    JsValue::from_f64(ls),
                    JsValue::from_f64(le),
                ],
            );
            Ok(())
        }

        /// Sends the page how a sound is heard, as audio.js's `configure` reads it.
        pub fn configure(&mut self, key: u64, groups: Vec<(u64, Settings)>, settings: Settings) {
            let send = settings.send * groups.iter().map(|(_, g)| g.gain).product::<f32>();
            let groups: Vec<String> = groups
                .iter()
                .map(|(id, g)| format!("{{\"id\":\"{id}\",\"g\":{},\"e\":{}}}", number(g.gain.max(0.0)), effects(&g.effects)))
                .collect();
            let bands = if settings.bands == [1.0; 3] { "null".into() } else { format!("[{}]", settings.bands.map(number).join(",")) };
            let how = format!(
                "{{\"o\":\"{}\",\"g\":{},\"p\":{},\"b\":{bands},\"s\":{},\"e\":{},\"groups\":[{}]}}",
                settings.own,
                number(settings.gain.max(0.0)),
                settings.pan.map_or("null".into(), number),
                number(send),
                effects(&settings.effects),
                groups.join(","),
            );
            let _ = call("configure", &[JsValue::from_str(&key.to_string()), JsValue::from_str(&how)]);
        }

        /// The simulated surroundings; the page hears of changes only.
        pub fn set_room(&mut self, room: Option<crate::acoustics::Room>) {
            let now = room.map_or([0.0; 3], |r| [r.decay, r.level, r.delay].map(|v| (v * 1e3).round() / 1e3));
            if now != self.room {
                self.room = now;
                let _ = call("setRoom", &now.map(|v| JsValue::from_f64(v as f64)));
            }
        }

        /// The browser schedules a sound after the frame's calls, so none
        /// starts before it is configured.
        pub fn wait_for_world(&mut self, _key: u64) {}

        pub fn seek(&mut self, key: u64, t: f64) -> bool {
            call("seek", &[JsValue::from_str(&key.to_string()), JsValue::from_f64(t.max(0.0))])
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        }

        pub fn stop(&mut self, key: u64) {
            let _ = call("stop", &[JsValue::from_str(&key.to_string())]);
        }

        pub fn cut(&mut self, key: u64) {
            let _ = call("cut", &[JsValue::from_str(&key.to_string())]);
        }

        pub fn stop_all(&mut self) {
            let _ = call("stopAll", &[]);
        }

        pub fn set_master(&mut self, v: f32) {
            set_master_global(v);
        }

        pub fn set_muted(&mut self, on: bool) {
            set_muted_global(on);
        }
        pub fn set_local_muted(&mut self, _on: bool) {}
        pub fn is_local_muted(&self) -> bool {
            false
        }

        pub fn pause(&mut self, key: u64) {
            let _ = call("pause", &[JsValue::from_str(&key.to_string())]);
        }

        pub fn resume(&mut self, key: u64) {
            let _ = call("resume", &[JsValue::from_str(&key.to_string())]);
        }

        pub fn set_volume(&mut self, key: u64, v: f32) {
            let _ = call(
                "setVolume",
                &[JsValue::from_str(&key.to_string()), JsValue::from_f64(volume_gain(v) as f64)],
            );
        }

        pub fn set_speed(&mut self, key: u64, sp: f32) {
            let _ = call(
                "setSpeed",
                &[JsValue::from_str(&key.to_string()), JsValue::from_f64(sp.max(0.01) as f64)],
            );
        }

        pub fn set_looped(&mut self, key: u64, l: bool) {
            let _ = call("setLooped", &[JsValue::from_str(&key.to_string()), JsValue::from_bool(l)]);
        }

        pub fn is_playing(&self, key: u64) -> bool {
            call("isPlaying", &[JsValue::from_str(&key.to_string())])
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        }

        pub fn position(&self, key: u64) -> f64 {
            call("position", &[JsValue::from_str(&key.to_string())])
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        }

        pub fn length(bytes: &[u8]) -> Option<f64> {
            let hash = hash_bytes(bytes);
            if let Some(d) = call("durationForHash", &[JsValue::from_str(&hash)]).and_then(|v| v.as_f64()) {
                if d > 0.0 {
                    return Some(d);
                }
            }
            crate::audio_length::seconds(bytes)
        }

        /// The native mixer's cached `length`; the browser keeps durations
        /// by hash already, so this is `length`.
        pub fn length_cached(&mut self, bytes: &std::sync::Arc<Vec<u8>>) -> Option<f64> {
            Self::length(bytes)
        }

        pub fn poll_finished(&mut self) -> Vec<u64> {
            let Some(val) = call("pollFinished", &[]) else { return Vec::new() };
            let Ok(arr) = val.dyn_into::<js_sys::Array>() else { return Vec::new() };
            let mut out = Vec::with_capacity(arr.length() as usize);
            for i in 0..arr.length() {
                if let Some(s) = arr.get(i).as_string() {
                    if let Ok(k) = s.parse::<u64>() {
                        out.push(k);
                    }
                }
            }
            out
        }

        pub fn looped_since_poll(&mut self) -> Vec<(u64, u64)> {
            let Some(val) = call("pollLooped", &[]) else { return Vec::new() };
            let Ok(arr) = val.dyn_into::<js_sys::Array>() else { return Vec::new() };
            let mut out = Vec::with_capacity(arr.length() as usize);
            for i in 0..arr.length() {
                if let Ok(pair) = arr.get(i).dyn_into::<js_sys::Array>() {
                    if let (Some(ks), Some(cnt)) = (pair.get(0).as_string(), pair.get(1).as_f64()) {
                        if let Ok(k) = ks.parse::<u64>() {
                            out.push((k, cnt.max(1.0) as u64));
                        }
                    }
                }
            }
            out
        }

        pub fn playing_count(&self) -> usize {
            call("playingCount", &[])
                .and_then(|v| v.as_f64())
                .map(|n| n.max(0.0) as usize)
                .unwrap_or(0)
        }

        pub fn playback_loudness(&self, _key: u64) -> f32 {
            0.0
        }
    }
}

/// Browser Gamepad API (`navigator.getGamepads()`) reader using `web_sys::window()`
/// and `js_sys::Reflect` so no extra `web-sys` feature flags are required.
pub mod wasm_gamepad {
    use wasm_bindgen::{JsCast as _, JsValue};

    /// Raw snapshot of one browser `GamepadButton`.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct ButtonSnapshot {
        pub pressed: bool,
        pub value: f32,
    }

    /// Raw snapshot of one connected browser `Gamepad`.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct GamepadSnapshot {
        pub index: u32,
        pub connected: bool,
        pub standard_mapping: bool,
        pub buttons: Vec<ButtonSnapshot>,
        pub axes: Vec<f32>,
    }

    const MAX_GAMEPADS: u32 = 16;
    const MAX_BUTTONS: u32 = 32;
    const MAX_AXES: u32 = 16;

    fn js_len(obj: &JsValue) -> u32 {
        if obj.is_null() || obj.is_undefined() {
            return 0;
        }
        js_sys::Reflect::get(obj, &JsValue::from_str("length"))
            .ok()
            .and_then(|v| v.as_f64())
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| n as u32)
            .unwrap_or(0)
    }

    fn read_buttons(gp: &JsValue) -> Vec<ButtonSnapshot> {
        let Ok(list) = js_sys::Reflect::get(gp, &JsValue::from_str("buttons")) else {
            return Vec::new();
        };
        let len = js_len(&list).min(MAX_BUTTONS);
        let mut buttons = Vec::with_capacity(len as usize);
        let key_pressed = JsValue::from_str("pressed");
        let key_value = JsValue::from_str("value");
        for i in 0..len {
            let Ok(btn) = js_sys::Reflect::get(&list, &JsValue::from(i)) else {
                buttons.push(ButtonSnapshot::default());
                continue;
            };
            if btn.is_null() || btn.is_undefined() {
                buttons.push(ButtonSnapshot::default());
                continue;
            }
            let pressed = js_sys::Reflect::get(&btn, &key_pressed)
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let value = js_sys::Reflect::get(&btn, &key_value)
                .ok()
                .and_then(|v| v.as_f64())
                .map(|v| v as f32)
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 1.0))
                .unwrap_or(if pressed { 1.0 } else { 0.0 });
            buttons.push(ButtonSnapshot { pressed, value });
        }
        buttons
    }

    fn read_axes(gp: &JsValue) -> Vec<f32> {
        let Ok(list) = js_sys::Reflect::get(gp, &JsValue::from_str("axes")) else {
            return Vec::new();
        };
        let len = js_len(&list).min(MAX_AXES);
        let mut axes = Vec::with_capacity(len as usize);
        for i in 0..len {
            let raw = js_sys::Reflect::get(&list, &JsValue::from(i))
                .ok()
                .and_then(|v| v.as_f64())
                .map(|v| v as f32)
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(-1.0, 1.0))
                .unwrap_or(0.0);
            axes.push(raw);
        }
        axes
    }

    /// Asks the page to turn the motors of the browser's controller `pad`, or
    /// the device's own, to `levels`: large, small, left and right trigger.
    pub fn vibrate(pad: Option<u32>, levels: [f32; 4]) {
        let Some(win) = web_sys::window() else { return };
        let hook = js_sys::Reflect::get(&win, &JsValue::from_str("__rswHaptics")).ok();
        let Some(hook) = hook.and_then(|f| f.dyn_into::<js_sys::Function>().ok()) else { return };
        let pad = pad.map_or(JsValue::NULL, JsValue::from);
        let _ = hook.call2(&JsValue::NULL, &pad, &js_sys::Float32Array::from(&levels[..]));
    }

    /// Polls `navigator.getGamepads()` and returns snapshots for all connected
    /// gamepads. Safely returns an empty list if unavailable or blocked by
    /// permissions policy.
    pub fn poll_gamepads() -> Vec<GamepadSnapshot> {
        let Some(win) = web_sys::window() else {
            return Vec::new();
        };
        let Ok(nav) = js_sys::Reflect::get(&win, &JsValue::from_str("navigator")) else {
            return Vec::new();
        };
        if nav.is_null() || nav.is_undefined() {
            return Vec::new();
        }
        let Ok(get_val) = js_sys::Reflect::get(&nav, &JsValue::from_str("getGamepads")) else {
            return Vec::new();
        };
        let Ok(get_fn) = get_val.dyn_into::<js_sys::Function>() else {
            return Vec::new();
        };
        let Ok(raw_list) = get_fn.call0(&nav) else {
            return Vec::new();
        };
        let len = js_len(&raw_list).min(MAX_GAMEPADS);
        let mut out = Vec::new();
        let key_connected = JsValue::from_str("connected");
        let key_index = JsValue::from_str("index");
        let key_mapping = JsValue::from_str("mapping");
        for i in 0..len {
            let Ok(gp) = js_sys::Reflect::get(&raw_list, &JsValue::from(i)) else {
                continue;
            };
            if gp.is_null() || gp.is_undefined() {
                continue;
            }
            let connected = js_sys::Reflect::get(&gp, &key_connected)
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !connected {
                continue;
            }
            let index = js_sys::Reflect::get(&gp, &key_index)
                .ok()
                .and_then(|v| v.as_f64())
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|n| n as u32)
                .unwrap_or(i);
            let standard_mapping = js_sys::Reflect::get(&gp, &key_mapping)
                .ok()
                .and_then(|v| v.as_string())
                .is_some_and(|m| m == "standard");
            let buttons = read_buttons(&gp);
            let axes = read_axes(&gp);
            if buttons.is_empty() && axes.is_empty() {
                continue;
            }
            out.push(GamepadSnapshot {
                index,
                connected,
                standard_mapping,
                buttons,
                axes,
            });
        }
        out
    }
}
