//! Eager unit-based spatial broadphase matching Roblox Studio 0.747's spatial grid
//! (`grid_order`, `grid_subtree`, `grid_welds`, `grid_assemblies`, `grid_limits`).
//!
//! Each `WorldRoot` (`Workspace` and each `WorldModel`) owns an independent `WorldGrid`
//! whose entries are rigid-assembly `Unit`s:
//! - Entering parts wait in a swap-remove `wait` queue (moved subtree walked in `taken_up`
//!   order: moved root first if it is a BasePart, then descendants post-order), joining
//!   with active rigid links as they complete, until a query or physics step takes them in.
//! - Leaving parts exit immediately, splitting multi-part units along remaining links
//!   (root's piece keeps the unit; others enter `wait` newest-named joint first).
//! - Property writes (`CFrame`, `Size`, `Anchored`, `CanCollide`, `CanTouch`, `Massless`,
//!   `RootPriority`, `Name`) update or requeue their unit immediately on write.
//! - What no script of this VM did (the solver, characters, joints and animation,
//!   replication, a character the engine loads, another VM's scripts) is read from the
//!   document's change marks before each query: parts that came or went enter and leave
//!   (`note_placed`), the unit of a moved part is marked (`note_moved`), and the query
//!   files each marked unit once, where it is then.
//! - A cell visit emits a 2-part unit as `[root, other]` and a 3+-part unit in creation order.

use glam::Vec3;
use mlua::Lua;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::Ustr;
use rustc_hash::{FxHashMap, FxHashSet};
use roblox_editor_core::doc::{self, Document};
use roblox_editor_core::math::Xform;
use roblox_editor_core::ukey;

use crate::runtime::domains::world::part as world_part;

pub const LEVELS: usize = 8;
pub const TOP_FLOOR: u8 = 5;
pub const FAR: i64 = 1 << 23;
pub const MARGIN: f32 = 0.3;
pub const LEVEL_BOUND: f64 = 51_200.0;
pub const MAX_FILED_CELLS: i64 = 1 << 16;
pub const QUERY_CLAMP: f32 = 7_500.0;
pub const RAY_CUT: f32 = 15_000.0;

pub const UNANCHORED: u8 = 0;
pub const ANCHORED: u8 = 1;

pub type Key = [i32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filing {
    pub level: u8,
    pub lo: Key,
    pub hi: Key,
    pub list: u8,
    pub off: bool,
}

impl Filing {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lo[0] > self.hi[0] || self.lo[1] > self.hi[1] || self.lo[2] > self.hi[2]
    }

    #[inline]
    pub fn holds(&self, k: Key) -> bool {
        self.lo[0] <= k[0]
            && k[0] <= self.hi[0]
            && self.lo[1] <= k[1]
            && k[1] <= self.hi[1]
            && self.lo[2] <= k[2]
            && k[2] <= self.hi[2]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Waits,
    Filed(Filing),
    Loose,
}

#[derive(Default)]
struct GridNode {
    lists: [Vec<u32>; 2],
    children: u8,
}

impl GridNode {
    #[inline]
    fn is_empty(&self) -> bool {
        self.children == 0 && self.lists[0].is_empty() && self.lists[1].is_empty()
    }
}

/// Only the cells touched, their visit order and the levels reached select
/// grid units. Retain that list for nearby casts, never shapes or results.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct WalkKey {
    range: (Key, Key),
    start: u8,
    top: u8,
    anchored_first: bool,
}

#[derive(Default)]
struct WalkCache {
    rows: FxHashMap<WalkKey, std::ops::Range<usize>>,
    units: Vec<u32>,
    dirty: Option<(Key, Key)>,
}

impl WalkCache {
    // Coalesce a burst of moves. A change to a coarse cell can affect
    // every leaf underneath it, including queries that touch just its edge.
    fn changed(&mut self, level: u8, cell: Key) {
        if self.rows.is_empty() {
            return;
        }
        let (low, high) = self.dirty.get_or_insert(([i32::MAX; 3], [i32::MIN; 3]));
        for i in 0..3 {
            low[i] = low[i].min(cell[i] << level);
            high[i] = high[i].max(((cell[i] + 1) << level) - 1);
        }
    }

    fn refresh(&mut self) {
        if let Some((low, high)) = self.dirty.take() {
            self.rows.retain(|key, _| {
                let (a, b) = key.range;
                (0..3).any(|i| b[i] < low[i] || high[i] < a[i])
            });
            // The index is bounded. Recycle holes together on rollover.
            if self.rows.is_empty() {
                self.units.clear();
            }
        }
    }

    fn remember(&mut self, key: WalkKey, units: &[u32]) {
        use roblox_editor_core::mech::{QUERY_WALK_ROWS, QUERY_WALK_UNITS};
        if units.len() > QUERY_WALK_UNITS {
            return;
        }
        if self.rows.len() >= QUERY_WALK_ROWS || self.units.len() + units.len() > QUERY_WALK_UNITS {
            self.units.clear();
            self.rows.clear();
        }
        let start = self.units.len();
        self.units.extend_from_slice(units);
        self.rows.insert(key, start..self.units.len());
    }
}

#[derive(Default)]
struct UnitGrid {
    cache: WalkCache,
    levels: [FxHashMap<Key, GridNode>; LEVELS],
    counts: [u32; LEVELS],
    /// The highest level filed since the last frame step (`top`).
    held_top: u8,
}

impl UnitGrid {
    const LEAF_SIDE: i32 = 8;

    #[inline]
    fn cell_size(level: u32) -> f64 {
        f64::from(Self::LEAF_SIDE) * f64::from(1u32 << level.min(30))
    }

    #[inline]
    fn part_level(size: Vec3) -> u8 {
        let volume = (f64::from(size.x) + 16.0) * (f64::from(size.y) + 16.0) * (f64::from(size.z) + 16.0);
        let mut bound = LEVEL_BOUND;
        for level in 0..(LEVELS as u8 - 1) {
            if volume <= bound {
                return level;
            }
            bound *= 8.0;
        }
        (LEVELS - 1) as u8
    }

    #[inline]
    fn query_level(lo: Vec3, hi: Vec3) -> u32 {
        let side = f64::from((hi - lo).max_element());
        let mut level = 0u32;
        while level < 30 && side > Self::cell_size(level) {
            level += 1;
        }
        level
    }

    #[inline]
    fn cells_range(lo: Vec3, hi: Vec3, level: u8, low_edge: bool) -> (Key, Key) {
        let s = Self::cell_size(u32::from(level));
        let mut from = [0i32; 3];
        let mut to = [0i32; 3];
        for axis in 0..3 {
            let (l, h) = (f64::from(lo[axis]) / s, f64::from(hi[axis]) / s);
            let mut first = l.floor();
            if low_edge && first == l {
                first -= 1.0;
            }
            let clip = |c: f64| c.clamp(-(FAR as f64) - 1.0, FAR as f64 + 1.0) as i64;
            let (f, last) = (clip(first).max(-FAR), clip(h.floor()).min(FAR - 1));
            if f > last {
                from[axis] = 1;
                to[axis] = 0;
            } else {
                from[axis] = f as i32;
                to[axis] = last as i32;
            }
        }
        (from, to)
    }

    #[inline]
    fn cells_in(a: Key, b: Key) -> i64 {
        (0..3)
            .map(|i| b[i] as i64 - a[i] as i64 + 1)
            .fold(1i64, |n, w| if w <= 0 { 0 } else { n.saturating_mul(w) })
    }

    /// Only the finest interval is needed to look up a walk. Round to
    /// whole studs *before* dividing by cell size, so even subnormal
    /// coordinates keep their side of zero. The first stud is ceil(x)-1
    /// (the lower face touches both cells), the last is floor(x).
    #[inline]
    fn leaf_range(lo: Vec3, hi: Vec3) -> Option<(Key, Key)> {
        let limit = (FAR * i64::from(Self::LEAF_SIDE)) as f32;
        if !lo.cmple(hi).all() || lo.abs().max(hi.abs()).max_element() >= limit {
            return None;
        }
        let first = lo.to_array().map(|x| {
            let t = x as i32;
            (t - i32::from(t as f32 >= x)).div_euclid(Self::LEAF_SIDE)
        });
        let last = hi.to_array().map(|x| {
            let t = x as i32;
            (t - i32::from(t as f32 > x)).div_euclid(Self::LEAF_SIDE)
        });
        Some((first, last))
    }

    /// With inclusive low edges, the parent of the first (last) touched
    /// cell is the first (last) touched parent. Outside the finest grid's
    /// coordinate limits, do the clipping independently at each level.
    fn query_ranges(lo: Vec3, hi: Vec3, top: u8, leaf: Option<(Key, Key)>) -> [(Key, Key); LEVELS] {
        let mut ranges = [([0i32; 3], [0i32; 3]); LEVELS];
        if let Some(range) = leaf {
            ranges[0] = range;
            for level in 1..=top as usize {
                let (a, b) = ranges[level - 1];
                ranges[level] = (a.map(|v| v >> 1), b.map(|v| v >> 1));
            }
        } else {
            for level in 0..=top {
                ranges[level as usize] = Self::cells_range(lo, hi, level, true);
            }
        }
        ranges
    }

    #[inline]
    fn filing_of_box(lo: Vec3, hi: Vec3, list: u8, off: bool) -> Option<Filing> {
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let level = Self::part_level(hi - lo);
        let (clo, chi) = Self::cells_range(lo, hi, level, true);
        if Self::cells_in(clo, chi) > MAX_FILED_CELLS {
            return None;
        }
        Some(Filing { level, lo: clo, hi: chi, list, off })
    }

    #[inline]
    fn parent_key(k: Key) -> (Key, u8) {
        (
            [k[0] >> 1, k[1] >> 1, k[2] >> 1],
            ((k[0] & 1) | ((k[1] & 1) << 1) | ((k[2] & 1) << 2)) as u8,
        )
    }

    #[inline]
    fn child_key(k: Key, m: u8) -> Key {
        [
            2 * k[0] + i32::from(m & 1),
            2 * k[1] + i32::from((m >> 1) & 1),
            2 * k[2] + i32::from((m >> 2) & 1),
        ]
    }

    #[inline]
    fn within(k: Key, (lo, hi): (Key, Key)) -> bool {
        lo[0] <= k[0] && k[0] <= hi[0] && lo[1] <= k[1] && k[1] <= hi[1] && lo[2] <= k[2] && k[2] <= hi[2]
    }

    /// The top level a walk starts at: raised the moment a unit is filed
    /// above it, lowered only at the next frame step after the last one
    /// there left (`settle_top`; REE grid_walk "top, the level-6 part
    /// destroyed this frame" walks as before, "a frame after it went" not).
    #[inline]
    fn top(&self) -> u8 {
        self.filled_top().max(self.held_top)
    }

    #[inline]
    fn filled_top(&self) -> u8 {
        (0..LEVELS)
            .rev()
            .find(|&l| self.counts[l] > 0)
            .map_or(0, |l| l as u8)
            .max(TOP_FLOOR)
    }

    fn settle_top(&mut self) {
        self.held_top = self.filled_top();
    }

    fn link(&mut self, mut level: u8, mut key: Key) {
        use std::collections::hash_map::Entry;
        while (level as usize) < LEVELS - 1 {
            let (up, bit) = Self::parent_key(key);
            match self.levels[level as usize + 1].entry(up) {
                Entry::Occupied(mut o) => {
                    o.get_mut().children |= 1 << bit;
                    return;
                }
                Entry::Vacant(v) => {
                    v.insert(GridNode { children: 1 << bit, ..GridNode::default() });
                }
            }
            level += 1;
            key = up;
        }
    }

