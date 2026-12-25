//! Native networked Play. A host slot keeps the filtered replica and runs
//! character physics. The peer runs the actual client VM and viewport.
//! The transport is opt-in. Local Play never creates a socket or codec.
use super::guest_character as character;
use super::*;
use crate::play_link::{Link, Listener};
use roblox_editor_engine::anim_replicate::{collect_client_tracks, ClientTrackSnap, SLOTS};
use roblox_editor_engine::runtime::RemoteMsg;
use roblox_editor_engine::stream_sight::{self, View};
use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[path = "play_network_bodies.rs"]
mod bodies;
#[path = "play_network_input.rs"]
pub(super) mod input;
#[path = "play_network_prediction.rs"]
mod sync;
#[path = "play_network_streams.rs"]
mod streams;
#[path = "play_network_simulation.rs"]
mod simulation;
#[path = "play_network_shown.rs"]
mod shown;
#[path = "play_network_sounds.rs"]
mod sounds;
#[path = "play_wire.rs"]
pub(super) mod wire;
use wire::{decode, decode_update, encode, encode_update, Call, CallKind, Motion, ToHost, Update};

pub(crate) enum Network {
    Host(Accept, Vec<Peer>),
    Guest(Guest),
}

/// Where a host's guests come from.
pub(crate) enum Accept {
    Quic(Listener),
    /// This process's own player, once.
    Local(std::cell::Cell<Option<Link>>),
}

impl Accept {
    fn accept(&self) -> Option<Link> {
        match self {
            Accept::Quic(l) => l.accept(),
            Accept::Local(l) => l.take(),
        }
    }
}

pub(crate) struct Peer {
    character: character::Host,
    simulation: simulation::Host,
    next_ping: f64,
    id: u64,
    bodies: bodies::Host,
    link: Link,
    publisher: wire::Publisher,
    targets: sync::Targets,
    sent_fields: HashMap<Ref, usize>,
    joined: bool,
    /// It said that it finished loading, not yet told to the server's game.
    loaded: bool,
    invokes: HashSet<u64>,
    streams: Vec<(u64, Arc<AtomicBool>)>,
    /// It was told that it is kicked.
    kicked: bool,
    clock: f64,
}

pub(crate) struct Guest {
    simulation: simulation::Guest,
    shown: shown::Shown,
    link: Link,
    bodies: bodies::Guest,
    terrain: wire::TerrainMirror,
    movement: Option<[f32; 3]>,
    tracks: Option<(Ref, Vec<ClientTrackSnap>)>,
    camera_subject: Option<Ref>,
    targets: sync::Targets,
    streams: streams::Requests,
    memory_check_at: f64,
    low_memory: bool,
    /// The camera last told to the host, and when the next may go.
    view: Option<View>,
    view_at: f64,
}

impl Network {
    pub fn host(addr: SocketAddr, invite_file: &std::path::Path) -> Result<Self, String> {
        use std::io::Write;
        let listener = Listener::bind(addr)?;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(invite_file)
            .map_err(|e| format!("Create a new Play invite file: {e}"))?;
        writeln!(file, "{}", listener.invite()).map_err(|e| e.to_string())?;
        eprintln!("Play server listening on {}", listener.addr());
        Ok(Self::Host(Accept::Quic(listener), Vec::new()))
    }

    #[cfg(test)]
    pub fn addr(&self) -> Option<SocketAddr> {
        match self {
            Network::Host(Accept::Quic(l), _) => Some(l.addr()),
            _ => None,
        }
    }

    pub fn connect(addr: SocketAddr, invite: &str) -> Result<Self, String> {
        Ok(Self::Guest(Guest::new(Link::connect(addr, invite.trim())?)))
    }

    /// A server for this process's own player, and that player's client: each
    /// runs on its own thread.
    pub fn local() -> (Self, Guest) {
        let (a, b) = Link::pair();
        (Self::Host(Accept::Local(std::cell::Cell::new(Some(a))), Vec::new()), Guest::new(b))
    }

    pub fn tick(
        &mut self,
        game: &mut Game,
        host: &mut dyn GameHost,
        ctx: &egui::Context,
        dt: f32,
        shift: bool,
    ) -> Result<(), String> {
        match self {
            Network::Host(listener, peers) => {
                if game.play.is_none() {
                    game.start_play_multi(0, host, false, None);
                    if game.play.is_none() {
                        return Err("Unable to start Play server".into());
                    }
                }
                // Slot numbers shift on disconnect. Resolve by session ID,
                // never by a user ID or player supplied by a client.
                if let Some(link) = listener.accept() {
                    let joins = match listener {
                        Accept::Quic(_) => super::Joins::Guest,
                        Accept::Local(_) => super::Joins::Own,
                    };
                    if let Some(slot) = game.add_play_slot(host, joins) {
                        let id = game.play.as_ref().unwrap().client_ids[slot];
                        peers.push(Peer {
                            next_ping: 0.0,
                            character: Default::default(),
                            simulation: Default::default(),
                            id,
                            link,
                            bodies: Default::default(),
                            publisher: Default::default(),
                            targets: Default::default(),
                            sent_fields: HashMap::new(),
                            joined: false,
                            loaded: false,
                            invokes: HashSet::new(),
                            streams: Vec::new(),
                            kicked: false,
                            clock: 0.0,
                        });
                    }
                }
                for publish in [false, true] {
                    if publish {
                        game.play_tick(ctx, dt, host, true, shift);
                    }
                    if !peers.is_empty() {
                        game.wait_for_play_physics();
                    }
                    peers.retain_mut(|peer| {
                        let Some(slot) = game
                            .play
                            .as_ref()
                            .and_then(|p| p.client_ids.iter().position(|&id| id == peer.id))
                        else {
                            if let Some(s) = game.play.as_mut() {
                                peer.bodies.release(s);
                            }
                            return false;
                        };
                        game.server_front();
                        game.swap_client(slot);
                        let result = if publish {
                            peer.character.assign(game);
                            let schemas = input::schemas(game, &mut peer.sent_fields);
                            let ack = peer.targets.capture(game);
                            peer.publish(game.play.as_mut().unwrap(), schemas, ack)
                        } else {
                            peer.receive(game.play.as_mut().unwrap()).map(|requests| {
                                if std::mem::take(&mut peer.loaded) {
                                    game.player_connected();
                                }
                                for request in requests {
                                    peer.character.serve(game, request);
                                }
                            })
                        };
                        game.shown_front();
                        if let Err(e) = result {
                            game.info(format!("Play peer {} left ({e})", peer.id));
                            if let Some(s) = game.play.as_mut() {
                                peer.bodies.release(s);
                            }
                            game.remove_play_client(slot, host);
                            return false;
                        }
                        true
                    });
                }
                Ok(())
            }
            Network::Guest(guest) => {
                let keyboard = PlayKeyboard::read(ctx, game.gui.focus.is_some(), true, shift);
                guest.tick(game, host, &keyboard, dt)
            }
        }
    }
}

