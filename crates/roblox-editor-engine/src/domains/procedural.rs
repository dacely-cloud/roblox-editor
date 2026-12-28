//! ProceduralModel: contents that a generator module makes from the model's
//! Size and attributes (create.roblox.com/docs/parts/procedural-models). The
//! work is in procedural.luau; here are the parts it needs from the engine.
//!
//! - The side that owns a model generates it: the server its own, a client only
//!   those it made itself (estimated: Roblox does not say which side generates;
//!   the contents replicate like any others).
//! - A frame gives generation `mech::PROCEDURAL_FRAME_SECONDS`, then goes on in
//!   the next one (`Pause` and the start of the next model).
//! - What a model's contents were made for is kept with them, so a model
//!   that was changed before it came into the DataModel, or a place saved before its
//!   models were ready, generates on arrival, as documented.
//! - An Actor's VM leaves generation to the main one, and models under an Actor
//!   are not generated (documented limit).

use super::super::*;
use super::{assets_cloud, gui_input};
use mlua::{Function, Lua, MultiValue, Table, Thread, Value};
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::log::Level;
use roblox_editor_core::{mech, time::Instant};

pub const LUA_METHODS: &[(&str, &str)] = &[("ForceGeneration", "ProceduralModel"), ("WaitForGenerationAsync", "ProceduralModel")];

/// The property a GeneratedFolder keeps its contents' inputs under.
const MADE_FOR: &str = "RobloxEditorMadeFor";

/// Generation's state in one Luau VM.
#[derive(Default)]
struct Generation {
    /// Models are due or being made (else a step costs one look).
    busy: bool,
    /// Models a client got from the server.
    from_server: rustc_hash::FxHashSet<Ref>,
}

/// Marks what arrived from the server on a client.
pub(crate) fn note_from_server(lua: &Lua, models: impl IntoIterator<Item = Ref>) {
    if let Some(mut g) = lua.app_data_mut::<Generation>() {
        g.from_server.extend(models);
    }
}

fn string_prop(lua: &Lua, r: Ref, name: &str) -> mlua::Result<Option<String>> {
    Ok(match world(lua)?.d().prop(r, name) {
        Some(Variant::String(s)) => Some(s),
        _ => None,
    })
}

pub fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_app_data(Generation { busy: true, ..Generation::default() });
    let rs = lua.create_table()?;
    let zero = Instant::now();
    rs.set("budget", mech::PROCEDURAL_FRAME_SECONDS)?;
    rs.set("clock", lua.create_function(move |_, ()| Ok(zero.elapsed().as_secs_f64()))?)?;
    rs.set("class_signals", lua.create_function(|lua, classes: Vec<String>| class_signals(lua, classes))?)?;
    rs.set("find_classes", lua.create_function(gui_input::find_classes)?)?;
    rs.set("run_chunk", lua.globals().get::<Function>("__rs_run_chunk")?)?;
    rs.set("forget_module", lua.globals().get::<Function>("__rs_forget_module")?)?;
    rs.set(
        "from_server",
        lua.create_function(|lua, m: LInst| Ok(lua.app_data_ref::<Generation>().is_some_and(|g| g.from_server.contains(&m.0))))?,
    )?;
    rs.set(
        "set_busy",
        lua.create_function(|lua, ()| {
            if let Some(mut g) = lua.app_data_mut::<Generation>() {
                g.busy = true;
            }
            Ok(())
        })?,
    )?;
    // A thread of the generator module's own (its identity and sandbox).
    rs.set(
        "thread",
        lua.create_function(|lua, (module, f): (LInst, Function)| -> mlua::Result<Thread> {
            let th = assets_cloud::scene::create_thread(lua, f)?;
            security::set(&th, security::GAME);
            security::set_module_script(lua, &th, module.0);
            Ok(th)
        })?,
    )?;
    rs.set(
        "source_key",
        lua.create_function(|lua, module: Option<LInst>| {
            let source = match module {
                Some(m) => string_prop(lua, m.0, "Source")?.unwrap_or_default(),
                None => String::new(),
            };
            // (FNV-1a: the same text gives the same key in every build)
            let key = source.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            Ok(format!("{key:016x}"))
        })?,
    )?;
    rs.set(
        "validate_default",
        lua.create_function(|_, (name, value): (String, Value)| {
            check_attribute_name(&name)?;
            match attribute_value(&value) {
                Ok(Some(_)) => Ok(()),
                _ => Err(rt_err(format!("ProceduralModel Attributes.{name} does not contain a valid attribute value."))),
            }
        })?,
    )?;
    rs.set("made_for", lua.create_function(|lua, folder: LInst| string_prop(lua, folder.0, MADE_FOR))?)?;
    rs.set(
        "set_made_for",
        lua.create_function(|lua, (folder, v): (LInst, String)| store_prop(lua, folder.0, MADE_FOR, Variant::String(v)))?,
    )?;
    rs.set(
        "set_error",
        lua.create_function(|lua, (model, v): (LInst, String)| {
            if string_prop(lua, model.0, "GenerationError")?.unwrap_or_default() == v {
                return Ok(());
            }
            store_prop(lua, model.0, "GenerationError", Variant::String(v))
        })?,
    )?;
    rs.set(
        "primary_part",
        lua.create_function(|lua, folder: LInst| {
            let part = match world(lua)?.d().prop(folder.0, "PrimaryPart") {
                Some(Variant::Ref(r)) if r.is_some() => Some(r),
                _ => None,
            };
            part.map_or(Ok(Value::Nil), |r| inst_value(lua, r))
        })?,
    )?;
    rs.set(
        "warn",
        lua.create_function(|lua, text: String| {
            world(lua)?.output.push((Level::Warn, text));
            Ok(())
        })?,
    )?;
    let m: Table = lua.load(include_str!("procedural.luau")).set_name("=roblox_editor.procedural").call(rs)?;
    lua.set_named_registry_value("procedural_impl", m)
}

/// Other coroutines in this VM must keep yielding while a forced generator runs.
pub(super) fn waits_for_geometry(lua: &Lua) -> mlua::Result<bool> {
    let module: Table = lua.named_registry_value("procedural_impl")?;
    let generating: Table = module.get("generating")?;
    generating.raw_get(lua.current_thread())
}

/// Generates the models that are due.
pub fn step(lua: &Lua) -> mlua::Result<()> {
    if world(lua)?.vm.is_some() || !lua.app_data_ref::<Generation>().is_some_and(|g| g.busy) {
        return Ok(());
    }
    if let Some(mut g) = lua.app_data_mut::<Generation>() {
        g.busy = false;
    }
    let m: Table = lua.named_registry_value("procedural_impl")?;
    let left = m.get::<Function>("step")?.call::<Option<bool>>(MultiValue::new())?;
    if left == Some(true) {
        if let Some(mut g) = lua.app_data_mut::<Generation>() {
            g.busy = true;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "procedural_tests.rs"]
mod tests;