    fn unlink(&mut self, mut level: u8, mut key: Key) {
        use std::collections::hash_map::Entry;
        while (level as usize) < LEVELS - 1 {
            let (up, bit) = Self::parent_key(key);
            let removed = match self.levels[level as usize + 1].entry(up) {
                Entry::Occupied(mut o) => {
                    o.get_mut().children &= !(1 << bit);
                    if o.get().is_empty() {
                        o.remove();
                        true
                    } else {
                        false
                    }
                }
                Entry::Vacant(_) => false,
            };
            if !removed {
                return;
            }
            level += 1;
            key = up;
        }
    }

    fn append_cell(&mut self, level: u8, key: Key, list: u8, unit: u32) {
        use std::collections::hash_map::Entry;
        self.cache.changed(level, key);
        match self.levels[level as usize].entry(key) {
            Entry::Occupied(mut o) => {
                o.get_mut().lists[list as usize].push(unit);
            }
            Entry::Vacant(v) => {
                let mut node = GridNode::default();
                node.lists[list as usize].push(unit);
                v.insert(node);
                self.link(level, key);
            }
        }
    }

    fn take_cell(&mut self, level: u8, key: Key, list: u8, unit: u32) {
        use std::collections::hash_map::Entry;
        self.cache.changed(level, key);
        if let Entry::Occupied(mut o) = self.levels[level as usize].entry(key) {
            let node = o.get_mut();
            let vec = &mut node.lists[list as usize];
            if let Some(pos) = vec.iter().position(|&u| u == unit) {
                vec.swap_remove(pos);
            }
            if node.is_empty() {
                o.remove();
                self.unlink(level, key);
            }
        }
    }

    fn file(&mut self, unit: u32, f: &Filing) {
        if f.is_empty() {
            return;
        }
        for x in f.lo[0]..=f.hi[0] {
            for y in f.lo[1]..=f.hi[1] {
                for z in f.lo[2]..=f.hi[2] {
                    self.append_cell(f.level, [x, y, z], f.list, unit);
                }
            }
        }
        self.counts[f.level as usize] += 1;
        self.held_top = self.held_top.max(f.level);
    }

    fn unfile(&mut self, unit: u32, f: &Filing) {
        if f.is_empty() {
            return;
        }
        for x in f.lo[0]..=f.hi[0] {
            for y in f.lo[1]..=f.hi[1] {
                for z in f.lo[2]..=f.hi[2] {
                    self.take_cell(f.level, [x, y, z], f.list, unit);
                }
            }
        }
        self.counts[f.level as usize] = self.counts[f.level as usize].saturating_sub(1);
    }

    fn move_cells(&mut self, unit: u32, old: &Filing, new: &Filing) {
        if old == new {
            return;
        }
        if old.is_empty() || new.is_empty() {
            self.unfile(unit, old);
            self.file(unit, new);
            return;
        }
        for x in old.lo[0]..=old.hi[0] {
            for y in old.lo[1]..=old.hi[1] {
                for z in old.lo[2]..=old.hi[2] {
                    let k = [x, y, z];
                    if !new.holds(k) {
                        self.take_cell(old.level, k, old.list, unit);
                    }
                }
            }
        }
        for x in new.lo[0]..=new.hi[0] {
            for y in new.lo[1]..=new.hi[1] {
                for z in new.lo[2]..=new.hi[2] {
                    let k = [x, y, z];
                    if !old.holds(k) {
                        self.append_cell(new.level, k, new.list, unit);
                    }
                }
            }
        }
    }

    fn walk_box(&mut self, lo: Vec3, hi: Vec3, anchored_first: bool, walk: &mut Walk) -> bool {
        let Walk { roots, stack, units: out } = walk;
        out.clear();
        roots.clear();
        if !(lo.is_finite() && hi.is_finite()) {
            return false;
        }
        let top = self.top();
        let lq = Self::query_level(lo, hi);
        let lr = lq.min(u32::from(top)) as u8;
        let leaf = Self::leaf_range(lo, hi);
        let cache_key = leaf.map(|range| WalkKey { range, start: lr, top, anchored_first });
        if let Some(key) = cache_key {
            self.cache.refresh();
            if let Some(range) = self.cache.rows.get(&key) {
                out.extend_from_slice(&self.cache.units[range.clone()]);
                return true;
            }
        }
        let ranges = Self::query_ranges(lo, hi, top.min(LEVELS as u8 - 1), leaf);
        let (l0, l1) = if anchored_first { (ANCHORED as usize, UNANCHORED as usize) } else { (UNANCHORED as usize, ANCHORED as usize) };
        let range = ranges[lr as usize];
        let map = &self.levels[lr as usize];
        let root_cells = Self::cells_in(range.0, range.1);
        if root_cells <= (map.len() as i64).max(64) {
            let (a, b) = range;
            for x in a[0]..=b[0] {
                for y in a[1]..=b[1] {
                    for z in a[2]..=b[2] {
                        let key = [x, y, z];
                        let Some(node) = map.get(&key) else { continue };
                        // Leaf cells have no descendants. A short query can
                        // visit them directly in root order without a second lookup.
                        if lr == 0 {
                            out.extend_from_slice(&node.lists[l0]);
                            out.extend_from_slice(&node.lists[l1]);
                        } else {
                            roots.push(key);
                        }
                    }
                }
            }
        } else {
            roots.extend(map.keys().copied().filter(|&k| Self::within(k, range)));
            roots.sort_unstable();
        }
        for &root in roots.iter() {
            stack.clear();
            stack.push((lr, root));
            while let Some((level, key)) = stack.pop() {
                let Some(node) = self.levels[level as usize].get(&key) else { continue };
                out.extend_from_slice(&node.lists[l0]);
                out.extend_from_slice(&node.lists[l1]);
                if level == 0 || node.children == 0 {
                    continue;
                }
                let below = ranges[level as usize - 1];
                for m in (0..8u8).rev() {
                    if node.children & (1 << m) != 0 {
                        let next = Self::child_key(key, m);
                        if Self::within(next, below) {
                            stack.push((level - 1, next));
                        }
                    }
                }
            }
        }
        for level in (lq + 1)..=u32::from(top) {
            // Direct ancestor lists only. A link-only level still
            // matters to the depth-first descent above.
            if self.counts[level as usize] == 0 {
                continue;
            }
            let lvl_map = &self.levels[level as usize];
            let r_lvl = ranges[level as usize];
            let cnt = Self::cells_in(r_lvl.0, r_lvl.1);
            if cnt <= (lvl_map.len() as i64).max(64) {
                let (a, b) = r_lvl;
                for x in a[0]..=b[0] {
                    for y in a[1]..=b[1] {
                        for z in a[2]..=b[2] {
                            if let Some(node) = lvl_map.get(&[x, y, z]) {
                                out.extend_from_slice(&node.lists[l0]);
                                out.extend_from_slice(&node.lists[l1]);
                            }
                        }
                    }
                }
            } else {
                roots.clear();
                roots.extend(lvl_map.keys().copied().filter(|&k| Self::within(k, r_lvl)));
                roots.sort_unstable();
                for &k in roots.iter() {
                    if let Some(node) = lvl_map.get(&k) {
                        out.extend_from_slice(&node.lists[l0]);
                        out.extend_from_slice(&node.lists[l1]);
                    }
                }
            }
        }
        if let Some(key) = cache_key {
            self.cache.remember(key, out);
        }
        true
    }
}

struct Unit {
    parts: Vec<Ref>,
    root: Ref,
    root_stale: bool,
    unsorted: bool,
    place: Place,
    at: usize,
    anchored: u32,
    /// In `WorldGrid::moved`.
    moved: bool,
    /// What each part is filed by, a moved one from the values its change was
    /// read with (`note_moved`). Empty: read the parts.
    boxes: Vec<PartBox>,
}

impl Unit {
    fn ready(&mut self, d: &Document, serials: &FxHashMap<Ref, u64>) {
        if self.root_stale {
            self.root = pick_best_root(d, &self.parts, serials);
            self.root_stale = false;
        }
        if !self.unsorted {
            return;
        }
        if self.parts.len() == 2 {
            if self.parts[1] == self.root {
                self.parts.swap(0, 1);
            }
        } else if self.parts.len() >= 3 {
            self.parts.sort_by_key(|p| serials.get(p).copied().unwrap_or(0));
        }
        self.unsorted = false;
    }
}

/// Parts of a unit whose boxes are remembered: each moved one looks for its own
/// among them, so a larger body is read in one go instead.
const MAX_REMEMBERED: usize = 64;

#[derive(Clone, Copy, PartialEq)]
struct PartBox {
    part: Ref,
    lo: Vec3,
    hi: Vec3,
    anchored: bool,
    off: bool,
}

/// What a part is filed by, as `query_parts` has just read it.
#[derive(Clone, Copy)]
pub struct ReadPart {
    /// As `doc::xform_of` gives it.
    pub xf: Xform,
    pub size: Vec3,
    pub anchored: bool,
    /// Neither CanCollide nor CanTouch.
    pub off: bool,
}

/// A singleton needs neither assembly ordering nor a heap lookup during a walk.
/// Only the identity is cached. The query still validates the slot and tests
/// the current query flags and shape. Membership changes requeue the unit.
struct Visit {
    single: Ref,
    hint: usize,
    stamp: u32,
}

impl Visit {
    fn new(parts: &[Ref]) -> Self {
        let single = match parts {
            [r] => *r,
            _ => Ref::none(),
        };
        Self { single, hint: usize::MAX, stamp: 0 }
    }
}

#[derive(Default)]
struct WorldGrid {
    units: Vec<Option<Unit>>,
    free_units: Vec<u32>,
    unit_of: FxHashMap<Ref, u32>,
    wait: Vec<u32>,
    loose: Vec<u32>,
    /// Units a part of which moved since the last query (`refile_moved`).
    moved: Vec<u32>,
    grid: UnitGrid,
    seen_stamp: u32,
    visits: Vec<Visit>,
}

impl WorldGrid {
    fn alloc_unit(&mut self, parts: Vec<Ref>, root: Ref, anchored: u32) -> u32 {
        let visit = Visit::new(&parts);
        let u = Unit {
            parts,
            root,
            root_stale: false,
            unsorted: true,
            place: Place::Waits,
            at: usize::MAX,
            anchored,
            moved: false,
            boxes: Vec::new(),
        };
        if let Some(id) = self.free_units.pop() {
            self.units[id as usize] = Some(u);
            self.visits[id as usize] = visit;
            id
        } else {
            let id = self.units.len() as u32;
            self.units.push(Some(u));
            self.visits.push(visit);
            id
        }
    }

    fn free_unit(&mut self, id: u32) -> Option<Unit> {
        let unit = self.units[id as usize].take()?;
        self.visits[id as usize].single = Ref::none();
        self.free_units.push(id);
        Some(unit)
    }

    fn push_to(&mut self, unit: u32, is_wait: bool) {
        let list = if is_wait { &mut self.wait } else { &mut self.loose };
        let at = list.len();
        list.push(unit);
        if let Some(u) = self.units[unit as usize].as_mut() {
            u.at = at;
        }
    }

