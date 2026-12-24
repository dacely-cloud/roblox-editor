//! Workspace interest for the local Play client. The server always keeps its
//! complete DataModel. Only the active client pairs take part in replication.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use rustc_hash::{FxHashMap, FxHashSet};
use roblox_editor_core::{
    doc::{self, Document},
    mech,
    terrain::Voxels,
    terrain_store,
};

use crate::{runtime::RepOp, stream_sight::{Foresight, Sight, View}};
use roblox_editor_physics::physics::{Physics, streaming_part_extent};

const CELL: f32 = 64.0;
#[cfg(not(target_arch = "wasm32"))]
const INTERVAL: f64 = 0.1;
#[cfg(target_arch = "wasm32")]
const INTERVAL: f64 = 0.25;
const REQUEST_HOLD: f64 = 5.0;
const STREAM_OUT_GRACE: f64 = 5.0;
const FOCUS_REMOVAL_GRACE: f64 = 0.1;
const JOIN_TARGET_DELAY: f64 = 0.12;

type CellKey = [i32; 3];

/// Reuse Play's one-second pressure poll on both ends of a network session.
/// The cadence and the platform warning are estimates of Studio's GC policy.
pub fn sample_stream_pressure(time: f64, next_check: &mut f64) -> Option<bool> {
    if time < *next_check {
        return None;
    }
    *next_check = time + 1.0;
    Some(roblox_editor_core::platform::low_memory())
}

#[derive(Clone)]
pub struct StreamRequest {
    pub player: Ref,
    pub position: Vec3,
    pub complete: Arc<AtomicBool>,
}

/// The region stays selected while a call is pending. The usual finite
/// interest hold is independent of the caller's optional timeout.
#[derive(Default)]
struct RequestHold {
    waiting: usize,
    until: f64,
}

struct ActiveRequest {
    center: CellKey,
    until: f64,
    through: Option<u64>,
    complete: Arc<AtomicBool>,
}

pub struct Streaming {
    pub player: Ref,
    pub spawn_focus: Option<Vec3>,
    pub await_character: bool,
    pub departures: Vec<Ref>,
    pub collider_revision: u64,
    visible: Vec<bool>,
    pub parked: FxHashMap<Ref, Ref>,
    pub parked_client: FxHashMap<Ref, Ref>,
    pub persistence: FxHashMap<Ref, FxHashSet<Ref>>,
    workspace: Ref,
    nodes: Vec<Node>,
    priority: Vec<f32>,
    indices: FxHashMap<Ref, usize>,
    dead_nodes: usize,
    parts: FxHashMap<Ref, Bounds>,
    cells: FxHashMap<CellKey, FxHashSet<Ref>>,
    large: FxHashSet<Ref>,
    assemblies: Vec<Vec<Ref>>,
    selected: FxHashMap<Ref, f32>,
    selection_scratch: FxHashMap<Ref, f32>,
    outside_until: FxHashMap<Ref, f64>,
    joined: bool,
    target_at: Option<f64>,
    target_started: bool,
    topology_dirty: bool,
    /// Instances that came into the Workspace since the last step.
    entered: Vec<Ref>,
    /// Those one was taken from, or put under again: a child list of more than
    /// 20 closes a gap with its last, so the others may stand elsewhere too.
    disturbed: FxHashSet<Ref>,
    has_assembly_joints: bool,
    has_mechanical_joints: bool,
    assemblies_dirty: bool,
    selection_dirty: bool,
    focus_dirty: bool,
    focus: Option<Vec3>,
    // Additional centers belong only to this map's player. Keep the part
    // identity even when several centers occupy the same cell.
    extra_foci: FxHashMap<Ref, Option<CellKey>>,
    removed_foci: Vec<CellKey>,
    evaluated_cell: Option<CellKey>,
    character: Ref,
    next_step: f64,
    memory_check_at: f64,
    low_memory: bool,
    guest_low_memory: bool,
    guest_pressure_pending: bool,
    sight: Sight,
    sight_dirty: bool,
    foresight: Foresight,
    /// Parts and terrain chunks selected for the camera's view alone.
    in_view: FxHashSet<Ref>,
    terrain_in_view: FxHashSet<CellKey>,
    requests: Vec<ActiveRequest>,
    request_holds: FxHashMap<CellKey, RequestHold>,
    terrain: Option<Voxels>,
    terrain_dirty: bool,
    terrain_loaded: FxHashSet<CellKey>,
    terrain_outside_until: FxHashMap<CellKey, f64>,
    /// The client's terrain: the server's chunks in `terrain_loaded`, kept
    /// as a shared grid (`roblox_editor_core::terrain_store`) so a chunk streaming
    /// in or out writes that chunk and the client's readers (physics, drawn
    /// meshes, raycasts) copy only it, instead of the loaded set being
    /// encoded and decoded whole each time.
    terrain_shared: Option<Arc<terrain_store::Shared>>,
    /// The SmoothGrid the client's Terrain takes next: the stand-in naming
    /// `terrain_shared` at its new revision.
    pub terrain_stand_in: Option<Vec<u8>>,
    pub paused: bool,
    integrity: u32,
    min_rings: i32,
    pause_area: Option<(CellKey, CellKey)>,
    focus_geometry: Option<FocusGeometry>,
    initial_through: Option<u64>,
    ready: bool,
}

/// For characters, anchored parts and frames when physics is unavailable.
/// The box is in the root's frame, so rigid movement needs no group walk.
struct FocusGeometry {
    focus: Ref,
    members: FxHashSet<Ref>,
    root: Ref,
    local_center: Vec3,
    radius: f32,
}

impl FocusGeometry {
    fn build(d: &Document, focus: Ref, joints: bool) -> Option<Self> {
        let (root, parts) = if joints {
            crate::runtime::domains::world::part::with_graph(d, |g| (g.root(d, focus), g.assembly(focus)))
        } else {
            (focus, Vec::new())
        };
        let (local_center, radius) = Self::local_cube(d, root, &parts)?;
        let members = if parts.len() > 1 { parts.into_iter().collect() } else { FxHashSet::default() };
        Some(Self { focus, root, members, local_center, radius })
    }

    fn local_cube(d: &Document, root: Ref, parts: &[Ref]) -> Option<(Vec3, f32)> {
        if parts.len() <= 1 {
            return Some((Vec3::ZERO, streaming_part_extent(d, root)?.length() * 0.5));
        }
        let frame = doc::xform_of(d, root)?;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for &part in parts {
            let local = frame.to_local(&doc::xform_of(d, part)?);
            let half = local.rot.abs() * (streaming_part_extent(d, part)? * 0.5);
            lo = lo.min(local.pos - half);
            hi = hi.max(local.pos + half);
        }
        Some(((lo + hi) * 0.5, (hi - lo).length() * 0.5))
    }
}

#[derive(Clone, Copy)]
struct Node {
    id: Ref,
    parent: Option<usize>,
    depth: usize,
    part: bool,
    /// Joins parts into an assembly / a mechanism.
    joint: bool,
    mechanical: bool,
    // None for classes outside the Model streaming rules.
    mode: Option<u32>,
}

#[derive(Clone, Copy)]
struct Bounds {
    center: Vec3,
    half: Vec3,
}

impl Bounds {
    fn region_distance(self, focus: CellKey) -> f32 {
        let (lo, hi) = self.cells();
        cell_distance(focus, std::array::from_fn(|axis| focus[axis].clamp(lo[axis], hi[axis])))
    }

    fn cells(self) -> (CellKey, CellKey) {
        // A part touching a shared region face is eligible from either side.
        let lo = ((self.center - self.half) / CELL).ceil().as_ivec3();
        (lo.to_array().map(|v| v.saturating_sub(1)), cell(self.center + self.half))
    }
}

fn cell(p: Vec3) -> CellKey {
    (p / CELL).floor().as_ivec3().to_array()
}

fn cell_distance(a: CellKey, b: CellKey) -> f32 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2])) as f32 * CELL
}

fn insert_nearer(out: &mut FxHashMap<Ref, f32>, r: Ref, squared: f32) {
    let distance = out.entry(r).or_insert(squared);
    *distance = distance.min(squared);
}

fn cells(lo: CellKey, hi: CellKey) -> impl Iterator<Item = CellKey> {
    (lo[0]..=hi[0]).flat_map(move |x| {
        (lo[1]..=hi[1]).flat_map(move |y| (lo[2]..=hi[2]).map(move |z| [x, y, z]))
    })
}

fn cell_count(lo: CellKey, hi: CellKey) -> i64 {
    (0..3).fold(1i64, |count, i| {
        count.saturating_mul(i64::from(hi[i]) - i64::from(lo[i]) + 1)
    })
}

/// Whether Play streams Workspace regions to the client. `ROBLOX_EDITOR_NO_STREAMING=1`
/// sends the whole Workspace as before streaming existed (an escape hatch if a
/// place behaves worse with streaming on).
pub fn enabled(d: &Document) -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *OFF.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_STREAMING").is_some_and(|v| v == "1")) {
        return false;
    }
    // (StreamingEnabled, or AuthorityMode Server, which streams whatever
    // the file says: roblox_editor_core::authority.)
    roblox_editor_core::authority::effective(d).streaming
}

/// Workspace.StreamingIntegrityMode, or the older StreamingPauseMode when
/// that one is higher (both: Default 0, Disabled 1, MinimumRadiusPause 2,
/// PauseOutsideLoadedArea 3).
fn integrity_mode(d: &Document, workspace: Ref) -> u32 {
    enum_property(d, workspace, "StreamingIntegrityMode").max(enum_property(d, workspace, "StreamingPauseMode"))
}

/// Whether a joining player starts with Player.GameplayPaused set: a
/// streaming server sets it in integrity modes MinimumRadiusPause and
/// PauseOutsideLoadedArea, and the client clears it once it is ready (its
/// first stream in; Roblox editor's ready point is an estimate)
/// [verified: matches Roblox; the client's change replicates to the
/// server].
pub fn pauses_at_join(d: &Document) -> bool {
    enabled(d) && d.workspace().is_some_and(|w| matches!(integrity_mode(d, w), 2 | 3))
}

fn enum_property(d: &Document, r: Ref, name: &str) -> u32 {
    match d.prop(r, name) {
        Some(Variant::Enum(v)) => v.to_u32(),
        _ => 0,
    }
}

fn radius(d: &Document, r: Ref, name: &str, fallback: f32) -> f32 {
    use roblox_editor_core::mech::{STREAM_RADIUS_MAX, STREAM_RADIUS_MIN};
    // Workspace validates the integer before GCJob rounds to whole rings.
    // The target is also raised to the current minimum when selecting cells.
    match d.prop(r, name) {
        Some(Variant::Int32(v)) => v.clamp(STREAM_RADIUS_MIN, STREAM_RADIUS_MAX) as f32,
        _ => fallback,
    }
}

fn ref_property(d: &Document, r: Ref, name: &str) -> Ref {
    match d.prop(r, name) {
        Some(Variant::Ref(r)) => r,
        _ => Ref::none(),
    }
}

fn assembly_joint(class: &str) -> bool {
    matches!(class, "WeldConstraint" | "RigidConstraint") || doc::is_a(class, "JointInstance")
}

fn bounds(d: &Document, r: Ref) -> Option<Bounds> {
    static CFRAME: std::sync::LazyLock<rbx_dom_weak::Ustr> = std::sync::LazyLock::new(|| rbx_dom_weak::ustr("CFrame"));
    static SIZE_LOWER: std::sync::LazyLock<rbx_dom_weak::Ustr> = std::sync::LazyLock::new(|| rbx_dom_weak::ustr("size"));
    static SIZE_UPPER: std::sync::LazyLock<rbx_dom_weak::Ustr> = std::sync::LazyLock::new(|| rbx_dom_weak::ustr("Size"));
    let inst = d.dom.get_by_ref(r)?;
    let cf = match inst.properties.get(&*CFRAME) {
        Some(Variant::CFrame(cf)) => *cf,
        _ => match d.prop_key(r, *CFRAME)? {
            Variant::CFrame(cf) => cf,
            _ => return None,
        },
    };
    let center = Vec3::new(cf.position.x, cf.position.y, cf.position.z);
    let size = match inst.properties.get(&*SIZE_LOWER).or_else(|| inst.properties.get(&*SIZE_UPPER)) {
        Some(Variant::Vector3(v)) => Some(*v),
        _ => match d.prop_key(r, *SIZE_UPPER) {
            Some(Variant::Vector3(v)) => Some(v),
            _ => None,
        },
    };
    let half = match size {
        Some(v) => {
            let axes = cf.orientation;
            (Vec3::new(axes.x.x, axes.y.x, axes.z.x).abs() * v.x
                + Vec3::new(axes.x.y, axes.y.y, axes.z.y).abs() * v.y
                + Vec3::new(axes.x.z, axes.y.z, axes.z.z).abs() * v.z)
                * 0.5
        }
        _ => Vec3::ZERO,
    };
    (center.is_finite() && half.is_finite()).then_some(Bounds { center, half })
}

