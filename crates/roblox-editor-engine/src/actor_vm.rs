//! A Luau VM that runs Actors' scripts. A side has a few of these
//! (actor_scheduler.rs), each running the scripts of several Actors, as in
//! Roblox; each Actor in one keeps its own `_G`, `shared` and module results
//! (globals_parity::actor_vm). Only typed, owned engine data crosses between
//! VMs.
//!
//! Serial jobs run on the side's thread with the side's DataModel moved into
//! the VM. A parallel phase runs on any thread of the crew (actor_crew.rs):
//! the whole VM moves there with a read lease of the DataModel, and back.
//!
//! An engine panic under a script's call ends that script's Actor (`fail`).
//! One anywhere else in a job ends the VM and every Actor in it: the side's
//! DataModel goes back to the coordinator, which reports them.
use super::*;
use actor_snapshot::Snapshot;
use roblox_editor_core::api;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// One of a side's Actors' VMs: its place in actor_scheduler::Scheduler.
pub(crate) type VmId = u32;

pub(super) type Resources = (crate::sharedtable::Realm, domains::assets_cloud::scene::Blocked);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase { Serial, Parallel }

/// What only an Actors' VM has.
pub(super) struct Local {
    pub phase: Phase,
    wanted: Table,
    serial: Vec<(Thread, Vec<Value>)>,
    parallel: Vec<(Thread, Vec<Value>)>,
    /// Actors an engine panic ended (`fail`), whose scripts stop at the next
    /// serial job.
    failed: Vec<Ref>,
}

impl Local {
    pub fn retain(&mut self, mut keep: impl FnMut(&Thread) -> bool) {
        self.serial.retain(|(th, _)| keep(th));
        self.parallel.retain(|(th, _)| keep(th));
    }
}

#[derive(Clone)]
pub(super) struct Message {
    pub actor: Ref,
    /// The signal its topic's callbacks are connected to (library.luau).
    pub event: String,
    pub args: Vec<actor_value::Payload>,
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // Whether the running script is under Actor `r` (REE actor_message_args
    // "bind on a new Actor: false Calling BindToMessage ..."); for nil,
    // whether this VM runs Actors.
    g.set("__rs_actor_owns", lua.create_function(|lua, r: Option<LInst>| {
        Ok(match r {
            None => lua.app_data_ref::<Local>().is_some(),
            Some(r) => security::current_script(lua)
                .is_some_and(|s| world(lua).is_ok_and(|w| w.d().is_ancestor(r.0, s))),
        })
    })?)?;
    // (The side's own VM has no phases.)
    g.set("__rs_actor_phase", lua.create_function(|lua, (th, parallel): (Thread, bool)| {
        let Some(mut a) = lua.app_data_mut::<Local>() else { return Ok(false) };
        let phase = if parallel { Phase::Parallel } else { Phase::Serial };
        if a.phase == phase { return Ok(false); }
        a.wanted.raw_set(th.clone(), parallel)?;
        match phase {
            Phase::Parallel => a.parallel.push((th, Vec::new())),
            Phase::Serial => a.serial.push((th, Vec::new())),
        }
        Ok(true)
    })?)?;
    // (Tests: an engine bug under an Actor's script.)
    #[cfg(test)]
    g.set("__rs_actor_test_panic", lua.create_function(|_, ()| -> mlua::Result<()> { panic!("actor test panic") })?)?;
    // The running Actor VM's phase (nil in the side's own VM).
    g.set("__rs_actor_in_parallel", lua.create_function(|lua, ()| {
        Ok(lua.app_data_ref::<Local>().map(|a| a.phase == Phase::Parallel))
    })?)?;
    g.set("__rs_actor_send", lua.create_function(|lua, (actor, topic, args): (LInst, String, Variadic<Value>)| {
        let msg = Message { actor: actor.0, event: format!("ActorMessage:{topic}"), args: args.iter().map(actor_value::Payload::pack).collect::<mlua::Result<_>>()? };
        world(lua)?.actor_messages.push(msg);
        Ok(())
    })?)
}

pub(super) fn inherit(lua: &Lua, th: &Thread) -> mlua::Result<()> {
    if let Some(a) = lua.app_data_ref::<Local>() {
        a.wanted.raw_set(th, a.phase == Phase::Parallel)?;
    }
    Ok(())
}

