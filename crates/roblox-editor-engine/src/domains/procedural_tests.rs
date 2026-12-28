//! ProceduralModel generation against create.roblox.com/docs/parts/
//! procedural-models and reference/engine/classes/ProceduralModel.

use super::super::super::*;
use roblox_editor_core::doc::Document;

const FENCE: &str = r#"
    COUNT = [[
        local function count(name)
            local store = game:GetService("ServerStorage")
            store:SetAttribute(name, (store:GetAttribute(name) or 0) + 1)
        end
    ]]
    function times(name) return game:GetService("ServerStorage"):GetAttribute(name) or 0 end
    function made(m) return m:FindFirstChildOfClass("GeneratedFolder") end
    function module(body)
        local m = Instance.new("ModuleScript")
        m.Name = "Fence"
        __rs_set_raw(m, "Source", body)
        m.Parent = game:GetService("ServerStorage")
        return m
    end
    Fence = module(COUNT .. [[
        local M = { Attributes = { Posts = 3, Tint = Color3.new(1, 0, 0) } }
        function M.OnGenerate(params, target)
            count("Runs")
            if params.Attributes.Posts < 0 then error("no posts") end
            for i = 1, params.Attributes.Posts do
                params:Pause()
                local p = Instance.new("Part")
                p.Name = "Post" .. i
                p.Size = Vector3.new(1, params.Size.Y, 1)
                p.Position = Vector3.new((i - 1) * 2, 0, 0)
                p.Color = params.Attributes.Tint
                p.Anchored = true
                p.Parent = target
            end
        end
        return M
    ]])
    function fence(size)
        local m = Instance.new("ProceduralModel")
        m.Size = size or Vector3.new(8, 4, 2)
        m.Generator = Fence
        return m
    end
    function posts(m)
        local f = made(m)
        return f and #f:GetChildren() or 0
    end
"#;

fn side(side: Side, setup: &str) -> Runtime {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Play);
    w.side = side;
    rt.enter(w);
    rt.bind_globals().unwrap();
    run(&rt, FENCE);
    run(&rt, setup);
    rt
}

fn run(rt: &Runtime, src: &str) {
    rt.lua.load(src).exec().unwrap_or_else(|e| panic!("{e}\n{}", said(rt)));
    rt.step(1.0 / 60.0);
}