impl Streaming {
    pub fn new(d: &Document) -> Self {
        let workspace = d.workspace().unwrap();
        let mut state = Self {
            workspace,
            player: Ref::none(),
            spawn_focus: None,
            await_character: false,
            departures: Vec::new(),
            collider_revision: 0,
            visible: Vec::new(),
            parked: FxHashMap::default(),
            parked_client: FxHashMap::default(),
            persistence: FxHashMap::default(),
            nodes: Vec::new(),
            priority: Vec::new(),
            indices: FxHashMap::default(),
            dead_nodes: 0,
            parts: FxHashMap::default(),
            cells: FxHashMap::default(),
            large: FxHashSet::default(),
            assemblies: Vec::new(),
            selected: FxHashMap::default(),
            selection_scratch: FxHashMap::default(),
            outside_until: FxHashMap::default(),
            joined: false,
            target_at: None,
            target_started: false,
            topology_dirty: false,
            entered: Vec::new(),
            disturbed: FxHashSet::default(),
            has_assembly_joints: false,
            has_mechanical_joints: false,
            assemblies_dirty: false,
            selection_dirty: false,
            focus_dirty: false,
            focus: None,
            extra_foci: FxHashMap::default(),
            removed_foci: Vec::new(),
            evaluated_cell: None,
            character: Ref::none(),
            next_step: 0.0,
            memory_check_at: 0.0,
            low_memory: false,
            guest_low_memory: false,
            guest_pressure_pending: false,
            sight: Sight::default(),
            sight_dirty: false,
            foresight: Foresight::default(),
            in_view: FxHashSet::default(),
            terrain_in_view: FxHashSet::default(),
            requests: Vec::new(),
            request_holds: FxHashMap::default(),
            terrain: None,
            terrain_dirty: true,
            terrain_loaded: FxHashSet::default(),
            terrain_outside_until: FxHashMap::default(),
            terrain_shared: None,
            terrain_stand_in: None,
            paused: false,
            integrity: integrity_mode(d, workspace),
            min_rings: (radius(d, workspace, "StreamingMinRadius", 64.0) / CELL) as i32,
            pause_area: None,
            focus_geometry: None,
            initial_through: None,
            ready: false,
        };
        let previous = state.index(d);
        state.select(d, previous);
        state
    }

    fn index(&mut self, d: &Document) -> Vec<Ref> {
        let _scope = roblox_editor_core::bench::scope("rep_stream_index");
        let previous = self.nodes.iter().zip(self.visible.drain(..))
            .filter_map(|(node, visible)| (visible && node.id.is_some()).then_some(node.id))
            .collect();
        self.collider_revision += 1;
        self.nodes.clear();
        self.indices.clear();
        self.dead_nodes = 0;
        self.parts.clear();
        self.cells.clear();
        self.large.clear();
        self.topology_dirty = false;
        self.entered.clear();
        self.disturbed.clear();
        let mut nodes = std::mem::take(&mut self.nodes);
        self.walk(d, self.workspace, None, 0, &mut nodes);
        self.nodes = nodes;
        for index in 0..self.nodes.len() {
            let Node { id, part, .. } = self.nodes[index];
            self.indices.insert(id, index);
            if part {
                self.update_part(d, id);
            }
        }
        self.note_joints();
        self.index_assemblies(d);
        self.focus_dirty = true;
        previous
    }

    /// Appends the tree under `root` in pre-order, `root` as a child of the
    /// node at `parent`.
    fn walk(&self, d: &Document, root: Ref, parent: Option<usize>, depth: usize, nodes: &mut Vec<Node>) {
        let mut classes = FxHashMap::default();
        let mut stack = vec![(root, parent, depth)];
        while let Some((id, parent, depth)) = stack.pop() {
            let Some(i) = d.dom.get_by_ref(id) else {
                continue;
            };
            let (part, model, joint, mechanical) = *classes.entry(i.class).or_insert_with(|| {
                let class = i.class.as_str();
                (
                    class != "Terrain" && doc::is_a(class, "BasePart"),
                    doc::is_a(class, "Model"),
                    assembly_joint(class),
                    matches!(class, "Rotate" | "RotateP" | "RotateV")
                        || (class != "RigidConstraint" && doc::is_a(class, "Constraint")),
                )
            });
            let index = nodes.len();
            let mode = (id != self.workspace && model).then(|| enum_property(d, id, "ModelStreamingMode"));
            nodes.push(Node { id, parent, depth, part, joint, mechanical, mode });
            stack.extend(i.children().iter().rev().map(|&child| (child, Some(index), depth + 1)));
        }
    }

    fn note_joints(&mut self) {
        let living = || self.nodes.iter().filter(|n| n.id.is_some());
        let (assembly, mechanical) = (living().any(|n| n.joint), living().any(|n| n.mechanical));
        self.has_assembly_joints = assembly;
        self.has_mechanical_joints = mechanical;
    }

    /// The node after the last one under `start`.
    fn tree_end(&self, start: usize) -> usize {
        let depth = self.nodes[start].depth;
        self.nodes[start + 1..].iter().position(|n| n.depth <= depth).map_or(self.nodes.len(), |n| start + 1 + n)
    }

    /// Puts what came into the Workspace where a walk of all of it would find
    /// it: scripts see arrivals and departures in that order. Only the children
    /// of parents that lost or got one are read, the trees below the others stay
    /// as they are. False when only a walk of everything can tell.
    fn enter(&mut self, d: &Document) -> bool {
        let mut parents = std::mem::take(&mut self.disturbed);
        for mut r in std::mem::take(&mut self.entered) {
            if self.indices.contains_key(&r) || !self.in_workspace(d, r) {
                return false;
            }
            while let Some(i) = d.dom.get_by_ref(r) {
                r = i.parent();
                if self.indices.contains_key(&r) {
                    parents.insert(r);
                    break;
                }
            }
        }
        let mut changed: Vec<usize> = parents.iter().filter_map(|r| self.indices.get(r).copied()).collect();
        changed.sort_unstable();
        enum Tree {
            Known(usize),
            New(Ref),
        }
        let mut nodes: Vec<Node> = Vec::with_capacity(self.nodes.len());
        let mut seen = Vec::with_capacity(self.nodes.len());
        let mut added = Vec::new();
        let mut stack = vec![(Tree::Known(0), None::<usize>)];
        while let Some((tree, parent)) = stack.pop() {
            let start = nodes.len();
            let at = match tree {
                Tree::Known(at) => at,
                Tree::New(r) => {
                    let depth = parent.map_or(0, |p: usize| nodes[p].depth + 1);
                    self.walk(d, r, parent, depth, &mut nodes);
                    seen.resize(nodes.len(), false);
                    added.extend(start..nodes.len());
                    continue;
                }
            };
            let end = self.tree_end(at);
            let next = changed.get(changed.partition_point(|&i| i < at)).copied().filter(|&i| i < end);
            // (all of it, or its top alone)
            let upto = if next.is_some() { at + 1 } else { end };
            seen.extend_from_slice(&self.visible[at..upto]);
            for index in at..upto {
                let mut node = self.nodes[index];
                node.parent = if index == at { parent } else { node.parent.map(|p| p - at + start) };
                if node.id.is_some() && nodes.len() != index {
                    self.indices.insert(node.id, nodes.len());
                }
                nodes.push(node);
            }
            let Some(next) = next else { continue };
            let below = stack.len();
            if next == at {
                let children = d.dom.get_by_ref(self.nodes[at].id).map_or(&[][..], |i| i.children());
                let known: FxHashMap<Ref, usize> = {
                    let mut child = at + 1;
                    let ends = std::iter::from_fn(|| {
                        let this = Some(child).filter(|&c| c < end)?;
                        child = self.tree_end(this);
                        Some((self.nodes[this].id, this))
                    });
                    ends.collect()
                };
                stack.extend(children.iter().map(|c| (known.get(c).map_or(Tree::New(*c), |&k| Tree::Known(k)), Some(start))));
            } else {
                let mut child = at + 1;
                while child < end {
                    stack.push((Tree::Known(child), Some(start)));
                    child = self.tree_end(child);
                }
            }
            stack[below..].reverse();
        }
        self.nodes = nodes;
        self.visible = seen;
        for index in added {
            if self.indices.insert(self.nodes[index].id, index).is_some() {
                // (it was here before, at another place)
                return false;
            }
        }
        // All parts, not the new ones alone: no message tells of a rig's limbs
        // that an animation or its Humanoid moves.
        for index in 0..self.nodes.len() {
            let Node { id, part, .. } = self.nodes[index];
            if part && id.is_some() {
                self.update_part(d, id);
            }
        }
        let living = self.nodes.iter().filter(|n| n.id.is_some()).count();
        if living != self.indices.len() {
            // (one left without a word)
            return false;
        }
        self.dead_nodes = self.nodes.len() - living;
        self.collider_revision += 1;
        self.note_joints();
        self.index_assemblies(d);
        self.focus_dirty = true;
        true
    }

    fn index_assemblies(&mut self, d: &Document) {
        self.focus_geometry = None;
        self.assemblies_dirty = false;
        self.assemblies.clear();
        if self.has_assembly_joints {
            crate::runtime::domains::world::part::with_graph(d, |graph| {
                self.assemblies.extend(graph.ungrounded_assemblies().map(<[Ref]>::to_vec));
            });
        }
    }

    fn remove_tree(&mut self, r: Ref) {
        let Some(&start) = self.indices.get(&r) else { return };
        let end = self.tree_end(start);
        self.disturbed.extend(self.nodes[start].parent.map(|p| self.nodes[p].id));
        // Keep the surviving nodes in preorder and their parent indices
        // stable. Compact on the next full rebuild or when holes accumulate.
        for index in start..end {
            let id = std::mem::replace(&mut self.nodes[index].id, Ref::none());
            if id.is_none() {
                continue;
            }
            self.indices.remove(&id);
            if let Some(bounds) = self.parts.remove(&id) {
                self.remove_part_cells(id, bounds.cells());
            }
            self.dead_nodes += 1;
        }
        self.topology_dirty |= self.dead_nodes > self.nodes.len() / 4;
        self.selection_dirty = true;
        self.assemblies_dirty |= self.has_assembly_joints;
        self.collider_revision += 1;
    }

    fn remove_part_cells(&mut self, r: Ref, (lo, hi): (CellKey, CellKey)) {
        if self.large.remove(&r) {
            return;
        }
        for key in cells(lo, hi) {
            if let Some(bucket) = self.cells.get_mut(&key) {
                bucket.remove(&r);
                if bucket.is_empty() {
                    self.cells.remove(&key);
                }
            }
        }
    }

    fn update_part(&mut self, d: &Document, r: Ref) {
        let Some(next) = bounds(d, r) else { return };
        let range = next.cells();
        if let Some(old) = self.parts.insert(r, next) {
            let (lo, hi) = old.cells();
            if (lo, hi) == range {
                return;
            }
            self.remove_part_cells(r, (lo, hi));
        }
        let (lo, hi) = range;
        if cell_count(lo, hi) > 64 {
            self.large.insert(r);
        } else {
            for key in cells(lo, hi) {
                self.cells.entry(key).or_default().insert(r);
            }
        }
        self.focus_dirty = true;
    }

    fn in_workspace(&self, d: &Document, mut r: Ref) -> bool {
        while let Some(i) = d.dom.get_by_ref(r) {
            if r == self.workspace {
                return true;
            }
            r = i.parent();
        }
        false
    }

