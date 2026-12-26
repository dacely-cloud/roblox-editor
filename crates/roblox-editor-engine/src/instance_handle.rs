//! Roblox `InstanceHandle` datatype (adapted from roblox-engine-emulator):
//! a weak reference to an Instance (or none) with frozen global
//! `InstanceHandle.new`, methods `:Get()` and `:Wait(timeout?)`, locked
//! metatable, equality by target, and `tostring` showing the instance's
//! current Name (or `"nil"` for none). The target may be on its way to this
//! side, or gone: the handle still names it (`RepMap::client_handle`).

use mlua::{AnyUserData, Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{ustr, WeakDom};
use rustc_hash::FxHashMap;

use crate::cmeta;
use crate::runtime::{inst_value, opt_inst, world};

#[derive(Clone, Copy, Debug)]
pub struct LInstanceHandle(pub Option<Ref>);

/// Clone a subtree, keeping handles to its own descendants local to the copy.
/// WeakDom rewrites ordinary Ref properties, but not refs nested in Attributes.
/// Both Instance:Clone and the clip provider need this before pruning children.
pub(crate) fn clone_with_handles(dom: &mut WeakDom, root: Ref) -> Ref {
    let copy = dom.clone_within(root);
    let key = ustr("Attributes");
    let mut holders = Vec::new();
    for inst in dom.descendants_of(copy) {
        let Some(Variant::Attributes(attrs)) = inst.properties.get(&key) else { continue };
        for (name, value) in attrs.iter() {
            if let Variant::Ref(target) = value {
                holders.push((inst.referent(), name.clone(), *target));
            }
        }
    }
    if holders.is_empty() {
        return copy;
    }
    let targets: FxHashMap<Ref, Ref> = dom
        .descendants_of(root)
        .zip(dom.descendants_of(copy))
        .map(|(old, new)| (old.referent(), new.referent()))
        .collect();
    for (holder, name, target) in holders {
        let Some(&new) = targets.get(&target) else { continue };
        let Some(inst) = dom.get_by_ref_mut(holder) else { continue };
        if let Some(Variant::Attributes(attrs)) = inst.properties.get_mut(&key) {
            attrs.insert(name, Variant::Ref(new));
        }
    }
    copy
}

const HANDLE_NEW_EXPECTS: &str = "InstanceHandle.new expects an Instance argument";

/// Creates a new `InstanceHandle` userdata holding `target` (or none).
pub fn make_handle(lua: &Lua, target: Option<Ref>) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(LInstanceHandle(target))?))
}

/// Copies an existing `InstanceHandle` into a fresh handle userdata (same target).
pub fn copy_handle(lua: &Lua, ud: &AnyUserData) -> mlua::Result<Value> {
    let target = ud.borrow::<LInstanceHandle>()?.0;
    make_handle(lua, target)
}

/// Extracts `Some(Option<Ref>)` if `v` is an `InstanceHandle`, else `None`.
pub fn handle_of(v: &Value) -> Option<Option<Ref>> {
    match v {
        Value::UserData(ud) => ud.borrow::<LInstanceHandle>().ok().map(|h| h.0),
        _ => None,
    }
}

impl UserData for LInstanceHandle {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "InstanceHandle");
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("Get", |lua, args: MultiValue| {
            let Some(first) = args.front() else {
                return Err(cmeta::located("missing argument #1 to 'Get' (InstanceHandle expected)"));
            };
            let Some(target) = handle_of(first) else {
                return Err(cmeta::located(format!(
                    "invalid argument #1 to 'Get' (InstanceHandle expected, got {})",
                    cmeta::type_name(first)
                )));
            };
            match target {
                Some(r) if world(lua).ok().is_some_and(|w| w.d().dom.get_by_ref(r).is_some()) => {
                    inst_value(lua, r)
                }
                _ => Ok(Value::Nil),
            }
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let name = this
                .0
                .and_then(|r| {
                    world(lua)
                        .ok()
                        .and_then(|w| w.d().dom.get_by_ref(r).map(|i| i.name.clone()))
                })
                .unwrap_or_else(|| "nil".into());
            Ok(name)
        });
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            Ok(matches!((handle_of(&a), handle_of(&b)), (Some(x), Some(y)) if x == y))
        });
    }
}

/// `InstanceHandle:Wait(timeout?)`. The error's text is an estimate.
const WAIT: &str = r#"
local empty = InstanceHandle.new()
local wait = task.wait
return function(handle, timeout)
    if timeout ~= nil and not (type(timeout) == "number" and timeout > 0) then
        error("InstanceHandle:Wait expects a timeout greater than zero", 3)
    end
    local found = handle:Get()
    if handle == empty then return nil end
    local waited = 0
    while not found and not (timeout and waited >= timeout) do
        waited += wait()
        found = handle:Get()
    end
    return found
end
"#;

/// Adds the method that yields, once the datatype's metatable is sealed.
pub fn install_wait(lua: &Lua) -> mlua::Result<()> {
    let wait: mlua::Function = lua.load(WAIT).set_name("=InstanceHandle").eval()?;
    crate::dtmeta::add_lua_method(lua, &lua.create_userdata(LInstanceHandle(None))?, "Wait", wait)
}

/// Installs the frozen `InstanceHandle` global table (`InstanceHandle.new`).
pub fn install(lua: &Lua, g: &Table) -> mlua::Result<()> {
    let lib = lua.create_table()?;
    let ctor = lua.create_function(|lua, args: MultiValue| {
        let target = match args.front() {
            None | Some(Value::Nil) => None,
            Some(v) => match opt_inst(v) {
                Some(r) => Some(r),
                None => return Err(mlua::Error::runtime(HANDLE_NEW_EXPECTS)),
            },
        };
        make_handle(lua, target)
    })?;
    lib.set("new", ctor)?;
    g.set("InstanceHandle", lib)?;
    // Touch metatable once so dtmeta::install_all wraps and locks it.
    let _ = lua.create_userdata(LInstanceHandle(None))?;
    Ok(())
}
