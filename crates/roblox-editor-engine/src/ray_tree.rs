//! A tree of boxes over the parts of Workspace, for rays. A ray meets the
//! boxes from the nearest on and stops at its first hit, where the walk over
//! grid cells (`spatial_grid`) visits all that is filed around the ray.
//!
//! The leaves are places in the list of query parts. Boxes hold a little more
//! than their part, so that a ray along a face is not lost to rounding: the
//! caller tests each part exactly.

use glam::{Vec3, Vec3A};

const NONE: u32 = u32::MAX;
/// More than any coordinate a ray reaches: the box of a part without one.
/// (Its surface, times the parts of a place, is still a number.)
const EVERYWHERE: f32 = 1e15;
/// What a leaf that moved is widened by, so that small steps leave the tree as it is.
const MOVING: f32 = 0.5;
/// How far up a moved leaf's boxes are widened before it is put elsewhere.
const NEAR: usize = 4;
const BINS: usize = 8;

#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Node {
    lo: Vec3,
    /// The first child, or a leaf's part.
    a: u32,
    hi: Vec3,
    /// The second child. `NONE`: a leaf.
    b: u32,
}

impl Node {
    fn join(&self, o: &Node) -> (Vec3, Vec3) {
        (self.lo.min(o.lo), self.hi.max(o.hi))
    }

    fn holds(&self, lo: Vec3, hi: Vec3) -> bool {
        self.lo.cmple(lo).all() && self.hi.cmpge(hi).all()
    }
}

fn area(lo: Vec3, hi: Vec3) -> f32 {
    let s = hi - lo;
    s.x * s.y + s.y * s.z + s.z * s.x
}

/// The box that a part's own box is in, whatever its turn.
fn bounds(xf: &roblox_editor_core::math::Xform, size: Vec3) -> (Vec3, Vec3) {
    let half = size.abs() * 0.5;
    let m = xf.rot;
    let half = m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z;
    let slack = Vec3::splat(0.01) + (xf.pos.abs() + half) * 4e-6;
    let (lo, hi) = (xf.pos - half - slack, xf.pos + half + slack);
    if lo.is_finite() && hi.is_finite() {
        (lo, hi)
    } else {
        (Vec3::splat(-EVERYWHERE), Vec3::splat(EVERYWHERE))
    }
}

/// What the trees keep of a part.
pub struct RayBox {
    bounds: (Vec3, Vec3),
    open: bool,
}

impl RayBox {
    /// `open`: the part can be hit where it isn't in its box.
    pub fn new(xf: &roblox_editor_core::math::Xform, size: Vec3, open: bool) -> Self {
        Self { bounds: bounds(xf, size), open }
    }

    fn of(&self, open: bool) -> Option<(Vec3, Vec3)> {
        (self.open == open).then_some(self.bounds)
    }
}

/// The parts of a world, each in one of two trees.
#[derive(Default)]
pub struct RayTrees {
    /// Parts that are hit in their box only.
    closed: RayTree,
    /// Parts that a ray through their box can hit anywhere.
    open: RayTree,
}

impl RayTrees {
    /// Builds what is not built or was changed much, before a ray.
    pub fn ensure(&mut self, count: usize, box_of: impl Fn(usize) -> RayBox) {
        self.closed.ensure(count, |i| box_of(i).of(false));
        self.open.ensure(count, |i| box_of(i).of(true));
    }

    /// Part `i` is new, or its box is another now.
    pub fn set(&mut self, i: usize, held: RayBox) {
        self.closed.set(i, held.of(false));
        self.open.set(i, held.of(true));
    }

    /// Part `i` went, and the last of `count` took its place in the list.
    pub fn swap_remove(&mut self, i: usize, count: usize) {
        self.closed.swap_remove(i, count);
        self.open.swap_remove(i, count);
    }

    /// Calls `visit` with each part whose box the ray meets before the
    /// distance it returned last (`len` at first), about the nearest first;
    /// then with `true` and each open one whose box it meets at all.
    pub fn walk(&mut self, origin: Vec3, dir: Vec3, len: f32, mut visit: impl FnMut(usize, bool) -> f32) {
        self.closed.walk(origin, dir, len, |i| visit(i, false));
        self.open.walk(origin, dir, len, |i| {
            visit(i, true);
            len
        });
    }

