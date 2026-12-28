//! A side's Actors: which Luau VM each one's scripts run in, their serial
//! jobs and parallel phases, and the messages and fires that go between VMs.
//!
//! Roblox runs the Actors of a place in a limited number of VMs that depends
//! on the CPU's cores (its engineers on the DevForum, 2746571), with several
//! Actors to a VM, and any number of Actors. So here: one VM per core at
//! most, made as Actors with scripts turn up, each new Actor going to a new
//! VM until then and to the one with the fewest after. Actors of one VM take
//! turns; those of different ones run their parallel phases at once.
use super::*;
use actor_snapshot::Snapshot;
use actor_vm::{Cargo, Resources, Serial, Vm, VmId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::{cell::RefCell, rc::Rc};

pub(super) struct Scheduler {
    /// By VmId; None: out in a parallel phase, or ended by a panic.
    vms: Vec<Option<Box<Vm>>>,
    /// The VM of each Actor that has run a script.
    home: rustc_hash::FxHashMap<Ref, VmId>,
    /// The VM each script started in (whom a stop concerns).
    scripts: rustc_hash::FxHashMap<Ref, VmId>,
    /// VMs with threads waiting for the parallel or the serial phase.
    parallel: BTreeSet<VmId>,
    serial: BTreeSet<VmId>,
    tweens: BTreeSet<VmId>,
    /// The most VMs at once.
    limit: usize,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            vms: Vec::new(),
            home: Default::default(),
            scripts: Default::default(),
            parallel: BTreeSet::new(),
            serial: BTreeSet::new(),
            tweens: BTreeSet::new(),
            limit: actor_crew::width(),
        }
    }
}

pub(super) type Host = Rc<RefCell<Scheduler>>;

fn host(lua: &Lua) -> Option<Host> {
    lua.app_data_ref::<Host>().map(|h| Rc::clone(&h))
}

/// Starts `script` in the VM of `actor`.
pub(super) fn start(rt: &Runtime, actor: Ref, script: Ref, ident: u8) {
    let Some(host) = host(&rt.lua) else { return };
    first_actor(&rt.lua);
    let mut scheduler = host.borrow_mut();
    match scheduler.home_of(&rt.lua, actor) {
        Ok(vm) => {
            scheduler.scripts.insert(script, vm);
            scheduler.run(&rt.lua, vm, vec![Serial::Start(script, ident)]);
        }
        Err(e) => {
            if let Ok(mut w) = world(&rt.lua) {
                let name = w.full_name(actor);
                w.output.push((Level::Error, format!("Actor {name}: its Luau VM failed to start ({e}); its scripts don't run")));
            }
        }
    }
}

/// How many VMs the side's Actors have, and how many Actors live there.
#[cfg(test)]
pub(super) fn census(lua: &Lua) -> (usize, usize) {
    host(lua).map_or((0, 0), |h| {
        let h = h.borrow();
        (h.vms.iter().flatten().count(), h.home.len())
    })
}

/// Sets the most VMs `lua`'s side runs its Actors in.
#[cfg(test)]
pub(super) fn set_limit(lua: &Lua, limit: usize) {
    host(lua).expect("a side's VM").borrow_mut().limit = limit;
}

/// The side's first Actor: from now on every VM records what it listens to
/// (World::note_actor_listener); the side VM's earlier connections and
/// waiters are recorded here.
fn first_actor(lua: &Lua) {
    let Some(mut w) = lua.app_data_mut::<World>() else { return };
    if w.has_actors {
        return;
    }
    w.has_actors = true;
    let Some(s) = lua.app_data_ref::<Signals>() else { return };
    let seq = s.next_id;
    let keys = s.conns.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| *k)
        .chain(s.waiters.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| *k))
        .collect::<Vec<_>>();
    drop(s);
    for (r, name) in keys {
        let name = w.dyn_sigs.text(&name).to_owned();
        listen(&mut w, r, &name, seq);
    }
}

