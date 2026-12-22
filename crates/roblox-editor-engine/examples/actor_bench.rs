//! Parallel Luau benchmark: one place with N Actors, one kind of work, a
//! JSON line of frame times, start time and memory (checks/actors/run.mjs
//! runs the whole table, natively and as wasm in Node).
//!
//! `actor_bench KIND ACTORS FRAMES`. The digest is a hash of every NPC's
//! pose and every result an Actor published after the last frame: two builds
//! that ran the same simulation print the same one.
use roblox_editor_core::doc::Document;
use roblox_editor_core::time::Instant;
use roblox_editor_engine::runtime::{RunMode, Runtime, World};
use rbx_dom_weak::types::{Attributes, CFrame, Matrix3, Ref, Variant, Vector3};
use rbx_dom_weak::InstanceBuilder;

/// Nothing runs once started: one message binding and a long wait each.
const IDLE: &str = r#"
script:GetActor():BindToMessageParallel("never", function() end)
task.wait(1e6)
"#;

/// A little maths in the parallel phase, nothing written.
const LIGHT: &str = r#"
local index, total = script:GetAttribute("Index"), 0
game:GetService("RunService").Heartbeat:ConnectParallel(function(dt)
    for i = 1, 20 do total += math.noise(index * 0.37, i * 0.11, total * 0.01) end
end)
"#;

/// The usual NPC loop: a wait every frame, some serial maths.
const TIMERS: &str = r#"
local index, total = script:GetAttribute("Index"), 0
while true do
    task.wait()
    for i = 1, 20 do total += math.noise(index * 0.37, i * 0.11, total * 0.01) end
end
"#;

/// One message in, one shared increment and one published value out.
const MESSAGES: &str = r#"
local index = script:GetAttribute("Index")
local board = game:GetService("SharedTableRegistry"):GetSharedTable("Board")
script:GetActor():BindToMessageParallel("work", function(job)
    board[index] = (board[index] or 0) + job.amount * #job.list
end)
"#;

/// NPC steering: raycasts, neighbour reads and noise in parallel, then the
/// move after task.synchronize.
const HEAVY: &str = r#"
local index = script:GetAttribute("Index")
local npcs = workspace.Npcs
local me = npcs["Npc" .. index]
local count = #npcs:GetChildren()
local params = RaycastParams.new()
params.FilterDescendantsInstances = {npcs}
local slow = script:GetAttribute("Slow") or 1
local tick = 0
game:GetService("RunService").Heartbeat:ConnectParallel(function(dt)
    tick += 1
    local at = me.Position
    local steer = Vector3.zero
    for i = 1, 24 * slow do
        local a = i * math.pi / 12 + index
        local ray = Vector3.new(math.cos(a) * 40, -1, math.sin(a) * 40)
        local hit = workspace:Raycast(at, ray, params)
        if hit then steer += (at - hit.Position) / (1 + hit.Distance) else steer += ray * 0.002 end
    end
    for i = 1, 8 do
        local other = npcs["Npc" .. ((index + i * 7) % count + 1)]
        local away = at - other.Position
        local d = away.Magnitude
        if d > 0.01 and d < 12 then steer += away / d end
    end
    local height = 0
    for i = 1, 400 * slow do
        height += math.noise(at.X * 0.02 + i, at.Z * 0.02, tick * 0.01)
    end
    local flat = Vector3.new(steer.X + math.clamp(height, -2, 2), 0, steer.Z)
    local step = if flat.Magnitude > 0.001 then flat.Unit * 12 * dt else Vector3.zero
    task.synchronize()
    me.CFrame = CFrame.new(at + step)
end)
"#;

fn vec3(x: f32, y: f32, z: f32) -> Vector3 {
    Vector3::new(x, y, z)
}

fn block(name: String, size: Vector3, at: Vector3) -> InstanceBuilder {
    InstanceBuilder::new("Part")
        .with_name(name)
        .with_property("Size", size)
        .with_property("Anchored", true)
        .with_property("CFrame", CFrame::new(at, Matrix3::identity()))
}

