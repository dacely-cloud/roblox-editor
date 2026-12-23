//! A player's process steps its own character: a host and a guest over the
//! QUIC link, and over the in-process one.
use super::*;
use crate::play::network::Network;
use std::time::{Duration, Instant};

struct Pair {
    host: Network,
    guest: Network,
    server: Game,
    client: Game,
    ctx: egui::Context,
}

const SCENE: &str = r#"
    local function part(name, size, at, anchored)
        local p = Instance.new("Part")
        p.Name, p.Size, p.Position, p.Anchored = name, size, at, anchored
        p.Parent = workspace
        return p
    end
    for _, x in workspace:GetDescendants() do
        if x:IsA("SpawnLocation") or x.Name == "Baseplate" then x:Destroy() end
    end
    part("Floor", Vector3.new(400, 1, 400), Vector3.new(0, -0.5, 0), true)
    part("High", Vector3.new(12, 1, 12), Vector3.new(60, 20, 0), true)
    local seat = Instance.new("VehicleSeat")
    seat.Size, seat.Position, seat.Parent = Vector3.new(4, 1, 4), Vector3.new(-40, 0.6, 0), workspace
    seat.CustomPhysicalProperties = PhysicalProperties.new(0.7, 0, 0)
"#;

impl Pair {
    fn links() -> [(Network, Network); 2] {
        let dir = std::env::temp_dir().join(format!("rustudio-guest-character-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("invite");
        let host = Network::host("127.0.0.1:0".parse().unwrap(), &file).unwrap();
        let Some(addr) = host.addr() else { unreachable!() };
        let invite = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // (the host answers from its own runtime)
        let guest = Network::connect(addr, &invite).unwrap();
        let (server, client) = Network::local();
        [(host, guest), (server, Network::Guest(client))]
    }

    /// `check` with each link, once the guest's character stands.
    fn each(check: impl Fn(&mut Pair)) {
        for (host, guest) in Self::links() {
            let new = || {
                let mut game = Game::new(None);
                game.fixed_dt = Some(1.0 / 60.0);
                game
            };
            let mut pair = Pair { host, guest, server: new(), client: new(), ctx: egui::Context::default() };
            pair.server.start_play_multi(0, &mut (), false, None);
            pair.on_server(SCENE);
            pair.until("the guest's character", |p| {
                let owns = p.client.play.as_ref().is_some_and(|s| s.guest.as_ref().is_some_and(|g| g.owns()));
                owns && p.server.play.as_ref().unwrap().character.as_ref().is_some_and(|c| c.remote.is_some())
            });
            pair.tick(60);
            check(&mut pair);
        }
    }

    fn tick(&mut self, frames: usize) {
        for _ in 0..frames {
            self.host.tick(&mut self.server, &mut (), &self.ctx, 1.0 / 60.0, false).unwrap();
            self.guest.tick(&mut self.client, &mut (), &self.ctx, 1.0 / 60.0, false).unwrap();
            // (QUIC's packets need the wall clock.)
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Pair) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            assert!(Instant::now() < deadline, "waiting for {what}");
            self.tick(1);
        }
    }

    /// Ticks until `cond` holds at the client.
    #[track_caller]
    fn until_client(&mut self, cond: &str) {
        self.until_luau(Side::Client, &format!("local plr = game.Players.LocalPlayer assert({cond})"));
    }

    /// Ticks until `cond` holds at the server.
    #[track_caller]
    fn until_server(&mut self, cond: &str) {
        self.until_luau(Side::Server, &format!("local plr = game.Players:GetPlayers()[1] assert({cond})"));
    }

    #[track_caller]
    fn until_luau(&mut self, side: Side, code: &str) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let game = if side == Side::Client { &mut self.client } else { &mut self.server };
            let Some(why) = game.run_luau(side, code) else { return };
            assert!(Instant::now() < deadline, "waiting for {code}: {why}");
            self.tick(1);
        }
    }

    #[track_caller]
    fn on_server(&mut self, code: &str) {
        let code = format!("local plr = game.Players:GetPlayers()[1] local ch = plr and plr.Character {code}");
        assert_eq!(self.server.run_luau(Side::Server, &code), None);
    }

    #[track_caller]
    fn on_client(&mut self, code: &str) {
        let code = format!(
            "local plr = game.Players.LocalPlayer local ch = plr.Character local root = ch and ch:FindFirstChild('HumanoidRootPart') local hum = ch and ch:FindFirstChildOfClass('Humanoid') {code}"
        );
        assert_eq!(self.client.run_luau(Side::Client, &code), None);
    }
}