pub(super) fn set_parallel(lua: &Lua, th: &Thread, parallel: bool) -> mlua::Result<()> {
    if let Some(a) = lua.app_data_ref::<Local>() {
        a.wanted.raw_set(th, parallel)?;
    }
    Ok(())
}

pub(super) fn signal_thread(lua: &Lua, f: &Function, parallel: bool) -> mlua::Result<Thread> {
    let th = domains::assets_cloud::scene::create_thread(lua, f.clone())?;
    set_parallel(lua, &th, parallel)?;
    Ok(th)
}

/// Whether `th` runs now (its args back) or waits for the phase it wants.
pub(super) fn route(lua: &Lua, th: &Thread, args: Vec<Value>) -> mlua::Result<Option<Vec<Value>>> {
    let Some(mut a) = lua.app_data_mut::<Local>() else { return Ok(Some(args)) };
    let desired: Option<bool> = a.wanted.raw_get(th)?;
    match (a.phase, desired) {
        (Phase::Serial, Some(true)) => a.parallel.push((th.clone(), args)),
        (Phase::Parallel, Some(false)) => a.serial.push((th.clone(), args)),
        (phase, None) => {
            a.wanted.raw_set(th, phase == Phase::Parallel)?;
            return Ok(Some(args));
        }
        _ => return Ok(Some(args)),
    }
    Ok(None)
}

pub(super) fn parallel(lua: &Lua) -> bool {
    in_actor_vm(lua) && lua.app_data_ref::<Local>().is_some_and(|a| a.phase == Phase::Parallel)
}

/// The error of something only a serial phase may do, in Studio's words:
/// `what` is "Function X.Y", "Property X.Y", "Event X.Y".
fn unsafe_here(what: &str, act: &str) -> mlua::Error {
    rt_err(format!("{what} is not safe to {act} in parallel"))
}

/// Refuses a call of `function` in a parallel phase.
pub(crate) fn require_serial(lua: &Lua, function: &str) -> mlua::Result<()> {
    if parallel(lua) { return Err(unsafe_here(&format!("Function {function}"), "call")); }
    Ok(())
}

/// The member `name` of `class` in the API dump, with the class that
/// declares it.
fn member(class: &str, name: &str) -> Option<(&'static str, &'static api::Member)> {
    api::get()?.lookup(class, name)
}

/// `inst:name()` in a parallel phase: only functions the API dump marks
/// thread-safe.
pub(super) fn check_method(lua: &Lua, r: Ref, class: &str, name: &str) -> mlua::Result<()> {
    if !parallel(lua) { return Ok(()); }
    match member(class, name) {
        Some((_, m)) if m.kind != api::Kind::Function || m.thread_safety == api::ThreadSafety::Safe => Ok(()),
        Some((base, _)) => Err(unsafe_here(&format!("Function {base}.{name}"), "call")),
        None => Err(not_member(lua, r, class, name)),
    }
}

/// `inst.name` in a parallel phase: every property but the ones the API
/// dump marks unsafe to read; no event is safe.
pub(super) fn check_read(lua: &Lua, class: &str, name: &str) -> mlua::Result<()> {
    if !parallel(lua) { return Ok(()); }
    match member(class, name) {
        Some((base, m)) if m.kind == api::Kind::Event => Err(unsafe_here(&format!("Event {base}.{name}"), "access")),
        Some((base, m)) if m.kind == api::Kind::Property && m.thread_safety == api::ThreadSafety::Unsafe =>
            Err(unsafe_here(&format!("Property {base}.{name}"), "read")),
        _ => Ok(()),
    }
}

/// `inst.name = value` in a parallel phase: no property can be written (the
/// three the API dump marks safe to write are read-only).
pub(super) fn check_write(lua: &Lua, r: Ref, name: &str) -> mlua::Result<()> {
    if !parallel(lua) { return Ok(()); }
    let class = inst_class(lua, r)?.0;
    Err(match member(&class, name) {
        Some((base, m)) if matches!(m.kind, api::Kind::Property | api::Kind::Callback) =>
            unsafe_here(&format!("{:?} {base}.{name}", m.kind), "write"),
        _ => not_member(lua, r, &class, name),
    })
}