impl Scheduler {
    /// The VM `actor`'s scripts run in, picked (and made) at its first one.
    fn home_of(&mut self, lua: &Lua, actor: Ref) -> Result<VmId, String> {
        if let Some(&vm) = self.home.get(&actor) {
            return Ok(vm);
        }
        let fewest = |s: &Self| {
            s.vms.iter().zip(0..).filter_map(|(v, id)| v.as_ref().map(|v| (v.actors, id))).min()
        };
        let live = self.vms.iter().flatten().count();
        if fewest(self).is_none_or(|(actors, _)| actors > 0) && live < self.limit {
            // One VM for each Actor about to start, all made at once, and
            // the Actors spread over them in the tree's order.
            let coming = self.coming(lua, actor);
            let resources: Resources = (
                lua.app_data_ref::<crate::sharedtable::Realm>().map(|r| r.clone()).unwrap_or_default(),
                lua.app_data_ref::<domains::assets_cloud::scene::Blocked>().map(|b| b.clone()).unwrap_or_default(),
            );
            let first = self.vms.len();
            let orders = (first..first + coming.len().min(self.limit - live)).map(|id| (id as VmId, resources.clone())).collect();
            let mut made = Vec::new();
            let mut failed = None;
            for built in actor_crew::map(orders, actor_vm::build) {
                match built {
                    Ok(Cargo(vm)) => {
                        made.push(self.vms.len() as VmId);
                        self.vms.push(Some(vm));
                    }
                    Err(e) => {
                        self.vms.push(None);
                        failed = Some(e);
                    }
                }
            }
            if first == 0 && !made.is_empty() {
                for (i, a) in coming.iter().enumerate() {
                    self.settle_in(*a, made[i * made.len() / coming.len()]);
                }
                return Ok(self.home[&actor]);
            }
            if let (true, Some(e)) = (self.vms.iter().all(|v| v.is_none()), failed) {
                return Err(e);
            }
        }
        let (_, vm) = fewest(self).ok_or("no VM is left")?;
        self.settle_in(actor, vm);
        Ok(vm)
    }

    fn settle_in(&mut self, actor: Ref, vm: VmId) {
        self.home.insert(actor, vm);
        if let Some(vm) = &mut self.vms[vm as usize] {
            vm.actors += 1;
        }
    }