    #[cfg(test)]
    pub fn check(&self, count: usize, box_of: impl Fn(usize) -> RayBox) {
        self.closed.check(count, |i| box_of(i).of(false));
        self.open.check(count, |i| box_of(i).of(true));
    }
}

#[derive(Default)]
struct RayTree {
    built: bool,
    nodes: Vec<Node>,
    parent: Vec<u32>,
    free: Vec<u32>,
    root: Option<u32>,
    /// Each part's leaf. `NONE`: it is not in this tree.
    leaf: Vec<u32>,
    /// Leaves put in one by one since the tree was built.
    added: usize,
    stack: Vec<(f32, u32)>,
}

impl RayTree {
    /// Builds the tree before the first ray, and anew once much of it was put
    /// in one by one.
    fn ensure(&mut self, count: usize, bounds_of: impl Fn(usize) -> Option<(Vec3, Vec3)>) {
        if self.built && self.added <= 256 + count / 2 {
            return;
        }
        *self = Self { built: true, stack: std::mem::take(&mut self.stack), ..Self::default() };
        self.nodes.reserve(count * 2);
        self.parent.reserve(count * 2);
        self.leaf.resize(count, NONE);
        let mut leaves: Vec<Node> = (0..count)
            .filter_map(|i| bounds_of(i).map(|(lo, hi)| Node { lo, a: i as u32, hi, b: NONE }))
            .collect();
        if !leaves.is_empty() {
            self.root = Some(self.build(&mut leaves));
        }
    }