    fn take_from(&mut self, unit: u32, is_wait: bool) {
        let Some(at) = self.units[unit as usize].as_ref().map(|u| u.at) else { return };
        let list = if is_wait { &mut self.wait } else { &mut self.loose };
        if list.get(at) != Some(&unit) {
            return;
        }
        list.swap_remove(at);
        if let Some(&moved) = list.get(at) {
            if let Some(mu) = self.units[moved as usize].as_mut() {
                mu.at = at;
            }
        }
        if let Some(u) = self.units[unit as usize].as_mut() {
            u.at = usize::MAX;
        }
    }

    fn take_unit(&mut self, unit: u32) {
        let Some(place) = self.units[unit as usize].as_ref().map(|u| u.place) else { return };
        match place {
            Place::Filed(f) => self.grid.unfile(unit, &f),
            Place::Loose => self.take_from(unit, false),
            Place::Waits => self.take_from(unit, true),
        }
    }

    fn set_place(&mut self, unit: u32, place: Place, fresh: bool) {
        let Some(old) = self.units[unit as usize].as_ref().map(|u| u.place) else { return };
        if !fresh && old == place {
            return;
        }
        match (old, place) {
            (Place::Filed(a), Place::Filed(b)) if !fresh && a.level == b.level && a.list == b.list && a.off == b.off => {
                self.grid.move_cells(unit, &a, &b);
            }
            _ => {
                if !fresh {
                    match old {
                        Place::Filed(f) => self.grid.unfile(unit, &f),
                        Place::Loose => self.take_from(unit, false),
                        Place::Waits => self.take_from(unit, true),
                    }
                }
                match place {
                    Place::Filed(f) => self.grid.file(unit, &f),
                    Place::Loose => self.push_to(unit, false),
                    Place::Waits => self.push_to(unit, true),
                }
            }
        }
        if let Some(u) = self.units[unit as usize].as_mut() {
            u.place = place;
            if place == Place::Waits {
                u.boxes.clear();
            }
        }
    }

    fn requeue(&mut self, unit: u32) {
        let Some(u) = self.units[unit as usize].as_ref() else { return };
        self.visits[unit as usize] = Visit::new(&u.parts);
        if u.place == Place::Waits {
            return;
        }
        self.take_unit(unit);
        self.set_place(unit, Place::Waits, true);
    }

    fn mark_moved(&mut self, unit: u32, part: Ref, read: Option<&ReadPart>) {
        let Some(u) = self.units[unit as usize].as_mut() else { return };
        if !u.boxes.is_empty() {
            let new = read.and_then(|p| filed_box(&p.xf, p.size).map(|(lo, hi)| PartBox { part, lo, hi, anchored: p.anchored, off: p.off }));
            match (new, u.boxes.iter_mut().find(|b| b.part == part)) {
                (Some(new), Some(held)) => *held = new,
                _ => u.boxes.clear(),
            }
        }
        if !u.moved {
            u.moved = true;
            self.moved.push(unit);
        }
    }

    /// Files each marked unit where its parts are now (a waiting one is
    /// filed when it is taken in, one that went or joined another is gone).
    fn refile_moved(&mut self, d: &Document) {
        if self.moved.is_empty() {
            return;
        }
        let mut moved = std::mem::take(&mut self.moved);
        roblox_editor_core::bench::add("grid_refiled", 0.0, moved.len() as u64);
        for &unit in &moved {
            let Some(u) = self.units[unit as usize].as_mut() else { continue };
            if !std::mem::take(&mut u.moved) || u.place == Place::Waits {
                continue;
            }
            // (Parts shown elsewhere than their CFrame says leave no change mark.)
            if !d.visual_part_cframes.is_empty() || u.parts.len() > MAX_REMEMBERED {
                u.boxes.clear();
            } else if u.boxes.len() != u.parts.len() {
                u.boxes.clear();
                read_boxes(d, &u.parts, &mut u.boxes);
            }
            let place = if u.boxes.is_empty() { unit_place(d, &u.parts) } else { place_of_boxes(&u.boxes) };
            debug_assert!(place == unit_place(d, &u.parts), "{unit} moved on after it was read");
            self.set_place(unit, place, false);
        }
        moved.clear();
        self.moved = moved;
    }

    fn next_stamp(&mut self) -> u32 {
        self.seen_stamp = self.seen_stamp.wrapping_add(1);
        if self.seen_stamp == 0 {
            for row in &mut self.visits {
                row.stamp = 0;
            }
            self.seen_stamp = 1;
        }
        self.seen_stamp
    }
}

#[derive(Default)]
pub struct SpatialGrid {
    doc_id: u64,
    serial_seq: u64,
    named_seq: u64,
    part_serial: FxHashMap<Ref, u64>,
    joint_named: FxHashMap<(Ref, Ref), u64>,
    active_links: FxHashMap<Ref, (Ref, Ref, Ref)>,
    part_links: FxHashMap<Ref, Vec<(Ref, Ref)>>,
    worlds: FxHashMap<Ref, WorldGrid>,
    holder: FxHashMap<Ref, Ref>,
    walk: Walk,
}

/// The traversal order is observable in tied hits. Keep the same order while
/// reusing the traversal buffers across the many short rays in a frame.
#[derive(Default)]
struct Walk {
    roots: Vec<Key>,
    stack: Vec<(u8, Key)>,
    units: Vec<u32>,
}

#[inline]
fn is_base_part(class: &str) -> bool {
    class != "Terrain" && doc::is_a(class, "BasePart")
}

#[inline]
pub fn is_rigid_joint_class(class: &str) -> bool {
    matches!(
        class,
        "WeldConstraint"
            | "Weld"
            | "Snap"
            | "ManualWeld"
            | "Glue"
            | "Motor"
            | "Motor6D"
            | "Rotate"
            | "RotateP"
            | "RotateV"
    )
}

/// `read` of a property, in place when the part stores it: a moving body has
/// several of these read for each of its parts, each time it is filed.
#[inline]
fn stored<T>(d: &Document, r: Ref, key: Ustr, read: impl Fn(&Variant) -> Option<T>) -> Option<T> {
    match d.dom.get_by_ref(r).and_then(|i| i.properties.get(&key)) {
        Some(v) => read(v),
        None => read(&d.prop_key(r, key)?),
    }
}

#[inline]
fn flag(d: &Document, r: Ref, key: Ustr) -> Option<bool> {
    stored(d, r, key, |v| if let Variant::Bool(on) = v { Some(*on) } else { None })
}

#[inline]
fn is_anchored(d: &Document, r: Ref) -> bool {
    flag(d, r, ukey!("Anchored")) == Some(true)
}

fn count_anchored(d: &Document, parts: &[Ref]) -> u32 {
    parts.iter().filter(|&&p| is_anchored(d, p)).count() as u32
}

#[inline]
fn is_off(d: &Document, r: Ref) -> bool {
    flag(d, r, ukey!("CanCollide")) == Some(false) && flag(d, r, ukey!("CanTouch")) == Some(false)
}

fn part_filed_box(d: &Document, r: Ref) -> Option<(Vec3, Vec3)> {
    let xf: Xform = roblox_editor_render::scene::xform_of(d, r)?;
    let size = stored(d, r, ukey!("Size"), |v| if let Variant::Vector3(v) = v { Some(Vec3::new(v.x, v.y, v.z)) } else { None })
        .unwrap_or(Vec3::ONE);
    filed_box(&xf, size)
}

