//! Data options. Backend parity remains incomplete: see checks/parity/data.md.
//! Pages (DataStore*Pages, MemoryStoreHashMapPages) go through the shared
//! Pages implementation (crates/roblox-editor-engine/src/domains/pages.rs).
use crate::runtime::World;
use mlua::{Lua, MultiValue, Table, Value};
use rbx_dom_weak::types::Ref;
use std::collections::HashMap;

#[path = "data_budget.rs"]
mod budget;
#[path = "data_config.rs"]
mod config;
#[path = "data_journal.rs"]
pub mod journal;
#[path = "data_local.rs"]
mod local;
#[path = "data_memory.rs"]
mod memory;
#[path = "data_memory_backend.rs"]
mod memory_backend;
#[path = "data_messaging.rs"]
mod messaging;
#[path = "data_store.rs"]
mod store;
pub use store::bind_context;
pub static LUA_METHODS: std::sync::LazyLock<Vec<(&'static str, &'static str)>> =
    std::sync::LazyLock::new(|| {
        let mut methods = memory::LUA_METHODS.to_vec();
        methods.extend_from_slice(messaging::LUA_METHODS);
        methods.extend_from_slice(config::LUA_METHODS);
        methods.extend_from_slice(store::LUA_METHODS);
        methods
    });

pub const METHODS: &[(&str, &str)] = &[
    ("GetRequestBudgetForRequestType", "DataStoreService"),
    ("SetRateLimitForRequestType", "DataStoreService"),
    ("GetMetadata", "DataStoreSetOptions"),
    ("SetMetadata", "DataStoreSetOptions"),
    ("GetMetadata", "DataStoreIncrementOptions"),
    ("SetMetadata", "DataStoreIncrementOptions"),
    ("SetExperimentalFeatures", "DataStoreOptions"),
];
pub const EVENTS: &[(&str, &str)] = &[("UpdateAvailable", "ConfigSnapshot")];
#[derive(Default)]
struct State {
    metadata: HashMap<Ref, Table>,
    properties: HashMap<Ref, Table>,
}
fn err(s: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(s.into())
}
fn class(lua: &Lua, r: Ref) -> Option<String> {
    lua.app_data_ref::<World>()?
        .d()
        .class_of(r)
        .map(|s| s.to_string())
}
fn copy_table(lua: &Lua, input: Table, depth: usize) -> mlua::Result<Table> {
    if depth > 64 {
        return Err(err("Tables cannot be cyclic"));
    }
    let out = lua.create_table()?;
    for pair in input.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let v = match v {
            Value::Table(t) => Value::Table(copy_table(lua, t, depth + 1)?),
            v => v,
        };
        out.raw_set(k, v)?;
    }
    Ok(out)
}
fn dictionary(v: Option<&Value>) -> mlua::Result<Table> {
    match v {
        Some(Value::Table(t)) => {
            for pair in t.clone().pairs::<Value, Value>() {
                if !matches!(pair?.0, Value::String(_)) {
                    return Err(err("Unable to cast Array to Dictionary"));
                }
            }
            Ok(t.clone())
        }
        v => Err(err(format!(
            "Unable to cast {} to Dictionary",
            match v {
                Some(Value::Integer(_) | Value::Number(_)) => "double",
                Some(Value::Boolean(_)) => "bool",
                Some(Value::String(_)) => "string",
                _ => "nil",
            }
        ))),
    }
}
pub fn call(
    lua: &Lua,
    name: &str,
    this: Ref,
    args: &MultiValue,
) -> Option<mlua::Result<MultiValue>> {
    let c = class(lua, this)?;
    if c == "DataStoreService" {
        if let Some(r) = budget::call(lua, name, args) {
            return Some(r);
        }
    }
    let options = matches!(
        c.as_str(),
        "DataStoreSetOptions" | "DataStoreIncrementOptions"
    );
    if options && matches!(name, "GetMetadata" | "SetMetadata") {
        return Some((|| {
            if name == "SetMetadata" {
                let t = copy_table(lua, dictionary(args.get(1))?, 0)?;
                lua.app_data_mut::<State>()
                    .unwrap()
                    .metadata
                    .insert(this, t);
                Ok(MultiValue::new())
            } else {
                let t = lua
                    .app_data_ref::<State>()
                    .unwrap()
                    .metadata
                    .get(&this)
                    .cloned();
                Ok(MultiValue::from_vec(vec![Value::Table(match t {
                    Some(t) => copy_table(lua, t, 0)?,
                    None => lua.create_table()?,
                })]))
            }
        })());
    }
    if c == "DataStoreOptions" && name == "SetExperimentalFeatures" {
        return Some(dictionary(args.get(1)).map(|_| MultiValue::new()));
    }
    None
}