    /// Halves of about equal cost, by the surface of what each side holds.
    fn build(&mut self, all: &mut [Node]) -> u32 {
        // (The ranges still to be built, and whose child each is.)
        let mut todo = vec![(0usize, all.len(), NONE, false)];
        let mut root = NONE;
        while let Some((from, to, parent, second)) = todo.pop() {
            let part = &mut all[from..to];
            let id = self.nodes.len() as u32;
            self.parent.push(parent);
            if parent == NONE {
                root = id;
            } else if second {
                self.nodes[parent as usize].b = id;
            } else {
                self.nodes[parent as usize].a = id;
            }
            if let [leaf] = part {
                self.leaf[leaf.a as usize] = id;
                self.nodes.push(*leaf);
                continue;
            }
            let (mut lo, mut hi) = (part[0].lo, part[0].hi);
            let (mut clo, mut chi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            for n in part.iter() {
                (lo, hi) = (lo.min(n.lo), hi.max(n.hi));
                let c = (n.lo + n.hi) * 0.5;
                (clo, chi) = (clo.min(c), chi.max(c));
            }
            self.nodes.push(Node { lo, a: NONE, hi, b: NONE });
            let axis = (chi - clo).max_position();
            let wide = chi[axis] - clo[axis];
            let bin = |n: &Node| {
                ((((n.lo[axis] + n.hi[axis]) * 0.5 - clo[axis]) / wide * BINS as f32) as usize).min(BINS - 1)
            };
            let mut at = 0;
            if wide > 0.0 && part.len() > 2 {
                let mut bins = [(0usize, Vec3::INFINITY, Vec3::NEG_INFINITY); BINS];
                for n in part.iter() {
                    let b = &mut bins[bin(n)];
                    *b = (b.0 + 1, b.1.min(n.lo), b.2.max(n.hi));
                }
                let cost = |b: &(usize, Vec3, Vec3)| if b.0 == 0 { 0.0 } else { b.0 as f32 * area(b.1, b.2) };
                let sum = |x: (usize, Vec3, Vec3), y: &(usize, Vec3, Vec3)| (x.0 + y.0, x.1.min(y.1), x.2.max(y.2));
                let empty = (0, Vec3::INFINITY, Vec3::NEG_INFINITY);
                let mut right = [0.0f32; BINS];
                let mut some = empty;
                for i in (1..BINS).rev() {
                    some = sum(some, &bins[i]);
                    right[i] = cost(&some);
                }
                let (mut some, mut best) = (empty, (f32::INFINITY, 1));
                for i in 1..BINS {
                    some = sum(some, &bins[i - 1]);
                    let c = cost(&some) + right[i];
                    if c < best.0 {
                        best = (c, i);
                    }
                }
                for i in 0..part.len() {
                    if bin(&part[i]) < best.1 {
                        part.swap(i, at);
                        at += 1;
                    }
                }
            }
            // (All in one place, or all on one side: any halves do.)
            if at == 0 || at == part.len() {
                at = part.len() / 2;
            }
            todo.push((from, from + at, id, false));
            todo.push((from + at, to, id, true));
        }
        root
    }

    fn new_node(&mut self, node: Node) -> u32 {
        match self.free.pop() {
            Some(id) => {
                self.nodes[id as usize] = node;
                self.parent[id as usize] = NONE;
                id
            }
            None => {
                self.nodes.push(node);
                self.parent.push(NONE);
                self.nodes.len() as u32 - 1
            }
        }
    }

    fn set(&mut self, i: usize, bounds: Option<(Vec3, Vec3)>) {
        if !self.built {
            return;
        }
        if self.leaf.len() <= i {
            self.leaf.resize(i + 1, NONE);
        }
        let Some((lo, hi)) = bounds else { return self.take(i) };
        let id = self.leaf[i];
        if id == NONE {
            self.added += 1;
            let id = self.new_node(Node { lo, a: i as u32, hi, b: NONE });
            self.leaf[i] = id;
            self.insert(id);
            return;
        }
        let held = self.nodes[id as usize];
        let spare = Vec3::splat(MOVING * 2.0 + 0.1);
        if held.holds(lo, hi) && (held.hi - held.lo).cmple(hi - lo + spare).all() {
            return;
        }
        let (lo, hi) = (lo - MOVING, hi + MOVING);
        // Still among its neighbours: their common boxes follow it.
        let mut up = self.parent[id as usize];
        let mut steps = 0;
        while up != NONE && steps < NEAR && !self.nodes[up as usize].holds(lo, hi) {
            up = self.parent[up as usize];
            steps += 1;
        }
        let near = up == NONE || steps < NEAR;
        if !near {
            self.detach(id);
        }
        let node = &mut self.nodes[id as usize];
        (node.lo, node.hi) = (lo, hi);
        if near {
            self.refit(self.parent[id as usize]);
        } else {
            self.insert(id);
        }
    }

    fn take(&mut self, i: usize) {
        let id = std::mem::replace(&mut self.leaf[i], NONE);
        if id != NONE {
            self.detach(id);
            self.free.push(id);
        }
    }

    fn swap_remove(&mut self, i: usize, count: usize) {
        if !self.built {
            return;
        }
        let last = count - 1;
        self.take(i);
        if last != i {
            let moved = self.leaf[last];
            self.leaf[i] = moved;
            if moved != NONE {
                self.nodes[moved as usize].a = i as u32;
            }
        }
        self.leaf.truncate(last);
    }

    /// Boxes from `id` up are what their children need, as far as that changes.
    fn refit(&mut self, mut id: u32) {
        while id != NONE {
            let n = self.nodes[id as usize];
            let (lo, hi) = self.nodes[n.a as usize].join(&self.nodes[n.b as usize]);
            if lo == n.lo && hi == n.hi {
                return;
            }
            let node = &mut self.nodes[id as usize];
            (node.lo, node.hi) = (lo, hi);
            id = self.parent[id as usize];
        }
    }

    fn replace_child(&mut self, parent: u32, old: u32, new: u32) {
        self.parent[new as usize] = parent;
        if parent == NONE {
            self.root = Some(new);
            return;
        }
        let p = &mut self.nodes[parent as usize];
        if p.a == old {
            p.a = new;
        } else {
            p.b = new;
        }
    }

    fn detach(&mut self, id: u32) {
        let parent = std::mem::replace(&mut self.parent[id as usize], NONE);
        if parent == NONE {
            self.root = None;
            return;
        }
        let p = self.nodes[parent as usize];
        let other = if p.a == id { p.b } else { p.a };
        let above = self.parent[parent as usize];
        self.replace_child(above, parent, other);
        self.free.push(parent);
        self.refit(above);
    }

    /// Puts a leaf beside what it widens the boxes above least with.
    fn insert(&mut self, id: u32) {
        let Some(mut at) = self.root else {
            self.root = Some(id);
            return;
        };
        let new = self.nodes[id as usize];
        let joined = |n: &Node| {
            let (lo, hi) = n.join(&new);
            area(lo, hi)
        };
        loop {
            let n = self.nodes[at as usize];
            if n.b == NONE {
                break;
            }
            let here = joined(&n);
            let passed = here - area(n.lo, n.hi);
            let cost = |c: &Node| joined(c) - if c.b == NONE { 0.0 } else { area(c.lo, c.hi) };
            let (a, b) = (cost(&self.nodes[n.a as usize]), cost(&self.nodes[n.b as usize]));
            if here < passed + a.min(b) {
                break;
            }
            at = if a <= b { n.a } else { n.b };
        }
        let (lo, hi) = self.nodes[at as usize].join(&new);
        let above = self.parent[at as usize];
        let pair = self.new_node(Node { lo, a: at, hi, b: id });
        self.replace_child(above, at, pair);
        self.parent[at as usize] = pair;
        self.parent[id as usize] = pair;
        self.refit(above);
    }

    fn walk(&mut self, origin: Vec3, dir: Vec3, len: f32, mut visit: impl FnMut(usize) -> f32) {
        let Some(root) = self.root else { return };
        let mut stack = std::mem::take(&mut self.stack);
        stack.clear();
        let slack = Vec3A::splat(0.01 + 4e-6 * (origin.abs().max_element() + len));
        let from = Vec3A::from(origin);
        let (below, above) = (from + slack, from - slack);
        // (Never divides by zero: such a ray leaves its plane by less than the slack.)
        let dir = Vec3A::from(dir);
        let small = Vec3A::splat(1e-12);
        let inv = Vec3A::select(dir.abs().cmplt(small), small, dir).recip();
        let entry = |n: &Node, limit: f32| {
            let a = (Vec3A::from(n.lo) - below) * inv;
            let b = (Vec3A::from(n.hi) - above) * inv;
            let near = a.min(b).max_element().max(0.0);
            (near <= a.max(b).min_element() && near <= limit).then_some(near)
        };
        let mut limit = len;
        if entry(&self.nodes[root as usize], limit).is_some() {
            stack.push((0.0, root));
        }
        while let Some((near, mut id)) = stack.pop() {
            if near > limit {
                continue;
            }
            loop {
                let n = self.nodes[id as usize];
                if n.b == NONE {
                    limit = visit(n.a as usize);
                    break;
                }
                let a = entry(&self.nodes[n.a as usize], limit);
                let b = entry(&self.nodes[n.b as usize], limit);
                id = match (a, b) {
                    (Some(ta), Some(tb)) => {
                        let (first, later) = if ta <= tb { (n.a, (tb, n.b)) } else { (n.b, (ta, n.a)) };
                        stack.push(later);
                        first
                    }
                    (Some(_), None) => n.a,
                    (None, Some(_)) => n.b,
                    (None, None) => break,
                };
            }
        }
        self.stack = stack;
    }

    #[cfg(test)]
    fn check(&self, count: usize, bounds_of: impl Fn(usize) -> Option<(Vec3, Vec3)>) {
        assert_eq!(self.leaf.len(), count);
        for (i, &leaf) in self.leaf.iter().enumerate() {
            let Some((lo, hi)) = bounds_of(i) else {
                assert_eq!(leaf, NONE);
                continue;
            };
            assert!(self.nodes[leaf as usize].b == NONE && self.nodes[leaf as usize].a == i as u32);
            let mut id = leaf;
            let mut steps = 0;
            loop {
                assert!(self.nodes[id as usize].holds(lo, hi), "part {i} sticks out of its box");
                let up = self.parent[id as usize];
                if up == NONE {
                    break;
                }
                let p = self.nodes[up as usize];
                assert!(p.a == id || p.b == id);
                id = up;
                steps += 1;
                assert!(steps <= self.nodes.len());
            }
            assert_eq!(self.root, Some(id));
        }
    }
}
