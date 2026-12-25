//! The names that the build script reads from the source for each domain's
//! writes. One too many takes a write off its direct path, one too few loses it.

use std::fmt::Write as _;

use rbx_dom_weak::{types::Variant, InstanceBuilder};
use roblox_editor_core::doc::Document;

use super::member_claims::{NEWINDEX_CLAIMS, NEWINDEX_CLAIMS_PAIRS};
use crate::runtime::{RunMode, Runtime, World};

/// One line per name: `domain name`, or `domain Class.Name` where only that
/// class has it.
fn list() -> String {
    let mut out = String::new();
    for ((domain, names), (_, pairs)) in NEWINDEX_CLAIMS.iter().zip(NEWINDEX_CLAIMS_PAIRS) {
        for name in *names {
            writeln!(out, "{domain} {name}").unwrap();
        }
        for (name, class) in *pairs {
            writeln!(out, "{domain} {class}.{name}").unwrap();
        }
    }
    out
}

/// A name that a domain's newindex takes on purpose joins newindex_claims.txt.
/// A crowd of new ones means that the build script followed a wrong name.
#[test]
fn the_domains_take_the_writes_they_are_known_to_take() {
    let (known, now) = (include_str!("newindex_claims.txt"), list());
    let lacks = |all: &str, line: &&str| !all.lines().any(|l| l == *line);
    let new: Vec<_> = now.lines().filter(|l| lacks(known, l)).collect();
    let lost: Vec<_> = known.lines().filter(|l| lacks(&now, l)).collect();
    assert!(new.is_empty() && lost.is_empty(), "new {}: {new:?}\nlost {}: {lost:?}", new.len(), lost.len());
}

const WRITES: &str = r#"
    local log = {}
    local function say(...) table.insert(log, table.concat({...}, " ")) end
    local function show(v)
        if typeof(v) ~= "CFrame" then return tostring(v) end
        local n = { v:GetComponents() }
        for i, x in n do n[i] = string.format("%.4f", x) end
        return table.concat(n, ",")
    end
    local function part(at, anchored)
        local p = Instance.new("Part")
        p.Anchored, p.CFrame, p.Parent = anchored, CFrame.new(at, 50, 0), workspace
        return p
    end
    for _, heard in { false, true } do
        local still, held, arm = part(0, true), part(20, true), part(22, false)
        local joint = Instance.new("Motor6D")
        joint.Part0, joint.Part1, joint.C0, joint.Parent = held, arm, CFrame.new(2, 0, 0), held
        local bone = Instance.new("Bone", still)
        local all = { still = still, held = held, arm = arm, joint = joint, bone = bone }
        if heard then
            for name, i in all do
                i.Changed:Connect(function(key) say("heard", name, key, show(i[key])) end)
                local pose = if name == "joint" then "C0" else "CFrame"
                i:GetPropertyChangedSignal(pose):Connect(function() say("signal", name, pose) end)
            end
        end
        local function write(name, key, value)
            for _ = 1, 2 do
                local ok, why = pcall(function() all[name][key] = value end)
                say("wrote", name, key, tostring(ok), ok and show(all[name][key]) or why)
                say("arm", show(arm.CFrame), "bone", show(bone.TransformedWorldCFrame))
            end
        end
        local turned = CFrame.new(1, 2, 3) * CFrame.Angles(.1, .2, .3)
        write("bone", "Transform", turned)
        write("bone", "CFrame", turned)
        write("joint", "Transform", turned)
        write("joint", "C0", turned)
        write("joint", "C1", turned)
        write("still", "CFrame", turned)
        write("held", "CFrame", turned)
        write("arm", "CFrame", CFrame.new(5, 60, 5))
        write("arm", "Anchored", true)
        write("arm", "Anchored", false)
        write("still", "Anchored", false)
        write("still", "Anchored", true)
        write("bone", "Transform", CFrame.identity)
        write("bone", "Transform", "no pose")
        task.wait()
    end
    workspace:SetAttribute("Log", table.concat(log, "\n"))
"#;

fn written() -> String {
    let mut d = Document::new_place();
    let server = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    let script = d.insert(server, InstanceBuilder::new("Script").with_property("Source", WRITES.to_string()));
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(d, RunMode::Run));
    rt.bind_globals().unwrap();
    rt.run_script(script);
    for _ in 0..4 {
        rt.step(1.0 / 60.0);
    }
    let w = rt.leave();
    let ws = w.d().workspace().unwrap();
    match w.d().prop(ws, "Attributes") {
        Some(Variant::Attributes(all)) => match all.get("Log") {
            Some(Variant::String(log)) => log.clone(),
            other => panic!("{other:?} {:?}", w.output),
        },
        other => panic!("{other:?} {:?}", w.output),
    }
}

/// A write that takes the direct path and one that asks every domain leave the
/// same values and tell the same listeners.
#[test]
fn a_write_does_the_same_on_both_paths() {
    const ASKS_ALL: &str = "ROBLOX_EDITOR_ROUTE_CHECK";
    const TO: &str = "ROBLOX_EDITOR_TEST_WRITES";
    if let Some(to) = std::env::var_os(TO) {
        return std::fs::write(to, written()).unwrap();
    }
    let run = |asks_all: bool| {
        let to = std::env::temp_dir().join(format!("roblox-editor-writes-{}-{asks_all}", std::process::id()));
        let mut c = std::process::Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "--nocapture", "runtime::domains::member_claims_tests::a_write_does_the_same_on_both_paths"]);
        c.env_remove(ASKS_ALL).env(TO, &to);
        if asks_all {
            c.env(ASKS_ALL, "1");
        }
        let said = c.output().unwrap();
        let said = String::from_utf8_lossy(&said.stdout).into_owned() + &String::from_utf8_lossy(&said.stderr);
        let log = std::fs::read_to_string(&to);
        let _ = std::fs::remove_file(&to);
        assert!(!said.contains("ROUTE MISS"), "{said}");
        log.unwrap_or_else(|e| panic!("{e}: {said}"))
    };
    let (direct, all) = (run(false), run(true));
    assert!(direct.lines().filter(|l| l.starts_with("wrote")).count() == 56 && direct.contains("heard still CFrame"), "{direct}");
    for (a, b) in direct.lines().zip(all.lines()) {
        assert_eq!(a, b);
    }
    assert_eq!(direct.lines().count(), all.lines().count());
}
