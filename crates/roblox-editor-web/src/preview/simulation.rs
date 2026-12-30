//! CPU-only instance of the player in the preview's simulation worker.
use roblox_editor_core::doc::DocKind;
use roblox_editor_core::mech::{MAX_FRAME_DT, SIM_HZ};
use roblox_editor_player::{game::Game, preview};
use wasm_bindgen::prelude::*;
use roblox_editor_player::preview::PoseBytes;
use js_sys::Uint8Array;

// Uint8Array.set copies a borrowed WASM slice directly into the transferable
// buffer. Its view cannot outlive this synchronous call.
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = Uint8Array)]
    type Destination;

    #[wasm_bindgen(method, structural, js_name = set)]
    fn write_at(this: &Destination, bytes: &[u8], at: u32);
}

fn deliver(payload: PoseBytes) -> Uint8Array {
    if let Some(bytes) = payload.single() {
        return Uint8Array::new_from_slice(bytes);
    }
    let out = Uint8Array::new_with_length(payload.size() as u32);
    let target: &Destination = out.unchecked_ref();
    payload.copy(|bytes, at| target.write_at(bytes, at as u32));
    out
}

#[wasm_bindgen]
pub struct SimulationWorker {
    simulation: preview::Simulation,
    due: f64,
    made: f64,
    left_out: f64,
    rendered_at: f64,
}

#[wasm_bindgen]
impl SimulationWorker {
    /// Called in the display worker, where the bridge saw this reply. The
    /// round trip may overlap drawing. These counters are elapsed milliseconds,
    /// separate from the display thread's residual wait on the timeline.
    pub fn profile_reply(client: f64, server: f64, other: f64, controls: f64, render: f64, packet: f64, delivery: f64) {
        use roblox_editor_core::profiler::{Cat, Unit, counter_unit};
        for (name, cat, ms) in [
            ("Pose queue during prior client step", Cat::Wait, client),
            ("Pose queue during last server tick", Cat::Wait, server),
            ("Other pose request time", Cat::Wait, other),
            ("Worker reads controls", Cat::Input, controls),
            ("Worker input and RenderStep", Cat::Frame, render),
            ("Capture and pack pose", Cat::Frame, packet),
            ("Pose reply to renderer", Cat::Wait, delivery),
        ] {
            if ms.is_finite() && ms >= 0.0 {
                counter_unit(name, cat, Unit::Ms, ms);
            }
        }
    }

    pub fn load(name: String, file: Uint8Array, replies: bool, touch: bool) -> Result<Self, JsValue> {
        roblox_editor_core::roblox_editor_settings::set_touch_device(touch);
        roblox_editor_core::studio_vfs::trace_preview_misses();
        if replies {
            roblox_editor_core::assets::preview_delivery::enable();
        }
        // The display worker has read the same file and keeps its pictures (`lend`).
        roblox_editor_core::studio_vfs::leave_packed();
        let mut game = Game::new(None);
        let doc = super::page_file::open(DocKind::Place, name, file)
            .map_err(|error| JsValue::from_str(error.message()))?;
        doc.install(&mut game);
        Ok(Self {
            simulation: preview::Simulation::new(game),
            due: 0.0,
            made: 0.0,
            left_out: 0.0,
            rendered_at: 0.0,
        })
    }

    /// Prepares what every Play needs of the engine, while nothing plays yet.
    pub fn warm() {
        roblox_editor_engine::runtime::Runtime::warm();
    }

    /// The first parallel phase can come from code created long after load.
    pub fn on_parallel(notify: js_sys::Function) {
        roblox_editor_engine::runtime::on_parallel(move || {
            notify.call0(&JsValue::UNDEFINED).unwrap_throw();
        });
    }

    /// Prepares the place's collision shapes, then its scripts, without
    /// making Play wait for preparation to finish.
    pub fn prepare(&mut self) -> bool {
        self.simulation.prepare()
    }

    pub fn quality(&mut self, level: u8) {
        self.simulation.game().set_preview_quality(level);
    }

    /// True if `prepare` has work again.
    pub fn assets(&mut self, count: usize, bytes: &[u8]) -> bool {
        // The other instance can have requested an asset independently. That the
        // host does not have it holds here too: nobody asks for it again.
        if let Some(id) = preview::unavailable_asset(bytes) {
            let _ = roblox_editor_core::studio_vfs::read_rbx_asset(id);
        }
        let _ = preview::add_assets(self.simulation.game(), count, bytes);
        self.simulation.assets_arrived()
    }

    /// Let the renderer deduplicate requests and validate negative host replies
    /// for animation and script assets only the simulation has looked up.
    pub fn request(id: String) {
        if let Ok(id) = id.parse() {
            let _ = roblox_editor_core::studio_vfs::read_rbx_asset(id);
        }
    }

    /// A picture of the place that something here has read (`leave_packed`).
    pub fn wanted(&self) -> Option<String> {
        roblox_editor_core::studio_vfs::next_beside().map(|id| id.to_string())
    }