    pub fn part_refs(&self) -> impl Iterator<Item = Ref> + '_ {
        self.parts.keys().copied()
    }

    pub fn part_mapping_changed(&mut self, r: Ref) {
        if self.parts.contains_key(&r) {
            self.collider_revision += 1;
        }
    }

    pub fn allowed(&self, r: Ref) -> bool {
        self.indices.get(&r).is_none_or(|&index| self.visible[index])
    }

    fn occupied_bounds(&mut self, d: &Document, part: Ref, physics: Option<&Physics>) -> Option<Bounds> {
        let (root, local, radius) = if let Some(geometry) = physics.and_then(|p| p.ownership_geometry(part)) {
            self.focus_geometry = None;
            geometry
        } else {
            if self.focus_geometry.as_ref().is_none_or(|g| g.focus != part) {
                self.focus_geometry = FocusGeometry::build(d, part, self.has_assembly_joints);
            }
            let g = self.focus_geometry.as_ref()?;
            (g.root, g.local_center, g.radius)
        };
        let center = doc::xform_of(d, root)?.apply(local);
        (center.is_finite() && radius.is_finite()).then_some(Bounds { center, half: Vec3::splat(radius) })
    }

    // Studio unions the cubes of connected assemblies on
    // the same side of ground. Use the receiving graph: server-only links
    // and attachments still in transit cannot expand a client's pause.
    fn mechanism_bounds(
        &self, server: &Document, client: &Document, c2s: &roblox_editor_core::RefMap, focus: Ref, occupied: Bounds,
    ) -> Bounds {
        if !self.has_mechanical_joints {
            return occupied;
        }
        let mut lo = occupied.center - occupied.half;
        let mut hi = occupied.center + occupied.half;
        let mut expanded = false;
        crate::runtime::domains::world::part::with_graph(client, |g| {
            g.other_assemblies(client, focus, |root, members| {
                let Some((local, radius)) = FocusGeometry::local_cube(client, root, members) else { return };
                // Evaluate all mapped bodies at the same instant as the focus.
                // Its old replica position may be a whole teleport behind.
                let frame = c2s.get(&root).and_then(|&r| doc::xform_of(server, r))
                    .or_else(|| doc::xform_of(client, root));
                let Some(frame) = frame else { return };
                let center = frame.apply(local);
                if center.is_finite() && radius.is_finite() {
                    lo = lo.min(center - radius);
                    hi = hi.max(center + radius);
                    expanded = true;
                }
            });
        });
        if expanded {
            Bounds { center: (lo + hi) * 0.5, half: (hi - lo) * 0.5 }
        } else {
            occupied
        }
    }

    /// GCJob compares the occupied cells of the assembly against the
    /// minimum-radius cube centered on the focus part, even off-center.
    fn required_area(&self, focus: Bounds, occupied: Option<Bounds>) -> Option<(CellKey, CellKey)> {
        if !matches!(self.integrity, 2 | 3) {
            return None;
        }
        let center = cell(focus.center);
        let min = center.map(|c| c.saturating_sub(self.min_rings));
        if self.integrity == 3 {
            let max = center.map(|c| c.saturating_add(self.min_rings));
            let bounds = occupied.unwrap_or(focus);
            let limit = Vec3::splat(roblox_editor_core::mech::STREAM_FOCUS_LIMIT);
            let lo = cell((bounds.center - bounds.half).clamp(-limit, limit));
            let end = ((bounds.center + bounds.half).clamp(-limit, limit) / CELL).ceil().as_ivec3().to_array();
            let hi = std::array::from_fn(|i| end[i].saturating_sub(1).max(lo[i]));
            if (0..3).all(|i| min[i] <= lo[i] && hi[i] <= max[i]) {
                return Some((lo, hi));
            }
        }
        // The radius test accepts a loaded face exactly at the minimum
        // distance. A region beginning at that upper
        // face can still be in flight. Keep the full selection cube above
        // when deciding whether a mode 3 assembly fits.
        let end = (focus.center / CELL).ceil().as_ivec3().to_array();
        Some((min, end.map(|c| c.saturating_add(self.min_rings - 1))))
    }

    /// Selection only queues arrivals. Until the corresponding client
    /// mappings exist, a delayed or partially drained region isn't ready.
    /// Check when entering a region and while waiting, not on idle frames.
    fn update_pause(
        &mut self, d: &Document, mapped: &roblox_editor_core::RefMap, focus: Option<Bounds>, occupied: Option<Bounds>,
    ) {
        if !self.initial_stream_delivered() {
            self.paused = matches!(self.integrity, 2 | 3);
            return;
        }
        let area = focus.and_then(|b| self.required_area(b, occupied));
        if area == self.pause_area && !self.paused {
            return;
        }
        self.pause_area = area;
        let Some((lo, hi)) = area else {
            self.paused = false;
            return;
        };
        let inside = |key: CellKey| (0..3).all(|i| lo[i] <= key[i] && key[i] <= hi[i]);
        let missing = |r: &Ref| {
            !mapped.contains_key(r) && crate::replicate::replicated_for(d, *r, Some(self.player))
        };
        // Bound work by occupied buckets even for an extreme saved radius.
        let missing_parts = if cell_count(lo, hi) > self.cells.len() as i64 {
            self.cells.iter().any(|(&key, parts)| inside(key) && parts.iter().any(missing))
        } else {
            cells(lo, hi).any(|key| self.cells.get(&key).is_some_and(|parts| parts.iter().any(missing)))
        };
        self.paused = missing_parts || self.large.iter().any(|r| {
            let (a, b) = self.parts[r].cells();
            (0..3).all(|i| a[i] <= hi[i] && lo[i] <= b[i]) && missing(r)
        }) || self.terrain.as_ref().is_some_and(|terrain| {
            // A 128-stud SmoothGrid chunk spans two regions per axis.
            let a = lo.map(|c| c.div_euclid(2));
            let b = hi.map(|c| c.div_euclid(2));
            let pending = |key| self.terrain_stand_in.is_some() || !self.terrain_loaded.contains(&key);
            if cell_count(a, b) > terrain.chunk_count() as i64 {
                terrain.chunk_keys().any(|k| (0..3).all(|i| a[i] <= k[i] && k[i] <= b[i]) && pending(k))
            } else {
                cells(a, b).any(|k| terrain.contains_chunk(k) && pending(k))
            }
        });
    }

    fn invalidate_focus_member(&mut self, part: Ref) {
        if self.focus_geometry.as_ref().is_some_and(|g| g.focus == part || g.members.contains(&part)) {
            self.focus_geometry = None;
        }
    }

    pub fn changed(&mut self, d: &Document, ops: &[RepOp]) {
        for op in ops {
            match op {
                RepOp::Parent(r) | RepOp::ParentTo(r, ..) => {
                    if let Some(&index) = self.indices.get(r) {
                        if let Some(parent) = self.nodes[index].parent {
                            let new_parent = d.dom.get_by_ref(*r).map_or(Ref::none(), |i| i.parent());
                            if self.nodes[parent].id == new_parent {
                                self.disturbed.insert(new_parent);
                            } else if self.in_workspace(d, *r) {
                                self.topology_dirty = true;
                            } else {
                                self.remove_tree(*r);
                            }
                        }
                    } else if self.in_workspace(d, *r) {
                        self.entered.push(*r);
                    }
                }
                RepOp::Destroy(r) => self.remove_tree(*r),
                RepOp::Prop(r, name)
                    if *r == self.workspace
                        && matches!(
                            name.as_str(),
                            "ModelStreamingBehavior"
                                | "StreamingMinRadius"
                                | "StreamingTargetRadius"
                                | "StreamingIntegrityMode"
                                | "StreamingPauseMode"
                                | "StreamOutBehavior"
                        ) =>
                {
                    self.integrity = integrity_mode(d, self.workspace);
                    self.min_rings = (radius(d, self.workspace, "StreamingMinRadius", 64.0) / CELL) as i32;
                    self.selection_dirty = true;
                }
                RepOp::Prop(r, name) if name == "ModelStreamingMode" => {
                    if let Some(&index) = self.indices.get(r) {
                        let node = &mut self.nodes[index];
                        if node.mode.is_some() {
                            node.mode = Some(enum_property(d, *r, "ModelStreamingMode"));
                            self.selection_dirty = true;
                        }
                    }
                }
                RepOp::Prop(r, name)
                    if self.has_assembly_joints
                        && matches!(name.as_str(), "Anchored" | "Part0" | "Part1" | "Enabled" | "Attachment0" | "Attachment1") =>
                {
                    self.assemblies_dirty |= self.indices.get(r).is_some_and(|&index| {
                        if name == "Anchored" {
                            self.nodes[index].part
                        } else {
                            d.dom.get_by_ref(*r).is_some_and(|i| assembly_joint(i.class.as_str()))
                        }
                    });
                }
                RepOp::Prop(_, name) if name == "SmoothGrid" => self.terrain_dirty = true,
                RepOp::Prop(r, name)
                    if (name == "CFrame" || name == "Size" || name == "size")
                        && self.parts.contains_key(r) =>
                {
                    if name != "CFrame" {
                        self.invalidate_focus_member(*r);
                    }
                    self.update_part(d, *r)
                }
                RepOp::Prop(r, name) if name == "Shape" || name == "shape" => self.invalidate_focus_member(*r),
                RepOp::Moved(r) if self.parts.contains_key(r) => self.update_part(d, *r),
                RepOp::ReplicationFocus(player, part, add) if *player == self.player => {
                    if *add {
                        self.extra_foci.insert(*part, None);
                    } else if let Some(Some(center)) = self.extra_foci.remove(part) {
                        self.removed_foci.push(center);
                    }
                    self.focus_dirty = true;
                    self.next_step = 0.0;
                }
                RepOp::Persistence(model, player, add) => {
                    let set = self.persistence.entry(*model).or_default();
                    if *add {
                        set.insert(*player);
                    } else {
                        set.remove(player);
                    }
                    self.selection_dirty = true;
                }
                _ => {}
            }
        }
    }

    fn nearby(&self, center: CellKey, radius: f32, out: &mut FxHashMap<Ref, f32>) {
        // The Studio grid probe loads a cube of 64-stud regions around the
        // region containing the focus. The outer face is one region beyond
        // a part measured at the same distance in the opposite direction.
        let rings = (radius / CELL).floor() as i32;
        let lo = center.map(|v| v.saturating_sub(rings));
        let hi = center.map(|v| v.saturating_add(rings));
        let mut visit = |key: CellKey, bucket: &FxHashSet<Ref>| {
            // A part's distance is the minimum over its occupied cells.
            // All parts in this bucket share the same candidate distance.
            let dist = cell_distance(center, key);
            let squared = dist * dist;
            for &r in bucket {
                insert_nearer(out, r, squared);
            }
        };
        if cell_count(lo, hi) > self.cells.len() as i64 {
            for (&key, bucket) in &self.cells {
                if (0..3).all(|axis| key[axis] >= lo[axis] && key[axis] <= hi[axis]) {
                    visit(key, bucket);
                }
            }
        } else {
            for key in cells(lo, hi) {
                if let Some(bucket) = self.cells.get(&key) {
                    visit(key, bucket);
                }
            }
        }
        for &r in &self.large {
            let dist = self.parts[&r].region_distance(center);
            if dist <= rings as f32 * CELL {
                insert_nearer(out, r, dist * dist);
            }
        }
    }

    fn select(&mut self, d: &Document, previous: Vec<Ref>) {
        let improved = enum_property(d, self.workspace, "ModelStreamingBehavior") == 2;
        let mut spatial = vec![false; self.nodes.len()];
        let mut distance = vec![f32::INFINITY; self.nodes.len()];
        let mut persistent = vec![false; self.nodes.len()];
        for (&r, &dist) in &self.selected {
            if let Some(&index) = self.indices.get(&r) {
                distance[index] = dist;
            }
        }
        for (idx, node) in self.nodes.iter().enumerate().rev() {
            if node.id.is_none() {
                continue;
            }
            spatial[idx] |= node.part;
            persistent[idx] |= node.id == self.character
                || (self.joined && node.mode == Some(2))
                || (node.mode == Some(3)
                    && self
                        .persistence
                        .get(&node.id)
                        .is_some_and(|players| players.contains(&self.player)));
            if let Some(p) = node.parent {
                spatial[p] |= spatial[idx];
                persistent[p] |= persistent[idx];
                distance[p] = distance[p].min(distance[idx]);
            }
        }
        self.departures.clear();
        let mut included = vec![false; self.nodes.len()];
        let mut whole = vec![false; self.nodes.len()];
        for (idx, node) in self.nodes.iter().enumerate() {
            if node.id.is_none() {
                continue;
            }
            let (parent, all) = node
                .parent
                .map_or((true, false), |p| (included[p], whole[p]));
            let atomic = matches!(node.mode, Some(1..=3));
            let own = node.id == self.character
                || (self.joined && node.mode == Some(2))
                || (node.mode == Some(3) && persistent[idx]);
            let hit = distance[idx].is_finite();
            let gated =
                node.part || (spatial[idx] && (atomic || (improved && node.mode.is_some())));
            included[idx] = parent && (all || !gated || hit || persistent[idx]);
            whole[idx] = included[idx] && (all || own || (atomic && (hit || persistent[idx])));
            if !included[idx] && self.visible.get(idx).copied().unwrap_or(false) {
                self.departures.push(node.id);
            }
        }
        self.priority = distance;
        self.visible = included;
        self.departures.extend(previous.into_iter().filter(|r| {
            self.indices.get(r).is_some_and(|&index| !self.visible[index])
        }));
    }

    pub fn set_view(&mut self, view: Option<View>) {
        self.sight.view = view.filter(View::valid);
    }

    /// Takes the view of a client in this process, when its player streams by it.
    pub fn look_through(&mut self, server: &Document, client: &Document, size: [f32; 2], range: f32) {
        let on = matches!(enum_property(server, self.player, "FrustumStreaming"), 1 | 3);
        self.set_view(on.then(|| View::of(client, size, range)).flatten());
    }

    /// What the camera sees beyond `next`. A client low on memory keeps what
    /// it has in view and takes nothing new (estimate).
    fn look(&mut self, target: f32, next: &mut FxHashMap<Ref, f32>) {
        self.in_view.clear();
        let Some(view) = self.sight.active() else { return };
        let mut take = |r: Ref, order: f32, in_view: &mut FxHashSet<Ref>| {
            let known = next.contains_key(&r) && !in_view.contains(&r);
            if known || (self.low_memory && !self.selected.contains_key(&r)) {
                return;
            }
            in_view.insert(r);
            let after = target + CELL * (1.0 + order);
            insert_nearer(next, r, after * after);
        };
        for (key, bucket) in &self.cells {
            let center = Vec3::from_array(key.map(|v| v as f32 * CELL + CELL * 0.5));
            if let Some(order) = view.order(center, Vec3::splat(CELL * 0.5)) {
                for &r in bucket {
                    take(r, order, &mut self.in_view);
                }
            }
        }
        for &r in &self.large {
            let b = self.parts[&r];
            if let Some(order) = view.order(b.center, b.half) {
                take(r, order, &mut self.in_view);
            }
        }
    }

    pub fn set_guest_pressure(&mut self, low: bool) {
        self.guest_low_memory = low;
        // A warning and its recovery can arrive in the same receive batch.
        self.guest_pressure_pending |= low;
    }

    fn update_pressure(&mut self, host_sample: Option<bool>) -> bool {
        // Act on warnings immediately. Only the periodic host check can
        // clear pressure, so a guest cannot cancel a host warning or force
        // a full interest rebuild every frame by alternating hints.
        let warning = std::mem::take(&mut self.guest_pressure_pending);
        let low = warning || self.guest_low_memory || host_sample.unwrap_or(self.low_memory);
        std::mem::replace(&mut self.low_memory, low) != low
    }

    /// Selection is cell-based, but completion belongs to the individual
    /// caller. Refreshing an existing hold changes neither part nor terrain
    /// interest, even if the previous caller has already resumed.
    fn update_requests(&mut self, time: f64, requests: Vec<StreamRequest>) -> bool {
        // Pressure abandons temporary foci including requests still in
        // flight. The primary and explicit replication foci are independent.
        if self.low_memory {
            let changed = !self.request_holds.is_empty();
            self.request_holds.clear();
            for request in self.requests.drain(..) {
                request.complete.store(true, Ordering::Relaxed);
            }
            for request in requests {
                request.complete.store(true, Ordering::Relaxed);
            }
            return changed;
        }
        let mut changed = false;
        for request in requests {
            if request.player != self.player || !request.position.is_finite() {
                request.complete.store(true, Ordering::Relaxed);
                continue;
            }
            if request.complete.load(Ordering::Relaxed) {
                continue;
            }
            let center = cell(request.position);
            let hold = self.request_holds.entry(center).or_insert_with(|| {
                changed = true;
                RequestHold::default()
            });
            hold.waiting += 1;
            self.requests.push(ActiveRequest {
                center,
                until: time + REQUEST_HOLD,
                through: None,
                complete: request.complete,
            });
        }
        self.requests.retain(|request| {
            if request.complete.load(Ordering::Relaxed) {
                // Caller timed out. Do not extend the hold for this call.
                self.request_holds.get_mut(&request.center).unwrap().waiting -= 1;
                return false;
            }
            true
        });
        let count = self.request_holds.len();
        if count != 0 {
            self.request_holds.retain(|_, hold| hold.waiting > 0 || hold.until > time);
        }
        changed || count != self.request_holds.len()
    }

    pub fn step(
        &mut self, d: &Document, time: f64, requests: Vec<StreamRequest>, mapped: &roblox_editor_core::RefMap,
        physics: Option<&Physics>, client: Option<(&Document, &roblox_editor_core::RefMap)>,
    ) -> bool {
        let entered = !self.topology_dirty && !self.entered.is_empty();
        if entered {
            self.topology_dirty = !self.enter(d);
        }
        let rebuilt = self.topology_dirty;
        let assemblies_changed = self.assemblies_dirty;
        let selection_changed = std::mem::take(&mut self.selection_dirty);
        let previous = if rebuilt {
            self.index(d)
        } else {
            if assemblies_changed {
                self.index_assemblies(d);
            }
            Vec::new()
        };
        let character = ref_property(d, self.player, "Character");
        let focus = ref_property(d, self.player, "ReplicationFocus");
        let primary = ref_property(d, character, "PrimaryPart");
        let root = d
            .find_named(character, "HumanoidRootPart")
            .unwrap_or(primary);
        let part_bounds = |r| bounds(d, r).map(|b| (r, b));
        let character_bounds = || part_bounds(primary).or_else(|| part_bounds(root));
        let focus_bounds = part_bounds(focus).or_else(character_bounds);
        let position = focus_bounds.map(|(_, b)| b.center)
            .or_else(|| (time > 0.0).then_some(self.spawn_focus).flatten());
        let mut extra_moved = false;
        for (part, previous) in &mut self.extra_foci {
            let current = self.parts.get(part).copied()
                .or_else(|| self.indices.contains_key(part).then(|| bounds(d, *part)).flatten())
                .map(|b| cell(b.center));
            extra_moved |= *previous != current;
            *previous = current;
        }
        let region = position.map(cell);
        let moved = self.evaluated_cell != region;
        let jumped = self
            .focus
            .zip(position)
            .is_none_or(|(a, b)| a.distance_squared(b) > CELL * CELL);
        self.focus = position;
        let changed_character = self.character != character;
        self.character = character;
        if changed_character {
            self.foresight.restart();
        }
        let left = self.foresight.follow(position, time);
        let reach = radius(d, self.workspace, "StreamingTargetRadius", 1024.0)
            .max(radius(d, self.workspace, "StreamingMinRadius", 64.0));
        let mode = enum_property(d, self.player, "FrustumStreaming");
        let looked = self.sight.update(mode, time, position, self.foresight.velocity, reach);
        let ahead = enum_property(d, self.workspace, "PredictiveStreamingMode") == 1 && !self.low_memory;
        let guessed = {
            let (extra, holds) = (&self.extra_foci, &self.request_holds);
            let taken = |p: Vec3| {
                let at = cell(p);
                region == Some(at) || holds.contains_key(&at) || extra.values().flatten().any(|&c| c == at)
            };
            self.foresight.update(d, ahead, self.player, character, left, position, reach, time, taken)
        };
        self.sight_dirty |= looked;
        let joining = !self.joined && self.player.is_some() && time > 0.0;
        self.joined |= joining;
        if (position.is_some() || !self.extra_foci.is_empty()) && self.target_at.is_none() {
            self.target_at = Some(time + JOIN_TARGET_DELAY);
        }
        let target_started = self.target_at.is_some_and(|at| time >= at);
        let new_phase = target_started != self.target_started;
        self.target_started = target_started;
        // Check the client's region before mirroring this batch's terrain
        // and enqueuing its parts. An explicit focus reference resolves
        // only when its part arrives (Studio's opportunistic probe).
        let client_focus = if focus.is_some() && !mapped.contains_key(&focus) {
            character_bounds()
        } else {
            focus_bounds
        };
        let occupied = if self.integrity == 3 && self.initial_stream_delivered() {
            client_focus.and_then(|(part, _)| {
                let occupied = self.occupied_bounds(d, part, physics)?;
                Some(match (client, mapped.get(&part)) {
                    (Some((client, c2s)), Some(&local)) => self.mechanism_bounds(d, client, c2s, local, occupied),
                    _ => occupied,
                })
            })
        } else {
            None
        };
        self.update_pause(d, mapped, client_focus.map(|(_, b)| b), occupied);
        let host_sample = sample_stream_pressure(time, &mut self.memory_check_at);
        let memory_changed = self.update_pressure(host_sample);
        let request_changed = self.update_requests(time, requests);
        let invalidated = rebuilt
            || entered
            || assemblies_changed
            || selection_changed
            || memory_changed
            || extra_moved
            || changed_character
            || joining
            || new_phase
            || self.terrain_dirty
            || guessed
            || request_changed;
        if !invalidated && !(moved && jumped) {
            if time < self.next_step {
                return false;
            }
            if !moved && !self.focus_dirty && !self.sight_dirty {
                if self.outside_until.is_empty() && self.terrain_outside_until.is_empty() {
                    return false;
                }
                // With stable interest, only an expired grace period can
                // change the selection. Keep the same rescan cadence.
                if self
                    .outside_until
                    .values()
                    .chain(self.terrain_outside_until.values())
                    .all(|&until| time < until)
                {
                    self.next_step = time + INTERVAL;
                    return false;
                }
            }
        }
        let _scope = roblox_editor_core::bench::scope("rep_stream_interest");
        self.next_step = time + INTERVAL;
        self.evaluated_cell = region;
        self.focus_dirty = false;
        self.sight_dirty = false;
        let min = radius(d, self.workspace, "StreamingMinRadius", 64.0);
        let target = if target_started && !self.low_memory {
            radius(d, self.workspace, "StreamingTargetRadius", 1024.0).max(min)
        } else {
            min
        };
        let retain = !self.low_memory && enum_property(d, self.workspace, "StreamOutBehavior") != 2;
        let mut next = std::mem::take(&mut self.selection_scratch);
        next.clear();
        if let Some(center) = region {
            self.nearby(center, target, &mut next);
        }
        for &center in self.extra_foci.values().flatten() {
            self.nearby(center, target, &mut next);
        }
        for &center in self.request_holds.keys() {
            self.nearby(center, min, &mut next);
        }
        for guess in &self.foresight.guesses {
            self.nearby(cell(guess.at), mech::STREAM_GUESS_RADIUS, &mut next);
        }
        let was_in_view = self.in_view.clone();
        self.look(target, &mut next);
        for members in &self.assemblies {
            let nearest = members
                .iter()
                .filter_map(|r| next.get(r).copied())
                .min_by(f32::total_cmp);
            if let Some(distance) = nearest {
                for &r in members {
                    if self.parts.contains_key(&r) {
                        next.insert(r, distance);
                    }
                }
            }
        }
        let removed_foci = std::mem::take(&mut self.removed_foci);
        let entering = next.keys().any(|r| !self.selected.contains_key(r));
        self.outside_until
            .retain(|r, _| self.parts.contains_key(r) && !next.contains_key(r));
        for (&r, &dist) in &self.selected {
            if !self.parts.contains_key(&r) || next.contains_key(&r) {
                continue;
            }
            let from_removed_focus = !removed_foci.is_empty()
                && self.parts.get(&r).is_some_and(|b| {
                    removed_foci
                        .iter()
                        .any(|&center| b.region_distance(center) <= target)
                });
            let grace = if from_removed_focus {
                FOCUS_REMOVAL_GRACE
            } else if was_in_view.contains(&r) {
                mech::STREAM_VIEW_LINGER
            } else {
                STREAM_OUT_GRACE
            };
            let until = *self.outside_until.entry(r).or_insert(time + grace);
            if retain || (!self.low_memory && time < until) {
                next.insert(r, dist);
            } else {
                self.outside_until.remove(&r);
            }
        }
        let dirty = rebuilt
            || entered
            || selection_changed
            || changed_character
            || joining
            || entering
            || next.len() != self.selected.len();
        self.selection_scratch = std::mem::replace(&mut self.selected, next);
        if dirty {
            self.select(d, previous);
        }
        self.update_terrain(d, target, min, retain, time, &removed_foci);
        dirty
    }

    fn update_terrain(
        &mut self,
        d: &Document,
        target: f32,
        min: f32,
        retain: bool,
        time: f64,
        removed_foci: &[CellKey],
    ) {
        let dirty = std::mem::take(&mut self.terrain_dirty);
        if dirty {
            self.terrain = Voxels::from_dom(&d.dom).and_then(Result::ok);
        }
        let Some(terrain) = &self.terrain else {
            if dirty {
                let shared = self.terrain_shared.get_or_insert_with(terrain_store::Shared::new);
                shared.mirror(&Voxels::empty(), self.terrain_loaded.drain(), |_| false);
                self.terrain_stand_in = Some(shared.stand_in());
            }
            return;
        };
        let old = &self.terrain_loaded;
        let mut in_view = FxHashSet::default();
        let mut next: FxHashSet<_> = terrain
            .chunk_keys()
            .filter(|&key| {
                let bounds = Bounds {
                    center: Vec3::from_array(key.map(|x| x as f32 * 128.0 + 64.0)),
                    // SmoothGrid chunks contain eight 64-stud regions.
                    // The far face belongs to the adjacent chunk.
                    half: Vec3::splat(63.875),
                };
                self.focus
                    .is_some_and(|p| bounds.region_distance(cell(p)) <= target)
                    || self.extra_foci.values().flatten().any(|&key| bounds.region_distance(key) <= target)
                    || self
                        .request_holds
                        .keys()
                        .any(|&center| bounds.region_distance(center) <= min)
                    || self
                        .foresight
                        .guesses
                        .iter()
                        .any(|g| bounds.region_distance(cell(g.at)) <= mech::STREAM_GUESS_RADIUS)
                    || (self.sight.active().is_some_and(|v| v.order(bounds.center, bounds.half).is_some())
                        && (!self.low_memory || old.contains(&key))
                        && in_view.insert(key))
            })
            .collect();
        self.terrain_outside_until
            .retain(|key, _| !next.contains(key) && terrain.contains_chunk(*key));
        for &key in old {
            if next.contains(&key) || !terrain.contains_chunk(key) {
                continue;
            }
            let from_removed_focus = !removed_foci.is_empty() && {
                let bounds = Bounds {
                    center: Vec3::from_array(key.map(|x| x as f32 * 128.0 + 64.0)),
                    half: Vec3::splat(63.875),
                };
                removed_foci
                    .iter()
                    .any(|&center| bounds.region_distance(center) <= target)
            };
            let grace = if from_removed_focus {
                FOCUS_REMOVAL_GRACE
            } else if self.terrain_in_view.contains(&key) {
                mech::STREAM_VIEW_LINGER
            } else {
                STREAM_OUT_GRACE
            };
            let until = *self.terrain_outside_until.entry(key).or_insert(time + grace);
            if retain || (!self.low_memory && time < until) {
                next.insert(key);
            } else {
                self.terrain_outside_until.remove(&key);
            }
        }
        self.terrain_in_view = in_view;
        if dirty || *old != next {
            let _scope = roblox_editor_core::bench::scope("rep_stream_terrain");
            // Only the chunks streaming in or out change, unless the
            // server's grid did: then any loaded chunk may have.
            let keys: Vec<CellKey> = if dirty {
                old.union(&next).copied().collect()
            } else {
                old.symmetric_difference(&next).copied().collect()
            };
            let fresh = self.terrain_shared.is_none();
            let shared = self.terrain_shared.get_or_insert_with(terrain_store::Shared::new);
            if shared.mirror(terrain, keys, |key| next.contains(&key)) || fresh {
                self.terrain_stand_in = Some(shared.stand_in());
            }
            self.terrain_loaded = next;
        }
    }

    /// The client's terrain as it stands (a copy of the shared grid).
    #[cfg(test)]
    fn client_terrain(&self) -> Option<Voxels> {
        self.terrain_shared.as_ref().map(|s| s.snapshot().0)
    }

    pub fn initial_stream_delivered(&self) -> bool {
        self.joined && self.target_started
    }

    /// Record each batch's last sequence once its arrivals have been enqueued.
    /// Attach continuations keep their parent's sequence. Later writes and
    /// requests cannot postpone an earlier batch. Returns true exactly once
    /// for Workspace.PersistentLoaded.
    pub fn finish_delivery(&mut self, last: u64, first_waiting: Option<u64>, mapped: &roblox_editor_core::RefMap) -> bool {
        let delivered = |through: &mut Option<u64>| {
            let end = *through.get_or_insert(last);
            first_waiting.is_none_or(|seq| seq > end)
        };
        self.requests.retain_mut(|request| {
            if delivered(&mut request.through) {
                let hold = self.request_holds.get_mut(&request.center).unwrap();
                hold.waiting -= 1;
                if !request.complete.swap(true, Ordering::Relaxed) {
                    hold.until = hold.until.max(request.until);
                }
                return false;
            }
            true
        });
        if !self.ready
            && self.initial_stream_delivered()
            && (!self.await_character
                || (self.character.is_some() && mapped.contains_key(&self.character)))
            && delivered(&mut self.initial_through)
            && mapped.contains_key(&self.player)
        {
            self.ready = true;
            return true;
        }
        false
    }

    pub fn atomic(&self, r: Ref) -> bool {
        r == self.character
            || self.indices.get(&r).is_some_and(|&index| {
                let node = &self.nodes[index];
                node.part || matches!(node.mode, Some(1..=3))
            })
    }

    pub fn arrivals(&self, mapped: &roblox_editor_core::RefMap) -> Vec<Ref> {
        self.arrivals_unseen(mapped, &FxHashSet::default())
    }

    pub fn arrivals_unseen(&self, mapped: &roblox_editor_core::RefMap, queued: &FxHashSet<Ref>) -> Vec<Ref> {
        let mut order = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if !self.visible[index] || mapped.contains_key(&node.id) || queued.contains(&node.id) {
                continue;
            }
            let Some(parent) = node.parent else { continue };
            if mapped.contains_key(&self.nodes[parent].id) {
                order.push((self.priority[index], node.id));
            }
        }
        order.sort_by(|(a, _), (b, _)| a.total_cmp(b));
        order.into_iter().map(|(_, r)| r).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Enum, Vector3};
    use rbx_dom_weak::{InstanceBuilder, ustr};

    #[test]
    fn bounds_touching_a_region_face_are_eligible_on_either_side() {
        let region = cell(Vec3::ZERO);
        for x in [-129.0, 193.0] {
            let bounds = Bounds { center: Vec3::new(x, 0.0, 0.0), half: Vec3::ONE };
            assert_eq!(bounds.region_distance(region), 128.0);
            let separated = Bounds { center: bounds.center + Vec3::X * x.signum() * 0.01, ..bounds };
            assert_eq!(separated.region_distance(region), 192.0);
        }
    }

    #[test]
    fn pressure_abandons_temporary_requests_only_for_the_affected_view() {
        let d = Document::new_place();
        let mut a = Streaming::new(&d);
        let mut b = Streaming::new(&d);
        a.player = Ref::new();
        b.player = Ref::new();
        let request = |player| StreamRequest {
            player,
            position: Vec3::X * 1024.,
            complete: Arc::new(AtomicBool::new(false)),
        };
        let pending = request(a.player);
        let concurrent = request(a.player);
        let other = request(b.player);
        assert!(a.update_requests(0., vec![pending.clone()]));
        assert!(b.update_requests(0., vec![other.clone()]));
        a.set_guest_pressure(true);
        a.set_guest_pressure(false);
        assert!(a.update_pressure(Some(false)));
        assert!(a.update_requests(1., vec![concurrent.clone()]));
        assert!(pending.complete.load(Ordering::Relaxed));
        assert!(concurrent.complete.load(Ordering::Relaxed));
        assert!(a.requests.is_empty() && a.request_holds.is_empty());
        assert!(!b.update_requests(1., vec![]));
        assert!(!other.complete.load(Ordering::Relaxed));
        assert_eq!(b.request_holds.len(), 1);
        let during = request(a.player);
        assert!(!a.update_pressure(None));
        assert!(!a.update_requests(2., vec![during.clone()]));
        assert!(during.complete.load(Ordering::Relaxed));
        assert!(a.update_pressure(Some(false)));
        let recovered = request(a.player);
        assert!(a.update_requests(3., vec![recovered.clone()]));
        assert!(!recovered.complete.load(Ordering::Relaxed));
        a.finish_delivery(1, None, &roblox_editor_core::RefMap::default());
        assert!(recovered.complete.load(Ordering::Relaxed));
        assert!(a.update_pressure(Some(true)));
        assert!(a.update_requests(4., vec![]));
        assert!(a.request_holds.is_empty());
    }

    #[test]
    fn streaming_requests_share_interest_but_keep_separate_delivery_and_hold_deadlines() {
        let d = Document::new_place();
        let mut state = Streaming::new(&d);
        state.player = Ref::new();
        let player = state.player;
        let request = |x| StreamRequest {
            player,
            position: Vec3::X * x,
            complete: Arc::new(AtomicBool::new(false)),
        };
        let a = request(0.);
        let b = request(63.);
        let c = request(64.);
        let mapped = roblox_editor_core::RefMap::default();
        let done = |r: &StreamRequest| r.complete.load(Ordering::Relaxed);
        assert!(state.update_requests(0., vec![a.clone()]));
        state.finish_delivery(1, Some(1), &mapped);
        assert!(!state.update_requests(1., vec![b.clone()]));
        assert_eq!(state.request_holds.len(), 1);
        state.finish_delivery(2, Some(2), &mapped);
        assert!(done(&a) && !done(&b));
        assert_eq!(state.requests.len(), 1);
        assert!(state.update_requests(2., vec![c.clone()]));
        assert_eq!(state.request_holds.len(), 2);
        assert!(!state.update_requests(REQUEST_HOLD, Vec::new()));
        assert!(!done(&b) && !done(&c));
        // A call without an explicit timeout can outlive the hold.
        assert!(!state.update_requests(REQUEST_HOLD + 1., Vec::new()));
        assert!(!done(&b) && !done(&c));
        b.complete.store(true, Ordering::Relaxed);
        assert!(state.update_requests(REQUEST_HOLD + 1., Vec::new()));
        assert!(!done(&c));
        assert_eq!(state.request_holds.len(), 1);
        state.finish_delivery(3, None, &mapped);
        assert!(done(&c) && state.requests.is_empty());
        assert!(state.update_requests(REQUEST_HOLD + 2., Vec::new()));
        assert!(state.request_holds.is_empty());
    }

    #[test]
    fn integrity_checks_the_occupied_cells_and_loaded_terrain() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let part = doc.dom.insert(ws, InstanceBuilder::new("Part").with_property("CFrame", CFrame::new(
            Vector3::new(96.0, 32.0, 32.0), CFrame::identity().orientation,
        )));
        let mut state = Streaming::new(&doc);
        state.joined = true;
        state.target_started = true;
        state.integrity = 3;
        state.min_rings = 1;
        let mut mapped: roblox_editor_core::RefMap = state.part_refs()
            .filter(|&r| r != part).map(|r| (r, Ref::new())).collect();
        let focus = |x| Some(Bounds { center: Vec3::new(x, 32.0, 32.0), half: Vec3::ONE });
        // At x=63 the focus ends on the face. Then its leading edge
        // crosses into the unreplicated cell while its center stays put.
        state.update_pause(&doc, &mapped, focus(63.0), None);
        assert!(!state.paused);
        state.update_pause(&doc, &mapped, focus(63.1), None);
        assert!(state.paused);
        state.update_pause(&doc, &mapped, focus(32.0), None);
        assert!(!state.paused);
        state.integrity = 2;
        state.update_pause(&doc, &mapped, focus(32.0), None);
        assert!(state.paused);
        mapped.insert(part, Ref::new());
        state.update_pause(&doc, &mapped, focus(32.0), None);
        assert!(!state.paused);

        let mut terrain = Voxels::empty();
        terrain.fill_box([-4, 0, 0], [-1, 1, 1], roblox_editor_core::terrain::material_index("Rock").unwrap());
        state.integrity = 3;
        state.terrain = Some(terrain);
        state.update_pause(&doc, &mapped, focus(-10.0), None);
        assert!(state.paused);
        state.terrain_loaded.insert([-1, 0, 0]);
        state.update_pause(&doc, &mapped, focus(-10.0), None);
        assert!(!state.paused);
    }

    #[test]
    fn streaming_pause_only_spans_delivered_free_mechanisms() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let part = |x, anchored| InstanceBuilder::new("Part")
            .with_property("Anchored", anchored)
            .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
            .with_property("CFrame", CFrame::new(Vector3::new(x, 32.0, 32.0), CFrame::identity().orientation));
        let focus = d.dom.insert(ws, part(24.0, false));
        let child = d.dom.insert(ws, part(72.0, false));
        let support = d.dom.insert(ws, part(-24.0, true));
        let missing = d.dom.insert(ws, part(96.0, true));
        let mut link = |a, b| {
            let a0 = d.dom.insert(a, InstanceBuilder::new("Attachment"));
            let a1 = d.dom.insert(b, InstanceBuilder::new("Attachment"));
            d.dom.insert(a, InstanceBuilder::new("RopeConstraint")
                .with_property("Attachment0", a0).with_property("Attachment1", a1))
        };
        let rope = link(focus, child);
        link(child, support);
        let mut stream = Streaming::new(&d);
        stream.integrity = 3;
        stream.min_rings = 1;
        stream.joined = true;
        stream.target_started = true;
        let mapped: roblox_editor_core::RefMap = stream.part_refs().filter(|&r| r != missing).map(|r| (r, r)).collect();
        let initial = stream.occupied_bounds(&d, focus, None).unwrap();
        let extent = stream.mechanism_bounds(&d, &d, &mapped, focus, initial);
        stream.update_pause(&d, &mapped, bounds(&d, focus), Some(extent));
        assert!(stream.paused, "the free child reaches the missing region");
        let reverse = stream.occupied_bounds(&d, child, None).unwrap();
        let reverse = stream.mechanism_bounds(&d, &d, &mapped, child, reverse);
        assert_eq!(extent.cells(), reverse.cells());
        assert_eq!(extent.cells(), ([0, 0, 0], [1, 0, 0]), "exclude fixed support");
        // Real replica ids differ. After a teleport the delivered link is
        // valid, but the old child position must not expand a small mechanism.
        let mut server = Document::new_place();
        let ws = server.workspace().unwrap();
        let server_focus = server.dom.insert(ws, part(2080.0, false));
        let server_child = server.dom.insert(ws, part(2088.0, false));
        let c2s = [(focus, server_focus), (child, server_child)].into_iter().collect();
        let moved = stream.occupied_bounds(&server, server_focus, None).unwrap();
        let extent = stream.mechanism_bounds(&server, &d, &c2s, focus, moved);
        assert_eq!(extent.cells(), ([32, 0, 0], [32, 0, 0]));
        server.set_prop_live(server_child, ustr("CFrame"), Variant::CFrame(CFrame::new(
            Vector3::new(2128.0, 32.0, 32.0), CFrame::identity().orientation,
        )));
        let extent = stream.mechanism_bounds(&server, &d, &c2s, focus, moved);
        assert_eq!(extent.cells(), ([32, 0, 0], [33, 0, 0]));

        d.set_prop_live(rope, ustr("Enabled"), Variant::Bool(false));
        let extent = stream.mechanism_bounds(&d, &d, &mapped, focus, initial);
        stream.update_pause(&d, &mapped, bounds(&d, focus), Some(extent));
        assert!(!stream.paused, "disabling the link releases the pause");
        d.set_prop_live(rope, ustr("Enabled"), Variant::Bool(true));
        assert_eq!(stream.mechanism_bounds(&d, &d, &mapped, focus, initial).cells().1[0], 1);
        d.set_prop_live(child, ustr("Anchored"), Variant::Bool(true));
        assert_eq!(stream.mechanism_bounds(&d, &d, &mapped, focus, initial).cells().1[0], 0);
    }

    #[test]
    fn streaming_pause_uses_rigid_assembly_cube_for_non_root_focus() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let frame = |x, y| CFrame::new(Vector3::new(x, y, 32.0), CFrame::identity().orientation);
        let part = |x, y| InstanceBuilder::new("Part")
            .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
            .with_property("CFrame", frame(x, y));
        let root = d.dom.insert(ws, part(60.0, 28.0).with_property("RootPriority", 100i32));
        let focus = d.dom.insert(ws, part(60.0, 36.0));
        d.dom.insert(root, InstanceBuilder::new("Weld")
            .with_property("Part0", root).with_property("Part1", focus)
            .with_property("C0", CFrame::new(Vector3::new(0.0, 8.0, 0.0), CFrame::identity().orientation)));
        let missing = d.dom.insert(ws, part(96.0, 32.0).with_property("Anchored", true));
        let mut p = Physics::new(&mut d);
        p.sync(&mut d);
        assert_eq!(p.ownership_geometry(focus).unwrap().0, root);
        let mut stream = Streaming::new(&d);
        stream.integrity = 3;
        stream.min_rings = 1;
        stream.joined = true;
        stream.target_started = true;
        let mut mapped: roblox_editor_core::RefMap = stream.part_refs()
            .filter(|&r| r != missing).map(|r| (r, Ref::new())).collect();
        let focus_bounds = bounds(&d, focus);
        // Neither part touches the next X cell. The half diagonal of the
        // 2 x 10 x 2 union reaches it from the assembly center.
        for physics in [Some(&p), None] {
            let occupied = stream.occupied_bounds(&d, focus, physics).unwrap();
            assert!((occupied.center - Vec3::new(60.0, 32.0, 32.0)).length() < 0.001);
            assert!((occupied.half - Vec3::splat(27.0_f32.sqrt())).length() < 0.001);
            stream.update_pause(&d, &mapped, focus_bounds, Some(occupied));
            assert!(stream.paused);
        }
        mapped.insert(missing, Ref::new());
        let occupied = stream.occupied_bounds(&d, focus, None);
        stream.update_pause(&d, &mapped, focus_bounds, occupied);
        assert!(!stream.paused);

        // A rigid move reuses local geometry. A member resize rebuilds it.
        d.set_prop_live(root, ustr("CFrame"), Variant::CFrame(frame(32.0, 28.0)));
        d.set_prop_live(focus, ustr("CFrame"), Variant::CFrame(frame(32.0, 36.0)));
        stream.changed(&d, &[RepOp::Moved(root), RepOp::Moved(focus)]);
        assert!(stream.focus_geometry.is_some());
        let occupied = stream.occupied_bounds(&d, focus, None).unwrap();
        assert!((occupied.center.x - 32.0).abs() < 0.001);
        d.set_prop_live(root, ustr("Size"), Variant::Vector3(Vector3::new(16.0, 2.0, 2.0)));
        stream.changed(&d, &[RepOp::Prop(root, "Size".into())]);
        assert!(stream.focus_geometry.is_none());
        assert!(stream.occupied_bounds(&d, focus, None).unwrap().half.x > 8.0);
    }

    #[test]
    fn streaming_pause_uses_part_for_radius_and_shape_for_singleton() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let part = d.dom.insert(ws, InstanceBuilder::new("Part")
            .with_property("Shape", Enum::from_u32(0))
            .with_property("Size", Vector3::new(2.0, 20.0, 10.0))
            .with_property("CFrame", CFrame::new(Vector3::new(32.0, 32.0, 32.0), CFrame::identity().orientation)));
        let mut stream = Streaming::new(&d);
        stream.integrity = 3;
        stream.min_rings = 1;
        let focus = bounds(&d, part).unwrap();
        let sphere = stream.occupied_bounds(&d, part, None).unwrap();
        assert_eq!(sphere.half, Vec3::splat(3.0_f32.sqrt()));
        // The union of an off-center assembly can exceed the minimum
        // cube of the focus part even when it fits around its own center.
        let oversized = Bounds { center: Vec3::new(96.0, 32.0, 32.0), half: Vec3::splat(65.0) };
        assert_eq!(stream.required_area(focus, Some(oversized)), Some(([-1; 3], [1; 3])));
        let edge = Bounds { center: Vec3::splat(1_000_000.0), half: Vec3::splat(32.0) };
        assert_eq!(stream.required_area(edge, Some(edge)), Some(([15624; 3], [15624; 3])));
    }

    #[test]
    fn removing_a_subtree_keeps_surviving_indices() {
        for destroy in [false, true] {
            let mut doc = Document::new_place();
            let workspace = doc.workspace().unwrap();
            let folder = doc.dom.insert(workspace, InstanceBuilder::new("Folder"));
            let part = doc.dom.insert(
                folder,
                InstanceBuilder::new("Part")
                    .with_property("CFrame", Variant::CFrame(CFrame::identity())),
            );
            // Keep the removal below the index compaction threshold.
            for _ in 0..4 {
                doc.dom.insert(workspace, InstanceBuilder::new("Folder"));
            }
            let sibling = doc.dom.insert(workspace, InstanceBuilder::new("Folder"));
            let mut state = Streaming::new(&doc);
            let sibling_index = state.indices[&sibling];

            if destroy {
                doc.dom.destroy(folder);
                state.changed(&doc, &[RepOp::Destroy(folder), RepOp::Parent(folder)]);
            } else {
                doc.dom.transfer_within(folder, Ref::none());
                state.changed(&doc, &[RepOp::Parent(folder)]);
            }
            state.step(&doc, 1.0, Vec::new(), &Default::default(), None, None);

            assert_eq!(state.indices[&sibling], sibling_index);
            assert!(!state.indices.contains_key(&folder));
            assert!(!state.indices.contains_key(&part));
            assert!(!state.parts.contains_key(&part));
            assert!(state.cells.values().all(|bucket| !bucket.contains(&part)));

            if !destroy {
                doc.dom.transfer_within(folder, workspace);
                state.changed(&doc, &[RepOp::Parent(folder)]);
                state.step(&doc, 1.25, Vec::new(), &Default::default(), None, None);
                assert!(state.parts.contains_key(&part));
            }
        }
    }

    /// Instances put in and taken out where they stand leave what a walk of
    /// the whole Workspace after every change does, and stream the same ones in
    /// the same order.
    #[test]
    fn the_index_kept_through_edits_equals_one_made_anew() {
        for (behavior, stream_out) in [(0, 2), (2, 2), (2, 1)] {
            let points: Vec<Vec3> = (0..12).map(|i| Vec3::X * (i as f32 * 90.0)).collect();
            let (mut doc, mut kept, parts, root, _) = sight_place(&points, stream_out);
            let ws = doc.workspace().unwrap();
            put(&mut doc, &mut kept, ws, "ModelStreamingBehavior", Enum::from_u32(behavior));
            let away = doc.find_child(doc.dom.root_ref(), "ReplicatedStorage").unwrap();
            let start = |doc: &Document, player: Ref| {
                let mut state = Streaming::new(doc);
                state.player = player;
                state.memory_check_at = f64::INFINITY;
                state
            };
            let player = kept.player;
            let (mut kept, mut anew) = (start(&doc, player), start(&doc, player));
            let mut seed = 5u32;
            let mut next = |n: usize| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as usize % n
            };
            let at = |x: usize| CFrame::new(Vector3::new(x as f32 * 40.0, 0.0, 0.0), CFrame::identity().orientation);
            let part = |x: usize| {
                InstanceBuilder::new("Part").with_property("CFrame", at(x)).with_property("Size", Vector3::new(4.0, 4.0, 4.0))
            };
            let mut models: Vec<Ref> = (0..5)
                .map(|m| doc.dom.insert(ws, InstanceBuilder::new("Model").with_property("ModelStreamingMode", Enum::from_u32(m))))
                .collect();
            let mut all = parts;
            let mut mapped = roblox_editor_core::RefMap::default();
            let (mut whole, mut steps_in) = (0, 0);
            for step in 0..900 {
                let mut ops = Vec::new();
                for _ in 0..1 + next(3) {
                    let r = all[next(all.len())];
                    let m = models[next(models.len())];
                    let out = !doc.is_ancestor(ws, r);
                    match next(16) {
                        // A tree arrives: in the Workspace, in a model, in a part.
                        0..=4 => {
                            let to = [ws, m, m, r][next(4)];
                            let (a, b) = (part(next(30)), part(next(30)));
                            let (a_ref, b_ref) = (a.referent(), b.referent());
                            let weld = InstanceBuilder::new("WeldConstraint").with_property("Part0", a_ref).with_property("Part1", b_ref);
                            let mode = Enum::from_u32(next(5) as u32);
                            let model = InstanceBuilder::new("Model").with_property("ModelStreamingMode", mode);
                            let model = if next(3) == 0 { model.with_child(weld) } else { model };
                            let top = doc.dom.insert(to, model.with_child(a).with_child(b));
                            ops.push(RepOp::Parent(top));
                            // (each of its instances may be told of too)
                            if next(2) == 0 {
                                ops.push(RepOp::Parent(b_ref));
                            }
                            models.push(top);
                            all.extend([a_ref, b_ref]);
                        }
                        5 | 6 if models.len() > 6 => {
                            let gone = models[next(models.len())];
                            ops.push(RepOp::Destroy(gone));
                            doc.dom.destroy(gone);
                            models.retain(|&x| doc.exists(x));
                            all.retain(|&x| doc.exists(x));
                            mapped.retain(|&x, _| doc.exists(x));
                        }
                        7 => {
                            doc.dom.transfer_within(r, if out { ws } else { away });
                            ops.push(RepOp::Parent(r));
                        }
                        // Between models, and out and in again.
                        8 if r != m && !doc.is_ancestor(r, m) => {
                            doc.dom.transfer_within(r, m);
                            ops.push(RepOp::Parent(r));
                        }
                        9 if !out => {
                            let home = doc.dom.get_by_ref(r).unwrap().parent();
                            doc.dom.transfer_within(r, away);
                            doc.dom.transfer_within(r, home);
                            ops.extend([RepOp::Parent(r), RepOp::Parent(r)]);
                        }
                        10 | 11 => {
                            doc.dom.get_by_ref_mut(r).unwrap().properties.insert(ustr("CFrame"), at(next(30)).into());
                            ops.push(RepOp::Moved(r));
                        }
                        12 => {
                            let size = Vector3::new(4.0, 4.0, [4.0, 200.0, 2000.0][next(3)]);
                            doc.dom.get_by_ref_mut(r).unwrap().properties.insert(ustr("Size"), size.into());
                            ops.push(RepOp::Prop(r, ustr("Size")));
                        }
                        13 => {
                            let on = next(2) == 0;
                            doc.dom.get_by_ref_mut(r).unwrap().properties.insert(ustr("Anchored"), on.into());
                            ops.push(RepOp::Prop(r, ustr("Anchored")));
                        }
                        14 => {
                            let mode = Enum::from_u32(next(5) as u32);
                            doc.dom.get_by_ref_mut(m).unwrap().properties.insert(ustr("ModelStreamingMode"), mode.into());
                            ops.push(RepOp::Prop(m, ustr("ModelStreamingMode")));
                        }
                        15 => {
                            doc.dom.get_by_ref_mut(m).unwrap().properties.insert(ustr("PrimaryPart"), Variant::Ref(r));
                            ops.push(RepOp::Prop(m, ustr("PrimaryPart")));
                        }
                        _ => {}
                    }
                }
                if step % 40 == 0 {
                    doc.dom.get_by_ref_mut(root).unwrap().properties.insert(ustr("CFrame"), at(next(30)).into());
                    ops.push(RepOp::Moved(root));
                }
                doc.mark_tree(ws);
                kept.changed(&doc, &ops);
                anew.changed(&doc, &ops);
                if !kept.topology_dirty && !kept.entered.is_empty() {
                    steps_in += 1;
                }
                // (one that lets go of its emptied places walks everything too)
                anew.topology_dirty |= !anew.entered.is_empty() || kept.topology_dirty;
                whole += usize::from(anew.topology_dirty);
                let time = 1.0 + step as f64 * 0.3;
                let changed = [&mut kept, &mut anew].map(|s| s.step(&doc, time, Vec::new(), &mapped, None, None));
                assert_eq!(changed[0], changed[1], "step {step}");
                let look = |s: &Streaming| {
                    let nodes: Vec<_> = (0..s.nodes.len())
                        .filter(|&i| s.nodes[i].id.is_some())
                        .map(|i| {
                            let n = &s.nodes[i];
                            assert_eq!(s.indices[&n.id], i);
                            let parent = n.parent.map(|p| s.nodes[p].id);
                            (n.id, parent, n.depth, n.part, n.mode, s.visible[i], s.priority[i].to_bits())
                        })
                        .collect();
                    assert_eq!(nodes.len(), s.indices.len());
                    let mut places: Vec<_> = s.cells.iter().flat_map(|(k, c)| c.iter().map(move |r| (*r, *k))).collect();
                    places.extend(s.large.iter().map(|r| (*r, [i32::MAX; 3])));
                    places.sort_by_key(|(r, cell)| (r.to_string(), *cell));
                    let mut bounds: Vec<_> = s.parts.iter().map(|(r, b)| (*r, format!("{:?} {:?}", b.center, b.half))).collect();
                    bounds.sort_by_key(|(r, _)| r.to_string());
                    let mut assemblies = s.assemblies.clone();
                    assemblies.iter_mut().for_each(|a| a.sort_by_key(Ref::to_string));
                    assemblies.sort_by_key(|a| a.first().map(Ref::to_string));
                    (nodes, places, bounds, assemblies, s.has_assembly_joints, s.has_mechanical_joints)
                };
                assert_eq!(look(&kept), look(&anew), "step {step}");
                assert_eq!(kept.departures, anew.departures, "step {step}");
                let arrivals = kept.arrivals(&mapped);
                assert_eq!(arrivals, anew.arrivals(&mapped), "step {step}");
                for r in std::mem::take(&mut kept.departures) {
                    mapped.remove(&r);
                }
                anew.departures.clear();
                mapped.insert(ws, ws);
                mapped.extend(arrivals.into_iter().take(6).map(|r| (r, r)));
            }
            assert!(steps_in > 100 && whole > steps_in, "{steps_in} of {whole} without a walk of everything");
        }
    }

    #[test]
    fn guest_pressure_cannot_clear_host_pressure_or_force_repeated_rebuilds() {
        let mut state = Streaming::new(&Document::new_place());
        assert!(state.update_pressure(Some(true)));
        state.set_guest_pressure(false);
        assert!(!state.update_pressure(None));
        assert!(state.low_memory);
        assert!(!state.update_pressure(Some(true)));

        // A short warning still gets one interest update if its recovery
        // was already in flight when the host checked its own memory.
        assert!(state.update_pressure(Some(false)));
        state.set_guest_pressure(true);
        state.set_guest_pressure(false);
        assert!(state.update_pressure(Some(false)));
        assert!(state.low_memory);
        for _ in 0..15 {
            state.set_guest_pressure(true);
            assert!(!state.update_pressure(None));
            state.set_guest_pressure(false);
            assert!(!state.update_pressure(None));
        }
        assert!(state.update_pressure(Some(false)));
        assert!(!state.low_memory);

        state.set_guest_pressure(true);
        assert!(state.update_pressure(None));
        assert!(!state.update_pressure(Some(false)));
        assert!(state.low_memory);
    }

    #[test]
    fn default_stream_out_uses_minimum_radius_under_memory_pressure() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let part_at = |x| {
            InstanceBuilder::new("Part").with_property(
                "CFrame",
                Variant::CFrame(CFrame::new(
                    Vector3::new(x, 0.0, 0.0),
                    CFrame::identity().orientation,
                )),
            )
        };
        let near = doc.dom.insert(ws, part_at(32.0));
        let target = doc.dom.insert(ws, part_at(320.0));
        let ws_props = &mut doc.dom.get_by_ref_mut(ws).unwrap().properties;
        ws_props.insert(ustr("StreamingMinRadius"), Variant::Int32(64));
        ws_props.insert(ustr("StreamingTargetRadius"), Variant::Int32(512));
        ws_props.insert(ustr("StreamOutBehavior"), Variant::Enum(Enum::from_u32(0)));

        let mut state = Streaming::new(&doc);
        state.spawn_focus = Some(Vec3::ZERO);
        state.memory_check_at = f64::INFINITY;
        state.step(&doc, 1.0, Vec::new(), &Default::default(), None, None);
        state.step(&doc, 1.25, Vec::new(), &Default::default(), None, None);
        assert!(state.allowed(near) && state.allowed(target));

        state.set_guest_pressure(true);
        state.set_guest_pressure(false);
        assert!(state.step(&doc, 1.26, Vec::new(), &Default::default(), None, None));
        assert!(state.allowed(near));
        assert!(!state.allowed(target));

        assert!(state.update_pressure(Some(false)));
        state.focus_dirty = true;
        state.step(&doc, 2.0, Vec::new(), &Default::default(), None, None);
        assert!(state.allowed(target));
    }

    /// A place with parts at these points, streaming at radii 64 and 256,
    /// and a player whose character stands at the origin.
    fn sight_place(points: &[Vec3], stream_out: u32) -> (Document, Streaming, Vec<Ref>, Ref, Ref) {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let part = |p: Vec3| {
            let at = CFrame::new(Vector3::new(p.x, p.y, p.z), CFrame::identity().orientation);
            InstanceBuilder::new("Part").with_property("CFrame", at).with_property("Size", Vector3::new(4.0, 4.0, 4.0))
        };
        let parts = points.iter().map(|&p| doc.dom.insert(ws, part(p))).collect();
        let character = doc.dom.insert(ws, InstanceBuilder::new("Model"));
        let root = doc.dom.insert(character, part(Vec3::ZERO).with_name("HumanoidRootPart"));
        let human = doc.dom.insert(character, InstanceBuilder::new("Humanoid").with_property("Health", 100.0f32));
        let players = doc.dom.root_ref();
        let player = doc.dom.insert(players, InstanceBuilder::new("Player").with_property("Character", character));
        let props = &mut doc.dom.get_by_ref_mut(ws).unwrap().properties;
        props.insert(ustr("StreamingMinRadius"), Variant::Int32(64));
        props.insert(ustr("StreamingTargetRadius"), Variant::Int32(256));
        props.insert(ustr("StreamOutBehavior"), Variant::Enum(Enum::from_u32(stream_out)));
        let mut state = Streaming::new(&doc);
        state.player = player;
        state.memory_check_at = f64::INFINITY;
        (doc, state, parts, root, human)
    }

    fn put(doc: &mut Document, state: &mut Streaming, r: Ref, name: &str, value: impl Into<Variant>) {
        doc.dom.get_by_ref_mut(r).unwrap().properties.insert(ustr(name), value.into());
        state.focus_dirty = true;
    }

    fn go(doc: &Document, state: &mut Streaming, time: f64) {
        state.step(doc, time, Vec::new(), &Default::default(), None, None);
    }

    fn facing(look: Vec3) -> View {
        View { eye: [0.0; 3], look: look.to_array(), up: [0.0, 1.0, 0.0], tan: [1.2, 0.7], range: 100_000.0 }
    }

    #[test]
    fn a_player_streams_the_view_of_their_camera() {
        let points = [Vec3::X * 5000.0, Vec3::X * -5000.0, Vec3::X * 100.0, Vec3::X * 101_000.0];
        for (mode, seen) in [(0, false), (1, true), (2, false), (3, false)] {
            let (mut doc, mut state, parts, _, _) = sight_place(&points, 2);
            let player = state.player;
            put(&mut doc, &mut state, player, "FrustumStreaming", Enum::from_u32(mode));
            state.set_view(Some(facing(Vec3::X)));
            for i in 0..20 {
                go(&doc, &mut state, 1.0 + i as f64 * 0.25);
            }
            assert_eq!(parts.iter().map(|&r| state.allowed(r)).collect::<Vec<_>>(), [seen, false, true, false], "mode {mode}");
            if mode != 1 {
                continue;
            }
            // Turned round: the old view lingers for 1.5 seconds.
            state.set_view(Some(facing(-Vec3::X)));
            go(&doc, &mut state, 10.0);
            assert!(state.allowed(parts[0]) && state.allowed(parts[1]));
            go(&doc, &mut state, 11.4);
            assert!(state.allowed(parts[0]));
            go(&doc, &mut state, 11.6);
            assert!(!state.allowed(parts[0]) && state.allowed(parts[1]) && state.allowed(parts[2]));
            // A draw distance within the target radius turns it off.
            state.set_view(Some(View { range: 200.0, ..facing(-Vec3::X) }));
            go(&doc, &mut state, 12.0);
            go(&doc, &mut state, 13.6);
            assert!(!state.allowed(parts[1]));
        }
    }

    #[test]
    fn a_view_left_behind_stays_until_memory_runs_low() {
        let (mut doc, mut state, parts, _, _) = sight_place(&[Vec3::X * 5000.0, Vec3::X * -5000.0], 0);
        let player = state.player;
        put(&mut doc, &mut state, player, "FrustumStreaming", Enum::from_u32(1));
        state.set_view(Some(facing(Vec3::X)));
        go(&doc, &mut state, 1.0);
        go(&doc, &mut state, 2.0);
        state.set_view(Some(facing(-Vec3::X)));
        go(&doc, &mut state, 3.0);
        go(&doc, &mut state, 30.0);
        assert!(state.allowed(parts[0]) && state.allowed(parts[1]));
        state.set_guest_pressure(true);
        go(&doc, &mut state, 31.0);
        go(&doc, &mut state, 32.0);
        assert!(!state.allowed(parts[0]) && state.allowed(parts[1]));
    }

    #[test]
    fn automatic_view_streaming_starts_for_a_zoom_a_far_camera_and_a_fast_drive() {
        let zoom = View { tan: [0.2, 0.1], ..facing(Vec3::X) };
        let away = View { eye: [0.0, 600.0, 0.0], ..facing(Vec3::X) };
        for (view, speed) in [(zoom, 0.0), (away, 0.0), (facing(Vec3::X), 120.0)] {
            let (mut doc, mut state, parts, root, _) = sight_place(&[Vec3::X * 5000.0], 2);
            let player = state.player;
            put(&mut doc, &mut state, player, "FrustumStreaming", Enum::from_u32(3));
            state.set_view(Some(view));
            for i in 0..=8 {
                let t = i as f64 * 0.25;
                let at = CFrame::new(Vector3::new(speed * t as f32, 0.0, 0.0), CFrame::identity().orientation);
                put(&mut doc, &mut state, root, "CFrame", at);
                go(&doc, &mut state, 1.0 + t);
                assert!(i > 1 || !state.allowed(parts[0]), "starts after a delay");
            }
            assert!(state.allowed(parts[0]), "{view:?} at {speed}");
        }
    }

    #[test]
    fn the_middle_of_a_view_comes_first_at_its_whole_depth() {
        let view = facing(Vec3::X);
        let at = |p| view.order(p, Vec3::splat(32.0));
        let (near, far, side) = (at(Vec3::X * 500.0), at(Vec3::X * 90_000.0), at(Vec3::new(500.0, 0.0, 400.0)));
        assert!(near < far && far < side && near.is_some(), "{near:?} {far:?} {side:?}");
        assert_eq!(at(Vec3::new(500.0, 0.0, 900.0)), None);
        assert_eq!(at(Vec3::X * -100.0), None);
        assert!(!View { look: [f32::NAN, 0.0, 0.0], ..view }.valid() && view.valid());
    }

    #[test]
    fn predictions_hold_spawns_after_a_death_and_a_place_just_left() {
        for on in [false, true] {
            let (home, spawn) = (Vec3::X * 20.0, Vec3::Z * 5000.0);
            let (mut doc, mut state, parts, root, human) = sight_place(&[home, spawn], 2);
            let ws = doc.workspace().unwrap();
            put(&mut doc, &mut state, ws, "PredictiveStreamingMode", Enum::from_u32(on as u32));
            let cf = CFrame::new(Vector3::new(0.0, 0.0, 5000.0), CFrame::identity().orientation);
            doc.dom.insert(ws, InstanceBuilder::new("SpawnLocation").with_property("CFrame", cf));
            go(&doc, &mut state, 1.0);
            go(&doc, &mut state, 2.0);
            assert!(state.allowed(parts[0]) && !state.allowed(parts[1]));
            put(&mut doc, &mut state, human, "Health", 0.0f32);
            go(&doc, &mut state, 3.0);
            assert_eq!(state.allowed(parts[1]), on);
            // The guess ends after 10 seconds, its content 5 later.
            for i in 0..18 {
                go(&doc, &mut state, 4.0 + i as f64);
            }
            assert!(!state.allowed(parts[1]));
            let away = CFrame::new(Vector3::new(-9000.0, 0.0, 0.0), CFrame::identity().orientation);
            put(&mut doc, &mut state, root, "CFrame", away);
            go(&doc, &mut state, 22.0);
            go(&doc, &mut state, 28.0);
            assert_eq!(state.allowed(parts[0]), on, "the place left stays past the usual 5 seconds");
            for i in 0..12 {
                go(&doc, &mut state, 29.0 + i as f64);
            }
            assert!(!state.allowed(parts[0]));
        }
    }

    #[test]
    fn predictions_leave_places_with_a_focus_of_their_own_and_low_memory_alone() {
        let (mut doc, mut state, _, _, human) = sight_place(&[Vec3::ZERO], 2);
        let ws = doc.workspace().unwrap();
        put(&mut doc, &mut state, ws, "PredictiveStreamingMode", Enum::from_u32(1));
        let cf = CFrame::new(Vector3::new(0.0, 0.0, 5000.0), CFrame::identity().orientation);
        let spawn = doc.dom.insert(ws, InstanceBuilder::new("SpawnLocation").with_property("CFrame", cf));
        go(&doc, &mut state, 1.0);
        state.topology_dirty = true;
        state.extra_foci.insert(spawn, None);
        go(&doc, &mut state, 1.5);
        put(&mut doc, &mut state, human, "Health", 0.0f32);
        go(&doc, &mut state, 2.0);
        assert!(state.foresight.guesses.is_empty());
        state.extra_foci.clear();
        put(&mut doc, &mut state, human, "Health", 100.0f32);
        go(&doc, &mut state, 3.0);
        state.set_guest_pressure(true);
        put(&mut doc, &mut state, human, "Health", 0.0f32);
        go(&doc, &mut state, 4.0);
        go(&doc, &mut state, 5.0);
        assert!(state.foresight.guesses.is_empty());
    }

    #[test]
    fn streamed_terrain_by_chunk_is_a_full_rebuild() {
        use roblox_editor_core::terrain::{self, dirty_solid_chunks, dirty_water_chunks};
        use roblox_editor_core::terrain_store::{resolve, Update};
        let rock = terrain::material_index("Rock").unwrap();
        let water = terrain::material_index("Water").unwrap();
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let t = match doc.find_child(ws, "Terrain") {
            Some(t) => t,
            None => doc.dom.insert(ws, InstanceBuilder::new("Terrain").with_name("Terrain")),
        };
        let set_grid = |doc: &mut Document, v: &Voxels| {
            let blob = rbx_dom_weak::types::BinaryString::from(v.encode());
            doc.dom.get_by_ref_mut(t).unwrap().properties.insert(ustr("SmoothGrid"), Variant::BinaryString(blob));
        };
        // a road of rock 32 chunks long, with pools of water along it
        let mut server = Voxels::empty();
        server.fill_box([-512, 0, -16], [512, 2, 16], rock);
        for x in (-500..500).step_by(96) {
            server.fill_box([x, 2, -4], [x + 8, 3, 4], water);
        }
        set_grid(&mut doc, &server);
        let ws_props = &mut doc.dom.get_by_ref_mut(ws).unwrap().properties;
        ws_props.insert(ustr("StreamingMinRadius"), Variant::Int32(64));
        ws_props.insert(ustr("StreamingTargetRadius"), Variant::Int32(256));
        // Opportunistic: chunks left behind stream out after the grace
        ws_props.insert(ustr("StreamOutBehavior"), Variant::Enum(Enum::from_u32(2)));

        let mut state = Streaming::new(&doc);
        state.memory_check_at = f64::INFINITY;
        // a reader following the client's grid by chunk, as physics does
        let mut reader: Option<(Voxels, u64)> = None;
        let mut prev_full = Voxels::empty();
        let mut writes = 0;
        for i in 0..40 {
            let time = 1.0 + i as f64;
            state.spawn_focus = Some(Vec3::new(1800.0 - 100.0 * i as f32, 8.0, 0.0));
            if i == 20 {
                // the server's grid changes under loaded chunks and far away
                let at = (1800.0 - 100.0 * i as f32) as i32 / 4;
                server.fill_box([at - 6, 0, -6], [at + 6, 2, 6], 0);
                server.fill_box([at - 2, 1, -2], [at + 2, 2, 2], water);
                server.fill_box([400, 0, 400], [404, 2, 404], rock);
                set_grid(&mut doc, &server);
                state.changed(&doc, &[RepOp::Prop(t, "SmoothGrid".into())]);
            }
            state.step(&doc, time, Vec::new(), &Default::default(), None, None);
            let full = Voxels::decode(&server.encode_where(|k| state.terrain_loaded.contains(&k))).unwrap();
            let client = state.client_terrain().unwrap();
            assert_eq!(client.encode(), full.encode(), "step {i}: the client's grid is the loaded chunks");
            assert_eq!(client.count(), full.count());
            if let Some(stand_in) = state.terrain_stand_in.take() {
                writes += 1;
                let shared = resolve(&stand_in).unwrap().unwrap();
                match &mut reader {
                    None => reader = Some(shared.snapshot()),
                    Some((copy, synced)) => match shared.update(copy, synced) {
                        Update::Chunks(changes) => {
                            assert_eq!(changes.solid, dirty_solid_chunks(&prev_full, &full), "step {i}");
                            assert_eq!(changes.water, dirty_water_chunks(&prev_full, &full), "step {i}");
                        }
                        other => panic!("step {i}: {other:?}"),
                    },
                }
                assert_eq!(reader.as_ref().unwrap().0.encode(), full.encode());
                prev_full = full;
            }
        }
        assert!(writes > 10, "the road streamed in and out chunk by chunk ({writes} writes)");
        assert!(prev_full.chunk_count() < server.chunk_count(), "chunks left behind streamed out");
    }

    #[test]
    fn streaming_radii_clamp_before_selection_and_minimum_pause() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let part = |x| InstanceBuilder::new("Part").with_property("CFrame", CFrame::new(
            Vector3::new(x, 32.0, 32.0), CFrame::identity().orientation,
        ));
        let first = doc.dom.insert(ws, part(96.0));
        let second = doc.dom.insert(ws, part(160.0));
        let props = &mut doc.dom.get_by_ref_mut(ws).unwrap().properties;
        props.insert(ustr("StreamingIntegrityMode"), Variant::Enum(Enum::from_u32(2)));
        props.insert(ustr("StreamingMinRadius"), Variant::Int32(32));
        props.insert(ustr("StreamingTargetRadius"), Variant::Int32(32));
        let mut state = Streaming::new(&doc);
        state.spawn_focus = Some(Vec3::splat(32.0));
        state.memory_check_at = f64::INFINITY;
        state.joined = true;
        let mut mapped: roblox_editor_core::RefMap = state.part_refs()
            .filter(|&r| r != first && r != second).map(|r| (r, Ref::new())).collect();
        state.step(&doc, 1.0, Vec::new(), &mapped, None, None);
        state.step(&doc, 1.25, Vec::new(), &mapped, None, None);
        assert!(state.allowed(first) && !state.allowed(second));
        let focus = Some(Bounds { center: Vec3::splat(32.0), half: Vec3::ONE });
        state.update_pause(&doc, &mapped, focus, None);
        assert!(state.paused);
        mapped.insert(first, Ref::new());
        state.update_pause(&doc, &mapped, focus, None);
        assert!(!state.paused);

        // Increasing the minimum beyond an already smaller target must
        // expand both the eligible set and the required coverage.
        doc.dom.get_by_ref_mut(ws).unwrap().properties.insert(ustr("StreamingMinRadius"), Variant::Int32(128));
        state.changed(&doc, &[RepOp::Prop(ws, "StreamingMinRadius".into())]);
        state.step(&doc, 1.5, Vec::new(), &mapped, None, None);
        assert!(state.allowed(second));
        state.update_pause(&doc, &mapped, focus, None);
        assert!(state.paused);
    }

    #[test]
    fn streaming_radius_pause_accepts_exactly_the_minimum_on_either_face() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        // Three delivered regions span [-64, 128]. The next parts in both
        // directions are still in flight. Keep the focus stationary at each
        // boundary before moving a fraction of a stud into the next region.
        let mut missing = Vec::new();
        for x in [-96.0, 160.0] {
            missing.push(doc.dom.insert(ws, InstanceBuilder::new("Part").with_property("CFrame", CFrame::new(
                Vector3::new(x, 32.0, 32.0), CFrame::identity().orientation,
            ))));
        }
        let mut state = Streaming::new(&doc);
        state.joined = true;
        state.target_started = true;
        state.min_rings = 1;
        let mapped = state.part_refs().filter(|r| !missing.contains(r)).map(|r| (r, Ref::new())).collect();
        for mode in [2, 3] {
            state.integrity = mode;
            for (x, paused) in [(0.0, false), (-0.125, true), (64.0, false), (64.125, true), (64.0, false)] {
                let focus = Bounds { center: Vec3::new(x, 32.0, 32.0), half: Vec3::ONE };
                // A tall assembly makes mode 3 fall back to the radius test.
                let tall = Bounds { half: Vec3::new(1.0, 145.0, 1.0), ..focus };
                state.update_pause(&doc, &mapped, Some(focus), Some(tall));
                assert_eq!(state.paused, paused, "mode {mode}, X = {x}");
            }
        }
        // A normal-sized mode 3 assembly can occupy the next region
        // exactly at the minimum radius. Check its whole extent as before.
        let focus = Bounds { center: Vec3::new(64.0, 32.0, 32.0), half: Vec3::ONE };
        let occupied = Bounds { center: Vec3::new(97.0, 32.0, 32.0), half: Vec3::splat(34.0) };
        state.update_pause(&doc, &mapped, Some(focus), Some(occupied));
        assert!(state.paused);
    }

    #[test]
    fn streaming_radius_bounds_preserve_in_range_values() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        for name in ["StreamingMinRadius", "StreamingTargetRadius"] {
            for (value, expected) in [(i32::MIN, 64), (64, 64), (96, 96), (i32::MAX, 2_097_088)] {
                doc.dom.get_by_ref_mut(ws).unwrap().properties.insert(ustr(name), Variant::Int32(value));
                assert_eq!(radius(&doc, ws, name, 0.0), expected as f32);
            }
        }
    }
}
