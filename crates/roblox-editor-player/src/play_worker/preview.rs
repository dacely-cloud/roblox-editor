//! Fixed-clock preview. The simulation owns the two VMs. Only the display
//! owns a renderer. A slow display can leave a publication outstanding while
//! the simulation keeps stepping and accumulating changes in the journal.
use super::*;
use glam::{Mat3, Quat};
use roblox_editor_core::{math::Xform, mech::SIM_HZ, time::Instant};

const STEP: f64 = 1.0 / SIM_HZ;

pub struct Simulation {
    game: Game,
    keyboard: PlayKeyboard,
    source: SnapshotSources,
}

impl Simulation {
    pub fn new(mut game: Game) -> Self {
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        Self {
            game,
            keyboard: PlayKeyboard::unfocused(),
            source: SnapshotSources::default(),
        }
    }

    fn controls(&mut self, mut input: Input) {
        // The simulation clock must never jump to the display frame number.
        input.frame_no = self.game.frame_no;
        input.keyboard.merge_edges(&self.keyboard);
        self.keyboard = input.apply(&mut self.game);
    }

    fn step(&mut self) {
        let game = &mut self.game;
        game.frame_no += 1;
        game.poll_assets();
        game.step_play(STEP as f32, &mut (), &self.keyboard, true);
        self.keyboard.clear_edges();
        game.update_close_state();
    }

    fn capture(&mut self) -> Publication {
        Publication::capture(&mut self.game, &mut self.source, None, true, None)
    }
}