fn place(kind: &str, actors: usize) -> (Document, Vec<Ref>) {
    let (source, npcs, slow) = match kind {
        "idle" => (IDLE, false, false),
        "light" => (LIGHT, false, false),
        "timers" => (TIMERS, false, false),
        "messages" => (MESSAGES, false, false),
        "heavy" => (HEAVY, true, false),
        "skewed" => (HEAVY, true, true),
        _ => panic!("unknown kind {kind}"),
    };
    let mut d = Document::new_place();
    let ws = d.workspace().unwrap();
    let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    if npcs {
        d.dom.insert(ws, block("Ground".into(), vec3(1024.0, 4.0, 1024.0), vec3(0.0, -2.0, 0.0)));
        for i in 0..400 {
            let (x, z) = ((i % 20) as f32 * 24.0 - 228.0, (i / 20) as f32 * 24.0 - 228.0);
            d.dom.insert(ws, block(format!("Wall{i}"), vec3(2.0 + (i % 5) as f32, 12.0, 2.0 + (i % 3) as f32), vec3(x, 6.0, z)));
        }
        let folder = d.dom.insert(ws, InstanceBuilder::new("Folder").with_name("Npcs"));
        let side = (actors as f32).sqrt().ceil() as usize;
        for i in 0..actors {
            let (x, z) = ((i % side) as f32 * 9.0 - side as f32 * 4.5 + 5.0, (i / side) as f32 * 9.0 - side as f32 * 4.5 + 5.0);
            d.dom.insert(folder, block(format!("Npc{}", i + 1), vec3(2.0, 5.0, 1.0), vec3(x, 3.0, z)));
        }
    }
    let scripts = (0..actors)
        .map(|i| {
            let actor = d.dom.insert(sss, InstanceBuilder::new("Actor").with_name(format!("Actor{}", i + 1)));
            let mut attributes = Attributes::new().with("Index", (i + 1) as f64);
            if slow && i == 0 {
                attributes = attributes.with("Slow", 40.0);
            }
            d.dom.insert(
                actor,
                InstanceBuilder::new("Script")
                    .with_property("Source", source)
                    .with_property("Attributes", attributes),
            )
        })
        .collect();
    (d, scripts)
}

/// FNV-1a over what the Actors left in the DataModel and the SharedTable.
fn digest(rt: &Runtime, actors: usize) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
    };
    let board: Vec<f64> = rt
        .lua
        .load(
            r#"local n = ...
            local b, out = game:GetService("SharedTableRegistry"):GetSharedTable("Board"), {}
            for i = 1, n do out[i] = b[i] or -1 end
            return out"#,
        )
        .call(actors)
        .unwrap();
    for v in board {
        eat(&v.to_bits().to_le_bytes());
    }
    let w = rt.leave();
    let d = w.d();
    let top = d.dom.get_by_ref(d.workspace().unwrap()).unwrap().children();
    if let Some(&folder) = top.iter().find(|r| d.dom.get_by_ref(**r).unwrap().name == "Npcs") {
        for &c in d.dom.get_by_ref(folder).unwrap().children() {
            let Some(Variant::CFrame(cf)) = d.prop(c, "CFrame") else { panic!("an NPC without a CFrame") };
            for v in [cf.position.x, cf.position.y, cf.position.z] {
                eat(&v.to_bits().to_le_bytes());
            }
        }
    }
    if std::env::var_os("ACTOR_BENCH_LOG").is_some() {
        eprintln!("{:?}", w.output);
    }
    let errors: Vec<_> = w.output.iter().filter(|(l, _)| *l != roblox_editor_core::log::Level::Info).take(3).collect();
    assert!(errors.is_empty(), "{errors:?}");
    h
}

#[cfg(target_os = "linux")]
fn memory() -> f64 {
    let pages: f64 = std::fs::read_to_string("/proc/self/statm").unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    pages * 4096.0 / 1048576.0
}
#[cfg(target_arch = "wasm32")]
fn memory() -> f64 {
    core::arch::wasm32::memory_size(0) as f64 / 16.0
}
#[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
fn memory() -> f64 {
    f64::NAN
}

#[cfg(target_os = "linux")]
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}
#[cfg(not(target_os = "linux"))]
fn threads() -> usize {
    1
}