/// RBXScriptConnections handed to another VM (actor_datatype.rs), by
/// (signal, id): their shared Connected flag, cleared once the connection
/// is gone here.
#[derive(Default)]
pub(super) struct Exported(HashMap<((Ref, rbx_dom_weak::Ustr), u64), Arc<AtomicBool>>);

/// The flag another VM's copy of connection `(key, id)` reads.
pub(super) fn export_connection(lua: &Lua, key: (Ref, rbx_dom_weak::Ustr), id: u64) -> Arc<AtomicBool> {
    if lua.app_data_ref::<Exported>().is_none() {
        lua.set_app_data(Exported::default());
    }
    let live = lua.app_data_ref::<Signals>().is_some_and(|s| s.conns.get(&key).is_some_and(|v| v.iter().any(|c| c.id == id)));
    let mut e = lua.app_data_mut::<Exported>().expect("export table installed");
    e.0.entry((key, id)).or_insert_with(|| Arc::new(AtomicBool::new(live))).clone()
}

/// Drops this VM's connections another VM disconnected, and clears the
/// Connected flag other VMs read for connections gone here.
pub(super) fn drain_foreign_disconnects(lua: &Lua) {
    let mine: Vec<((Ref, rbx_dom_weak::Ustr), u64)> = {
        let Some(mut w) = lua.app_data_mut::<World>() else { return };
        if w.actor_disconnects.is_empty() {
            Vec::new()
        } else {
            let owner = w.vm;
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut w.actor_disconnects).into_iter().partition(|(o, _, _)| *o == owner);
            w.actor_disconnects = rest;
            mine.into_iter().map(|(_, key, id)| (key, id)).collect()
        }
    };
    for (key, id) in mine {
        let empty = signals(lua).is_ok_and(|mut s| {
            let mut e = s.remove_conn_by_id(&key, id);
            if key.1 == roblox_editor_core::ukey!("AncestryChanged") {
                e |= s.remove_connections(&key, true, |c| c.id == id);
            }
            e
        });
        if empty {
            prune_listener(lua, &key);
        }
    }
    let Some(mut e) = lua.app_data_mut::<Exported>() else { return };
    let Some(s) = lua.app_data_ref::<Signals>() else { return };
    e.0.retain(|(key, id), live| {
        let alive = Arc::strong_count(live) > 1 && s.conns.get(key).is_some_and(|v| v.iter().any(|c| c.id == *id));
        if !alive {
            live.store(false, Ordering::Release);
        }
        alive
    });
}

pub(super) enum Serial {
    Start(Ref, u8),
    Message(Message),
    Event(Ref, String, Vec<actor_value::Payload>, u64),
    /// Another VM's Invoke of a callback set here, and an answer to one of ours.
    Invoke(actor_invoke::Call),
    Answer(actor_invoke::Answer),
    Resume,
    Timers,
    Tweens(f64),
    Stop(Vec<Ref>, bool),
}

pub(super) struct Pending {
    pub parallel: bool,
    pub tweens: bool,
}

pub(super) struct ParallelResult {
    pub output: Vec<(Level, String)>,
    pub messages: Vec<Message>,
    pub made: Vec<(Ref, rbx_dom_weak::Ustr)>,
    pub fired: Vec<actor_scheduler::Fired>,
    pub disconnects: Vec<(Option<VmId>, (Ref, rbx_dom_weak::Ustr), u64)>,
    pub serial: bool,
    pub listeners: actor_scheduler::Listeners,
}

/// One Actors' VM: the engine installed in its own Lua state, with the
/// queues that stay with it between jobs.
pub(super) struct Vm {
    rt: std::mem::ManuallyDrop<Runtime>,
    queues: LocalQueues,
    /// Its globals name the side's DataModel (its first job binds them).
    bound: bool,
    /// A job panicked in the engine: it takes no more.
    dead: bool,
    /// Debris schedules a Lua step only while this VM has items to retire.
    debris: bool,
    /// How many Actors live here (actor_scheduler::Scheduler::home).
    pub actors: usize,
}