fn send_update(link: &Link, mut update: Update) -> Result<(), String> {
    // Unreliable signals bypass the ordered stream. The initial snapshot
    // always travels reliably, before peers can address its instances.
    if update.welcome.is_none() {
        for call in update.calls.extract_if(.., |c| matches!(c.kind, CallKind::Unreliable)) {
            let frame = Update {
                clock: update.clock,
                clocks: vec![],
                simulation: None,
                lifecycle: vec![],
                bodies: vec![],
                character: None,
                chat: vec![],
                sounds: vec![],
                kicked: None,
                ack: None,
                welcome: None,
                rtt: None,
                persistent_loaded: false,
                changes: vec![],
                calls: vec![call],
                scripts: vec![],
                streamed: vec![],
                schemas: vec![],
            };
            link.send(encode_update(frame)?, true)?;
        }
        if !update.persistent_loaded
            && update.rtt.is_none()
            && update.simulation.is_none()
            && update.lifecycle.is_empty()
            && update.bodies.is_empty()
            && update.character.is_none()
            && update.chat.is_empty()
            && update.sounds.is_empty()
            && update.kicked.is_none()
            && update.ack.is_none()
            && update.changes.is_empty()
            && update.calls.is_empty()
            && update.scripts.is_empty()
            && update.streamed.is_empty()
            && update.schemas.is_empty()
        {
            return Ok(());
        }
    }
    link.send(encode_update(update)?, false)
}

/// These engine requests use the event queue but have no RemoteEvent
/// instance. The host identifies the player from its authenticated slot.
fn gui_request(class: &str, args: &[roblox_editor_engine::runtime::Xfer]) -> bool {
    use roblox_editor_engine::runtime::{domains::gui_input, Xfer};
    if !gui_input::is_engine_msg(args) {
        return false;
    }
    match (class, args) {
        ("ProximityPrompt", [_, Xfer::Str(event)]) => matches!(
            event.as_ref(),
            b"Triggered" | b"TriggerEnded" | b"PromptButtonHoldBegan" | b"PromptButtonHoldEnded"
        ),
        ("Dialog", [_, Xfer::Str(event), Xfer::Bool(_)]) => event.as_ref() == b"SetDialogInUse",
        _ => false,
    }
}

impl Peer {
    fn publish(
        &mut self,
        s: &mut PlaySession,
        schemas: input::Schemas,
        ack: Option<sync::Ack>,
    ) -> Result<(), String> {
        let Some(&player) = s.map.s2c.get(&s.player) else {
            return Ok(());
        };
        if s.join_pending.is_some() {
            return Ok(());
        }
        // Only the host samples the connection. Both VMs read the same
        // RTT, including any configured asymmetric test delay exactly once.
        let rtt = if s.time >= self.next_ping {
            self.next_ping = s.time + mech::PLAYER_PING_INTERVAL_S;
            let server = s.server.as_mut().and_then(|side| side.world.as_mut())
                .ok_or("missing server")?;
            let seconds = (server.network_ping + self.link.rtt().as_secs_f64()) as f32;
            (server.player_pings.insert(s.player, seconds) != Some(seconds)).then_some(seconds)
        } else {
            None
        };
        let simulation = self.simulation.capture(s);
        let doc = s.other_doc.as_mut().ok_or("missing player replica")?;
        let w = s
            .client
            .as_mut()
            .and_then(|c| c.world.as_mut())
            .ok_or("missing player world")?;
        let proxy = w.play_peer.as_mut().ok_or("missing player link")?;
        s.map.retain_published(|id| self.publisher.published(id));
        let mut changes = self.publisher.collect(
            doc,
            std::mem::take(&mut proxy.attributes),
            &proxy.authored_poses,
            |id| s.map.parked_generation(id),
        );
        proxy.authored_poses.clear();
        wire::insert_events(&mut changes, std::mem::take(&mut proxy.sound_events));
        let departures = s.map.take_departures();
        if self.joined {
            changes.extend(departures.into_iter().map(wire::Change::Departure));
        }
        let welcome = (!self.joined).then(|| (doc.title.clone(), player));
        self.joined = true;
        let calls = proxy
            .calls
            .drain(..)
            .filter_map(|m| Call::from_vm(m, &s.map.s2c))
            .collect::<Vec<_>>();
        for c in &calls {
            if let CallKind::Invoke(id) = c.kind {
                self.invokes.insert(id);
            }
        }
        let streamed = self
            .streams
            .extract_if(.., |(_, done)| done.load(Ordering::Acquire))
            .map(|(id, _)| id)
            .collect();
        let scripts = std::mem::take(&mut proxy.scripts);
        let lifecycle = std::mem::take(&mut proxy.lifecycle);
        let persistent_loaded = std::mem::take(&mut proxy.persistent_loaded);
        let bodies = self.bodies.publish(s, &mut changes);
        let character = self.character.publish(s, &mut changes);
        let sounds = sounds::publish(s, welcome.is_none());
        let kicked = s.game.kicked.clone().filter(|_| !std::mem::replace(&mut self.kicked, s.game.kicked.is_some()));
        let clock = [std::mem::replace(&mut self.clock, s.time), s.time];
        let clocks = self.character.clocks(s);
        send_update(
            &self.link,
            Update {
                clock,
                clocks,
                simulation,
                lifecycle,
                bodies,
                character,
                chat: std::mem::take(&mut self.character.said),
                sounds,
                kicked,
                ack,
                welcome,
                rtt,
                persistent_loaded,
                changes,
                scripts,
                calls,
                streamed,
                schemas,
            },
        )
    }