fn filed_box(xf: &Xform, size: Vec3) -> Option<(Vec3, Vec3)> {
    let own = size.abs() * 0.5 + Vec3::splat(MARGIN);
    let m = xf.rot;
    let half = m.x_axis.abs() * own.x + m.y_axis.abs() * own.y + m.z_axis.abs() * own.z;
    let lo = xf.pos - half;
    let hi = xf.pos + half;
    (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
}

fn unit_place(d: &Document, parts: &[Ref]) -> Place {
    let mut bounds: Option<(Vec3, Vec3)> = None;
    let mut anchored = false;
    let mut all_off = true;
    for &p in parts {
        let Some((lo, hi)) = part_filed_box(d, p) else {
            return Place::Loose;
        };
        bounds = Some(match bounds {
            Some((blo, bhi)) => (blo.min(lo), bhi.max(hi)),
            None => (lo, hi),
        });
        anchored = anchored || is_anchored(d, p);
        all_off = all_off && is_off(d, p);
    }
    place_of(bounds, anchored, all_off)
}

/// What `unit_place` reads of each part. Left empty when one has no box.
fn read_boxes(d: &Document, parts: &[Ref], boxes: &mut Vec<PartBox>) {
    for &part in parts {
        let Some((lo, hi)) = part_filed_box(d, part) else {
            boxes.clear();
            return;
        };
        boxes.push(PartBox { part, lo, hi, anchored: is_anchored(d, part), off: is_off(d, part) });
    }
}

fn place_of_boxes(boxes: &[PartBox]) -> Place {
    let bounds = boxes.iter().map(|b| (b.lo, b.hi)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    place_of(bounds, boxes.iter().any(|b| b.anchored), boxes.iter().all(|b| b.off))
}

fn place_of(bounds: Option<(Vec3, Vec3)>, anchored: bool, off: bool) -> Place {
    let list = if anchored { ANCHORED } else { UNANCHORED };
    match bounds.and_then(|(lo, hi)| UnitGrid::filing_of_box(lo, hi, list, off)) {
        Some(f) => Place::Filed(f),
        None => Place::Loose,
    }
}

/// The names of the parts whose remembered box, or whose unit's place, is not
/// what reading them anew gives, just after a query; and how many boxes are
/// remembered.
pub fn misfiled(lua: &Lua) -> (Vec<String>, usize) {
    let (mut wrong, mut held, mut fresh) = (Vec::new(), 0, Vec::new());
    let (sg, world) = (lua.app_data_ref::<SpatialGrid>(), lua.app_data_ref::<crate::runtime::World>());
    let (Some(sg), Some(d)) = (sg, world.as_ref().map(|w| w.d())) else { return (wrong, held) };
    if sg.doc_id != d.id {
        return (vec!["another document".into()], held);
    }
    let name = |r| d.dom.get_by_ref(r).map_or_else(|| "(gone)".into(), |i| i.name.clone());
    for u in sg.worlds.values().flat_map(|wg| wg.units.iter().flatten()) {
        if u.place == Place::Waits || u.moved {
            continue; // (read when it is next asked for)
        }
        if u.anchored != count_anchored(d, &u.parts) {
            wrong.push(format!("the count of {}", name(u.root)));
        }
        if u.place != unit_place(d, &u.parts) {
            wrong.push(format!("the unit of {}", name(u.root)));
        }
        held += u.boxes.len();
        fresh.clear();
        read_boxes(d, &u.parts, &mut fresh);
        wrong.extend(u.boxes.iter().filter(|b| !fresh.contains(b)).map(|b| name(b.part)));
    }
    (wrong, held)
}

/// Nearest `WorldRoot` (`Workspace` or `WorldModel`) at or above `cur`.
/// For `JointsService` (or descendants of it), returns `Workspace`.
pub fn world_root_of_parent(d: &Document, mut cur: Ref) -> Option<Ref> {
    let root = d.dom.root_ref();
    let ws = d.workspace();
    while !cur.is_none() {
        let inst = d.dom.get_by_ref(cur)?;
        let c = inst.class.as_str();
        if c == "Workspace" {
            return Some(cur);
        }
        if c == "WorldModel" {
            if d.is_ancestor(root, cur) {
                return Some(cur);
            }
            return None;
        }
        if c == "JointsService" {
            return ws;
        }
        cur = inst.parent();
    }
    None
}

/// Nearest `WorldRoot` (`Workspace` or `WorldModel`) owning `r`, or `None` if outside.
pub fn world_root_of(d: &Document, r: Ref) -> Option<Ref> {
    let parent = d.dom.get_by_ref(r)?.parent();
    world_root_of_parent(d, parent)
}

/// Returns `(world_root, p0, p1)` if `joint` is an active rigid joint whose joint and both
/// parts live in the same `WorldRoot`.
pub fn active_rigid_link(d: &Document, joint: Ref) -> Option<(Ref, Ref, Ref)> {
    let inst = d.dom.get_by_ref(joint)?;
    let class = inst.class.as_str();
    if !is_rigid_joint_class(class) {
        return None;
    }
    if matches!(d.prop(joint, "Enabled"), Some(Variant::Bool(false))) {
        return None;
    }
    let jwr = world_root_of(d, joint)?;
    let p0 = match d.prop(joint, "Part0") {
        Some(Variant::Ref(r)) if !r.is_none() && d.exists(r) => r,
        _ => return None,
    };
    let p1 = match d.prop(joint, "Part1") {
        Some(Variant::Ref(r)) if !r.is_none() && d.exists(r) => r,
        _ => return None,
    };
    if p0 == p1 {
        return None;
    }
    if !d.class_of(p0).is_some_and(|c| is_base_part(&c)) || !d.class_of(p1).is_some_and(|c| is_base_part(&c)) {
        return None;
    }
    if world_root_of(d, p0) != Some(jwr) || world_root_of(d, p1) != Some(jwr) {
        return None;
    }
    Some((jwr, p0, p1))
}

fn root_key(d: &Document, r: Ref, serials: &FxHashMap<Ref, u64>) -> (bool, bool, i32, f32, u64) {
    let anc = is_anchored(d, r);
    let non_massless = !matches!(d.prop(r, "Massless"), Some(Variant::Bool(true)));
    let rp = roblox_editor_render::scene::f32_of(d.prop(r, "RootPriority")).unwrap_or(0.0) as i32;
    let weight = roblox_editor_physics::physics::root_weight(d, r);
    let ser = serials.get(&r).copied().unwrap_or(0);
    (anc, non_massless, rp, weight, ser)
}

fn root_better(d: &Document, a: Ref, b: Ref, serials: &FxHashMap<Ref, u64>) -> bool {
    let ka = root_key(d, a, serials);
    let kb = root_key(d, b, serials);
    if (ka.0, ka.1, ka.2) != (kb.0, kb.1, kb.2) {
        return (ka.0, ka.1, ka.2) > (kb.0, kb.1, kb.2);
    }
    if (ka.3 - kb.3).abs() > 1e-6 {
        return ka.3 > kb.3;
    }
    ka.4 > kb.4
}

fn pick_best_root(d: &Document, parts: &[Ref], serials: &FxHashMap<Ref, u64>) -> Ref {
    let mut best = parts[0];
    for &p in &parts[1..] {
        if root_better(d, p, best, serials) {
            best = p;
        }
    }
    best
}

/// A moved subtree's parts in taken-up order (the moved root first if it is a
/// BasePart, then descendants post-order), and each rigid joint met on the
/// way with how many parts came in before it: a link joins when the last of
/// its joint and its parts comes in (REE grid_assemblies A1: a weld after its
/// parts in their Model joins once all five wait; Z1: two welds after their
/// part join in child order).
fn collect_taken_up(d: &Document, r: Ref, parts: &mut Vec<Ref>, joints: &mut Vec<(Ref, usize)>) {
    let Some(inst) = d.dom.get_by_ref(r) else { return };
    let c = inst.class.as_str();
    if c == "WorldModel" || c == "Terrain" {
        return;
    }
    if is_base_part(c) {
        parts.push(r);
    } else if is_rigid_joint_class(c) {
        joints.push((r, 0));
    }
    for &child in inst.children() {
        visit_taken_up(d, child, parts, joints);
    }
}

fn visit_taken_up(d: &Document, r: Ref, parts: &mut Vec<Ref>, joints: &mut Vec<(Ref, usize)>) {
    let Some(inst) = d.dom.get_by_ref(r) else { return };
    let c = inst.class.as_str();
    if c == "WorldModel" || c == "Terrain" {
        return;
    }
    for &child in inst.children() {
        visit_taken_up(d, child, parts, joints);
    }
    if is_base_part(c) {
        parts.push(r);
    } else if is_rigid_joint_class(c) {
        joints.push((r, parts.len()));
    }
}

fn visit_post_order_parts(d: &Document, r: Ref, out: &mut Vec<Ref>) {
    let Some(inst) = d.dom.get_by_ref(r) else { return };
    let c = inst.class.as_str();
    if c == "WorldModel" || c == "Terrain" {
        return;
    }
    for &child in inst.children() {
        visit_post_order_parts(d, child, out);
    }
    if is_base_part(c) {
        out.push(r);
    }
}

fn collect_subtree_joints(d: &Document, r: Ref, out: &mut Vec<Ref>) {
    let mut stack = vec![r];
    while let Some(cur) = stack.pop() {
        let Some(inst) = d.dom.get_by_ref(cur) else { continue };
        let c = inst.class.as_str();
        if is_rigid_joint_class(c) {
            out.push(cur);
        }
        for &ch in inst.children().iter().rev() {
            stack.push(ch);
        }
    }
}

impl SpatialGrid {
    fn reset_if_doc_changed(&mut self, doc_id: u64) {
        if self.doc_id != doc_id {
            *self = Self::default();
            self.doc_id = doc_id;
        }
    }

    fn ensure_serial(&mut self, r: Ref, hint: Option<u64>) -> u64 {
        *self.part_serial.entry(r).or_insert_with(|| {
            if let Some(h) = hint {
                self.serial_seq = self.serial_seq.max(h);
                h
            } else {
                self.serial_seq += 1;
                self.serial_seq
            }
        })
    }

    fn bump_named(&mut self, joint: Ref, part: Ref) {
        self.named_seq += 1;
        self.joint_named.insert((joint, part), self.named_seq);
    }

    fn named_at(&self, joint: Ref, part: Ref) -> u64 {
        self.joint_named.get(&(joint, part)).copied().unwrap_or(0)
    }

    fn register_link(&mut self, joint: Ref, wr: Ref, p0: Ref, p1: Ref) {
        if self.active_links.insert(joint, (wr, p0, p1)).is_some() {
            return;
        }
        self.part_links.entry(p0).or_default().push((joint, p1));
        self.part_links.entry(p1).or_default().push((joint, p0));
    }

    fn unregister_link(&mut self, joint: Ref) -> Option<(Ref, Ref, Ref)> {
        let (wr, p0, p1) = self.active_links.remove(&joint)?;
        if let Some(v) = self.part_links.get_mut(&p0) {
            v.retain(|&(j, _)| j != joint);
            if v.is_empty() {
                self.part_links.remove(&p0);
            }
        }
        if let Some(v) = self.part_links.get_mut(&p1) {
            v.retain(|&(j, _)| j != joint);
            if v.is_empty() {
                self.part_links.remove(&p1);
            }
        }
        Some((wr, p0, p1))
    }

    fn pair_linked(&self, a: Ref, b: Ref) -> bool {
        self.part_links
            .get(&a)
            .is_some_and(|v| v.iter().any(|&(_, other)| other == b))
    }

    fn ensure_world(&mut self, d: &Document, root: Ref) {
        self.reset_if_doc_changed(d.id);
        if self.worlds.contains_key(&root) {
            return;
        }
        let mut wg = WorldGrid::default();
        let mut parts = Vec::new();
        if let Some(inst) = d.dom.get_by_ref(root) {
            for &ch in inst.children() {
                visit_post_order_parts(d, ch, &mut parts);
            }
        }
        let mut joints = Vec::new();
        collect_subtree_joints(d, root, &mut joints);
        if d.workspace() == Some(root) {
            if let Some(js) = d.find_child(d.dom.root_ref(), "JointsService") {
                collect_subtree_joints(d, js, &mut joints);
            }
        }
        for j in joints {
            if let Some((jwr, p0, p1)) = active_rigid_link(d, j) {
                if jwr == root {
                    self.joint_named.entry((j, p0)).or_insert_with(|| {
                        self.named_seq += 1;
                        self.named_seq
                    });
                    self.joint_named.entry((j, p1)).or_insert_with(|| {
                        self.named_seq += 1;
                        self.named_seq
                    });
                    self.register_link(j, root, p0, p1);
                }
            }
        }
        for &p in &parts {
            self.ensure_serial(p, None);
            self.holder.insert(p, root);
        }
        let mut by_root: Vec<(Ref, Vec<Ref>)> = Vec::new();
        let mut root_idx: FxHashMap<Ref, usize> = FxHashMap::default();
        world_part::with_graph(d, |g| {
            for &p in &parts {
                let r = g.root(d, p);
                let idx = *root_idx.entry(r).or_insert_with(|| {
                    by_root.push((r, Vec::new()));
                    by_root.len() - 1
                });
                by_root[idx].1.push(p);
            }
        });
        for (aroot, mut members) in by_root {
            if members.len() == 2 && members[1] == aroot {
                members.swap(0, 1);
            } else if members.len() >= 3 {
                members.sort_by_key(|p| self.part_serial.get(p).copied().unwrap_or(0));
            }
            let anc = members.iter().filter(|&&p| is_anchored(d, p)).count() as u32;
            let place = unit_place(d, &members);
            let uid = wg.alloc_unit(members.clone(), aroot, anc);
            if let Some(u) = wg.units[uid as usize].as_mut() {
                u.unsorted = false;
            }
            for &p in &members {
                wg.unit_of.insert(p, uid);
            }
            wg.set_place(uid, place, true);
        }
        self.worlds.insert(root, wg);
    }

    /// Queue a single entering part for the next query or physics step.
    fn queue_part(&mut self, lua: &Lua, d: &Document, root: Ref, part: Ref) {
        let hint = lua.app_data_ref::<crate::runtime::Cache>().and_then(|c| c.slot_of(part));
        self.ensure_serial(part, hint);
        self.holder.insert(part, root);
        let wg = self.worlds.get_mut(&root).expect("entering an initialized grid");
        let uid = wg.alloc_unit(vec![part], part, u32::from(is_anchored(d, part)));
        wg.unit_of.insert(part, uid);
        wg.set_place(uid, Place::Waits, true);
    }

    fn ready_unit(&mut self, d: &Document, root: Ref, uid: u32) {
        let Some(wg) = self.worlds.get_mut(&root) else { return };
        let Some(u) = wg.units.get_mut(uid as usize).and_then(|x| x.as_mut()) else { return };
        u.ready(d, &self.part_serial);
    }

    fn root_of_unit(&mut self, d: &Document, root: Ref, uid: u32) -> Option<Ref> {
        let stale = self
            .worlds
            .get(&root)?
            .units
            .get(uid as usize)?
            .as_ref()?
            .root_stale;
        if stale {
            let parts = self.worlds.get(&root)?.units[uid as usize].as_ref()?.parts.clone();
            let nr = pick_best_root(d, &parts, &self.part_serial);
            if let Some(u) = self.worlds.get_mut(&root)?.units[uid as usize].as_mut() {
                u.root = nr;
                u.root_stale = false;
            }
        }
        Some(self.worlds.get(&root)?.units[uid as usize].as_ref()?.root)
    }

    fn join_units(&mut self, d: &Document, root: Ref, a: u32, b: u32) -> u32 {
        if a == b {
            return a;
        }
        let Some(ra) = self.root_of_unit(d, root, a) else { return a };
        let Some(rb) = self.root_of_unit(d, root, b) else { return a };
        let (survivor, absorbed) = if root_better(d, rb, ra, &self.part_serial) {
            (b, a)
        } else {
            (a, b)
        };
        let Some(wg) = self.worlds.get_mut(&root) else { return survivor };
        wg.take_unit(absorbed);
        let Some(abs_u) = wg.free_unit(absorbed) else { return survivor };
        for &p in &abs_u.parts {
            wg.unit_of.insert(p, survivor);
        }
        if let Some(su) = wg.units[survivor as usize].as_mut() {
            su.parts.extend(abs_u.parts);
            su.anchored += abs_u.anchored;
            su.unsorted = true;
        }
        wg.requeue(survivor);
        survivor
    }

    /// `r` of the unit was anchored or released: its count, its root, the list it
    /// is filed in and the parts it is one unit with.
    fn anchored_changed(&mut self, d: &Document, root: Ref, uid: u32, r: Ref) {
        let Some(u) = self.worlds.get_mut(&root).and_then(|wg| wg.units[uid as usize].as_mut()) else { return };
        let (several, place) = (u.parts.len() > 1, u.place);
        let now = is_anchored(d, r);
        let old_anc = std::mem::replace(&mut u.anchored, count_anchored(d, &u.parts));
        if now && old_anc == 0 {
            u.root = r;
            u.root_stale = false;
            u.unsorted = true;
        } else if !is_anchored(d, u.root) {
            u.root_stale = true;
            u.unsorted = true;
        }
        let new_list = if u.anchored > 0 { ANCHORED } else { UNANCHORED };
        if let Place::Filed(f) = place {
            if f.list != new_list {
                self.ready_unit(d, root, uid);
                let parts = self.worlds[&root].units[uid as usize].as_ref().unwrap().parts.clone();
                let np = unit_place(d, &parts);
                if let Some(wg) = self.worlds.get_mut(&root) {
                    wg.set_place(uid, np, false);
                }
            }
        }
        if several || self.part_links.contains_key(&r) {
            self.regroup_parts(d, root, &[r]);
        }
    }

    fn regroup_parts(&mut self, d: &Document, root: Ref, seed_parts: &[Ref]) {
        let mut comp_parts: Vec<Ref> = Vec::new();
        let mut visited: FxHashSet<Ref> = FxHashSet::default();
        let mut stack: Vec<Ref> = seed_parts.to_vec();
        while let Some(p) = stack.pop() {
            if !visited.insert(p) {
                continue;
            }
            if self.holder.get(&p) != Some(&root) {
                continue;
            }
            comp_parts.push(p);
            if let Some(links) = self.part_links.get(&p) {
                for &(_, other) in links {
                    if !visited.contains(&other) {
                        stack.push(other);
                    }
                }
            }
        }
        if comp_parts.is_empty() {
            return;
        }
        let mut by_root: FxHashMap<Ref, Vec<Ref>> = FxHashMap::default();
        let mut root_order: Vec<Ref> = Vec::new();
        world_part::with_graph(d, |g| {
            for &p in &comp_parts {
                let r = g.root(d, p);
                if !by_root.contains_key(&r) {
                    root_order.push(r);
                }
                by_root.entry(r).or_default().push(p);
            }
        });
        let Some(wg) = self.worlds.get(&root) else { return };
        let mut already_ok = true;
        for &ar in &root_order {
            let group = &by_root[&ar];
            let Some(&uid) = wg.unit_of.get(&group[0]) else {
                already_ok = false;
                break;
            };
            let Some(u) = wg.units[uid as usize].as_ref() else {
                already_ok = false;
                break;
            };
            if u.parts.len() != group.len() || !group.iter().all(|p| wg.unit_of.get(p) == Some(&uid)) {
                already_ok = false;
                break;
            }
        }
        if already_ok {
            return;
        }
        let mut old_units: FxHashSet<u32> = FxHashSet::default();
        if let Some(wg) = self.worlds.get(&root) {
            for &p in &comp_parts {
                if let Some(&uid) = wg.unit_of.get(&p) {
                    old_units.insert(uid);
                }
            }
        }
        let mut kept_for_root: FxHashMap<Ref, u32> = FxHashMap::default();
        for &ar in &root_order {
            if let Some(&uid) = self.worlds.get(&root).and_then(|wg| wg.unit_of.get(&ar)) {
                if old_units.contains(&uid) && !kept_for_root.values().any(|&k| k == uid) {
                    kept_for_root.insert(ar, uid);
                }
            }
        }
        let Some(wg) = self.worlds.get_mut(&root) else { return };
        for uid in &old_units {
            if !kept_for_root.values().any(|&k| k == *uid) {
                wg.take_unit(*uid);
                drop(wg.free_unit(*uid));
            }
        }
        // The units kept for their roots go first, then the new ones (REE
        // grid_assemblies N3 "v-anchored x,A,v,u").
        root_order.sort_by_key(|ar| !kept_for_root.contains_key(ar));
        for ar in root_order {
            let group = by_root.remove(&ar).unwrap_or_default();
            let anc = group.iter().filter(|&&p| is_anchored(d, p)).count() as u32;
            if let Some(&uid) = kept_for_root.get(&ar) {
                for &p in &group {
                    wg.unit_of.insert(p, uid);
                }
                if let Some(u) = wg.units[uid as usize].as_mut() {
                    u.parts = group;
                    u.root = ar;
                    u.root_stale = false;
                    u.unsorted = true;
                    u.anchored = anc;
                }
                wg.requeue(uid);
            } else {
                let uid = wg.alloc_unit(group.clone(), ar, anc);
                for &p in &group {
                    wg.unit_of.insert(p, uid);
                }
                wg.set_place(uid, Place::Waits, true);
            }
        }
    }

    /// A link coming in: it joins its parts once both are in `root` too.
    fn enter_link(&mut self, d: &Document, root: Ref, joint: Ref, p0: Ref, p1: Ref) {
        if !self.active_links.contains_key(&joint)
            && self.holder.get(&p0) == Some(&root)
            && self.holder.get(&p1) == Some(&root)
        {
            self.register_link(joint, root, p0, p1);
            self.join_parts(d, root, p0, p1);
        }
    }

    fn join_parts(&mut self, d: &Document, root: Ref, first: Ref, second: Ref) {
        if self.holder.get(&first) != Some(&root) || self.holder.get(&second) != Some(&root) {
            return;
        }
        let Some((ua, ub)) = self
            .worlds
            .get(&root)
            .and_then(|wg| Some((*wg.unit_of.get(&first)?, *wg.unit_of.get(&second)?)))
        else {
            return;
        };
        if ua == ub {
            return;
        }
        let (fa, fb) = {
            let wg = &self.worlds[&root];
            (
                wg.units[ua as usize].as_ref().is_some_and(|u| u.anchored > 0),
                wg.units[ub as usize].as_ref().is_some_and(|u| u.anchored > 0),
            )
        };
        if fa && fb {
            if !(is_anchored(d, first) && is_anchored(d, second)) {
                self.regroup_parts(d, root, &[first, second]);
            }
            return;
        }
        if fa != fb {
            let (free_u, held_u) = if fa { (ub, ua) } else { (ua, ub) };
            let held_root = self.root_of_unit(d, root, held_u);
            let free_parts = self.worlds[&root].units[free_u as usize]
                .as_ref()
                .map(|u| u.parts.clone())
                .unwrap_or_default();
            let same_root = held_root.is_some_and(|hr| {
                world_part::with_graph(d, |g| free_parts.iter().all(|&p| g.root(d, p) == hr))
            });
            if !same_root {
                self.regroup_parts(d, root, &[first, second]);
                return;
            }
        }
        self.join_units(d, root, ua, ub);
    }

    /// `split_unit` where one link between `a` and `b` went and no part is anchored: only the
    /// smaller side is walked. False, with nothing changed: it isn't that simple.
    fn split_in_two(&mut self, d: &Document, root: Ref, uid: u32, old_root: Ref, (a, b): (Ref, Ref)) -> bool {
        let Some(wg) = self.worlds.get_mut(&root) else { return false };
        if [a, b, old_root].iter().any(|p| wg.unit_of.get(p) != Some(&uid)) {
            return false;
        }
        let Some(u) = wg.units[uid as usize].as_mut().filter(|u| u.anchored == 0 && u.parts.len() > 1) else { return false };
        let links = &self.part_links;
        let Some(side) = world_part::smaller_side(a, b, |p, i| Some(links.get(&p)?.get(i)?.1)) else { return true };
        let kept = side.contains(&old_root);
        let (stays, piece): (Vec<Ref>, Vec<Ref>) = u.parts.iter().partition(|p| side.contains(*p) == kept);
        // (The best of all is the best of its side too.)
        u.parts = stays;
        u.root = old_root;
        u.root_stale = false;
        u.unsorted = true;
        wg.requeue(uid);
        let new_root = pick_best_root(d, &piece, &self.part_serial);
        let new_uid = wg.alloc_unit(piece.clone(), new_root, 0);
        for p in piece {
            wg.unit_of.insert(p, new_uid);
        }
        wg.set_place(new_uid, Place::Waits, true);
        true
    }

    fn split_unit(&mut self, d: &Document, root: Ref, uid: u32, old_root: Ref, seeds: &[Ref], lost_part: bool) {
        let Some(parts) = self
            .worlds
            .get(&root)
            .and_then(|wg| wg.units.get(uid as usize))
            .and_then(|u| u.as_ref())
            .map(|u| u.parts.clone())
        else {
            return;
        };
        if parts.is_empty() {
            return;
        }
        let in_unit: FxHashSet<Ref> = parts.iter().copied().collect();
        let mut comp_of: FxHashMap<Ref, usize> = FxHashMap::default();
        let mut comps: Vec<(usize, Vec<Ref>)> = Vec::new();
        let mut bfs = |start: Ref, seed_rank: usize, comp_of: &mut FxHashMap<Ref, usize>, comps: &mut Vec<(usize, Vec<Ref>)>| {
            if !in_unit.contains(&start) || comp_of.contains_key(&start) {
                return;
            }
            let cid = comps.len();
            let mut found = Vec::new();
            let mut q = vec![start];
            comp_of.insert(start, cid);
            while let Some(cur) = q.pop() {
                found.push(cur);
                if let Some(links) = self.part_links.get(&cur) {
                    for &(_, other) in links {
                        if in_unit.contains(&other) && !comp_of.contains_key(&other) {
                            comp_of.insert(other, cid);
                            q.push(other);
                        }
                    }
                }
            }
            comps.push((seed_rank, found));
        };
        for (idx, &s) in seeds.iter().enumerate() {
            bfs(s, idx, &mut comp_of, &mut comps);
        }
        for &p in &parts {
            bfs(p, usize::MAX, &mut comp_of, &mut comps);
        }
        if comps.len() <= 1 {
            if lost_part {
                if let Some(wg) = self.worlds.get_mut(&root) {
                    if let Some(u) = wg.units[uid as usize].as_mut() {
                        if !in_unit.contains(&old_root) {
                            u.root_stale = true;
                        }
                        u.unsorted = true;
                    }
                    wg.requeue(uid);
                }
            }
            return;
        }
        let kept_idx = if let Some(&cid) = comp_of.get(&old_root) {
            cid
        } else {
            seeds
                .iter()
                .find_map(|s| comp_of.get(s).copied())
                .unwrap_or(0)
        };
        let kept_parts = std::mem::take(&mut comps[kept_idx].1);
        comps.remove(kept_idx);
        comps.sort_by_key(|&(rank, _)| std::cmp::Reverse(rank));
        let kept_anc = kept_parts.iter().filter(|&&p| is_anchored(d, p)).count() as u32;
        let kept_root = pick_best_root(d, &kept_parts, &self.part_serial);
        let mut split_off: Vec<Ref> = Vec::new();
        if let Some(wg) = self.worlds.get_mut(&root) {
            if let Some(u) = wg.units[uid as usize].as_mut() {
                u.parts = kept_parts;
                u.root = kept_root;
                u.root_stale = false;
                u.unsorted = true;
                u.anchored = kept_anc;
            }
            wg.requeue(uid);
            for (_, piece) in comps {
                let panc = piece.iter().filter(|&&p| is_anchored(d, p)).count() as u32;
                let proot = pick_best_root(d, &piece, &self.part_serial);
                let new_uid = wg.alloc_unit(piece.clone(), proot, panc);
                for &p in &piece {
                    wg.unit_of.insert(p, new_uid);
                }
                wg.set_place(new_uid, Place::Waits, true);
                split_off.extend_from_slice(&piece);
            }
        }
        // The joins the split asks for: a piece still linked to a part of
        // another unit (one two anchored parts reach, now the other's) joins
        // it (REE grid_assemblies N1 "w2-ends x,B,A,u", N2 "x,A,B,u").
        let pairs: Vec<(Ref, Ref)> = split_off
            .iter()
            .flat_map(|&p| self.part_links.get(&p).into_iter().flatten().map(move |&(_, o)| (p, o)))
            .collect();
        for (p, o) in pairs {
            self.join_parts(d, root, p, o);
        }
    }

    fn take_in(&mut self, d: &Document, root: Ref) {
        let waiting: Vec<u32> = {
            let Some(wg) = self.worlds.get_mut(&root) else { return };
            if wg.wait.is_empty() {
                return;
            }
            std::mem::take(&mut wg.wait)
        };
        for uid in waiting {
            if let Some(wg) = self.worlds.get_mut(&root) {
                if let Some(u) = wg.units[uid as usize].as_mut() {
                    u.at = usize::MAX;
                }
            }
            self.ready_unit(d, root, uid);
            let parts = match self
                .worlds
                .get(&root)
                .and_then(|wg| wg.units[uid as usize].as_ref())
            {
                Some(u) => u.parts.clone(),
                None => continue,
            };
            let place = unit_place(d, &parts);
            if let Some(wg) = self.worlds.get_mut(&root) {
                wg.set_place(uid, place, true);
            }
        }
    }
}

/// Records creation serial for a newly created instance.
pub fn note_created(lua: &Lua, r: Ref) {
    if let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() {
        let hint = lua
            .app_data_ref::<crate::runtime::Cache>()
            .and_then(|c| c.slot_of(r));
        sg.ensure_serial(r, hint);
    }
}

/// A new replicated leaf cannot have existing client links. Only an already
/// built grid needs updating; otherwise `ensure_world` will see it in the tree.
pub(crate) fn on_streamed_leaf(lua: &Lua, d: &Document, part: Ref) {
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    if sg.doc_id != d.id || sg.worlds.is_empty() {
        return;
    }
    if let Some(root) = world_root_of(d, part).filter(|root| sg.worlds.contains_key(root)) {
        sg.queue_part(lua, d, root, part);
    }
}

/// Called from `set_parent_opts` right AFTER `d.reparent(r, new_parent)` and assembly pose.
pub fn on_reparent(
    lua: &Lua,
    d: &Document,
    r: Ref,
    old_root: Option<Ref>,
    new_root: Option<Ref>,
) {
    if old_root == new_root {
        return;
    }
    if lua.app_data_ref::<SpatialGrid>().is_none() {
        return;
    }
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    sg.reset_if_doc_changed(d.id);

    let mut moved_parts = Vec::new();
    let mut walked_joints = Vec::new();
    collect_taken_up(d, r, &mut moved_parts, &mut walked_joints);
    if !d.exists(r) && sg.holder.contains_key(&r) {
        // (Destroyed by the engine: there is no subtree left to walk.)
        moved_parts.push(r);
    }
    let mut moved_joints = Vec::new();
    collect_subtree_joints(d, r, &mut moved_joints);

    // 1. Handle parts & joints LEAVING `old_root`.
    if let Some(oroot) = old_root {
        if sg.worlds.contains_key(&oroot) {
            let leaving_set: FxHashSet<Ref> = moved_parts.iter().copied().collect();
            let mut split_units: Vec<(u32, Ref, Vec<Ref>, bool)> = Vec::new();
            // Each leaving part's neighbours, oldest named link first, read
            // before the joints leaving with it drop their links: the piece
            // across its oldest link keeps the unit (REE grid_assemblies H8,
            // a hub destroyed with its welds inside it: "a,x,c,b").
            let mut neighbors_of: FxHashMap<Ref, Vec<Ref>> = FxHashMap::default();
            for &p in &moved_parts {
                if sg.holder.get(&p) != Some(&oroot) {
                    continue;
                }
                if let Some(v) = sg.part_links.get(&p) {
                    let mut links: Vec<(Ref, u64)> = v.iter().map(|&(j, o)| (o, sg.named_at(j, p))).collect();
                    links.sort_by_key(|x| x.1);
                    neighbors_of.insert(p, links.into_iter().map(|x| x.0).collect());
                }
            }
            for &j in &moved_joints {
                if let Some((jwr, p0, p1)) = sg.unregister_link(j) {
                    if jwr == oroot && !leaving_set.contains(&p0) && !leaving_set.contains(&p1) {
                        if let Some(uid) = sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p0).copied()) {
                            if sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p1).copied()) == Some(uid)
                                && !sg.pair_linked(p0, p1)
                            {
                                let old_r = sg.root_of_unit(d, oroot, uid).unwrap_or(p0);
                                split_units.push((uid, old_r, vec![p0, p1], false));
                            }
                        }
                    }
                }
            }
            for &p in &moved_parts {
                if sg.holder.get(&p) != Some(&oroot) {
                    continue;
                }
                let links: Vec<Ref> = sg.part_links.get(&p).map(|v| v.iter().map(|&(j, _)| j).collect()).unwrap_or_default();
                let neighbors = neighbors_of.remove(&p).unwrap_or_default();
                for j in links {
                    sg.unregister_link(j);
                }
                let Some(uid) = sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p).copied()) else {
                    sg.holder.remove(&p);
                    continue;
                };
                let all_leaving = sg.worlds[&oroot].units[uid as usize]
                    .as_ref()
                    .is_some_and(|u| u.parts.iter().all(|mp| leaving_set.contains(mp)));
                if all_leaving {
                    let gone: Vec<Ref> = sg.worlds[&oroot].units[uid as usize]
                        .as_ref()
                        .map(|u| u.parts.clone())
                        .unwrap_or_default();
                    if let Some(wg) = sg.worlds.get_mut(&oroot) {
                        wg.take_unit(uid);
                        drop(wg.free_unit(uid));
                        for &gp in &gone {
                            wg.unit_of.remove(&gp);
                        }
                    }
                    for gp in gone {
                        sg.holder.remove(&gp);
                        if let Some(pl) = sg.part_links.remove(&gp) {
                            for (j, _) in pl {
                                sg.unregister_link(j);
                            }
                        }
                    }
                } else {
                    let old_r = sg.root_of_unit(d, oroot, uid).unwrap_or(p);
                    let was_anc = is_anchored(d, p);
                    if let Some(wg) = sg.worlds.get_mut(&oroot) {
                        wg.unit_of.remove(&p);
                        if let Some(u) = wg.units[uid as usize].as_mut() {
                            if let Some(pos) = u.parts.iter().position(|&x| x == p) {
                                u.parts.swap_remove(pos);
                            }
                            if was_anc {
                                u.anchored = u.anchored.saturating_sub(1);
                            }
                            if u.root == p {
                                u.root_stale = true;
                            }
                            u.unsorted = true;
                        }
                    }
                    sg.holder.remove(&p);
                    if let Some(entry) = split_units.iter_mut().find(|x| x.0 == uid) {
                        entry.2.extend(neighbors);
                        entry.3 = true;
                    } else {
                        split_units.push((uid, old_r, neighbors, true));
                    }
                }
            }
            if let [(uid, old_r, seeds, false)] = &split_units[..] {
                if let [a, b] = seeds[..] {
                    if sg.split_in_two(d, oroot, *uid, *old_r, (a, b)) {
                        split_units.clear();
                    }
                }
            }
            for (uid, old_r, seeds, lost) in split_units {
                sg.split_unit(d, oroot, uid, old_r, &seeds, lost);
            }
        }
    }

    // 2. Handle parts & joints ENTERING `new_root`.
    if let Some(nroot) = new_root {
        if !moved_parts.is_empty() || !moved_joints.is_empty() {
            sg.ensure_world(d, nroot);
            let mut newly_active: Vec<(Ref, Ref, Ref)> = Vec::new();
            let mut seen_j: FxHashSet<Ref> = FxHashSet::default();
            for &j in &moved_joints {
                if seen_j.insert(j) {
                    if let Some((jwr, p0, p1)) = active_rigid_link(d, j) {
                        if jwr == nroot && !sg.active_links.contains_key(&j) {
                            newly_active.push((j, p0, p1));
                        }
                    }
                }
            }
            if !moved_parts.is_empty() {
                world_part::with_graph(d, |g| {
                    for &p in &moved_parts {
                        for j in g.joints_of(p) {
                            if seen_j.insert(j) {
                                if let Some((jwr, p0, p1)) = active_rigid_link(d, j) {
                                    if jwr == nroot && !sg.active_links.contains_key(&j) {
                                        newly_active.push((j, p0, p1));
                                    }
                                }
                            }
                        }
                    }
                });
            }
            // A joint walked in the moved subtree comes in at its place in the
            // walk; any other is in already.
            let link_of: FxHashMap<Ref, (Ref, Ref)> =
                newly_active.iter().map(|&(j, p0, p1)| (j, (p0, p1))).collect();
            let walked_at: FxHashMap<Ref, usize> = walked_joints.iter().copied().collect();
            let mut next_joint = 0;
            for (i, &p) in moved_parts.iter().enumerate() {
                while let Some(&(j, at)) = walked_joints.get(next_joint) {
                    if at > i {
                        break;
                    }
                    next_joint += 1;
                    if let Some(&(p0, p1)) = link_of.get(&j) {
                        sg.enter_link(d, nroot, j, p0, p1);
                    }
                }
                if sg.holder.get(&p) == Some(&nroot) {
                    continue;
                }
                sg.queue_part(lua, d, nroot, p);
                let mut ready_links: Vec<(u64, Ref, Ref, Ref)> = Vec::new();
                for &(j, p0, p1) in &newly_active {
                    if sg.active_links.contains_key(&j) || walked_at.get(&j).is_some_and(|&at| at > i) {
                        continue;
                    }
                    if (p0 == p || p1 == p)
                        && sg.holder.get(&p0) == Some(&nroot)
                        && sg.holder.get(&p1) == Some(&nroot)
                    {
                        let named = sg.named_at(j, p);
                        ready_links.push((named, j, p0, p1));
                    }
                }
                ready_links.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, j, p0, p1) in ready_links {
                    sg.register_link(j, nroot, p0, p1);
                    sg.join_parts(d, nroot, p0, p1);
                }
            }
            for &(j, _) in &walked_joints[next_joint..] {
                if let Some(&(p0, p1)) = link_of.get(&j) {
                    sg.enter_link(d, nroot, j, p0, p1);
                }
            }
            for (j, p0, p1) in newly_active {
                sg.enter_link(d, nroot, j, p0, p1);
            }
        }
    }
}