    /// The Actors with no VM yet and a script that runs here but has not
    /// started, in the tree's order; `actor` is one.
    fn coming(&self, lua: &Lua, actor: Ref) -> Vec<Ref> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(w) = lua.app_data_ref::<World>() {
            let d = w.d();
            for i in d.dom.descendants_of(d.dom.root_ref()) {
                let r = i.referent();
                if !matches!(i.class.as_str(), "Script" | "LocalScript") || w.started.contains(&r) {
                    continue;
                }
                let Some(a) = actor_vm::nearest_actor(d, r) else { continue };
                if !self.home.contains_key(&a) && !seen.contains(&a) && w.runs_here(r) {
                    seen.insert(a);
                    out.push(a);
                }
            }
        }
        if !seen.contains(&actor) {
            out.push(actor);
        }
        out
    }

    /// Serial jobs in VM `id`: the side's DataModel moves there and back.
    fn run(&mut self, lua: &Lua, id: VmId, jobs: Vec<Serial>) {
        let Some(vm) = self.vms[id as usize].as_mut() else { return };
        let w = lua.remove_app_data::<World>().expect("host owns serial DataModel");
        let (s, local) = w.split();
        let (s, pending) = vm.serial(s, jobs);
        lua.set_app_data(World::join(s, local));
        match pending {
            Some(pending) => {
                if pending.parallel {
                    self.parallel.insert(id);
                } else {
                    self.parallel.remove(&id);
                }
                if pending.tweens {
                    self.tweens.insert(id);
                } else {
                    self.tweens.remove(&id);
                }
            }
            None => self.lose(lua, id),
        }
    }

    /// VM `id` ended by an engine panic: its Actors end with it.
    fn lose(&mut self, lua: &Lua, id: VmId) {
        self.vms[id as usize] = None;
        self.tweens.remove(&id);
        self.parallel.remove(&id);
        self.serial.remove(&id);
        self.scripts.retain(|_, vm| *vm != id);
        let lost: Vec<Ref> = self.home.iter().filter(|(_, vm)| **vm == id).map(|(a, _)| *a).collect();
        self.home.retain(|_, vm| *vm != id);
        let Some(mut w) = lua.app_data_mut::<World>() else { return };
        let mut names: Vec<String> = lost.into_iter().map(|actor| w.full_name(actor)).collect();
        names.sort_unstable();
        for name in names {
            w.output.push((Level::Error, format!("Actor {name} stopped after an internal error in its Luau VM; its scripts no longer run")));
        }
        w.invoke_owners.retain(|_, vm| *vm != Some(id));
        w.actor_listeners.retain(|_, events| {
            events.retain(|_, targets| {
                targets.remove(&Some(id));
                !targets.is_empty()
            });
            !events.is_empty()
        });
    }

    /// Serial jobs in order, those in a row for one VM (None: the side's
    /// own) with one move of the DataModel.
    fn run_in_order(&mut self, lua: &Lua, jobs: Vec<(Option<VmId>, Serial)>) {
        let mut jobs = jobs.into_iter().peekable();
        while let Some((target, job)) = jobs.next() {
            let Some(id) = target else {
                if let Err(e) = actor_vm::deliver(lua, job) {
                    report(lua, &e);
                }
                continue;
            };
            let mut row = vec![job];
            while let Some((_, job)) = jobs.next_if(|j| j.0 == target) {
                row.push(job);
            }
            self.run(lua, id, row);
        }
    }

    fn pump(&mut self, lua: &Lua) -> bool {
        let (messages, events, stops, invokes) = {
            let Some(mut w) = lua.app_data_mut::<World>() else { return false };
            (std::mem::take(&mut w.actor_messages), std::mem::take(&mut w.actor_events), std::mem::take(&mut w.actor_stops), std::mem::take(&mut w.actor_invokes))
        };
        let work = !(messages.is_empty()
            && events.is_empty()
            && stops.is_empty()
            && invokes.is_empty()
            && self.parallel.is_empty()
            && self.serial.is_empty());
        if !stops.is_empty() {
            self.stop(lua, stops);
        }
        self.run_in_order(lua, events.into_iter().map(|e| (e.target, Serial::Event(e.r, e.name, e.args, e.seq))).collect());
        // (After the events: one of them may bind a topic.)
        let mut deliveries = Vec::new();
        if let Some(w) = lua.app_data_ref::<World>() {
            for m in messages {
                // The VMs with a callback bound to it (None: a plugin's or
                // CoreScript's, in the side's own).
                if let Some(targets) = w.actor_listeners.get(&m.actor).and_then(|events| events.get(m.event.as_str())) {
                    deliveries.extend(targets.keys().map(|vm| (*vm, Serial::Message(m.clone()))));
                }
            }
        }
        self.run_in_order(lua, deliveries);
        self.run_in_order(lua, invokes);
        for id in std::mem::take(&mut self.serial) {
            self.run(lua, id, vec![Serial::Resume]);
        }
        self.parallel_phase(lua);
        work
    }

    /// Ends stopped scripts' threads and connections in the VMs that may
    /// have some, and lets go of destroyed Actors.
    fn stop(&mut self, lua: &Lua, stops: Vec<(Option<VmId>, Vec<Ref>, bool)>) {
        let mut stops = stops.into_iter().peekable();
        while let Some((source, ids, retired)) = stops.next() {
            let mut all: HashSet<Ref> = ids.iter().copied().collect();
            // (The side's own VM stopped its scripts when it noted them.)
            let mut foreign: HashSet<Ref> = if source.is_some() { all.clone() } else { HashSet::new() };
            while let Some((source, ids, _)) = stops.next_if(|s| s.2 == retired) {
                all.extend(&ids);
                if source.is_some() {
                    foreign.extend(ids);
                }
            }
            // A Script runs in one VM; a module may in any.
            let mut targets = BTreeSet::new();
            let mut anywhere = false;
            if let Some(w) = lua.app_data_ref::<World>() {
                for r in &all {
                    match self.scripts.get(r) {
                        Some(&vm) => {
                            targets.insert(vm);
                        }
                        None => anywhere |= !w.d().class_of(*r).is_some_and(|c| c == "Script" || c == "LocalScript"),
                    }
                    if retired {
                        self.scripts.remove(r);
                    }
                }
            }
            if anywhere {
                targets.extend(0..self.vms.len() as VmId);
            }
            let ids: Vec<Ref> = all.into_iter().collect();
            for id in targets {
                self.run(lua, id, vec![Serial::Stop(ids.clone(), retired)]);
            }
            if !foreign.is_empty() {
                stop_script_callbacks(lua, &foreign, retired, false);
            }
        }
        let gone: Vec<(Ref, VmId)> = {
            let Some(w) = lua.app_data_ref::<World>() else { return };
            self.home.iter().filter(|(a, _)| w.destroyed.contains(a)).map(|(a, vm)| (*a, *vm)).collect()
        };
        for (actor, id) in gone {
            self.home.remove(&actor);
            if let Some(vm) = self.vms[id as usize].as_mut() {
                vm.actors -= 1;
                vm.forget_actor(actor);
            }
        }
    }

    /// Every VM with threads in the parallel phase runs them at once, reading
    /// one lease of the DataModel; what they did for others is taken in the
    /// VMs' order after the last ends.
    fn parallel_phase(&mut self, lua: &Lua) {
        let runnable = std::mem::take(&mut self.parallel);
        if runnable.is_empty() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        actor_crew::request();
        let snapshot = {
            let mut w = lua.app_data_mut::<World>().expect("host world");
            Arc::new(Snapshot::capture(&mut w))
        };
        let flush = crate::float_mode::flushing();
        let jobs: Vec<_> = runnable
            .iter()
            .filter_map(|&id| {
                let vm = self.vms[id as usize].take()?;
                vm.settle();
                Some((Cargo(vm), Arc::clone(&snapshot), flush))
            })
            .collect();
        let ran = actor_crew::map(jobs, actor_vm::run_parallel);
        let doc = Arc::into_inner(snapshot).and_then(|s| Arc::into_inner(s.doc));
        lua.app_data_mut::<World>().expect("host world").doc = Some(doc.expect("all Actor read leases released"));
        for (&id, (Cargo(vm), result)) in runnable.iter().zip(ran) {
            self.vms[id as usize] = Some(vm);
            let Some(result) = result else {
                self.lose(lua, id);
                continue;
            };
            let mut w = lua.app_data_mut::<World>().expect("host world");
            w.output.extend(result.output);
            w.actor_messages.extend(result.messages);
            for (r, class) in result.made {
                let made = InstanceBuilder::new(class).with_name(doc::default_instance_name(&class)).with_referent(r);
                w.dm().dom.insert(Ref::none(), made);
                w.structure_changed = true;
            }
            w.actor_disconnects.extend(result.disconnects);
            for (r, events) in result.listeners {
                w.listening.insert(r);
                for (name, listeners) in events {
                    w.note_touch_interest(r, &name);
                    w.actor_listeners.entry(r).or_default().entry(name).or_default().extend(listeners);
                }
            }
            // (After the phase's own connections.)
            for f in result.fired {
                f.send(&mut w, Some(id));
            }
            if result.serial {
                self.serial.insert(id);
            }
        }
    }

    /// Each VM's due waits and delays.
    fn timers(&mut self, lua: &Lua) {
        let due: Vec<VmId> = {
            let Some(w) = lua.app_data_ref::<World>() else { return };
            let (now, realtime) = (w.time, w.realtime);
            self.vms
                .iter()
                .zip(0..)
                .filter_map(|(vm, id)| {
                    let disconnects = w.actor_disconnects.iter().any(|d| d.0 == Some(id));
                    vm.as_ref()?.frame(now, realtime, disconnects).then_some(id)
                })
                .collect()
        };
        for id in due {
            self.run(lua, id, vec![Serial::Timers]);
        }
    }

}