    /// The guest's packets; what it asks of the server is for the caller.
    fn receive(&mut self, s: &mut PlaySession) -> Result<Vec<character::Request>, String> {
        let mut requests = Vec::new();
        let mut bytes = 0;
        for _ in 0..32 {
            let Some(data) = self.link.recv()? else { break };
            if !self.joined || data.len() > 1024 * 1024 {
                return Err("invalid client packet".into());
            }
            bytes += data.len();
            let w = s
                .client
                .as_mut()
                .and_then(|c| c.world.as_mut())
                .ok_or("missing player world")?;
            let doc = s.other_doc.as_ref().ok_or("missing client replica")?;
            match decode::<ToHost>(&data)? {
                ToHost::Collected(ids) => s.map.release_parked(&ids),
                ToHost::Character(frame) => self.character.receive(s, frame)?,
                ToHost::Request(request) => requests.push(request),
                ToHost::TouchInterest(ids) => {
                    // A guest can request overlap tests for visible objects.
                    // Contact pairs and begin/end decisions only come from the solver.
                    for id in ids {
                        if s.map.c2s.contains_key(&id) && doc.dom.get_by_ref(id).is_some_and(|i| {
                            i.class == "Humanoid" || doc::is_a(&i.class, "BasePart")
                        }) {
                            w.note_touch_interest(id, "Touched");
                        }
                    }
                }
                ToHost::MemoryPressure(low) => s.map.set_guest_pressure(low),
                ToHost::Loaded => self.loaded = true,
                ToHost::View(view) => s.map.set_view(view),
                ToHost::Tracks(animator, tracks) => {
                    if s.authority.server {
                        continue;
                    }
                    if !valid_tracks(&tracks) {
                        return Err("invalid animation slot update".into());
                    }
                    w.play_peer.as_mut().ok_or("missing peer")?.tracks = Some((animator, tracks));
                }
                ToHost::Simulated(states) => self.bodies.receive(s, states)?,
                ToHost::Predict(ids) => self.targets.subscribe(ids, s)?,
                ToHost::Input(frame) => {
                    if s.authority.server {
                        input::queue(w.play_peer.as_mut().ok_or("missing peer")?, frame);
                    }
                }
                ToHost::Bodies(commands) => {
                    if s.authority.server {
                        continue;
                    }
                    let server = s
                        .server
                        .as_ref()
                        .and_then(|c| c.world.as_ref())
                        .ok_or("missing server")?;
                    for (id, motion) in commands {
                        let Some(&part) = s.map.c2s.get(&id) else { continue };
                        if self.bodies.holds(part)
                            || s.player.is_none()
                            || !s.physics.loose_members(part).is_some_and(|parts| {
                                parts.iter().any(|r| server.network_owners.owner(*r) == s.player)
                            })
                        {
                            continue;
                        }
                        match motion {
                            Motion::Pose(x)
                                if x.pos.is_finite()
                                    && x.rot.is_finite()
                                    && (x.rot.determinant() - 1.).abs() < 0.01
                                    && (x.rot.transpose() * x.rot).abs_diff_eq(glam::Mat3::IDENTITY, 0.01) =>
                            {
                                s.physics.set_loose_root_pose(part, &x.orthonormalized());
                            }
                            Motion::Linear(v) if v.is_finite() => s.physics.set_velocity(part, v),
                            Motion::Angular(v, add) if v.is_finite() => s.physics.set_spin(part, v, add),
                            _ => return Err("invalid body motion".into()),
                        }
                    }
                }
                ToHost::Movement(dir, jump) => {
                    if s.authority.server {
                        continue;
                    }
                    let dir = Vec3::from_array(dir);
                    if !dir.is_finite() {
                        return Err("invalid movement".into());
                    }
                    w.play_peer.as_mut().ok_or("missing peer")?.direction = dir.clamp_length_max(1.0);
                    s.game.jump |= jump;
                }
                ToHost::CancelStream(id) => {
                    // IDs are scoped to this peer. A late cancellation can
                    // race a completion already travelling in the other direction.
                    if let Some((_, done)) = self.streams.iter().find(|(pending, _)| *pending == id) {
                        done.store(true, Ordering::Release);
                    }
                }
                ToHost::Stream(id, pos) => {
                    let position = Vec3::from_array(pos);
                    if !position.is_finite() || self.streams.len() >= streams::WINDOW {
                        return Err("invalid stream request".into());
                    }
                    let complete = Arc::new(AtomicBool::new(false));
                    self.streams.push((id, complete.clone()));
                    let server = s
                        .server
                        .as_mut()
                        .and_then(|c| c.world.as_mut())
                        .ok_or("missing server")?;
                    server.stream_requests.push(replicate::StreamRequest {
                        player: s.player,
                        position,
                        complete,
                    });
                }
                ToHost::Calls(calls) => {
                    for call in calls {
                        let class = doc.dom.get_by_ref(call.inst).map(|i| i.class.as_str()).unwrap_or("");
                        let kind = match call.kind {
                            CallKind::Event if class == "RemoteEvent" || gui_request(class, &call.args) => {
                                RemoteKind::Event
                            }
                            CallKind::Unreliable if class == "UnreliableRemoteEvent" => {
                                if !roblox_editor_engine::runtime::remote_xfer::check_unreliable_send(
                                    w, None, &call.args,
                                ) {
                                    continue;
                                }
                                RemoteKind::UnreliableEvent
                            }
                            CallKind::Invoke(id) if class == "RemoteFunction" => RemoteKind::Invoke(id),
                            CallKind::Reply(id, ok) if self.invokes.remove(&id) => RemoteKind::Reply(id, ok),
                            CallKind::Tool(on) if class == "Tool" => {
                                RemoteKind::ToolEvent(if on { "Activated" } else { "Deactivated" })
                            }
                            CallKind::Grip if class == "Tool" => RemoteKind::ToolGrip,
                            // An instance may have left the interest set in flight.
                            _ => continue,
                        };
                        w.outbox.push(RemoteMsg {
                            inst: call.inst,
                            target: None,
                            kind,
                            args: call.args,
                        });
                    }
                }
            }
            if bytes >= 1024 * 1024 {
                break;
            }
        }
        Ok(requests)
    }
}

fn valid_tracks(tracks: &[ClientTrackSnap]) -> bool {
    tracks.len() <= SLOTS && tracks.iter().enumerate().all(|(i, t)| {
        t.track.is_some() && !tracks[..i].iter().any(|prior| prior.track == t.track)
            && !t.id.is_empty() && t.id.len() <= 4096
            && t.time.is_finite() && t.speed.is_finite()
            && t.fade.is_finite() && t.target.is_finite()
            && matches!(t.priority, 0..=6 | 1000)
            && t.play_gen <= 0x00ff_ffff
    })
}

impl Guest {
    fn new(link: Link) -> Self {
        Self {
            simulation: Default::default(),
            shown: Default::default(),
            link,
            bodies: Default::default(),
            movement: None,
            terrain: Default::default(),
            tracks: None,
            targets: Default::default(),
            camera_subject: None,
            memory_check_at: 0.0,
            low_memory: false,
            view: None,
            view_at: 0.0,
            streams: streams::Requests::default(),
        }
    }

    /// The first half of a classic guest's frame: what the host sent and
    /// PreRender. The frame can be shown then; `step` does the rest of it.
    pub fn render(&mut self, game: &mut Game, dt: f32) -> Result<(), String> {
        self.arrive(game, dt)?;
        if game.play.is_some() {
            self.classic_render(game, dt)?;
        }
        Ok(())
    }

    /// Takes in what the host sent while no frame is drawn, so that it does
    /// not pile up in the link.
    pub fn keep_up(&mut self, game: &mut Game) -> Result<(), String> {
        self.arrive(game, 0.0)?;
        game.shown_front();
        Ok(())
    }

    pub fn step(&mut self, game: &mut Game, keyboard: &PlayKeyboard, dt: f32) -> Result<(), String> {
        self.classic_step(game, &mut (), keyboard, dt)
    }

    fn send_tracks(&mut self, game: &mut Game) -> Result<(), String> {
        let pair = game.play.as_ref().and_then(|s| {
            let doc = s.other_doc.as_ref()?;
            let local = *s.map.s2c.get(&s.player)?;
            let Variant::Ref(model) = doc.prop(local, "Character")? else { return None };
            let hum = doc.find_child(model, "Humanoid")?;
            let animator = doc.find_child(hum, "Animator")?;
            Some((animator, *s.map.c2s.get(&animator)?))
        });
        let Some((animator, wire)) = pair else {
            self.tracks = None;
            return Ok(());
        };
        let Some(tracks) = game.with_side(Side::Client, |rt, _, _| collect_client_tracks(&rt.lua, animator)) else {
            return Ok(());
        };
        // As in the in-process slot protocol, use the clock only on play
        // and restart. Each observer advances its own Animator in between.
        let same = self.tracks.as_ref().is_some_and(|(prev, old)| {
            *prev == wire && old.len() == tracks.len() && old.iter().zip(&tracks).all(|(a, b)| {
                a.track == b.track && a.id == b.id && a.play_gen == b.play_gen
                    && a.graph == b.graph
                    && a.speed == b.speed && a.target == b.target && a.fade == b.fade
                    && a.playing == b.playing && a.looped == b.looped && a.priority == b.priority
            })
        });
        if !same && valid_tracks(&tracks) {
            if !tracks.is_empty() || self.tracks.as_ref().is_some_and(|(r, t)| *r == wire && !t.is_empty()) {
                self.link.send(encode(&ToHost::Tracks(wire, tracks.clone()))?, false)?;
            }
            self.tracks = Some((wire, tracks));
        }
        Ok(())
    }