/// Called from `store_prop_in_world` right AFTER storing `key` (and posing joints).
pub fn on_prop_written(lua: &Lua, d: &Document, r: Ref, name: &str) {
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    sg.reset_if_doc_changed(d.id);

    if matches!(name, "Part0" | "Part1" | "Enabled") {
        if d.class_of(r).is_some_and(|c| is_rigid_joint_class(&c)) {
            if matches!(name, "Part0" | "Part1") {
                if let Some(Variant::Ref(target)) = d.prop(r, name) {
                    if !target.is_none() {
                        sg.bump_named(r, target);
                    }
                }
            }
            let old_link = sg.active_links.get(&r).copied();
            let new_link = active_rigid_link(d, r);
            if old_link == new_link {
                return;
            }
            if let Some((owr, op0, op1)) = old_link {
                sg.unregister_link(r);
                if sg.worlds.contains_key(&owr) && !sg.pair_linked(op0, op1) {
                    let ua = sg.worlds.get(&owr).and_then(|wg| wg.unit_of.get(&op0).copied());
                    let ub = sg.worlds.get(&owr).and_then(|wg| wg.unit_of.get(&op1).copied());
                    if let (Some(ua), Some(ub)) = (ua, ub) {
                        if ua == ub {
                            let old_r = sg.root_of_unit(d, owr, ua).unwrap_or(op0);
                            if !sg.split_in_two(d, owr, ua, old_r, (op0, op1)) {
                                sg.split_unit(d, owr, ua, old_r, &[op0, op1], false);
                            }
                        }
                    }
                }
            }
            if let Some((nwr, np0, np1)) = new_link {
                if sg.worlds.contains_key(&nwr) {
                    sg.register_link(r, nwr, np0, np1);
                    sg.join_parts(d, nwr, np0, np1);
                }
            }
            return;
        }
    }

    if !matches!(
        name,
        "CFrame" | "Position" | "Orientation" | "Rotation" | "Size" | "Anchored" | "CanCollide" | "CanTouch" | "Massless" | "RootPriority" | "Name"
    ) {
        return;
    }
    let Some(&root) = sg.holder.get(&r) else { return };
    let Some(uid) = sg.worlds.get(&root).and_then(|wg| wg.unit_of.get(&r).copied()) else {
        return;
    };
    let (several, place) = match sg.worlds.get_mut(&root).and_then(|wg| wg.units[uid as usize].as_mut()) {
        Some(u) => {
            u.boxes.clear();
            (u.parts.len() > 1, u.place)
        }
        None => return,
    };

    match name {
        "Anchored" => sg.anchored_changed(d, root, uid, r),
        "Massless" | "RootPriority" | "Name" => {
            if several {
                if let Some(wg) = sg.worlds.get_mut(&root) {
                    if let Some(u) = wg.units[uid as usize].as_mut() {
                        u.root_stale = true;
                        u.unsorted = true;
                    }
                    wg.requeue(uid);
                }
            }
        }
        "Size" if several => {
            if let Some(wg) = sg.worlds.get_mut(&root) {
                if let Some(u) = wg.units[uid as usize].as_mut() {
                    u.root_stale = true;
                    u.unsorted = true;
                }
                wg.requeue(uid);
            }
        }
        _ => {
            if place != Place::Waits {
                let parts = sg.worlds[&root].units[uid as usize].as_ref().unwrap().parts.clone();
                let np = unit_place(d, &parts);
                if let Some(wg) = sg.worlds.get_mut(&root) {
                    wg.set_place(uid, np, false);
                }
            }
        }
    }
}

