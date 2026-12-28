use super::*;

const DATATYPE_MATRIX_SCRIPT: &str = r#"
-- The same Script is the producer and (when cloned under an Actor) receiver.
-- Check the actual fields in each VM, not tostring of an opaque wrapper.
local cases = {}
local function case(name, make, check, kind)
    table.insert(cases, {name = name, make = make, check = check, kind = kind or name})
end
local v2, v3, cf, rgb = Vector2.new, Vector3.new, CFrame.new, Color3.new
local function same(name, make)
    case(name, make, function(v) return v == make() end)
end
same("Vector2", function() return v2(-3, 7) end)
same("Vector3", function() return v3(-3, 7, 11) end)
same("Vector2int16", function() return Vector2int16.new(-17, 4095) end)
same("Vector3int16", function() return Vector3int16.new(-17, 4095, 2) end)
same("CFrame", function() return cf(2, 3, 4) * CFrame.Angles(0, 0.5, 0) end)
same("Color3", function() return rgb(0.25, 0.5, 0.75) end)
same("BrickColor", function() return BrickColor.new(21) end)
same("UDim", function() return UDim.new(0.5, -7) end)
same("UDim2", function() return UDim2.new(0.5, -7, 0.25, 31) end)
same("Rect", function() return Rect.new(-4, -3, 8, 11) end)
same("Ray", function() return Ray.new(v3(2, 3, 4), v3(-1, 5, 7)) end)
same("Region3", function() return Region3.new(v3(-1, -2, -3), v3(3, 4, 5)) end)
same("Region3int16", function() return Region3int16.new(Vector3int16.new(-3, -2, -1), Vector3int16.new(3, 4, 5)) end)
case("NumberRange", function() return NumberRange.new(3, 7) end, function(v) return v.Min == 3 and v.Max == 7 end)
same("NumberSequenceKeypoint", function() return NumberSequenceKeypoint.new(0.5, 4, 2) end)
same("NumberSequence", function()
    return NumberSequence.new({NumberSequenceKeypoint.new(0, 3), NumberSequenceKeypoint.new(0.5, 4, 2), NumberSequenceKeypoint.new(1, 7)})
end)
same("ColorSequenceKeypoint", function() return ColorSequenceKeypoint.new(0.5, rgb(0.25, 0.5, 0.75)) end)
same("ColorSequence", function() return ColorSequence.new(rgb(1, 0, 0), rgb(0, 1, 0)) end)
same("TweenInfo", function() return TweenInfo.new(2, Enum.EasingStyle.Sine, Enum.EasingDirection.In, 3, true, 0.5) end)
same("PhysicalProperties", function() return PhysicalProperties.new(1.5, 0.3, 0.4, 3, 4) end)
same("Faces", function() return Faces.new(Enum.NormalId.Top, Enum.NormalId.Left) end)
same("Axes", function() return Axes.new(Enum.Axis.X, Enum.Axis.Z) end)
same("Font", function() return Font.new("rbxasset://fonts/families/Arial.json", Enum.FontWeight.Bold) end)
case("DateTime", function() return DateTime.fromUnixTimestampMillis(123456789) end, function(v) return v.UnixTimestampMillis == 123456789 end)
case("Random", function() return Random.new(73) end, function(v) return v:Clone():NextNumber() == Random.new(73):NextNumber() end)
case("RaycastParams", function()
    local r = RaycastParams.new()
    r.FilterDescendantsInstances = {workspace.MatrixTarget}
    r.IgnoreWater = true
    return r
end, function(r) return r.IgnoreWater and r.FilterDescendantsInstances[1] == workspace.MatrixTarget end)
case("OverlapParams", function()
    local r = OverlapParams.new()
    r.FilterDescendantsInstances = {workspace.MatrixTarget}
    r.MaxParts = 17
    return r
end, function(r) return r.MaxParts == 17 and r.FilterDescendantsInstances[1] == workspace.MatrixTarget end)
case("RaycastResult", function() return workspace:Raycast(v3(800, 45, 0), v3(0, -30, 0)) end,
    function(v) return v.Instance == workspace.MatrixTarget and v.Distance == 13 and v.Normal == v3(0, 1, 0) end)
case("CatalogSearchParams", function()
    local r = CatalogSearchParams.new()
    r.SearchKeyword = "matrix"
    r.AssetTypes = {Enum.AvatarAssetType.Hat}
    return r
end, function(v) return v.SearchKeyword == "matrix" and v.AssetTypes[1] == Enum.AvatarAssetType.Hat end)
same("PathWaypoint", function() return PathWaypoint.new(v3(4, 5, 6), Enum.PathWaypointAction.Jump, "gate") end)
same("DockWidgetPluginGuiInfo", function() return DockWidgetPluginGuiInfo.new(Enum.InitialDockState.Float, true, false, 200, 300, 150, 150) end)
case("Content", function() return Content.fromUri("rbxassetid://77") end, function(v) return v.Uri == "rbxassetid://77" end)
case("RBXScriptSignal", function() return workspace.MatrixTarget.Changed end, function(v) return type(v.Connect) == "function" end)
case("RBXScriptConnection", function() return workspace.MatrixTarget.Changed:Connect(function() end) end, function(v) return v.Connected end)
case("ReceiptConnection", function()
    return game:GetService("MarketplaceService"):BindReceiptHandler(Enum.ReceiptType.DeveloperProduct, function() end, {71})
end, function(v) return v.Connected and type(v.Disconnect) == "function" end, "RBXScriptConnection")
case("EnumItem", function() return Enum.Material.Slate end, function(v) return v == Enum.Material.Slate end)
case("Enum", function() return Enum.Material end, function(v) return v.Slate == Enum.Material.Slate end)
case("Enums", function() return Enum end, function(v) return v.Material.Slate == Enum.Material.Slate end)
case("Instance", function() return workspace.MatrixTarget end, function(v) return v == workspace.MatrixTarget end)
case("InstanceHandle", function() return InstanceHandle.new(workspace.MatrixTarget) end,
    function(v) return v:Get() == workspace.MatrixTarget end)
case("SharedTable", function() return SharedTable.new({a = 7}) end, function(v) return v.a == 7 end)
case("buffer", function() return buffer.fromstring("a\0z") end, function(v) return buffer.tostring(v) == "a\0z" end)
case("table", function() return {nested = {range = NumberRange.new(2, 8)}, child = workspace.MatrixTarget} end,
    function(v) return v.nested.range.Min == 2 and v.nested.range.Max == 8 and v.child == workspace.MatrixTarget end)
case("FloatCurveKey", function() return FloatCurveKey.new(1, 7, Enum.KeyInterpolationMode.Linear) end,
    function(v) return v.Time == 1 and v.Value == 7 and v.Interpolation == Enum.KeyInterpolationMode.Linear end)
same("RotationCurveKey", function() return RotationCurveKey.new(1, cf(), Enum.KeyInterpolationMode.Linear) end)
case("ValueCurveKey", function() return ValueCurveKey.new(2, NumberRange.new(3, 7)) end,
    function(v) return v.Time == 2 and v.Value.Min == 3 and v.Value.Max == 7 end)
same("Path2DControlPoint", function() return Path2DControlPoint.new(UDim2.fromOffset(3, 7)) end)
case("SecurityCapabilities", function() return SecurityCapabilities.new(Enum.SecurityCapability.Physics) end,
    function(v) return v:Contains(Enum.SecurityCapability.Physics) end)
case("User", function() return User.fromId(31, Enum.DomainType.EXPERIENCE, 17) end,
    function(v) return v.Id == 31 and v.DomainId == 17 and v.DomainType == Enum.DomainType.EXPERIENCE end)
case("AdReward", function() return game:GetService("AdService"):CreateAdRewardFromDevProductId(77) end,
    function(v) return tostring(v):find("77", 1, true) ~= nil end)
case("Object", function() return game:GetService("UserInputService"):CreateVirtualInput() end,
    function(v) return v.ClassName == "VirtualInput" and v:IsA("VirtualInput") end)
case("InputObject", function()
    local uis = game:GetService("UserInputService")
    local input
    local c = uis.InputBegan:Connect(function(io) input = io end)
    uis:CreateVirtualInput():SendKey(true, Enum.KeyCode.F)
    for _ = 1, 4 do if input then break end task.wait() end
    c:Disconnect()
    return assert(input, "no input event")
end, function(v) return v.KeyCode == Enum.KeyCode.F and v.UserInputState == Enum.UserInputState.Begin end, "Instance")
same("boolean", function() return false end)
same("number", function() return -123.125 end)
same("string", function() return "z\0x" end)
same("nil", function() return nil end)

local function row(phase, i, value)
    local c = cases[i]
    local want = if phase:find("store", 1, true) and c.name == "table" then "SharedTable" else c.kind
    local ok, result = pcall(function() return typeof(value) == want and c.check(value) end)
    print("MATRIX|" .. phase .. "|" .. c.name .. "|" .. (if ok and result then "PASS" else "FAIL:" .. typeof(value) .. ":" .. tostring(result)))