    fn join(game: &mut Game, mut mirror: Document, player: Ref) -> Result<(), String> {
        if !mirror.class_of(player).is_some_and(|c| c == "Player") {
            return Err("Missing joining player".into());
        }
        let scripts_running = roblox_editor_core::assets::ScriptsRunning::new();
        // (The host added the scripts: only it knows which are the place's.)
        *game.script_origin.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let (mut client, mut map) = replicate::initial_streamed_client(&mirror, player);
        let local = *map.s2c.get(&player).ok_or("Missing local player")?;
        let players = client
            .find_child(client.dom.root_ref(), "Players")
            .ok_or("Missing Players")?;
        client.set_prop_live(players, ustr("LocalPlayer"), Variant::Ref(local));
        map.joined = true;
        roblox_editor_engine::runtime::domains::services::populate_starting_tree(&mut client, Side::Client);
        let core = init_client_core_scripts(&mut client);
        // (Fixed until the first character: mech::CAMERA_TYPE_FIXED)
        if let Some(cam) = Game::doc_camera(&client) {
            client.set_prop_live(
                cam,
                ustr("CameraType"),
                Variant::Enum(rbx_dom_weak::types::Enum::from_u32(mech::CAMERA_TYPE_FIXED)),
            );
        }
        roblox_editor_engine::runtime::domains::services::set_keep_game_settings(game.keep_game_settings);
        let mut side = new_side(RunMode::Play, Side::Client, true, SignalMode::of(&client))?;
        let authority = roblox_editor_core::authority::effective(&mirror);
        let w = side.world.as_mut().unwrap();
        w.realtime = game.fixed_dt.is_none();
        w.groups = roblox_editor_core::collision_groups::shared_from_place(&mirror);
        w.authority = authority;
        // The host sends each script only once this player has joined there.
        w.client_joined = true;
        w.guest_touch_interest = Some(Vec::new());
        if !authority.server {
            w.guest_writes = Some(Default::default());
        }
        w.sim.fixed = authority.fixed_simulation;
        let physics = Physics::new(&mut mirror);
        let saved = std::mem::replace(&mut game.doc, mirror);
        let mut session = PlaySession::new(RunMode::Play, saved, game.cam.clone(), Vec::new());
        session._scripts_running = Some(scripts_running);
        session.client = Some(side);
        session.other_doc = Some(client);
        session.player = player;
        session.map = map;
        session.physics = PlayPhysics(Some(Box::new(physics)));
        session.authority = authority;
        session.showing = Side::Client;
        // It owns its character and steps it (play_guest_character.rs);
        // under Server Authority it predicts instead.
        if !authority.server {
            session.guest = Some(Box::default());
            session.preview.side = Some(Side::Client);
        }
        game.play = Some(session);
        game.with_side(Side::Client, |rt, _, map| {
            rt.bind_globals()
                .and_then(|_| roblox_editor_engine::runtime::domains::services::wrap_post_bind(&rt.lua))
                .map_err(|e| roblox_editor_engine::runtime::describe_error(&e))?;
            replicate::note_from_server(rt, &map.c2s.keys().copied().collect::<Vec<_>>());
            Ok::<_, String>(())
        })
        .ok_or("missing Play client")??;
        game.sync_view_size();
        if let Some(core) = core {
            match core {
                Ok((installed, note)) => {
                    game.info(note);
                    match game.with_side(Side::Client, |rt, _, _| rt.start_core_scripts(installed)) {
                        Some(Ok(())) => game.play.as_mut().unwrap().game.core_scripts_active = true,
                        Some(Err(e)) => game.error(format!("CoreScripts: {e}")),
                        None => {}
                    }
                }
                Err(e) => game.error(e),
            }
        }
        Ok(())
    }