/// Instances whose place in the tree may have changed since the last call, by
/// the document's change marks (`query_parts`, before every query): a part that
/// is in another world than the grids hold it in goes there now.
pub fn note_placed(lua: &Lua, d: &Document, changed: &[Ref]) {
    let strays: Vec<(Ref, Option<Ref>, Option<Ref>)> = {
        let Some(sg) = lua.app_data_ref::<SpatialGrid>() else { return };
        if sg.doc_id != d.id || sg.worlds.is_empty() {
            return;
        }
        changed
            .iter()
            .filter_map(|&r| {
                let held = sg.holder.get(&r).copied();
                if held.is_none() && !d.dom.get_by_ref(r).is_some_and(|i| is_base_part(i.class.as_str())) {
                    return None;
                }
                // (A world without a grid yet reads the tree when it gets one.)
                let now = world_root_of(d, r).filter(|root| sg.worlds.contains_key(root));
                (held != now).then_some((r, held, now))
            })
            .collect()
    };
    for (r, held, now) in strays {
        on_reparent(lua, d, r, held, now);
    }
}

/// Parts whose place, size or collision changed since the last call, by the
/// document's change marks, each with what it is filed by if that was read:
/// whatever moved them, the next query files their units again.
pub fn note_moved(lua: &Lua, d: &Document, parts: &[(Ref, Option<ReadPart>)]) {
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    if sg.doc_id != d.id || sg.worlds.is_empty() {
        return;
    }
    let SpatialGrid { holder, worlds, .. } = &mut *sg;
    // (The world of the part before is most often this one's too.)
    let mut world: Option<&mut WorldGrid> = None;
    for &(r, ref read) in parts {
        let mut unit = world.as_ref().and_then(|wg| wg.unit_of.get(&r).copied());
        if unit.is_none() {
            world = holder.get(&r).and_then(|root| worlds.get_mut(root));
            unit = world.as_ref().and_then(|wg| wg.unit_of.get(&r).copied());
        }
        if let (Some(wg), Some(unit)) = (world.as_mut(), unit) {
            wg.mark_moved(unit, r, read.as_ref());
        }
    }
}