/// Output lines of errors and warnings so far.
fn said(rt: &Runtime) -> String {
    rt.world_mut().unwrap().output.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_model_is_made_from_its_attributes_and_size() {
    let rt = side(Side::Server, "m = fence() m:PivotTo(CFrame.new(100, 5, 0)) m.Parent = workspace");
    rt.step(1.0 / 60.0);
    run(
        &rt,
        r#"
        assert(posts(m) == 3, posts(m))
        assert(m:GetAttribute("Posts") == 3 and m.GenerationError == "", m.GenerationError)
        local p = made(m).Post2
        assert((p.Position - Vector3.new(102, 5, 0)).Magnitude < 1e-3, tostring(p.Position))
        assert(p.Size.Y == 4)
        assert(times('Runs') == 1, times('Runs'))
        m:SetAttribute("Posts", 5)
        m:SetAttribute("Unused", 1)
    "#,
    );
    rt.step(1.0 / 60.0);
    run(&rt, "assert(posts(m) == 5 and times('Runs') == 2, times('Runs')) m:SetAttribute('Unused', 2) m.Size = Vector3.new(8, 9, 2)");
    rt.step(1.0 / 60.0);
    run(&rt, "assert(made(m).Post1.Size.Y == 9 and times('Runs') == 3, times('Runs')) m:SetAttribute('Unused', 3)");
    rt.step(1.0 / 60.0);
    // Scaling keeps the contents: Size follows, nothing is made again.
    run(&rt, "m:ScaleTo(2) assert(m.Size == Vector3.new(16, 18, 4), tostring(m.Size))");
    rt.step(1.0 / 60.0);
    run(&rt, "assert(times('Runs') == 3, times('Runs')) assert(made(m).Post1.Size.Y == 18) m:SetAttribute('Posts', 2)");
    rt.step(1.0 / 60.0);
    run(
        &rt,
        r#"
        local a, b = made(m).Post1, made(m).Post2
        assert(a.Size.Y == 18 and math.abs(b.Position.X - a.Position.X - 4) < 1e-3, "made at a scale of one, then scaled")
    "#,
    );
}

#[test]
fn waiting_forcing_and_failing() {
    let rt = side(
        Side::Server,
        r#"
        m = fence()
        ok, why = pcall(m.WaitForGenerationAsync, m)
        assert(not ok and string.find(why, "outside the DataModel"), why)
        m.Parent = workspace
        assert(m:ForceGeneration() == true and posts(m) == 3)
        task.spawn(function()
            m:SetAttribute("Posts", 7)
            waited = m:WaitForGenerationAsync()
            seen = posts(m)
        end)
        assert(waited == nil)
    "#,
    );
    rt.step(1.0 / 60.0);
    run(&rt, "assert(waited == true and seen == 7, tostring(seen)) m:SetAttribute('Posts', -1) task.spawn(function() waited = m:WaitForGenerationAsync() end)");
    rt.step(1.0 / 60.0);
    run(
        &rt,
        r#"
        assert(waited == false and string.find(m.GenerationError, "no posts"), m.GenerationError)
        assert(posts(m) == 1 and made(m):FindFirstChildWhichIsA("BasePart").Size == m.Size)
        before = times("Runs")
    "#,
    );
    rt.step(1.0 / 60.0);
    // (a failure is not tried again until something changes)
    run(&rt, "assert(times('Runs') == before) m:SetAttribute('Posts', 1) task.spawn(function() waited = m:WaitForGenerationAsync() end) m.Parent = nil");
    rt.step(1.0 / 60.0);
    run(&rt, "assert(waited == false) m.Parent = workspace");
    rt.step(1.0 / 60.0);
    rt.step(1.0 / 60.0);
    run(&rt, "assert(m.GenerationError == '' and posts(m) == 1 and made(m):FindFirstChild('Post1'))");
    assert!(said(&rt).contains("no posts"), "{}", said(&rt));
}

#[test]
fn a_clone_changed_elsewhere_is_made_on_arrival_and_an_unchanged_one_is_kept() {
    let rt = side(Side::Server, "m = fence() m.Parent = workspace");
    rt.step(1.0 / 60.0);
    run(&rt, "a = m:Clone() a.Parent = workspace b = m:Clone() b:SetAttribute('Posts', 6) b.Parent = workspace");
    rt.step(1.0 / 60.0);
    rt.step(1.0 / 60.0);
    run(&rt, "assert(posts(a) == 3 and posts(b) == 6) assert(times('Runs') == 2, times('Runs'))");
}

#[test]
fn scheduled_geometry_yields_but_force_generation_finishes_in_the_call() {
    let rt = side(
        Side::Server,
        r#"
        m = fence()
        m.Generator = module(COUNT .. [[
            return { OnGenerate = function(params, target)
                local a, b = Instance.new("Part"), Instance.new("Part")
                b.Position = Vector3.new(1, 0, 0)
                count("Started")
                local parts = game:GetService("GeometryService"):UnionAsync(a, {b}, {
                    SplitApart = false, CollisionFidelity = Enum.CollisionFidelity.Box,
                })
                parts[1].Parent = target
                count("Completed")
            end }
        ]])
        m.Parent = workspace
    "#,
    );
    run(&rt, "assert(times('Started') == 1 and times('Completed') == 0, 'scheduled geometry must yield')");
    rt.step(1.0 / 60.0);
    run(
        &rt,
        r#"
        assert(times("Completed") == 1 and posts(m) == 1, m.GenerationError)
        m.Size = Vector3.new(12, 4, 2)
        assert(m:ForceGeneration(), m.GenerationError)
        assert(times("Started") == 2 and times("Completed") == 2 and posts(m) == 1)
    "#,
    );
}

#[test]
fn a_change_while_it_is_being_made_starts_again_and_nested_models_follow() {
    let rt = side(
        Side::Server,
        r#"
        Slow = module(COUNT .. [[
            return { Attributes = { N = 1 }, OnGenerate = function(params, target)
                task.wait(0.1)
                count("Done")
                for i = 1, params.Attributes.N do
                    local inner = Instance.new("ProceduralModel")
                    inner.Generator = game.ServerStorage.Fence
                    inner.Parent = target
                    target:SetPrimaryPart(Instance.new("Part", target))
                end
            end }
        ]])
        m = fence()
        m.Generator = Slow
        m.Parent = workspace
    "#,
    );
    rt.step(1.0 / 60.0);
    run(&rt, "m:SetAttribute('N', 2) assert(m:ForceGeneration() == false, 'it waits')");
    for _ in 0..12 {
        rt.step(1.0 / 60.0);
    }
    run(
        &rt,
        r#"
        assert(times('Done') == 1, times('Done'))
        assert(m.PrimaryPart and m.PrimaryPart:IsDescendantOf(made(m)))
        local inner = made(m):FindFirstChildOfClass("ProceduralModel")
        assert(posts(inner) == 3, posts(inner))
        at = m:GetPivot()
        m:SetAttribute("N", 1)
    "#,
    );
    for _ in 0..12 {
        rt.step(1.0 / 60.0);
    }
    run(&rt, "assert(times('Done') == 2) assert((m:GetPivot().Position - at.Position).Magnitude < 1e-3, tostring(m:GetPivot()))");
}

#[test]
fn a_client_leaves_the_servers_models_alone() {
    let rt = side(Side::Client, "Fence.Parent = workspace m = fence()");
    let model = {
        let w = rt.world_mut().unwrap();
        let d = w.d();
        d.dom.descendants().find(|i| i.class == "ProceduralModel").map(|i| i.referent())
    };
    // (not in the DataModel yet: find it through the value)
    let model = model.unwrap_or_else(|| rt.lua.globals().get::<LInst>("m").unwrap().0);
    super::note_from_server(&rt.lua, [model]);
    run(&rt, "m.Parent = workspace own = fence() own.Parent = workspace");
    rt.step(1.0 / 60.0);
    run(&rt, "assert(posts(m) == 0 and posts(own) == 3, posts(own))");
}