    fn deliver(&mut self, game: &mut Game, mut frame: Update) -> Result<(), String> {
        let joining = frame.welcome.is_some();
        if let Some(s) = game.play.as_ref() {
            self.shown.arrived(s, &game.doc, &mut frame, self.simulation.motion());
        }
        let delta = if let Some((title, player)) = frame.welcome {
            if game.play.is_some() {
                return Err("Duplicate Play join".into());
            }
            let mirror = wire::bootstrap(title, frame.changes)?;
            Self::join(game, mirror, player)?;
            wire::Delta::default()
        } else {
            if game.play.is_none() {
                return Ok(());
            } // early unreliable datagram
            wire::apply(&mut game.doc, frame.changes, &mut self.terrain)?
        };
        if let Some(g) = game.play.as_mut().and_then(|s| s.guest.as_mut()) {
            frame.character.into_iter().for_each(|grant| g.receive(grant));
        }
        self.shown.hand_over(&game.doc, frame.bodies.iter().flat_map(bodies::Grant::given));
        self.bodies.deliver_with_mirror(game.play.as_mut().unwrap(), &game.doc, frame.bodies);
        sounds::announce(game.play.as_mut().unwrap(), &frame.sounds);
        let player = game.play.as_ref().unwrap().player;
        game.with_side(Side::Client, |rt, mirror, map| {
            if let Some(rtt) = frame.rtt.filter(|v| v.is_finite() && *v >= 0.0) {
                if let Some(mut w) = rt.world_mut() {
                    w.network_ping = f64::from(rtt);
                }
            }
            // Removing listeners must still be able to inspect the departing
            // instances. Added listeners need the new references and camera.
            let notify = |map: &RepMap, removing: bool| {
                for &(owner, signal, arg) in &frame.lifecycle {
                    if signal.removing() != removing {
                        continue;
                    }
                    if let (Some(&target), Some(&value)) = (map.s2c.get(&owner), map.s2c.get(&arg)) {
                        rt.fire(target, signal.name(), vec![rt.inst(value)]);
                        rt.dispatch();
                    }
                }
            };
            notify(map, true);
            // Unlink parked IDs before applying a deletion of their
            // previous parent in the same publication.
            if !delta.parked.is_empty() {
                map.guest_park(rt, &delta.park_roots, &delta.parked);
            }
            if !delta.ops.is_empty() {
                replicate::apply(mirror.unwrap(), rt, map, delta.ops);
                rt.settle_tool_arrivals();
            }
            for event in delta.departures {
                map.guest_departure(rt, mirror.unwrap(), event);
            }
            for (r, key) in delta.cleared {
                if let Some(&c) = map.s2c.get(&r) {
                    rt.clear_replicated_prop(c, &key);
                }
            }
            // Cameras are client-local. Match the normal first-spawn setup
            // and leave subsequent edits to CameraModule or the place.
            let subject = rt.world_mut().and_then(|w| {
                let doc = w.d();
                let cam = Game::doc_camera(doc)?;
                let local = *map.s2c.get(&player)?;
                let Variant::Ref(model) = doc.prop(local, "Character")? else {
                    return None;
                };
                Some((cam, doc.find_child(model, "Humanoid")?))
            });
            if let Some((cam, hum)) = subject {
                if self.camera_subject != Some(hum) {
                    // (the first character's Humanoid, then a new one for
                    // Attach, Track, Follow and Custom only, as play.rs's
                    // in-process client: REE loopback camera_respawn)
                    let first = self.camera_subject.is_none();
                    let follows = rt.world_mut().is_some_and(|w| {
                        matches!(roblox_editor_render::scene::enum_u32(w.d().prop(cam, "CameraType")), Some(1 | 3 | 4 | 5))
                    });
                    if first || follows {
                        rt.set(cam, "CameraSubject", rt.inst(hum));
                    }
                    if first {
                        rt.apply_prop(
                            cam,
                            "CameraType",
                            Variant::Enum(rbx_dom_weak::types::Enum::from_u32(mech::CAMERA_TYPE_CUSTOM)),
                        );
                    }
                    self.camera_subject = Some(hum);
                }
            }
            input::import(rt, map, frame.schemas);
            notify(map, false);
            for call in &mut frame.calls {
                map.cross_to_client(&mut call.args);
            }
            let remap = |r: Ref| map.s2c.get(&r).copied();
            for r in frame.scripts {
                if let Some(script) = remap(r) {
                    rt.start_collected(script);
                }
            }
            if joining {
                rt.finish_client_loading();
            }
            // ReplicatedFirst can connect in the same ordered update
            // that completes initial streaming. Its listener must see
            // the mapped persistent descendants, including on welcome.
            if frame.persistent_loaded {
                if let Some(ws) = rt.world_mut().and_then(|w| w.d().workspace()) {
                    rt.fire(ws, "PersistentLoaded", Vec::new());
                }
            }
            for call in &mut frame.calls {
                replicate::wire_xfer(&mut call.args);
                if let CallKind::Reply(id, ok) = call.kind {
                    rt.finish_invoke(id, ok, &call.args, &remap);
                    continue;
                }
                let Some(r) = remap(call.inst) else { continue };
                match call.kind {
                    CallKind::Event | CallKind::Unreliable => {
                        rt.deliver_event(r, "OnClientEvent", None, &call.args, &remap)
                    }
                    CallKind::Invoke(id) => rt.serve_client_invoke(r, id, &call.args, &remap),
                    _ => {}
                }
            }
            rt.dispatch();
        });
        if joining {
            self.link.send(encode(&ToHost::Loaded)?, false)?;
        }
        for said in frame.chat {
            game.hear(said);
        }
        if let Some(msg) = frame.kicked {
            game.guest_kicked(&msg);
        }
        for (sound, order) in frame.sounds {
            game.transport_sound(sound, order);
        }
        if let Some(sim) = frame.simulation {
            let own = self.camera_subject.and_then(|h| game.play.as_ref()?.map.c2s.get(&h).copied());
            self.simulation.receive(*sim, own);
        }
        if let Some(ack) = frame.ack {
            ack.reconcile(game);
        }
        Ok(())
    }

    fn tick(
        &mut self,
        game: &mut Game,
        host: &mut dyn GameHost,
        keyboard: &PlayKeyboard,
        dt: f32,
    ) -> Result<(), String> {
        self.arrive(game, dt)?;
        let Some(s) = game.play.as_ref() else { return Ok(()) };
        if s.authority.server {
            return self.authority_step(game, host, keyboard, dt);
        }
        self.classic_render(game, dt)?;
        self.classic_step(game, host, keyboard, dt)
    }

    /// Takes in what the host sent, and starts this frame.
    fn arrive(&mut self, game: &mut Game, dt: f32) -> Result<(), String> {
        game.server_front();
        for _ in 0..32 {
            let Some(buf) = self.link.recv()? else { break };
            let frame = decode_update(&buf)?;
            for id in &frame.streamed {
                self.streams.finish(*id);
            }
            self.deliver(game, frame)?;
        }
        let range = game.quality_profile().map_or(f32::INFINITY, |q| q.distance());
        let Some(s) = game.play.as_mut() else { return Ok(()) };
        self.simulation.publish_motion(game.doc.id);
        s.time += dt as f64;
        let moves = self.shown.show(s, &game.doc);
        if !moves.is_empty() {
            let delta = wire::apply(&mut game.doc, moves, &mut self.terrain)?;
            game.with_side(Side::Client, |rt, mirror, map| replicate::apply(mirror.unwrap(), rt, map, delta.ops));
        }
        let Some(s) = game.play.as_mut() else { return Ok(()) };
        self.bodies.prepare(s, &mut game.doc);
        if s.authority.streaming && s.time >= self.view_at {
            self.view_at = s.time + 0.1;
            let view = s.client.as_ref().and_then(|c| c.world.as_ref()).zip(s.other_doc.as_ref()).and_then(|(w, d)| {
                let me = *s.map.s2c.get(&s.player)?;
                let on = matches!(d.prop(me, "FrustumStreaming"), Some(Variant::Enum(m)) if matches!(m.to_u32(), 1 | 3));
                on.then(|| View::of(d, w.input.view_size, stream_sight::draw_range(range))).flatten()
            });
            let changed = match (&view, &self.view) {
                (Some(a), Some(b)) => a.moved(b),
                (a, b) => a.is_some() != b.is_some(),
            };
            if changed {
                self.link.send(encode(&ToHost::View(view))?, false)?;
                self.view = view;
            }
        }
        // The guest mirror is already filtered. Only the host owns an
        // interest map. Send transitions reliably, including recovery.
        if s.authority.streaming {
            if let Some(low) = replicate::sample_stream_pressure(s.time, &mut self.memory_check_at) {
                if low != self.low_memory {
                    self.link.send(encode(&ToHost::MemoryPressure(low))?, false)?;
                    self.low_memory = low;
                    if low {
                        self.streams.abandon();
                    }
                }
            }
        }
        Ok(())
    }

    fn authority_step(
        &mut self,
        game: &mut Game,
        host: &mut dyn GameHost,
        keyboard: &PlayKeyboard,
        dt: f32,
    ) -> Result<(), String> {
        let mut keys = game.capture_play_keys(keyboard);
        let sim_frames = input::step(game, dt, |frame| self.link.send(encode(&ToHost::Input(frame))?, false))?;
        if sim_frames.is_some_and(|n| n > 0) {
            self.targets.update(game.play.as_ref().unwrap(), &self.link)?;
        }
        let mut phase = ServerPhase {
            mode: RunMode::Play,
            dt,
            realtime: game.fixed_dt.is_none(),
            part_touches: vec![],
            client_only: Default::default(),
            velocities: Default::default(),
            state_names: Default::default(),
            npc_events: vec![],
            hum_events: vec![],
            summaries: vec![],
            server_out: Default::default(),
            sim_frames,
        };
        self.simulation.prepare(&mut phase);
        game.finish_one_client(
            host,
            &phase,
            dt,
            0,
            true,
            &mut keys,
            &phase.velocities,
            &phase.state_names,
        );
        self.simulation.recycle(phase);
        game.collect_garbage(dt, host);
        self.send_world(game)?;
        if let Some(cam) = game.play.as_ref().and_then(|s| Game::camera_from_doc(s.other_doc.as_ref()?)) {
            game.cam = cam;
        }
        game.shown_front();
        Ok(())
    }

