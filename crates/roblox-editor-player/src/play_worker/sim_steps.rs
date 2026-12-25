//! What the preview's simulation worker does in a step, measured without a browser:
//! the same calls in the same order (web/preview/worker.js), on simulated time.
//! See checks/preview-simulation/README.md, "Work per step".
use super::*;
use crate::preview::PreviewDocument;
use roblox_editor_core::{bench, doc::DocKind, sim_clock};
use std::hash::{Hash, Hasher};
use std::io::Write;

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// CPU time of this thread in milliseconds.
fn cpu_ms() -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid timespec out-pointer and a clock Linux defines.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    ts.tv_sec as f64 * 1000.0 + ts.tv_nsec as f64 / 1e6
}

/// Every plain value of a document in tree order, without references: those are
/// numbered differently in every run.
fn fingerprint(doc: &Document) -> (u64, usize) {
    let mut hash = rustc_hash::FxHasher::default();
    let mut stack = vec![doc.dom.root_ref()];
    let mut count = 0;
    while let Some(r) = stack.pop() {
        let Some(item) = doc.dom.get_by_ref(r) else { continue };
        count += 1;
        item.name.hash(&mut hash);
        item.class.as_str().hash(&mut hash);
        let mut props: Vec<_> = item.properties.iter().map(|(key, value)| (key.as_str(), value)).collect();
        props.sort_unstable_by_key(|(key, _)| *key);
        for (key, value) in props {
            let bits: Vec<u32> = match value {
                Variant::CFrame(c) => {
                    let (p, o) = (c.position, c.orientation);
                    [p.x, p.y, p.z, o.x.x, o.x.y, o.x.z, o.y.x, o.y.y, o.y.z, o.z.x, o.z.y, o.z.z].map(f32::to_bits).to_vec()
                }
                Variant::Vector3(v) => [v.x, v.y, v.z].map(f32::to_bits).to_vec(),
                Variant::Float32(v) => vec![v.to_bits()],
                Variant::Float64(v) => vec![v.to_bits() as u32, (v.to_bits() >> 32) as u32],
                Variant::Int32(v) => vec![*v as u32],
                Variant::Int64(v) => vec![*v as u32, (*v >> 32) as u32],
                Variant::Bool(v) => vec![u32::from(*v)],
                Variant::Enum(v) => vec![v.to_u32()],
                Variant::Color3(v) => [v.r, v.g, v.b].map(f32::to_bits).to_vec(),
                Variant::String(v) => {
                    v.hash(&mut hash);
                    Vec::new()
                }
                _ => continue,
            };
            key.hash(&mut hash);
            bits.hash(&mut hash);
        }
        stack.extend(item.children().iter().rev());
    }
    (hash.finish(), count)
}

struct Row {
    phase: &'static str,
    step: usize,
    work: f64,
    cpu: f64,
    sections: Vec<(&'static str, f64, u64)>,
}

/// `SIM_KEYS`: the keys held from a step on, as "130:W 400:W,D 430:W 900:".
fn held_keys(plan: &str) -> Vec<(usize, Vec<egui::Key>)> {
    let key = |name: &str| egui::Key::from_name(name).unwrap_or_else(|| panic!("SIM_KEYS: no key {name}"));
    let parse = |part: &str| {
        let (step, keys) = part.split_once(':').expect("SIM_KEYS: step:key,key");
        (step.parse().unwrap(), keys.split(',').filter(|k| !k.is_empty()).map(key).collect())
    };
    plan.split_whitespace().map(parse).collect()
}

/// `SIM_PERF`: "steps ctl ack", as "server:479,client:480 /x/ctl /x/ack": perf counts only
/// inside those steps (`perf record -D -1 --control fifo:/x/ctl,/x/ack`).
struct PerfSteps {
    steps: Vec<String>,
    control: std::fs::File,
    done: std::io::BufReader<std::fs::File>,
}

impl PerfSteps {
    fn read(plan: &str) -> Self {
        let mut parts = plan.split_whitespace();
        let mut part = || parts.next().expect("SIM_PERF: steps, control and answer file");
        let steps = part().split(',').map(str::to_owned).collect();
        let control = std::fs::OpenOptions::new().write(true).open(part()).unwrap();
        Self { steps, control, done: std::io::BufReader::new(std::fs::File::open(part()).unwrap()) }
    }