fn bench(kind: &str, actors: usize, frames: usize) -> String {
    const DT: f64 = 1.0 / 60.0;
    let (doc, scripts) = place(kind, actors);
    let rs = doc.find_child(doc.dom.root_ref(), "RunService");
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(doc, RunMode::Play));
    rt.bind_globals().unwrap();
    rt.lua
        .load(r#"game:GetService("SharedTableRegistry"):SetSharedTable("Board", SharedTable.new({}))"#)
        .exec()
        .unwrap();
    let rs = rs.unwrap_or_else(|| {
        rt.lua.load(r#"game:GetService("RunService")"#).exec().unwrap();
        let w = rt.lua.app_data_ref::<World>().unwrap();
        w.d().find_child(w.d().dom.root_ref(), "RunService").expect("RunService")
    });
    let send = (kind == "messages").then(|| {
        rt.lua
            .load(
                r#"local n = ...
                local actors = {}
                for i = 1, n do actors[i] = game:GetService("ServerScriptService")["Actor" .. i] end
                return function(tick)
                    for i, a in actors do a:SendMessage("work", {amount = tick, list = {i, tick, "x"}}) end
                end"#,
            )
            .call::<mlua::Function>(actors)
            .unwrap()
    });
    let before = memory();
    let start = Instant::now();
    for s in scripts {
        rt.run_script(s);
    }
    rt.dispatch();
    let started = start.elapsed().as_secs_f64() * 1e3;
    let mut times = Vec::with_capacity(frames);
    // (The first second settles allocations and inline caches.)
    let warm = 60.min(frames / 4);
    for f in 0..frames + warm {
        let t = Instant::now();
        rt.step_tasks(DT);
        if let Some(send) = &send {
            send.call::<()>(f + 1).unwrap();
        }
        rt.fire_event_now_then_dispatch(rs, "Heartbeat", vec![mlua::Value::Number(DT)]);
        rt.dispatch();
        if f >= warm {
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }
    let (used, threads) = (memory() - before, threads());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    format!(
        "{{\"kind\":\"{kind}\",\"actors\":{actors},\"frames\":{frames},\"start_ms\":{started:.2},\"mean_ms\":{mean:.4},\"p50_ms\":{:.4},\"p99_ms\":{:.4},\"max_ms\":{:.4},\"mem_mb\":{used:.1},\"threads\":{threads},\"digest\":\"{:016x}\"}}",
        at(0.5), at(0.99), at(1.0), digest(&rt, actors)
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, actors, frames] = args.as_slice() else {
        eprintln!("actor_bench KIND ACTORS FRAMES (idle, light, timers, messages, heavy, skewed)");
        std::process::exit(2);
    };
    println!("{}", bench(kind, actors.parse().unwrap(), frames.parse().unwrap()));
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::sync::atomic::{AtomicBool, Ordering};
    use wasm_bindgen::prelude::*;

    static STARTED: AtomicBool = AtomicBool::new(false);

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn perf_now_ms() -> f64;
        #[wasm_bindgen(thread_local_v2, js_namespace = performance, js_name = timeOrigin)]
        static TIME_ORIGIN: f64;
        #[wasm_bindgen(js_namespace = console, js_name = error)]
        fn console_error(s: &str);
    }

    /// Luau's clock (roblox-editor-web's main.rs has the player's).
    #[unsafe(no_mangle)]
    pub extern "C" fn roblox_editor_wasi_clock_ns(clock_id: u32) -> u64 {
        if !STARTED.load(Ordering::Relaxed) {
            return 0;
        }
        // (Each worker counts `now` from its own start.)
        let origin = if cfg!(target_feature = "atomics") { TIME_ORIGIN.with(|t| *t) } else { 0.0 };
        let ms = if clock_id == 0 { js_sys::Date::now() } else { origin + perf_now_ms() };
        (ms.max(0.0) * 1e6) as u64
    }

    unsafe extern "C" {
        fn __wasm_call_ctors();
    }

    pub fn start() {
        // (With atomics every worker's instance runs `main`.)
        if STARTED.load(Ordering::Acquire) {
            return;
        }
        unsafe { __wasm_call_ctors() };
        STARTED.store(true, Ordering::Release);
        std::panic::set_hook(Box::new(|info| console_error(&info.to_string())));
    }

    #[wasm_bindgen]
    pub fn bench(kind: &str, actors: usize, frames: usize) -> String {
        super::bench(kind, actors, frames)
    }

    #[cfg(target_feature = "atomics")]
    #[wasm_bindgen]
    pub fn expect(workers: usize) {
        roblox_editor_engine::runtime::expect_actor_workers(workers);
    }

    #[cfg(target_feature = "atomics")]
    #[wasm_bindgen]
    pub fn serve() {
        roblox_editor_engine::runtime::serve_actors();
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    wasm::start();
}