    /// A classic guest's frame is the client half of local Play:
    /// `preview_render`, after which the frame can be shown, then
    /// (`classic_step`) `step_play` with `PreviewClocks::side` = Client, its
    /// character with it when the host granted it.
    fn classic_render(&mut self, game: &mut Game, dt: f32) -> Result<(), String> {
        let mut arrived = ServerPhase {
            mode: RunMode::Play,
            dt,
            realtime: game.fixed_dt.is_none(),
            part_touches: vec![],
            client_only: Default::default(),
            velocities: Default::default(),
            state_names: Default::default(),
            npc_events: vec![],
            hum_events: vec![],
            summaries: vec![],
            server_out: Default::default(),
            sim_frames: None,
        };
        self.simulation.prepare(&mut arrived);
        if let Some(s) = game.play.as_mut() {
            self.simulation.move_bodies(s);
            if let Some(g) = s.guest.as_mut() {
                g.arrived = Some(arrived);
            }
        }
        character::Guest::prepare(game)?;
        // (Both start and end with the shown side in front.)
        game.shown_front();
        game.preview_render(dt);
        Ok(())
    }

    fn classic_step(
        &mut self,
        game: &mut Game,
        host: &mut dyn GameHost,
        keyboard: &PlayKeyboard,
        dt: f32,
    ) -> Result<(), String> {
        game.step_play(dt, host, keyboard, true);
        if game.play.is_none() {
            return Ok(());
        }
        game.server_front();
        game.deliver_arrivals();
        game.game_tick_end();
        if let Some(arrived) = game.play.as_mut().and_then(|s| s.guest.as_mut()?.arrived.take()) {
            self.simulation.recycle(arrived);
        }
        self.send_tracks(game)?;
        game.collect_garbage(dt, host);
        let Some(s) = game.play.as_mut() else { return Ok(()) };
        // (What it asks for, before the pose it asks it from; a Jump's
        // state comes after the property that made it.)
        let owns = s.guest.as_ref().is_some_and(|g| g.owns());
        for request in s.guest.as_mut().map(|g| std::mem::take(&mut g.requests)).unwrap_or_default() {
            self.link.send(encode(&ToHost::Request(request))?, false)?;
        }
        if let Some(frame) = character::Guest::frame(s, &game.doc) {
            self.link.send(encode(&ToHost::Character(frame))?, false)?;
        }
        self.send_world(game)?;
        // A character the server steps still walks as its player asks.
        if owns {
            self.movement = None;
        } else {
            let direction = Self::move_direction(game).unwrap_or(Vec3::ZERO);
            self.send_movement(direction, false)?;
        }
        game.shown_front();
        Ok(())
    }

    /// The client's Humanoid.MoveDirection.
    fn move_direction(game: &Game) -> Option<Vec3> {
        let s = game.play.as_ref()?;
        let doc = s.other_doc.as_ref()?;
        let Variant::Ref(model) = doc.prop(*s.map.s2c.get(&s.player)?, "Character")? else { return None };
        let Variant::Vector3(v) = doc.prop(doc.find_child(model, "Humanoid")?, "MoveDirection")? else { return None };
        (v.x.is_finite() && v.z.is_finite()).then(|| Vec3::new(v.x, 0., v.z).clamp_length_max(1.))
    }

    fn send_movement(&mut self, direction: Vec3, jump: bool) -> Result<(), String> {
        let movement = direction.to_array();
        if self.movement != Some(movement) || jump {
            self.link.send(encode(&ToHost::Movement(movement, jump))?, false)?;
            self.movement = Some(movement);
        }
        Ok(())
    }