end
local actor = script:GetActor()
if actor then
    actor:BindToMessage("policy", function(label, v) print("POLICY|receive|" .. label .. "|" .. type(v)) end)
    actor:BindToMessage("serial", function(i, v, t) row("serial", i, v); row("serial-store", i, t[i]) end)
    actor:BindToMessageParallel("parallel", function(i, v, t) row("parallel", i, v); row("parallel-store", i, t[i]) end)
    actor:BindToMessage("disconnect", function(c, graph)
        assert(graph.a[1] == 123 and graph.b.c == "d", "table copy lost a field")
        c:Disconnect()
        workspace:SetAttribute("MatrixDisconnected", true)
    end)
    workspace:SetAttribute("MatrixReady", true)
    return
end
local target = Instance.new("Part")
target.Name, target.Size, target.Position, target.Anchored = "MatrixTarget", v3(4, 4, 4), v3(800, 30, 0), true
target.Parent = workspace
local values, store = {}, SharedTable.new()
local original = RaycastParams.new()
local opaque = newproxy(true)
store.opaque = opaque
assert(rawequal(opaque, store.opaque), "lost VM-local opaque userdata")
store.opaque = nil
store.mutable = original
original.IgnoreWater = true
assert(rawequal(original, store.mutable) and store.mutable.IgnoreWater, "SharedTable lost the assigning VM's mutable object")
for i, c in cases do
    local ok, v = pcall(c.make)
    if not ok then error("matrix constructor " .. c.name .. ": " .. tostring(v)) end
    values[i] = v
    local stored, err = pcall(function() store[i] = v; row("store", i, store[i]) end)
    if not stored then print("MATRIX|store|" .. c.name .. "|FAIL:" .. tostring(err)) end
end
local receiver = Instance.new("Actor")
receiver.Parent = script.Parent
script:Clone().Parent = receiver
for _ = 1, 60 do
    if workspace:GetAttribute("MatrixReady") then break end
    task.wait()
end
assert(workspace:GetAttribute("MatrixReady"), "receiver did not bind")
for label, v in {closure = function() end, coroutine = coroutine.create(function() end), opaque = opaque} do
    local ok = pcall(function() receiver:SendMessage("policy", label, v) end)
    print("POLICY|send|" .. label .. "|" .. (if ok then "accepted" else "rejected"))
end
for i, c in cases do
    for _, phase in {"serial", "parallel"} do
        local ok, err = pcall(function() receiver:SendMessage(phase, i, values[i], store) end)
        if not ok then print("MATRIX|" .. phase .. "|" .. c.name .. "|FAIL:" .. tostring(err)) end
    end
end
local event = Instance.new("BindableEvent")
local calls = 0
local connection = event.Event:Connect(function() calls += 1 end)
-- (Studio copies message tables: a cyclic one is refused.)
local cyclic = {}
cyclic.self = cyclic
print("POLICY|cyclic|" .. (if pcall(function() receiver:SendMessage("disconnect", connection, cyclic) end) then "accepted" else "rejected"))
receiver:SendMessage("disconnect", connection, {a = {123}, b = {c = "d"}})
for _ = 1, 60 do if workspace:GetAttribute("MatrixDisconnected") then break end task.wait() end
assert(workspace:GetAttribute("MatrixDisconnected") and not connection.Connected, "foreign disconnect did not reach its owner")
event:Fire()
assert(calls == 0, "disconnected callback fired")
print("MATRIX_CONTROL|mutable-alias-and-foreign-disconnect|PASS")
"#;

const WRITE_PROBE_SCRIPT: &str = r#"
assert(script:GetActor(), "install WriteProbe under an Actor")
local part = Instance.new("Part")
part.Name = "Before"
part.Parent = workspace

task.desynchronize()
local ok, message = pcall(function()
	part.Name = "During"
end)
task.synchronize()

local after = part.Name
part.Name = "After"
assert(part.Name == "After", "serial write did not resume")
part:Destroy()
assert(not ok, "parallel write unexpectedly succeeded")
assert(after == "Before", "parallel write changed Name before raising")
assert(type(message) == "string" and #message > 0, "missing write error")
print("ACTOR_WRITE|" .. message)
"#;

fn actor_script(doc: &mut Document, name: &str, source: &str) -> Ref {
    let sss = doc.find_child(doc.dom.root_ref(), "ServerScriptService").unwrap();
    let actor = doc.dom.insert(sss, InstanceBuilder::new("Actor").with_name(name));
    doc.dom.insert(actor, InstanceBuilder::new("Script").with_property("Source", source))
}

fn watchdog(run: impl FnOnce() + Send + 'static) {
    let (done, finished) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || { run(); done.send(()).unwrap(); });
    match finished.recv_timeout(Duration::from_secs(30)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("Actor phase deadlock"),
        _ => handle.join().unwrap(),
    }
}

fn check_output(rt: Runtime, prefix: &str, count: usize) {
    let out = rt.leave().output;
    assert!(!out.iter().any(|(level, _)| *level == Level::Error), "{out:?}");
    assert_eq!(out.iter().filter(|(_, s)| s.starts_with(prefix)).count(), count, "{out:?}");
}