/// A networked client's own word makes its Player.Presence Connected.
#[test]
fn a_guest_that_has_loaded_is_connected() {
    Pair::each(|p| {
        p.on_server("assert(plr.Presence == Enum.PlayerPresence.Connected, tostring(plr.Presence))");
        p.on_client("assert(plr.Presence == Enum.PlayerPresence.Connected, tostring(plr.Presence))");
    });
}

/// The guest looks where its own camera does; the host streams that to it.
#[test]
fn a_guests_camera_streams_what_it_sees() {
    let [_, (host, guest)] = Pair::links();
    let new = || {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game
    };
    let mut p = Pair { host, guest, server: new(), client: new(), ctx: egui::Context::default() };
    let ws = p.server.doc.workspace().unwrap();
    let props = &mut p.server.doc.dom.get_by_ref_mut(ws).unwrap().properties;
    props.insert("StreamingEnabled".into(), Variant::Bool(true));
    props.insert("StreamingTargetRadius".into(), Variant::Int32(256));
    p.server.start_play_multi(0, &mut (), false, None);
    p.on_server(
        "for _, x in {-1500, 1500} do
            local far = Instance.new('Part') far.Name = 'At' .. x far.Anchored = true
            far.Position = Vector3.new(x, 10, 0) far.Parent = workspace
        end",
    );
    p.until("the guest's character", |p| {
        p.client.play.as_ref().is_some_and(|s| s.guest.as_ref().is_some_and(|g| g.owns()))
    });
    p.tick(60);
    p.on_client(
        "local cam = workspace.CurrentCamera cam.CameraType = Enum.CameraType.Scriptable
        cam.CFrame = CFrame.lookAt(Vector3.new(0, 10, 0), Vector3.new(1500, 10, 0))
        assert(not workspace:FindFirstChild('At1500'), 'out of the radius')",
    );
    p.on_server("plr.FrustumStreaming = Enum.FrustumStreamingMode.Enabled");
    p.tick(120);
    p.on_client("assert(workspace:FindFirstChild('At1500') and not workspace:FindFirstChild('At-1500'), 'the view')
        workspace.CurrentCamera.CFrame = CFrame.lookAt(Vector3.new(0, 10, 0), Vector3.new(-1500, 10, 0))");
    p.tick(60);
    p.on_client("assert(workspace:FindFirstChild('At-1500') and workspace:FindFirstChild('At1500'), 'the other way, the first still there')");
    p.tick(150);
    p.on_client("assert(workspace:FindFirstChild('At-1500'), 'kept while seen')");
}

#[test]
fn a_guests_own_writes_move_its_character_at_once() {
    Pair::each(|p| {
        p.on_client("_G.y = root.Position.Y root.AssemblyLinearVelocity = Vector3.new(0, 80, 0)");
        p.tick(20);
        p.on_client("assert(root.Position.Y > _G.y + 8, 'thrown to ' .. root.Position.Y - _G.y)");
        p.tick(90);
        p.on_client("root.CFrame = CFrame.new(60, 24, 0)");
        p.tick(60);
        p.on_client("assert(root.Position.Y > 22, 'on the platform, at ' .. root.Position.Y)");
        p.on_server("assert(ch.HumanoidRootPart.Position.Y > 22, 'the server sees ' .. tostring(ch.HumanoidRootPart.Position))");
        // Parts only this client changed carry it, or no longer do.
        p.on_client("workspace.High.CanCollide = false");
        p.tick(90);
        p.on_client("assert(root.Position.Y < 8, 'fell to ' .. root.Position.Y)");
    });
}

#[test]
fn a_servers_writes_and_owner_reach_the_guests_character() {
    Pair::each(|p| {
        p.on_server("ch:PivotTo(CFrame.new(60, 24, 0))");
        p.tick(60);
        p.on_client("assert((root.Position - Vector3.new(60, root.Position.Y, 0)).Magnitude < 1 and root.Position.Y > 22, tostring(root.Position))");
        p.on_server("ch.HumanoidRootPart:SetNetworkOwner(nil)");
        p.tick(10);
        p.on_client("_G.y = root.Position.Y root.AssemblyLinearVelocity = Vector3.new(0, 80, 0)");
        p.tick(15);
        p.on_client("assert(math.abs(root.Position.Y - _G.y) < 0.5, 'the server owns it')");
        p.on_server("ch.HumanoidRootPart:SetNetworkOwner(plr)");
        p.tick(10);
        p.on_client("_G.y = root.Position.Y root.AssemblyLinearVelocity = Vector3.new(0, 80, 0)");
        p.tick(15);
        p.on_client("assert(root.Position.Y > _G.y + 6, 'its own again')");
    });
}

#[test]
fn a_seated_guest_steps_the_vehicle_it_owns() {
    Pair::each(|p| {
        p.on_server("workspace.VehicleSeat:Sit(ch.Humanoid)");
        p.tick(30);
        p.on_client("assert(hum.SeatPart and hum:GetState() == Enum.HumanoidStateType.Seated, hum:GetState().Name)");
        p.on_client("_G.z = hum.SeatPart.Position.Z hum.SeatPart.AssemblyLinearVelocity = Vector3.new(0, 0, 40)");
        p.tick(20);
        p.on_client("local s = hum.SeatPart assert(s.Position.Z > _G.z + 4, 'the seat went ' .. s.Position.Z - _G.z) assert((root.Position - s.Position).Magnitude < 5, 'its rider')");
        p.on_server("assert(workspace.VehicleSeat.Position.Z > 4, 'the server sees ' .. tostring(workspace.VehicleSeat.Position))");
        // (After the PlayerModule's own write of the frame.)
        p.on_client("game:GetService('RunService').Heartbeat:Connect(function() workspace.VehicleSeat.ThrottleFloat = 1 end)");
        p.tick(10);
        p.on_server("local s = workspace.VehicleSeat assert(s.ThrottleFloat == 1 and s.Throttle == 1, 'throttle ' .. s.ThrottleFloat .. ' ' .. s.Throttle .. ' ' .. tostring(s.Occupant))");
        p.on_server("ch.Humanoid.Sit = false");
        p.tick(30);
        p.on_client("assert(hum.SeatPart == nil and hum:GetState() ~= Enum.HumanoidStateType.Seated, hum:GetState().Name)");
    });
}

/// A parked car sleeps under its driver, who does not: a velocity written to
/// it wakes it.
#[test]
fn a_parked_car_takes_a_velocity_from_its_driver() {
    Pair::each(|p| {
        p.on_server(
            "local car = Instance.new('Model') car.Name = 'Car'
             local body = Instance.new('VehicleSeat') body.Name = 'Body' body.Size = Vector3.new(6, 1, 12) body.Position = Vector3.new(40, 3, 40) body.MaxSpeed = 0 body.Parent = car
             for i, at in {Vector3.new(-4, -0.7, -4), Vector3.new(4, -0.7, -4), Vector3.new(-4, -0.7, 4), Vector3.new(4, -0.7, 4)} do
                 local wheel = Instance.new('Part') wheel.Shape = Enum.PartType.Ball wheel.Size = Vector3.one * 3 wheel.Position = body.Position + at wheel.Parent = car
                 local a, b = Instance.new('Attachment', body), Instance.new('Attachment', wheel) a.Position = at
                 local hinge = Instance.new('HingeConstraint') hinge.Attachment0 = a hinge.Attachment1 = b hinge.ActuatorType = Enum.ActuatorType.Motor hinge.MotorMaxTorque = 1e6 hinge.Parent = body
             end
             car.Parent = workspace body:Sit(ch.Humanoid)",
        );
        p.tick(240);
        p.on_client("local b = workspace.Car.Body assert(hum.SeatPart == b, 'seated') _G.y = b.Position.Y b.AssemblyLinearVelocity = Vector3.new(0, 60, 0)");
        p.tick(8);
        p.on_client("local y = workspace.Car.Body.Position.Y - _G.y assert(y > 1, 'rose ' .. y)");
    });
}

/// Whoever pivots the vehicle's model, its driver goes along.
#[test]
fn a_teleported_vehicle_takes_its_driver_along() {
    Pair::each(|p| {
        p.on_server("local car = Instance.new('Model') car.Name = 'Car' car.Parent = workspace workspace.VehicleSeat.Parent = car car.PrimaryPart = car.VehicleSeat car.VehicleSeat:Sit(ch.Humanoid)");
        p.tick(30);
        let there = |x: i32| format!("local s, r = workspace.Car.VehicleSeat, plr.Character.HumanoidRootPart assert(math.abs(s.Position.X - ({x})) < 2, 'the seat ' .. tostring(s.Position)) assert((r.Position - s.Position).Magnitude < 5, 'its driver ' .. tostring(r.Position))");
        for (x, by_server) in [(60, true), (-60, false)] {
            let pivot = format!("workspace.Car:PivotTo(CFrame.new({x}, workspace.Car:GetPivot().Y, 0)) {}", there(x));
            if by_server {
                p.on_server(&pivot);
            } else {
                p.on_client(&pivot);
            }
            p.tick(30);
            p.on_server(&there(x));
            p.on_client(&there(x));
        }
        p.on_client("assert(hum.SeatPart and hum:GetState() == Enum.HumanoidStateType.Seated, hum:GetState().Name)");
    });
}

#[test]
fn a_guest_that_falls_out_of_the_world_dies_there_and_comes_back() {
    Pair::each(|p| {
        p.on_server("game.Players.RespawnTime = 0.5 _G.ch = ch");
        p.on_client("_G.ch = ch root.CFrame = CFrame.new(0, -2000, 0)");
        p.tick(20);
        p.on_server("assert(_G.ch.Humanoid.Health == 0 and not _G.ch:FindFirstChild('HumanoidRootPart'), 'dead below')");
        p.on_client("assert(_G.ch.Humanoid.Health == 0, 'health ' .. _G.ch.Humanoid.Health)");
        p.tick(90);
        p.on_client("assert(ch ~= _G.ch and hum.Health == 100, 'respawned') root.AssemblyLinearVelocity = Vector3.new(0, 80, 0) _G.y = root.Position.Y");
        p.tick(15);
        p.on_client("assert(root.Position.Y > _G.y + 6, 'the new one is its own')");
    });
}

/// The server's Health script goes on after a death: no healed Health of the
/// dead character ever leaves for its player.
#[test]
fn a_guest_never_sees_its_dead_character_healed() {
    Pair::each(|p| {
        p.on_server("game.Players.RespawnTime = 1000 _G.hum = ch.Humanoid _G.healed = 0 _G.hum.HealthChanged:Connect(function(h) if _G.dead and h ~= 0 then _G.healed += 1 end end)");
        p.on_client("_G.seen = {} hum.HealthChanged:Connect(function(h) _G.dead = _G.dead or h == 0 if _G.dead and h ~= 0 then table.insert(_G.seen, h) end end)");
        p.on_server("_G.hum.Health = 0 _G.dead = true");
        p.until_client("_G.dead");
        // (healed at every point of a server's frame that runs scripts)
        p.on_server(
            "local rs = game:GetService('RunService')
             for _, at in {'Heartbeat', 'Stepped', 'PreAnimation', 'PostSimulation'} do
                 rs[at]:Connect(function() if _G.hum.Health == 0 then _G.hum.Health = 7 end end)
             end
             spawn(function() while wait() do _G.hum.Health = 9 end end)",
        );
        p.tick(120);
        p.on_server("assert(_G.healed > 60, 'healed ' .. _G.healed)");
        p.on_client("assert(hum.Health == 0, 'health ' .. hum.Health) assert(#_G.seen == 0, #_G.seen .. ' times, ' .. tostring(_G.seen[1]))");
    });
}

#[test]
fn a_guest_equips_its_tool_and_its_server_poses_its_animation() {
    Pair::each(|p| {
        p.on_server("local t = Instance.new('Tool') t.Name = 'Sword' local h = Instance.new('Part') h.Name = 'Handle' h.Parent = t t.Parent = plr.Backpack");
        p.tick(10);
        p.on_client("hum:EquipTool(plr.Backpack.Sword)");
        p.tick(15);
        p.on_server("assert(ch:FindFirstChild('Sword'), 'equipped')");
        // The server's Motor6D.Transform is what its Animator plays, so its
        // parts are where the player's are.
        p.on_server("local m = ch.RightUpperArm.RightShoulder _G.hand = (ch.HumanoidRootPart.CFrame:Inverse() * ch.RightHand.CFrame).Position assert(_G.hand.Z < -0.5, 'the raised arm, at ' .. tostring(_G.hand))");
        p.on_client("hum:UnequipTools()");
        p.tick(15);
        p.on_server("assert(plr.Backpack:FindFirstChild('Sword'), 'unequipped')");
    });
}

#[test]
fn the_in_process_player_is_named_as_in_single_player_play() {
    let names: Vec<(String, bool)> = {
        let out = std::cell::RefCell::new(Vec::new());
        Pair::each(|p| {
            let s = p.server.play.as_ref().unwrap();
            out.borrow_mut().push((s.client_names[0].clone(), s.client_user_ids[0] == 1));
        });
        out.into_inner()
    };
    assert_eq!(names, [("Player1".into(), false), (mech::PLAYER_NAME.into(), true)]);
}

/// The server's machine is not where its guests listen.
#[test]
fn a_guest_hears_its_servers_sounds_and_the_host_does_not() {
    let dir = roblox_editor_core::assets::content_dir().join("sounds");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("guest-audio-{}.wav", std::process::id()));
    // A minute of 8 kHz 16-bit mono silence: it plays in real time, and
    // must not begin again while a slow machine ticks.
    const BYTES: u32 = 60 * 16_000;
    let mut wav = b"RIFF\x00\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00".to_vec();
    wav.resize(44 + BYTES as usize, 0);
    wav[4..8].copy_from_slice(&(36 + BYTES).to_le_bytes());
    wav[40..44].copy_from_slice(&BYTES.to_le_bytes());
    std::fs::write(&file, &wav).unwrap();
    let id = format!("rbxasset://sounds/{}", file.file_name().unwrap().to_str().unwrap());
    Pair::each(|p| {
        p.client.play.as_mut().unwrap().game.init_silent_audio();
        p.server.play.as_mut().unwrap().game.init_silent_audio();
        p.on_server(&format!("game:GetService('SoundService').RespectFilteringEnabled = false local s = Instance.new('Sound') s.Name = 'Song' s.SoundId = '{id}' s.Looped = true s.Parent = workspace s:Play()"));
        p.until_client("workspace:FindFirstChild('Song') and workspace.Song.IsPlaying");
        p.on_server("assert(workspace.Song.IsPlaying)");
        // (its character's own sounds may play too)
        let song = {
            let d = p.client.play_side_doc_mut(Side::Client).unwrap();
            d.find_named(d.workspace().unwrap(), "Song").unwrap()
        };
        let s = p.client.play.as_ref().unwrap();
        assert!(s.game.plays_sound(song) || s.map.c2s.get(&song).is_some_and(|&r| s.game.plays_sound(r)), "the guest has no voice for it");
        // Its client's Stop reaches the server's Sound, as the place lets it.
        p.on_client("workspace.Song:Stop() assert(not workspace.Song.IsPlaying)");
        p.until_server("not workspace.Song.IsPlaying");
        // (Halfway: a client that began at 0 would need 30 seconds to it.)
        p.on_server("workspace.Song.TimePosition = 30 workspace.Song:Play()");
        p.until_client("workspace.Song.IsPlaying");
        p.on_client("local at = workspace.Song.TimePosition assert(at >= 30, 'began at ' .. at) _G.at = at");
        p.until_client("workspace.Song.TimePosition > _G.at");
        // (With filtering on, the client's Stop is its own.)
        p.on_server("game:GetService('SoundService').RespectFilteringEnabled = true");
        p.until_client("game:GetService('SoundService').RespectFilteringEnabled");
        p.on_client("workspace.Song:Stop()");
        p.tick(20);
        p.on_client("assert(not workspace.Song.IsPlaying)");
        p.on_server("assert(workspace.Song.IsPlaying)");
        let s = p.server.play.as_ref().unwrap();
        assert!(s.game.audio_voices() == 0 || s.game.is_audio_local_muted() == Some(true), "the host plays it too");
    });
    std::fs::remove_file(&file).unwrap();
}