    /// What the client changed or called this step.
    fn send_world(&mut self, game: &mut Game) -> Result<(), String> {
        let Some(s) = game.play.as_mut() else { return Ok(()) };
        self.bodies.send(s, &self.link)?;
        for batch in s.map.guest_collected().chunks(4096) {
            self.link.send(encode(&ToHost::Collected(batch.to_vec()))?, false)?;
        }
        let w = s
            .client
            .as_mut()
            .and_then(|c| c.world.as_mut())
            .ok_or("missing Play client")?;
        if let Some(pending) = &mut w.guest_touch_interest {
            if !pending.is_empty() {
                let mut ids = pending.drain(..).filter_map(|r| s.map.c2s.get(&r).copied());
                loop {
                    let batch: Vec<_> = ids.by_ref().take(4096).collect();
                    if batch.is_empty() { break; }
                    self.link.send(encode(&ToHost::TouchInterest(batch))?, false)?;
                }
            }
        }
        if let Some(writes) = &mut w.guest_writes {
            let motions = writes
                .poses
                .drain()
                .map(|(r, x)| (r, Motion::Pose(x)))
                .chain(writes.linear.drain(..).map(|(r, v)| (r, Motion::Linear(v))))
                .chain(writes.angular.drain(..).map(|(r, v, add)| (r, Motion::Angular(v, add))))
                .filter_map(|(r, v)| Some((*s.map.c2s.get(&r)?, v)))
                // (What it steps with its character goes with that.)
                .filter(|(r, _)| !s.physics.owned().contains(r))
                .collect::<Vec<_>>();
            if !motions.is_empty() {
                self.link.send(encode(&ToHost::Bodies(motions))?, false)?;
            }
        }
        let mut calls = w
            .outbox
            .drain(..)
            .filter_map(|mut m| {
                s.map.cross_to_server(&mut m.args);
                Call::from_vm(m, &s.map.c2s)
            })
            .collect::<Vec<_>>();
        for call in calls.extract_if(.., |c| matches!(c.kind, CallKind::Unreliable)) {
            self.link.send(encode(&ToHost::Calls(vec![call]))?, true)?;
        }
        if !calls.is_empty() {
            self.link.send(encode(&ToHost::Calls(calls))?, false)?;
        }
        if !w.stream_requests.is_empty() {
            let local = s.map.s2c.get(&s.player).copied().filter(|_| !self.low_memory);
            self.streams.queue(&mut w.stream_requests, local);
        }
        for id in self.streams.cancellations() {
            self.link.send(encode(&ToHost::CancelStream(id))?, false)?;
        }
        while let Some(message) = self.streams.take() {
            self.link.send(encode(&message)?, false)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod pressure_tests {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
    use std::time::{Duration, Instant};

    #[test]
    fn guest_pressure_accepts_only_a_boolean() {
        #[derive(serde::Serialize)]
        enum Packet<T> {
            MemoryPressure(T),
        }
        let valid = encode(&Packet::MemoryPressure(true)).unwrap();
        assert!(matches!(decode::<ToHost>(&valid), Ok(ToHost::MemoryPressure(true))));
        let number = encode(&Packet::MemoryPressure(1)).unwrap();
        let targeted = encode(&Packet::MemoryPressure((Ref::new(), true))).unwrap();
        assert!(decode::<ToHost>(&number).is_err());
        assert!(decode::<ToHost>(&targeted).is_err());
    }

    #[test]
    fn guest_pressure_restricts_only_its_own_view_until_recovery_or_disconnect() {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        let ws = game.doc.workspace().unwrap();
        let props = &mut game.doc.dom.get_by_ref_mut(ws).unwrap().properties;
        props.insert(ustr("StreamingEnabled"), Variant::Bool(true));
        props.insert(ustr("StreamingMinRadius"), Variant::Int32(64));
        props.insert(ustr("StreamingTargetRadius"), Variant::Int32(512));
        for (name, x) in [("Near", 0.0), ("Outer", 320.0)] {
            game.doc.dom.insert(
                ws,
                InstanceBuilder::new("Part")
                    .with_name(name)
                    .with_property("Anchored", true)
                    .with_property("Size", Vector3::new(32.0, 1.0, 32.0))
                    .with_property("CFrame", CFrame::new(Vector3::new(x, 0.0, 0.0), Matrix3::identity())),
            );
        }

        let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let (addr, invite) = (listener.addr(), listener.invite());
        let mut server = Network::Host(Accept::Quic(listener), Vec::new());
        let ctx = egui::Context::default();
        let mut wait_views = |outer: &[bool]| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                server.tick(&mut game, &mut (), &ctx, 1.0 / 60.0, false).unwrap();
                let s = game.play.as_ref().unwrap();
                let Network::Host(_, peers) = &server else { unreachable!() };
                if peers.len() == outer.len() && peers.iter().all(|p| p.joined)
                    && outer.iter().enumerate().all(|(idx, &expected)| {
                        let Some(doc) = s.client_doc(idx, &game.doc) else { return false };
                        let ws = doc.workspace().unwrap();
                        doc.find_named(ws, "Near").is_some() && doc.find_named(ws, "Outer").is_some() == expected
                    })
                {
                    return;
                }
                assert!(Instant::now() < deadline, "waiting for guest views {outer:?}");
                std::thread::yield_now();
            }
        };
        let first = Link::connect(addr, &invite).unwrap();
        wait_views(&[true]);
        let _second = Link::connect(addr, &invite).unwrap();
        wait_views(&[true, true]);
        let hint = |low| encode(&ToHost::MemoryPressure(low)).unwrap();
        first.send(hint(true), false).unwrap();
        wait_views(&[false, true]);
        first.send(hint(false), false).unwrap();
        wait_views(&[true, true]);
        first.send(hint(true), false).unwrap();
        wait_views(&[false, true]);
        drop(first);
        wait_views(&[true]);
        let _replacement = Link::connect(addr, &invite).unwrap();
        wait_views(&[true, true]);
    }

    /// A guest's camera, sent to its host, streams what it sees; the bytes
    /// the host sends for it are printed (`--nocapture`).
    #[test]
    fn a_guests_camera_streams_its_view_from_the_host() {
        let mut bytes = Vec::new();
        for on in [false, true] {
            let mut game = Game::new(None);
            game.fixed_dt = Some(1.0 / 60.0);
            let ws = game.doc.workspace().unwrap();
            let props = &mut game.doc.dom.get_by_ref_mut(ws).unwrap().properties;
            props.insert(ustr("StreamingEnabled"), Variant::Bool(true));
            props.insert(ustr("StreamingTargetRadius"), Variant::Int32(256));
            for i in 0..2000 {
                let (x, z) = ((i % 50 - 25) as f32 * 64.0, (i / 50 - 20) as f32 * 64.0);
                game.doc.dom.insert(
                    ws,
                    InstanceBuilder::new("Part")
                        .with_name(format!("P{i}"))
                        .with_property("Anchored", true)
                        .with_property("CFrame", CFrame::new(Vector3::new(x, 0.0, z), Matrix3::identity())),
                );
            }
            let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let (addr, invite) = (listener.addr(), listener.invite());
            let mut server = Network::Host(Accept::Quic(listener), Vec::new());
            let ctx = egui::Context::default();
            let guest = Link::connect(addr, &invite).unwrap();
            let (mut got, mut sent, mut frames) = (0, false, 0);
            let deadline = Instant::now() + Duration::from_secs(60);
            while frames < 240 {
                assert!(Instant::now() < deadline, "the guest joins");
                server.tick(&mut game, &mut (), &ctx, 1.0 / 60.0, false).unwrap();
                while let Some(b) = guest.recv().unwrap() {
                    got += b.len();
                }
                let Network::Host(_, peers) = &server else { unreachable!() };
                if peers.len() != 1 || !peers[0].joined {
                    std::thread::yield_now();
                    continue;
                }
                frames += 1;
                if on && !sent {
                    sent = true;
                    let err = game.run_luau(Side::Server, "game.Players:GetPlayers()[1].FrustumStreaming = Enum.FrustumStreamingMode.Enabled");
                    assert_eq!(err, None);
                    let view = View { eye: [0.0, 5.0, 0.0], look: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], tan: [1.0, 0.6], range: 100_000.0 };
                    guest.send(encode(&ToHost::View(Some(view))).unwrap(), false).unwrap();
                }
            }
            let s = game.play.as_ref().unwrap();
            let doc = s.client_doc(0, &game.doc).unwrap();
            let ws = doc.workspace().unwrap();
            // (x 1216 on the camera's line, and as far behind it)
            assert_eq!(doc.find_named(ws, "P1044").is_some(), on);
            assert!(doc.find_named(ws, "P1006").is_none());
            bytes.push(got);
        }
        eprintln!("bytes to the guest: {} without its view, {} with it", bytes[0], bytes[1]);
        assert!(bytes[1] > bytes[0]);
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use roblox_editor_engine::runtime::domains::services;

    /// A guest's VM reads and saves this machine's UserGameSettings exactly
    /// when its game keeps them, whatever the thread's last session did.
    #[test]
    fn a_guest_keeps_its_settings_only_when_its_game_does() {
        let file = std::env::temp_dir().join(format!("rustudio-guest-ugs-{}.json", std::process::id()));
        for keep in [true, false] {
            std::fs::write(&file, r#"{"ReducedMotion": true}"#).unwrap();
            services::set_test_ugs_settings_file(Some(file.clone()));
            let mut mirror = Document::new_place();
            let players = mirror.find_child(mirror.dom.root_ref(), "Players").unwrap();
            let player = mirror.dom.insert(players, rbx_dom_weak::InstanceBuilder::new("Player").with_name("Guest"));
            let mut game = Game::new(None);
            game.fixed_dt = Some(1.0 / 60.0);
            game.keep_game_settings = keep;
            services::set_keep_game_settings(!keep);
            Guest::join(&mut game, mirror, player).unwrap();
            let read = format!(
                "local s = UserSettings():GetService('UserGameSettings') assert(s.ReducedMotion == {keep}, tostring(s.ReducedMotion)) s.ReducedMotion = false"
            );
            let id = roblox_editor_engine::runtime::security::CORE;
            assert_eq!(game.run_luau_as(Side::Client, &read, id), None, "keep {keep}");
            let saved = std::fs::read_to_string(&file).unwrap();
            assert_eq!(saved.contains("true"), !keep, "keep {keep}: {saved}");
            game.stop_play(&mut ());
        }
        services::set_test_ugs_settings_file(None);
        services::set_keep_game_settings(false);
        let _ = std::fs::remove_file(&file);
    }
}

#[cfg(test)]
mod animation_tests {
    use super::*;

    #[test]
    fn track_packets_preserve_controls_and_reject_invalid_slots() {
        let animator = Ref::new();
        let track = ClientTrackSnap {
            graph: Default::default(),
            track: Ref::new(),
            id: "rbxassetid://1234".into(),
            playing: true,
            speed: -1.0,
            target: 0.5,
            fade: 0.2,
            time: 1.75,
            looped: true,
            priority: 1000,
            play_gen: 7,
            plays: 3,
        };
        let data = encode(&ToHost::Tracks(animator, vec![track.clone()])).unwrap();
        let ToHost::Tracks(target, tracks) = decode(&data).unwrap() else { panic!("wrong message") };
        assert_eq!(target, animator);
        assert_eq!(tracks, [track.clone()]);
        assert!(valid_tracks(&tracks));
        assert!(valid_tracks(&[]));
        assert!(!valid_tracks(&[track.clone(), track.clone()]));
        let mut slots = (0..SLOTS).map(|_| ClientTrackSnap {
            track: Ref::new(), ..track.clone()
        }).collect::<Vec<_>>();
        assert!(valid_tracks(&slots));
        slots.push(track.clone());
        assert!(!valid_tracks(&slots));
        assert!(!valid_tracks(&[ClientTrackSnap { speed: f32::NAN, ..track.clone() }]));
        assert!(!valid_tracks(&[ClientTrackSnap { time: f64::INFINITY, ..track }]));
    }
}

/// TMP: one server, one real client and SIM_LIGHT ones that only send movement.
#[cfg(test)]
mod light {
    use super::*;
    use roblox_editor_core::{bench, sim_clock};
    struct Light { link: Link, grant: Option<(u32, bool)>, welcomed: bool }
    fn env(n: &str) -> Option<String> { std::env::var(n).ok().filter(|v| !v.is_empty()) }
    #[test]
    #[ignore = "measures the place in SIM_PLACE"]
    fn work_of_a_server_with_light_clients() {
        std::thread::Builder::new().stack_size(64 << 20).spawn(run).unwrap().join().unwrap();
    }
    fn run() {
        const STEP: f64 = 1.0 / 60.0;
        let n: usize = env("SIM_LIGHT").unwrap().parse().unwrap();
        let steps: usize = env("SIM_STEPS").unwrap().parse().unwrap();
        let skip: usize = env("SIM_SKIP").unwrap().parse().unwrap();
        sim_clock::enable(STEP);
        let new = || { let mut g = Game::new(None); g.fixed_dt = Some(STEP as f32); g };
        let (mut server, mut client) = (new(), new());
        let bytes = std::fs::read(env("SIM_PLACE").unwrap()).unwrap();
        crate::preview::PreviewDocument::decode(roblox_editor_core::doc::DocKind::Place, "Game.rbxl".into(), bytes).unwrap().install(&mut server);
        server.start_play_multi(0, &mut (), false, None);
        let (mut host, guest) = Network::local();
        let mut guest = Network::Guest(guest);
        let mut lights: Vec<Light> = Vec::new();
        let ctx = egui::Context::default();
        let (mut hw, mut gw) = (Vec::new(), Vec::new());
        let mut totals: HashMap<&str, (f64, u64)> = HashMap::new();
        let begun = std::time::Instant::now();
        let bot = env("SIM_BOT").map(|f| std::fs::read_to_string(f).unwrap());
        let mut last = Vec3::ZERO;
        for step in 0..steps {
            sim_clock::advance();
            if step >= 30 && step % 10 == 0 && lights.len() < n {
                let (a, b) = Link::pair();
                let Network::Host(Accept::Local(cell), _) = &host else { unreachable!() };
                cell.set(Some(a));
                lights.push(Light { link: b, grant: None, welcomed: false });
            }
            if step == 60 + n * 10 { if let Some(code) = &bot { assert_eq!(client.run_luau(Side::Client, code), None); } }
            bench::take_sections();
            let from = bench::instructions();
            host.tick(&mut server, &mut (), &ctx, STEP as f32, false).unwrap();
            let h = bench::instructions().saturating_sub(from) as f64 / 1e6;
            let sections = bench::take_sections();
            let from = bench::instructions();
            guest.tick(&mut client, &mut (), &ctx, STEP as f32, false).unwrap();
            let g = bench::instructions().saturating_sub(from) as f64 / 1e6;
            if let Some(at) = client.play.as_ref().and_then(|s| s.character.as_ref()).and_then(|c| c.last_root) { last = at.pos; }
            for (i, l) in lights.iter_mut().enumerate() {
                while let Some(data) = l.link.recv().unwrap() {
                    let u = decode_update(&data).unwrap();
                    if u.welcome.is_some() { l.welcomed = true; l.link.send(encode(&ToHost::Loaded).unwrap(), false).unwrap(); }
                    if let Some(g) = u.character { l.grant = Some(g.light()); }
                }
                if let Some((epoch, true)) = l.grant {
                    let t = step as f64 * STEP;
                    let ring = 8.0 + (i % 5) as f32 * 6.0;
                    let a = i as f32 * 2.4 + t as f32 * 16.0 / ring;
                    let pos = last + Vec3::new(a.cos() * ring, 0.0, a.sin() * ring);
                    let v = Vec3::new(-a.sin(), 0.0, a.cos()) * 16.0;
                    l.link.send(encode(&ToHost::Character(character::Frame::light(epoch, [t - STEP, t], pos, v))).unwrap(), false).unwrap();
                }
            }
            if h > 400.0 || step % 300 == 0 {
                let mut s = sections.clone(); s.sort_by(|a, b| b.1.total_cmp(&a.1));
                let j: Vec<String> = s.iter().filter(|x| x.0.starts_with("JOIN")).chain(s.iter().take(6)).map(|(n, a, c)| format!("{n} {a:.0}/{c}")).collect();
                eprintln!("PROBE step {step} at {:.1}s players {} granted {} host {h:.0} guest {g:.0}: {}", begun.elapsed().as_secs_f64(), server.play.as_ref().map_or(0, |s| s.client_count), lights.iter().filter(|l| matches!(l.grant, Some((_, true)))).count(), j.join(", "));
            }
            for line in client.log.drain(..).chain(server.log.drain(..)) { if line.text.contains("PROBE") || line.text.contains("left (") { eprintln!("{step} {}", line.text); } }
            if step >= skip {
                hw.push(h); gw.push(g);
                for (n, a, c) in sections { let e = totals.entry(n).or_default(); e.0 += a; e.1 += c; }
            }
        }
        for (n, w) in [("server", &mut hw), ("client", &mut gw)] {
            w.sort_by(f64::total_cmp);
            let at = |q: f64| w[((w.len() - 1) as f64 * q) as usize];
            println!("{n} steps {} Minstr p50 {:.2} p99 {:.2} max {:.2}", w.len(), at(0.5), at(0.99), at(1.0));
        }
        let mut t: Vec<_> = totals.into_iter().collect();
        t.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        for (n, (a, c)) in t.iter().take(50) { println!("    {:9.3} {:9.1} {n}", a / hw.len() as f64, *c as f64 / hw.len() as f64); }
    }
}
