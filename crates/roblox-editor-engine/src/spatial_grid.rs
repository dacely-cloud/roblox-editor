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

#[derive(Default)]
struct UnitGrid {
    levels: [FxHashMap<Key, GridNode>; LEVELS],
    counts: [u32; LEVELS],
    /// The highest level filed since the last frame step (`top`).
    held_top: u8,
}

impl UnitGrid {
    #[inline]
    fn cell_size(level: u32) -> f64 {
        8.0 * f64::from(1u32 << level.min(30))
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

    fn walk_box(&self, lo: Vec3, hi: Vec3, anchored_first: bool, out: &mut Vec<u32>) -> bool {
        if !(lo.is_finite() && hi.is_finite()) {
            return false;
        }
        let top = self.top();
        let lq = Self::query_level(lo, hi);
        let lr = lq.min(u32::from(top)) as u8;
        let mut ranges = [([0i32; 3], [0i32; 3]); LEVELS];
        for level in 0..=top.min(LEVELS as u8 - 1) {
            ranges[level as usize] = Self::cells_range(lo, hi, level, true);
        }
        let (l0, l1) = if anchored_first { (ANCHORED as usize, UNANCHORED as usize) } else { (UNANCHORED as usize, ANCHORED as usize) };
        let range = ranges[lr as usize];
        let map = &self.levels[lr as usize];
        let root_cells = Self::cells_in(range.0, range.1);
        let mut roots: Vec<Key> = Vec::new();
        if root_cells <= (map.len() as i64).max(64) {
            let (a, b) = range;
            for x in a[0]..=b[0] {
                for y in a[1]..=b[1] {
                    for z in a[2]..=b[2] {
                        if map.contains_key(&[x, y, z]) {
                            roots.push([x, y, z]);
                        }
                    }
                }
            }
        } else {
            roots.extend(map.keys().copied().filter(|&k| Self::within(k, range)));
            roots.sort_unstable();
        }
        let mut stack: Vec<(u8, Key)> = Vec::new();
        for &root in &roots {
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
            let lvl_map = &self.levels[level as usize];
            if lvl_map.is_empty() {
                continue;
            }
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
                let mut keys: Vec<Key> = lvl_map.keys().copied().filter(|&k| Self::within(k, r_lvl)).collect();
                keys.sort_unstable();
                for k in keys {
                    if let Some(node) = lvl_map.get(&k) {
                        out.extend_from_slice(&node.lists[l0]);
                        out.extend_from_slice(&node.lists[l1]);
                    }
                }
            }
        }
        true
    }
}

struct Unit {
    /// With `gone` parts that split off since the last `settle`.
    parts: Vec<Ref>,
    gone: usize,
    /// `parts` are in creation order.
    in_order: bool,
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

/// Each part's unit. A part holds a label and each unit owns one, so a unit's
/// parts go over to another by the two swapping labels (`swap`).
#[derive(Default)]
struct UnitOf {
    label: FxHashMap<Ref, u32>,
    /// Label → unit, and back.
    unit: Vec<u32>,
    label_of: Vec<u32>,
}

impl UnitOf {
    fn get(&self, part: &Ref) -> Option<u32> {
        self.label.get(part).map(|&l| self.unit[l as usize])
    }

    fn insert(&mut self, part: Ref, unit: u32) {
        self.label.insert(part, self.label_of[unit as usize]);
    }

    fn remove(&mut self, part: &Ref) {
        self.label.remove(part);
    }

    fn add_unit(&mut self, unit: u32) {
        self.unit.push(unit);
        self.label_of.push(unit);
    }

