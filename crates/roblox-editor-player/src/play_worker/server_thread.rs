//! The preview's server on a thread of its own: a server script that keeps its
//! VM busy delays the server alone. The player's client is the guest of a
//! networked Play (play_network.rs) over an in-process link, so it steps its
//! own character (play_guest_character.rs) at the display's rate.
use super::*;
use crate::play::network::{Guest, Network};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Off: `ROBLOX_EDITOR_SERVER_THREAD=1` turns it on. Where the player's character
/// touches a body the server steps, the two loops differ (an NPC that walks into it
/// pushes it 5 studs/s here, 1.7 on one thread), and no Studio recording says which
/// is right; a remote's answer can also come a frame later.
const DEFAULT: bool = false;
/// How long the player's join may take before Play goes back to one thread.
/// Ours: the first publication of a large place is the longest part.
const JOIN_LIMIT: Duration = Duration::from_secs(60);

/// Without a frame for this long (a hidden window), the client only takes in
/// what its server sends. Ours: longer than a frame of a 15 Hz display.
const IDLE: Duration = Duration::from_millis(100);

/// Whether `game` plays with its server on another thread. A replay
/// (`--fixed-dt`) needs one order of steps, and Server Authority's rollback
/// pairs the two sides' steps: both keep one thread.
pub(super) fn wanted(game: &Game) -> bool {
    let on = match std::env::var("ROBLOX_EDITOR_SERVER_THREAD").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => DEFAULT,
    };
    on && game.fixed_dt.is_none()
        && !roblox_editor_core::sim_clock::on()
        && !roblox_editor_core::authority::effective(&game.doc).server
}