/// The side VM's scheduler, once the side has Actors.
fn side(lua: &Lua) -> Option<Host> {
    lua.app_data_ref::<World>().is_some_and(|w| w.has_actors && w.vm.is_none()).then(|| host(lua)).flatten()
}

/// Runs the Actors' pending work (the side VM's dispatch); whether any ran.
pub(super) fn pump(lua: &Lua) -> bool {
    side(lua).is_some_and(|s| s.borrow_mut().pump(lua))
}

/// The Actors' due waits and delays (the side VM's frame).
pub(super) fn timers(lua: &Lua) {
    if let Some(s) = side(lua) {
        s.borrow_mut().timers(lua);
    }
}

/// Each VM steps its active tweens once, even when several Actors share it.
pub(super) fn step_tweens(lua: &Lua, dt: f64) {
    let Some(s) = side(lua) else { return };
    let mut s = s.borrow_mut();
    let active: Vec<VmId> = s.tweens.iter().copied().collect();
    for id in active {
        s.run(lua, id, vec![Serial::Tweens(dt)]);
    }
}

/// Newly made instances for the side's orphan queue.
pub(super) fn fresh(lua: &Lua) -> Vec<Ref> {
    let Some(s) = side(lua) else { return Vec::new() };
    let s = s.borrow();
    s.vms.iter().flatten().flat_map(|vm| vm.fresh()).collect()
}

/// Instances held by at least one Actor VM.
pub(super) fn roots(lua: &Lua) -> rustc_hash::FxHashSet<Ref> {
    let mut roots = rustc_hash::FxHashSet::default();
    if let Some(s) = side(lua) {
        for vm in s.borrow().vms.iter().flatten() {
            vm.roots(&mut roots);
        }
    }
    roots
}

/// A fire for another VM: its arguments packed, its target's connection
/// cutoff.
pub(super) struct Event {
    target: Option<VmId>,
    r: Ref,
    name: String,
    args: Vec<actor_value::Payload>,
    seq: u64,
}