    fn has(&self, phase: &str, step: usize) -> bool {
        self.steps.iter().any(|s| s.split_once(':').is_some_and(|(p, n)| p == phase && n.parse() == Ok(step)))
    }

    /// "enable" or "disable", answered before this returns.
    fn tell(&mut self, word: &str) {
        writeln!(self.control, "{word}").unwrap();
        std::io::BufRead::read_line(&mut self.done, &mut String::new()).unwrap();
    }
}

/// Presses and releases what changes between two sets of held keys.
fn hold_keys(game: &mut Game, before: &[egui::Key], now: &[egui::Key]) {
    let event = |key: egui::Key, pressed| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: Default::default(),
    };
    let released = before.iter().filter(|k| !now.contains(k)).map(|k| event(*k, false));
    let pressed = now.iter().filter(|k| !before.contains(k)).map(|k| event(*k, true));
    game.phys.ingest_events(&released.chain(pressed).collect::<Vec<_>>());
}

fn at(sorted: &[f64], share: f64) -> f64 {
    sorted.get(((sorted.len() as f64 * share) as usize).min(sorted.len().saturating_sub(1))).copied().unwrap_or(0.0)
}

#[test]
#[ignore = "measures the place in SIM_PLACE"]
fn work_per_step() {
    let path = setting("SIM_PLACE").expect("SIM_PLACE: a place file");
    let steps: usize = setting("SIM_STEPS").map_or(900, |v| v.parse().unwrap());
    let skip: usize = setting("SIM_SKIP").map_or(300, |v| v.parse().unwrap());
    let states = setting("SIM_STATES").map(|file| std::io::BufWriter::new(std::fs::File::create(file).unwrap()));
    let drive = setting("SIM_DRIVE").map(|file| std::fs::read_to_string(file).unwrap());
    let drive_client = setting("SIM_DRIVE_CLIENT").map(|file| std::fs::read_to_string(file).unwrap());
    let stack = thread::Builder::new().stack_size(64 * 1024 * 1024);
    stack.spawn(move || measure(&path, steps, skip, states, drive, drive_client)).unwrap().join().unwrap();
}