impl Drop for Vm {
    fn drop(&mut self) {
        // (Dropping a VM a panic left broken could panic again: it leaks.)
        if !self.dead {
            // SAFETY: dropped once, here, and not used after.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.rt) }
        }
    }
}

/// A whole VM on its way to another thread.
pub(super) struct Cargo(pub Box<Vm>);

// SAFETY: a VM is a closed world: its Lua state, the Rust values in its app
// data and userdata, and the queues holding its Lua values move together,
// and one thread at a time owns the box (handed over through a mutex or a
// channel, which order its memory). Nothing of it stays behind: engine
// caches in thread-locals hold no Lua value or `Rc` of a VM past a call,
// and the notes the collector leaves there about a VM's dead threads are
// taken before it leaves (`settle`).
unsafe impl Send for Cargo {}

/// Whether `f` ran to its end (a panic in it is caught: an engine bug).
fn guarded<R>(f: impl FnOnce() -> R) -> Option<R> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
    }
    // (wasm32 builds abort on a panic.)
    #[cfg(target_arch = "wasm32")]
    {
        Some(f())
    }
}

/// Takes what this thread's caches noted about `lua`'s dead threads, before
/// the VM moves to another one.
fn settle(lua: &Lua) {
    settle_awaited(lua);
    domains::assets_cloud::scene::drain_dead(lua);
}

/// A new VM, on any thread.
pub(super) fn build((id, resources): (VmId, Resources)) -> Result<Cargo, String> {
    guarded(|| {
        let rt = Runtime::new_vm(Some(resources))?;
        let wanted = rt.lua.create_table().and_then(|t| {
            let mt = rt.lua.create_table()?;
            mt.raw_set("__mode", "k")?;
            t.set_metatable(Some(mt))?;
            Ok(t)
        }).map_err(|e| e.to_string())?;
        rt.lua.set_app_data(Local { phase: Phase::Serial, wanted, serial: vec![], parallel: vec![], failed: vec![] });
        settle(&rt.lua);
        let queues = LocalQueues { vm: Some(id), ..Default::default() };
        Ok(Cargo(Box::new(Vm { rt: std::mem::ManuallyDrop::new(rt), queues, bound: false, dead: false, debris: false, actors: 0 })))
    })
    .unwrap_or_else(|| Err("an internal error".to_string()))
}

/// One VM's parallel phase, on any thread. None: it panicked (and is dead).
pub(super) fn run_parallel((mut vm, snapshot, flush): (Cargo, Arc<Snapshot>, bool)) -> (Cargo, Option<ParallelResult>) {
    let _flush = flush.then(crate::float_mode::FloatFlushGuard::enter);
    let result = vm.0.parallel(snapshot);
    (vm, result)
}

impl Vm {
    /// Readies the VM to move to another thread.
    pub fn settle(&self) {
        settle(&self.rt.lua);
    }

    /// Runs serial jobs with the side's DataModel; it always comes back.
    /// None for the pending phase: a job panicked, the VM is dead.
    pub fn serial(&mut self, s: Box<SideState>, jobs: Vec<Serial>) -> (Box<SideState>, Option<Pending>) {
        let q = std::mem::take(&mut self.queues);
        self.rt.lua.set_app_data(World::join(s, q));
        let (rt, bound) = (&*self.rt, &mut self.bound);
        let ran = guarded(|| {
            if !*bound {
                // (What Runtime::enter does for the side's VM.)
                domains::services::on_enter(&rt.lua);
                match rt.bind_globals() {
                    Ok(()) => *bound = true,
                    Err(e) => report(&rt.lua, &e),
                }
            }
            if *bound {
                for job in jobs {
                    if let Err(e) = serial(rt, job) { report(&rt.lua, &e); }
                }
            }
        });
        if ran.is_none() {
            self.dead = true;
            if let Ok(Some(mut a)) = self.rt.lua.try_app_data_mut::<Local>() {
                a.phase = Phase::Serial;
            }
        }
        // (World is set first and taken out last, and a panic's unwinding
        // ends every borrow of it.)
        let w = self.rt.lua.remove_app_data::<World>().expect("the VM holds the side's DataModel");
        let (s, q) = w.split();
        self.queues = q;
        if ran.is_some() {
            self.debris = self.rt.lua.globals().raw_get::<bool>("__rs_debris_step").unwrap_or(false);
        }
        let pending = ran.map(|()| Pending {
            tweens: domains::anim::anim_tween::has_pending(&self.rt.lua),
            parallel: self.rt.lua.app_data_ref::<Local>().is_some_and(|a| !a.parallel.is_empty()),
        });
        (s, pending)
    }