#[test]
fn a_guests_drags_and_idle_time_reach_its_server() {
    use crate::play::drag_input::{Cursor, DragStep};
    Pair::each(|p| {
        p.on_server(
            "local b = part('Handle', Vector3.new(2, 2, 2), Vector3.new(0, 3, -12), true) local d = Instance.new('DragDetector') d.Parent = b
             _G.seen = {} for _, e in {'DragStart', 'DragContinue', 'DragEnd'} do d[e]:Connect(function(who) _G.seen[e] = who == plr end) end
             plr.Idled:Connect(function(s) _G.idle = s end)"
                .replace("part(", "(function(n, s, c, a) local q = Instance.new('Part') q.Name, q.Size, q.Position, q.Anchored = n, s, c, a q.Parent = workspace return q end)(")
                .as_str(),
        );
        p.tick(60);
        p.client.server_front();
        let handle = {
            let d = &p.client.doc;
            d.find_named(d.workspace().unwrap(), "Handle").unwrap()
        };
        p.client.shown_front();
        let player = p.client.play.as_ref().unwrap().player;
        // (the default DragStyle, TranslatePlane: a level plane, from above)
        let at = |x: f32| Cursor {
            origin: Vec3::new(x, 20.0, -12.0),
            dir: Vec3::NEG_Y,
            view: Xform { pos: Vec3::new(x, 20.0, -12.0), rot: Mat3::IDENTITY },
            mode: false,
            touch: false,
        };
        assert!(p.client.server_drag(player, DragStep::Start { part: handle, hit: Vec3::new(0.0, 4.0, -12.0), normal: Vec3::Y, at: at(0.0) }));
        p.tick(10);
        for i in 1..=10 {
            p.client.server_drag(player, DragStep::Move(at(i as f32 * 0.3)));
            p.tick(2);
        }
        p.client.server_drag(player, DragStep::End);
        p.client.play.as_mut().unwrap().ask_host(Request::Idled(120.0));
        p.tick(20);
        p.on_server(
            "assert(_G.seen.DragStart and _G.seen.DragContinue and _G.seen.DragEnd, 'drag events')
             assert(workspace.Handle.Position.X > 2, tostring(workspace.Handle.Position)) assert(_G.idle == 120, tostring(_G.idle))",
        );
        p.on_client("assert(workspace.Handle.Position.X > 2, tostring(workspace.Handle.Position))");
    });
}

