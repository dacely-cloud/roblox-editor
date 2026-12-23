//! BasePart:BindToCollisionSummaries in Play: the physics records the
//! contacts of the parts either side subscribed, and each side hears of the
//! collisions it owns, once a frame (nothing is replicated: Roblox docs).

use super::*;
use roblox_editor_physics::solver::summary::ContactSummary;

impl PlaySession {
    /// Gives the physics the parts either side subscribed.
    pub(super) fn sync_summary_parts(&mut self) {
        let subscribed = |side: Option<&SideState>| {
            side.and_then(|s| s.with_world(|w| w.summary_refs.clone())).unwrap_or_default()
        };
        let mut parts = subscribed(self.server.as_ref());
        let mut client = |side: Option<&SideState>, map: &RepMap, sim: &mut roblox_editor_physics::physics::client::ClientSim| {
            let own = subscribed(side);
            parts.extend(own.iter().filter_map(|r| map.c2s.get(r)).copied());
            sim.set_summary_parts(own);
        };
        client(self.client.as_ref(), &self.map, &mut self.client_sim);
        for slot in self.client_slots.iter_mut().flatten() {
            client(slot.side.as_ref(), &slot.map, &mut slot.client_sim);
        }
        self.physics.set_summary_parts(parts);
    }

    /// The player whose client simulates `part`; none for the server's.
    fn simulating_player(&self, doc: &Document, part: Ref) -> Ref {
        if let Some(&model) = self.physics.hums.of_part.get(&part) {
            let has = |c: &Option<Character>| c.as_ref().is_some_and(|c| c.model == model);
            if has(&self.character) {
                return if self.character_server_owned(doc) { Ref::none() } else { self.player };
            }
            if let Some(slot) = self.client_slots.iter().flatten().find(|s| has(&s.character)) {
                return if self.authority.server { Ref::none() } else { slot.player };
            }
        }
        if self.guest.is_some() {
            return if self.physics.owned().contains(&part) { self.player } else { Ref::none() };
        }
        let Some(w) = self.server.as_ref().and_then(|s| s.world.as_ref()) else { return Ref::none() };
        w.network_owners.owner(roblox_editor_engine::runtime::domains::world::part::with_graph(doc, |g| g.ownership_root(doc, part)))
    }