    fn parallel(&mut self, snapshot: Arc<Snapshot>) -> Option<ParallelResult> {
        let view = snapshot.view(self.queues.vm, self.queues.conn_seq);
        drop(snapshot);
        let lua = &self.rt.lua;
        lua.set_app_data(view);
        let ran = guarded(|| {
            let waiting = {
                let mut a = lua.app_data_mut::<Local>().expect("Actor Local");
                a.phase = Phase::Parallel;
                std::mem::take(&mut a.parallel)
            };
            for (th, args) in waiting { resume(lua, &th, args); }
            let mut a = lua.app_data_mut::<Local>().expect("Actor Local");
            a.phase = Phase::Serial;
            let serial = !a.serial.is_empty() || !a.failed.is_empty();
            drop(a);
            settle(lua);
            serial
        });
        let mut w = lua.remove_app_data::<World>().expect("the VM holds its view");
        self.queues.conn_seq = w.conn_seq;
        self.queues.events.append(&mut w.events);
        self.dead |= ran.is_none();
        // (`w`, and with it the read lease, goes before the phase ends.)
        let fired = !self.queues.events.is_empty();
        ran.map(|serial| ParallelResult {
            output: std::mem::take(&mut w.output),
            messages: std::mem::take(&mut w.actor_messages),
            made: std::mem::take(&mut w.made),
            fired: std::mem::take(&mut w.fired),
            disconnects: std::mem::take(&mut w.actor_disconnects),
            serial: serial || fired,
            listeners: std::mem::take(&mut w.actor_listeners),
        })
    }

    /// Collect new references separately so a frame with no orphan candidates
    /// does not walk every VM's weak table.
    pub fn fresh(&self) -> Vec<Ref> {
        crate::sharedtable::prune_originals(&self.rt.lua);
        self.rt.lua.app_data_mut::<Cache>().map(|mut c| std::mem::take(&mut c.fresh)).unwrap_or_default()
    }

    pub fn roots(&self, roots: &mut rustc_hash::FxHashSet<Ref>) {
        let Some(mut c) = self.rt.lua.app_data_mut::<Cache>() else { return };
        let Cache { weak, slots, .. } = &mut *c;
        slots.retain(|_, slot| weak.as_ref().is_some_and(|t| t.raw_get::<bool>(*slot).unwrap_or(true)));
        roots.extend(slots.keys().copied());
    }

    /// Begins a frame here: whether any wait, delay or leftover needs a job.
    pub fn frame(&self, now: f64, realtime: bool, disconnects: bool) -> bool {
        let lua = &self.rt.lua;
        let q = &self.queues;
        let timers = lua.app_data_mut::<Sched>().is_some_and(|mut s| {
            s.step += 1;
            // (A wait on the wall clock can be due with its game time still
            // ahead: extract_due looks at each.)
            (realtime && !s.timer_map.is_empty())
                || s.timer_heap.peek().is_some_and(|t| t.at <= now + 1e-9)
                || !(s.wfc_ended.is_empty() && s.ready.is_empty() && s.deferred.is_empty())
        });
        timers
            || self.debris
            || disconnects
            || !(q.events.is_empty() && q.held_events.is_empty() && q.now.is_empty())
            || lua.app_data_ref::<NativeQueue>().is_some_and(|n| !n.items.is_empty())
            || lua.app_data_ref::<Exported>().is_some_and(|e| !e.0.is_empty())
    }

    /// Drops a destroyed Actor's `_G`, `shared` and module results.
    pub fn forget_actor(&self, actor: Ref) {
        crate::globals_parity::forget_actor_vm(&self.rt.lua, actor);
    }
}

/// The simulation chooses its memory before running any Luau. The scheduler
/// reports work from Actors created or populated later, during Play.
pub fn may_run_actors(dom: &rbx_dom_weak::WeakDom) -> bool {
    dom.descendants().any(|i| doc::is_a(&i.class, "BaseScript") && actor_above(dom, i.referent()).is_some())
}