#[test]
fn a_guest_steps_the_character_load_character_gives_it() {
    Pair::each(|p| {
        p.on_server("_G.old = ch task.spawn(function() plr:LoadCharacter() end)");
        p.until("the new character", |p| {
            let model = |g: &Game| g.play.as_ref().and_then(|s| s.character.as_ref()).map(|c| c.model);
            model(&p.client).is_some_and(|m| p.server.play.as_ref().is_some_and(|s| s.map.c2s.get(&m).copied() == model(&p.server)))
        });
        p.tick(240);
        p.on_client("hum:MoveTo(root.Position + Vector3.new(30, 0, 0)) _G.from = root.Position");
        p.tick(60);
        p.on_client("assert(root.Position.X - _G.from.X > 8, tostring(root.Position))");
        p.on_server("assert(ch ~= _G.old and _G.old.Parent == nil) assert(ch.HumanoidRootPart.Position.X > 8, tostring(ch.HumanoidRootPart.Position))");
    });
}

#[test]
fn a_kick_reaches_the_guest_and_its_own_reaches_the_server() {
    let kicked = |g: &Game| g.play.as_ref().and_then(|s| s.game.kicked.clone());
    const LEAVES: &str = "game.Players.PlayerRemoving:Connect(function(p, why) _G.left = why end)";
    for own in [false, true] {
        Pair::each(|p| {
            p.on_server(LEAVES);
            if own {
                p.on_client("plr:Kick('enough')");
            } else {
                p.on_server("plr:Kick('enough')");
            }
            p.tick(40);
            assert_eq!(kicked(&p.client).as_deref(), kicked(&p.server).as_deref());
            assert!(kicked(&p.client).is_some_and(|m| m.contains("enough")));
            p.on_server("assert(_G.left == Enum.PlayerExitReason.CreatorKick, tostring(_G.left))");
        });
    }
}

