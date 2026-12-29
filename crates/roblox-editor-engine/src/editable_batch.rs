//! Whole Luau arrays read and written in one protected call. Element-wise
//! table access through mlua makes a registry reference for every userdata,
//! which cost more than the mesh work of a batch.
use super::{list, Mesh};
use crate::ltypes::{color3_at, color3_push, vector2_at, vector2_push, LColor3, LVector2};
use glam::{Vec2, Vec3};
use mlua::{ffi, Lua, Table, Value};
use std::ffi::c_int;

/// An array of ids: its plain numbers up to the first other element, which
/// `at` and everything after it still look up one by one, for coercions and
/// for errors in input order.
pub(super) struct Ids<'a> {
    table: &'a Table,
    numbers: Vec<f64>,
}

impl<'a> Ids<'a> {
    pub(super) fn read(lua: &Lua, table: &'a Table) -> mlua::Result<Self> {
        let n = table.raw_len();
        let mut numbers = Vec::with_capacity(n);
        // SAFETY: exec_raw gives a fresh stack with the table at 1. Lookups
        // are raw, each value is copied before its pop, and the reserved
        // vector does not allocate inside the protected call.
        unsafe {
            lua.exec_raw::<()>(table, |state| {
                for i in 1..=n {
                    if ffi::lua_rawgeti(state, 1, i as _) != ffi::LUA_TNUMBER {
                        break;
                    }
                    numbers.push(ffi::lua_tonumber(state, -1));
                    ffi::lua_pop(state, 1);
                }
                ffi::lua_settop(state, 0);
            })?;
        }
        Ok(Ids { table, numbers })
    }

    /// Element `i`, counted from 1.
    pub(super) fn at(&self, i: usize) -> mlua::Result<Value> {
        match self.numbers.get(i - 1) {
            Some(&n) => Ok(Value::Number(n)),
            None => self.table.raw_get(i),
        }
    }
}

/// The ids of one face's corners.
pub(super) enum Row {
    Numbers([f64; 4], usize),
    Table(Table),
}

impl Row {
    pub(super) fn len(&self) -> usize {
        match self {
            Row::Numbers(_, n) => *n,
            Row::Table(t) => t.raw_len(),
        }
    }

    /// Element `i`, counted from 1.
    pub(super) fn at(&self, i: usize) -> mlua::Result<Value> {
        match self {
            Row::Numbers(ids, _) => Ok(Value::Number(ids[i - 1])),
            Row::Table(t) => t.raw_get(i),
        }
    }
}

/// An array of such arrays, read as `Ids` is: up to the first row that is
/// anything but at most four plain numbers.
pub(super) struct Rows<'a> {
    table: &'a Table,
    read: Vec<([f64; 4], usize)>,
}

impl<'a> Rows<'a> {
    pub(super) fn read(lua: &Lua, table: &'a Table) -> mlua::Result<Self> {
        let n = table.raw_len();
        let mut read = Vec::with_capacity(n);
        // SAFETY: as in `Ids::read`, with the row at 2 and its element at 3.
        unsafe {
            lua.exec_raw::<()>(table, |state| {
                'rows: for i in 1..=n {
                    if ffi::lua_rawgeti(state, 1, i as _) != ffi::LUA_TTABLE {
                        break;
                    }
                    let len = ffi::lua_objlen(state, 2) as usize;
                    if len > 4 {
                        break;
                    }
                    let mut ids = [0.0; 4];
                    for (k, id) in ids[..len].iter_mut().enumerate() {
                        if ffi::lua_rawgeti(state, 2, (k + 1) as _) != ffi::LUA_TNUMBER {
                            break 'rows;
                        }
                        *id = ffi::lua_tonumber(state, 3);
                        ffi::lua_pop(state, 1);
                    }
                    read.push((ids, len));
                    ffi::lua_pop(state, 1);
                }
                ffi::lua_settop(state, 0);
            })?;
        }
        Ok(Rows { table, read })
    }

    pub(super) fn len(&self) -> usize {
        self.table.raw_len()
    }

    /// Row `i`, counted from 1. None: no array.
    pub(super) fn at(&self, i: usize) -> mlua::Result<Option<Row>> {
        if let Some(&(ids, n)) = self.read.get(i - 1) {
            return Ok(Some(Row::Numbers(ids, n)));
        }
        Ok(match self.table.raw_get(i)? {
            Value::Table(t) => Some(Row::Table(t)),
            _ => None,
        })
    }
}

/// A value of a mesh channel as its array element.
pub(super) trait Element: Copy {
    /// # Safety
    /// `at` is a valid index of `state`.
    unsafe fn read(state: *mut ffi::lua_State, at: c_int) -> Option<Self>;
    /// # Safety
    /// `state` has room for one more value.
    unsafe fn push(self, state: *mut ffi::lua_State);
}

impl Element for Vec3 {
    unsafe fn read(state: *mut ffi::lua_State, at: c_int) -> Option<Self> {
        unsafe {
            if ffi::lua_type(state, at) != ffi::LUA_TVECTOR {
                return None;
            }
            let p = ffi::lua_tovector(state, at);
            Some(Vec3::new(*p, *p.add(1), *p.add(2)))
        }
    }
    unsafe fn push(self, state: *mut ffi::lua_State) {
        unsafe { ffi::lua_pushvector(state, self.x, self.y, self.z) }
    }
}