    /// The display's answer to `wanted`, as the place stores it, if it has it.
    pub fn lent(&self, id: String, packed: Option<Uint8Array>) {
        if let Ok(id) = id.parse() {
            roblox_editor_core::studio_vfs::deliver_packed(id, packed.map(|bytes| bytes.to_vec()));
        }
    }

    /// Called in the display worker for a `wanted` picture.
    pub fn lend(id: String) -> Option<Uint8Array> {
        let packed = roblox_editor_core::studio_vfs::packed_rbx_asset(id.parse().ok()?)?;
        Some(Uint8Array::from(packed.as_slice()))
    }

    /// The game in this memory stands still, or goes on: the scripts' clock
    /// leaves the time between out, and the `already` seconds before.
    pub fn stand_still(on: bool, already: f64) {
        let already = roblox_editor_core::time::Duration::try_from_secs_f64(already).unwrap_or_default();
        roblox_editor_core::time::stand_still(on, already);
    }

    pub fn missing(&self) -> Option<String> {
        roblox_editor_core::studio_vfs::next_preview_miss().map(|id| id.to_string())
    }

    /// Starts a test in a view of `width` by `height` points.
    pub fn play(&mut self, width: f32, height: f32, surface: bool, planar: bool) -> Result<Uint8Array, JsValue> {
        self.stop();
        self.simulation.game().set_worker_reflections(surface, planar);
        let initial = self.simulation.start([width, height])?;
        self.resume();
        Ok(deliver(initial))
    }

    /// As `play`, of the game that runs already, for another renderer.
    pub fn join(&mut self, surface: bool, planar: bool) -> Result<Uint8Array, JsValue> {
        // A replacement canvas may use a different adapter. RenderStep
        // publishes the current capability before client callbacks.
        self.simulation.game().set_worker_reflections(surface, planar);
        Ok(deliver(self.simulation.join()?))
    }

    /// As `frame`, while the game stands still.
    pub fn picture(&mut self) -> Result<Uint8Array, JsValue> {
        Ok(deliver(self.simulation.picture()?))
    }

    pub fn stop(&mut self) {
        self.simulation.game().stop_play(&mut ());
    }

    pub fn controls(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        Ok(self.simulation.accept(bytes)?)
    }

    /// Asks the running game (play_control.rs). Its answer steers the renderer's input.
    pub fn control(&mut self, call: &str, value: &str) -> Result<String, JsValue> {
        Ok(self.simulation.game().play_control(call, value)?)
    }

    pub fn resume(&mut self) {
        self.due = super::super::perf_now_ms() + 1000.0 / SIM_HZ;
    }

    pub fn delay(&self) -> f64 {
        self.due - super::super::perf_now_ms()
    }

    /// Server steps made since the place was loaded.
    pub fn steps_made(&self) -> f64 {
        self.made
    }

    /// Server steps `tick` left out since then, because it came too late for them:
    /// so much time the server's world is behind the player's own character.
    pub fn steps_left_out(&self) -> f64 {
        self.left_out
    }

    pub fn tick(&mut self) {
        if self.delay() > 0.0 {
            return;
        }
        let late = -self.delay();
        if late > 1000.0 * f64::from(MAX_FRAME_DT) {
            self.due = super::super::perf_now_ms();
            self.left_out += late * SIM_HZ / 1000.0;
        }
        self.made += 1.0;
        self.due += 1000.0 / SIM_HZ;
        self.simulation.server();
    }

    pub fn simulate(&mut self, dt: f32) {
        self.simulation.simulate(dt);
    }

    pub fn frame(&mut self, dt: f32) -> Result<Uint8Array, JsValue> {
        Ok(deliver(self.simulation.frame(dt, || {})?))
    }

    /// Records what this worker does for the profiler of the display worker.
    pub fn profile(on: bool) {
        use roblox_editor_core::profiler;
        profiler::thread_name("Script worker");
        match on {
            true => profiler::enable(),
            false => profiler::disable(),
        }
    }

    /// What was recorded since the last call.
    pub fn spans() -> Uint8Array {
        Uint8Array::new_from_slice(&roblox_editor_core::profiler::take_spans())
    }

    /// Called in the display worker with the `spans` the other one took `age`
    /// milliseconds ago.
    pub fn profile_spans(spans: &[u8], age: f64) -> Result<(), JsValue> {
        roblox_editor_core::profiler::book_spans(spans, (age.max(0.0) * 1e6) as u64).map_err(|error| JsValue::from_str(&error.to_string()))
    }

    /// Exactly the same work as frame(), with a timestamp before publication.
    pub fn profile_frame(&mut self, dt: f32) -> Result<Uint8Array, JsValue> {
        let at = &mut self.rendered_at;
        Ok(deliver(self.simulation.frame(dt, || *at = super::super::perf_now_ms())?))
    }

    /// The last profile_frame's render boundary on this worker's performance clock.
    pub fn rendered_at(&self) -> f64 {
        self.rendered_at
    }
}
