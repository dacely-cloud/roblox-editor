//! The writes to an offline test copy's data stores, in order. The website's
//! preview and the Nexa player have no Roblox account and no file to keep data
//! in, and one place for the life of the process or page: a play session after
//! Stop finds what the one before it saved, and every Actor's VM sees the
//! others' writes. Data store calls run in a serial phase, one VM at a time.
use mlua::{Lua, Table};
use roblox_editor_core::time::Instant;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Mutex,
};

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

/// The memory stores' journal (data_memory.rs). Each change states a whole row
/// or its removal, so only the last one for a row is kept, until the row expires.
#[derive(Default)]
struct Memory {
    changes: BTreeMap<u64, Change>,
    latest: HashMap<Vec<u8>, u64>,
    /// (expiry in milliseconds, change)
    expiring: BTreeSet<(u64, u64)>,
    count: u64,
    /// Numbers queue items and receipts for every VM.
    serial: u64,
    /// The request budget: what is left, and when it was last filled up.
    budget: Option<(f64, f64)>,
    /// The latest time any VM saw, with the clock of the computer then.
    time: Option<(f64, Instant)>,
    /// When this play session began, in the stores' time.
    session: f64,
}

struct Change {
    text: String,
    row: Vec<u8>,
    expires: u64,
}

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

fn with_memory<T>(f: impl FnOnce(&mut Memory) -> T) -> T {
    f(MEMORY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

fn millis(seconds: f64) -> u64 {
    (seconds.max(0.0) * 1000.0).ceil() as u64
}

impl Memory {
    fn remove(&mut self, number: u64) {
        if let Some(change) = self.changes.remove(&number) {
            self.expiring.remove(&(change.expires, number));
            self.latest.remove(&change.row);
        }
    }

    /// `expires` of a removal is the removed row's: after it every VM has
    /// dropped the row by itself.
    fn append(&mut self, text: String, row: Vec<u8>, expires: f64, now: f64) -> u64 {
        while let Some(&(at, number)) = self.expiring.first().filter(|(at, _)| *at <= millis(now)) {
            self.expiring.remove(&(at, number));
            self.remove(number);
        }
        if let Some(&old) = self.latest.get(&row) {
            self.remove(old);
        }
        self.count += 1;
        let expires = millis(expires);
        self.latest.insert(row.clone(), self.count);
        self.expiring.insert((expires, self.count));
        self.changes.insert(self.count, Change { text, row, expires });
        self.count
    }

    /// Where a VM whose session is at `time` stands on the clock all sessions
    /// share. The clock follows game time, as `task.wait` does, and between two
    /// plays the time that passed.
    fn join(&mut self, time: f64) -> f64 {
        if let Some((last, at)) = self.time.filter(|(last, _)| self.session + time < *last) {
            self.session = last + at.elapsed().as_secs_f64() - time;
        }
        self.session
    }

    fn consume(&mut self, wanted: f64, limit: f64, now: f64) -> bool {
        let (left, filled) = self.budget.unwrap_or((limit, now));
        let left = limit.min(left + (now - filled).max(0.0) * limit / 60.0);
        let enough = left >= wanted;
        self.budget = Some((if enough { left - wanted } else { left }, now));
        enough
    }
}

/// `time` is this VM's play time in seconds.
pub fn memory(lua: &Lua, time: impl Fn(&Lua) -> f64 + mlua::MaybeSend + 'static) -> mlua::Result<Table> {
    let io = lua.create_table()?;
    let session = Cell::new(with_memory(|m| m.join(time(lua))));
    io.set("now", lua.create_function(move |lua, ()| {
        let now = session.get() + time(lua);
        with_memory(|m| {
            if m.time.is_none_or(|(last, _)| last <= now) {
                m.time = Some((now, Instant::now()));
            }
        });
        Ok(now)
    })?)?;
    io.set("since", lua.create_function(|_, seen: u64| {
        Ok(with_memory(|m| {
            let news: Vec<String> = m.changes.range(seen + 1..).map(|(_, c)| c.text.clone()).collect();
            (news, m.count)
        }))
    })?)?;
    io.set("append", lua.create_function(|_, (text, row, expires, now): (String, mlua::String, f64, f64)| {
        Ok(with_memory(|m| m.append(text, row.as_bytes().to_vec(), expires, now)))
    })?)?;
    io.set("serial", lua.create_function(|_, ()| {
        Ok(with_memory(|m| {
            m.serial += 1;
            m.serial
        }))
    })?)?;
    io.set("consume", lua.create_function(|_, (wanted, limit, now): (f64, f64, f64)| {
        Ok(with_memory(|m| m.consume(wanted, limit, now)))
    })?)?;
    Ok(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_journal_keeps_the_last_change_of_live_rows_only() {
        let mut m = Memory::default();
        for n in 0..1000 {
            m.append(n.to_string(), b"a".to_vec(), 10.0, 0.0);
            m.append(n.to_string(), format!("row {n}").into_bytes(), 5.0, 0.0);
        }
        assert_eq!((m.changes.len(), m.latest.len(), m.expiring.len()), (1001, 1001, 1001));
        m.append("x".into(), b"b".to_vec(), 20.0, 5.0);
        assert_eq!((m.changes.len(), m.latest.len(), m.expiring.len()), (2, 2, 2));
        assert_eq!(m.count, 2001);
    }

    #[test]
    fn the_clock_goes_on_between_two_plays() {
        let mut m = Memory::default();
        assert_eq!(m.join(0.0), 0.0);
        m.time = Some((30.0, Instant::now()));
        assert_eq!(m.join(31.0), 0.0, "an Actor that starts later is in the same play");
        let second = m.join(0.0);
        assert!((30.0..31.0).contains(&second), "{second}");
        assert_eq!(m.join(second), second);
    }
}