    /// The parts of `a` are `b`'s now, and `b`'s are `a`'s.
    fn swap(&mut self, a: u32, b: u32) {
        self.label_of.swap(a as usize, b as usize);
        for unit in [a, b] {
            self.unit[self.label_of[unit as usize] as usize] = unit;
        }
    }
}

#[derive(Default)]
struct WorldGrid {
    units: Vec<Option<Unit>>,
    free_units: Vec<u32>,
    unit_of: UnitOf,
    /// Units with `Unit::gone` parts.
    split: Vec<u32>,
    wait: Vec<u32>,
    loose: Vec<u32>,
    /// Units a part of which moved since the last query (`refile_moved`).
    moved: Vec<u32>,
    grid: UnitGrid,
    seen_stamp: u32,
    unit_seen: Vec<u32>,
}

impl WorldGrid {
    fn alloc_unit(&mut self, parts: Vec<Ref>, root: Ref, anchored: u32) -> u32 {
        let u = Unit {
            in_order: parts.len() == 1,
            parts,
            gone: 0,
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
            id
        } else {
            let id = self.units.len() as u32;
            self.units.push(Some(u));
            self.unit_of.add_unit(id);
            self.unit_seen.push(0);
            id
        }
    }

    /// Takes the parts that split off out of their old units' lists: once
    /// before the lists are read, however many splits came before.
    fn settle(&mut self) {
        while let Some(id) = self.split.pop() {
            let Some(u) = self.units[id as usize].as_mut().filter(|u| u.gone > 0) else { continue };
            u.gone = 0;
            u.parts.retain(|p| self.unit_of.get(p) == Some(id));
        }
    }

    fn free_unit(&mut self, id: u32) {
        self.units[id as usize] = None;
        self.free_units.push(id);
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
        let Some(place) = self.units[unit as usize].as_ref().map(|u| u.place) else { return };
        if place == Place::Waits {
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
            self.unit_seen.fill(0);
            self.seen_stamp = 1;
        }
        self.seen_stamp
    }
}

/// An active rigid joint: its world and parts, and when it came in.
#[derive(Clone, Copy)]
struct Link {
    ends: (Ref, Ref, Ref),
    seq: u64,
}

/// A part's links, oldest first, each `(seq, joint, other part)`. One that
/// went stays as a gap (no joint) until half of them are gaps: a hub's
/// thousands of links go in any order without the list moving up each time.
#[derive(Default)]
struct PartLinks {
    list: Vec<(u64, Ref, Ref)>,
    gaps: usize,
}

impl PartLinks {
    fn iter(&self) -> impl Iterator<Item = (Ref, Ref)> + '_ {
        self.list.iter().filter(|l| l.1.is_some()).map(|&(_, j, o)| (j, o))
    }

    fn len(&self) -> usize {
        self.list.len() - self.gaps
    }

    fn remove(&mut self, seq: u64) {
        let Ok(at) = self.list.binary_search_by_key(&seq, |l| l.0) else { return };
        self.list[at].1 = Ref::none();
        self.gaps += 1;
        if self.gaps * 2 > self.list.len() {
            self.list.retain(|l| l.1.is_some());
            self.gaps = 0;
        }
    }
}

#[derive(Default)]
pub struct SpatialGrid {
    doc_id: u64,
    serial_seq: u64,
    named_seq: u64,
    part_serial: FxHashMap<Ref, u64>,
    joint_named: FxHashMap<(Ref, Ref), u64>,
    active_links: FxHashMap<Ref, Link>,
    part_links: FxHashMap<Ref, PartLinks>,
    link_seq: u64,
    worlds: FxHashMap<Ref, WorldGrid>,
    holder: FxHashMap<Ref, Ref>,
    scratch_units: Vec<u32>,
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

fn unit_is(wg: &WorldGrid, part: Ref, unit: u32) -> bool {
    wg.unit_of.get(&part) == Some(unit)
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
        if let Some(link) = self.active_links.get_mut(&joint) {
            link.ends = (wr, p0, p1);
            return;
        }
        self.link_seq += 1;
        let seq = self.link_seq;
        self.active_links.insert(joint, Link { ends: (wr, p0, p1), seq });
        self.part_links.entry(p0).or_default().list.push((seq, joint, p1));
        self.part_links.entry(p1).or_default().list.push((seq, joint, p0));
    }