/// What the host steps and the guest only sees gives way to its character, as
/// in one process.
#[test]
fn a_guests_character_pushes_an_npc_its_server_steps() {
    Pair::each(|p| {
        p.on_server(
            "ch.Archivable = true local npc = ch:Clone() for _, d in npc:GetDescendants() do if d:IsA('LuaSourceContainer') then d:Destroy() end end
             npc.Name = 'Npc' npc.Parent = workspace npc:PivotTo(ch.HumanoidRootPart.CFrame + Vector3.new(8, 0, 0)) npc.HumanoidRootPart:SetNetworkOwner(nil)",
        );
        p.tick(90);
        p.on_client("_G.from = root.Position _G.npc = workspace.Npc.HumanoidRootPart.Position hum:MoveTo(root.Position + Vector3.new(40, 0, 0))");
        p.tick(150);
        p.on_client(
            "local walked, pushed = root.Position.X - _G.from.X, (workspace.Npc.HumanoidRootPart.Position - _G.npc).Magnitude
             assert(walked > 12 and pushed > 3, 'walked ' .. walked .. ', pushed it ' .. pushed)",
        );
    });
}

/// An NPC its server took out of the world no longer stands in the way.
#[test]
fn a_guest_walks_where_a_destroyed_npc_stood() {
    Pair::each(|p| {
        p.on_server(
            "ch.Archivable = true for i = 1, 2 do local npc = ch:Clone() for _, d in npc:GetDescendants() do if d:IsA('LuaSourceContainer') then d:Destroy() end end
             npc.Name = 'Npc' .. i npc.Parent = workspace npc:PivotTo(ch.HumanoidRootPart.CFrame + Vector3.new(8 * i, 0, 0)) end",
        );
        p.tick(60);
        p.on_server("workspace.Npc1:Destroy() workspace.Npc2.Parent = nil");
        p.tick(30);
        p.on_client("_G.from = root.Position hum:MoveTo(root.Position + Vector3.new(30, 0, 0))");
        p.tick(100);
        p.on_client("assert(root.Position.X > _G.from.X + 24, 'walked ' .. root.Position.X - _G.from.X)");
    });
}

