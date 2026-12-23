//! The writes to an offline test copy's data stores, in order. The website's
//! preview and the Nexa player have no Roblox account and no file to keep data
//! in, and one place for the life of the process or page: a play session after
//! Stop finds what the one before it saved, and every Actor's VM sees the
//! others' writes. Data store calls run in a serial phase, one VM at a time.
use mlua::{Lua, Table};
use std::{collections::HashMap, sync::Mutex};

#[derive(Default)]
struct Journal {
    /// The deltas of data_local.rs as JSON. One that a later write replaced is None.
    entries: Vec<Option<String>>,
    /// What each kept entry stores (a version, an ordered store's key).
    stored: HashMap<Vec<u8>, usize>,
    /// The one line in Output is said.
    announced: bool,
}

static JOURNAL: Mutex<Option<Journal>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Journal) -> T) -> T {
    f(JOURNAL.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

pub fn install(lua: &Lua, io: &Table) -> mlua::Result<()> {
    io.set("since", lua.create_function(|_, seen: usize| {
        Ok(with(|j| {
            let news: Vec<String> = j.entries.get(seen..).unwrap_or_default().iter().flatten().cloned().collect();
            (news, j.entries.len())
        }))
    })?)?;
    io.set("append", lua.create_function(|_, (text, id, over): (String, Option<mlua::String>, Option<mlua::String>)| {
        Ok(with(|j| {
            if let Some(at) = over.and_then(|over| j.stored.remove(&*over.as_bytes())) {
                j.entries[at] = None;
            }
            if let Some(id) = id {
                j.stored.insert(id.as_bytes().to_vec(), j.entries.len());
            }
            j.entries.push(Some(text));
            j.entries.len()
        }))
    })?)?;
    io.set("announce", lua.create_function(|_, ()| Ok(with(|j| !std::mem::replace(&mut j.announced, true))))?)
}