fn measure(
    path: &str,
    steps: usize,
    skip: usize,
    mut states: Option<impl Write>,
    drive: Option<String>,
    drive_client: Option<String>,
) {
    // `SIM_RATE`: pictures per second; the server keeps its own rate, as in the website's worker.
    let picture = setting("SIM_RATE").map_or(STEP, |rate| 1.0 / rate.parse::<f64>().unwrap());
    let mut server_due = 0.0;
    sim_clock::enable(picture);
    bench::set_lua_profiling(setting("SIM_LUA").is_some());
    let mut game = Game::new(None);
    game.fixed_dt = Some(STEP as f32);
    let bytes = std::fs::read(path).unwrap();
    let name = std::path::Path::new(path).file_name().unwrap().to_string_lossy().into_owned();
    PreviewDocument::decode(DocKind::Place, name, bytes).unwrap().install(&mut game);
    let mut sim = Simulation::new(game);
    crate::preview::start(&mut sim.game, DocKind::Place);
    sim.game.play.as_mut().unwrap().map.dedicated_simulation = true;
    drop(sim.capture());
    let keys = setting("SIM_KEYS").map(|plan| held_keys(&plan)).unwrap_or_default();
    let mut held: &[egui::Key] = &[];
    let mut perf = setting("SIM_PERF").map(|plan| PerfSteps::read(&plan));
    let mut rows: Vec<Row> = Vec::with_capacity(steps * 3);
    for step in 0..steps {
        sim_clock::advance();
        if let Some((_, now)) = keys.iter().find(|(from, _)| *from == step) {
            hold_keys(&mut sim.game, held, now);
            held = now;
        }
        if step == skip.min(120) {
            for (side, code) in [(Side::Server, &drive), (Side::Client, &drive_client)] {
                if let Some(code) = code {
                    assert_eq!(sim.game.run_luau(side, code), None);
                }
            }
        }
        server_due += picture;
        let servers = ((server_due + STEP * 1e-6) / STEP) as usize;
        server_due -= servers as f64 * STEP;
        for phase in ["frame", "client"].into_iter().chain(std::iter::repeat_n("server", servers)) {
            bench::take_sections();
            let mut watched = perf.as_mut().filter(|p| p.has(phase, step));
            if let Some(p) = &mut watched {
                p.tell("enable");
            }
            let (cpu, work) = (cpu_ms(), bench::instructions());
            match phase {
                "frame" => {
                    sim.render(picture as f32);
                    drop(sim.capture());
                }
                "client" => sim.step(Side::Client, picture as f32),
                _ => sim.step(Side::Server, STEP as f32),
            }
            let work = bench::instructions().saturating_sub(work) as f64 / 1e6;
            if let Some(p) = &mut watched {
                p.tell("disable");
            }
            rows.push(Row { phase, step, work, cpu: cpu_ms() - cpu, sections: bench::take_sections() });
        }
        for line in sim.game.log.drain(..) {
            if setting("SIM_LOG").is_some() {
                eprintln!("{step} {}", line.text);
            }
        }
        if let Some(out) = states.as_mut() {
            let shown = fingerprint(&sim.game.doc);
            let other = sim.game.play.as_ref().and_then(|s| s.other_doc.as_ref()).map(fingerprint);
            writeln!(out, "{step} {shown:x?} {other:x?}").unwrap();
        }
    }
    for phase in ["frame", "client", "server"] {
        let of: Vec<&Row> = rows.iter().filter(|r| r.phase == phase && r.step >= skip).collect();
        let sorted = |f: fn(&Row) -> f64| {
            let mut v: Vec<f64> = of.iter().map(|r| f(r)).collect();
            v.sort_by(f64::total_cmp);
            v
        };
        let (work, cpu) = (sorted(|r| r.work), sorted(|r| r.cpu));
        println!(
            "{phase:6} steps {} Minstr p50 {:.2} p99 {:.2} max {:.2} | cpu ms p50 {:.2} p99 {:.2} max {:.2}",
            of.len(), at(&work, 0.5), at(&work, 0.99), at(&work, 1.0), at(&cpu, 0.5), at(&cpu, 0.99), at(&cpu, 1.0),
        );
        let early = rows.iter().filter(|r| r.phase == phase && r.step < skip).max_by(|a, b| a.work.total_cmp(&b.work));
        if let Some(r) = early {
            println!("       largest before the window: step {} {:.1} Minstr {:.1} ms", r.step, r.work, r.cpu);
        }
        let mut totals = rustc_hash::FxHashMap::<&str, (f64, u64)>::default();
        for (name, amount, calls) in of.iter().flat_map(|r| &r.sections) {
            let e = totals.entry(name).or_default();
            e.0 += amount;
            e.1 += calls;
        }
        let mut totals: Vec<_> = totals.into_iter().collect();
        totals.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        let n = of.len().max(1) as f64;
        for (name, (amount, calls)) in totals.iter().take(setting("SIM_TOP").map_or(45, |v| v.parse().unwrap())) {
            println!("    {:9.3} {:9.1} {name}", amount / n, *calls as f64 / n);
        }
        let mut slow = of.clone();
        slow.sort_by(|a, b| b.work.total_cmp(&a.work));
        for r in slow.iter().take(10) {
            let mut s = r.sections.clone();
            s.sort_by(|a, b| b.1.total_cmp(&a.1));
            let parts: Vec<String> = s.iter().take(14).map(|(n, a, c)| format!("{n} {a:.1}/{c}")).collect();
            println!("  slow step {} {:.1} Minstr {:.1} ms: {}", r.step, r.work, r.cpu, parts.join(", "));
        }
    }
    sim.game.stop_play_now(&mut ());
}