#[test]
fn actor_only_remote_receives_live_and_early_invocations_in_order() {
    watchdog(|| {
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        let remote = d.dom.insert(rs, InstanceBuilder::new("RemoteEvent").with_name("Interact"));
        let player = d.dom.insert(d.find_child(d.dom.root_ref(), "Players").unwrap(),
            InstanceBuilder::new("Player").with_name("Sender"));
        let script = actor_script(&mut d, "Match", r#"
            local event = game.ReplicatedStorage.Interact.OnServerEvent
            local n = 0
            local function receive(player, index, target)
                n += 1
                assert(player == game.Players.Sender and target == workspace)
                assert(index == n, tostring(index) .. " expected " .. tostring(n))
                print("MATCH received", index)
            end
            event:Once(receive)
            event:Connect(receive)
        "#);
        let workspace = d.workspace().unwrap();
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        let send = |n| rt.deliver_event(remote, "OnServerEvent", Some(player),
            &[Xfer::Num(n), Xfer::Inst(remote)], &|r| (r == remote).then_some(workspace));
        send(1.0);
        send(2.0);
        rt.run_script(script);
        rt.step(1.0 / 60.0);
        send(3.0);
        for _ in 0..3 { rt.step(1.0 / 60.0); }
        check_output(rt, "MATCH received", 3);
    });
}

#[test]
fn actor_remote_copies_tables_and_buffers_for_each_listener() {
    watchdog(|| {
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        let remote = d.dom.insert(rs, InstanceBuilder::new("RemoteEvent").with_name("Test"));
        let source = r#"
            game.ReplicatedStorage.Test.OnServerEvent:Connect(function(t, b)
                assert(t[1] == 42 and buffer.readu8(b, 0) == 7)
                t[1] = 0
                buffer.writeu8(b, 0, 0)
                print("COPIED")
            end)
        "#;
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let main = d.dom.insert(sss, InstanceBuilder::new("Script").with_property("Source", source));
        let actor = actor_script(&mut d, "Match", &source.repeat(2));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        rt.run_script(main);
        rt.run_script(actor);
        rt.deliver_event(remote, "OnServerEvent", None,
            &[Xfer::Array(Box::new([Xfer::Num(42.0)])), Xfer::Buffer(Box::new([7]))], &Some);
        for _ in 0..3 { rt.step(1.0 / 60.0); }
        check_output(rt, "COPIED", 3);
    });
}

#[test]
fn actor_parallel_datatype_matrix_matches_parent_values() {
    watchdog(|| {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(sss, InstanceBuilder::new("Script").with_name("T").with_property(
            "Source", DATATYPE_MATRIX_SCRIPT));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..90 { rt.step(1.0 / 60.0); }

        // Core metatables plus native/domain globals outside dtmeta. Every
        // path must report exactly once.
        let types = crate::dtmeta::TYPES.iter().map(|t| t.name).chain([
            "EnumItem", "Enum", "Enums", "Instance", "SharedTable", "buffer", "table",
            "FloatCurveKey", "RotationCurveKey", "ValueCurveKey", "Path2DControlPoint",
            "SecurityCapabilities", "User", "AdReward", "Object", "InputObject",
            "boolean", "number", "string", "nil", "ReceiptConnection",
        ]);
        let mut remaining: std::collections::BTreeSet<_> = types.flat_map(|t|
            ["store", "serial", "parallel", "serial-store", "parallel-store"].map(|p| format!("MATRIX|{p}|{t}|PASS"))).collect();
        remaining.insert("MATRIX_CONTROL|mutable-alias-and-foreign-disconnect|PASS".into());
        // Studio's SendMessage sends functions, threads and plain userdata
        // as nil; a cyclic table is refused.
        remaining.extend(["closure", "coroutine", "opaque"].map(|k| format!("POLICY|send|{k}|accepted")));
        remaining.extend(["closure", "coroutine", "opaque"].map(|k| format!("POLICY|receive|{k}|nil")));
        remaining.insert("POLICY|cyclic|rejected".into());
        for (level, line) in rt.leave().output {
            assert_ne!(level, Level::Error, "{line}");
            if line.starts_with("MATRIX|") || line.starts_with("MATRIX_CONTROL|") || line.starts_with("POLICY|") {
                let row = line.split("  —  ").next().unwrap();
                assert!(remaining.remove(row), "unexpected or duplicate {line}");
            }
        }
        assert!(remaining.is_empty(), "missing {remaining:?}");
    });
}

#[test]
fn actor_parallel_write_rejects_without_mutation_then_synchronizes() {
    watchdog(|| {
        let mut d = Document::new_place();
        let script = actor_script(&mut d, "Writer", WRITE_PROBE_SCRIPT);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        rt.step(1.0 / 60.0);
        check_output(rt, "ACTOR_WRITE|", 1);
    });
}

#[test]
fn actor_parallel_messages_overlap_and_share_handles_not_vm_globals() {
    watchdog(|| {
        let mut d = Document::new_place();
        let scripts = ["Left", "Right"].map(|name| actor_script(&mut d, name, r#"
            local actor = script:GetActor()
            shared.owner = actor.Name
            local registry = game:GetService("SharedTableRegistry")
            actor:BindToMessageParallel("go", function(packet)
                local latch = registry:GetSharedTable("latch")
                assert(packet.latch == latch and shared.owner == actor.Name)
                SharedTable.increment(latch, "arrived", 1)
                -- Neither callback yields. Serial dispatch cannot pass this rendezvous.
                local deadline = os.clock() + 8
                while latch.arrived ~= 2 do assert(os.clock() < deadline, "Actors did not overlap") end
                task.synchronize()
                workspace:SetAttribute(shared.owner, true)
                print("arrived:" .. shared.owner)
            end)
        "#));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        for script in scripts { rt.run_script(script); }
        rt.lua.load(r#"
            local s = game:GetService("SharedTableRegistry"):GetSharedTable("latch")
            s.arrived = 0
            local actors = game:GetService("ServerScriptService")
            actors.Left:SendMessage("go", {latch=s})
            actors.Right:SendMessage("go", {latch=s})
        "#).exec().unwrap();
        rt.dispatch();
        rt.lua.load(r#"assert(workspace:GetAttribute("Left") and workspace:GetAttribute("Right"))"#).exec().unwrap();
        check_output(rt, "arrived:", 2);
    });
}

#[test]
fn actor_parallel_signal_preserves_phase_after_wait_and_defer() {
    watchdog(|| {
        let mut d = Document::new_place();
        let script = actor_script(&mut d, "Observer", r#"
            local event = workspace.PhaseEvent
            event.Event:ConnectParallel(function(value)
                assert(value == "signal" and workspace.Name == "Workspace")
                assert(not pcall(function() workspace:SetAttribute("bad", true) end))
                task.defer(function()
                    assert(not pcall(function() workspace.Name = "bad" end))
                    task.synchronize()
                    workspace:SetAttribute("deferred", true)
                end)
                task.wait()
                assert(not pcall(function() workspace:Destroy() end))
                task.synchronize()
                workspace:SetAttribute("waited", true)
                print("signal resumed")
            end)
        "#);
        let ws = d.workspace().unwrap();
        d.dom.insert(ws, InstanceBuilder::new("BindableEvent").with_name("PhaseEvent"));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        rt.lua.load("workspace.PhaseEvent:Fire('signal')").exec().unwrap();
        for _ in 0..3 { rt.step(1.0 / 60.0); }
        rt.lua.load(r#"assert(workspace:GetAttribute("waited") and workspace:GetAttribute("deferred") and not workspace:GetAttribute("bad"))"#).exec().unwrap();
        check_output(rt, "signal resumed", 1);
    });
}

#[test]
fn actor_parallel_destroy_drops_a_parked_write() {
    watchdog(|| {
        let mut d = Document::new_place();
        let script = actor_script(&mut d, "Retired", r#"
            task.desynchronize()
            task.synchronize()
            workspace:SetAttribute("zombie", true)
        "#);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        rt.lua.load("game:GetService('ServerScriptService').Retired:Destroy()").exec().unwrap();
        rt.step(1.0 / 60.0);
        rt.lua.load("assert(not workspace:GetAttribute('zombie'))").exec().unwrap();
        check_output(rt, "zombie", 0);
    });
}

/// The menu asks the client's own VM what its reset does, so that VM has to
/// see a SetCore of ResetButtonCallback made in an Actor's. The BindableEvent
/// has to outlive the script that made it.
#[test]
fn a_reset_callback_set_in_an_actor_reaches_the_menu() {
    use crate::runtime::ext::{reset_button, ResetButton};
    watchdog(|| {
        let mut d = Document::new_place();
        let set = |d: &mut Document, name: &str, value: &str| {
            let code = format!("game:GetService('StarterGui'):SetCore('ResetButtonCallback', {value})");
            let ws = d.workspace().unwrap();
            let actor = d.dom.insert(ws, InstanceBuilder::new("Actor").with_name(name));
            d.dom.insert(actor, InstanceBuilder::new("LocalScript").with_property("Source", code))
        };
        let off = set(&mut d, "Off", "false");
        let event = set(&mut d, "Event", "Instance.new('BindableEvent')");
        let rt = Runtime::new().unwrap();
        let mut w = World::new(d, RunMode::Play);
        w.side = Side::Client;
        rt.enter(w);
        rt.bind_globals().unwrap();
        rt.run_script(off);
        rt.step(1.0 / 60.0);
        assert_eq!(reset_button(&rt.lua), ResetButton::Off);
        rt.run_script(event);
        for _ in 0..3 { rt.step(1.0 / 60.0); }
        let ResetButton::Fire(event) = reset_button(&rt.lua) else { panic!("no event") };
        rt.lua.load("game.Workspace.Event:Destroy()").exec().unwrap();
        for _ in 0..3 { rt.step(1.0 / 60.0); }
        rt.lua.gc_collect().unwrap();
        rt.lua.gc_collect().unwrap();
        rt.collect(&|_| false, 1000);
        assert!(rt.world_mut().unwrap().d().dom.get_by_ref(event).is_some(), "the event was freed");
        rt.leave();
    });
}

/// A place whose scripts sit under Actors `name1`..., started in order.
fn run_actors(limit: usize, sources: &[(&str, &str)]) -> Runtime {
    let mut d = Document::new_place();
    let scripts: Vec<Ref> = sources.iter().map(|(name, source)| actor_script(&mut d, name, source)).collect();
    let rt = Runtime::new().unwrap();
    actor_scheduler::set_limit(&rt.lua, limit);
    rt.enter(World::new(d, RunMode::Run));
    rt.bind_globals().unwrap();
    for s in scripts { rt.run_script(s); }
    rt
}

fn step(rt: &Runtime, frames: usize) {
    for _ in 0..frames { rt.step(1.0 / 60.0); }
}

fn check(rt: &Runtime, source: &str) {
    rt.lua.load(source).exec().unwrap();
}

/// An engine panic under one Actor's script stops that Actor only: it is
/// reported, and the Actors sharing its Luau VM, other VMs and the side's
/// own keep running.
#[test]
fn actor_panic_stops_only_that_actor() {
    watchdog(|| for limit in [1, 2] {
        let healthy = r#"
            for i = 1, 4 do
                task.wait()
                workspace:SetAttribute(script.Parent.Name, i)
            end
        "#;
        let broken = r#"
            task.delay(0.1, function() workspace:SetAttribute("zombie", true) end)
            task.wait()
            __rs_actor_test_panic()
        "#;
        let in_parallel = r#"
            task.delay(0.1, function() workspace:SetAttribute("zombie", true) end)
            task.desynchronize()
            __rs_actor_test_panic()
        "#;
        let rt = run_actors(limit, &[("Broken", broken), ("Left", healthy), ("Torn", in_parallel), ("Right", healthy)]);
        assert_eq!(actor_scheduler::census(&rt.lua), (limit, 4));
        step(&rt, 12);
        check(&rt, r#"
            workspace:SetAttribute("host", true)
            assert(workspace:GetAttribute("Left") == 4 and workspace:GetAttribute("Right") == 4 and workspace:GetAttribute("host"))
            assert(not workspace:GetAttribute("zombie"), "a stopped Actor's thread ran")
        "#);
        assert_eq!(actor_scheduler::census(&rt.lua).0, limit, "the VM goes on without the failed Actor");
        let out = rt.leave().output;
        for name in ["Broken", "Torn"] {
            assert!(out.iter().any(|(level, line)| *level == Level::Error && line.contains(name) && line.contains("internal error")), "{out:?}");
        }
    });
}

/// Destroyed Actors leave their VMs, which take the next Actors.
#[test]
fn actor_destroy_frees_its_place() {
    watchdog(|| {
        let mut d = Document::new_place();
        let scripts: Vec<Ref> = (0..6).map(|i| actor_script(&mut d, &format!("A{i}"), "task.wait(60)")).collect();
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, 4);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        for s in scripts { rt.run_script(s); }
        step(&rt, 1);
        assert_eq!(actor_scheduler::census(&rt.lua), (4, 6));
        for round in 0..3 {
            check(&rt, r#"
                local sss = game:GetService("ServerScriptService")
                local keep = sss.A1:Clone()
                for _, a in sss:GetChildren() do if a:IsA("Actor") then a:Destroy() end end
                keep.Parent = sss
            "#);
            step(&rt, 2);
            assert_eq!(actor_scheduler::census(&rt.lua), (4, 1), "round {round}");
        }
        check_output(rt, "", 0);
    });
}

/// Many more Actors than VMs: each still has its own `_G`, `shared` and
/// module results, its messages reach it alone, and its phases switch.
#[test]
fn actors_sharing_a_vm_stay_apart() {
    watchdog(|| for limit in [1, 3] {
        const N: usize = 40;
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        d.dom.insert(rs, InstanceBuilder::new("ModuleScript").with_name("Mine").with_property("Source", r#"
            shared.loads = (shared.loads or 0) + 1
            return {id = 0}
        "#));
        let scripts: Vec<Ref> = (0..N).map(|i| actor_script(&mut d, &format!("A{i}"), r#"
            local actor = script:GetActor()
            assert(_G.owner == nil and shared.owner == nil and shared.loads == nil, "another Actor's globals")
            _G.owner, shared.owner = actor.Name, actor.Name
            local mine = require(game.ReplicatedStorage.Mine)
            assert(mine.id == 0 and shared.loads == 1, "another Actor's module")
            mine.id = actor.Name
            actor:BindToMessageParallel("ping", function(n)
                assert(not pcall(function() workspace.Name = "x" end), "wrote in parallel")
                assert(_G.owner == actor.Name and require == require)
                task.synchronize()
                assert(shared.owner == actor.Name and mine.id == actor.Name)
                workspace:SetAttribute(actor.Name, (workspace:GetAttribute(actor.Name) or 0) + n)
            end)
        "#)).collect();
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, limit);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        for s in scripts { rt.run_script(s); }
        assert_eq!(actor_scheduler::census(&rt.lua), (limit, N));
        check(&rt, r#"
            for i, a in game:GetService("ServerScriptService"):GetChildren() do a:SendMessage("ping", i) end
            assert(_G.owner == nil and shared.owner == nil)
        "#);
        step(&rt, 2);
        check(&rt, r#"
            for i, a in game:GetService("ServerScriptService"):GetChildren() do
                assert(workspace:GetAttribute(a.Name) == i, a.Name)
            end
        "#);
        check_output(rt, "", 0);
    });
}

/// A Script may bind to the messages of any Actor above it, no other's.
#[test]
fn actor_messages_bind_only_below_the_actor() {
    watchdog(|| for limit in [1, 2] {
        let mut d = Document::new_place();
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let outer = d.dom.insert(sss, InstanceBuilder::new("Actor").with_name("Outer"));
        let inner = d.dom.insert(outer, InstanceBuilder::new("Actor").with_name("Inner"));
        let source = r#"
            assert(script:GetActor() == script.Parent, "the nearest Actor")
            local outer = game:GetService("ServerScriptService").Outer
            local function try(actor)
                return pcall(function()
                    actor:BindToMessage("hello", function() print(script.Name, "heard", actor.Name) end)
                end)
            end
            print(script.Name, try(outer), try(outer.Inner))
        "#;
        let scripts = [(outer, "OuterScript"), (inner, "InnerScript")]
            .map(|(a, name)| d.dom.insert(a, InstanceBuilder::new("Script").with_name(name).with_property("Source", source)));
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, limit);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        for s in scripts { rt.run_script(s); }
        check(&rt, r#"
            local outer = game:GetService("ServerScriptService").Outer
            outer:SendMessage("hello")
            outer.Inner:SendMessage("hello")
        "#);
        step(&rt, 1);
        let mut out: Vec<String> = rt.leave().output.into_iter().map(|(_, l)| l.split("  —  ").next().unwrap().to_owned()).collect();
        out.sort();
        assert_eq!(out, [
            "InnerScript heard Inner", "InnerScript heard Outer", "InnerScript true true",
            "OuterScript heard Outer",
            "OuterScript true false Calling BindToMessage on an Actor is only allowed in scripts that are a descendent of that Actor",
        ]);
    });
}

/// What the API dump and the Parallel Luau pages allow in a parallel phase,
/// with Studio's errors for the rest.
#[test]
fn actor_parallel_thread_safety() {
    watchdog(|| {
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        d.dom.insert(rs, InstanceBuilder::new("ModuleScript").with_name("M").with_property("Source", "return 1"));
        let s = actor_script(&mut d, "A", r#"
            local run = game:GetService("RunService")
            local part = Instance.new("Part", workspace)
            local frame = Instance.new("Frame")
            local module = game.ReplicatedStorage.M
            task.desynchronize()
            local function refused(text, f)
                local ok, why = pcall(f)
                assert(not ok and tostring(why):find(text, 1, true), `{text}: {ok} {why}`)
            end
            refused("Property BasePart.CFrame is not safe to write in parallel", function() part.CFrame = CFrame.new() end)
            refused("Property Instance.Parent is not safe to write in parallel", function() part.Parent = nil end)
            refused("Property Instance.Parent is not safe to write in parallel", function() Instance.new("Part", workspace) end)
            refused("Function Instance.Destroy is not safe to call in parallel", function() part:Destroy() end)
            refused("Function Instance.SetAttribute is not safe to call in parallel", function() part:SetAttribute("a", 1) end)
            refused("Function Instance.Destroy is not safe to call in parallel", function() part.Destroy(part) end)
            refused("Function WorldRoot.Shapecast is not safe to call in parallel", function() workspace:Shapecast(part, Vector3.yAxis) end)
            refused("Function WorldRoot.BulkMoveTo is not safe to call in parallel", function()
                workspace:BulkMoveTo({part}, {CFrame.new(10, 0, 0)}, Enum.BulkMoveMode.FireCFrameChanged)
            end)
            refused("Event RunService.Heartbeat is not safe to access in parallel", function() return run.Heartbeat end)
            refused("Property GuiBase2d.AbsoluteSize is not safe to read in parallel", function() return frame.AbsoluteSize end)
            refused("Function require is not safe to call in parallel", function() return require(module) end)
            refused("Nothing is not a valid member of Part \"Workspace.Part\"", function() part:Nothing() end)
            refused("Nothing is not a valid member of Part \"Workspace.Part\"", function() part.Nothing = 1 end)
            refused("Nothing is not a valid member of Part \"Workspace.Part\"", function() return part.Nothing end)
            -- (The Parallel Luau page's hit-detection sample.)
            local made = Instance.new("Explosion")
            local kept = Instance.new("Folder")
            assert(made.ClassName == "Explosion" and made.Name == "Explosion" and made.Parent == nil)
            assert(made.BlastRadius == 4 and made:IsA("Explosion") and made ~= kept)
            task.synchronize()
            made.DestroyJointRadiusPercent = 0
            made.BlastPressure = 0
            kept.Name = "Kept"
            kept.Parent = workspace
            assert(workspace:FindFirstChild("Kept") == kept and require(module) == 1)
            task.desynchronize()
            assert(workspace.Kept == kept and made.BlastPressure == 0)
            print("rules done")
        "#);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        step(&rt, 6);
        check_output(rt, "rules done", 1);
    });
}

/// Every thread-safe function answers in a parallel phase what it answers
/// in a serial one.
#[test]
fn actor_parallel_reads_match_serial() {
    watchdog(|| {
        let mut d = Document::new_place();
        let s = actor_script(&mut d, "A", r#"
            local function make(class, props, parent)
                local i = Instance.new(class)
                for k, v in props do i[k] = v end
                i.Parent = parent
                return i
            end
            local players, http, tags = game:GetService("Players"), game:GetService("HttpService"), game:GetService("CollectionService")
            local run, light, tweens = game:GetService("RunService"), game:GetService("Lighting"), game:GetService("TweenService")
            local encoding, tables = game:GetService("EncodingService"), game:GetService("SharedTableRegistry")
            local model = make("Model", {Name = "M"}, workspace)
            local a = make("Part", {Name = "A", Anchored = true, Size = Vector3.new(4, 1, 4), Position = Vector3.new(0, 30, 0)}, model)
            local b = make("Part", {Name = "B", Size = Vector3.new(2, 2, 2), Position = Vector3.new(0, 31.5, 0)}, model)
            make("WeldConstraint", {Part0 = a, Part1 = b}, a)
            local loose = make("Part", {Name = "Loose", Position = Vector3.new(0, 400, 90)}, workspace)
            local hum = make("Humanoid", {}, model)
            model.PrimaryPart = a
            a:SetAttribute("n", 3)
            tags:AddTag(b, "tagged")
            workspace.Terrain:FillBall(Vector3.new(60, 20, 0), 8, Enum.Material.Grass)
            local region = Region3.new(Vector3.new(48, 8, -12), Vector3.new(72, 32, 12)):ExpandToGrid(4)
            local shared_table = SharedTable.new({n = 4})
            tables:SetSharedTable("t", shared_table)
            local camera = make("Camera", {CFrame = CFrame.lookAt(Vector3.new(0, 30, 30), Vector3.new(0, 30, 0))}, workspace)
            local team = make("Team", {}, game:GetService("Teams"))
            task.wait(0.1)
            local params = RaycastParams.new()
            params.FilterDescendantsInstances = {b}
            local calls = {
                raycast = function() return workspace:Raycast(Vector3.new(0, 40, 0), Vector3.new(0, -20, 0)) end,
                filtered = function() return workspace:Raycast(Vector3.new(0, 40, 0), Vector3.new(0, -20, 0), params) end,
                terrain = function() return workspace:Raycast(Vector3.new(60, 60, 0), Vector3.new(0, -60, 0)) end,
                blockcast = function() return workspace:Blockcast(CFrame.new(0, 40, 0), Vector3.one, Vector3.new(0, -20, 0)) end,
                spherecast = function() return workspace:Spherecast(Vector3.new(0, 40, 0), 1, Vector3.new(0, -20, 0)) end,
                box = function() return workspace:GetPartBoundsInBox(CFrame.new(0, 31, 0), Vector3.one * 3) end,
                radius = function() return workspace:GetPartBoundsInRadius(Vector3.new(0, 31, 0), 3) end,
                inside = function() return workspace:GetPartsInPart(b) end,
                voxels = function() return workspace.Terrain:ReadVoxels(region, 4) end,
                channels = function() return workspace.Terrain:ReadVoxelChannels(region, 4, {"SolidMaterial", "SolidOccupancy"}) end,
                material = function() return workspace.Terrain:GetMaterialColor(Enum.Material.Grass) end,
                awake = function() return workspace:GetNumAwakeParts() end,
                throttling = function() return workspace:GetPhysicsThrottling() end,
                servertime = function() return workspace:GetServerTimeNow() > 0 end,
                gametime = function() return workspace.DistributedGameTime > 0 end,
                pivot = function() return model:GetPivot(), a:GetPivot() end,
                collide = function() return a:CanCollideWith(b) end,
                connected = function() return a:GetConnectedParts(true) end,
                joints = function() return a:GetJoints() end,
                mass = function() return b:GetMass(), b.AssemblyMass, b.AssemblyCenterOfMass, b.AssemblyRootPart, b.Mass end,
                root = function() return b:GetRootPart() end,
                velocity = function() return b:GetVelocityAtPosition(Vector3.zero), b.AssemblyLinearVelocity end,
                grounded = function() return b:IsGrounded(), a:IsGrounded() end,
                find = function() return workspace:FindFirstChild("B", true), workspace:FindFirstChildOfClass("Terrain"), workspace:FindFirstChildWhichIsA("Model") end,
                up = function() return b:FindFirstAncestor("M"), b:FindFirstAncestorOfClass("Model"), b:FindFirstAncestorWhichIsA("PVInstance") end,
                actor = function() return script:GetActor(), a:GetActor() end,
                attributes = function() return a:GetAttribute("n"), a:GetAttributes() end,
                children = function() return model:GetChildren(), model:GetDescendants() end,
                names = function() return b:GetFullName(), b:IsDescendantOf(model), model:IsAncestorOf(b), b:IsA("BasePart") end,
                tags = function() return b:GetTags(), b:HasTag("tagged"), tags:GetTagged("tagged"), tags:GetAllTags(), tags:HasTag(b, "tagged"), tags:GetTags(b) end,
                json = function() return http:JSONEncode({1, 2, {a = true}}), http:JSONDecode('{"a":[1,2]}').a, http:UrlEncode("a b") end,
                guid = function() return #http:GenerateGUID(false) end,
                hash = function() return encoding:ComputeStringHash("x", Enum.HashAlgorithm.Sha256), encoding:Base64Encode(buffer.fromstring("hello")) end,
                humanoid = function() return hum:GetState(), hum:GetStateEnabled(Enum.HumanoidStateType.Jumping), hum:GetCanCollideOnDeath(b, true), hum.Health, hum.MoveDirection, hum.FloorMaterial end,
                sky = function() return light:GetMinutesAfterMidnight(), light:GetMoonDirection(), light:GetSunDirection() end,
                camera = function() return camera:ScreenPointToRay(5, 6, 1), camera:ViewportPointToRay(5, 6, 1), camera:WorldToScreenPoint(Vector3.new(0, 30, 0)), camera:WorldToViewportPoint(Vector3.new(0, 30, 0)), camera.ViewportSize end,
                players = function() return players:GetPlayers(), players:GetPlayerByUserId(1), team:GetPlayers(), players.MaxPlayers end,
                sides = function() return run:IsClient(), run:IsServer(), run:IsRunMode(), run:IsStudio(), run:IsResimulating() end,
                service = function() return game:FindService("Lighting"), game.JobId, game.PlaceId, game.CreatorId end,
                sharedtable = function() return tables:GetSharedTable("t") == shared_table, shared_table.n end,
                tween = function() return tweens:GetValue(0.3, Enum.EasingStyle.Quad, Enum.EasingDirection.Out), tweens:SmoothDamp(0, 1, 0, 0.5, 10, 0.1) end,
                shape = function() return b.CenterOfMass, b.CurrentPhysicalProperties, b.CollisionGroup end,
                falling = function() return loose:GetNetworkOwner(), loose:GetNetworkOwnershipAuto(), loose.AssemblyLinearVelocity, loose:IsGrounded() end,
                dug = function() return workspace.Terrain:ReadVoxels(Region3.new(Vector3.new(148, 8, -12), Vector3.new(172, 32, 12)):ExpandToGrid(4), 4) end,
            }
            local function text(v)
                if typeof(v) == "table" then
                    local out = {}
                    for k, x in v do table.insert(out, `{k}={text(x)}`) end
                    table.sort(out)
                    return "{" .. table.concat(out, ",") .. "}"
                elseif typeof(v) == "buffer" then return buffer.tostring(v)
                elseif typeof(v) == "Instance" then return v:GetFullName() end
                return `{typeof(v)}:{v}`
            end
            local function answers()
                local out = {}
                for name, f in calls do
                    local r = table.pack(pcall(f))
                    local parts = {}
                    for i = 1, r.n do parts[i] = text(r[i]) end
                    out[name] = table.concat(parts, "; ")
                end
                return out
            end
            workspace.Terrain:FillBall(Vector3.new(160, 20, 0), 8, Enum.Material.Rock) -- not written back yet
            local serial = answers()
            task.desynchronize()
            local parallel = answers()
            task.synchronize()
            local after = answers()
            for name in calls do
                if serial[name] == after[name] and serial[name] ~= parallel[name] then
                    print("DIFFERS", name, serial[name]:sub(1, 300), "|", parallel[name]:sub(1, 300))
                elseif serial[name] ~= after[name] then
                    print("MOVED", name, serial[name]:sub(1, 200), "|", after[name]:sub(1, 200))
                elseif serial[name]:sub(1, 12) == "boolean:fals" then
                    print("FAILED", name, serial[name])
                end
            end
            print("answers done")
        "#);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        step(&rt, 12);
        let out = rt.leave().output;
        assert_eq!(out.len(), 1, "{out:#?}");
        assert!(out[0].1.starts_with("answers done"), "{out:#?}");
    });
}

/// `BindableEvent:Fire` is thread-safe: a fire from a parallel phase reaches
/// every listener once the phase ends, in its own VM and in others, as often
/// as it was fired and in order.
#[test]
fn actor_parallel_fire_reaches_every_vm() {
    watchdog(|| for limit in [1, 3] {
        let listen = r#"
            local heard = {}
            local event = game.ReplicatedStorage:WaitForChild("Shout")
            event.Event:Connect(function(from, info)
                assert(typeof(info.at) == "Vector3")
                table.insert(heard, from .. info.n)
                workspace:SetAttribute(script.Parent.Name, table.concat(heard, " "))
            end)
            event.Event:ConnectParallel(function()
                assert(not pcall(function() workspace.Name = "x" end))
                task.synchronize()
                workspace:SetAttribute("parallel", (workspace:GetAttribute("parallel") or 0) + 1)
            end)
        "#;
        let shout = format!("{listen}{}", r#"
            task.wait(0.05)
            task.desynchronize()
            for n = 1, 3 do event:Fire("s", {n = n, at = Vector3.one}) end
        "#);
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        d.dom.insert(rs, InstanceBuilder::new("BindableEvent").with_name("Shout"));
        let scripts = [actor_script(&mut d, "Quiet", listen), actor_script(&mut d, "Loud", &shout), actor_script(&mut d, "Other", listen)];
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, limit);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        check(&rt, r#"
            game.ReplicatedStorage.Shout.Event:Connect(function(from, info)
                workspace:SetAttribute("main", (workspace:GetAttribute("main") or "") .. from .. info.n)
            end)
        "#);
        for s in scripts { rt.run_script(s); }
        step(&rt, 8);
        check(&rt, r#"
            for _, name in {"Quiet", "Loud", "Other"} do
                assert(workspace:GetAttribute(name) == "s1 s2 s3", `{name} heard {workspace:GetAttribute(name)}`)
            end
            assert(workspace:GetAttribute("main") == "s1s2s3" and workspace:GetAttribute("parallel") == 9)
        "#);
        check_output(rt, "", 0);
    });
}

/// A BindableFunction's Invoke reaches the callback in whichever VM set it,
/// with its results, its waits and its error, and the last write counts.
#[test]
fn actor_invokes_a_callback_of_another_vm() {
    watchdog(|| for limit in [1, 3] {
        let answer = r#"
            local fn = Instance.new("BindableFunction")
            fn.Name = "Ask" .. script.Parent.Name
            fn.OnInvoke = function(n, info)
                if n == 0 then error("no zero", 0) end
                task.wait(0.05)
                return script.Parent.Name, n * 2, {at = info.at + Vector3.one}, nil
            end
            fn.Parent = game.ReplicatedStorage
        "#;
        let ask = r##"
            local fn = game.ReplicatedStorage:WaitForChild(WHOM)
            local name, twice, info, last = fn:Invoke(4, {at = Vector3.one})
            assert(name == "Answers" or name == "main")
            assert(twice == 8 and info.at == Vector3.one * 2 and last == nil)
            assert(select("#", fn:Invoke(4, {at = Vector3.one})) == 4)
            local ok, e = pcall(fn.Invoke, fn, 0)
            assert(not ok and e == "no zero", tostring(e))
            workspace:SetAttribute(KEY, "done")
        "##;
        let asks = |whom: &str, key: &str| ask.replace("WHOM", &format!("{whom:?}")).replace("KEY", &format!("{key:?}"));
        let mut d = Document::new_place();
        let scripts = [
            actor_script(&mut d, "Answers", answer),
            actor_script(&mut d, "Asks", &asks("AskAnswers", "ActorToActor")),
            actor_script(&mut d, "AsksMain", &format!("{}{}", asks("AskMain", "ActorToMain"), r#"
                task.desynchronize()
                local ok, e = pcall(function() return game.ReplicatedStorage.AskMain:Invoke(1) end)
                task.synchronize()
                workspace:SetAttribute("parallel", tostring(e))
            "#)),
        ];
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, limit);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        check(&rt, r#"
            local fn = Instance.new("BindableFunction")
            fn.Name = "AskMain"
            fn.OnInvoke = function(n, info)
                if n == 0 then error("no zero", 0) end
                return "main", n * 2, {at = info.at + Vector3.one}, nil
            end
            fn.Parent = game.ReplicatedStorage
        "#);
        for s in scripts { rt.run_script(s); }
        check(&rt, &format!("task.spawn(function() {} end)", asks("AskAnswers", "MainToActor")));
        step(&rt, 60);
        check(&rt, r#"
            for _, key in {"ActorToActor", "ActorToMain", "MainToActor"} do
                assert(workspace:GetAttribute(key) == "done", key)
            end
            local parallel = workspace:GetAttribute("parallel")
            assert(parallel:find("BindableFunction.Invoke is not safe to call in parallel", 1, true), parallel)
            -- The last write counts, also over another VM's callback.
            local fn = game.ReplicatedStorage.AskAnswers
            fn.OnInvoke = function() return "taken over" end
            assert(fn:Invoke() == "taken over")
        "#);
        // (Each refused call is reported once, where the callback ran.)
        let errors: Vec<_> = rt.leave().output.into_iter().filter(|(level, _)| *level == Level::Error).collect();
        assert!(errors.len() == 3 && errors.iter().all(|(_, e)| e.contains("no zero")), "{errors:?}");
    });
}

/// SharedTable as its reference page has it: which keys it takes, and that
/// `increment` needs a number to add to.
#[test]
fn shared_table_keys_and_increment() {
    let rt = run_actors(2, &[]);
    check(&rt, r#"
        local st = SharedTable.new({5, 6, name = "x"})
        assert(st[1] == 5 and st[2] == 6 and SharedTable.size(st) == 3)
        st[0] = true
        st[4294967295] = "last"
        assert(st[0] == true and st[4294967295] == "last")
        for _, key in {-1, 1.5, 4294967296, true, Vector3.one} do
            assert(not pcall(function() st[key] = 1 end), tostring(key))
            assert(not pcall(SharedTable.new, {[key] = 1}), tostring(key))
        end
        assert(SharedTable.increment(st, 1, 2) == 5 and st[1] == 7)
        assert(not pcall(SharedTable.increment, st, "missing", 1) and st.missing == nil)
        assert(not pcall(SharedTable.increment, st, "name", 1) and st.name == "x")
        local frozen = SharedTable.cloneAndFreeze(st)
        assert(not pcall(SharedTable.increment, frozen, 1, 1) and frozen[1] == 7)
        assert(st ~= SharedTable.clone(st) and st == st)
    "#);
}

/// Every property a script may read answers in a parallel phase what it
/// answers in a serial one, on an instance of every class it can make and on
/// the services.
#[test]
fn actor_parallel_property_sweep_matches_serial() {
    use roblox_editor_core::api::{Kind, ThreadSafety};
    watchdog(|| {
        let api = roblox_editor_core::api::get().unwrap();
        let mut source = String::from("local classes = {}\n");
        let mut names: Vec<&String> = api.classes.keys().collect();
        names.sort();
        for class in names {
            let service = doc::is_service(class);
            if !service && !doc::is_script_creatable(class) { continue }
            let mut props = Vec::new();
            let mut at = Some(class.as_str());
            while let Some(c) = at {
                let info = &api.classes[c];
                props.extend(info.members.iter().filter(|(_, m)| m.kind == Kind::Property && m.thread_safety != ThreadSafety::Unsafe).map(|(n, _)| format!("{n:?}")));
                at = info.superclass.as_deref();
            }
            props.sort();
            source += &format!("classes[{class:?}] = {{{service}, {{{}}}}}\n", props.join(","));
        }
        source += r#"
            local made = {}
            local folder = Instance.new("Folder", workspace)
            for class, info in classes do
                local ok, i = pcall(function()
                    if info[1] then return game:FindService(class) end
                    local i = Instance.new(class)
                    if class ~= "Player" then i.Parent = folder end
                    return i
                end)
                if ok and i then made[class] = i end
            end
            task.wait(0.1)
            local function read()
                local out = {}
                for class, i in made do
                    for _, name in classes[class][2] do
                        local ok, v = pcall(function() return i[name] end)
                        out[class .. "." .. name] = `{ok} {typeof(v)} {if typeof(v) == "table" or typeof(v) == "userdata" then "" else tostring(v)}`
                    end
                end
                return out
            end
            local before = read()
            task.desynchronize()
            local parallel = read()
            task.synchronize()
            local after = read()
            local n = 0
            for name, v in before do
                n += 1
                if parallel[name] ~= v and parallel[name] ~= after[name] then print("DIFFERS", name, v, "|", parallel[name]) end
            end
            assert(n > 5000, n)
            print("sweep done")
        "#;
        let mut d = Document::new_place();
        let s = actor_script(&mut d, "A", &source);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        step(&rt, 12);
        let out: Vec<String> = rt.leave().output.into_iter().map(|(_, l)| l).filter(|l| l.starts_with("DIFFERS") || l.contains("sweep done") || l.contains("Stack")).collect();
        assert!(out.len() == 1 && out[0].starts_with("sweep done"), "{out:#?}");
    });
}

/// How many VMs the Actors share changes nothing an Actor can see: waits,
/// phases, messages between Actors, and Actors cloned, nested, reparented
/// and destroyed while running.
#[test]
fn actor_histories_do_not_depend_on_the_vm_count() {
    let run = |limit: usize| {
        let source = r#"
            local actor = script:GetActor()
            local log, n = {}, 0
            local function note(what)
                table.insert(log, what)
                workspace:SetAttribute(actor.Name, table.concat(log, " "))
            end
            actor:BindToMessage("hi", function(from) note("hi:" .. from) end)
            actor:BindToMessageParallel("sum", function(a, b)
                local s = a + b
                task.synchronize()
                note("sum:" .. s)
            end)
            note("start")
            local index = tonumber(actor.Name:match("%d+"))
            for round = 1, 6 do
                task.wait(index % 3 / 60)
                task.desynchronize()
                local hit = workspace:Raycast(Vector3.new(0, 20, 0), Vector3.new(0, -40, 0))
                local y = if hit then hit.Position.Y else -1
                task.synchronize()
                note(`r{round}:{y}`)
                local other = game:GetService("ServerScriptService"):FindFirstChild("A" .. (index % 9 + 1))
                if other then
                    other:SendMessage("hi", actor.Name)
                    other:SendMessage("sum", index, round)
                end
            end
            note("end")
        "#;
        let mut d = Document::new_place();
        let scripts: Vec<Ref> = (1..=9).map(|i| actor_script(&mut d, &format!("A{i}"), source)).collect();
        let rt = Runtime::new().unwrap();
        actor_scheduler::set_limit(&rt.lua, limit);
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        check(&rt, r#"
            local p = Instance.new("Part")
            p.Anchored, p.Position, p.Parent = true, Vector3.new(0, 3, 0), workspace
        "#);
        for s in scripts { rt.run_script(s); }
        step(&rt, 4);
        check(&rt, r#"
            local sss = game:GetService("ServerScriptService")
            local nested = sss.A1:Clone()
            nested.Name = "N11"
            nested.Parent = sss.A2
            local far = sss.A3:Clone()
            far.Name = "N12"
            far.Parent = workspace
            sss.A4:Destroy()
            sss.A5.Parent = workspace
        "#);
        step(&rt, 30);
        let w = rt.leave();
        let ws = w.d().find_child(w.d().dom.root_ref(), "Workspace").unwrap();
        let Some(rbx_dom_weak::types::Variant::Attributes(attributes)) = w.d().prop(ws, "Attributes") else { panic!("no history: {:?}", w.output) };
        let mut histories: Vec<(String, String)> = attributes.iter().map(|(k, v)| (k.to_string(), format!("{v:?}"))).collect();
        histories.sort();
        histories
    };
    watchdog(move || {
        let one = run(1);
        assert_eq!(one.len(), 11, "{one:#?}");
        assert!(one.iter().filter(|(_, h)| h.contains("end")).count() == 10, "{one:#?}");
        for limit in [2, 5, 64] {
            assert_eq!(run(limit), one, "{limit} VMs");
        }
    });
}

/// Roblox's docs of BindToSimulationParallel: the serial bindings run first,
/// then each Actor's parallel ones by priority; task.synchronize goes on in
/// the same phase, and the frame doesn't end before it does.
const BINDS_SCRIPT: &str = r#"
local rs = game:GetService("RunService")
local actor = script:GetActor()
local order = {}
rs:BindToSimulationParallel(function(dt)
    table.insert(order, "second")
    local refused = not pcall(function() actor.Name = "Changed" end)
    task.synchronize()
    actor:SetAttribute("Dt", dt)
    actor:SetAttribute("Refused", refused)
    actor:SetAttribute("Order", table.concat(order, " "))
    actor:SetAttribute("Parallel", (actor:GetAttribute("Parallel") or 0) + 1)
end, Enum.StepFrequency.Hz30, 2)
rs:BindToSimulationParallel(function() table.insert(order, "first") end, Enum.StepFrequency.Hz30, 1)
rs:BindToSimulation(function()
    order = { "serial" }
    actor:SetAttribute("Serial", (actor:GetAttribute("Serial") or 0) + 1)
end)
"#;

#[test]
fn actor_memory_follows_script_ownership_before_any_binding_runs() {
    let mut d = Document::new_place();
    let root = d.dom.root_ref();
    let actor = d.dom.insert(root, InstanceBuilder::new("Actor"));
    let script = d.dom.insert(root, InstanceBuilder::new("Script").with_property("Source", BINDS_SCRIPT));
    assert!(!may_run_actors(&d.dom), "an unrelated script has no Actor VM");
    let folder = d.dom.insert(actor, InstanceBuilder::new("Folder"));
    d.dom.transfer_within(script, folder);
    assert!(may_run_actors(&d.dom), "a nested script can bind from a module or at runtime");
    d.dom.transfer_within(script, root);
    d.dom.insert(root, InstanceBuilder::new("ModuleScript").with_property("Source", "return Instance.new('Actor')"));
    assert!(!may_run_actors(&d.dom), "naming the class does not establish ownership");
}

#[test]
fn actor_binds_run_serial_then_parallel() {
    watchdog(|| {
        let sources = [("A", BINDS_SCRIPT), ("B", BINDS_SCRIPT), ("C", BINDS_SCRIPT)];
        let rt = run_actors(2, &sources);
        rt.world_mut().unwrap().sim.fixed = true;
        for frame in 0..4 {
            rt.sim_binds(BindKind::Simulation, frame);
            check(&rt, &format!(r#"
                for _, a in game.ServerScriptService:GetChildren() do
                    assert(a:GetAttribute("Serial") == {}, a.Name)
                    assert(a:GetAttribute("Parallel") == {}, a.Name)
                    assert(a:GetAttribute("Refused") and a:GetAttribute("Dt") == 1 / 30)
                    assert(a:GetAttribute("Order") == "serial first second", a:GetAttribute("Order"))
                end"#, frame + 1, frame / 2 + 1));
        }
        check_output(rt, "none", 0);
    });
}

#[test]
fn actor_binds_run_in_classic_places() {
    watchdog(|| {
        let rt = run_actors(2, &[("A", BINDS_SCRIPT), ("B", BINDS_SCRIPT)]);
        let rs = rt.world_mut().and_then(|w| w.d().find_child(w.d().dom.root_ref(), "RunService")).unwrap();
        for _ in 0..6 {
            rt.fire(rs, "PostSimulation", vec![mlua::Value::Number(1.0 / 60.0)]);
            step(&rt, 1);
        }
        check(&rt, r#"
            for _, a in game.ServerScriptService:GetChildren() do
                assert(a:GetAttribute("Serial") >= 5 and a:GetAttribute("Parallel") >= 2, a:GetAttribute("Parallel"))
            end
            local ok, why = pcall(function() game:GetService("RunService"):BindToSimulationParallel(function() end) end)
            assert(not ok and string.find(why, "rooted under an Actor"), why)"#);
        check_output(rt, "none", 0);
    });
}
/// EditableMesh (an `LObj` non-Instance Object) and `Content.fromObject(em)`
/// cross `Actor:SendMessage` intact, allow ThreadSafety=Safe reads in parallel,
/// reject unsafe mutations (including fast-path `SetColor`) in parallel, and
/// apply mutations to the shared mesh once synchronized.
#[test]
fn actor_transfers_editable_mesh_and_enforces_parallel_writes() {
    watchdog(|| {
        let mut d = Document::new_place();
        let worker = actor_script(&mut d, "OceanWorker", r#"
            local actor = script:GetActor()
            actor:BindToMessage("Compute", function(em, content, vid, cid)
                assert(typeof(em) == "Object", "expected Object, got " .. typeof(em))
                assert(em.ClassName == "EditableMesh", "expected EditableMesh, got " .. tostring(em.ClassName))
                assert(typeof(content) == "Content" and content.Object == em, "Content.fromObject must keep target")
                task.desynchronize()
                local pos = em:GetPosition(vid)
                assert(math.abs(pos.X - 1) < 1e-4 and math.abs(pos.Y - 2) < 1e-4 and math.abs(pos.Z - 3) < 1e-4)
                local ok_color = pcall(function() em:SetColor(cid, Color3.new(1, 0, 0)) end)
                assert(not ok_color, "SetColor must require the serial Actor phase")
                local ok_pos = pcall(function() em:SetPosition(vid, Vector3.new(9, 9, 9)) end)
                assert(not ok_pos, "SetPosition must require the serial Actor phase")
                task.synchronize()
                em:SetPosition(vid, Vector3.new(4, 5, 6))
                em:SetColor(cid, Color3.new(0.2, 0.4, 0.6))
                workspace:SetAttribute("done", true)
            end)
        "#);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(worker);
        rt.step(1.0 / 60.0);
        rt.lua.load(r#"
            local AS = game:GetService("AssetService")
            local em = AS:CreateEditableMesh()
            local v1 = em:AddVertex(Vector3.new(1, 2, 3))
            local v2 = em:AddVertex(Vector3.new(2, 2, 3))
            local v3 = em:AddVertex(Vector3.new(1, 3, 3))
            em:AddTriangle(v1, v2, v3)
            local cid = em:GetColors()[1]
            _G.test_em = em
            _G.test_v1 = v1
            _G.test_cid = cid
            local actor = game:GetService("ServerScriptService"):FindFirstChild("OceanWorker")
            actor:SendMessage("Compute", em, Content.fromObject(em), v1, cid)
        "#).exec().unwrap();
        for _ in 0..8 { rt.step(1.0 / 60.0); }
        rt.lua.load(r#"
            assert(workspace:GetAttribute("done") == true, "worker must finish Compute")
            local p = _G.test_em:GetPosition(_G.test_v1)
            assert(math.abs(p.X - 4) < 1e-4 and math.abs(p.Y - 5) < 1e-4 and math.abs(p.Z - 6) < 1e-4, tostring(p))
            local c = _G.test_em:GetColor(_G.test_cid)
            assert(math.abs(c.R - 0.2) < 1e-3 and math.abs(c.G - 0.4) < 1e-3 and math.abs(c.B - 0.6) < 1e-3, tostring(c))
        "#).exec().unwrap();
        check_output(rt, "", 0);
    });
}

/// Regression: when a match Actor connects to a shared RemoteEvent (like
/// `ReplicatedStorage.Gobblegum.OnServerEvent`) and is later destroyed or
/// disconnects, pruning the Actor's listeners must NOT remove the instance from
/// `World::listening` while the main VM (or another Actor) still listens to it.
#[test]
fn actor_destroy_and_disconnect_preserve_shared_remote_listeners() {
    watchdog(|| {
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        let remote = d.dom.insert(rs, InstanceBuilder::new("RemoteEvent").with_name("Gobblegum"));
        let player = d.dom.insert(
            d.find_child(d.dom.root_ref(), "Players").unwrap(),
            InstanceBuilder::new("Player").with_name("Player1"),
        );
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let main = d.dom.insert(
            sss,
            InstanceBuilder::new("Script")
                .with_name("Lobby")
                .with_property(
                    "Source",
                    r#"
                        local re = game.ReplicatedStorage.Gobblegum
                        re.OnServerEvent:Connect(function(p, kind, n)
                            print("LOBBY", p.Name, kind, n)
                        end)
                        local onceConn = re.OnServerEvent:Once(function()
                            print("LOBBY_ONCE")
                        end)
                        workspace:GetAttributeChangedSignal("CheckOnce"):Connect(function()
                            workspace:SetAttribute("OnceConnected", onceConn.Connected)
                        end)
                    "#,
                ),
        );
        let match_actor = actor_script(
            &mut d,
            "Match1",
            r#"
                local re = game.ReplicatedStorage.Gobblegum
                re.OnServerEvent:Connect(function(p, kind, n)
                    print("MATCH1", p.Name, kind, n)
                end)
            "#,
        );
        let match2_actor = actor_script(
            &mut d,
            "Match2",
            r#"
                local re = game.ReplicatedStorage.Gobblegum
                local c = re.OnServerEvent:Connect(function(p, kind, n)
                    print("MATCH2", p.Name, kind, n)
                end)
                script:GetActor():BindToMessage("Drop", function()
                    c:Disconnect()
                end)
            "#,
        );

        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        rt.run_script(main);
        rt.run_script(match_actor);
        rt.run_script(match2_actor);
        rt.step(1.0 / 60.0);

        // Destroy Match1 (runs stop_script_callbacks + prune_listener inside Match1's VM)
        // and explicitly Disconnect Match2's connection (fast namecall path).
        rt.lua
            .load(r#"
                game.ServerScriptService.Match1:Destroy()
                game.ServerScriptService.Match2:SendMessage("Drop")
            "#)
            .exec()
            .unwrap();
        for _ in 0..4 {
            rt.step(1.0 / 60.0);
        }

        // The lobby's Once connection must still report Connected == true, and
        // `Gobblegum` must still be in `World::listening`.
        rt.lua
            .load(r#"workspace:SetAttribute("CheckOnce", true)"#)
            .exec()
            .unwrap();
        rt.step(1.0 / 60.0);
        rt.lua
            .load(r#"assert(workspace:GetAttribute("OnceConnected") == true, "lobby Once connection was clobbered")"#)
            .exec()
            .unwrap();
        assert!(
            rt.world_mut().unwrap().listening.contains(&remote),
            "shared RemoteEvent was pruned from World::listening while main VM still listened"
        );

        // Fire OnServerEvent after Match1 was destroyed and Match2 disconnected:
        // the lobby handler and Once handler must still receive it.
        rt.deliver_event(
            remote,
            "OnServerEvent",
            Some(player),
            &[Xfer::Str(Box::from(*b"spin")), Xfer::Num(3.0)],
            &Some,
        );
        for _ in 0..4 {
            rt.step(1.0 / 60.0);
        }

        let out = rt.leave().output;
        assert!(!out.iter().any(|(level, _)| *level == Level::Error), "{out:?}");
        assert_eq!(
            out.iter().filter(|(_, s)| s.starts_with("LOBBY Player1 spin 3")).count(),
            1,
            "expected lobby handler to receive spin after Actor destroy/disconnect: {out:?}"
        );
        assert_eq!(
            out.iter().filter(|(_, s)| s.starts_with("LOBBY_ONCE")).count(),
            1,
            "expected lobby Once handler to fire: {out:?}"
        );
        assert_eq!(out.iter().filter(|(_, s)| s.starts_with("MATCH1")).count(), 0, "{out:?}");
        assert_eq!(out.iter().filter(|(_, s)| s.starts_with("MATCH2")).count(), 0, "{out:?}");
    });
}

/// When two Actors listen to the same RemoteEvent (and the main VM does not),
/// destroying one Actor keeps the other receiving events; destroying both
/// prunes the RemoteEvent from `World::listening`.
#[test]
fn actor_destroy_preserves_sibling_actor_listener_and_prunes_when_all_gone() {
    watchdog(|| {
        let mut d = Document::new_place();
        let rs = d.find_child(d.dom.root_ref(), "ReplicatedStorage").unwrap();
        let remote = d.dom.insert(rs, InstanceBuilder::new("RemoteEvent").with_name("Shared"));
        let a1 = actor_script(
            &mut d,
            "A1",
            r#"game.ReplicatedStorage.Shared.OnServerEvent:Connect(function(v) print("A1", v) end)"#,
        );
        let a2 = actor_script(
            &mut d,
            "A2",
            r#"game.ReplicatedStorage.Shared.OnServerEvent:Connect(function(v) print("A2", v) end)"#,
        );

        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        rt.run_script(a1);
        rt.run_script(a2);
        rt.step(1.0 / 60.0);

        rt.lua.load(r#"game.ServerScriptService.A1:Destroy()"#).exec().unwrap();
        for _ in 0..3 {
            rt.step(1.0 / 60.0);
        }
        assert!(
            rt.world_mut().unwrap().listening.contains(&remote),
            "sibling Actor still listens"
        );

        rt.deliver_event(remote, "OnServerEvent", None, &[Xfer::Num(7.0)], &Some);
        for _ in 0..3 {
            rt.step(1.0 / 60.0);
        }

        rt.lua.load(r#"game.ServerScriptService.A2:Destroy()"#).exec().unwrap();
        for _ in 0..3 {
            rt.step(1.0 / 60.0);
        }
        assert!(
            !rt.world_mut().unwrap().listening.contains(&remote),
            "once every VM stops listening, the instance should be pruned from World::listening"
        );

        let out = rt.leave().output;
        assert!(!out.iter().any(|(level, _)| *level == Level::Error), "{out:?}");
        assert_eq!(out.iter().filter(|(_, s)| s.starts_with("A2 7")).count(), 1, "{out:?}");
        assert_eq!(out.iter().filter(|(_, s)| s.starts_with("A1")).count(), 0, "{out:?}");
    });
}

/// TweenService:Create(...):Play() started inside an Actor VM must advance on
/// frame steps and fire Completed, matching main-VM TweenService behavior.
#[test]
fn actor_tween_service_steps_and_completes() {
    watchdog(|| {
        let mut d = Document::new_place();
        let ws = d.find_child(d.dom.root_ref(), "Workspace").unwrap();
        let rs = d.dom.insert(d.dom.root_ref(), InstanceBuilder::new("RunService").with_name("RunService"));
        let door = d.dom.insert(ws, InstanceBuilder::new("Part").with_name("Door"));
        let script = actor_script(
            &mut d,
            "MatchActor",
            r#"
                local TweenService = game:GetService("TweenService")
                local door = workspace:WaitForChild("Door")
                door.CFrame = CFrame.new(0, 5, 0)
                local tw = TweenService:Create(
                    door,
                    TweenInfo.new(0.1, Enum.EasingStyle.Quad, Enum.EasingDirection.InOut),
                    { CFrame = CFrame.new(0, 5, -7) }
                )
                tw.Completed:Connect(function(state)
                    print("DONE", tostring(state), math.round(door.Position.Z))
                end)
                tw:Play()
            "#,
        );

        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..12 {
            rt.step(1.0 / 60.0);
            rt.fire_event_now_then_dispatch(rs, "Heartbeat", vec![Value::Number(1.0 / 60.0)]);
        }

        let w = rt.leave();
        let pos = match w.doc.as_ref().unwrap().prop(door, "CFrame") {
            Some(rbx_dom_weak::types::Variant::CFrame(cf)) => cf.position,
            other => panic!("expected CFrame on Door, got {other:?}; output={:?}", w.output),
        };
        assert!(
            (pos.z - -7.0).abs() < 0.01,
            "expected Actor tween to move Door to Z=-7, got {pos:?}; output={:?}",
            w.output
        );
        assert!(
            w.output.iter().any(|(_, s)| s.starts_with("DONE Enum.PlaybackState.Completed -7")),
            "expected Completed callback in Actor VM, got {:?}",
            w.output
        );
    });
}

/// Debris:AddItem called inside an Actor VM must destroy the part once its
/// lifetime elapses.
#[test]
fn actor_debris_add_item_destroys_part() {
    watchdog(|| {
        let mut d = Document::new_place();
        let script = actor_script(
            &mut d,
            "DebrisActor",
            r#"
                local Debris = game:GetService("Debris")
                local p = Instance.new("Part")
                p.Name = "TempPiece"
                p.Parent = workspace
                Debris:AddItem(p, 0.05)
            "#,
        );

        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Play));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..10 {
            rt.step(1.0 / 60.0);
        }

        let w = rt.leave();
        let doc = w.doc.as_ref().unwrap();
        let ws = doc.find_child(doc.dom.root_ref(), "Workspace").unwrap();
        assert!(
            doc.find_child(ws, "TempPiece").is_none(),
            "expected Debris:AddItem in Actor VM to destroy TempPiece; output={:?}",
            w.output
        );
    });
}