impl Element for Vec2 {
    unsafe fn read(state: *mut ffi::lua_State, at: c_int) -> Option<Self> {
        unsafe { vector2_at(state, at).map(|v| v.0) }
    }
    unsafe fn push(self, state: *mut ffi::lua_State) {
        unsafe { vector2_push(state, LVector2(self)) }
    }
}

impl Element for [f32; 3] {
    unsafe fn read(state: *mut ffi::lua_State, at: c_int) -> Option<Self> {
        unsafe { color3_at(state, at).map(|c| c.0) }
    }
    unsafe fn push(self, state: *mut ffi::lua_State) {
        unsafe { color3_push(state, LColor3(self)) }
    }
}

impl Element for f64 {
    unsafe fn read(state: *mut ffi::lua_State, at: c_int) -> Option<Self> {
        unsafe { (ffi::lua_type(state, at) == ffi::LUA_TNUMBER).then(|| ffi::lua_tonumber(state, at)) }
    }
    unsafe fn push(self, state: *mut ffi::lua_State) {
        unsafe { ffi::lua_pushnumber(state, self) }
    }
}

/// Reads `table` up to the first element of another type.
pub(super) fn elements<T: Element>(lua: &Lua, table: &Table) -> mlua::Result<Vec<T>> {
    let n = table.raw_len();
    let mut out = Vec::with_capacity(n);
    // SAFETY: as in `Ids::read`.
    unsafe {
        lua.exec_raw::<()>(table, |state| {
            for i in 1..=n {
                ffi::lua_rawgeti(state, 1, i as _);
                let Some(v) = T::read(state, 2) else { break };
                out.push(v);
                ffi::lua_pop(state, 1);
            }
            ffi::lua_settop(state, 0);
        })?;
    }
    Ok(out)
}

/// An array of `values`.
pub(super) fn array<T: Element>(lua: &Lua, values: &[T]) -> mlua::Result<Value> {
    // SAFETY: exec_raw protects the allocations. The table and one element
    // are ever on the fresh stack.
    unsafe {
        lua.exec_raw::<Value>((), |state| {
            ffi::lua_createtable(state, values.len() as c_int, 0);
            for (i, v) in values.iter().enumerate() {
                v.push(state);
                ffi::lua_rawseti(state, 1, (i + 1) as _);
            }
        })
    }
}

/// An array of arrays of ids: row `i` ends at `ends[i]` in `ids`.
pub(super) fn arrays(lua: &Lua, ids: &[u64], ends: &[usize]) -> mlua::Result<Value> {
    if ends.is_empty() {
        return list(lua, []);
    }
    // SAFETY: as in `array`, with one row between the two.
    unsafe {
        lua.exec_raw::<Value>((), |state| {
            ffi::lua_createtable(state, ends.len() as c_int, 0);
            let mut from = 0;
            for (i, &end) in ends.iter().enumerate() {
                ffi::lua_createtable(state, (end - from) as c_int, 0);
                for (k, &id) in ids[from..end].iter().enumerate() {
                    ffi::lua_pushnumber(state, id as f64);
                    ffi::lua_rawseti(state, 2, (k + 1) as _);
                }
                ffi::lua_rawseti(state, 1, (i + 1) as _);
                from = end;
            }
        })
    }
}

/// Which faces use each vertex, in face order: `faces[start[s]..start[s + 1]]`
/// for the vertex in slot `s`.
#[derive(Clone, Debug)]
pub(super) struct Around {
    start: Vec<u32>,
    faces: Vec<u64>,
}

impl Around {
    fn new(mesh: &Mesh) -> Self {
        // (a vertex a face lists twice names that face once)
        let each = |mut visit: Box<dyn FnMut(usize, u64) + '_>| {
            for (id, f) in mesh.faces.iter() {
                for (k, v) in f.v.iter().enumerate() {
                    if let (false, Some(slot)) = (f.v[..k].contains(v), mesh.verts.slot(*v)) {
                        visit(slot, id);
                    }
                }
            }
        };
        let mut start = vec![0u32; mesh.verts.items.len() + 1];
        each(Box::new(|slot, _| start[slot + 1] += 1));
        for s in 1..start.len() {
            start[s] += start[s - 1];
        }
        let mut next = start.clone();
        let mut faces = vec![0; start[start.len() - 1] as usize];
        each(Box::new(|slot, id| {
            faces[next[slot] as usize] = id;
            next[slot] += 1;
        }));
        Around { start, faces }
    }

    pub(super) fn of(&self, slot: usize) -> &[u64] {
        &self.faces[self.start[slot] as usize..self.start[slot + 1] as usize]
    }
}

/// `Around` as long as no call can have changed a face.
#[derive(Clone, Debug, Default)]
pub(super) struct Adjacency {
    pub(super) built: std::cell::OnceCell<Around>,
    asked: std::cell::Cell<bool>,
}

impl Mesh {
    pub(super) fn around(&self) -> &Around {
        self.vert_faces.built.get_or_init(|| Around::new(self))
    }

    /// Before one vertex's faces are looked up. The first lookup after an
    /// edit walks the faces, which costs less than the index; a second one
    /// builds it.
    pub(super) fn ask_around(&self) {
        if self.vert_faces.asked.replace(true) {
            self.around();
        }
    }
}