/// TMP: `SIM_PLAYERS` players of one place in one process, each with a client of its own.
#[test]
#[ignore = "measures the place in SIM_PLACE"]
fn work_with_players() {
    let stack = thread::Builder::new().stack_size(64 * 1024 * 1024);
    stack.spawn(with_players).unwrap().join().unwrap();
}

fn with_players() {
    let n: usize = setting("SIM_PLAYERS").unwrap().parse().unwrap();
    let steps: usize = setting("SIM_STEPS").unwrap().parse().unwrap();
    let skip: usize = setting("SIM_SKIP").unwrap().parse().unwrap();
    sim_clock::enable(STEP);
    let mut game = Game::new(None);
    game.fixed_dt = Some(STEP as f32);
    let bytes = std::fs::read(setting("SIM_PLACE").unwrap()).unwrap();
    PreviewDocument::decode(DocKind::Place, "Game.rbxl".into(), bytes).unwrap().install(&mut game);
    game.start_play_multi_joined(n);
    let bot = setting("SIM_BOT").map(|f| std::fs::read_to_string(f).unwrap());
    let ctx = egui::Context::default();
    let mut perf = setting("SIM_PERF").map(|plan| PerfSteps::read(&plan));
    let (mut work, mut totals) = (Vec::new(), rustc_hash::FxHashMap::<&str, (f64, u64)>::default());
    let mut slow = Vec::new();
    for step in 0..steps {
        sim_clock::advance();
        if step == 60 {
            for i in 0..n {
                if let Some(code) = &bot {
                    assert_eq!(game.run_luau_client(i, code), None);
                }
            }
        }
        bench::take_sections();
        let mut watched = perf.as_mut().filter(|p| p.has("all", step));
        if let Some(p) = &mut watched {
            p.tell("enable");
        }
        let from = bench::instructions();
        game.play_tick(&ctx, STEP as f32, &mut (), true, false);
        let spent = bench::instructions().saturating_sub(from) as f64 / 1e6;
        if let Some(p) = &mut watched {
            p.tell("disable");
        }
        let sections = bench::take_sections();
        for line in game.log.drain(..) {
            if line.text.contains("PROBE") || step < 90 && setting("SIM_LOG").is_some() {
                eprintln!("{step} {}", line.text);
            }
        }
        if step >= skip {
            work.push(spent);
            for &(name, amount, calls) in &sections {
                let e = totals.entry(name).or_default();
                e.0 += amount;
                e.1 += calls;
            }
            slow.push((spent, step, sections));
        }
    }
    work.sort_by(f64::total_cmp);
    println!("all steps {} Minstr p50 {:.2} p99 {:.2} max {:.2}", work.len(), at(&work, 0.5), at(&work, 0.99), at(&work, 1.0));
    let mut totals: Vec<_> = totals.into_iter().collect();
    totals.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
    for (name, (amount, calls)) in totals.iter().take(80) {
        println!("    {:9.3} {:9.1} {name}", amount / work.len() as f64, *calls as f64 / work.len() as f64);
    }
    slow.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (spent, step, mut s) in slow.into_iter().take(6) {
        s.sort_by(|a, b| b.1.total_cmp(&a.1));
        let parts: Vec<String> = s.iter().take(14).map(|(n, a, c)| format!("{n} {a:.1}/{c}")).collect();
        println!("  slow step {step} {spent:.1}: {}", parts.join(", "));
    }
    game.stop_play_now(&mut ());
}