    fn unregister_link(&mut self, joint: Ref) -> Option<(Ref, Ref, Ref)> {
        let Link { ends, seq } = self.active_links.remove(&joint)?;
        for p in [ends.1, ends.2] {
            if let Some(links) = self.part_links.get_mut(&p) {
                links.remove(seq);
                if links.len() == 0 {
                    self.part_links.remove(&p);
                }
            }
        }
        Some(ends)
    }

    fn pair_linked(&self, a: Ref, b: Ref) -> bool {
        let (Some(la), Some(lb)) = (self.part_links.get(&a), self.part_links.get(&b)) else { return false };
        let (links, other) = if la.list.len() <= lb.list.len() { (la, b) } else { (lb, a) };
        links.iter().any(|(_, o)| o == other)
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
        wg.settle();
        let Some(u) = wg.units.get_mut(uid as usize).and_then(|x| x.as_mut()) else { return };
        debug_assert!(u.gone == 0);
        if u.root_stale {
            u.root = pick_best_root(d, &u.parts, &self.part_serial);
            u.root_stale = false;
        }
        if !u.unsorted {
            return;
        }
        if u.parts.len() == 2 {
            if u.parts[1] == u.root {
                u.parts.swap(0, 1);
                u.in_order = false;
            }
        } else if u.parts.len() >= 3 {
            let serials = &self.part_serial;
            u.parts.sort_by_key(|p| serials.get(p).copied().unwrap_or(0));
            u.in_order = true;
        }
        u.unsorted = false;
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
            self.worlds.get_mut(&root)?.settle();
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
        wg.settle();
        wg.take_unit(absorbed);
        let Some(abs_u) = wg.units[absorbed as usize].take() else { return survivor };
        wg.free_units.push(absorbed);
        if let Some(su) = wg.units[survivor as usize].as_mut() {
            // The fewer parts go over to the label of the more.
            let fewer = if su.parts.len() < abs_u.parts.len() {
                wg.unit_of.swap(survivor, absorbed);
                &su.parts
            } else {
                &abs_u.parts
            };
            for &p in fewer {
                wg.unit_of.insert(p, survivor);
            }
            su.parts.extend(abs_u.parts);
            su.in_order = false;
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
                for (_, other) in links.iter() {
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
        let Some(wg) = self.worlds.get_mut(&root) else { return };
        wg.settle();
        let mut already_ok = true;
        for &ar in &root_order {
            let group = &by_root[&ar];
            let Some(uid) = wg.unit_of.get(&group[0]) else {
                already_ok = false;
                break;
            };
            let Some(u) = wg.units[uid as usize].as_ref() else {
                already_ok = false;
                break;
            };
            if u.parts.len() != group.len() || !group.iter().all(|p| wg.unit_of.get(p) == Some(uid)) {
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
                if let Some(uid) = wg.unit_of.get(&p) {
                    old_units.insert(uid);
                }
            }
        }
        let mut kept_for_root: FxHashMap<Ref, u32> = FxHashMap::default();
        let mut kept: FxHashSet<u32> = FxHashSet::default();
        for &ar in &root_order {
            if let Some(uid) = self.worlds.get(&root).and_then(|wg| wg.unit_of.get(&ar)) {
                if old_units.contains(&uid) && kept.insert(uid) {
                    kept_for_root.insert(ar, uid);
                }
            }
        }
        let Some(wg) = self.worlds.get_mut(&root) else { return };
        for uid in &old_units {
            if !kept.contains(uid) {
                wg.take_unit(*uid);
                wg.free_unit(*uid);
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
                    u.in_order = false;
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
            .and_then(|wg| Some((wg.unit_of.get(&first)?, wg.unit_of.get(&second)?)))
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
            if let Some(wg) = self.worlds.get_mut(&root) {
                wg.settle();
            }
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

    /// `split_unit` where one link between `a` and `b` went and the unit has no anchored part, or
    /// one that is its root: only the smaller side is walked, and the unit's list keeps the parts
    /// that left it until it is read (`WorldGrid::settle`). False, with nothing changed: it isn't
    /// that simple.
    fn split_in_two(&mut self, d: &Document, root: Ref, uid: u32, old_root: Ref, (a, b): (Ref, Ref)) -> bool {
        #[cfg(test)]
        if tests::WHOLE.with(std::cell::Cell::get) {
            return false;
        }
        let Some(wg) = self.worlds.get_mut(&root) else { return false };
        if [a, b, old_root].iter().any(|p| wg.unit_of.get(p) != Some(uid)) {
            return false;
        }
        let Some(u) = wg.units[uid as usize].as_mut().filter(|u| u.parts.len() - u.gone > 1) else { return false };
        let held = u.anchored > 0;
        if held && !(u.anchored == 1 && is_anchored(d, old_root)) {
            return false;
        }
        let (links, unit_of) = (&self.part_links, &wg.unit_of);
        // (A gap in a part's links leads to the part itself, and so does a link out of the unit:
        // to a part that another anchored one holds.)
        let joined = |p: Ref, i: usize| {
            let &(_, joint, other) = links.get(&p)?.list.get(i)?;
            Some(if joint.is_none() || unit_of.get(&other) != Some(uid) { p } else { other })
        };
        let Some(side) = world_part::smaller_side(a, b, joined) else { return true };
        let kept = side.contains(&old_root);
        if held && kept {
            return false;
        }
        if !u.in_order {
            if u.gone > 0 {
                u.gone = 0;
                u.parts.retain(|p| unit_of.get(p) == Some(uid));
            }
            let serials = &self.part_serial;
            u.parts.sort_by_key(|p| serials.get(p).copied().unwrap_or(0));
            u.in_order = true;
        }
        let mut side: Vec<Ref> = side.into_iter().collect();
        side.sort_by_key(|p| self.part_serial.get(p).copied().unwrap_or(0));
        // (The best of all is the best of its side too.)
        u.root = old_root;
        u.root_stale = false;
        u.unsorted = true;
        u.gone += side.len();
        wg.requeue(uid);
        let new_uid = if kept {
            // The root's side is the smaller one: the rest goes, list and label.
            let u = wg.units[uid as usize].as_mut().expect("read above");
            let (rest, gone) = (std::mem::replace(&mut u.parts, side), std::mem::take(&mut u.gone));
            let new_uid = wg.alloc_unit(rest, old_root, 0);
            wg.unit_of.swap(uid, new_uid);
            for &p in &wg.units[uid as usize].as_ref().expect("read above").parts {
                wg.unit_of.insert(p, uid);
            }
            let new = wg.units[new_uid as usize].as_mut().expect("just made");
            new.gone = gone;
            wg.split.push(new_uid);
            wg.settle();
            let new = wg.units[new_uid as usize].as_mut().expect("just made");
            new.root = pick_best_root(d, &new.parts, &self.part_serial);
            new_uid
        } else {
            let new_root = pick_best_root(d, &side, &self.part_serial);
            let new_uid = wg.alloc_unit(side, new_root, 0);
            for &p in &wg.units[new_uid as usize].as_ref().expect("just made").parts {
                wg.unit_of.insert(p, new_uid);
            }
            wg.split.push(uid);
            new_uid
        };
        wg.units[new_uid as usize].as_mut().expect("just made").in_order = true;
        wg.set_place(new_uid, Place::Waits, true);
        // (as `split_unit` walks the piece)
        let start = if unit_is(wg, b, new_uid) { b } else { a };
        let mut piece = Vec::new();
        let mut seen = FxHashSet::from_iter([start]);
        let mut stack = vec![start];
        while let Some(cur) = stack.pop() {
            piece.push(cur);
            for (_, other) in self.part_links.get(&cur).into_iter().flat_map(PartLinks::iter) {
                if unit_is(wg, other, new_uid) && seen.insert(other) {
                    stack.push(other);
                }
            }
        }
        self.join_linked(d, root, &piece);
        true
    }

    /// The joins a split asks for: a piece still linked to a part of another
    /// unit (one two anchored parts reach, now the other's) joins it (REE
    /// grid_assemblies N1 "w2-ends x,B,A,u", N2 "x,A,B,u").
    fn join_linked(&mut self, d: &Document, root: Ref, split_off: &[Ref]) {
        let pairs: Vec<(Ref, Ref)> = split_off
            .iter()
            .flat_map(|&p| self.part_links.get(&p).into_iter().flat_map(PartLinks::iter).map(move |(_, o)| (p, o)))
            .collect();
        for (p, o) in pairs {
            self.join_parts(d, root, p, o);
        }
    }

    fn split_unit(&mut self, d: &Document, root: Ref, uid: u32, old_root: Ref, seeds: &[Ref], lost_part: bool) {
        if let Some(wg) = self.worlds.get_mut(&root) {
            wg.settle();
        }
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
                    for (_, other) in links.iter() {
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
                u.in_order = false;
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
        self.join_linked(d, root, &split_off);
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
                    let mut links: Vec<(Ref, u64)> = v.iter().map(|(j, o)| (o, sg.named_at(j, p))).collect();
                    links.sort_by_key(|x| x.1);
                    neighbors_of.insert(p, links.into_iter().map(|x| x.0).collect());
                }
            }
            for &j in &moved_joints {
                if let Some((jwr, p0, p1)) = sg.unregister_link(j) {
                    if jwr == oroot && !leaving_set.contains(&p0) && !leaving_set.contains(&p1) {
                        if let Some(uid) = sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p0)) {
                            if sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p1)) == Some(uid)
                                && !sg.pair_linked(p0, p1)
                            {
                                let old_r = sg.root_of_unit(d, oroot, uid).unwrap_or(p0);
                                split_units.push((uid, old_r, vec![p0, p1], false));
                            }
                        }
                    }
                }
            }
            if let Some(wg) = sg.worlds.get_mut(&oroot).filter(|_| !moved_parts.is_empty()) {
                wg.settle();
            }
            for &p in &moved_parts {
                if sg.holder.get(&p) != Some(&oroot) {
                    continue;
                }
                let links: Vec<Ref> = sg.part_links.get(&p).map(|v| v.iter().map(|(j, _)| j).collect()).unwrap_or_default();
                let neighbors = neighbors_of.remove(&p).unwrap_or_default();
                for j in links {
                    sg.unregister_link(j);
                }
                let Some(uid) = sg.worlds.get(&oroot).and_then(|wg| wg.unit_of.get(&p)) else {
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
                        wg.free_unit(uid);
                        for &gp in &gone {
                            wg.unit_of.remove(&gp);
                        }
                    }
                    for gp in gone {
                        sg.holder.remove(&gp);
                        if let Some(pl) = sg.part_links.remove(&gp) {
                            for (j, _) in pl.iter() {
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
                                u.in_order = false;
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
            let mut links_of: FxHashMap<Ref, Vec<usize>> = FxHashMap::default();
            for (i, &(_, p0, p1)) in newly_active.iter().enumerate() {
                links_of.entry(p0).or_default().push(i);
                links_of.entry(p1).or_default().push(i);
            }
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
                for (j, p0, p1) in links_of.get(&p).into_iter().flatten().map(|&at| newly_active[at]) {
                    if sg.active_links.contains_key(&j) || walked_at.get(&j).is_some_and(|&at| at > i) {
                        continue;
                    }
                    if sg.holder.get(&p0) == Some(&nroot) && sg.holder.get(&p1) == Some(&nroot) {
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
            let old_link = sg.active_links.get(&r).map(|l| l.ends);
            let new_link = active_rigid_link(d, r);
            if old_link == new_link {
                return;
            }
            if let Some((owr, op0, op1)) = old_link {
                sg.unregister_link(r);
                if sg.worlds.contains_key(&owr) && !sg.pair_linked(op0, op1) {
                    let ua = sg.worlds.get(&owr).and_then(|wg| wg.unit_of.get(&op0));
                    let ub = sg.worlds.get(&owr).and_then(|wg| wg.unit_of.get(&op1));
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
    let Some(uid) = sg.worlds.get_mut(&root).and_then(|wg| {
        wg.settle();
        wg.unit_of.get(&r)
    }) else {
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
        let mut unit = world.as_ref().and_then(|wg| wg.unit_of.get(&r));
        if unit.is_none() {
            world = holder.get(&r).and_then(|root| worlds.get_mut(root));
            unit = world.as_ref().and_then(|wg| wg.unit_of.get(&r));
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
        let Some(wg) = sg.worlds.get_mut(&root) else { continue };
        wg.settle();
        let Some(uid) = wg.unit_of.get(&r) else { continue };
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
    let mut unit_ids = std::mem::take(&mut sg.scratch_units);
    unit_ids.clear();
    let ok = {
        let Some(wg) = sg.worlds.get(&root) else {
            sg.scratch_units = unit_ids;
            return false;
        };
        let ok = wg.grid.walk_box(lo, hi, anchored_first, &mut unit_ids);
        if ok && !wg.loose.is_empty() {
            unit_ids.extend_from_slice(&wg.loose);
        }
        ok
    };
    if ok {
        let stamp = sg.worlds.get_mut(&root).map_or(1, |wg| wg.next_stamp());
        for &uid in &unit_ids {
            let visit = {
                let Some(wg) = sg.worlds.get_mut(&root) else { break };
                let idx = uid as usize;
                if idx >= wg.unit_seen.len() || wg.unit_seen[idx] == stamp {
                    false
                } else {
                    wg.unit_seen[idx] = stamp;
                    true
                }
            };
            if !visit {
                continue;
            }
            sg.ready_unit(d, root, uid);
            if let Some(u) = sg.worlds.get(&root).and_then(|wg| wg.units[uid as usize].as_ref()) {
                out.extend_from_slice(&u.parts);
            }
        }
    }
    unit_ids.clear();
    sg.scratch_units = unit_ids;
    ok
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
        .and_then(|u| wg.units.get(u as usize)?.as_ref())
        .is_some_and(|u| u.place == Place::Waits)
}

/// The grid level `part`'s unit is filed at in `root`'s grid.
pub fn filed_level(lua: &Lua, d: &Document, root: Ref, part: Ref) -> Option<u8> {
    let sg = lua.app_data_ref::<SpatialGrid>()?;
    if sg.doc_id != d.id {
        return None;
    }
    let wg = sg.worlds.get(&root)?;
    match wg.units.get(wg.unit_of.get(&part)? as usize)?.as_ref()?.place {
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
    use crate::runtime::{RunMode, Runtime, World};
    use rbx_dom_weak::InstanceBuilder;
    use roblox_editor_core::doc::Document;

    thread_local! {
        /// Every split walks its whole unit.
        pub static WHOLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Bodies that grow and fall apart joint by joint, their parts and hubs going too, some held
    /// by anchored parts, answer each query with the same parts in the same order as where each
    /// split walks the whole body.
    #[test]
    fn units_split_as_when_walked_whole() {
        let found = |whole: bool, seed: u32| {
            WHOLE.with(|w| w.set(whole));
            let mut d = Document::new_place();
            let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
            let source = format!("local SEED = {seed}\n{SCRIPT}");
            let script = d.dom.insert(sss, InstanceBuilder::new("Script").with_property("Source", source));
            let rt = Runtime::new().unwrap();
            rt.enter(World::new(d, RunMode::Run));
            rt.bind_globals().unwrap();
            rt.run_script(script);
            for _ in 0..3 {
                rt.step(1.0 / 60.0);
            }
            WHOLE.with(|w| w.set(false));
            rt.leave().output.into_iter().map(|(_, text)| text).collect::<Vec<_>>()
        };
        for seed in 1..=60 {
            let (now, whole) = (found(false, seed), found(true, seed));
            assert!(now.iter().any(|l| l.starts_with("done")), "seed {seed}: {now:?}");
            for (step, (a, b)) in now.iter().zip(&whole).enumerate() {
                assert_eq!(a, b, "seed {seed}, line {step}");
            }
            assert_eq!(now.len(), whole.len());
        }
    }

    const SCRIPT: &str = r#"
        local R = Random.new(SEED)
        local function roll(n) return R:NextInteger(1, n) end
        local anchors = SEED % 3
        local parts, joints, made = {}, {}, 0
        local function take(list) local i = roll(#list) local x = list[i] list[i] = list[#list] list[#list] = nil return x end
        local function part(parent)
            made += 1
            local p = Instance.new("Part") p.Name = "P" .. made
            p.Size = Vector3.new(roll(3), 1, 1) p.Position = Vector3.new(roll(30), roll(30), roll(30))
            p.Anchored = anchors > 0 and roll(anchors == 1 and 40 or 9) == 1
            p.Parent = parent parts[#parts + 1] = p
            return p
        end
        local function join(a, b, parent)
            if a == b then return end
            local j = Instance.new(roll(2) == 1 and "WeldConstraint" or "Weld")
            j.Part0 = a j.Part1 = b j.Parent = parent or a joints[#joints + 1] = j
        end
        local function look()
            local names = {}
            for _, p in workspace:GetPartBoundsInBox(CFrame.new(15, 15, 15), Vector3.new(400, 400, 400)) do names[#names + 1] = p.Name end
            print(table.concat(names, " "))
        end
        look()
        for step = 1, 120 do
            for _ = 1, ({1, 1, 4, 30})[roll(4)] do
                local k = roll(20)
                if k <= 6 or #parts < 4 then
                    local p = part(workspace)
                    if #parts > 1 then join(parts[math.max(1, #parts - roll(3))], p) end
                elseif k <= 8 then
                    join(parts[roll(#parts)], parts[roll(#parts)], workspace)
                elseif k == 9 then
                    local hub, m = parts[roll(#parts)], Instance.new("Model")
                    for _ = 1, roll(8) do join(roll(2) == 1 and hub or parts[#parts], part(m), roll(2) == 1 and m or nil) end
                    m.Parent = workspace
                elseif k <= 15 and #joints > 0 then
                    take(joints):Destroy()
                elseif k == 16 and #joints > 0 then
                    local j = joints[roll(#joints)]
                    if j:IsA("WeldConstraint") then j.Enabled = not j.Enabled else j.Part1 = parts[roll(#parts)] end
                elseif k == 17 then
                    take(parts):Destroy()
                elseif k == 18 and anchors > 0 and roll(6) == 1 then
                    local on = roll(3) == 1
                    for _ = 1, roll(25) do parts[roll(#parts)].Anchored = on end
                elseif k == 18 and anchors > 0 then
                    local p = parts[roll(#parts)] p.Anchored = not p.Anchored
                elseif k == 19 then
                    parts[roll(#parts)].Size = Vector3.new(roll(4), 1, 1)
                elseif k == 20 then
                    local p = parts[roll(#parts)] p.Parent = roll(2) == 1 and workspace or game.ReplicatedStorage
                end
            end
            if roll(3) > 1 then look() end
        end
        look()
        print("done", made)
    "#;
}