/// Parts whose Anchored changed, by the document's change marks: a unit that
/// still counts the ones it had, or has one let go as its root, takes them up.
/// (A script's write and a replicated one have done so, `on_prop_written`; not
/// one straight into the document.)
pub fn note_anchored(lua: &Lua, d: &Document, parts: &[Ref]) {
    if parts.is_empty() {
        return;
    }
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    if sg.doc_id != d.id {
        return;
    }
    let mut counted = FxHashSet::default();
    for &r in parts {
        let Some(&root) = sg.holder.get(&r) else { continue };
        let Some(wg) = sg.worlds.get(&root) else { continue };
        let Some(&uid) = wg.unit_of.get(&r) else { continue };
        if !counted.insert((root, uid)) {
            continue;
        }
        // (One released and another anchored since the last query: the count is the same.)
        let outdated = wg.units[uid as usize].as_ref().is_some_and(|u| {
            u.anchored != count_anchored(d, &u.parts) || u.anchored > 0 && !is_anchored(d, u.root)
        });
        if outdated {
            sg.anchored_changed(d, root, uid, r);
        }
    }
}

/// As `note_placed` and `note_moved` for every part: there are no change marks
/// to go by.
pub fn note_all(lua: &Lua, d: &Document) {
    let mut parts = Vec::new();
    {
        let Some(sg) = lua.app_data_ref::<SpatialGrid>() else { return };
        if sg.doc_id != d.id {
            return;
        }
        for &root in sg.worlds.keys() {
            for &child in d.dom.get_by_ref(root).map_or(&[][..], |i| i.children()) {
                visit_post_order_parts(d, child, &mut parts);
            }
        }
        parts.extend(sg.holder.keys());
    }
    note_placed(lua, d, &parts);
    note_anchored(lua, d, &parts);
    let parts: Vec<_> = parts.into_iter().map(|r| (r, None)).collect();
    note_moved(lua, d, &parts);
}

/// Clamps a query box `(center, half_extent)` to `center +- QUERY_CLAMP` on each axis.
#[inline]
pub fn clamp_query_box(center: Vec3, half_extent: Vec3) -> (Vec3, Vec3, bool) {
    let reach = half_extent.min(Vec3::splat(QUERY_CLAMP));
    let cut = half_extent.x > QUERY_CLAMP || half_extent.y > QUERY_CLAMP || half_extent.z > QUERY_CLAMP;
    (center - reach, center + reach, cut)
}

/// Takes waiting units into `root`'s grid and walks all units whose cells overlap `[lo, hi]`,
/// pushing their member parts into `out` in exact Roblox broadphase order.
pub fn walk_box_parts(
    lua: &Lua,
    d: &Document,
    root: Ref,
    lo: Vec3,
    hi: Vec3,
    anchored_first: bool,
    out: &mut Vec<Ref>,
) -> bool {
    UnitWalk::new(lua, d, root).visit_box(lo, hi, anchored_first, |parts, _| {
        out.extend_from_slice(parts);
        false
    })
}

/// One synchronous query against a single WorldRoot. The same walk can
/// cover several consecutive segments of one cast. Release the grid in
/// between so tied hits can look up the filed level of a part.
pub(crate) struct UnitWalk<'a> {
    lua: &'a Lua,
    doc: &'a Document,
    root: Ref,
    stamp: u32,
}

impl<'a> UnitWalk<'a> {
    pub(crate) fn new(lua: &'a Lua, doc: &'a Document, root: Ref) -> Self {
        Self { lua, doc, root, stamp: 0 }
    }

    /// The visitor returns true when a complete result has been found.
    /// The walk itself returns false only when the caller must scan.
    pub(crate) fn visit_box(
        &mut self,
        lo: Vec3,
        hi: Vec3,
        anchored_first: bool,
        mut visit: impl FnMut(&[Ref], &mut usize) -> bool,
    ) -> bool {
        let (lua, d, root) = (self.lua, self.doc, self.root);
        if !(lo.is_finite() && hi.is_finite()) {
            return false;
        }
        if lua.app_data_ref::<SpatialGrid>().is_none() {
            lua.set_app_data(SpatialGrid::default());
        }
        let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else {
            return false;
        };
        sg.ensure_world(d, root);
        if let Some(wg) = sg.worlds.get_mut(&root) {
            wg.refile_moved(d);
        }
        sg.take_in(d, root);
        // Borrow the world once for the whole walk. In a dense cell even one
        // ray can visit hundreds of units, with several visits to the same one.
        let SpatialGrid { worlds, part_serial, walk, .. } = &mut *sg;
        let Some(wg) = worlds.get_mut(&root) else { return false };
        if !wg.grid.walk_box(lo, hi, anchored_first, walk) {
            return false;
        }
        // Each candidate is tested against the whole cast. A loose unit or a
        // large roof can turn up in several consecutive segments. Visit it once
        // in first-encounter order, starting fresh after any intervening walk.
        if self.stamp == 0 || self.stamp != wg.seen_stamp {
            self.stamp = wg.next_stamp();
        }
        let stamp = self.stamp;
        for &uid in walk.units.iter().chain(&wg.loose) {
            let idx = uid as usize;
            let Some(row) = wg.visits.get_mut(idx) else { continue };
            if row.stamp == stamp {
                continue;
            }
            row.stamp = stamp;
            if row.single.is_some() {
                let parts = std::slice::from_ref(&row.single);
                debug_assert_eq!(wg.units[idx].as_ref().map(|u| u.parts.as_slice()), Some(parts));
                if visit(parts, &mut row.hint) { break; }
            } else if let Some(unit) = wg.units[idx].as_mut() {
                unit.ready(d, part_serial);
                if visit(&unit.parts, &mut row.hint) { break; }
            }
        }
        true
    }
}

