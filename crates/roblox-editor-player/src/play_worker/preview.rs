//! Presentation requests one client frame at a time. A separate deadline
//! advances the local server even when no frames are requested.
use super::*;
use held::Held;
use rbx_dom_weak::types::Variant;
use glam::{Mat3, Quat};
use roblox_editor_core::{math::Xform, mech::{PREVIEW_SHAPES_MS, SIM_HZ}, time::Instant};
use roblox_editor_physics::physics::prepare::Shapes;
#[cfg(target_arch = "wasm32")]
use roblox_editor_engine::gui::link::{ScriptLink, ScriptNotes, ViewLink, ViewNotes};

const STEP: f64 = 1.0 / SIM_HZ;

#[path = "held.rs"]
mod held;
#[cfg(any(target_arch = "wasm32", test))]
#[path = "pose_bytes.rs"]
mod pose_bytes;
#[cfg(target_arch = "wasm32")]
pub use pose_bytes::PoseBytes;

pub struct Simulation {
    game: Game,
    keyboard: PlayKeyboard,
    held: Held,
    source: SnapshotSources,
    /// The last input taken, and the last one the scripts have run with.
    taken: u32,
    applied: u32,
    shapes: Shapes,
    #[cfg(target_arch = "wasm32")]
    scripts: roblox_editor_engine::bytecode_cache::PreviewScripts,
    #[cfg(target_arch = "wasm32")]
    link: ScriptLink,
}

impl Simulation {
    pub fn new(mut game: Game) -> Self {
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        Self {
            shapes: Shapes::of(&game.doc),
            #[cfg(target_arch = "wasm32")]
            scripts: roblox_editor_engine::bytecode_cache::PreviewScripts::of(&game.doc),
            game,
            keyboard: PlayKeyboard::unfocused(),
            held: Held::default(),
            source: SnapshotSources::default(),
            taken: 0,
            applied: 0,
            #[cfg(target_arch = "wasm32")]
            link: ScriptLink::default(),
        }
    }

    /// Prepare collision shapes and use any time left for script bytecode.
    /// Play itself still makes everything it missed.
    pub fn prepare(&mut self) -> bool {
        if self.game.is_playing() {
            return false;
        }
        let slice = std::time::Duration::from_secs_f64(PREVIEW_SHAPES_MS / 1000.0);
        #[cfg(target_arch = "wasm32")]
        let until = Instant::now() + slice;
        let more = self.shapes.work(&self.game.doc, slice);
        #[cfg(target_arch = "wasm32")]
        if !more {
            return self.scripts.work(&self.game.doc, until);
        }
        more
    }

    /// Whether meshes have come that `prepare` had to pass over.
    pub fn assets_arrived(&mut self) -> bool {
        self.shapes.arrived()
    }

    fn controls(&mut self, mut input: Input, number: u32) {
        self.taken = number;
        self.held.note(&input);
        // The simulation clock must never jump to the display frame number.
        input.frame_no = self.game.frame_no;
        input.keyboard.merge_edges(&self.keyboard);
        self.keyboard = input.apply(&mut self.game);
    }

    /// Another viewport shows the running game from here on: it gets the first
    /// publication of a test, with the game as it is. The last one took the
    /// player's fingers and keys with it, so the game sees them lifted.
    fn rejoin(&mut self) -> Frame {
        self.source = SnapshotSources::default();
        self.keyboard = PlayKeyboard::unfocused();
        // It numbers its inputs from the start.
        (self.taken, self.applied) = (0, 0);
        std::mem::take(&mut self.held).let_go(&mut self.game);
        self.capture()
    }

    fn render(&mut self, dt: f32) {
        if self.game.play.as_ref().is_some_and(|s| s.fixed.is_none()) {
            self.game.preview_input(dt, &self.keyboard);
            self.keyboard.clear_edges();
            self.applied = self.taken;
            self.game.preview_render(dt);
        }
    }

    fn step(&mut self, side: Side, dt: f32) {
        let game = &mut self.game;
        let Some(s) = game.play.as_mut() else { return };
        // Rollback sessions have their own paired fixed simulation scheduler.
        if s.fixed.is_some() && side == Side::Server {
            return;
        }
        s.preview.side = s.fixed.is_none().then_some(side);
        game.frame_no += 1;
        game.poll_assets();
        game.step_play(dt, &mut (), &self.keyboard, true);
        if side == Side::Client {
            self.applied = self.taken;
            self.keyboard.clear_edges();
        }
        game.update_close_state();
    }