fn pose(doc: &Document, r: Ref, key: Ustr) -> Option<Xform> {
    match doc.dom.get_by_ref(r)?.properties.get(&key)? {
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

struct Motion {
    part: Ref,
    key: Ustr,
    from: Xform,
    to: Xform,
}

/// Two adjacent poses, kept entirely on the presentation side.
#[derive(Default)]
pub struct Playback {
    receiver: SnapshotReceiver,
    keyboard: Option<PlayKeyboard>,
    moves: Vec<Motion>,
    cameras: Option<(Camera, Camera, Instant)>,
}

impl Playback {
    fn receive(&mut self, game: &mut Game, frame: Publication, at: Instant) {
        let PublishedFrame::Updated(update) = &frame.frame else {
            self.restore(game);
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
            game.log.clear();
            game.log_cleared = true;
            game.log_drained = 0;
        }
        self.restore(game);
        let last = game.cam.clone();
        let replace = update.snapshot.replaces_document();
        self.moves.clear();
        for (part, key) in update.snapshot.pose_changes() {
            if let Some(from) = pose(&game.doc, part, key) {
                self.moves.push(Motion {
                    part,
                    key,
                    from,
                    to: from,
                });
            }
        }
        if let Some(saved) = frame.apply_with_keep_old(game, &mut self.receiver, &mut (), initial) {
            game.play.as_mut().unwrap().saved_doc = Some(saved);
        }
        self.moves.retain_mut(|m| {
            let Some(to) = pose(&game.doc, m.part, m.key) else {
                return false;
            };
            m.to = to;
            m.from != to
        });
        self.cameras = (!replace).then(|| (last, game.cam.clone(), at));
    }

    fn restore(&mut self, game: &mut Game) {
        if let Some((_, latest, _)) = self.cameras.take() {
            game.cam = latest;
            for m in &self.moves {
                if m.key == "CFrame" {
                    game.doc.clear_visual_part_cframe(m.part);
                } else {
                    game.doc
                        .set_prop_live(m.part, m.key, Variant::CFrame(m.to.to_cframe()));
                }
            }
        }
    }

    pub fn draw_pose(&mut self, game: &mut Game) {
        let Some((old, new, at)) = &self.cameras else {
            return;
        };
        let alpha = (at.elapsed().as_secs_f64() / STEP).min(1.0) as f32;
        if alpha >= 1.0 {
            self.restore(game);
            return;
        }
        let camera = |cam: &Camera| Xform {
            pos: cam.pos,
            rot: Mat3::from_cols(cam.right(), cam.up(), -cam.forward()),
        };
        let xf = blend(camera(old), camera(new), alpha);
        game.cam.set_rotation(xf.rot);
        game.cam.pos = xf.pos;
        game.cam.pos_d = xf.pos.as_dvec3();
        game.cam.focus = old.focus.lerp(new.focus, alpha);
        game.cam.focus_d = game.cam.focus.as_dvec3();
        for m in &self.moves {
            let xf = blend(m.from, m.to, alpha);
            if m.key == "CFrame" {
                game.doc.set_visual_part_cframe(m.part, xf);
            } else {
                // Bones and animated joints drive skinning on the mirror.
                game.doc
                    .set_prop_live(m.part, m.key, Variant::CFrame(xf.to_cframe()));
            }
        }
    }
}

impl Playback {
    /// Hold one-shot key events between consecutive simulation publications.
    pub fn sample_keys(&mut self, game: &Game, ctx: &egui::Context) {
        let mut keyboard = PlayKeyboard::read(ctx, game.gui.focus.is_some(), true, false);
        if let Some(previous) = &self.keyboard {
            keyboard.merge_edges(previous);
        }
        self.keyboard = Some(keyboard);
    }

    fn input(&mut self, game: &mut Game) -> Input {
        let keyboard = self.keyboard.take().unwrap_or_else(PlayKeyboard::unfocused);
        Input::take(game, keyboard, preview_edits())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::time::{Duration, Instant};

    pub struct NativePlayback {
        frames: Receiver<(Publication, Instant)>,
        commands: Option<Sender<(Input, usize)>>,
        thread: Option<JoinHandle<()>>,
        playback: Playback,
        first: bool,
    }

    impl NativePlayback {
        pub fn start(game: &mut Game) -> Option<Self> {
            let (tx, frames) = mpsc::sync_channel(2);
            let (commands, rx) = mpsc::channel::<(Input, usize)>();
            let doc = Document::from_play_dom(game.doc.dom.clone(), game.doc.title.clone());
            let cam = game.cam.clone();
            let viewport = game.viewport_rect;
            let thread = thread::Builder::new()
                .name("preview-simulation".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let mut sim = Simulation::new(Game::new(None));
                    sim.game.doc = doc;
                    sim.game.cam = cam;
                    sim.game.viewport_rect = viewport;
                    sim.game.is_play_worker_game = true;
                    crate::preview::start(&mut sim.game, roblox_editor_core::doc::DocKind::Place);
                    if let Some(s) = sim.game.play.as_mut() {
                        s.map.dedicated_simulation = true;
                        s.discard_worker_saved_dom();
                    }
                    let period = Duration::from_secs_f64(STEP);
                    let mut due = Instant::now() + period;
                    // Two outstanding deltas let the simulation publish while
                    // the previous frame is being drawn. Never wait for a draw.
                    let mut available = 0;
                    if tx.send((sim.capture(), Instant::now())).is_err() {
                        return;
                    }
                    while sim.game.is_playing() {
                        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                            Ok((input, consumed)) => {
                                sim.controls(input);
                                available += consumed;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                sim.step();
                                if available > 0 {
                                    if tx.send((sim.capture(), Instant::now())).is_err() {
                                        break;
                                    }
                                    available -= 1;
                                }
                                due += period;
                                let budget =
                                    Duration::from_secs_f32(roblox_editor_core::mech::MAX_FRAME_DT);
                                if due.elapsed() > budget {
                                    due = Instant::now();
                                }
                            }
                        }
                    }
                    sim.game.stop_play_now(&mut ());
                })
                .ok()?;
            let mut playback = Playback::default();
            let (initial, at) = frames.recv().ok()?;
            playback.receive(game, initial, at);
            game.is_playing().then_some(Self {
                frames,
                commands: Some(commands),
                thread: Some(thread),
                first: true,
                playback,
            })
        }

        pub fn frame(&mut self, game: &mut Game, ctx: &egui::Context) {
            let mut consumed = if std::mem::take(&mut self.first) {
                2
            } else {
                0
            };
            loop {
                match self.frames.try_recv() {
                    Ok((frame, at)) => {
                        self.playback.receive(game, frame, at);
                        consumed += 1;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        game.stop_play_now(&mut ());
                        return;
                    }
                }
            }
            if game.is_playing() {
                self.playback.sample_keys(game, ctx);
                if consumed > 0 {
                    let input = self.playback.input(game);
                    let _ = self.commands.as_ref().unwrap().send((input, consumed));
                }
                self.playback.draw_pose(game);
            }
        }
    }

    impl Drop for NativePlayback {
        fn drop(&mut self) {
            self.commands.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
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

    pub fn start(&mut self) -> Result<Vec<u8>, String> {
        self.source = SnapshotSources::default();
        self.keyboard = PlayKeyboard::unfocused();
        crate::preview::start(&mut self.game, roblox_editor_core::doc::DocKind::Place);
        if !self.game.is_playing() {
            return Err("Could not start the simulation".into());
        }
        self.game.play.as_mut().unwrap().map.dedicated_simulation = true;
        self.publish()
    }

    pub fn accept(&mut self, bytes: &[u8]) -> Result<(), String> {
        let input: Input = rmp_serde::from_slice(bytes).map_err(|e| e.to_string())?;
        self.controls(input);
        Ok(())
    }

    pub fn tick(&mut self, publish: bool) -> Result<Vec<u8>, String> {
        self.step();
        if publish || !self.game.is_playing() {
            self.publish()
        } else {
            Ok(Vec::new())
        }
    }

    fn publish(&mut self) -> Result<Vec<u8>, String> {
        let _scope = roblox_editor_core::bench::scope("encode");
        rmp_serde::to_vec(&self.capture()).map_err(|e| e.to_string())
    }
}

#[cfg(target_arch = "wasm32")]
impl Playback {
    pub fn apply(&mut self, game: &mut Game, bytes: &[u8]) -> Result<(), String> {
        let frame = rmp_serde::from_slice(bytes).map_err(|e| e.to_string())?;
        self.receive(game, frame, Instant::now());
        Ok(())
    }

    pub fn controls(&mut self, game: &mut Game) -> Result<Vec<u8>, String> {
        rmp_serde::to_vec(&self.input(game)).map_err(|e| e.to_string())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use glam::Vec3;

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
        assert!(mid
            .rot
            .abs_diff_eq(Mat3::from_rotation_y(std::f32::consts::FRAC_PI_4), 1e-5));
    }

    #[test]
    fn simulation_runs_through_a_display_stall_and_can_stop_with_a_frame_pending() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        let mut player = NativePlayback::start(&mut game).unwrap();
        let ctx = egui::Context::default();
        let start = game.play.as_ref().unwrap().time;
        // No draw and no credits. The next delta must cover multiple steps.
        std::thread::sleep(std::time::Duration::from_millis(150));
        player.frame(&mut game, &ctx);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while game.play.as_ref().unwrap().time == start {
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            player.frame(&mut game, &ctx);
        }
        assert!(game.play.as_ref().unwrap().time - start >= STEP * 2.0);
        drop(player);
        game.stop_play(&mut ());
        assert!(game.doc.workspace().is_some());
    }
}
