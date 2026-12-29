//! A player's process steps its own character: a host and a guest over the
//! QUIC link, and over the in-process one.
use super::*;
use crate::play::network::{Accept, Network};
use crate::play_link::Listener;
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
            // (It is born 100 studs up and falls for about a second, more or
            // less: steps are no measure of when it has landed, and the
            // landing itself can shove it.)
            let stands = "local root = plr.Character.HumanoidRootPart assert(math.abs(root.Position.Y - 3) < 0.1 and root.AssemblyLinearVelocity.Magnitude < 0.1, tostring(root.Position))";
            pair.until_luau(Side::Client, &format!("local plr = game.Players.LocalPlayer {stands}"));
            pair.until_luau(Side::Server, &format!("local plr = game.Players:GetPlayers()[1] {stands}"));
            check(&mut pair);
        }
    }

    fn tick(&mut self, frames: usize) {
        for _ in 0..frames {
            self.host.tick(&mut self.server, &mut (), &self.ctx, 1.0 / 60.0, false).unwrap();
            self.guest.tick(&mut self.client, &mut (), &self.ctx, 1.0 / 60.0, false).unwrap();
            if let Some(&local) = self.client.play.as_ref().and_then(|s| s.map.s2c.get(&s.player)) {
                assert!(self.client.doc.dom.get_by_ref(local).is_some(), "tick must leave the client in front");
            }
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

/// A Script with RunContext Client runs once on a networked client, wherever
/// it lies and whether it was there at the join, comes with the character or
/// later, and again for a client that leaves and joins anew. A disabled one
/// does not, nor do the server's Scripts, and the host runs none for it.
/// LocalScripts run beside them as before.
#[test]
fn a_guest_runs_each_client_context_script_once() {
    let new = || {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game
    };
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (addr, invite) = (listener.addr(), listener.invite());
    let host = Network::Host(Accept::Quic(listener), Vec::new());
    let guest = Network::connect(addr, &invite).unwrap();
    let mut p = Pair { host, guest, server: new(), client: new(), ctx: egui::Context::default() };
    let root = p.server.doc.dom.root_ref();
    let script = |class: &str, name: &str| {
        InstanceBuilder::new(class).with_name(name).with_property(
            "Source",
            "_G.starts = _G.starts or {} _G.starts[script] = (_G.starts[script] or 0) + 1".to_string(),
        )
    };
    let client = |name: &str| script("Script", name).with_property("RunContext", rbx_dom_weak::types::Enum::from_u32(2));
    for (service, folder) in [
        ("ReplicatedStorage", None),
        ("ReplicatedFirst", None),
        ("Workspace", None),
        ("StarterPlayer", Some("StarterCharacterScripts")),
    ] {
        let service = p.server.doc.find_child(root, service).unwrap();
        let at = folder.map_or(service, |f| p.server.doc.find_child(service, f).unwrap());
        p.server.doc.dom.insert(at, client("Client"));
        p.server.doc.dom.insert(at, client("Off").with_property("Disabled", true));
        p.server.doc.dom.insert(at, script("LocalScript", "Local"));
        p.server.doc.dom.insert(at, script("Script", "Legacy"));
        p.server.doc.dom.insert(at, script("Script", "Server").with_property("RunContext", rbx_dom_weak::types::Enum::from_u32(1)));
    }
    p.server.start_play_multi(0, &mut (), false, None);
    for turn in ["Late", "Later"] {
        p.until("the guest's character", |p| {
            p.client.play.as_ref().is_some_and(|s| s.guest.as_ref().is_some_and(|g| g.owns()))
        });
        p.on_server(&format!(
            "local late = game.ReplicatedStorage.Client:Clone() late.Name = '{turn}' late.Parent = workspace"
        ));
        p.tick(30);
        // The same script comes once more, from another place.
        p.on_server(&format!("workspace.{turn}.Parent = game.ReplicatedStorage"));
        p.tick(10);
        p.on_server(&format!("game.ReplicatedStorage.{turn}.Parent = workspace"));
        p.tick(10);
        p.on_client(&format!(
            "local starts = _G.starts or {{}}
            local function ran(script, times) assert((starts[script] or 0) == times, script:GetFullName() .. ' ' .. tostring(starts[script])) end
            for _, at in {{game.ReplicatedStorage, game.ReplicatedFirst, workspace, ch}} do
                ran(at.Client, 1)
                ran(at.Off, 0)
                ran(at.Legacy, 0)
                ran(at.Server, 0)
                ran(at.Local, if at == ch or at == game.ReplicatedFirst then 1 else 0)
            end
            ran(workspace.{turn}, 1)"
        ));
        p.on_server(
            "for script in _G.starts do assert(script.Name == 'Legacy' or script.Name == 'Server', script:GetFullName()) end",
        );
        assert_eq!(p.server.run_luau_client(0, "assert(not _G.starts, 'the host ran it for the guest')"), None);
        p.guest = Network::connect(addr, &invite).unwrap();
        p.client = new();
    }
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
    // The automatic starting distance depends on the adapter (and on which
    // other test first created one). The same view should start streaming
    // the distant part when its draw distance grows, even without a turn.
    use roblox_editor_render::quality::Profile;
    p.client.held_quality = Some(Profile::at(1));
    p.on_server("plr.FrustumStreaming = Enum.FrustumStreamingMode.Enabled");
    p.tick(120);
    p.on_client("assert(plr.FrustumStreaming == Enum.FrustumStreamingMode.Enabled)
        assert(not workspace:FindFirstChild('At1500') and not workspace:FindFirstChild('At-1500'), 'outside the draw distance')");
    p.client.held_quality = Some(Profile::at(5));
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

/// The Physics state is what a script uses that moves the body itself: a
/// climb, a vault, a grapple.
#[test]
fn a_guest_moved_by_its_script_in_the_physics_state_is_there_for_the_server() {
    Pair::each(|p| {
        p.on_client(
            "hum:ChangeState(Enum.HumanoidStateType.Physics) _G.at = root.Position
            _G.lift = game:GetService('RunService').PreSimulation:Connect(function(dt)
                _G.at += Vector3.new(0, 6 * dt, 0)
                root.CFrame, root.AssemblyLinearVelocity = CFrame.new(_G.at), Vector3.new(0, 6, 0)
            end)",
        );
        p.tick(120);
        p.on_client("assert(root.Position.Y > 13, 'lifted to ' .. root.Position.Y)");
        p.on_server("local y = ch.HumanoidRootPart.Position.Y assert(y > 12, 'the server sees it at ' .. y)");
        // Held still up there it sends nothing more.
        p.on_client("_G.lift:Disconnect() root.Anchored = true root.AssemblyLinearVelocity = Vector3.zero");
        p.tick(30);
        let sent = |p: &Pair| p.client.play.as_ref().unwrap().guest.as_ref().unwrap().sent.clone();
        let last = sent(p);
        for _ in 0..30 {
            p.tick(1);
            let now = sent(p);
            assert!(now.as_ref().and_then(|n| n.1).is_some_and(|m| m.pose.pos.y > 13.0), "it stays up there");
            assert!(now == last, "a body at rest is not sent again: {:?} after {:?}", now.map(|n| n.1), last.map(|n| n.1));
        }
        p.on_client("root.Anchored = false hum:ChangeState(Enum.HumanoidStateType.Freefall)");
        p.tick(150);
        p.until_server("math.abs(plr.Character.HumanoidRootPart.Position.Y - 3) < 1");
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
        let guest = p.client.play.as_ref().unwrap();
        assert!(guest.character.is_none(), "a revoked character must not be adopted from the replica");
        p.on_client("_G.y = root.Position.Y root.AssemblyLinearVelocity = Vector3.new(0, 80, 0)");
        p.tick(15);
        p.on_client("assert(math.abs(root.Position.Y - _G.y) < 0.5, 'the server owns it ' .. tostring(root.Position) .. ' from ' .. _G.y)");
        p.on_server("ch.HumanoidRootPart:SetNetworkOwner(plr)");
        p.tick(10);
        p.on_client("_G.y = root.Position.Y root.AssemblyLinearVelocity = Vector3.new(0, 80, 0)");
        p.tick(15);
        p.on_client("assert(root.Position.Y > _G.y + 6, 'its own again')");
    });
}

/// A server's push reaches a guest who runs by then, unknown to the server
/// when it pushed: the run goes on, with the push beside it. A written speed
/// replaces the run.
#[test]
fn a_servers_push_adds_to_the_run_of_a_guest() {
    Pair::each(|p| {
        for (push, runs_on) in [(true, true), (false, false)] {
            p.on_client("hum:MoveTo(root.Position) _G.push, _G.slowest = 0, 99");
            p.tick(40);
            p.on_client("hum:MoveTo(root.Position + Vector3.new(60, 0, 0))");
            for _ in 0..12 {
                p.guest.tick(&mut p.client, &mut (), &p.ctx, 1.0 / 60.0, false).unwrap();
            }
            p.on_client("assert(root.AssemblyLinearVelocity.X > 14, `runs at {root.AssemblyLinearVelocity}`)");
            p.on_server(if push {
                "local r = ch.HumanoidRootPart for _ = 1, 2 do r:ApplyImpulse(Vector3.new(0, 0, 15) * r.AssemblyMass) end"
            } else {
                "ch.HumanoidRootPart.AssemblyLinearVelocity = Vector3.new(0, 0, 30)"
            });
            for _ in 0..12 {
                p.tick(1);
                p.on_client(
                    "local v = root.AssemblyLinearVelocity
                     if v.Z > 5 then _G.slowest = math.min(_G.slowest, v.X) end _G.push = math.max(_G.push, v.Z)",
                );
            }
            p.on_client(&format!("assert(_G.push > 15 and (_G.slowest > 12) == {runs_on}, `pushed at {{_G.push}}, running at {{_G.slowest}}`)"));
        }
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

/// The server moves a car whose parts, driver and first pose the player's
/// machine has still to hear of: all of it comes in one frame.
#[test]
fn a_vehicle_moved_before_its_driver_has_it_stays_there() {
    Pair::each(|p| {
        p.on_server("local car = Instance.new('Model') car.Name = 'Car' local s = Instance.new('Seat') s.Name = 'Sit' s.Size = Vector3.new(4, 1, 6) s.Position = ch.HumanoidRootPart.Position + Vector3.new(0, 2, 0) s.Parent = car car.PrimaryPart = s car.Parent = workspace s:Sit(ch.Humanoid)");
        let alone = |p: &mut Pair| p.host.tick(&mut p.server, &mut (), &p.ctx, 1.0 / 60.0, false).unwrap();
        for _ in 0..3 {
            alone(p);
        }
        p.on_server("workspace.Car:PivotTo(CFrame.new(60, 5, 0))");
        alone(p);
        p.tick(60);
        let there = "local s, r = workspace.Car.Sit, plr.Character.HumanoidRootPart assert(math.abs(s.Position.X - 60) < 3, 'the seat ' .. tostring(s.Position)) assert((r.Position - s.Position).Magnitude < 5, 'its driver ' .. tostring(r.Position))";
        p.on_server(there);
        p.on_client(there);
    });
}

/// A car replaced by its next model in one step: the seat its driver sits in is destroyed
/// and the new one asked to seat them, and an NPC beside them alike.
#[test]
fn a_replaced_seat_hands_its_sitter_to_the_new_one() {
    Pair::each(|p| {
        p.on_server("
            function _G.car(x, name, humanoid)
                local old = workspace:FindFirstChild(name) if old then old:Destroy() end
                local s = Instance.new('Seat') s.Name = name s.Size = Vector3.new(4, 1, 4) s.Anchored = true s.Position = Vector3.new(x, 3, 0) s.Parent = workspace
                s:Sit(humanoid)
            end
            local npc = game.Players:CreateHumanoidModelFromDescription(Instance.new('HumanoidDescription'), Enum.HumanoidRigType.R15) npc.Name = 'Npc' npc.Parent = workspace npc:PivotTo(CFrame.new(40, 5, 0))
            _G.car(20, 'Theirs', ch.Humanoid) _G.car(40, 'Its', npc.Humanoid)");
        p.tick(40);
        let seated = "for name, h in { Theirs = ch.Humanoid, Its = workspace.Npc.Humanoid } do local s = workspace[name] assert(h.SeatPart == s and h.Sit and s.Occupant == h and s:FindFirstChild('SeatWeld'), name .. ' seat: ' .. tostring(h.SeatPart) .. ' ' .. tostring(h.Sit)) end";
        p.on_server(seated);
        p.on_server("_G.car(24, 'Theirs', ch.Humanoid) _G.car(44, 'Its', workspace.Npc.Humanoid)");
        p.tick(60);
        p.on_server(seated);
        p.on_client("assert(hum.SeatPart == workspace.Theirs and hum:GetState() == Enum.HumanoidStateType.Seated, tostring(hum.SeatPart) .. ' ' .. hum:GetState().Name) assert((root.Position - workspace.Theirs.Position).Magnitude < 5, 'beside its seat')");
    });
}

/// The server moves a car in the air while its driver's machine is silent for
/// half a second: the seat waits for that machine, and the driver with it.
#[test]
fn a_vehicle_waits_for_a_late_driver_with_the_driver_in_it() {
    Pair::each(|p| {
        p.on_server("for _, x in {0, 400} do local f = Instance.new('Part') f.Anchored = true f.Size = Vector3.new(300, 2, 300) f.Position = Vector3.new(x, 60, 0) f.Parent = workspace end");
        p.on_client("root.CFrame = CFrame.new(0, 160, 0)");
        p.tick(30);
        p.on_server("local car = Instance.new('Model') car.Name = 'Car' local s = Instance.new('Seat') s.Name = 'Sit' s.Size = Vector3.new(4, 1, 6) s.Position = ch.HumanoidRootPart.Position - Vector3.new(0, 2, 0) s.Parent = car car.PrimaryPart = s car.Parent = workspace s:Sit(ch.Humanoid)");
        p.tick(24);
        p.on_server("workspace.Car:PivotTo(CFrame.new(400, 90, 0))");
        let there = "local s, r = workspace.Car.Sit, plr.Character.HumanoidRootPart assert(math.abs(s.Position.X - 400) < 60 and s.Position.Y < 95, 'the seat ' .. tostring(s.Position)) assert((r.Position - s.Position).Magnitude < 5, 'its driver ' .. tostring(r.Position) .. ' beside ' .. tostring(s.Position))";
        for _ in 0..30 {
            p.host.tick(&mut p.server, &mut (), &p.ctx, 1.0 / 60.0, false).unwrap();
        }
        p.on_server(there);
        for _ in 0..8 {
            p.tick(10);
            p.on_server(there);
        }
        p.on_client(there);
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
        p.until_client("plr.Backpack:FindFirstChild('Sword')");
        p.on_client("hum:EquipTool(plr.Backpack.Sword)");
        p.until_server("plr.Character:FindFirstChild('Sword')");
        // The server's Motor6D.Transform is what its Animator plays, so its
        // parts are where the player's are.
        p.until_server("plr.Character.HumanoidRootPart.CFrame:PointToObjectSpace(plr.Character.RightHand.Position).Z < -0.5, 'the arm never rose'");
        p.on_client("hum:UnequipTools()");
        p.until_server("plr.Backpack:FindFirstChild('Sword')");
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
    use roblox_editor_engine::runtime::domains::world::drag::Hand;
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
        let hand = Hand { player: p.client.play.as_ref().unwrap().player, finger: None };
        // (the default DragStyle, TranslatePlane: a level plane, from above)
        let at = |x: f32| Cursor {
            origin: Vec3::new(x, 20.0, -12.0),
            dir: Vec3::NEG_Y,
            view: Xform { pos: Vec3::new(x, 20.0, -12.0), rot: Mat3::IDENTITY },
            mode: false,
            touch: false,
        };
        assert!(p.client.server_drag(hand, DragStep::Start { part: handle, hit: Vec3::new(0.0, 4.0, -12.0), normal: Vec3::Y, at: at(0.0) }));
        p.tick(10);
        for i in 1..=10 {
            p.client.server_drag(hand, DragStep::Move(at(i as f32 * 0.3)));
            p.tick(2);
        }
        p.client.server_drag(hand, DragStep::End);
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
/// in one process. Two round bodies head on slide off each other sooner or later,
/// so walls beside the path keep them in line.
#[test]
fn a_guests_character_pushes_an_npc_its_server_steps() {
    Pair::each(|p| {
        p.on_server(
            "ch.Archivable = true local npc = ch:Clone() for _, d in npc:GetDescendants() do if d:IsA('LuaSourceContainer') then d:Destroy() end end
             npc.Name = 'Npc' npc.Parent = workspace npc:PivotTo(ch.HumanoidRootPart.CFrame + Vector3.new(8, 0, 0)) npc.HumanoidRootPart:SetNetworkOwner(nil)
             for _, side in {-1, 1} do local wall = Instance.new('Part') wall.Anchored = true wall.Size = Vector3.new(80, 12, 1)
             wall.CFrame = CFrame.new(ch.HumanoidRootPart.Position + Vector3.new(20, 0, side * 2.6)) wall.Parent = workspace end",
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

/// Limbs that hang on their joints alone, far over the ground.
const LIMP: &str = r#"
    for _, j in ch:GetDescendants() do
        if j:IsA("AnimationConstraint") and j.Name ~= "Root" and j.Name ~= "Waist" then
            j.IsKinematic = false
            j.MaxForce, j.MaxTorque = 0, 0
        end
    end
    ch:PivotTo(CFrame.new(0, 400, 0))
"#;

/// What a guest sees of its ragdoll in the half second after `push`: how fast
/// each hand went from the trunk at most, and between them by how much the
/// trunk changed its speed in the step in which the right hand changed its own
/// the most, for every kind of link. Measuring relative to the trunk removes
/// the motion of the whole rig.
fn pushed_ragdoll(push: impl Fn(&mut Pair)) -> Vec<[f32; 3]> {
    let seen = std::cell::RefCell::new(Vec::new());
    Pair::each(|p| {
        // All three trials start from the same neutral pose, even when the
        // default fall and idle clips arrive on different network frames.
        p.on_client(
            "local animate = ch:FindFirstChild('Animate')
             if animate then animate.Enabled = false end
             for _, track in hum.Animator:GetPlayingAnimationTracks() do track:Stop(0) end
             for _, j in ch:GetDescendants() do
                 if j:IsA('AnimationConstraint') or j:IsA('Motor6D') then j.Transform = CFrame.identity end
             end",
        );
        p.tick(4);
        // Keep the measurements in one reference frame for every link. In
        // free fall the root can move several studs in one network tick.
        p.on_server("workspace.Gravity = 0");
        p.on_server(LIMP);
        p.tick(20);
        p.on_client("hum:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false) hum:ChangeState(Enum.HumanoidStateType.Ragdoll)");
        p.tick(60);
        // How far a push swings an arm depends on how the arm hangs, and that
        // differs from run to run: every push meets the same body at rest.
        p.on_client(
            "local placed, more = { [root] = root.CFrame }, true
             while more do
                 more = false
                 for _, j in ch:GetDescendants() do
                     if j:IsA('AnimationConstraint') and placed[j.Attachment0.Parent] and not placed[j.Attachment1.Parent] then
                         placed[j.Attachment1.Parent] = placed[j.Attachment0.Parent] * j.Attachment0.CFrame * j.Attachment1.CFrame:Inverse()
                         more = true
                     end
                 end
             end
             for part, at in placed do
                 part.CFrame, part.AssemblyLinearVelocity, part.AssemblyAngularVelocity = at, Vector3.zero, Vector3.zero
             end",
        );
        p.tick(4);
        p.on_client(
            "assert(hum:GetState() == Enum.HumanoidStateType.Ragdoll, hum:GetState().Name)
             _G.most, _G.body, _G.other = 0, 0, 0
             local jump, hand, trunk = 0, ch.RightHand.AssemblyLinearVelocity, ch.UpperTorso.AssemblyLinearVelocity
             _G.watch = game:GetService('RunService').Heartbeat:Connect(function()
                 _G.most = math.max(_G.most, (ch.RightHand.AssemblyLinearVelocity - ch.UpperTorso.AssemblyLinearVelocity).Magnitude)
                 local hands, trunks = ch.RightHand.AssemblyLinearVelocity, ch.UpperTorso.AssemblyLinearVelocity
                 if (hands - hand).Magnitude > jump then
                     jump, _G.body = (hands - hand).Magnitude, (trunks - trunk).Magnitude
                 end
                 hand, trunk = hands, trunks
                 _G.other = math.max(_G.other, (ch.LeftHand.AssemblyLinearVelocity - ch.UpperTorso.AssemblyLinearVelocity).Magnitude)
             end)",
        );
        push(p);
        p.tick(30);
        let told = p.client.run_luau(Side::Client, "_G.watch:Disconnect() error(`={_G.most} {_G.body} {_G.other}`, 0)").unwrap();
        let numbers: Vec<f32> = told.split_once('=').unwrap().1.split_whitespace().map(|n| n.parse().unwrap()).collect();
        seen.borrow_mut().push(numbers.try_into().unwrap());
    });
    seen.into_inner()
}

/// A server script pushes one limb of a player's ragdoll, which the player
/// steps: it swings as if the player's own script had pushed it, and the body
/// is not thrown with it.
#[test]
fn a_server_pushes_one_limb_of_a_guests_ragdoll() {
    let push = "ch.RightHand:ApplyImpulse(Vector3.new(0, 0, 8)) ch.LeftHand.AssemblyLinearVelocity += Vector3.new(0, 0, 25)";
    let rest = pushed_ragdoll(|_| {});
    let own = pushed_ragdoll(|p| p.on_client(push));
    let told = pushed_ragdoll(|p| p.on_server(push));
    for ((rest, own), told) in rest.iter().zip(&own).zip(&told) {
        assert!(own[0] > 2.0 && own[0] > 2.0 * rest[0], "the push shows: {rest:?} {own:?}");
        assert!((told[0] - own[0]).abs() < 0.3 * own[0], "as the player's own push {own:?}: {told:?}");
        // How much of a speed a hand keeps depends on how its arm hangs just then.
        assert!(told[2] > 2.0 && told[2] > 2.0 * rest[2], "the speed shows: {rest:?} {told:?}");
        // Either trunk can be almost motionless in zero gravity. Bound both
        // kicks by 4% of the smaller hand speed instead of dividing by one
        // nearly zero trunk speed. A whole-body push would fail on either link.
        assert!(told[1].max(own[1]) < 0.04 * told[0].min(own[0]), "the body stays: {own:?} {told:?}");
    }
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

/// Two players pull two DragDetectors of one assembly that one of them owns:
/// it moves for both, each keeps its own when the other lets go, and its owner
/// simulates it again afterwards.
#[test]
fn two_players_drag_one_assembly() {
    use crate::play::drag_input::{Cursor, DragStep};
    use roblox_editor_engine::runtime::domains::world::drag::Hand;
    Pair::each(|p| {
        p.on_server(
            "local function half(name, x)
                local q = Instance.new('Part') q.Name, q.Size, q.Position = name, Vector3.new(2, 2, 2), Vector3.new(x, 1.1, -12)
                q.CustomPhysicalProperties = PhysicalProperties.new(0.7, 0, 0, 100, 1)
                -- (a guest is handed plain parts only: the detector is their Model's)
                local m = Instance.new('Model') q.Parent = m Instance.new('DragDetector', m) m.Parent = workspace return q
             end
             local l, r = half('Left', -4), half('Right', 4)
             _G.left, _G.right = l, r local w = Instance.new('WeldConstraint') w.Part0, w.Part1, w.Parent = l, r, l
             Instance.new('Folder', workspace).Name = 'Other'
             l:SetNetworkOwner(plr)",
        );
        p.server.server_front();
        let d = &p.server.doc;
        let [left, right, other] = ["Left", "Right", "Other"].map(|n| d.find_named(d.workspace().unwrap(), n).unwrap());
        let players = d.find_child(d.dom.root_ref(), "Players").unwrap();
        let mut here = d.dom.get_by_ref(players).unwrap().children().iter().copied();
        let guest = here.find(|&c| d.class_of(c).is_some_and(|c| c == "Player")).unwrap();
        p.server.shown_front();
        let owned = move |p: &Pair| p.server.play.as_ref().unwrap().physics.remote_held(left, guest);
        p.until("the guest to own it", owned);
        let at = |x: f32, z: f32| Cursor {
            origin: Vec3::new(x, 20.0, z),
            dir: Vec3::NEG_Y,
            view: Xform { pos: Vec3::new(x, 20.0, z), rot: Mat3::IDENTITY },
            mode: false,
            touch: true,
        };
        let begin = |part: Ref, x: f32| DragStep::Start { part, hit: Vec3::new(x, 2.1, -12.0), normal: Vec3::Y, at: at(x, -12.0) };
        // (the second player stands in at the host)
        let (one, two) = (Hand { player: guest, finger: Some(1) }, Hand { player: other, finger: Some(1) });
        let drag = |p: &mut Pair, hand: Hand, step: DragStep| {
            p.server.server_front();
            let took = p.server.server_drag(hand, step);
            p.server.shown_front();
            took
        };
        assert!(drag(p, one, begin(left, -4.0)));
        drag(p, one, DragStep::Move(at(-1.0, -12.0)));
        p.tick(120);
        p.on_server("local l, r = _G.left.Position, _G.right.Position assert(math.abs(l.X + 1) < 0.3 and math.abs(r.X - 7) < 0.3, tostring(l) .. tostring(r)) assert(_G.left:GetNetworkOwner() == plr)");
        assert!(!owned(p), "the server moves it");
        assert!(!drag(p, two, begin(left, -1.0)), "somebody has it");
        assert!(drag(p, two, begin(right, 7.0)));
        drag(p, one, DragStep::Move(at(-1.0, -15.0)));
        drag(p, two, DragStep::Move(at(7.0, -15.0)));
        p.tick(120);
        p.on_server("for _, q in {_G.left, _G.right} do assert(math.abs(q.Position.Z + 15) < 0.3, tostring(q.Position)) end");
        drag(p, one, DragStep::End);
        p.tick(30);
        drag(p, two, DragStep::Move(at(9.0, -15.0)));
        p.tick(120);
        p.on_server("assert(math.abs(_G.right.Position.X - 9) < 0.3, tostring(_G.right.Position))");
        assert!(!owned(p), "the other one still drags");
        drag(p, two, DragStep::End);
        p.until("its owner to have it again", owned);
    });
}

/// A guest that says it drags moves only what its server lets it: every
/// message here goes out whatever the guest's own client would have said.
#[test]
fn the_server_decides_what_a_guest_drags() {
    use crate::play::drag_input::{Cursor, DragStep};
    use roblox_editor_engine::runtime::domains::world::drag::Hand;
    const REFUSED: [&str; 7] = ["Plain", "Disabled", "Nobody", "Scripted", "Local", "Far", "Beside"];
    Pair::each(|p| {
        p.on_server(
            "_G.starts, _G.asked = {}, 0
             local function block(name, x, z)
                local q = Instance.new('Part') q.Name, q.Size, q.Position, q.Anchored = name, Vector3.new(2, 2, 2), Vector3.new(x, 3, z), true
                q.Parent = workspace
                if name == 'Plain' then return end
                local d = Instance.new('DragDetector', q)
                d.DragStart:Connect(function(who) _G.starts[name] = who == plr end)
                return d
             end
             block('Plain', -12, -12)
             block('Disabled', -9, -12).Enabled = false
             block('Nobody', -6, -12).PermissionPolicy = Enum.DragDetectorPermissionPolicy.Nobody
             local s = block('Scripted', -3, -12)
             s.PermissionPolicy = Enum.DragDetectorPermissionPolicy.Scriptable
             s:SetPermissionPolicyFunction(function(who, part) _G.asked += 1 return not (who == plr and part.Name == 'Scripted') end)
             block('Local', 0, -12).RunLocally = true
             block('Far', 3, -90)
             block('Beside', 6, -12)
             local line = block('Line', 9, -12)
             line.DragStyle, line.Orientation = Enum.DragDetectorDragStyle.TranslateLine, Vector3.zero
             line.MinDragTranslation, line.MaxDragTranslation = Vector3.new(-1, 0, 0), Vector3.new(4, 0, 0)",
        );
        p.tick(60);
        p.client.server_front();
        let named = |p: &Pair, name: &str| {
            let d = &p.client.doc;
            d.find_named(d.workspace().unwrap(), name).unwrap()
        };
        let parts = REFUSED.map(|name| named(p, name));
        let line = named(p, "Line");
        p.client.shown_front();
        let player = p.client.play.as_ref().unwrap().player;
        let at = |x: f32, z: f32| Cursor {
            origin: Vec3::new(x, 20.0, z),
            dir: Vec3::NEG_Y,
            view: Xform { pos: Vec3::new(x, 20.0, z), rot: Mat3::IDENTITY },
            mode: false,
            touch: true,
        };
        let press = |part: Ref, x: f32, z: f32| DragStep::Start { part, hit: Vec3::new(x, 4.0, z), normal: Vec3::Y, at: at(x, z) };
        for (i, (name, part)) in REFUSED.into_iter().zip(parts).enumerate() {
            let hand = Hand { player, finger: Some(i as u32) };
            let z = if name == "Far" { -90.0 } else { -12.0 };
            // (a point nowhere near the part it names)
            let x = i as f32 * 3.0 - 12.0 + if name == "Beside" { 40.0 } else { 0.0 };
            p.client.server_drag(hand, press(part, x, z));
            p.client.server_drag(hand, DragStep::Move(at(x + 5.0, z + 5.0)));
        }
        let hand = Hand { player, finger: Some(20) };
        p.client.server_drag(hand, press(line, 9.0, -12.0));
        // Far along its line, and far off it.
        p.client.server_drag(hand, DragStep::Move(Cursor { dir: Vec3::new(0.0, -1.0, 0.5), ..at(60.0, -12.0) }));
        p.until_server("workspace.Line.Position.X > 9");
        p.tick(10);
        for (i, name) in REFUSED.into_iter().enumerate() {
            let z = if name == "Far" { -90 } else { -12 };
            p.on_server(&format!(
                "local at = workspace.{name}.Position assert(not _G.starts.{name} and at == Vector3.new({}, 3, {z}), '{name} ' .. tostring(at))",
                i as i32 * 3 - 12
            ));
        }
        p.on_server("assert(_G.asked == 1 and _G.starts.Line) local at = workspace.Line.Position assert((at - Vector3.new(13, 3, -12)).Magnitude < 1e-3, tostring(at))");
        // Switched off while it is dragged: over, whatever the guest goes on to say.
        p.on_server("workspace.Line.DragDetector.Enabled = false");
        p.tick(5);
        p.client.server_drag(hand, DragStep::Move(at(10.0, -12.0)));
        p.tick(20);
        p.on_server("assert(math.abs(workspace.Line.Position.X - 13) < 1e-3, tostring(workspace.Line.Position))");
    });
}

/// Whoever hears Landed reads the speed the character came with, not what its legs left of it: the
/// default sound script plays the landing from 75 studs/s on.
#[test]
fn a_guest_lands_with_the_speed_of_its_fall() {
    Pair::each(|p| {
        p.on_client(
            "hum.StateChanged:Connect(function(_, new)
                 if new == Enum.HumanoidStateType.Landed then _G.v, _G.state = -root.AssemblyLinearVelocity.Y, hum:GetState() end
             end)
             game:GetService('RunService').Heartbeat:Connect(function()
                 if _G.v then _G.played = _G.played or root.Landing.Playing end
             end)",
        );
        p.until_client("plr.Character.HumanoidRootPart:FindFirstChild('Landing') ~= nil");
        for height in [8, 40, 100, 420] {
            // Isolate this drop from the last one, including the fall at spawn.
            // The sound script can run without a local decoder or an audio file.
            p.on_client("root.Landing:Stop()");
            p.until_client("not plr.Character.HumanoidRootPart.Landing.Playing");
            p.on_client(&format!("_G.v, _G.played, _G.rest = nil, nil, _G.rest or root.Position.Y root.CFrame = CFrame.new(0, _G.rest + {height}, 40) root.AssemblyLinearVelocity = Vector3.zero"));
            p.until_client("_G.v");
            p.tick(90);
            p.on_client(&format!(
                "local fell = math.sqrt(2 * workspace.Gravity * {height})
                 assert(_G.state == Enum.HumanoidStateType.Landed, tostring(_G.state))
                 -- (the legs feel the floor before the body is down to its rest, or in the frame
                 -- after it: by then it has gained one frame's fall)
                 assert(_G.v > fell * 0.8 and _G.v < fell + workspace.Gravity / 60, `{height} studs: landed at {{_G.v}}, fell at {{fell}}`)
                 assert((_G.played == true) == (_G.v > 75), `{height} studs: the landing sound at {{_G.v}}`)"
            ));
        }
    });
}

/// A body has the velocity a script gave it at once, before physics has heard of it; another
/// process reads it from the first frame it sees the body, and what the body does later.
#[test]
fn a_new_bodys_velocity_reads_at_once_on_both_sides() {
    Pair::each(|p| {
        p.on_client(r#"
            local seen = game:GetService("ReplicatedStorage")
            game:GetService("RunService").Heartbeat:Connect(function()
                for _, name in {"Before", "After", "Late", "Copy", "Belt"} do
                    local part = workspace:FindFirstChild(name)
                    if part and seen:GetAttribute(name) == nil then
                        seen:SetAttribute(name, `{part.AssemblyLinearVelocity.Z // 10} {math.round(part.AssemblyAngularVelocity.Y)}`)
                    end
                end
            end)
        "#);
        let read = r#"
            local function read(part)
                return `{part.AssemblyLinearVelocity.Z // 10} {math.round(part.AssemblyAngularVelocity.Y)} {part.Velocity.Z // 10} {math.round(part.RotVelocity.Y)} {part:GetVelocityAtPosition(part.Position).Z // 10}`
            end
        "#;
        p.on_server(&format!(r#"{read}
            local wrong = {{}}
            local function new(name, x)
                local part = Instance.new("Part")
                part.Name, part.Size, part.Position = name, Vector3.new(4, 2, 4), Vector3.new(x, 900, 0)
                return part
            end
            local function push(part)
                part.AssemblyLinearVelocity = Vector3.new(0, 0, 45)
                part.AssemblyAngularVelocity = Vector3.new(0, 5, 0)
            end
            local function check(part)
                if read(part) ~= "4 5 4 5 4" then table.insert(wrong, `{{part.Name}}: {{read(part)}}`) end
            end
            local before = new("Before", 100)
            push(before)
            before.Parent = workspace
            check(before)
            local after = new("After", 120)
            after.Parent = workspace
            push(after)
            check(after)
            local belt = new("Belt", 140)
            belt.Anchored, belt.Parent = true, workspace
            push(belt)
            check(belt)
            local late = new("Late", 160)
            late.Parent = game:GetService("ServerStorage")
            push(late)
            assert(#wrong == 0, table.concat(wrong, ", "))
        "#));
        p.tick(3);
        p.on_server(&format!(r#"{read}
            local late = game:GetService("ServerStorage").Late
            late.Parent = workspace
            local copy = workspace.After:Clone()
            copy.Name, copy.Position, copy.Parent = "Copy", Vector3.new(180, 900, 0), workspace
            assert(read(late) == "4 5 4 5 4" and read(copy) == "4 5 4 5 4", `late {{read(late)}}, copy {{read(copy)}}`)
        "#));
        p.until_client("workspace:FindFirstChild('Copy')");
        p.tick(3);
        p.on_client(&format!(r#"{read}
            local seen = game:GetService("ReplicatedStorage")
            local wrong = {{}}
            for _, name in {{"Before", "After", "Late", "Copy", "Belt"}} do
                local first, now = seen:GetAttribute(name), read(workspace[name])
                if first ~= "4 5" or now ~= "4 5 4 5 4" then table.insert(wrong, `{{name}}: first {{first}}, now {{now}}`) end
            end
            assert(#wrong == 0, table.concat(wrong, ", "))
        "#));
    });
}

/// A guest's own NoCollisionConstraint between its character and a wall of the server's.
#[test]
fn a_guests_no_collision_pair_lets_its_character_through() {
    Pair::each(|p| {
        p.on_server("local w = Instance.new('Part') w.Name, w.Anchored, w.Size, w.Position, w.Parent = 'Wall', true, Vector3.new(1, 20, 30), Vector3.new(100, 10, 0), workspace");
        p.until_client("workspace:FindFirstChild('Wall')");
        let walk = "root.CFrame = CFrame.new(88, root.Position.Y, 0) hum:MoveTo(Vector3.new(115, 0, 0))";
        p.on_client(walk);
        p.tick(150);
        p.on_client("assert(root.Position.X < 100, 'the wall stops it, not at ' .. root.Position.X)");
        p.on_client(&format!(
            "for _, x in ch:GetDescendants() do if x:IsA('BasePart') then
                local pair = Instance.new('NoCollisionConstraint')
                pair.Part0, pair.Part1, pair.Parent = x, workspace.Wall, x
            end end {walk}"
        ));
        p.tick(150);
        p.on_client("assert(root.Position.X > 101, 'through the wall, not at ' .. root.Position.X)");
        p.on_server("assert(ch.HumanoidRootPart.Position.X > 101, 'the server sees ' .. ch.HumanoidRootPart.Position.X)");
    });
}

/// Another machine's player that walked is found where it is:
/// by the server and by itself; and a body of the server in the guest's picture.
#[test]
fn a_guests_body_is_found_where_it_walked() {
    use crate::play::moved_parts_tests::LOOK;
    Pair::each(|p| {
        let body = "for _, x in ch:GetChildren() do if x:IsA('BasePart') and x.Name ~= 'HumanoidRootPart' then";
        // (a server body the guest sees, beside the guest's own the server sees)
        p.on_server("ch.Archivable = true local npc = ch:Clone() npc.Name = 'Npc' npc:PivotTo(ch:GetPivot() + Vector3.new(0, 0, 30)) npc.Parent = workspace");
        p.until_client("workspace:FindFirstChild('Npc') and workspace.Npc:FindFirstChild('Head')");
        p.tick(30);
        let start = format!("{LOOK} {body} start(x.Name, x) end end ch = workspace.Npc {body} start('Npc' .. x.Name, x) end end");
        p.on_server(&start);
        p.on_client(&start);
        p.on_client("hum:MoveTo(root.Position + Vector3.new(60, 0, 0))");
        p.on_server("local npc = workspace.Npc npc.Humanoid:MoveTo(npc:GetPivot().Position + Vector3.new(60, 0, 0))");
        p.tick(120);
        let moved = format!("{LOOK} {body} moved(x.Name, x) end end ch = workspace.Npc {body} moved('Npc' .. x.Name, x) end end");
        p.on_server(&moved);
        p.on_client(&moved);
    });
}

/// A guest's character that the engine loads anew, and one that died.
#[test]
fn a_guests_new_body_is_found() {
    use crate::play::moved_parts_tests::LOOK;
    Pair::each(|p| {
        let found = format!("{LOOK} for _, x in ch:GetChildren() do if x:IsA('BasePart') then here(x.Name, x) end end");
        p.on_server(&found);
        p.on_client(&format!("_G.old = ch {found}"));
        for again in ["plr:LoadCharacter()", "game.Players.RespawnTime = 1 ch.Humanoid.Health = 0"] {
            p.on_server(&format!("_G.old = ch {again}"));
            p.until_server("plr.Character and plr.Character ~= _G.old and plr.Character.Humanoid.Health > 0");
            p.until_client("plr.Character and plr.Character ~= _G.old and plr.Character:FindFirstChild('Head')");
            p.tick(30);
            p.on_server(&found);
            p.on_client(&format!("_G.old = ch {found}"));
        }
    });
}

/// Parts that stream in at a guest are found, those that streamed out are not.
#[test]
fn a_guest_finds_what_streamed_in_and_not_what_streamed_out() {
    use crate::play::moved_parts_tests::LOOK;
    for (host, guest) in Pair::links() {
        let new = || {
            let mut game = Game::new(None);
            game.fixed_dt = Some(1.0 / 60.0);
            game
        };
        let mut p = Pair { host, guest, server: new(), client: new(), ctx: egui::Context::default() };
        let ws = p.server.doc.workspace().unwrap();
        let props = &mut p.server.doc.dom.get_by_ref_mut(ws).unwrap().properties;
        props.insert("StreamingEnabled".into(), Variant::Bool(true));
        props.insert("StreamingMinRadius".into(), Variant::Int32(64));
        props.insert("StreamingTargetRadius".into(), Variant::Int32(256));
        props.insert("StreamOutBehavior".into(), Variant::Enum(rbx_dom_weak::types::Enum::from_u32(2)));
        p.server.start_play_multi(0, &mut (), false, None);
        p.on_server(&format!("{LOOK}
            part('Leaf', Vector3.one * 2, Vector3.new(1500, 10, 0), true)
            local kit = Instance.new('Model') kit.Name = 'Kit'
            part('Inner', Vector3.one * 2, Vector3.new(1500, 10, 20), true, kit)
            kit.Parent = workspace"));
        p.until("the guest's character", |p| {
            p.client.play.as_ref().is_some_and(|s| s.guest.as_ref().is_some_and(|g| g.owns()))
        });
        p.tick(60);
        let nothing = format!("{LOOK} empty('Leaf', Vector3.new(1500, 10, 0)) empty('Kit', Vector3.new(1500, 10, 20))");
        p.on_client(&nothing);
        for _ in 0..2 {
            p.on_server("ch.HumanoidRootPart.Anchored = true ch:PivotTo(CFrame.new(1500, 30, 60))");
            p.until_client("workspace:FindFirstChild('Leaf') and workspace:FindFirstChild('Kit') and workspace.Kit:FindFirstChild('Inner')");
            p.tick(2);
            p.on_client(&format!("{LOOK} here('Leaf', workspace.Leaf) here('Inner', workspace.Kit.Inner)"));
            p.on_server("ch:PivotTo(CFrame.new(0, 30, 60))");
            p.until_client("not workspace:FindFirstChild('Leaf') and not (workspace:FindFirstChild('Kit') and workspace.Kit:FindFirstChild('Inner'))");
            p.tick(2);
            p.on_client(&nothing);
        }
    }
}