/// The frame's step, as a client's physics step: each grid's top level
/// settles (`UnitGrid::top`), and waiting units are taken in (REE
/// mouse_index "target across, a frame later true").
pub fn take_in_all(lua: &Lua, d: &Document) {
    let Some(mut sg) = lua.app_data_mut::<SpatialGrid>() else { return };
    if sg.doc_id != d.id {
        return;
    }
    for wg in sg.worlds.values_mut() {
        wg.grid.settle_top();
    }
    if sg.worlds.values().all(|wg| wg.wait.is_empty()) {
        return;
    }
    let roots: Vec<Ref> = sg.worlds.iter().filter(|(_, wg)| !wg.wait.is_empty()).map(|(&r, _)| r).collect();
    for root in roots {
        sg.take_in(d, root);
    }
}

/// Whether `part` waits in `root`'s grid to be taken in (false when the grid
/// is not built or does not hold it).
pub fn is_waiting(lua: &Lua, d: &Document, root: Ref, part: Ref) -> bool {
    let Some(sg) = lua.app_data_ref::<SpatialGrid>() else { return false };
    if sg.doc_id != d.id {
        return false;
    }
    let Some(wg) = sg.worlds.get(&root) else { return false };
    wg.unit_of
        .get(&part)
        .and_then(|&u| wg.units.get(u as usize)?.as_ref())
        .is_some_and(|u| u.place == Place::Waits)
}

/// The grid level `part`'s unit is filed at in `root`'s grid.
pub fn filed_level(lua: &Lua, d: &Document, root: Ref, part: Ref) -> Option<u8> {
    let sg = lua.app_data_ref::<SpatialGrid>()?;
    if sg.doc_id != d.id {
        return None;
    }
    let wg = sg.worlds.get(&root)?;
    match wg.units.get(*wg.unit_of.get(&part)? as usize)?.as_ref()?.place {
        Place::Filed(f) => Some(f.level),
        _ => None,
    }
}

/// Calls `f` with each part `root`'s grid has filed (not those waiting),
/// taking nothing in.
pub fn for_filed_parts(lua: &Lua, d: &Document, root: Ref, mut f: impl FnMut(Ref)) {
    let Some(sg) = lua.app_data_ref::<SpatialGrid>() else { return };
    if sg.doc_id != d.id {
        return;
    }
    let Some(wg) = sg.worlds.get(&root) else { return };
    for u in wg.units.iter().flatten() {
        if u.place != Place::Waits {
            for &p in &u.parts {
                f(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_query_parents_match_clipped_cells_on_both_sides_of_each_boundary() {
        let limit = (FAR as f64 * UnitGrid::cell_size(0)) as f32;
        // Past 2^24, adjacent f32 coordinates can be multiple studs apart.
        for x in [
            -limit * 2., -limit, -16_777_216., -128., -8., -0.5, -0., 0., 0.5, 8., 128., 16_777_216., limit, limit * 2.,
        ] {
            for low in [x.next_down(), x, x.next_up()] {
                let lo = Vec3::new(low, -16.0, 1.5);
                for hi in [lo, lo + Vec3::new(64., 16., 32.)] {
                    let ranges = UnitGrid::query_ranges(lo, hi, LEVELS as u8 - 1, UnitGrid::leaf_range(lo, hi));
                    for (level, &range) in ranges.iter().enumerate() {
                        assert_eq!(range, UnitGrid::cells_range(lo, hi, level as u8, true));
                    }
                }
            }
        }
    }

    #[test]
    fn grid_walk_keeps_distant_rows_and_invalidates_covered_children() {
        let mut grid = UnitGrid::default();
        let mut walk = Walk::default();
        let lo = Vec3::new(-16., 1., 1.);
        let hi = Vec3::new(16., 1., 1.);
        let side = Filing { level: 1, lo: [-2, 0, 0], hi: [-2, 0, 0], list: ANCHORED, off: false };
        for p in [lo, hi] {
            assert!(grid.walk_box(p, p, true, &mut walk));
            assert!(walk.units.is_empty());
        }
        // The lower edge also touches the parent on its negative side.
        grid.file(17, &side);
        assert!(grid.walk_box(hi, hi, true, &mut walk));
        assert!(walk.units.is_empty());
        assert_eq!(grid.cache.rows.len(), 1);
        assert!(grid.walk_box(lo, lo, true, &mut walk));
        assert_eq!(walk.units, [17]);
        assert_eq!(grid.cache.rows.len(), 2);

        let other = Filing { lo: [1, 0, 0], hi: [1, 0, 0], ..side };
        grid.move_cells(17, &side, &other);
        assert!(grid.walk_box(lo, lo, true, &mut walk));
        assert!(walk.units.is_empty());
        assert!(grid.walk_box(hi, hi, true, &mut walk));
        assert_eq!(walk.units, [17]);
    }

    #[test]
    fn cached_walk_matches_fresh_cell_order_after_moves() {
        let mut grid = UnitGrid::default();
        let mut walk = Walk::default();
        let mut reference = Walk::default();
        let mut next = Filing { level: 0, lo: [0; 3], hi: [0; 3], list: ANCHORED, off: false };
        grid.file(3, &next);
        for i in 1..=LEVELS as u8 {
            let x = i32::from(i) - 4;
            grid.file(i as u32 + 3, &Filing { level: i - 1, lo: [x, 0, 0], hi: [x, 0, 0], ..next });
        }
        for i in 0..96 {
            let old = next;
            let x = i % 9 - 4;
            next = Filing { level: (i % LEVELS as i32) as u8, lo: [x, 0, 0], hi: [x + 1, 0, 0], list: (i % 2) as u8, ..old };
            grid.unfile(3, &old);
            grid.file(3, &next);
            for at in [-64., -24., -8., 0., 8., 32., 256.] {
                let lo = Vec3::new(at, 0., -1.);
                let hi = lo + Vec3::new(11., 10., 4.);
                for by_anchor in [true, false] {
                    assert!(grid.walk_box(lo, hi, by_anchor, &mut walk));
                    let cache = std::mem::take(&mut grid.cache);
                    assert!(grid.walk_box(lo, hi, by_anchor, &mut reference));
                    grid.cache = cache;
                    assert_eq!(walk.units, reference.units, "step {i} at {at}");
                }
            }
        }
    }

    #[test]
    fn grid_walk_keeps_morton_and_parent_order_through_link_only_levels() {
        let mut grid = UnitGrid::default();
        let filed = |level, key, list| Filing { level, lo: key, hi: key, list, off: false };
        grid.file(7, &filed(0, [1; 3], ANCHORED));
        grid.file(1, &filed(0, [1, 0, 0], ANCHORED));
        grid.file(2, &filed(0, [0; 3], UNANCHORED));
        grid.file(3, &filed(0, [0; 3], ANCHORED));
        let large = filed(3, [0; 3], ANCHORED);
        let mut walk = Walk::default();
        let (lo, hi) = (Vec3::ONE, Vec3::splat(15.0));
        assert!(grid.walk_box(lo, hi, true, &mut walk));
        assert_eq!(walk.units, [3, 2, 1, 7]);
        grid.file(9, &large);
        assert!(grid.walk_box(lo, hi, false, &mut walk));
        assert_eq!(walk.units, [2, 3, 1, 7, 9]);
        grid.unfile(9, &large);
        assert!(grid.walk_box(lo, lo, true, &mut walk));
        assert_eq!(walk.units, [3, 2]);
    }

    #[test]
    fn grid_walk_reuses_cell_paths_and_forgets_moved_or_removed_units() {
        let mut grid = UnitGrid::default();
        let mut walk = Walk::default();
        let a = Filing { level: 0, lo: [0; 3], hi: [0; 3], list: ANCHORED, off: false };
        let b = Filing { lo: [1; 3], hi: [1; 3], ..a };
        let free = Filing { list: UNANCHORED, ..a };
        grid.file(1, &free);
        grid.file(2, &a);
        for p in [Vec3::ONE, Vec3::splat(3.25)] {
            assert!(grid.walk_box(p, p, true, &mut walk));
            assert_eq!(walk.units, [2, 1]);
        }
        assert_eq!(grid.cache.rows.len(), 1);
        assert!(grid.walk_box(Vec3::ONE, Vec3::ONE, false, &mut walk));
        assert_eq!(walk.units, [1, 2]);
        grid.unfile(2, &a);
        grid.file(2, &b);
        assert!(grid.walk_box(Vec3::ONE, Vec3::ONE, true, &mut walk));
        assert_eq!(walk.units, [1]);
        let far = Vec3::splat(12.);
        assert!(grid.walk_box(far, far, true, &mut walk));
        assert_eq!(walk.units, [2]);
        grid.unfile(2, &b);
        assert!(grid.walk_box(far, far, true, &mut walk));
        assert!(walk.units.is_empty());
        grid.file(3, &b);
        assert!(grid.walk_box(far, far, true, &mut walk));
        assert_eq!(walk.units, [3]);
    }

    #[test]
    fn cached_walk_keeps_level_and_depth_first_order_for_matching_leaf_ranges() {
        let mut grid = UnitGrid::default();
        let mut walk = Walk::default();
        for (id, key) in [(1, [1, 0, 0]), (2, [0, 1, 0]), (3, [0, 0, 1])] {
            grid.file(id, &Filing { level: 0, lo: key, hi: key, list: ANCHORED, off: false });
        }
        let a = Vec3::splat(7.);
        let hi = Vec3::splat(12.);
        // Both visit leaf cells [0,0,0] to [1,1,1]. Only the larger
        // box visits them in the child order of their common parent.
        for _ in 0..2 {
            assert!(grid.walk_box(a, hi, true, &mut walk));
            assert_eq!(walk.units, [3, 2, 1]);
            assert!(grid.walk_box(Vec3::ONE, hi, true, &mut walk));
            assert_eq!(walk.units, [1, 2, 3]);
        }
    }

    #[test]
    fn grid_walk_reuses_storage_without_mixing_queries_or_changing_tie_order() {
        let mut grid = UnitGrid::default();
        grid.append_cell(0, [0; 3], UNANCHORED, 7);
        grid.append_cell(0, [0; 3], ANCHORED, 2);
        grid.append_cell(0, [64, 0, 0], ANCHORED, 3);
        let mut walk = Walk::default();
        let (near, far) = (Vec3::ONE, Vec3::splat(4096.0));
        assert!(grid.walk_box(-far, far, true, &mut walk));
        assert_eq!(walk.units, [2, 7, 3]);
        let capacity = walk.units.capacity();
        assert!(grid.walk_box(near, near, false, &mut walk));
        assert_eq!(walk.units, [7, 2]);
        assert!(grid.walk_box(-near, -near, true, &mut walk));
        assert!(walk.units.is_empty());
        grid.take_cell(0, [0; 3], ANCHORED, 2);
        assert!(grid.walk_box(-far, far, false, &mut walk));
        assert_eq!(walk.units, [7, 3]);
        assert_eq!(walk.units.capacity(), capacity);
    }
}