    fn capture(&mut self) -> Frame {
        let remote = self
            .game
            .play
            .as_mut()
            .map(|s| {
                s.map
                    .preview_motion
                    .drain()
                    .filter_map(|(part, received)| {
                        let source = *s.map.c2s.get(&part)?;
                        (!s.physics.preview_owned(source)
                            && pose(&self.game.doc, part) == Some(received))
                        .then_some(part)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Frame {
            publication: Publication::capture(&mut self.game, &mut self.source, None, true, None),
            remote,
            applied: self.applied,
        }
    }
}

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
struct Frame {
    publication: Publication,
    remote: Vec<Ref>,
    /// The last input whose effects this publication includes.
    applied: u32,
}

fn pose(doc: &Document, r: Ref) -> Option<Xform> {
    match doc
        .dom
        .get_by_ref(r)?
        .properties
        .get(&rbx_dom_weak::ustr("CFrame"))?
    {
        Variant::CFrame(cf) => Some(Xform::from_cframe(cf)),
        _ => None,
    }
}

fn blend(a: Xform, b: Xform, alpha: f32) -> Xform {
    if alpha >= 1.0 {
        return b;
    }
    if alpha <= 0.0 {
        return a;
    }
    let rotation = |x: Xform| Quat::from_mat3(&x.rot).normalize();
    Xform {
        pos: a.pos.lerp(b.pos, alpha),
        rot: Mat3::from_quat(rotation(a).slerp(rotation(b), alpha)),
    }
}

/// The two instances of a web playtest have a memory each: what the viewport
/// and the scripts tell each other besides the document (`gui::link`) travels
/// with the inputs and the frames.
#[cfg(target_arch = "wasm32")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Asked {
    input: Input,
    number: u32,
    notes: ViewNotes,
}

#[cfg(any(target_arch = "wasm32", test))]
#[path = "borrow.rs"]
mod borrow;

/// The scripts' side.
#[cfg(target_arch = "wasm32")]
#[derive(serde::Serialize, serde::Deserialize)]
struct Answer<B = roblox_editor_engine::gui::link::Blob> {
    frame: Frame,
    notes: ScriptNotes<B>,
}

/// Text the player typed that the scripts have not published yet. The next
/// key edits this text, not the older one still in the mirror.
struct Typed {
    target: Ref,
    text: String,
    /// The input that carries it.
    number: u32,
}

impl Typed {
    fn last(events: &[GuiEvent], number: u32) -> Option<Self> {
        events.iter().rev().find_map(|event| match event {
            GuiEvent::TextBoxUpdate { r, text: Some(text), .. } => Some(Self { target: *r, text: text.clone(), number }),
            _ => None,
        })
    }
}

struct Motion {
    from: Xform,
    to: Xform,
    at: Instant,
}

#[derive(Default)]
pub struct Playback {
    receiver: SnapshotReceiver,
    keyboard: Option<PlayKeyboard>,
    moves: rustc_hash::FxHashMap<Ref, Motion>,
    typed: Option<Typed>,
    /// How many inputs were sent.
    sent: u32,
    /// The Output goes on: a teleport's new session keeps it, as Studio's does,
    /// and so does another viewport of the same session.
    keeps_output: bool,
    /// None until the simulation's first frame.
    #[cfg(target_arch = "wasm32")]
    link: Option<ViewLink>,
}

impl Playback {
    /// Of a game that another viewport showed until now.
    pub fn rejoining() -> Self {
        Self { keeps_output: true, ..Default::default() }
    }

    /// Shows what the player just typed without waiting for the scripts. Call
    /// after each drawn frame: a page can draw twice between two publications.
    pub fn show_typed(&mut self, game: &mut Game) {
        if let Some(waiting) = game.play.as_ref().and_then(|s| Typed::last(&s.game.gui_events, self.sent + 1)) {
            self.typed = Some(waiting);
        }
        let Some(typed) = &self.typed else { return };
        if !game.doc.exists(typed.target) {
            self.typed = None;
            return;
        }
        let value = Variant::String(typed.text.clone());
        let name = rbx_dom_weak::ustr("Text");
        if game.doc.dom.get_by_ref(typed.target).and_then(|node| node.properties.get(&name)) != Some(&value) {
            game.doc.set_prop_live(typed.target, name, value);
        }
    }

    fn receive(&mut self, game: &mut Game, packet: Frame, at: Instant) {
        let Frame {
            publication: frame,
            remote,
            applied,
        } = packet;
        let PublishedFrame::Updated(update) = &frame.frame else {
            self.moves.clear();
            frame.apply(game, &mut self.receiver, &mut ());
            return;
        };
        let initial = !game.is_playing();
        if initial {
            game.play = Some(PlaySession::new(
                RunMode::Play,
                Document::placeholder(),
                game.cam.clone(),
                game.doc.selection.clone(),
            ));
            if !self.keeps_output {
                game.log.clear();
                game.log_cleared = true;
                game.log_drained = 0;
            }
        }
        if let Some(snapshot) = &update.snapshot {
            if snapshot.replaces_document() {
                self.moves.clear();
            }
            for (part, key) in snapshot.pose_changes() {
                if key == "CFrame" && self.moves.remove(&part).is_some() {
                    game.doc.clear_visual_part_cframe(part);
                }
            }
        }
        let old: Vec<_> = remote
            .into_iter()
            .filter_map(|part| Some((part, pose(&game.doc, part)?)))
            .collect();
        if let Some(saved) = frame.apply_with_keep_old(game, &mut self.receiver, &mut (), initial) {
            game.play.as_mut().unwrap().saved_doc = Some(saved);
        }
        for (part, from) in old {
            if let Some(to) = pose(&game.doc, part).filter(|to| *to != from) {
                self.moves.insert(part, Motion { from, to, at });
            }
        }
        game.inputs = Some((self.sent.into(), applied.into()));
        if self.typed.as_ref().is_some_and(|typed| applied >= typed.number) {
            self.typed = None;
        }
        self.show_typed(game);
    }

    pub fn draw_pose(&mut self, game: &mut Game) {
        let now = Instant::now();
        self.moves.retain(|&part, m| {
            let alpha = (now.duration_since(m.at).as_secs_f64() / STEP) as f32;
            if alpha >= 1.0 || !game.doc.exists(part) {
                game.doc.clear_visual_part_cframe(part);
                return false;
            }
            game.doc
                .set_visual_part_cframe(part, blend(m.from, m.to, alpha));
            true
        });
    }

    /// Hold one-shot key events between consecutive simulation publications.
    pub fn sample_keys(&mut self, game: &Game, ctx: &egui::Context) {
        let mut keyboard = PlayKeyboard::read(ctx, game.gui.focus.is_some(), true, false);
        if let Some(previous) = &self.keyboard {
            keyboard.merge_edges(previous);
        }
        self.keyboard = Some(keyboard);
    }

    fn input(&mut self, game: &mut Game) -> Input {
        // Scripts can ask again before the next input pass. Replacing the last
        // sample with an unfocused one fires WindowFocusReleased and cancels
        // movement even while W is held. Only taps belong to a single request.
        let keyboard = self.keyboard.get_or_insert_with(PlayKeyboard::unfocused);
        let input = Input::take(game, keyboard.clone(), preview_edits());
        keyboard.clear_edges();
        self.sent += 1;
        game.inputs = Some((self.sent.into(), game.inputs.map_or(0, |(_, applied)| applied)));
        if let Some(typed) = Typed::last(&input.gui_events, self.sent) {
            self.typed = Some(typed);
        }
        input
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "server_thread.rs"]
mod server_thread;
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::time::{Duration, Instant};

    pub struct NativePlayback {
        frames: Receiver<(Frame, Instant)>,
        commands: Option<Sender<(Input, u32, f32)>>,
        thread: Option<JoinHandle<()>>,
        playback: Playback,
    }

    impl NativePlayback {
        pub fn start(game: &mut Game) -> Option<Self> {
            // (a teleport's destination plays on one thread)
            if game.teleport_to.is_none() && server_thread::wanted(game) {
                if let Some(playback) = server_thread::start(game) {
                    return Some(playback);
                }
            }
            Self::start_together(game)
        }

        /// The server and its client on one thread.
        fn start_together(game: &mut Game) -> Option<Self> {
            let (tx, frames) = mpsc::sync_channel(1);
            let (commands, rx) = mpsc::channel::<(Input, u32, f32)>();
            let teleport = game.teleport_to.take();
            let mut doc = Document::from_play_dom(game.doc.dom.clone(), game.doc.title.clone());
            doc.cloud.clone_from(&game.doc.cloud);
            let playback = Playback { keeps_output: teleport.is_some(), ..Default::default() };
            let cam = game.cam.clone();
            let viewport = game.viewport_rect;
            let reflections = game.supports_surface_reflections();
            let planar = game.supports_planar_reflections();
            let thread = thread::Builder::new()
                .name("preview-simulation".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let mut sim = Simulation::new(Game::new(None));
                    sim.game.doc = doc;
                    sim.game.teleport_to = teleport;
                    sim.game.cam = cam;
                    sim.game.viewport_rect = viewport;
                    sim.game.set_worker_reflections(reflections, planar);
                    sim.game.is_play_worker_game = true;
                    crate::preview::start(&mut sim.game, roblox_editor_core::doc::DocKind::Place);
                    if let Some(s) = sim.game.play.as_mut() {
                        s.map.dedicated_simulation = true;
                        s.discard_worker_saved_dom();
                    }
                    let period = Duration::from_secs_f64(STEP);
                    let mut due = Instant::now() + period;
                    if tx.send((sim.capture(), Instant::now())).is_err() {
                        return;
                    }
                    while sim.game.is_playing() {
                        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                            Ok((input, number, dt)) => {
                                sim.controls(input, number);
                                sim.render(dt);
                                if tx.send((sim.capture(), Instant::now())).is_err() {
                                    break;
                                }
                                sim.step(Side::Client, dt);
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                        if Instant::now() >= due && sim.game.is_playing() {
                            sim.step(Side::Server, STEP as f32);
                            due += period;
                            let budget =
                                Duration::from_secs_f32(roblox_editor_core::mech::MAX_FRAME_DT);
                            if due.elapsed() > budget {
                                due = Instant::now();
                            }
                        }
                    }
                    sim.game.stop_play_now(&mut ());
                })
                .ok()?;
            Self::receive_first(game, frames, commands, thread, playback)
        }

        /// Shows the simulation's first publication.
        pub(super) fn receive_first(
            game: &mut Game,
            frames: Receiver<(Frame, Instant)>,
            commands: Sender<(Input, u32, f32)>,
            thread: JoinHandle<()>,
            mut playback: Playback,
        ) -> Option<Self> {
            let (initial, at) = frames.recv().ok()?;
            playback.receive(game, initial, at);
            game.is_playing().then_some(Self {
                frames,
                commands: Some(commands),
                thread: Some(thread),
                playback,
            })
        }

        pub fn frame(&mut self, game: &mut Game, ctx: &egui::Context, dt: f32) {
            self.playback.sample_keys(game, ctx);
            let input = self.playback.input(game);
            if self.commands.as_ref().unwrap().send((input, self.playback.sent, dt)).is_ok() {
                if let Ok((frame, at)) = self.frames.recv() {
                    self.playback.receive(game, frame, at);
                    self.playback.draw_pose(game);
                    if game.poll_teleport() {
                        self.arrive(game);
                    }
                    return;
                }
            }
            game.stop_play_now(&mut ());
        }

        /// A play-testing teleport whose destination is ready: this session
        /// ends and another starts on the destination (play_teleport.rs).
        fn arrive(&mut self, game: &mut Game) {
            self.end();
            game.stop_play(&mut ());
            match Self::start(game) {
                Some(next) => *self = next,
                None => game.stop_play_now(&mut ()),
            }
        }

        fn end(&mut self) {
            self.commands.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    impl Drop for NativePlayback {
        fn drop(&mut self) {
            self.end();
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub use native::NativePlayback;

#[cfg(target_arch = "wasm32")]
impl Simulation {
    pub fn game(&mut self) -> &mut Game {
        &mut self.game
    }

    /// `view`: the size of the view, which the renderer's input only brings later.
    pub fn start(&mut self, view: [f32; 2]) -> Result<PoseBytes, String> {
        self.scripts = Default::default();
        self.source = SnapshotSources::default();
        self.keyboard = PlayKeyboard::unfocused();
        self.held = Held::default();
        // The next playtest numbers its inputs from the start.
        (self.taken, self.applied) = (0, 0);
        self.link = ScriptLink::start();
        self.game.viewport_rect = Rect::from_min_size(egui::Pos2::ZERO, view.into());
        crate::preview::start(&mut self.game, roblox_editor_core::doc::DocKind::Place);
        if !self.game.is_playing() {
            return Err("Could not start the simulation".into());
        }
        self.game.play.as_mut().unwrap().map.dedicated_simulation = true;
        self.publish()
    }

    /// The running game for a viewport that has seen nothing of it yet.
    pub fn join(&mut self) -> Result<PoseBytes, String> {
        self.link.rejoin();
        let frame = self.rejoin();
        self.encode(frame)
    }

    /// The game as it stands, without a step.
    pub fn picture(&mut self) -> Result<PoseBytes, String> {
        self.publish()
    }

    pub fn accept(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Asked { input, number, notes } = rmp_serde::from_slice(bytes).map_err(|e| e.to_string())?;
        self.link.apply(notes);
        self.controls(input, number);
        Ok(())
    }

    pub fn server(&mut self) {
        self.step(Side::Server, STEP as f32);
    }

    /// Mark the boundary between rendering callbacks and capturing the pose.
    /// The ordinary caller supplies an empty closure, which needs no clock.
    pub fn frame(&mut self, dt: f32, rendered: impl FnOnce()) -> Result<PoseBytes, String> {
        self.render(dt);
        rendered();
        self.publish()
    }

    pub fn simulate(&mut self, dt: f32) {
        self.step(Side::Client, dt);
    }

    fn publish(&mut self) -> Result<PoseBytes, String> {
        let _scope = roblox_editor_core::bench::scope("encode");
        let frame = self.capture();
        self.encode(frame)
    }

    fn encode(&mut self, frame: Frame) -> Result<PoseBytes, String> {
        let answer = Answer { frame, notes: self.link.take() };
        PoseBytes::encode(&answer, answer.notes.mesh_payloads())
    }
}

#[cfg(target_arch = "wasm32")]
impl Playback {
    pub fn apply(&mut self, game: &mut Game, bytes: &[u8]) -> Result<(), String> {
        let Answer { frame, notes }: Answer<borrow::MeshBody<'_>> =
            rmp_serde::from_slice(bytes).map_err(|e| e.to_string())?;
        // (before the frame: it can show content the notes bring)
        let shown = self.link.get_or_insert_with(ViewLink::start).apply(notes)?;
        self.receive(game, frame, Instant::now());
        for (r, key) in shown {
            if game.doc.exists(r) {
                game.doc.mark_prop(r, key);
            }
        }
        Ok(())
    }

    pub fn controls(&mut self, game: &mut Game) -> Result<Vec<u8>, String> {
        let input = self.input(game);
        let notes = self.link.get_or_insert_with(ViewLink::start).take();
        rmp_serde::to_vec(&Asked { input, number: self.sent, notes }).map_err(|e| e.to_string())
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "sim_steps.rs"]
mod sim_steps;

#[cfg(all(test, target_os = "linux"))]
#[path = "picture_rates.rs"]
mod picture_rates;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "reading_tests.rs"]
mod reading_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn client_callbacks_follow_frames_while_server_keeps_its_period() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        assert_eq!(game.run_luau(Side::Server, r#"
            _G.n = 0
            game:GetService("RunService").Heartbeat:Connect(function() _G.n += 1 end)
        "#), None);
        assert_eq!(game.run_luau(Side::Client, r#"
            local rs = game:GetService("RunService")
            _G.events = {}
            for i, name in {"RenderStepped", "PreRender", "PreAnimation", "Stepped", "PreSimulation", "PostSimulation", "Heartbeat"} do
                rs[name]:Connect(function(a, b)
                    table.insert(_G.events, {i, b or a})
                end)
            end
        "#), None);
        let mut sim = Simulation::new(game);
        for _ in 0..60 {
            sim.step(Side::Server, STEP as f32);
            for _ in 0..4 {
                sim.render(1.0 / 240.0);
                sim.step(Side::Client, 1.0 / 240.0);
            }
        }
        sim.render(0.023);
        sim.step(Side::Client, 0.023);
        assert_eq!(sim.game.run_luau(Side::Server, "assert(_G.n == 60, _G.n)"), None);
        assert_eq!(sim.game.run_luau(Side::Client, r#"
            assert(#_G.events == 241 * 7, #_G.events)
            for n, event in _G.events do
                assert(event[1] == (n-1)%7 + 1, n)
                assert(math.abs(event[2] - (if n <= 240*7 then 1/240 else 0.023)) < 1e-6, n)
            end
        "#), None);
        sim.game.stop_play_now(&mut ());
    }

    /// Scripts hear the player between Heartbeat and the render step, as in one
    /// whole frame, and the frame that carries the input shows the answer.
    #[test]
    fn input_reaches_the_picture_of_its_own_frame() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        assert_eq!(game.run_luau(Side::Client, r#"
            local rs, uis = game:GetService("RunService"), game:GetService("UserInputService")
            local part = Instance.new("Part")
            part.Name, part.Anchored, part.Parent = "Answer", true, workspace
            _G.log = {}
            rs:BindToRenderStep("Order", 200, function() table.insert(_G.log, "Bind") end)
            rs.RenderStepped:Connect(function() table.insert(_G.log, "Render") end)
            rs.Heartbeat:Connect(function() table.insert(_G.log, "Heartbeat") end)
            for name, signal in {["+"] = uis.InputBegan, ["-"] = uis.InputEnded} do
                signal:Connect(function(input)
                    local what = if input.UserInputType == Enum.UserInputType.Keyboard then input.KeyCode.Name else input.UserInputType.Name
                    table.insert(_G.log, name .. what)
                    if what == "E" then
                        assert(uis:IsKeyDown(Enum.KeyCode.E) == (name == "+"))
                    end
                    if name == "+" then
                        part.Position += Vector3.new(0, 10, 0)
                    end
                    uis.MouseBehavior = if name == "+" then Enum.MouseBehavior.LockCurrentPosition else Enum.MouseBehavior.Default
                end)
            end
        "#), None);
        let mut sim = Simulation::new(game);
        let frame = |sim: &mut Simulation, expected: &str, presses: u32| {
            assert_eq!(sim.game.run_luau(Side::Client, "table.clear(_G.log)"), None);
            sim.taken += 1;
            sim.render(STEP as f32);
            assert_eq!(sim.capture().applied, sim.taken);
            let answered = format!("assert(workspace.Answer.Position.Y == {}, workspace.Answer.Position.Y)", presses * 10);
            assert_eq!(sim.game.run_luau(Side::Client, &answered), None);
            sim.step(Side::Client, STEP as f32);
            sim.step(Side::Server, STEP as f32);
            assert_eq!(sim.game.run_luau(Side::Client, &format!("local log = table.concat(_G.log, ' ') assert(log == '{expected}', log)")), None);
        };
        let ctx = egui::Context::default();
        ctx.begin_pass(egui::RawInput { focused: true, ..Default::default() });
        sim.keyboard = PlayKeyboard::read(&ctx, false, true, false);
        ctx.end_pass().textures_delta.clear();
        frame(&mut sim, "Bind Render Heartbeat", 0);
        // A press shows at once, holds without repeating, and ends once.
        sim.game.phys.ingest_events(&[key(egui::Key::E, true)]);
        frame(&mut sim, "+E Bind Render Heartbeat", 1);
        assert_eq!(sim.game.play.as_ref().unwrap().mouse_behavior, 2);
        frame(&mut sim, "Bind Render Heartbeat", 1);
        sim.game.phys.ingest_events(&[key(egui::Key::E, false)]);
        frame(&mut sim, "-E Bind Render Heartbeat", 1);
        assert_eq!(sim.game.play.as_ref().unwrap().mouse_behavior, 0);
        // A tap shorter than a frame counts once, and holds for that frame.
        sim.game.play.as_mut().unwrap().game.key_taps.push(crate::play::game::KeyTap { key: egui::Key::Q, processed: false, pass: 0 });
        frame(&mut sim, "+Q Bind Render Heartbeat", 2);
        frame(&mut sim, "-Q Bind Render Heartbeat", 2);
        // Mouse buttons go the same way.
        sim.game.play.as_mut().unwrap().game.uis_mouse.push((2, true, false));
        frame(&mut sim, "+MouseButton2 Bind Render Heartbeat", 3);
        sim.game.play.as_mut().unwrap().game.uis_mouse.push((2, false, false));
        frame(&mut sim, "-MouseButton2 Bind Render Heartbeat", 3);
        sim.game.stop_play_now(&mut ());
    }

    /// A second controls request between draws must not release the walking key.
    #[test]
    fn held_key_survives_two_publications_per_draw() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        assert_eq!(sim.game.run_luau(Side::Client, r#"
            local input = game:GetService("UserInputService")
            _G.blurs = 0
            input.WindowFocusReleased:Connect(function() _G.blurs += 1 end)
        "#), None);
        let mut screen = Game::new(None);
        let mut playback = Playback::default();
        playback.receive(&mut screen, sim.capture(), Instant::now());
        let ctx = egui::Context::default();
        for (pressed, focused) in [(true, true), (false, true), (false, false)] {
            ctx.begin_pass(egui::RawInput { focused, ..Default::default() });
            if focused {
                screen.phys.ingest_events(&[key(egui::Key::W, pressed)]);
            }
            playback.sample_keys(&screen, &ctx);
            ctx.end_pass().textures_delta.clear();
            for _ in 0..2 {
                let input = playback.input(&mut screen);
                sim.controls(input, playback.sent);
                sim.render(STEP as f32);
                let blurs = u32::from(!focused);
                let check = format!(r#"
                    assert(_G.blurs == {blurs}, "unexpected focus change")
                    assert(game:GetService("UserInputService"):IsKeyDown(Enum.KeyCode.W) == {pressed})
                "#);
                assert_eq!(sim.game.run_luau(Side::Client, &check), None, "controls {}", playback.sent);
                playback.receive(&mut screen, sim.capture(), Instant::now());
                sim.step(Side::Client, STEP as f32);
                sim.step(Side::Server, STEP as f32);
            }
        }
        sim.game.stop_play_now(&mut ());
    }

    /// A click tells scripts where it was made, not where the last one was, and a
    /// finger on a DragDetector is the detector's from its first event on.
    #[test]
    fn scripts_hear_a_press_as_the_game_took_it() {
        use crate::play::game::{FingerPhase, Pointer, WorldFinger};
        use crate::touch::TouchEvent;
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        assert_eq!(game.run_luau(Side::Server, r#"
            local part = Instance.new("Part")
            part.Anchored, part.Size, part.Position = true, Vector3.new(10, 10, 10), Vector3.new(-20, 500, 0)
            local detector = Instance.new("DragDetector")
            detector.MaxActivationDistance = 1e6
            detector.Parent = part
            part.Parent = workspace
        "#), None);
        let mut sim = Simulation::new(game);
        let frame = |sim: &mut Simulation| {
            sim.taken += 1;
            sim.render(STEP as f32);
            sim.step(Side::Client, STEP as f32);
            sim.step(Side::Server, STEP as f32);
        };
        for _ in 0..30 {
            frame(&mut sim);
        }
        assert_eq!(sim.game.run_luau(Side::Client, r#"
            local uis = game:GetService("UserInputService")
            _G.log = {}
            uis.InputBegan:Connect(function(input)
                if input.UserInputType == Enum.UserInputType.MouseButton1 then
                    table.insert(_G.log, `{input.Position.X}`)
                end
            end)
            for _, name in {"TouchStarted", "TouchMoved", "TouchEnded"} do
                uis[name]:Connect(function(_, processed) table.insert(_G.log, `{name} {processed}`) end)
            end
        "#), None);
        let at = |x: f32| Pointer {
            origin: Vec3::new(x, 500.0, 60.0), dir: -Vec3::Z, hit: None, click: None,
            xy: [400.0 + x, 300.0], view: [800.0, 600.0], side: Side::Client,
        };
        let heard = |sim: &mut Simulation, expected: &str| {
            frame(sim);
            let check = format!("local log = table.concat(_G.log, ', ') table.clear(_G.log) assert(log == '{expected}', log)");
            assert_eq!(sim.game.run_luau(Side::Client, &check), None);
        };
        for (x, expected) in [(-20.0, "380"), (20.0, "420")] {
            let pointer = sim.game.resolve_play_pointer(at(x));
            let play = &mut sim.game.play.as_mut().unwrap().game;
            play.input.pointer = Some(pointer);
            play.uis_mouse.push((1, true, false));
            heard(&mut sim, expected);
        }
        let pos = egui::pos2(380.0, 300.0);
        for (phase, event, expected) in [
            (FingerPhase::Began, TouchEvent::Began { id: 7, pos }, "TouchStarted true"),
            (FingerPhase::Held, TouchEvent::Moved { id: 7, pos, delta: egui::vec2(9.0, 0.0) }, "TouchMoved true"),
            (FingerPhase::Ended, TouchEvent::Ended { id: 7, pos }, "TouchEnded true"),
        ] {
            let play = &mut sim.game.play.as_mut().unwrap().game;
            play.input.fingers.push(WorldFinger { id: 7, phase, pointer: at(-20.0) });
            play.touch_input.push((event, false));
            heard(&mut sim, expected);
        }
        sim.game.stop_play_now(&mut ());
    }

    /// A key that is down before the character is there walks it once it is, and
    /// one that came and went inside a single long frame moves it a step.
    #[test]
    fn a_key_walks_from_before_the_character_and_within_one_frame() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        let ctx = egui::Context::default();
        ctx.begin_pass(egui::RawInput { focused: true, ..Default::default() });
        sim.keyboard = PlayKeyboard::read(&ctx, false, true, false);
        ctx.end_pass().textures_delta.clear();
        let frame = |sim: &mut Simulation| {
            sim.render(STEP as f32);
            sim.step(Side::Client, STEP as f32);
            sim.step(Side::Server, STEP as f32);
            thread::sleep(std::time::Duration::from_millis(1));
        };
        let place = |sim: &Simulation| sim.game.play.as_ref().unwrap().character.as_ref().map(|c| c.body.pos);
        let far = |a: Vec3, b: Vec3| Vec3::new(a.x - b.x, 0.0, a.z - b.z).length();
        sim.game.phys.ingest_events(&[key(egui::Key::W, true)]);
        let mut appeared = None;
        for at in 0..900 {
            frame(&mut sim);
            if appeared.is_none() {
                appeared = place(&sim).map(|pos| (at, pos));
            }
        }
        let (at, from) = appeared.expect("a character");
        let walked = far(place(&sim).unwrap(), from);
        sim.game.phys.ingest_events(&[key(egui::Key::W, false)]);
        for _ in 0..60 {
            frame(&mut sim);
        }
        let from = place(&sim).unwrap();
        sim.game.play.as_mut().unwrap().game.key_taps.push(crate::play::game::KeyTap { key: egui::Key::W, processed: false, pass: 0 });
        for _ in 0..30 {
            frame(&mut sim);
        }
        let stepped = far(place(&sim).unwrap(), from);
        for _ in 0..30 {
            frame(&mut sim);
        }
        let after = far(place(&sim).unwrap(), from);
        assert!(walked > 20.0, "held: {walked}");
        assert!(stepped > 0.05, "tapped: {stepped}");
        assert!(after - stepped < 0.05, "it stops: {stepped} then {after}");
        sim.game.stop_play_now(&mut ());
    }

    /// Several presses of one key in one long frame each count, in their order,
    /// whether the key was down before or stays down after. The last one is
    /// down for that frame's step and ends with the next.
    #[test]
    fn quick_presses_in_one_frame_all_count() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        assert_eq!(game.run_luau(Side::Client, r#"
            local uis = game:GetService("UserInputService")
            _G.log = {}
            uis.InputBegan:Connect(function(input) table.insert(_G.log, "+" .. input.KeyCode.Name) end)
            uis.InputEnded:Connect(function(input) table.insert(_G.log, "-" .. input.KeyCode.Name) end)
        "#), None);
        let mut sim = Simulation::new(game);
        let ctx = egui::Context::default();
        let mut wrong = Vec::new();
        for (keys, expected, next) in [
            ("+E -E", "+E", "-E"),
            ("+E -E +E -E +E -E", "+E -E +E -E +E", "-E"),
            ("+E -E +E", "+E -E +E", ""),
            ("-E +E", "-E +E", ""),
            ("-E +E -E +E", "-E +E -E +E", ""),
            ("-E +E -E", "-E +E", "-E"),
            ("", "", ""),
        ] {
            for (keys, expected) in [(keys, expected), ("", next)] {
                assert_eq!(sim.game.run_luau(Side::Client, "table.clear(_G.log)"), None);
                let events: Vec<egui::Event> = keys.split_whitespace().map(|k| key(egui::Key::E, k.starts_with('+'))).collect();
                let raw = egui::RawInput { focused: true, events, ..Default::default() };
                sim.game.phys.ingest(&raw);
                ctx.begin_pass(raw);
                sim.game.game_keys(&ctx, true);
                sim.keyboard = PlayKeyboard::read(&ctx, false, true, false);
                ctx.end_pass().textures_delta.clear();
                sim.render(STEP as f32);
                sim.step(Side::Client, STEP as f32);
                sim.step(Side::Server, STEP as f32);
                if let Some(heard) = sim.game.run_luau(Side::Client, &format!("local log = table.concat(_G.log, ' ') assert(log == '{expected}', log)")) {
                    wrong.push(format!("{keys}, then {expected}: {heard}"));
                }
            }
        }
        sim.game.stop_play_now(&mut ());
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Where the game steps before the drawn frame reports the presses (WebGL2,
    /// the desktop player), one press is still heard once.
    #[test]
    fn a_press_reported_after_the_step_is_heard_once() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        assert_eq!(game.run_luau(Side::Client, r#"
            local uis = game:GetService("UserInputService")
            _G.log = {}
            uis.InputBegan:Connect(function(input) table.insert(_G.log, "+" .. input.KeyCode.Name) end)
            uis.InputEnded:Connect(function(input) table.insert(_G.log, "-" .. input.KeyCode.Name) end)
        "#), None);
        let mut sim = Simulation::new(game);
        let ctx = egui::Context::default();
        let mut wrong = Vec::new();
        for frames in [
            &["+E", "", "-E"][..],
            &["+E", "-E"],
            &["+E -E"],
            &["+E -E +E", "-E"],
            &["+E", "-E +E", "", "-E"],
            &["+E", "-E", "+E", "-E"],
            &["+E -E +E -E"],
            // (the window loses focus while the key is down, and has it back)
            &["+E", "", "away", "back", ""],
            &["+E", "away back", ""],
            &["+E", "away", "back -E", "+E", "-E"],
        ] {
            assert_eq!(sim.game.run_luau(Side::Client, "table.clear(_G.log)"), None);
            for keys in frames.iter().copied().chain(["", "", ""]) {
                let events: Vec<egui::Event> = keys.split_whitespace().map(|k| match k {
                    "away" | "back" => egui::Event::WindowFocused(k == "back"),
                    _ => key(egui::Key::E, k == "+E"),
                }).collect();
                let raw = egui::RawInput { focused: true, events, ..Default::default() };
                sim.game.phys.ingest(&raw);
                ctx.begin_pass(raw);
                sim.keyboard = PlayKeyboard::read(&ctx, false, true, false);
                sim.render(STEP as f32);
                sim.step(Side::Client, STEP as f32);
                sim.step(Side::Server, STEP as f32);
                sim.game.game_keys(&ctx, true);
                ctx.end_pass().textures_delta.clear();
            }
            let mut down = false;
            let expected = frames.iter().flat_map(|keys| keys.split_whitespace()).filter_map(|k| match (k, down) {
                ("+E", false) => { down = true; Some("+E") }
                ("-E" | "away", true) => { down = false; Some("-E") }
                _ => None,
            }).collect::<Vec<_>>().join(" ");
            if let Some(heard) = sim.game.run_luau(Side::Client, &format!("local log = table.concat(_G.log, ' ') assert(log == '{expected}', log)")) {
                wrong.push(format!("{frames:?}: {heard}"));
            }
        }
        sim.game.stop_play_now(&mut ());
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    fn on_client(sim: &mut Simulation, code: &str) {
        let code = format!("local root = game.Players.LocalPlayer.Character.HumanoidRootPart {code}");
        assert_eq!(sim.game.run_luau(Side::Client, &code), None);
    }

    /// A viewport that is lost takes no part of the game with it. The next one
    /// shows the game as it is, and what the player held down is let go.
    #[test]
    fn another_viewport_goes_on_with_the_running_game() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        let step = |sim: &mut Simulation, frames: usize| {
            for _ in 0..frames {
                sim.step(Side::Server, STEP as f32);
                sim.render(STEP as f32);
                sim.step(Side::Client, STEP as f32);
            }
        };
        for _ in 0..600 {
            if sim.game.play.as_ref().unwrap().character.as_ref().is_some_and(|c| c.body.grounded) { break; }
            step(&mut sim, 1);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        on_client(&mut sim, r#"
            _G.root, _G.held = root, 0
            local Input = game:GetService("UserInputService")
            Input.InputBegan:Connect(function(input) if input.UserInputType == Enum.UserInputType.MouseButton1 then _G.held += 1 end end)
            Input.InputEnded:Connect(function(input) if input.UserInputType == Enum.UserInputType.MouseButton1 then _G.held -= 1 end end)
            local box = Instance.new("Part")
            box.Name, box.Anchored, box.Position, box.Parent = "Kept", true, Vector3.new(0, 90, 0), workspace
            _G.fingers = 0
            Input.TouchStarted:Connect(function() _G.fingers += 1 end)
            Input.TouchEnded:Connect(function() _G.fingers -= 1 end)
        "#);
        // Roblox asks the person something.
        let ask = r#"task.spawn(function()
            game:GetService("MarketplaceService"):PromptRobuxTransferAsync(game:GetService("Players"):GetPlayers()[1], 55, 20)
        end)"#;
        assert_eq!(sim.game.run_luau(Side::Server, ask), None);
        step(&mut sim, 60);
        let mut first = Game::new(None);
        let mut playback = Playback::default();
        playback.receive(&mut first, sim.capture(), Instant::now());
        let held = &mut first.play.as_mut().unwrap().game;
        held.uis_mouse.push((1, true, false));
        held.touch_input.push((crate::touch::TouchEvent::Began { id: 4, pos: egui::pos2(9.0, 9.0) }, false));
        let input = playback.input(&mut first);
        sim.controls(input, playback.sent);
        step(&mut sim, 5);
        on_client(&mut sim, "assert(root == _G.root and _G.held == 1, _G.held) assert(_G.fingers == 1, _G.fingers)");

        for _ in 0..2 {
            let mut next = Game::new(None);
            let mut playback = Playback::rejoining();
            next.info("kept");
            playback.receive(&mut next, sim.rejoin(), Instant::now());
            assert!(next.is_playing());
            assert_eq!(next.log.len(), 1, "the Output goes on");
            assert!(next.doc.dom.descendants().any(|node| node.name == "Kept"));
            let asked = roblox_editor_engine::gui::asking(&next.doc);
            assert!(asked.as_ref().is_some_and(|words| words.contains("Send 20 Robux")), "the open window is known at once: {asked:?}");
            step(&mut sim, 5);
            on_client(&mut sim, "assert(root == _G.root and _G.held == 0, _G.held) assert(_G.fingers == 0, _G.fingers)");
            // The next one's inputs count from the start and arrive.
            let input = playback.input(&mut next);
            sim.controls(input, playback.sent);
            step(&mut sim, 1);
            assert_eq!(sim.capture().applied, 1);
        }
        sim.game.stop_play_now(&mut ());
    }

    /// A loose part only the client has is stepped by the client half before
    /// its character: the character's push must reach it there.
    #[test]
    fn the_character_pushes_a_part_only_its_client_has() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        let step = |sim: &mut Simulation, frames: usize| {
            for _ in 0..frames {
                sim.step(Side::Server, STEP as f32);
                sim.render(STEP as f32);
                sim.step(Side::Client, STEP as f32);
            }
        };
        for _ in 0..600 {
            let s = sim.game.play.as_ref().unwrap();
            if s.character.as_ref().is_some_and(|c| c.body.grounded) {
                break;
            }
            step(&mut sim, 1);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        on_client(&mut sim, r#"
            local box = Instance.new("Part")
            box.Name, box.Size, box.Position = "Box", Vector3.new(4, 4, 4), root.Position + Vector3.new(8, 0, 0)
            box.CustomPhysicalProperties = PhysicalProperties.new(0.2, 0.1, 0)
            box.Parent = workspace
            _G.from = root.Position
            root.Parent.Humanoid:MoveTo(root.Position + Vector3.new(80, 0, 0))
        "#);
        step(&mut sim, 150);
        on_client(&mut sim, r#"
            local walked, pushed = root.Position.X - _G.from.X, workspace.Box.Position.X - _G.from.X - 8
            assert(pushed > 5 and walked > 10, "walked " .. walked .. ", pushed it " .. pushed)
        "#);
        sim.game.stop_play_now(&mut ());
    }

    /// In a running game, a server's loose plank frees itself from the player's
    /// block without throwing it, and one on the head of the player's avatar
    /// rests there. Before, the block left at up to 54 studs/s, and the plank
    /// fell through the avatar or threw it.
    #[test]
    fn a_servers_loose_plank_gives_way_to_what_the_player_owns() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        let step = |sim: &mut Simulation, frames: usize| {
            for _ in 0..frames {
                sim.step(Side::Server, STEP as f32);
                sim.render(STEP as f32);
                sim.step(Side::Client, STEP as f32);
            }
        };
        for _ in 0..600 {
            if sim.game.play.as_ref().unwrap().character.as_ref().is_some_and(|c| c.body.grounded) { break; }
            step(&mut sim, 1);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            local slab = Instance.new("Part") slab.Anchored = true slab.Size = Vector3.new(200, 1, 200)
            slab.Position = Vector3.new(0, 299.5, 0) slab.Parent = workspace
        "#), None);
        step(&mut sim, 3);
        on_client(&mut sim, "root.CFrame = CFrame.new(0, 303, 0) root.AssemblyLinearVelocity = Vector3.zero");
        step(&mut sim, 60);
        for k in 14..20 {
            let code = format!(r#"
                _G.block = Instance.new("Part") _G.block.Size = Vector3.one * 4
                _G.block.Position = Vector3.new(0, 302, 9) _G.block.Parent = workspace
                _G.block:SetNetworkOwner(game.Players:GetPlayers()[1])
                _G.at = Vector3.new({}, 303, 9 + {})"#, 0.13 * k as f32, 0.07 * k as f32);
            assert_eq!(sim.game.run_luau(Side::Server, &code), None);
            step(&mut sim, 30);
            assert_eq!(sim.game.run_luau(Side::Server, r#"
                _G.plank = Instance.new("Part") _G.plank.Size = Vector3.new(24, 1, 6)
                _G.plank.Position = _G.at _G.plank.Parent = workspace _G.plank:SetNetworkOwner(nil)
                _G.most = 0
                _G.watch = game:GetService("RunService").PostSimulation:Connect(function()
                    _G.most = math.max(_G.most, _G.block.AssemblyLinearVelocity.Magnitude)
                end)"#), None);
            step(&mut sim, 120);
            let code = format!(r#"
                _G.watch:Disconnect() _G.block:Destroy() _G.plank:Destroy()
                assert(_G.most < 5, `place {k}: the block was thrown at {{_G.most}} studs/s`)"#);
            assert_eq!(sim.game.run_luau(Side::Server, &code), None);
        }
        // The stock Animate script can randomly switch to an idle that tips
        // the plank off the head. Test the contact on a standing, still rig.
        on_client(&mut sim, r#"
            local ch = root.Parent
            local animate = ch:FindFirstChild("Animate")
            if animate then animate.Enabled = false end
            for _, track in ch.Humanoid.Animator:GetPlayingAnimationTracks() do track:Stop(0) end
            for _, joint in ch:GetDescendants() do
                if joint:IsA("AnimationConstraint") or joint:IsA("Motor6D") then joint.Transform = CFrame.identity end
            end
        "#);
        step(&mut sim, 4);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            local root = game.Players:GetPlayers()[1].Character.HumanoidRootPart
            -- (The stand-in avatar's head is a ball, off which a plank rolls.)
            local head = root.Parent.Head
            if head:IsA("Part") then head.Shape = Enum.PartType.Block end
            _G.plank = Instance.new("Part") _G.plank.Size = Vector3.new(6, 1, 6)
            _G.plank.Position = root.Position + Vector3.yAxis * 3.2
            _G.plank.Parent = workspace _G.plank:SetNetworkOwner(nil)"#), None);
        step(&mut sim, 240);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            local y = _G.plank.Position.Y - 300
            assert(y > 5, `the plank on the head is at {y}`)"#), None);
        sim.game.stop_play_now(&mut ());
    }

    /// Ragdolls at rest fall asleep, though each has a Humanoid (PlatformStanding applies
    /// nothing), and wake at once when a script, a blow or the floor moves them.
    /// (On the simulated clock: by the wall's, a slow computer holds parts without a
    /// Humanoid back for some frames, `Physics::set_realtime`.)
    #[test]
    fn ragdolls_at_rest_sleep_and_wake() {
        let mut game = Game::new(None);
        game.doc = Document::from_place_bytes(include_bytes!("../../../../checks/nexa-preview/ragdolls.rbxl"), "ragdolls.rbxl".into()).unwrap();
        game.fixed_dt = Some(STEP as f32);
        game.start_play_joined();
        game.play.as_mut().unwrap().map.dedicated_simulation = true;
        let mut sim = Simulation::new(game);
        let step = |sim: &mut Simulation, frames: usize| {
            for _ in 0..frames {
                sim.game.play.as_mut().unwrap().preview.side = None;
                sim.game.frame_no += 1;
                sim.game.poll_assets();
                sim.game.step_play(STEP as f32, &mut (), &sim.keyboard, true);
            }
        };
        step(&mut sim, 90);
        // The root part's box reaches into the thighs: colliding, it and the hips push on.
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            for i = 0, 9 do workspace["Rag" .. i].HumanoidRootPart.CanCollide = false end
            function _G.moving(i)
                local n = 0
                for _, v in workspace["Rag" .. i]:GetChildren() do
                    if v:IsA("BasePart") and v.AssemblyLinearVelocity.Magnitude > 0 then n += 1 end
                end
                return n
            end"#), None);
        // (How a limb came to lie decides how long it creeps on, some for ten seconds.)
        let rest = "for i = 0, 9 do assert(_G.moving(i) == 0, `rig {i}: {_G.moving(i)} parts awake`) end";
        let mut awake = None;
        for _ in 0..20 {
            step(&mut sim, 60);
            awake = sim.game.run_luau(Side::Server, rest);
            if awake.is_none() {
                break;
            }
        }
        assert_eq!(awake, None);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            workspace.Rag1.UpperTorso:ApplyImpulse(Vector3.yAxis * 200)
            workspace.Rag2.LeftHand:ApplyImpulse(Vector3.yAxis * 20)
            workspace.Rag3.Humanoid.PlatformStand = false
            workspace.Rag4.Humanoid:ChangeState(Enum.HumanoidStateType.GettingUp)
            workspace.Rag5.UpperTorso.AssemblyLinearVelocity = Vector3.yAxis * 20
            _G.block = Instance.new("Part") _G.block.Size = Vector3.one * 2
            _G.block.Position = workspace.Rag6.UpperTorso.Position + Vector3.yAxis * 1.7
            _G.block.AssemblyLinearVelocity = Vector3.yAxis * -20 _G.block.Parent = workspace"#), None);
        step(&mut sim, 4);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            for i = 1, 6 do assert(_G.moving(i) == 16, `rig {i}: only {_G.moving(i)} parts woke`) end
            for _, i in { 0, 7, 8, 9 } do assert(_G.moving(i) == 0, `rig {i} woke for nothing`) end
            workspace.Ground.CFrame -= Vector3.yAxis * 6"#), None);
        step(&mut sim, 4);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            for i = 0, 9 do assert(_G.moving(i) == 16, `rig {i} hangs in the air`) end"#), None);
        step(&mut sim, 236);
        assert_eq!(sim.game.run_luau(Side::Server, r#"
            assert(workspace.Rag4.Humanoid:GetState() == Enum.HumanoidStateType.Running, "it did not get up")
            local y = workspace.Rag4.Head.Position.Y - workspace.Ground.Position.Y
            assert(y > 4, `its head is {y} studs over the ground`)"#), None);
        sim.game.stop_play_now(&mut ());
    }

    /// Ten ragdolls whose script lets their joints go limp and turns their CanCollide on again
    /// every frame. They fall and lie, but win no energy (before, one in thirty was thrown, up to
    /// 30 studs), and stay joined; both halves of local Play show the same. Energy counts as the
    /// height that it would lift the rig.
    #[test]
    fn ragdolls_lie_where_they_fall() {
        let measure = r#"
            local out = {}
            for i = 0, 9 do
                local energy, mass, gap, speed = 0, 0, 0, 0
                for _, v in workspace["Rag" .. i]:GetDescendants() do
                    if (v:IsA("AnimationConstraint") or v:IsA("BallSocketConstraint")) and v.Attachment0 and v.Attachment1 then
                        gap = math.max(gap, (v.Attachment0.WorldPosition - v.Attachment1.WorldPosition).Magnitude)
                    elseif v:IsA("BasePart") then
                        local u, s, k = v:GetVelocityAtPosition(v.Position), v.Size, v.Mass
                        local w = v.CFrame:VectorToObjectSpace(v.AssemblyAngularVelocity)
                        energy += k * (u:Dot(u) / 2 + workspace.Gravity * v.Position.Y)
                        energy += k / 24 * (w.X^2 * (s.Y^2 + s.Z^2) + w.Y^2 * (s.X^2 + s.Z^2) + w.Z^2 * (s.X^2 + s.Y^2))
                        mass += k
                    end
                end
                local at = workspace["Rag" .. i].UpperTorso.Position
                table.insert(out, string.format("%f %f %f %f %f", energy / mass / workspace.Gravity, gap, at.X, at.Y, at.Z))
            end
            error("[" .. table.concat(out, ";") .. "]", 0)"#;
        let read = |sim: &mut Simulation, side: Side| -> Vec<[f32; 5]> {
            let told = sim.game.run_luau(side, measure).unwrap();
            let rigs = &told[told.find('[').unwrap() + 1..told.rfind(']').unwrap()];
            let numbers = |rig: &str| rig.split(' ').map(|x| x.parse().unwrap()).collect::<Vec<f32>>().try_into().unwrap();
            rigs.split(';').map(numbers).collect()
        };
        for halves in [true, false] {
            let mut game = Game::new(None);
            let place = include_bytes!("../../../../checks/nexa-preview/ragdolls.rbxl");
            game.doc = Document::from_place_bytes(place, "ragdolls.rbxl".into()).unwrap();
            game.start_play_joined();
            game.play.as_mut().unwrap().map.dedicated_simulation = true;
            let mut sim = Simulation::new(game);
            let mut low = [f32::INFINITY; 10];
            for f in 0..480 {
                if halves {
                    sim.step(Side::Server, STEP as f32);
                    sim.render(STEP as f32);
                    sim.step(Side::Client, STEP as f32);
                } else {
                    sim.game.play.as_mut().unwrap().preview.side = None;
                    sim.game.frame_no += 1;
                    sim.game.poll_assets();
                    sim.game.step_play(STEP as f32, &mut (), &sim.keyboard, true);
                }
                // (the script pushes them after a second)
                if f < 90 {
                    continue;
                }
                let server = read(&mut sim, Side::Server);
                for (i, (rig, low)) in server.iter().zip(&mut low).enumerate() {
                    *low = low.min(rig[0]);
                    assert!(rig[0] - *low < 0.2, "rig {i} won {} studs by frame {f}, halves {halves}", rig[0] - *low);
                    assert!(rig[1] < 0.5, "rig {i} came apart by {} studs in frame {f}, halves {halves}", rig[1]);
                }
                for (i, (s, c)) in server.iter().zip(read(&mut sim, Side::Client)).enumerate() {
                    let apart = Vec3::new(s[2] - c[2], s[3] - c[3], s[4] - c[4]).length();
                    assert!(apart < 0.5, "rig {i}: the halves show it {apart} studs apart in frame {f}, halves {halves}");
                }
            }
            sim.game.stop_play_now(&mut ());
        }
    }

    /// A slow screen (a phone, a busy computer) gives the client half long
    /// frames. The character stands on its feet through them and jumps.
    #[test]
    fn a_character_stands_and_jumps_through_long_client_frames() {
        for frame in [1.0f32 / 60.0, 1.0 / 15.0, 1.0 / 5.0, 1.0] {
            let mut game = Game::new(None);
            game.doc = Document::new_place();
            game.start_play_joined();
            game.play.as_mut().unwrap().map.dedicated_simulation = true;
            let mut sim = Simulation::new(game);
            let run = |sim: &mut Simulation, frames: usize, dt: f32| {
                for _ in 0..frames {
                    sim.step(Side::Server, STEP as f32);
                    sim.render(dt);
                    sim.step(Side::Client, dt);
                }
            };
            run(&mut sim, 240, STEP as f32);
            on_client(&mut sim, r#"
                local human = game.Players.LocalPlayer.Character.Humanoid
                _G.states, _G.rest, _G.top = {}, human.RootPart.Position.Y, 0
                human.StateChanged:Connect(function(_, new) table.insert(_G.states, new.Name) end)
                game:GetService("RunService").Heartbeat:Connect(function()
                    _G.top = math.max(_G.top, human.RootPart.Position.Y - _G.rest)
                end)
            "#);
            run(&mut sim, 30, frame);
            on_client(&mut sim, r#"
                local human = game.Players.LocalPlayer.Character.Humanoid
                local off = human.RootPart.Position.Y - _G.rest
                assert(#_G.states == 0 and human:GetState() == Enum.HumanoidStateType.Running and math.abs(off) < 0.05,
                    `standing: {human:GetState()}, {table.concat(_G.states, " ")}, {off} studs off`)
                human.Jump = true
            "#);
            run(&mut sim, 30, frame);
            on_client(&mut sim, r#"assert(_G.top > 5, `jumped {_G.top}: {table.concat(_G.states, " ")}`)"#);
            sim.game.stop_play_now(&mut ());
        }
    }

    #[test]
    fn interpolation_keeps_rigid_rotations_and_exact_endpoints() {
        let a = Xform {
            pos: Vec3::ZERO,
            rot: Mat3::IDENTITY,
        };
        let b = Xform {
            pos: Vec3::X * 2.0,
            rot: Mat3::from_rotation_y(std::f32::consts::FRAC_PI_2),
        };
        assert_eq!(blend(a, b, 0.0), a);
        assert_eq!(blend(a, b, 1.0), b);
        let mid = blend(a, b, 0.5);
        assert_eq!(mid.pos, Vec3::X);
        assert!(
            mid.rot
                .abs_diff_eq(Mat3::from_rotation_y(std::f32::consts::FRAC_PI_4), 1e-5)
        );
    }

    #[test]
    fn simulation_runs_through_a_display_stall_and_can_stop_with_a_frame_pending() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        let mut player = NativePlayback::start(&mut game).unwrap();
        let ctx = egui::Context::default();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut stall = std::time::Duration::from_millis(150);
        loop {
            // A cold start can consume the entire first stall. Each attempt
            // has to cover multiple steps without a single draw or credit.
            // Never add up time from separate requests to pass the test.
            let start = game.play.as_ref().unwrap().time;
            std::thread::sleep(stall);
            player.frame(&mut game, &ctx, STEP as f32);
            let elapsed = game.play.as_ref().unwrap().time - start;
            if elapsed >= STEP * 2.0 {
                break;
            }
            assert!(Instant::now() < deadline, "only {elapsed}s of simulation during a {stall:?} display stall");
            stall = (stall * 2).min(std::time::Duration::from_secs(1));
        }
        drop(player);
        game.stop_play(&mut ());
        assert!(game.doc.workspace().is_some());
    }
}
