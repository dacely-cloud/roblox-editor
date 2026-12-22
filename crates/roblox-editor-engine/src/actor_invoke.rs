//! `BindableFunction:Invoke` from one of a side's VMs of a callback that a
//! script in another has set. The callback runs in its own VM, as Roblox's
//! CoreScripts invoke a place's BindableFunctions (StarterGui:SetCore), and
//! arguments and results cross by copy like a message's. The invoking thread
//! waits as it does for a callback that yields.
use super::*;
use actor_value::Payload;
use actor_vm::{Serial, VmId};

/// The Invokes this VM's threads wait on, by id.
#[derive(Default)]
struct Waiting {
    next: u64,
    threads: rustc_hash::FxHashMap<u64, Thread>,
}

pub(super) struct Call {
    target: Ref,
    from: Option<VmId>,
    id: u64,
    args: Vec<Payload>,
}

pub(super) struct Answer {
    id: u64,
    /// What `pcall` of the callback gives.
    outcome: Vec<Payload>,
}

fn pack(values: &[Value]) -> mlua::Result<Vec<Payload>> {
    values.iter().map(Payload::pack).collect()
}

fn unpack(lua: &Lua, values: &[Payload]) -> mlua::Result<Vec<Value>> {
    values.iter().map(|v| v.unpack(lua)).collect()
}

/// A script here has set (or cleared) `r.OnInvoke`: the last write counts,
/// whichever VM it came from.
pub(super) fn written(lua: &Lua, r: Ref, set: bool) {
    let Some(mut w) = lua.app_data_mut::<World>() else { return };
    if set {
        let vm = w.vm;
        w.invoke_owners.insert(r, vm);
    } else {
        w.invoke_owners.remove(&r);
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // Whether another VM has the callback: nil when none has.
    g.set("__rs_invoke_elsewhere", lua.create_function(|lua, r: LInst| {
        let w = world(lua)?;
        Ok(w.invoke_owners.get(&r.0).map(|vm| *vm != w.vm))
    })?)?;
    g.set("__rs_invoke_send", lua.create_function(|lua, (r, args): (LInst, Variadic<Value>)| {
        let args = pack(&args)?;
        if lua.app_data_ref::<Waiting>().is_none() {
            lua.set_app_data(Waiting::default());
        }
        let id = {
            let mut waiting = lua.app_data_mut::<Waiting>().expect("just set");
            waiting.next += 1;
            let id = waiting.next;
            waiting.threads.insert(id, lua.current_thread());
            id
        };
        let mut w = world(lua)?;
        let Some(&owner) = w.invoke_owners.get(&r.0) else { return Err(rt_err("The callback is gone")) };
        let from = w.vm;
        w.actor_invokes.push((owner, Serial::Invoke(Call { target: r.0, from, id, args })));
        Ok(())
    })?)?;
    g.set("__rs_invoke_answer", lua.create_function(|lua, (from, id, outcome): (Option<VmId>, u64, Variadic<Value>)| {
        let outcome = pack(&outcome)?;
        world(lua)?.actor_invokes.push((from, Serial::Answer(Answer { id, outcome })));
        Ok(())
    })?)
}

/// Resumes `th` at this VM's deferred point: the coordinator may be in the
/// middle of its pump, where no script can run.
fn defer(lua: &Lua, th: Thread, args: Vec<Value>) -> mlua::Result<()> {
    let point = DeferPoint::at(&*world(lua)?);
    sched(lua)?.push_deferred(th, args, point);
    Ok(())
}

/// Runs the callback here for another VM (`__rs_answer_invoke`).
pub(super) fn call(lua: &Lua, call: Call) -> mlua::Result<()> {
    let answer: Function = lua.named_registry_value("rs_answer_invoke")?;
    let mut args = vec![
        inst_value(lua, call.target)?,
        call.from.map_or(Value::Nil, |vm| crate::lua_int(vm as i64)),
        crate::lua_int(call.id as i64),
    ];
    args.extend(unpack(lua, &call.args)?);
    defer(lua, lua.create_thread(answer)?, args)
}

/// Wakes the thread that invoked.
pub(super) fn answered(lua: &Lua, answer: Answer) -> mlua::Result<()> {
    let thread = lua.app_data_mut::<Waiting>().and_then(|mut w| w.threads.remove(&answer.id));
    let Some(thread) = thread else { return Ok(()) };
    defer(lua, thread, unpack(lua, &answer.outcome)?)
}