pub fn prop_get(lua: &Lua, r: Ref, _class: &str, key: &str) -> mlua::Result<Option<Value>> {
    let props = lua
        .app_data_ref::<State>()
        .and_then(|s| s.properties.get(&r).cloned());
    if let Some(props) = props {
        let value: Value = props.raw_get(key)?;
        if !matches!(value, Value::Nil) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
pub fn newindex(_: &Lua, _: Ref, _: &str, _: &str, _: &Value) -> mlua::Result<bool> {
    Ok(false)
}
pub fn write_acts(_: &str, _: &str) -> bool {
    false
}
/// Universe of the place being played (0 for a local file), set by Play
/// before its runtimes install this domain.
pub static PLAY_UNIVERSE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A scratch experience of your own where Play may write cloud data:
/// `ROBLOX_EDITOR_SCRATCH_UNIVERSE=<universe id>` (unset or 0: none).
pub fn scratch_universe() -> u64 {
    std::env::var("ROBLOX_EDITOR_SCRATCH_UNIVERSE")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}


/// Whether this Play keeps DataStores, MemoryStores and Messaging in memory.
/// A published place other than the scratch experience does, unless either:
/// - Studio Settings > Roblox editor > Use live DataStores (`ROBLOX_EDITOR_LIVE_DATA=1`), OR
/// - Experience Settings > Security > Enable Studio Access to API Services is on.
/// If Experience Settings explicitly disabled `studio_access_to_apis_allowed`
/// for this universe, live cloud calls stay disabled even if `live_data()` is on.
/// `ROBLOX_EDITOR_LOCAL_DATASTORE=1` (a test aid) always keeps everything in memory.
///
/// An offline test copy (the website's preview, the Nexa player) has no Roblox
/// account to ask, published or not: its data is its own (data_journal.rs).
pub fn local_mode_for(universe: u64) -> bool {
    if roblox_editor_core::offline::enabled() {
        return true;
    }
    if std::env::var("ROBLOX_EDITOR_LOCAL_DATASTORE").as_deref() == Ok("1") {
        return true;
    }
    let api_allowed = roblox_editor_core::experience_security::studio_access_to_apis_allowed_for(universe);
    if api_allowed == Some(false) {
        return true;
    }
    universe != 0
        && universe != scratch_universe()
        && !roblox_editor_core::roblox_editor_settings::live_data()
        && api_allowed != Some(true)
}

#[cfg(test)]
thread_local! {
    static TEST_DATASTORE_DIR: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_JOURNAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(target_arch = "wasm32"))]
fn local_datastore_file(lua: &Lua) -> Option<std::path::PathBuf> {
    if std::env::var("ROBLOX_EDITOR_DATASTORE_MEMORY_ONLY").as_deref() == Ok("1") {
        return None;
    }
    #[cfg(test)]
    let base_dir = TEST_DATASTORE_DIR.with(|c| c.borrow().clone())?;
    #[cfg(not(test))]
    let base_dir = std::env::var_os("ROBLOX_EDITOR_LOCAL_DATASTORE_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| roblox_editor_core::paths::state().join("roblox-editor").join("datastores"));

    let universe = PLAY_UNIVERSE.load(std::sync::atomic::Ordering::Relaxed);
    let (place_id, doc_path) = lua
        .app_data_ref::<World>()
        .and_then(|w| {
            let d = w.doc.as_ref()?;
            let pid = match d.prop(d.dom.root_ref(), "PlaceId") {
                Some(rbx_dom_weak::types::Variant::Int64(n)) if n > 0 => n as u64,
                Some(rbx_dom_weak::types::Variant::Int32(n)) if n > 0 => n as u64,
                _ => 0,
            };
            Some((pid, d.path.clone()))
        })
        .unwrap_or((0, None));

    let filename = if universe != 0 {
        format!("universe-{universe}.json")
    } else if place_id != 0 {
        format!("place-{place_id}.json")
    } else if let Some(path) = doc_path {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in path.to_string_lossy().as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("local-{h:016x}.json")
    } else {
        "scratch.json".to_string()
    };
    Some(base_dir.join(filename))
}

#[cfg(target_arch = "wasm32")]
fn local_datastore_file(_lua: &Lua) -> Option<std::path::PathBuf> {
    None
}

pub fn install(lua: &Lua) -> mlua::Result<()> {
    let universe = PLAY_UNIVERSE.load(std::sync::atomic::Ordering::Relaxed);
    install_mode(lua, local_mode_for(universe))
}

/// UpdateAsync's callback must not yield (creator docs, "Update data"). The
/// words are Roblox's: devforum.roblox.com/t/1832335.
const TRANSFORM: &str = r#"
function __rs_transform(fn, ...)
    local thread = coroutine.create(fn)
    local result = table.pack(coroutine.resume(thread, ...))
    if coroutine.status(thread) ~= 'dead' then
        task.cancel(thread)
        error('Transform function error Callbacks cannot yield', 0)
    end
    if not result[1] then error('Transform function error ' .. tostring(result[2]), 0) end
    return table.unpack(result, 2, result.n)
end
"#;

/// The local stores' file on disk. `generation` counts this process's writes:
/// a VM whose count is behind reads the file again.
#[cfg(not(target_arch = "wasm32"))]
fn install_file(lua: &Lua, io: &Table, path: std::path::PathBuf) -> mlua::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    let load_path = path.clone();
    io.set("load", lua.create_function(move |_, ()| Ok(std::fs::read_to_string(&load_path).ok()))?)?;
    io.set("save", lua.create_function(move |_, text: String| {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        if std::fs::write(&tmp, text.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
        GENERATION.fetch_add(1, Ordering::Relaxed);
        Ok(())
    })?)?;
    io.set("generation", lua.create_function(|_, ()| Ok(GENERATION.load(Ordering::Relaxed)))?)
}
#[cfg(target_arch = "wasm32")]
fn install_file(_: &Lua, _: &Table, _: std::path::PathBuf) -> mlua::Result<()> {
    Ok(())
}
fn install_mode(lua: &Lua, local_mode: bool) -> mlua::Result<()> {
    lua.set_app_data(State::default());
    lua.set_app_data(budget::Budget::default());
    let create = lua.create_function(|lua, class: String| {
        let r = crate::runtime::ext::create_any(lua, &class)?;
        crate::runtime::inst_value(lua, r)
    })?;
    let key_props = lua.create_function(|lua, (obj, props): (crate::runtime::LInst, Table)| {
        lua.app_data_mut::<State>().unwrap().properties.insert(obj.0, props);
        Ok(())
    })?;
    let encode = lua
        .load("return function(v) return game:GetService('HttpService'):JSONEncode(v) end")
        .eval::<mlua::Function>()?;
    let decode = lua
        .load("return function(s) return game:GetService('HttpService'):JSONDecode(s) end")
        .eval::<mlua::Function>()?;
    let io = lua.create_table()?;
    let play_time = |lua: &Lua| lua.app_data_ref::<World>().map_or(0.0, |w| w.time);
    let mut memory_io = None;
    #[cfg(test)]
    let journal_wanted = TEST_JOURNAL.with(|c| c.get());
    #[cfg(not(test))]
    let journal_wanted = roblox_editor_core::offline::enabled();
    if local_mode && journal_wanted {
        journal::install(lua, &io)?;
        memory_io = Some(journal::memory(lua, play_time)?);
    } else if let Some(path) = local_mode.then(|| local_datastore_file(lua)).flatten() {
        install_file(lua, &io, path)?;
    }
    // The stores' and MessagingService's nesting check (remote_xfer::check_nesting).
    lua.globals().set(
        "__rs_nesting",
        lua.create_function(|_, (v, height): (Value, usize)| crate::runtime::remote_xfer::check_nesting(&v, height))?,
    )?;
    lua.load(TRANSFORM).exec()?;
    lua.load(local::SOURCE)
        .set_name("=roblox_editor.data.local")
        .call::<()>((local_mode, create.clone(), key_props, io, encode.clone(), decode.clone(), budget::wire(lua)?))?;
    let register =
        lua.create_function(
            |lua,
             (obj, pages, on_advance): (
                crate::runtime::LInst,
                Vec<Table>,
                Option<mlua::Function>,
            )| {
                super::pages::register_list(lua, obj.0, pages, on_advance)
            },
        )?;
    let now = lua.create_function(move |lua, ()| Ok(play_time(lua)))?;
    lua.load(memory::SOURCE)
        .set_name("=roblox_editor.data.memory")
        .call::<()>((local_mode, create.clone(), register, now, encode.clone(), decode, memory_io))?;
    let server = lua.load("return function() local r=game:GetService('RunService'); return r:IsServer() and r:IsRunning() end").eval::<mlua::Function>()?;
    let remote = lua.create_table()?;
    lua.set_named_registry_value("roblox_editor_messaging_remote", remote.clone())?;
    let messaging_local = local_mode || PLAY_UNIVERSE.load(std::sync::atomic::Ordering::Relaxed) == 0;
    lua.load(messaging::SOURCE)
        .set_name("=roblox_editor.data.messaging")
        .call::<()>((messaging_local, create.clone(), encode, server.clone(), remote))?;
    // ConfigSnapshot.Error / Outdated go onto the instance as typed
    // properties (store::store_metadata); anything else stays in the table.
    let properties = lua.create_function(|lua, (obj, props): (crate::runtime::LInst, Table)| {
        let rest = store::store_metadata(lua, obj.0, &props)?;
        if !rest.is_empty() {
            lua.app_data_mut::<State>().unwrap().properties.insert(obj.0, rest);
        }
        Ok(())
    })?;
    let fire = lua.create_function(
        |lua, (obj, event, args): (crate::runtime::LInst, String, Table)| {
            let args = args
                .sequence_values::<Value>()
                .collect::<mlua::Result<Vec<_>>>()?;
            lua.app_data_mut::<World>()
                .ok_or_else(|| err("the play session has ended"))?
                .fire(obj.0, &event, args);
            Ok(())
        },
    )?;
    let report = lua.create_function(|lua, error: String| {
        if let Some(mut world) = lua.app_data_mut::<World>() {
            world.output.push((roblox_editor_core::log::Level::Error, error));
        }
        Ok(())
    })?;
    let none = lua
        .load(
            "return Enum and Enum.ConfigSnapshotErrorState and Enum.ConfigSnapshotErrorState.None",
        )
        .eval::<Value>()?;
    lua.load(config::SOURCE)
        .set_name("=roblox_editor.data.config")
        .call::<()>((local_mode, create, properties, fire, report, server, none))?;
    store::install(lua, local_mode)?;
    memory_backend::install(lua, local_mode)?;
    messaging::install_backend(lua, messaging_local)?;
    Ok(())
}
pub fn step(_: &Lua, _: f64) -> mlua::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn data_runtime_integration() {
        use roblox_editor_core::doc::Document;
        use crate::runtime::{RunMode, Runtime};
        use rbx_dom_weak::InstanceBuilder;
        let mut d = Document::new_place();
        let parent = d
            .find_child(d.dom.root_ref(), "ServerScriptService")
            .unwrap();
        let script = d.dom.insert(parent, InstanceBuilder::new("Script").with_name("DataIntegration").with_property("Source", r#"
local o=Instance.new('DataStoreSetOptions');o:SetMetadata({a={b=1}});local m=o:GetMetadata();m.a.b=2;assert(o:GetMetadata().a.b==1)
local ms=game:GetService('MemoryStoreService');local h=ms:GetHashMap('integration');h:SetAsync('a',1,100);h:SetAsync('b',2,100);assert(h:GetAsync('a')==1)
local p=h:ListItemsAsync(1);assert(typeof(p)=='Instance' and p:GetCurrentPage()[1].key=='a' and not p.IsFinished);p:AdvanceToNextPageAsync();assert(p.IsFinished and p:GetCurrentPage()[1].key=='b')
local q=ms:GetQueue('integration');q:AddAsync('item',100,1);local values,id=q:ReadAsync(1,false,0);assert(values[1]=='item');q:RemoveAsync(id);assert(q:GetSizeAsync()==0)
local cs=game:GetService('ConfigService');cs:SetTestingValue('a',1);local s=cs:GetConfigAsync();assert(s:GetValue('a')==1 and s.Error==Enum.ConfigSnapshotErrorState.None and not s.Outdated)
local updates,changes=0,0;s.UpdateAvailable:Connect(function()updates+=1 end);s:GetValueChangedSignal('a'):Connect(function(v)assert(v==2);changes+=1 end)
cs:SetTestingValue('a',2);task.wait();assert(updates==1 and changes==0 and s.Outdated);s:Refresh();task.wait();assert(changes==1 and s:GetValue('a')==2 and not s.Outdated)
local messaging=game:GetService('MessagingService');local received=0;local connection=messaging:SubscribeAsync('integration',function(m)assert(m.Data.value==3 and type(m.Sent)=='number');received+=1 end)
messaging:PublishAsync('integration',{value=3});task.wait();assert(received==1);connection:Disconnect();messaging:PublishAsync('integration',{value=3});task.wait();assert(received==1)
shared.__data_integration_done=true
"#.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        install_mode(&rt.lua, true).unwrap();
        rt.run_script(script);
        for _ in 0..300 {
            rt.step(0.1);
        }
        let done = rt
            .lua
            .globals()
            .get::<Table>("shared")
            .unwrap()
            .get::<bool>("__data_integration_done")
            .unwrap_or(false);
        let out = rt.world_mut().unwrap().output.clone();
        assert!(done, "integration did not finish: {out:?}");
    }
    #[test]
    fn messaging_uses_local_mode_when_unpublished() {
        use roblox_editor_core::doc::Document;
        use crate::runtime::{RunMode, Runtime};
        use rbx_dom_weak::InstanceBuilder;
        PLAY_UNIVERSE.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut d = Document::new_place();
        let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(parent, InstanceBuilder::new("Script").with_name("MsgLocal").with_property("Source", r#"
local m = game:GetService('MessagingService')
local got = 0
local c = m:SubscribeAsync('t', function(msg) if msg.Data == 'hi' then got += 1 end end)
m:PublishAsync('t', 'hi')
task.wait()
c:Disconnect()
shared.__msg_local_got = got
"#.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        install_mode(&rt.lua, false).unwrap();
        rt.run_script(script);
        for _ in 0..10 {
            rt.step(0.05);
        }
        let got = rt.lua.globals().get::<Table>("shared").unwrap().get::<i64>("__msg_local_got").unwrap_or(0);
        let out = rt.world_mut().unwrap().output.clone();
        assert_eq!(got, 1, "unpublished MessagingService should deliver locally: {out:?}");
    }
    /// ConfigSnapshot.Error and .Outdated are the snapshot instance's own
    /// typed properties (api-dump.json: ConfigSnapshotErrorState enum, bool),
    /// set by GetConfigAsync and moved by a testing value / Refresh, so they
    /// read through the generic property path, not a domain side table.
    #[test]
    fn config_snapshot_state_is_typed_instance_properties() {
        use crate::runtime::{RunMode, Runtime};
        use rbx_dom_weak::{
            types::{EnumItem, Variant},
            ustr, InstanceBuilder,
        };
        use roblox_editor_core::doc::Document;
        let mut d = Document::new_place();
        let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let script = d.dom.insert(
            parent,
            InstanceBuilder::new("Script").with_property(
                "Source",
                r#"
local cs=game:GetService('ConfigService');cs:SetTestingValue('a',1)
local s=cs:GetConfigAsync();shared.__snapshot=s
assert(s.Error==Enum.ConfigSnapshotErrorState.None and s.Outdated==false)
cs:SetTestingValue('a',2);assert(s.Outdated==true)
shared.__outdated_seen=true
task.wait(0.5)
s:Refresh();assert(s.Outdated==false)
shared.__snapshot_done=true
"#
                .to_string(),
            ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        install_mode(&rt.lua, true).unwrap();
        rt.run_script(script);
        let stored = |rt: &Runtime, key: &str| {
            let s = rt
                .lua
                .globals()
                .get::<Table>("shared")
                .ok()?
                .get::<crate::runtime::LInst>("__snapshot")
                .ok()?
                .0;
            let w = rt.world_mut().unwrap();
            let v = w.d().dom.get_by_ref(s).unwrap().properties.get(&ustr(key)).cloned();
            v
        };
        for _ in 0..3 {
            rt.step(0.05);
        }
        let shared = rt.lua.globals().get::<Table>("shared").unwrap();
        let out = rt.world_mut().unwrap().output.clone();
        assert!(shared.get::<bool>("__outdated_seen").unwrap_or(false), "{out:?}");
        assert_eq!(
            stored(&rt, "Error"),
            Some(Variant::EnumItem(EnumItem { ty: "ConfigSnapshotErrorState".into(), value: 0 }))
        );
        assert_eq!(stored(&rt, "Outdated"), Some(Variant::Bool(true)));
        for _ in 0..30 {
            rt.step(0.05);
        }
        let out = rt.world_mut().unwrap().output.clone();
        assert!(shared.get::<bool>("__snapshot_done").unwrap_or(false), "{out:?}");
        assert_eq!(stored(&rt, "Outdated"), Some(Variant::Bool(false)));
    }
    #[test]
    fn metadata_is_deep_copied() {
        let lua = Lua::new();
        let t: Table = lua.load("return {x={a=1}}").eval().unwrap();
        let c = copy_table(&lua, t.clone(), 0).unwrap();
        t.get::<Table>("x").unwrap().set("a", 2).unwrap();
        assert_eq!(c.get::<Table>("x").unwrap().get::<i32>("a").unwrap(), 1);
        assert!(dictionary(Some(&Value::Integer(1))).is_err());
        let array = lua.load("return {1,2}").eval::<Table>().unwrap();
        assert!(dictionary(Some(&Value::Table(array))).is_err());
    }
    #[test]
    fn local_writes_and_unpublished_errors() {
        let lua = Lua::new();
        lua.load("__rs_lua_methods={}; game={PlaceId=0}; function warn(...) end; function __rs_nesting() end; function time() return 0 end")
            .exec()
            .unwrap();
        lua.load(local::SOURCE).call::<()>((false, Value::Nil, Value::Nil, lua.create_table().unwrap())).unwrap();
        let e = lua
            .load("return __rs_lua_methods.GetDataStore(game,'x')")
            .eval::<Value>()
            .unwrap_err();
        assert!(e
            .to_string()
            .contains("You must publish this place to the web to access DataStore."));
        lua.load(local::SOURCE).call::<()>((true, Value::Nil, Value::Nil, lua.create_table().unwrap())).unwrap();
        lua.load("local d=__rs_lua_methods.GetDataStore(game,'x'); d:SetAsync('k',{n=2}); local v=d:GetAsync('k');v.n=3;assert(d:GetAsync('k').n==2); assert(d:RemoveAsync('k').n==2);assert(d:GetAsync('k')==nil)").exec().unwrap();
        lua.load("game.PlaceId=123").exec().unwrap();
        lua.load(local::SOURCE).call::<()>((false, Value::Nil, Value::Nil, lua.create_table().unwrap())).unwrap();
        let e = lua
            .load("return __rs_lua_methods.GetDataStore(game,'x')")
            .eval::<Value>()
            .unwrap_err();
        assert!(e.to_string().contains("backend is not implemented"));
    }

    #[test]
    fn studio_access_to_apis_controls_local_mode() {
        use roblox_editor_core::experience_security::{self, ExperienceSecurity};
        let uid = 987_654_321u64;
        experience_security::clear_security();
        assert!(local_mode_for(uid));
        experience_security::set_security(ExperienceSecurity {
            universe_id: uid,
            studio_access_to_apis_allowed: true,
            allow_third_party_sales: false,
            allow_third_party_teleports: false,
            allow_mesh_texture_apis: false,
        });
        assert!(!local_mode_for(uid));
        assert!(local_mode_for(uid + 1));
        experience_security::set_security(ExperienceSecurity {
            universe_id: uid,
            studio_access_to_apis_allowed: false,
            allow_third_party_sales: false,
            allow_third_party_teleports: false,
            allow_mesh_texture_apis: false,
        });
        assert!(local_mode_for(uid));
        experience_security::clear_security();
    }

    /// Two play sessions of one preview (or two Actors) share the stores.
    #[test]
    fn journal_is_shared_between_vms_and_sessions() {
        use rbx_dom_weak::InstanceBuilder;
        use roblox_editor_core::doc::Document;
        use crate::runtime::{RunMode, Runtime};
        TEST_JOURNAL.with(|c| c.set(true));
        let start = |src: &str| {
            let mut d = Document::new_place();
            let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
            let script = d.dom.insert(parent, InstanceBuilder::new("Script").with_property("Source", src.to_string()));
            let rt = Runtime::new().unwrap();
            rt.enter(World::new(d, RunMode::Run));
            rt.bind_globals().unwrap();
            install_mode(&rt.lua, true).unwrap();
            rt.run_script(script);
            rt
        };
        let finish = |rt: &Runtime| {
            for _ in 0..40 {
                rt.step(0.05);
            }
            let out = rt.world_mut().unwrap().output.clone();
            assert!(rt.lua.load("return shared.ok == true").eval::<bool>().unwrap(), "{out:?}");
        };
        let a = start(r#"
            local ds = game:GetService("DataStoreService"):GetDataStore("Shared")
            ds:SetAsync("k", { n = 1 })
            game:GetService("DataStoreService"):GetOrderedDataStore("Top"):SetAsync("me", 7)
            task.wait(1)
            assert(ds:UpdateAsync("k", function(old) return { n = old.n + 1 } end).n == 11)
            ds:SetAsync("gone", 1) ds:RemoveAsync("gone")
            local ok, err = pcall(ds.UpdateAsync, ds, "k", function() task.wait() return 1 end)
            assert(not ok and string.find(err, "Callbacks cannot yield", 1, true), err)
            ok, err = pcall(ds.UpdateAsync, ds, "k", function() error("boom", 0) end)
            assert(not ok and string.find(err, "Transform function error boom", 1, true), err)
            shared.ok = true
        "#);
        for _ in 0..4 {
            a.step(0.05);
        }
        let b = start(r#"
            local ds = game:GetService("DataStoreService"):GetDataStore("Shared")
            assert(ds:GetAsync("k").n == 1)
            ds:UpdateAsync("k", function(old) return { n = old.n + 9 } end)
            shared.ok = true
        "#);
        finish(&b);
        finish(&a);
        let c = start(r#"
            local ds = game:GetService("DataStoreService"):GetDataStore("Shared")
            assert(ds:GetAsync("k").n == 11 and ds:GetAsync("gone") == nil)
            assert(game:GetService("DataStoreService"):GetOrderedDataStore("Top"):GetAsync("me") == 7)
            shared.ok = true
        "#);
        finish(&c);
        TEST_JOURNAL.with(|c| c.set(false));
    }

    /// An Actor's VM, and the next play, see the memory stores of the others.
    #[test]
    fn memory_stores_are_shared_between_vms_and_sessions() {
        use rbx_dom_weak::InstanceBuilder;
        use roblox_editor_core::doc::Document;
        use crate::runtime::{RunMode, Runtime};
        TEST_JOURNAL.with(|c| c.set(true));
        let start = || {
            let rt = Runtime::new().unwrap();
            rt.enter(World::new(Document::new_place(), RunMode::Run));
            rt.bind_globals().unwrap();
            install_mode(&rt.lua, true).unwrap();
            rt
        };
        let run = |rt: &Runtime, src: &str| {
            let mut w = rt.world_mut().unwrap();
            let doc = w.doc.as_mut().unwrap();
            let parent = doc.find_child(doc.dom.root_ref(), "ServerScriptService").unwrap();
            let src = format!("shared.ok = false {src} shared.ok = true");
            let script = doc.dom.insert(parent, InstanceBuilder::new("Script").with_property("Source", src));
            drop(w);
            rt.run_script(script);
            let ok = || rt.lua.load("return shared.ok == true").eval::<bool>().unwrap();
            for _ in 0..20 {
                if ok() {
                    return;
                }
                rt.step(0.02);
            }
            panic!("{:?}", rt.world_mut().unwrap().output);
        };
        const STORES: &str = r#"
            local ms = game:GetService("MemoryStoreService")
            local hash, sorted, queue = ms:GetHashMap("Shared"), ms:GetSortedMap("Shared"), ms:GetQueue("Shared", 2)
        "#;
        let (a, b) = (start(), start());
        run(&a, &format!(r#"{STORES}
            hash:SetAsync("k", {{ n = 1, list = {{ 1, 2 }} }}, 600)
            hash:SetAsync("short", 1, 1)
            hash:SetAsync("gone", 1, 600)
            sorted:SetAsync("low", "a", 600, 1) sorted:SetAsync("high", "b", 600, 2)
            queue:AddAsync("second", 600, 0) queue:AddAsync("first", 600, 5)
        "#));
        run(&b, &format!(r#"{STORES}
            assert(hash:GetAsync("k").n == 1 and #hash:GetAsync("k").list == 2 and hash:GetAsync("short") == 1)
            hash:RemoveAsync("gone")
            local top = sorted:GetRangeAsync(Enum.SortDirection.Descending, 1)
            assert(#top == 1 and top[1].key == "high" and top[1].sortKey == 2)
            local items, id = queue:ReadAsync(1, false, 0)
            assert(#items == 1 and items[1] == "first")
            shared.id = id
        "#));
        // What one VM reads is out of the others' sight until its time is over.
        run(&a, &format!(r#"{STORES}
            assert(hash:GetAsync("gone") == nil)
            assert(queue:GetSizeAsync() == 2 and queue:GetSizeAsync(true) == 1)
            local items, id = queue:ReadAsync(5, false, 0)
            assert(#items == 1 and items[1] == "second")
            queue:RemoveAsync(id)
            assert(queue:GetSizeAsync() == 1)
        "#));
        run(&a, &format!(r#"{STORES}
            assert(hash:UpdateAsync("k", function(old) return {{ n = old.n + 1 }} end, 600).n == 2)
        "#));
        run(&b, &format!(r#"{STORES}
            assert(hash:UpdateAsync("k", function(old) return {{ n = old.n + 10 }} end, 600).n == 12)
        "#));
        for _ in 0..60 {
            (a.step(0.05), b.step(0.05));
        }
        run(&a, &format!(r#"{STORES}
            assert(hash:GetAsync("k").n == 12 and hash:GetAsync("short") == nil, "expiry")
            local items = queue:ReadAsync(1, false, 0)
            assert(items[1] == "first", "an item that nobody removed is visible again")
        "#));
        let next = start();
        run(&next, &format!(r#"{STORES}
            assert(hash:GetAsync("k").n == 12 and sorted:GetSizeAsync() == 2 and queue:GetSizeAsync() == 1)
        "#));
        TEST_JOURNAL.with(|c| c.set(false));
    }

    #[test]
    fn offline_datastore_disk_persistence_versions_listing_and_all_scopes() {
        use rbx_dom_weak::InstanceBuilder;
        use roblox_editor_core::doc::Document;
        use crate::runtime::{RunMode, Runtime};

        let tmp_dir = std::env::temp_dir().join(format!(
            "roblox_editor_ds_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        TEST_DATASTORE_DIR.with(|c| *c.borrow_mut() = Some(tmp_dir.clone()));

        let run_session = |src: &str| {
            let mut d = Document::new_place();
            let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
            let script = d.dom.insert(
                parent,
                InstanceBuilder::new("Script")
                    .with_name("DSParity")
                    .with_property("Source", src.to_string()),
            );
            let rt = Runtime::new().unwrap();
            rt.enter(World::new(d, RunMode::Run));
            rt.bind_globals().unwrap();
            install_mode(&rt.lua, true).unwrap();
            rt.lua
                .load("shared.clock = 0; local real = DateTime; DateTime = setmetatable({ now = function() return { UnixTimestampMillis = real.now().UnixTimestampMillis + shared.clock } end }, { __index = real })")
                .exec()
                .unwrap();
            rt.run_script(script);
            for _ in 0..30 {
                rt.step(0.05);
            }
            let done = rt
                .lua
                .globals()
                .get::<Table>("shared")
                .unwrap()
                .get::<Option<bool>>("ds_ok")
                .unwrap_or(None);
            let out = rt.world_mut().unwrap().output.clone();
            assert_eq!(done, Some(true), "datastore script failed: {out:?}");
        };

        // Session 1: write across scopes, versions, tombstones, ordered store, and validation checks.
        run_session(r#"
            local dss = game:GetService("DataStoreService")
            local ds = dss:GetDataStore("Players")
            local ds_alt = dss:GetDataStore("Players", "season2")
            local ds_other = dss:GetDataStore("Economy")

            local setOpts = Instance.new("DataStoreSetOptions")
            setOpts:SetMetadata({ tag = "v1" })
            -- A key keeps one version for each UTC hour: v0 is written over.
            local v0 = ds:SetAsync("p1", { gold = 5 })
            local v1 = ds:SetAsync("p1", { gold = 10 }, { 101 }, setOpts)
            assert(type(v1) == "string" and v1 ~= v0 and ds:GetVersionAsync("p1", v0) == nil)
            shared.clock += 3600000
            local v2 = ds:SetAsync("p1", { gold = 25 }, { 101, 202 })
            assert(type(v2) == "string" and v2 ~= v1)
            ds:SetAsync("p2", { gold = 50 })
            ds:SetAsync("p3", { gold = 75 })
            ds:RemoveAsync("p3")
            ds_alt:SetAsync("p1", { gold = 999 })
            ds_other:SetAsync("rate", 42)

            local incOpts = Instance.new("DataStoreIncrementOptions")
            incOpts:SetMetadata({ reason = "bonus" })
            local nv, ninfo = ds_other:IncrementAsync("rate", 8, { 7 }, incOpts)
            assert(nv == 50 and ninfo ~= nil and ninfo:GetMetadata().reason == "bonus" and ninfo:GetUserIds()[1] == 7)

            -- OrderedDataStore + validation (no doubles allowed)
            local ods = dss:GetOrderedDataStore("Scores")
            ods:SetAsync("a", 10)
            ods:SetAsync("b", 25)
            ods:SetAsync("c", 50)
            ods:SetAsync("d", 100)
            local ok_dbl = pcall(function() ods:SetAsync("bad", 1.5) end)
            assert(not ok_dbl)

            -- Cyclic table validation
            local cyc = {}
            cyc.self = cyc
            local ok_cyc = pcall(function() ds:SetAsync("cyc", cyc) end)
            assert(not ok_cyc)

            -- Save versions so Session 2 can inspect them via GetVersionAsync / RemoveVersionAsync.
            ds_other:SetAsync("v1_id", v1)
            ds_other:SetAsync("v2_id", v2)
            shared.ds_ok = true
        "#);

        // Session 2 (brand new Runtime): verify disk reload, AllScopes, List*, Versions*, Ordered min/max!
        run_session(r#"
            local dss = game:GetService("DataStoreService")
            local ds = dss:GetDataStore("Players")
            local ds_other = dss:GetDataStore("Economy")

            local p1, p1_info = ds:GetAsync("p1")
            assert(p1 and p1.gold == 25 and p1_info ~= nil and p1_info:GetUserIds()[2] == 202)
            assert(ds:GetAsync("p3") == nil)
            assert(ds_other:GetAsync("rate") == 50)

            -- AllScopes shares backing keys with scoped DataStores.
            local opts = Instance.new("DataStoreOptions")
            opts.AllScopes = true
            local ds_all = dss:GetDataStore("Players", nil, opts)
            assert(ds_all:GetAsync("global/p1").gold == 25)
            assert(ds_all:GetAsync("season2/p1").gold == 999)

            -- ListKeysAsync with prefix, pageSize, cursor, and excludeDeleted.
            local kp = ds:ListKeysAsync("p", 1, nil, true)
            local first_keys = {}
            while true do
                for _, item in ipairs(kp:GetCurrentPage()) do
                    table.insert(first_keys, item.KeyName)
                end
                if kp.IsFinished then break end
                assert(kp.Cursor ~= "")
                kp:AdvanceToNextPageAsync()
            end
            assert(#first_keys == 2 and first_keys[1] == "p1" and first_keys[2] == "p2")

            -- excludeDeleted = false includes deleted p3.
            local kp_all = ds:ListKeysAsync("p", 10, nil, false)
            assert(#kp_all:GetCurrentPage() == 3)

            -- AllScopes ListKeysAsync returns scope-prefixed keys across all scopes.
            local kp_scopes = ds_all:ListKeysAsync("", 10, nil, true)
            local seen = {}
            for _, item in ipairs(kp_scopes:GetCurrentPage()) do seen[item.KeyName] = true end
            assert(seen["global/p1"] and seen["global/p2"] and seen["season2/p1"] and not seen["global/p3"])

            -- ListDataStoresAsync
            local sp = dss:ListDataStoresAsync("", 1)
            local snames = {}
            while true do
                for _, info in ipairs(sp:GetCurrentPage()) do
                    table.insert(snames, info.DataStoreName)
                    assert(info.CreatedTime > 0 and info.UpdatedTime >= info.CreatedTime)
                end
                if sp.IsFinished then break end
                sp:AdvanceToNextPageAsync()
            end
            assert(#snames == 2 and snames[1] == "Economy" and snames[2] == "Players")

            -- GetVersionAsync, GetVersionAtTimeAsync, ListVersionsAsync, RemoveVersionAsync
            local v1 = ds_other:GetAsync("v1_id")
            local v2 = ds_other:GetAsync("v2_id")
            local old_val, old_info = ds:GetVersionAsync("p1", v1)
            assert(old_val and old_val.gold == 10 and old_info:GetMetadata().tag == "v1")
            local at_val = ds:GetVersionAtTimeAsync("p1", old_info.UpdatedTime + 3660000)
            assert(at_val and at_val.gold == 25)

            local vp = ds:ListVersionsAsync("p1", Enum.SortDirection.Descending, 0, 0, 10)
            local vers = vp:GetCurrentPage()
            assert(#vers == 2 and vers[1].Version == v2 and vers[2].Version == v1 and not vers[1].IsDeleted)

            local vp_del = ds:ListVersionsAsync("p3", Enum.SortDirection.Descending, 0, 0, 10)
            local dvers = vp_del:GetCurrentPage()
            assert(#dvers == 2 and dvers[1].IsDeleted == true and dvers[2].IsDeleted == false)

            ds:RemoveVersionAsync("p1", v1)
            assert(ds:GetVersionAsync("p1", v1) == nil)

            -- OrderedDataStore:GetSortedAsync with minValue / maxValue
            local ods = dss:GetOrderedDataStore("Scores")
            local sorted = ods:GetSortedAsync(false, 10, 20, 60)
            local rows = sorted:GetCurrentPage()
            assert(#rows == 2 and rows[1].key == "c" and rows[1].value == 50 and rows[2].key == "b" and rows[2].value == 25)

            shared.ds_ok = true
        "#);

        TEST_DATASTORE_DIR.with(|c| *c.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