/// The Actor whose scripts `script` runs with: its nearest one above.
pub(super) fn nearest_actor(d: &Document, script: Ref) -> Option<Ref> {
    actor_above(&d.dom, script)
}

fn actor_above(dom: &rbx_dom_weak::WeakDom, script: Ref) -> Option<Ref> {
    let mut cur = dom.get_by_ref(script)?.parent();
    while let Some(i) = dom.get_by_ref(cur) {
        if i.class == "Actor" {
            return Some(cur);
        }
        cur = i.parent();
    }
    None
}

/// An engine panic came out of thread `co`'s resumption: its Actor ends (its
/// scripts stop at the next serial job), the VM's others go on.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn fail(lua: &Lua, co: *mut mlua::ffi::lua_State) {
    // SAFETY: a thread of this VM, just resumed.
    let script = unsafe { security::script_of_state(lua, co) };
    let Ok(mut w) = world(lua) else { return };
    let Some(actor) = script.and_then(|s| nearest_actor(w.d(), s)) else {
        w.output.push((Level::Error, "A script under an Actor stopped after an internal error".into()));
        return;
    };
    let mut a = lua.app_data_mut::<Local>().expect("Actor Local");
    if !a.failed.contains(&actor) {
        a.failed.push(actor);
        let name = w.full_name(actor);
        w.output.push((Level::Error, format!("Actor {name} stopped after an internal error; its scripts no longer run")));
    }
}

/// Stops the scripts of the Actors `fail` ended.
fn stop_failed(lua: &Lua) {
    let failed = lua.app_data_mut::<Local>().map(|mut a| std::mem::take(&mut a.failed)).unwrap_or_default();
    if failed.is_empty() {
        return;
    }
    let scripts: HashSet<Ref> = {
        let Ok(w) = world(lua) else { return };
        let d = w.d();
        failed
            .iter()
            .flat_map(|&a| d.dom.descendants_of(a).map(move |i| (a, i)))
            .filter(|(a, i)| i.class.ends_with("Script") && nearest_actor(d, i.referent()) == Some(*a))
            .map(|(_, i)| i.referent())
            .collect()
    };
    stop_script_callbacks(lua, &scripts, true, false);
}

/// Hands another VM's message, fire, Invoke or answer to this VM.
pub(super) fn deliver(lua: &Lua, job: Serial) -> mlua::Result<()> {
    let (r, name, args, seq) = match job {
        Serial::Message(m) => {
            let args = m.args.iter().map(|x| super::table_copy::message_arg(lua, x)).collect::<mlua::Result<Vec<_>>>()?;
            (m.actor, m.event, args, world(lua)?.conn_seq)
        }
        Serial::Event(r, name, args, seq) => {
            (r, name, args.iter().map(|x| x.unpack(lua)).collect::<mlua::Result<Vec<_>>>()?, seq)
        }
        Serial::Invoke(call) => return actor_invoke::call(lua, call),
        Serial::Answer(answer) => return actor_invoke::answered(lua, answer),
        _ => return Ok(()),
    };
    signal_timing::deliver_deferred(lua, r, sig_key_name(lua, &name), args, seq, 0);
    Ok(())
}

fn serial(rt: &Runtime, action: Serial) -> mlua::Result<()> {
    let lua = &rt.lua;
    drain_foreign_disconnects(lua);
    stop_failed(lua);
    match action {
        Serial::Start(r, ident) => rt.run_script_as(r, ident),
        Serial::Resume => {
            let threads = std::mem::take(&mut lua.app_data_mut::<Local>().expect("Actor Local").serial);
            for (th, args) in threads { resume(lua, &th, args); }
        }
        Serial::Timers => rt.step_actor_timers(),
        Serial::Tweens(dt) => domains::anim::anim_tween::step(lua, dt)?,
        Serial::Stop(ids, retired) => {
            stop_script_callbacks(lua, &ids.into_iter().collect(), retired, false);
        }
        delivery => deliver(lua, delivery)?,
    }
    native_drain(lua);
    rt.dispatch();
    stop_failed(lua);
    Ok(())
}