    /// Splits a step's summaries: the server's own are returned, a client's
    /// wait for its phase under its own refs.
    pub(super) fn route_summaries(&mut self, doc: &Document, all: Vec<ContactSummary>) -> Vec<ContactSummary> {
        let mut server = Vec::new();
        for c in all {
            let owner = [c.part, c.other].into_iter().map(|r| self.simulating_player(doc, r)).find(|p| p.is_some());
            let Some(owner) = owner else {
                server.push(c);
                continue;
            };
            let (map, out) = if owner == self.player {
                (&self.map, &mut self.client_summaries)
            } else if let Some(slot) = self.client_slots.iter_mut().flatten().find(|s| s.player == owner && s.side.is_some()) {
                (&slot.map, &mut slot.client_summaries)
            } else {
                continue; // a guest's, which hears of it from its own physics
            };
            if let (Some(&part), Some(&other)) = (map.s2c.get(&c.part), map.s2c.get(&c.other)) {
                out.push(ContactSummary { part, other, ..c });
            }
        }
        server
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roblox_editor_engine::runtime::security::GAME;

    fn tick(game: &mut Game, ctx: &egui::Context, n: usize) {
        for _ in 0..n {
            ctx.begin_pass(egui::RawInput { focused: true, ..Default::default() });
            game.play_tick(ctx, 1.0 / 60.0, &mut (), true, false);
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
        }
    }

    fn run(game: &mut Game, side: Side, code: &str) {
        assert_eq!(game.run_luau_as(side, code, GAME), None, "{side:?}: {code}");
    }

    fn read(game: &mut Game, side: Side, expr: &str) -> String {
        let e = game.run_luau_as(side, &format!("error('V[' .. tostring({expr}) .. ']', 0)"), GAME).unwrap_or_default();
        e[e.find("V[").map_or(0, |i| i + 2)..e.rfind(']').unwrap_or(e.len())].to_string()
    }

    /// A box falling on a floor away from the character, the server's.
    fn dropped() -> (Game, egui::Context) {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_joined();
        let ctx = egui::Context::default();
        tick(&mut game, &ctx, 60);
        run(&mut game, Side::Server, r#"
            local floor = Instance.new("Part") floor.Name = "Floor" floor.Anchored = true
            floor.Size = Vector3.new(20, 1, 20) floor.Position = Vector3.new(200, 50, 0) floor.Parent = workspace
            local box = Instance.new("Part") box.Name = "Box" box.Size = Vector3.new(2, 2, 3)
            box.Position = Vector3.new(200, 53, 0) box.Parent = workspace
            box:SetNetworkOwner(nil)
            _G.calls, _G.first, _G.last, _G.most = 0, nil, nil, 0
            _G.conn = box:BindToCollisionSummaries(function(list)
                _G.calls += 1
                _G.first = _G.first or list[1]
                _G.last = list
                _G.most = math.max(_G.most, #list)
            end)
        "#);
        (game, ctx)
    }

    #[test]
    fn a_falling_box_reports_its_contact_patch() {
        let (mut game, ctx) = dropped();
        tick(&mut game, &ctx, 60);
        let mut get = |e: &str| read(&mut game, Side::Server, e);
        assert_eq!(get("_G.first.Part0.Name .. _G.first.Part1.Name"), "BoxFloor");
        assert_eq!(get("(_G.first.Normal - Vector3.new(0, -1, 0)).Magnitude < 0.01"), "true");
        // (it falls 1.5 studs: the floor comes at it at sqrt(2 g h) = 24)
        assert_eq!(get("math.abs(_G.first.RelativeVelocity.Y - 24.3) < 2.5"), "true");
        assert_eq!(get("(_G.last[1].Point - Vector3.new(200, 50.5, 0)).Magnitude < 0.1"), "true");
        assert_eq!(get("math.abs(_G.last[1].Area - 6) < 0.3"), "true");
        assert_eq!(get("_G.last[1].Time > _G.first.Time and _G.most"), "4");
        assert_eq!(get("workspace.Box.CanCollide"), "true");
        assert_eq!(get("_G.calls > 10 and _G.calls <= 60"), "true");
    }

    #[test]
    fn nothing_comes_from_sleeping_disconnected_or_passable_parts() {
        let (mut game, ctx) = dropped();
        tick(&mut game, &ctx, 600);
        let calls = read(&mut game, Side::Server, "_G.calls");
        tick(&mut game, &ctx, 30);
        assert_eq!(read(&mut game, Side::Server, "_G.calls"), calls, "asleep");
        run(&mut game, Side::Server, "workspace.Box.Position += Vector3.new(0, 1, 0) _G.conn:Disconnect()");
        tick(&mut game, &ctx, 60);
        assert_eq!(read(&mut game, Side::Server, "_G.calls"), calls, "disconnected");
        run(&mut game, Side::Server, r#"
            local box = workspace.Box box.CanCollide = false box.Position = Vector3.new(200, 52, 0)
            box:BindToCollisionSummaries(function() _G.calls += 1 end)
        "#);
        tick(&mut game, &ctx, 60);
        assert_eq!(read(&mut game, Side::Server, "_G.calls"), calls, "CanCollide off");
        for bad in ["workspace.Floor:BindToCollisionSummaries(nil)", "Instance.new('Part'):BindToCollisionSummaries(print)"] {
            assert!(game.run_luau_as(Side::Server, bad, GAME).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_client_hears_of_the_collisions_it_owns() {
        let (mut game, ctx) = dropped();
        run(&mut game, Side::Server, "workspace.Box:SetNetworkOwner(game.Players:GetPlayers()[1])");
        run(&mut game, Side::Client, r#"
            _G.box, _G.own = 0, 0
            workspace:WaitForChild("Box"):BindToCollisionSummaries(function(l) _G.box += 1 _G.other = l[1].Part1 end)
            for _, p in game.Players.LocalPlayer.Character:GetDescendants() do
                if p:IsA("BasePart") then p:BindToCollisionSummaries(function() _G.own += 1 end) end
            end
            local a = Instance.new("Part") a.Name = "Local" a.Position = Vector3.new(207, 53, 0) a.Parent = workspace
            a:BindToCollisionSummaries(function(l) _G.mine = l[1].Part1 end)
        "#);
        tick(&mut game, &ctx, 60);
        assert_eq!(read(&mut game, Side::Client, "_G.box > 5 and _G.other.Name"), "Floor", "{}", read(&mut game, Side::Client, "_G.box .. ' ' .. _G.own .. ' ' .. tostring(_G.other) .. ' ' .. tostring(workspace.Box.Position)"));
        assert_eq!(read(&mut game, Side::Client, "_G.mine == workspace.Floor"), "true");
        assert_eq!(read(&mut game, Side::Server, "_G.calls"), "0");
    }
}