/// The server's thread, joined when dropped.
struct Server {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker_game() -> Game {
    let mut game = Game::new(None);
    game.is_play_worker_game = true;
    game
}

/// Steps the server at its own rate until it is dropped. Its Output lines go
/// to `output`.
fn serve(doc: Document, mut net: Network, output: Sender<Vec<LogLine>>) -> std::io::Result<Server> {
    let quit = Arc::new(AtomicBool::new(false));
    let stopped = quit.clone();
    let thread = thread::Builder::new().name("play-server".into()).stack_size(8 * 1024 * 1024).spawn(move || {
        let mut game = worker_game();
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        game.doc = doc;
        let ctx = egui::Context::default();
        let period = Duration::from_secs_f64(STEP);
        let budget = Duration::from_secs_f32(roblox_editor_core::mech::MAX_FRAME_DT);
        let mut due = Instant::now();
        while !stopped.load(Ordering::Acquire) {
            game.poll_assets();
            game.frame_no += 1;
            let ticked = net.tick(&mut game, &mut (), &ctx, STEP as f32, false);
            if let Err(e) = &ticked {
                game.error(format!("Play server: {e}"));
            }
            game.update_close_state();
            if !game.log.is_empty() {
                let _ = output.send(std::mem::take(&mut game.log));
            }
            if ticked.is_err() {
                break;
            }
            due += period;
            if due.elapsed() > budget {
                due = Instant::now();
            }
            thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        game.stop_play_now(&mut ());
    })?;
    Ok(Server { quit, thread: Some(thread) })
}

/// Waits for the server's first publication and the player's own scripts.
fn join(sim: &mut Simulation, guest: &mut Guest) -> Result<(), String> {
    let begin = Instant::now();
    while !sim.game.is_playing() {
        if begin.elapsed() > JOIN_LIMIT {
            return Err("the server did not answer".into());
        }
        guest.render(&mut sim.game, 0.0)?;
        if sim.game.is_playing() {
            return guest.step(&mut sim.game, &sim.keyboard, 0.0);
        }
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

pub(super) fn start(game: &mut Game) -> Option<NativePlayback> {
    let (tx, frames) = mpsc::sync_channel(1);
    let (commands, rx) = mpsc::channel::<(Input, u32, f32)>();
    let mut doc = Document::from_play_dom(game.doc.dom.clone(), game.doc.title.clone());
    doc.cloud.clone_from(&game.doc.cloud);
    let cam = game.cam.clone();
    let viewport = game.viewport_rect;
    let reflections = game.supports_surface_reflections();
    let planar = game.supports_planar_reflections();
    let thread = thread::Builder::new()
        .name("preview-client".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let (host, mut guest) = Network::local();
            let (output, heard) = mpsc::channel();
            let Ok(server) = serve(doc, host, output) else { return };
            let mut sim = Simulation::new(worker_game());
            sim.game.cam = cam;
            sim.game.viewport_rect = viewport;
            sim.game.worker_surface_reflections = reflections;
            sim.game.worker_planar_reflections = planar;
            if join(&mut sim, &mut guest).is_err() {
                return;
            }
            if let Some(s) = sim.game.play.as_mut() {
                s.map.dedicated_simulation = true;
                s.discard_worker_saved_dom();
            }
            if tx.send((sim.capture(), Instant::now())).is_err() {
                return;
            }
            // As the one-thread loop: a frame's drawing half, its
            // publication, then its simulation while that is drawn.
            loop {
                let (input, number, dt) = match rx.recv_timeout(IDLE) {
                    Ok(asked) => asked,
                    Err(mpsc::RecvTimeoutError::Timeout) if guest.keep_up(&mut sim.game).is_ok() => continue,
                    Err(_) => break,
                };
                sim.controls(input, number);
                sim.game.frame_no += 1;
                sim.game.poll_assets();
                let mut alive = guest.render(&mut sim.game, dt);
                sim.game.log.extend(heard.try_iter().flatten());
                if !sim.game.is_playing() || tx.send((sim.capture(), Instant::now())).is_err() {
                    break;
                }
                alive = alive.and_then(|()| guest.step(&mut sim.game, &sim.keyboard, dt));
                sim.game.update_close_state();
                sim.applied = sim.taken;
                sim.keyboard.clear_edges();
                if alive.is_err() || !sim.game.is_playing() {
                    break;
                }
            }
            drop(guest);
            drop(server);
            sim.game.stop_play_now(&mut ());
        })
        .ok()?;
    NativePlayback::receive_first(game, frames, commands, thread, Playback::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn replays_and_server_authority_keep_one_thread() {
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        assert_eq!(wanted(&game), DEFAULT);
        game.fixed_dt = Some(1.0 / 60.0);
        assert!(!wanted(&game));
        game.fixed_dt = None;
        let ws = game.doc.workspace().unwrap();
        game.doc.set_prop_live(ws, rbx_dom_weak::ustr("AuthorityMode"), Variant::Enum(rbx_dom_weak::types::Enum::from_u32(0)));
        assert!(roblox_editor_core::authority::effective(&game.doc).server);
        assert!(!wanted(&game));
    }

    fn root(game: &Game) -> Option<Vec3> {
        let players = game.doc.find_child(game.doc.dom.root_ref(), "Players")?;
        let player = game.doc.find_child(players, "Player")?;
        let Variant::Ref(model) = game.doc.prop(player, "Character")? else { return None };
        Some(pose(&game.doc, game.doc.find_named(model, "HumanoidRootPart")?)?.pos)
    }

    /// A number attribute of the Workspace the player sees.
    fn count(game: &Game, name: &str) -> f64 {
        let Some(Variant::Attributes(all)) = game.doc.workspace().and_then(|ws| game.doc.prop(ws, "Attributes")) else { return 0.0 };
        match all.get(name) {
            Some(Variant::Float64(v)) => *v,
            _ => 0.0,
        }
    }

    /// One server step takes seconds: the player walks on during it. The
    /// client's steps are counted between the ends of two server steps, each
    /// longer than the last: however slowly a loaded computer steps the
    /// client, some server step is long enough to hold many of its steps,
    /// while a client held by its server gets one or two in any of them.
    #[test]
    fn a_busy_server_does_not_hold_the_players_character() {
        const STEPS: f64 = 30.0;
        let mut game = Game::new(None);
        game.doc = Document::new_place();
        let mut script = |service: &str, folder: Option<&str>, class: &str, source: &str| {
            let service = game.doc.find_child(game.doc.dom.root_ref(), service).unwrap();
            let parent = folder.map_or(service, |f| game.doc.find_child(service, f).unwrap());
            game.doc.dom.insert(parent, rbx_dom_weak::InstanceBuilder::new(class).with_name("Counts").with_property("Source", source));
        };
        script(
            "ServerScriptService",
            None,
            "Script",
            "game.Players.PlayerAdded:Wait().CharacterAdded:Wait() task.wait(1)
             local n = 0
             while true do
                 n += 1
                 local t = os.clock() while os.clock() - t < math.min(n, 8) do end
                 workspace:SetAttribute('Busy', n) task.wait()
             end",
        );
        script(
            "StarterPlayer",
            Some("StarterPlayerScripts"),
            "LocalScript",
            "local n = 0 game:GetService('RunService').Heartbeat:Connect(function() n += 1 workspace:SetAttribute('Steps', n) end)",
        );
        let mut player = start(&mut game).unwrap();
        let ctx = egui::Context::default();
        let mut frame = |game: &mut Game| {
            player.frame(game, &ctx, STEP as f32);
            assert!(game.is_playing());
            thread::sleep(Duration::from_millis(16));
            root(game)
        };
        let begin = Instant::now();
        let mut standing = 0.0;
        while count(&game, "Busy") < 1.0 || root(&game).is_none() || count(&game, "Steps") < standing + STEPS {
            assert!(begin.elapsed() < Duration::from_secs(120), "no busy server");
            let was = root(&game);
            let at = frame(&mut game);
            // (until it has landed)
            if was.zip(at).is_none_or(|(a, b)| (a.y - b.y).abs() > 1e-3) {
                standing = count(&game, "Steps");
            }
        }
        let key = egui::Event::Key { key: egui::Key::W, physical_key: Some(egui::Key::W), pressed: true, repeat: false, modifiers: Default::default() };
        game.phys.ingest_events(&[key]);
        let walk = Instant::now();
        // Where the server step that runs now began: the client's steps, the
        // place, the time, and the longest it stood still since.
        let mut from: Option<(f64, glam::Vec3, Instant, glam::Vec3, Instant, Duration)> = None;
        let mut why = String::new();
        loop {
            assert!(walk.elapsed() < Duration::from_secs(120), "held by its server: {why}");
            let busy = count(&game, "Busy");
            let at = frame(&mut game).unwrap();
            let steps = count(&game, "Steps");
            let now = Instant::now();
            if count(&game, "Busy") == busy {
                if let Some((_, _, _, last, moved, still)) = from.as_mut() {
                    if at.distance(*last) > 0.01 {
                        *still = (*still).max(moved.elapsed());
                        (*last, *moved) = (at, now);
                    }
                }
                continue;
            }
            if let Some((steps0, at0, began, _, moved, still)) = from {
                let (steps, walked, took) = (steps - steps0, at.distance(at0), now - began);
                let still: Duration = still.max(now - moved);
                let due = 0.8 * steps as f32 * STEP as f32 * 16.0;
                if steps >= STEPS && walked > due && still < took / 2 {
                    break;
                }
                why = format!("{steps} steps, {walked} of {due} studs, still for {still:?} in a server step of {took:?}");
            }
            from = Some((steps, at, now, at, now, Duration::ZERO));
        }
        // A window that draws nothing: the server's publications do not pile up.
        let time = game.play.as_ref().unwrap().time;
        thread::sleep(Duration::from_millis(500));
        player.frame(&mut game, &ctx, STEP as f32);
        assert!(game.is_playing() && game.play.as_ref().unwrap().time >= time);
        drop(player);
        game.stop_play(&mut ());
        assert!(game.doc.workspace().is_some());
    }
}