/// The VMs listening to each event of each instance (None: the side's own)
/// and the newest connection each had.
pub(super) type Listeners = rustc_hash::FxHashMap<Ref, rustc_hash::FxHashMap<String, BTreeMap<Option<VmId>, u64>>>;

pub(super) fn listen(w: &mut World, r: Ref, name: &str, seq: u64) {
    let vm = w.vm;
    let events = w.actor_listeners.entry(r).or_default();
    if let Some(targets) = events.get_mut(name) {
        targets.insert(vm, seq);
    } else {
        events.insert(name.to_owned(), BTreeMap::from([(vm, seq)]));
    }
}

/// Whether a VM other than this one listens to `(r, event)`.
pub(super) fn heard_elsewhere(w: &World, r: Ref, event: &str) -> bool {
    w.actor_listeners
        .get(&r)
        .and_then(|events| events.get(event))
        .is_some_and(|targets| targets.keys().any(|vm| *vm != w.vm))
}

/// Whether a VM other than this one listens to any event on `r`.
pub(super) fn heard_any_elsewhere(w: &World, r: Ref) -> bool {
    w.actor_listeners
        .get(&r)
        .is_some_and(|events| events.values().any(|vms| vms.keys().any(|vm| *vm != w.vm)))
}

/// This VM stopped listening to `key` (its last connection or waiter there
/// went).
pub(super) fn forget(w: &mut World, signals: &Signals, key: &(Ref, rbx_dom_weak::Ustr)) {
    if signals.conns.get(key).is_some_and(|v| !v.is_empty()) || signals.waiters.get(key).is_some_and(|v| !v.is_empty()) {
        return;
    }
    let World { actor_listeners, dyn_sigs, vm, .. } = w;
    let Some(events) = actor_listeners.get_mut(&key.0) else { return };
    let name = dyn_sigs.text(&key.1);
    if let Some(targets) = events.get_mut(name) {
        targets.remove(vm);
        if targets.is_empty() {
            events.remove(name);
        }
    }
    if events.is_empty() {
        actor_listeners.remove(&key.0);
    }
}

/// A fire in this VM, queued for every other VM listening to it.
pub(super) fn multicast(w: &mut World, r: Ref, name: &str, args: &[Value]) {
    if !w.has_actors {
        return;
    }
    let Some(targets) = w.actor_listeners.get(&r).and_then(|events| events.get(name)) else { return };
    if !targets.keys().any(|vm| *vm != w.vm) {
        return;
    }
    let from = w.vm;
    Fired::pack(r, name, args).send(w, from);
}

/// What an Actor's VM hears its RunService bindings' turn from
/// (services.luau `bind`): (kind, simulation frame), or the step's time
/// alone in a classic place.
pub(super) const BINDS_SIGNAL: &str = "__svc_binds";

/// The Actors' BindToSimulation / BindToAnimation turn, before the frame's
/// PostSimulation if that waits for them already.
pub(super) fn run_binds(w: &mut World, args: &[Value]) {
    if !w.has_actors {
        return;
    }
    let Some(rs) = w.doc.as_ref().and_then(|d| d.find_child(d.dom.root_ref(), "RunService")) else { return };
    let waiting = w.actor_events.len();
    multicast(w, rs, BINDS_SIGNAL, args);
    let at = w.actor_events[..waiting].iter().position(|e| e.r == rs && e.name == "PostSimulation").unwrap_or(waiting);
    w.actor_events[at..].rotate_left(waiting - at);
}

/// A fire and its arguments, packed to cross VMs.
pub(super) struct Fired {
    r: Ref,
    name: String,
    args: Result<Vec<actor_value::Payload>, String>,
}

impl Fired {
    pub fn pack(r: Ref, name: &str, args: &[Value]) -> Self {
        Fired { r, name: name.into(), args: args.iter().map(actor_value::Payload::pack).collect::<mlua::Result<_>>().map_err(|e| describe_error(&e)) }
    }

    /// Queues the fire for every VM listening to it but `from`.
    pub fn send(self, w: &mut World, from: Option<VmId>) {
        let Some(targets) = w.actor_listeners.get(&self.r).and_then(|events| events.get(self.name.as_str())) else { return };
        let targets: Vec<(Option<VmId>, u64)> = targets.iter().filter(|(vm, _)| **vm != from).map(|(&vm, &seq)| (vm, seq)).collect();
        if targets.is_empty() {
            return;
        }
        match self.args {
            Ok(args) => w.actor_events.extend(
                targets.into_iter().map(|(target, seq)| Event { target, r: self.r, name: self.name.clone(), args: args.clone(), seq }),
            ),
            Err(e) => w.output.push((Level::Error, e)),
        }
    }
}