/// Roblox's InstanceHandle docs: a handle names its target before the client
/// has it, Wait yields until it arrives, and one sent back is equal.
#[test]
fn a_handle_resolves_when_its_instance_arrives() {
    Pair::each(|p| {
        p.on_server(r#"
            local r = Instance.new("RemoteEvent") r.Name = "R" r.Parent = game.ReplicatedStorage
            local late = Instance.new("Part") late.Name = "Late" late.Anchored = true late.Parent = game.ServerStorage
            _G.late = late
            r.OnServerEvent:Connect(function(_, back, own) _G.same, _G.own = back == InstanceHandle.new(late), own end)
            workspace:SetAttribute("Target", late)"#);
        p.tick(30);
        p.on_client(r#"
            local r = game.ReplicatedStorage.R
            r.OnClientEvent:Connect(function(h)
                _G.handle = h
                r:FireServer(h, InstanceHandle.new(Instance.new("Folder")))
                _G.short = h:Wait(0.1)
                _G.found = h:Wait(60)
            end)
            local at = workspace:GetAttribute("Target")
            assert(at ~= nil and at:Get() == nil and at ~= InstanceHandle.new(), "attribute")
            task.spawn(function() _G.attribute = at:Wait() end)
            assert(InstanceHandle.new():Wait() == nil, "empty")
            for _, bad in {0, -1, "x"} do assert(not pcall(at.Wait, at, bad), "timeout") end"#);
        p.on_server("game.ReplicatedStorage.R:FireAllClients(InstanceHandle.new(_G.late))");
        p.tick(40);
        p.on_client("assert(_G.handle and _G.handle:Get() == nil and _G.short == nil and _G.found == nil and _G.handle == workspace:GetAttribute('Target'))");
        p.on_server("assert(_G.same == true and _G.own:Get() == nil and _G.own ~= InstanceHandle.new(), 'back') _G.late.Parent = workspace");
        p.tick(40);
        p.on_client("assert(_G.found and _G.found == workspace.Late and _G.attribute == _G.found and _G.handle:Get() == _G.found, 'arrived')");
    });
}
