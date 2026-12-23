//! Animation Graph playback: every node kind of `Enum.AnimationNodeType`,
//! parameters, expressions and state machines. The graph is a zero-length
//! AnimationClip with its own priority. Its clips use the normal sequence
//! cache and pose sampler, with a separate clock per node per track.
//!
//! The behaviour follows create.roblox.com/docs/animation/graph-editor and
//! the page of `Enum.AnimationNodeType`. Points that neither documents are
//! marked "estimate" here and in docs/MECHANICS.md.

#[path = "anim_expr.rs"]
mod anim_expr;
#[path = "anim_nodes.rs"]
mod anim_nodes;

use std::sync::Arc;

use anim_expr::{CompiledExpr, ExprVal, ParamTable};
use anim_nodes::{Clip, Edge, Kind, Node, Slot};
use super::{Lua, Mat3, Quat, Rc, Seq, Table, Value, Xform, me_ref, tracks};
use crate::anim_replicate::{GraphUpdates, Parameter};

const MAX_DEPTH: usize = 16;
/// Blends that one node keeps while it switches again before a blend ends.
/// The oldest one is dropped beyond this (estimate).
const MAX_LAYERS: usize = 4;
const NONE: u16 = u16::MAX;

pub(super) struct GraphPlayback {
    pub graph_id: String,
    pub updates: GraphUpdates,
    params: ParamTable,
    nodes: Vec<Node>,
    states: Vec<NodeState>,
    clips: Vec<Clip>,
    pending: usize,
    samples: Vec<Sample>,
    /// A parameter changed since the last update.
    stale: bool,
    /// An expression draws random numbers, so it changes without a parameter.
    volatile: bool,
}

/// A prefix program: an operator precedes its operands, a clip stands alone.
/// An operator on two clips is stored on the first of them.
struct Sample {
    clip: Option<usize>,
    op: Option<Composition>,
}

/// Reads a state from the network: too short, or not finite, is `None`.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take().map(u8::from_le_bytes)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        self.take().map(f32::from_le_bytes).filter(|v| v.is_finite())
    }
}

/// Everything about a node that changes while it plays.
#[derive(Clone, Copy, Debug)]
struct NodeState {
    clock: ClipClock,
    /// Inputs that are blending into each other, oldest first. The last one
    /// is the active input.
    layers: [Layer; MAX_LAYERS],
    count: u8,
    /// Inputs (random) or whole cycles (sequence) played so far.
    played: u32,
    /// A finite sequence reached its last input.
    last: bool,
    /// `Trigger` of a OneShotNode at the previous update.
    trigger: bool,
    shot: Shot,
    /// Common phase of a synchronized blend's inputs, 0 to 1.
    phase: f32,
    rng: u64,
}

#[derive(Clone, Copy, Debug)]
struct Layer {
    input: u16,
    elapsed: f32,
    duration: f32,
    cubic: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Shot {
    phase: Phase,
    elapsed: f32,
    /// Weight at the start of this phase, and now.
    from: f32,
    weight: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    In,
    Out,
}

#[derive(Clone, Copy, Debug, Default)]
struct ClipClock {
    elapsed: f32,
    duration: f32,
    previous: f32,
    time: f32,
    reversed: bool,
    returning: bool,
    finished: bool,
    /// Completed one full loop since it started.
    looped: bool,
}

impl ClipClock {
    fn root_move(&self, vals: &anim_nodes::Vals, length: f32) -> RootMove {
        let (from, to) = (self.previous as f64, self.time as f64);
        let backward = self.reversed ^ self.returning;
        // Against its direction a looping clip only moves by starting anew.
        let anew = vals.play_mode == 0 && if backward { to > from } else { to < from };
        let (start, end) = vals.range(length);
        let (start, end) = (start as f64, end as f64);
        let wrap = anew.then_some(if backward { (start, end) } else { (end, start) });
        RootMove { from, to, wrap }
    }
}

/// The stretch of a clip that one update played. `wrap` holds the time where
/// it left the clip and the time where it came in again.
#[derive(Clone, Copy, Debug)]
pub(super) struct RootMove {
    pub from: f64,
    pub to: f64,
    pub wrap: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
pub(super) struct GraphClock(Box<[NodeState]>);

/// How far a subtree is, for sequences, transitions and synchronized blends.
#[derive(Clone, Copy, Debug)]
struct Timing {
    /// Seconds of the node's own time for one cycle, and from its start.
    duration: f32,
    elapsed: f32,
    /// Seconds until the cycle ends.
    remaining: f32,
    /// Finished, or completed at least one loop.
    complete: bool,
    /// Finished and holding still.
    held: bool,
}

impl Timing {
    const UNKNOWN: Self =
        Self { duration: 0.0, elapsed: 0.0, remaining: f32::INFINITY, complete: false, held: false };

    fn scaled(self, rate: f32) -> Self {
        let rate = rate.abs();
        if rate <= 0.0 {
            return Self { duration: 0.0, elapsed: 0.0, remaining: f32::INFINITY, ..self };
        }
        Self {
            duration: self.duration / rate,
            elapsed: self.elapsed / rate,
            remaining: self.remaining / rate,
            ..self
        }
    }
}

// Keep the clip alive through callbacks that can replace or restart its track.
type MarkerFrames = Vec<(Rc<Seq>, usize)>;

/// Whether Rust's bounded compiler takes an expression over these parameters.
pub(super) fn expression_parses(_: &Lua, (text, defaults): (String, Table)) -> mlua::Result<bool> {
    Ok(anim_expr::CompiledExpr::parse(&text, &ParamTable::from_defaults(&defaults)).is_some())
}

/// A random number in [0, 1) for expressions and unseeded sequences.
fn random_unit() -> f64 {
    thread_local!(static STATE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
    STATE.with(|state| {
        let mut s = state.get();
        if s == 0 {
            s = roblox_editor_core::time::SystemTime::now()
                .duration_since(roblox_editor_core::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64 | 1);
        }
        let n = next_unit(&mut s);
        state.set(s);
        n
    })
}

/// SplitMix64. Roblox does not document its generator, so a seed gives a
/// stable order here but not Studio's order.
fn next_unit(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// Linear or CubicV2. The direction of a transition's cubic curve is not
/// documented; ease in and out is an estimate.
fn curve(t: f32, cubic: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if cubic { super::ease(t as f64, "Cubic", "InOut") as f32 } else { t }
}

fn progress(elapsed: f32, duration: f32, cubic: bool) -> f32 {
    if duration <= 0.0 { 1.0 } else { curve(elapsed / duration, cubic) }
}

impl NodeState {
    fn new(node: &Node) -> Self {
        let empty = Layer { input: NONE, elapsed: 0.0, duration: 0.0, cubic: false };
        let seed = if node.vals.seed < 0.0 {
            (random_unit() * (1u64 << 53) as f64) as u64
        } else {
            node.vals.seed as u64
        };
        Self {
            clock: ClipClock::default(),
            layers: [empty; MAX_LAYERS],
            count: 0,
            played: 0,
            last: false,
            trigger: false,
            shot: Shot::default(),
            phase: 0.0,
            rng: seed,
        }
    }

    /// Back to the start. The random order goes on instead of repeating.
    fn reset(&mut self, node: &Node) {
        *self = Self { rng: self.rng, ..Self::new(node) };
    }

    /// Whether another copy of this node plays something else, or the same
    /// more than `DRIFT` apart.
    fn strays(&self, other: &Self) -> bool {
        const DRIFT: f32 = 0.15;
        let inputs = |s: &Self| s.layers().last().map(|l| l.input);
        let gap = (self.clock.time - other.clock.time).abs();
        let around = self.clock.duration.max(other.clock.duration) - gap;
        inputs(self) != inputs(other)
            || (self.played, self.last, self.shot.phase) != (other.played, other.last, other.shot.phase)
            || self.clock.finished != other.clock.finished
            || gap.min(around.max(0.0)) > DRIFT
    }

    fn encode(&self, node: &Node, out: &mut Vec<u8>) {
        let clip = matches!(node.kind, Kind::Clip(_));
        let shot = self.shot.phase != Phase::Idle;
        let random = node.kind == Kind::Random;
        let blend = node.kind == Kind::Blend;
        let bits = [clip, self.count > 0, self.played > 0 || self.last, shot, blend, random, self.trigger];
        out.push(bits.iter().enumerate().fold(0, |all, (i, &bit)| all | (u8::from(bit) << i)));
        let float = |out: &mut Vec<u8>, v: f32| out.extend_from_slice(&v.to_le_bytes());
        if clip {
            let c = &self.clock;
            for v in [c.elapsed, c.duration, c.previous, c.time] {
                float(out, v);
            }
            let bits = [c.reversed, c.returning, c.finished, c.looped];
            out.push(bits.iter().enumerate().fold(0, |all, (i, &bit)| all | (u8::from(bit) << i)));
        }
        if self.count > 0 {
            out.push(self.count);
            for layer in self.layers() {
                out.extend_from_slice(&layer.input.to_le_bytes());
                float(out, layer.elapsed);
                float(out, layer.duration);
                out.push(u8::from(layer.cubic));
            }
        }
        if self.played > 0 || self.last {
            out.extend_from_slice(&self.played.to_le_bytes());
            out.push(u8::from(self.last));
        }
        if shot {
            out.push(u8::from(self.shot.phase == Phase::Out));
            for v in [self.shot.elapsed, self.shot.from, self.shot.weight] {
                float(out, v);
            }
        }
        if blend {
            float(out, self.phase);
        }
        if random {
            out.extend_from_slice(&self.rng.to_le_bytes());
        }
    }

    fn decode(node: &Node, rng: u64, reader: &mut Reader) -> Option<Self> {
        let mut state = Self { rng, ..Self::new(node) };
        let bits = reader.u8()?;
        let has = |bit: u8| bits & (1 << bit) != 0;
        if has(0) != matches!(node.kind, Kind::Clip(_)) {
            return None;
        }
        state.trigger = has(6);
        if has(0) {
            let c = &mut state.clock;
            (c.elapsed, c.duration, c.previous, c.time) = (reader.f32()?, reader.f32()?, reader.f32()?, reader.f32()?);
            let bits = reader.u8()?;
            let has = |bit: u8| bits & (1 << bit) != 0;
            (c.reversed, c.returning, c.finished, c.looped) = (has(0), has(1), has(2), has(3));
        }
        if has(1) {
            let count = reader.u8()?;
            for _ in 0..count {
                let input = reader.u16().filter(|&i| (i as usize) < node.inputs.len())?;
                let (elapsed, duration) = (reader.f32()?, reader.f32()?);
                state.push(Layer { input, elapsed, duration, cubic: reader.u8()? != 0 });
            }
        }
        if has(2) {
            state.played = reader.u32()?;
            state.last = reader.u8()? != 0;
        }
        if has(3) {
            state.shot.phase = if reader.u8()? == 0 { Phase::In } else { Phase::Out };
            (state.shot.elapsed, state.shot.from, state.shot.weight) = (reader.f32()?, reader.f32()?, reader.f32()?);
        }
        if has(4) {
            state.phase = reader.f32()?;
        }
        if has(5) {
            state.rng = u64::from_le_bytes(reader.take()?);
        }
        Some(state)
    }

    fn layers(&self) -> &[Layer] {
        &self.layers[..self.count as usize]
    }

    fn active(&self) -> Option<usize> {
        self.layers().last().map(|l| l.input as usize)
    }

    fn push(&mut self, layer: Layer) {
        if self.count as usize == MAX_LAYERS {
            self.layers.copy_within(1.., 0);
            self.count -= 1;
        }
        self.layers[self.count as usize] = layer;
        self.count += 1;
    }

    /// Moves the blends on and drops the inputs that a finished one hides.
    fn fade(&mut self, dt: f32) {
        let count = self.count as usize;
        for layer in &mut self.layers[..count] {
            layer.elapsed += dt.abs();
        }
        let hidden = self.layers().iter().rposition(|l| l.elapsed >= l.duration).unwrap_or(0);
        self.layers.copy_within(hidden..count, 0);
        self.count -= hidden as u8;
    }
}

impl GraphPlayback {
    pub fn new(seq: &Seq, graph_id: &str) -> Option<Box<Self>> {
        let table = seq.graph.as_ref()?;
        let params = table
            .raw_get::<Table>("defaults")
            .map(|t| ParamTable::from_defaults(&t))
            .unwrap_or_default();
        let (mut nodes, mut clips) = (Vec::new(), Vec::new());
        let root: Table = table.raw_get("root").ok()?;
        anim_nodes::parse(&root, &params, &mut nodes, &mut clips, MAX_DEPTH)?;
        if clips.is_empty() {
            return None;
        }
        let mut graph = Box::new(Self {
            graph_id: graph_id.to_owned(),
            updates: GraphUpdates::default(),
            states: nodes.iter().map(NodeState::new).collect(),
            pending: clips.len(),
            samples: Vec::with_capacity(clips.len()),
            volatile: nodes.iter().any(Node::volatile),
            stale: false,
            params,
            nodes,
            clips,
        });
        graph.enter(0);
        graph.compile();
        Some(graph)
    }

    /// The sample program changes with weights and active inputs only.
    fn compile(&mut self) {
        let mut samples = std::mem::take(&mut self.samples);
        samples.clear();
        self.emit(0, &mut samples);
        self.samples = samples;
    }

    /// The child that decides duration, elapsed time and the finished state.
    fn leading(&self, index: usize) -> Option<usize> {
        let node = &self.nodes[index];
        let input = match node.kind {
            Kind::Clip(_) => return None,
            Kind::Blend => node.heaviest()?,
            Kind::Select | Kind::Priority | Kind::Sequence | Kind::Random | Kind::Machine => {
                self.states[index].active()?
            }
            _ => 0,
        };
        node.inputs[input].child
    }

    pub fn pending_inputs(&self) -> Option<Vec<(usize, String)>> {
        (self.pending != 0).then(|| {
            let ids = self.clips.iter().enumerate();
            ids.filter_map(|(i, clip)| Some((i, clip.pending.clone()?))).collect()
        })
    }

    pub fn attach(&mut self, index: usize, id: &str, source: Option<Rc<Seq>>, time: f64) {
        let Some(clip) = self.clips.get_mut(index) else { return };
        if clip.pending.as_deref() != Some(id) {
            return;
        }
        self.pending -= 1;
        clip.pending = None;
        clip.source = source.filter(|s| s.graph.is_none());
        clip.has_markers = clip
            .source
            .as_ref()
            .is_some_and(|s| s.frames.iter().any(|f| f.fire && !f.markers.is_empty()));
        // The clip starts where it would be had it loaded at once.
        let node = clip.node;
        self.refresh();
        let Some(dt) = self.local_time(0, node, time as f32) else { return };
        self.states[node].clock = ClipClock::default();
        self.step_clip(node, dt, None);
        let clock = &mut self.states[node].clock;
        clock.previous = clock.time;
        self.compile();
    }

    /// The time step that reaches `target` through the SpeedNodes above it.
    fn local_time(&self, index: usize, target: usize, dt: f32) -> Option<f32> {
        if index == target {
            return Some(dt);
        }
        let node = &self.nodes[index];
        let dt = if node.kind == Kind::Speed { dt * node.vals.speed } else { dt };
        node.inputs.iter().filter_map(|i| i.child).find_map(|c| self.local_time(c, target, dt))
    }

    pub fn seek(&mut self, time: f64) {
        self.refresh();
        for (state, node) in self.states.iter_mut().zip(&self.nodes) {
            *state = NodeState::new(node);
        }
        self.enter(0);
        self.step(0, time as f32, &mut None, 0.0);
        for state in &mut self.states {
            state.clock.previous = state.clock.time;
        }
        self.compile();
    }

    pub fn advance(&mut self, dt: f64, mut markers: Option<&mut MarkerFrames>) {
        let refreshed = self.refresh();
        if self.step(0, dt as f32, &mut markers, 1.0) | refreshed {
            self.compile();
        }
    }

    pub fn clock(&self) -> GraphClock {
        GraphClock(self.states.as_slice().into())
    }

    /// The whole state for the clients of a server that owns the graph: what
    /// differs from a node at rest, node by node.
    pub fn encode_state(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.states.len() * 4 + 2);
        out.extend_from_slice(&(self.states.len() as u16).to_le_bytes());
        for (node, state) in self.nodes.iter().zip(&self.states) {
            state.encode(node, &mut out);
        }
        out
    }

    /// Takes the server's state when this copy went another way or drifted.
    /// A small difference stays: a correction with every packet would make
    /// the motion jitter with the network's latency.
    pub fn reconcile(&mut self, bytes: &[u8]) {
        let mut reader = Reader(bytes);
        if reader.u16() != Some(self.nodes.len() as u16) {
            return;
        }
        let states: Option<Vec<NodeState>> = (self.nodes.iter().zip(&self.states))
            .map(|(node, own)| NodeState::decode(node, own.rng, &mut reader))
            .collect();
        let Some(states) = states.filter(|_| reader.0.is_empty()) else { return };
        if self.states.iter().zip(&states).any(|(own, theirs)| own.strays(theirs)) {
            self.states = states;
            self.stale = true;
            self.compile();
        }
    }

    pub fn rewind(&mut self, clock: &GraphClock) {
        if clock.0.len() == self.states.len() {
            self.states.copy_from_slice(&clock.0);
            self.compile();
        }
    }

    pub fn samples(
        &self,
        empty: &Rc<Seq>,
        mut push: impl FnMut(&Rc<Seq>, f64, Option<Composition>),
    ) {
        for sample in &self.samples {
            // A missing clip or an operator has no channels of its own.
            // Reuse the enclosing graph's empty channel maps.
            let (seq, time) = self.visible(sample).map_or((empty, 0.0), |(seq, node)| {
                (seq, self.states[node].clock.time as f64)
            });
            push(seq, time, sample.op.clone());
        }
    }

    /// The way that each visible clip went in the last update, in the order
    /// of `samples`.
    pub fn moves(&self, mut push: impl FnMut(Option<(&Rc<Seq>, RootMove)>, Option<Composition>)) {
        for sample in &self.samples {
            let step = self.visible(sample).map(|(seq, node)| {
                (seq, self.states[node].clock.root_move(&self.nodes[node].vals, seq.length as f32))
            });
            push(step, sample.op.clone());
        }
    }

    fn visible(&self, sample: &Sample) -> Option<(&Rc<Seq>, usize)> {
        let node = sample.clip?;
        let Kind::Clip(clip) = self.nodes[node].kind else { return None };
        Some((self.clips[clip].source.as_ref()?, node))
    }

    fn set_parameter(&mut self, name: &str, value: &Value) {
        self.stale |= self.params.set(name, value);
    }

    /// Reads the changed parameters once per update, however many were set.
    fn refresh(&mut self) -> bool {
        if !(self.stale || self.volatile) {
            return false;
        }
        self.stale = false;
        for node in &mut self.nodes {
            node.refresh(&self.params);
            if let Kind::Clip(clip) = node.kind {
                self.pending += usize::from(self.clips[clip].request(&node.vals.id));
            }
        }
        true
    }

    /// Starts a subtree from its beginning.
    fn enter(&mut self, index: usize) {
        // A random sequence starts with another input each time it is entered.
        let previous = self.states[index].active();
        self.states[index].reset(&self.nodes[index]);
        for input in 0..self.nodes[index].inputs.len() {
            if let Some(child) = self.nodes[index].inputs[input].child {
                self.enter(child);
            }
        }
        if let Some(input) = self.first_input(index, previous) {
            let layer = Layer { input: input as u16, elapsed: 0.0, duration: 0.0, cubic: false };
            self.states[index].push(layer);
        }
    }

    fn first_input(&mut self, index: usize, previous: Option<usize>) -> Option<usize> {
        let node = &self.nodes[index];
        match node.kind {
            // An unknown Selection starts with the first pin (estimate).
            Kind::Select => node.selected().or(node.next_input(None)),
            Kind::Priority => node.triggered(),
            Kind::Sequence => node.next_input(None),
            Kind::Random => self.draw(index, previous),
            Kind::Machine => (!node.inputs.is_empty()).then_some(node.entry),
            _ => None,
        }
    }

    /// A random input by weight, another than the one that just played.
    fn draw(&mut self, index: usize, not: Option<usize>) -> Option<usize> {
        let node = &self.nodes[index];
        let weight = |i: usize, slot: &Slot| {
            if slot.child.is_none() || Some(i) == not { 0.0 } else { slot.vals.weight.max(0.0) as f64 }
        };
        let total: f64 = node.inputs.iter().enumerate().map(|(i, s)| weight(i, s)).sum();
        if total <= 0.0 {
            return not.or(node.next_input(None));
        }
        let mut left = next_unit(&mut self.states[index].rng) * total;
        let mut choice = None;
        for (i, slot) in node.inputs.iter().enumerate() {
            let w = weight(i, slot);
            if w > 0.0 {
                choice = Some(i);
                left -= w;
                if left < 0.0 {
                    break;
                }
            }
        }
        choice
    }

    /// Makes `input` active. It starts from its beginning and blends in over
    /// what is visible now.
    fn switch(&mut self, index: usize, input: usize, duration: f32, cubic: bool) {
        // An input that is still fading out keeps its clock, so that turning
        // back does not jump (estimate).
        if !self.states[index].layers().iter().any(|l| l.input as usize == input) {
            if let Some(child) = self.nodes[index].inputs[input].child {
                self.enter(child);
            }
        }
        let state = &mut self.states[index];
        let duration = if state.count == 0 { 0.0 } else { duration };
        state.push(Layer { input: input as u16, elapsed: 0.0, duration, cubic });
        state.fade(0.0);
    }

    fn timing(&self, index: usize) -> Timing {
        let node = &self.nodes[index];
        let state = &self.states[index];
        if let Kind::Clip(clip) = node.kind {
            if self.clips[clip].source.is_none() {
                return Timing::UNKNOWN;
            }
            let clock = &state.clock;
            let complete = clock.finished || clock.looped || clock.duration <= 0.0;
            let mut left = clock.duration - clock.elapsed;
            // A ping-pong clip completes when it is back at its start (estimate).
            if node.vals.play_mode == 1 && !clock.returning {
                left += clock.duration;
            }
            let timing = Timing {
                duration: clock.duration,
                elapsed: clock.elapsed,
                remaining: if complete { 0.0 } else { left },
                complete,
                held: clock.finished,
            };
            return timing.scaled(node.vals.speed);
        }
        let Some(child) = self.leading(index) else { return Timing::UNKNOWN };
        let timing = self.timing(child);
        match node.kind {
            Kind::Speed => timing.scaled(node.vals.speed),
            Kind::Sequence | Kind::Random => {
                let endless = if node.kind == Kind::Sequence { node.vals.loops } else { node.vals.plays } == 0;
                let active = state.active();
                let ending = match node.kind {
                    Kind::Sequence => state.last || (endless && node.next_input(active).is_none()),
                    // One draw is a cycle of an endless random sequence (estimate).
                    _ => state.last || endless,
                };
                let complete = (state.last && timing.complete) || (endless && state.played > 0);
                let remaining = if complete { 0.0 } else if ending { timing.remaining } else { f32::INFINITY };
                Timing { remaining, complete, held: state.last && timing.held, ..timing }
            }
            _ => timing,
        }
    }

    fn child_timing(&self, index: usize, input: usize) -> Timing {
        self.nodes[index].inputs[input].child.map_or(Timing::UNKNOWN, |c| self.timing(c))
    }

    /// Whether `input` ended, or is so close that a blend must start now.
    fn ending(&self, index: usize, input: usize, before: bool, duration: f32) -> bool {
        let timing = self.child_timing(index, input);
        timing.complete || (before && timing.remaining <= duration)
    }

    /// Switches on a selection, trigger or expression, before the inputs move.
    fn choose(&mut self, index: usize) {
        let node = &self.nodes[index];
        let active = self.states[index].active();
        let next = match node.kind {
            // An unknown name keeps the input that plays (estimate).
            Kind::Select => node.selected(),
            Kind::Priority => node.triggered().filter(|&next| {
                let Some(now) = active.filter(|&now| next < now) else { return true };
                let slot = &node.inputs[now].vals;
                match slot.interrupt.unwrap_or(node.vals.interrupt) {
                    1 => self.child_timing(index, now).complete,
                    2 => slot.interrupt_trigger,
                    _ => true,
                }
            }),
            Kind::Sequence => {
                let Some(now) = active else { return };
                let slot = &node.inputs[now].vals;
                if slot.wait.unwrap_or(node.vals.wait) == 1 && slot.wait_trigger {
                    self.follow(index, now, false);
                }
                return;
            }
            Kind::Machine => {
                self.transition(index, false);
                return;
            }
            _ => return,
        };
        let Some(next) = next.filter(|&next| Some(next) != active) else { return };
        let (duration, cubic) = node.blend_into(next);
        self.switch(index, next, duration, cubic);
    }

    /// Switches because the active input ended, after the inputs moved.
    fn follow_up(&mut self, index: usize) -> bool {
        let node = &self.nodes[index];
        let Some(now) = self.states[index].active() else { return false };
        match node.kind {
            Kind::Sequence | Kind::Random => {
                let slot = &node.inputs[now].vals;
                if node.kind == Kind::Sequence && slot.wait.unwrap_or(node.vals.wait) != 0 {
                    return false;
                }
                let before = slot.when.unwrap_or(node.vals.when) == 1;
                let ends = self.ending(index, now, before, node.blend_into(now).0);
                ends && self.follow(index, now, before)
            }
            Kind::Machine => self.transition(index, true),
            _ => false,
        }
    }

    /// Moves a sequence on. `before` takes the blend of the outgoing input.
    fn follow(&mut self, index: usize, now: usize, before: bool) -> bool {
        if self.states[index].last {
            return false;
        }
        let node = &self.nodes[index];
        let (limit, next) = if node.kind == Kind::Sequence {
            (node.vals.loops, node.next_input(Some(now)))
        } else {
            (node.vals.plays, None)
        };
        let state = &mut self.states[index];
        // A sequence counts whole cycles, a random sequence its inputs.
        if next.is_none() {
            state.played = state.played.saturating_add(1);
            if limit != 0 && state.played >= limit {
                state.last = true;
                return false;
            }
        }
        let next = match (next, node.kind) {
            (Some(next), _) => Some(next),
            (None, Kind::Sequence) => node.next_input(None),
            _ => self.draw(index, Some(now)),
        };
        let Some(next) = next else { return false };
        if next == now {
            // A single input repeats. A clip that loops by itself just goes on.
            if self.child_timing(index, now).held {
                if let Some(child) = self.nodes[index].inputs[now].child {
                    self.enter(child);
                }
            }
            return true;
        }
        let (duration, cubic) = self.nodes[index].blend_into(if before { now } else { next });
        self.switch(index, next, duration, cubic);
        true
    }

    fn transition(&mut self, index: usize, finished: bool) -> bool {
        let Some(active) = self.states[index].active() else { return false };
        let ready = |edge: &Edge| {
            edge.vals.on_finish == finished
                && edge.to != active
                && (edge.from.is_empty() || edge.from.contains(&active))
                && if finished {
                    self.ending(index, active, edge.vals.before, edge.vals.duration)
                } else {
                    edge.vals.condition
                }
        };
        // Edges are sorted, so the first ready one has the highest priority.
        let edges = &self.nodes[index].edges;
        let Some(first) = edges.iter().position(ready) else { return false };
        let tied: Vec<usize> = (first..edges.len())
            .take_while(|&i| edges[i].priority == edges[first].priority)
            .filter(|&i| ready(&edges[i]))
            .collect();
        let pick = if tied.len() > 1 {
            tied[(next_unit(&mut self.states[index].rng) * tied.len() as f64) as usize]
        } else {
            first
        };
        let edge = &self.nodes[index].edges[pick];
        let (to, duration, cubic) = (edge.to, edge.vals.duration, edge.vals.cubic);
        self.switch(index, to, duration, cubic);
        true
    }

    /// Moves a subtree by `dt`. `heard` is the product of the event weights on
    /// the way up; it stays zero once one of them is not positive. Returns whether the sample program changed.
    fn step(&mut self, index: usize, dt: f32, markers: &mut Option<&mut MarkerFrames>, heard: f32) -> bool {
        let kind = self.nodes[index].kind;
        match kind {
            Kind::Clip(_) => {
                self.step_clip(index, dt, markers.as_deref_mut().filter(|_| heard > 0.0));
                false
            }
            // The f32 delta is multiplied with its sign before the input
            // receives it.
            Kind::Speed => self.step_input(index, 0, dt * self.nodes[index].vals.speed, markers, heard),
            Kind::Mask => self.step_input(index, 0, dt, markers, heard),
            // Studio dispatches the same dt to every connected input.
            Kind::Over | Kind::Add | Kind::Subtract | Kind::Composite => {
                let mut dirty = false;
                for order in 0..self.nodes[index].order.len() {
                    let input = self.nodes[index].order[order] as usize;
                    let heard = heard * self.nodes[index].event_weight(input).max(0.0);
                    dirty |= self.step_input(index, input, dt, markers, heard);
                }
                dirty
            }
            Kind::OneShot => self.step_shot(index, dt, markers, heard),
            Kind::Blend => self.step_blend(index, dt, markers, heard),
            Kind::Select | Kind::Priority | Kind::Sequence | Kind::Random | Kind::Machine => {
                let before = (self.states[index].count, self.states[index].active());
                self.choose(index);
                self.states[index].fade(dt);
                let mut dirty = before != (self.states[index].count, self.states[index].active());
                dirty |= self.states[index].count > 1;
                let (layers, count) = (self.states[index].layers, self.states[index].count as usize);
                for i in 0..count {
                    let input = layers[i].input;
                    // The same input can be fading out and in again.
                    if !layers[i + 1..count].iter().any(|l| l.input == input) {
                        dirty |= self.step_input(index, input as usize, dt, markers, heard);
                    }
                }
                if dt != 0.0 && self.follow_up(index) {
                    let entered = self.states[index].active();
                    if let Some(input) = entered.filter(|_| entered != layers[..count].last().map(|l| l.input as usize)) {
                        // Sets the new clip to its first frame.
                        self.step_input(index, input, 0.0, &mut None, 0.0);
                    }
                    dirty = true;
                }
                dirty
            }
        }
    }

    fn step_input(
        &mut self,
        index: usize,
        input: usize,
        dt: f32,
        markers: &mut Option<&mut MarkerFrames>,
        heard: f32,
    ) -> bool {
        self.nodes[index].inputs[input].child.is_some_and(|child| self.step(child, dt, markers, heard))
    }

    fn step_shot(&mut self, index: usize, dt: f32, markers: &mut Option<&mut MarkerFrames>, heard: f32) -> bool {
        let vals = &self.nodes[index].vals;
        let (trigger, cancel, interruptible) = (vals.trigger, vals.cancel, vals.interruptible);
        let (blend_in, cubic_in) = (vals.in_duration, vals.in_cubic);
        let (blend_out, cubic_out, before) = (vals.out_duration, vals.out_cubic, vals.out_when == 1);
        let mut shot = self.states[index].shot;
        let fired = trigger && !self.states[index].trigger;
        self.states[index].trigger = trigger;
        let old = shot.weight;
        if fired && (shot.phase == Phase::Idle || interruptible) {
            if let Some(child) = self.nodes[index].inputs[1].child {
                self.enter(child);
                // A shot that is interrupted blends on from its weight (estimate).
                shot = Shot { phase: Phase::In, elapsed: 0.0, from: shot.weight, weight: shot.weight };
            }
        }
        if cancel && shot.phase == Phase::In {
            shot = Shot { phase: Phase::Out, elapsed: 0.0, from: shot.weight, weight: shot.weight };
        }
        shot.elapsed += dt.abs();
        match shot.phase {
            Phase::Idle => {}
            Phase::In => shot.weight = shot.from + (1.0 - shot.from) * progress(shot.elapsed, blend_in, cubic_in),
            Phase::Out => {
                shot.weight = shot.from * (1.0 - progress(shot.elapsed, blend_out, cubic_out));
                if shot.elapsed >= blend_out {
                    shot = Shot::default();
                }
            }
        }
        let mut dirty = false;
        for order in 0..self.nodes[index].order.len() {
            let input = self.nodes[index].order[order] as usize;
            if input == 0 {
                dirty |= self.step_input(index, 0, dt, markers, heard);
            } else if shot.phase != Phase::Idle {
                dirty |= self.step_input(index, 1, dt, markers, heard * shot.weight);
            }
        }
        if shot.phase == Phase::In && self.ending(index, 1, before, blend_out) {
            shot = Shot { phase: Phase::Out, elapsed: 0.0, from: shot.weight, weight: shot.weight };
            if blend_out <= 0.0 {
                shot = Shot::default();
            }
        }
        self.states[index].shot = shot;
        dirty | (shot.weight != old)
    }

    fn step_blend(&mut self, index: usize, dt: f32, markers: &mut Option<&mut MarkerFrames>, heard: f32) -> bool {
        let Some(lead) = self.nodes[index].heaviest() else { return false };
        let mut dirty = false;
        if !self.nodes[index].vals.synced {
            for input in 0..self.nodes[index].inputs.len() {
                dirty |= self.step_input(index, input, dt, markers, if input == lead { heard } else { 0.0 });
            }
            return dirty;
        }
        // The virtual duration is the average of the active cycles by weight.
        let (mut sum, mut total) = (0.0f32, 0.0f32);
        for i in 0..self.nodes[index].weights.len() {
            let (input, weight) = self.nodes[index].weights[i];
            // A clip knows its duration after its first update.
            if self.child_timing(index, input as usize).duration <= 0.0 {
                dirty |= self.step_input(index, input as usize, 0.0, &mut None, 0.0);
            }
            let duration = self.child_timing(index, input as usize).duration;
            let weight = weight.clamp(0.0, 1.0);
            if duration > 0.0 {
                sum += duration * weight;
                total += weight;
            }
        }
        // An input that just joined, or became the heaviest, takes over the
        // phase first, so that catching up is no movement of the clip.
        for i in 0..self.nodes[index].weights.len() {
            let input = self.nodes[index].weights[i].0 as usize;
            let phase = self.states[index].phase;
            if self.gap(index, input, phase) > 1e-4 {
                dirty |= self.align(index, input, phase, dt);
            }
        }
        let own = self.child_timing(index, lead).duration;
        let rate = if sum > 0.0 && own > 0.0 { own * total / sum } else { 1.0 };
        dirty |= self.step_input(index, lead, dt * rate, markers, heard);
        let timing = self.child_timing(index, lead);
        if timing.duration > 0.0 {
            self.states[index].phase = if timing.held { 1.0 } else { timing.elapsed / timing.duration };
        }
        for i in 0..self.nodes[index].weights.len() {
            let input = self.nodes[index].weights[i].0 as usize;
            if input != lead {
                dirty |= self.align(index, input, self.states[index].phase, dt);
            }
        }
        dirty
    }

    /// The part of a cycle that an input lacks to a phase.
    fn gap(&self, index: usize, input: usize, phase: f32) -> f32 {
        let timing = self.child_timing(index, input);
        if timing.duration <= 0.0 {
            return 0.0;
        }
        let gap = phase - timing.elapsed / timing.duration;
        let gap = if gap < 0.0 { gap + 1.0 } else { gap };
        // Rounding must not turn a tiny lead into a whole cycle.
        if gap > 1.0 - 1e-4 && phase < 1.0 { 0.0 } else { gap }
    }

    /// Moves an input silently to a phase of its cycle, in the direction of `dt`.
    fn align(&mut self, index: usize, input: usize, phase: f32, dt: f32) -> bool {
        let gap = self.gap(index, input, phase) * self.child_timing(index, input).duration;
        self.step_input(index, input, gap.copysign(dt), &mut None, 0.0)
    }

    fn emit(&self, index: usize, out: &mut Vec<Sample>) {
        let node = &self.nodes[index];
        let state = &self.states[index];
        match node.kind {
            Kind::Clip(_) => out.push(Sample { clip: Some(index), op: None }),
            Kind::Speed => self.emit_input(node, 0, out),
            Kind::Mask => {
                out.push(Sample { clip: None, op: Some(Composition::mask(node.mask.clone(), &node.vals)) });
                self.emit_input(node, 0, out);
            }
            Kind::Over | Kind::Add | Kind::Subtract => {
                let kind = match node.kind {
                    Kind::Over => Operation::Over,
                    Kind::Add => Operation::Add,
                    _ => Operation::Subtract,
                };
                self.emit_layers(node, &[(1, Composition::new(kind, node.vals.weight))], out);
            }
            Kind::OneShot => {
                let op = Composition::new(Operation::from_blend(node.vals.blend), state.shot.weight);
                self.emit_layers(node, &[(1, op)], out);
            }
            Kind::Composite => {
                let layer = |i: usize| {
                    let op = Operation::from_blend(node.inputs[i].vals.blend);
                    let rest = node.inputs[0].child.is_none();
                    (i, Composition { rest, ..Composition::new(op, node.layer_weight(i)) })
                };
                let layers: Vec<_> = (1..node.inputs.len()).map(layer).collect();
                self.emit_layers(node, &layers, out);
            }
            Kind::Blend => {
                let mut sum = 0.0;
                let mut layers = Vec::with_capacity(node.weights.len());
                for &(input, weight) in &node.weights {
                    sum += weight;
                    let share = if sum != 0.0 { weight / sum } else { 1.0 };
                    layers.push((input as usize, Composition::new(Operation::Fade, share)));
                }
                self.emit_from(node, &layers, out);
            }
            _ => {
                let mut layers = Vec::with_capacity(state.count as usize);
                for l in state.layers() {
                    let weight = progress(l.elapsed, l.duration, l.cubic);
                    layers.push((l.input as usize, Composition::new(Operation::Fade, weight)));
                }
                self.emit_from(node, &layers, out);
            }
        }
    }

    fn emit_input(&self, node: &Node, input: usize, out: &mut Vec<Sample>) {
        match node.inputs[input].child {
            Some(child) => self.emit(child, out),
            None => out.push(Sample { clip: None, op: None }),
        }
    }

    /// The first layer is the bottom, the others follow over it.
    fn emit_from(&self, node: &Node, layers: &[(usize, Composition)], out: &mut Vec<Sample>) {
        let Some(((bottom, _), rest)) = layers.split_first() else {
            out.push(Sample { clip: None, op: None });
            return;
        };
        self.emit_over(node, *bottom, rest, out);
    }

    fn emit_layers(&self, node: &Node, layers: &[(usize, Composition)], out: &mut Vec<Sample>) {
        self.emit_over(node, 0, layers, out);
    }

    fn emit_over(&self, node: &Node, bottom: usize, layers: &[(usize, Composition)], out: &mut Vec<Sample>) {
        let visible = |(input, op): &&(usize, Composition)| op.weight != 0.0 && node.inputs[*input].child.is_some();
        let Some(at) = layers.iter().rposition(|l| visible(&l)) else {
            self.emit_input(node, bottom, out);
            return;
        };
        let (input, op) = &layers[at];
        let start = out.len();
        out.push(Sample { clip: None, op: Some(op.clone()) });
        self.emit_over(node, bottom, &layers[..at], out);
        self.emit_input(node, *input, out);
        // Two leaves share the slot of their operator, so the common case
        // stays at two samples.
        if out.len() == start + 3 && out[start + 1].op.is_none() && out[start + 2].op.is_none() {
            let first = out.remove(start + 1);
            out[start].clip = first.clip;
            if let Some(op) = &mut out[start].op {
                op.nested = false;
            }
        }
    }

    fn step_clip(&mut self, index: usize, dt: f32, markers: Option<&mut MarkerFrames>) {
        let node = &self.nodes[index];
        let Kind::Clip(source) = node.kind else { return };
        let Clip { source: Some(clip), has_markers, .. } = &self.clips[source] else { return };
        let vals = &node.vals;
        let clock = &mut self.states[index].clock;
        clock.previous = clock.time;
        if clock.finished {
            return;
        }
        // Studio reflects the local clock against the previous
        // interval before reading this update's trim bindings.
        let reversed = vals.reverse ^ (vals.speed < 0.0) ^ (dt < 0.0);
        if reversed != clock.reversed && clock.duration > 0.0 {
            clock.elapsed = clock.duration - clock.elapsed;
        }
        clock.reversed = reversed;
        let (start, end) = vals.range(clip.length as f32);
        let duration = end - start;
        clock.duration = duration;
        if duration <= 0.0 {
            clock.time = start;
            return;
        }
        let before = clock.elapsed;
        let step = (dt * vals.speed).abs();
        let mut wrapped = false;
        if step > 0.0 {
            clock.elapsed += step;
            match vals.play_mode {
                1 => {
                    // Studio keeps elapsed within one leg. The sign
                    // flag flips only on an odd number of crossings.
                    let local = (clock.elapsed % duration + duration) % duration;
                    let legs = ((clock.elapsed - local) / duration).round() as i32;
                    clock.returning ^= legs & 1 != 0;
                    clock.elapsed = local;
                    wrapped = legs != 0;
                    clock.looped |= legs > 1 || (wrapped && !clock.returning);
                }
                2 | 3 => {
                    // A paused trim followed by a reversal can also
                    // overshoot the near endpoint.
                    let clamped = clock.elapsed.clamp(0.0, duration);
                    if clock.elapsed != clamped {
                        clock.finished = true;
                        clock.elapsed = if vals.play_mode == 2 { clamped } else { 0.0 };
                    }
                }
                _ => {
                    wrapped = clock.elapsed < 0.0 || clock.elapsed >= duration;
                    clock.looped |= wrapped;
                    clock.elapsed = clock.elapsed.rem_euclid(duration);
                }
            }
        }
        // Both pose sampling and marker queries
        // map both endpoints using the updated leg.
        let sample = |local| {
            let t = if clock.returning { duration - local } else { local };
            if reversed { end - t } else { start + t }
        };
        clock.time = sample(clock.elapsed);
        clock.previous = sample(before);
        if !has_markers || step == 0.0 {
            return;
        }
        let Some(out) = markers else { return };
        collect_markers(
            clip,
            clock.previous,
            clock.time,
            reversed,
            wrapped,
            clock.finished && !vals.trim,
            out,
        );
    }
}


/// Mask weights by joint, shared by the tracks and with the rig workers.
pub(super) type MaskTable = rustc_hash::FxHashMap<rbx_dom_weak::Ustr, f32>;

/// A sampled value and how much of it this joint takes. A mask or a fade to
/// an input without the joint lowers the share below one; the rest shows the
/// base, or the tracks of lower priority.
type Shared<T> = (T, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operation {
    Over,
    Add,
    Subtract,
    /// The blend of a transition or a blend node.
    Fade,
    /// Takes one operand and scales its share per joint.
    Mask,
}

impl Operation {
    /// `Enum.AnimationNodeBlendMode`.
    fn from_blend(mode: i32) -> Self {
        match mode {
            1 => Self::Add,
            2 => Self::Subtract,
            _ => Self::Over,
        }
    }
}

#[derive(Clone)]
pub(super) struct Composition {
    kind: Operation,
    weight: f32,
    /// The operands follow as whole programs, not as two clips.
    pub nested: bool,
    /// A missing base counts as the rest pose.
    rest: bool,
    invert: bool,
    mask: Option<Arc<MaskTable>>,
}

impl Composition {
    fn new(kind: Operation, weight: f32) -> Self {
        Self { kind, weight, nested: true, rest: false, invert: false, mask: None }
    }

    fn mask(table: Option<Arc<MaskTable>>, vals: &anim_nodes::Vals) -> Self {
        let weight = vals.weight.clamp(0.0, 1.0);
        Self { invert: vals.invert, mask: table, ..Self::new(Operation::Mask, weight) }
    }

    /// A mask reads one operand, every other operator two.
    pub fn unary(&self) -> bool {
        self.kind == Operation::Mask
    }

    /// The mask's share of a joint. Joints that the mask does not name are
    /// masked out (estimate).
    fn share(&self, joint: rbx_dom_weak::Ustr) -> f32 {
        let weight = self.mask.as_ref().and_then(|m| m.get(&joint)).copied().unwrap_or(0.0);
        self.weight * if self.invert { 1.0 - weight } else { weight }
    }

    /// Whether the operator only passes one side on, or how far it blends
    /// from the first to the second and the share of the result.
    fn mixed<T: Copy>(&self, base: Option<Shared<T>>, layer: Option<Shared<T>>) -> Result<Option<Shared<T>>, (f32, f32)> {
        let w = self.weight;
        let (a, b) = match (base, layer, self.kind) {
            (Some(a), Some(b), _) => (a.1, b.1),
            (Some((v, share)), None, Operation::Fade) => return Ok(Some((v, share * (1.0 - w).clamp(0.0, 1.0)))),
            (None, Some((v, share)), Operation::Fade) => return Ok(Some((v, share * w.clamp(0.0, 1.0)))),
            // Over copies a sparse layer at full strength.
            (None, Some(b), Operation::Over) if !self.rest => return Ok(Some(b)),
            (None, Some(b), _) => return Err((w * b.1, 1.0)),
            (base, None, _) => return Ok(base),
        };
        Err(match self.kind {
            Operation::Fade => {
                let share = (1.0 - w) * a + w * b;
                (if share != 0.0 { w * b / share } else { w }, share)
            }
            Operation::Over => {
                let t = w * b;
                (t, if a >= 1.0 { a } else { a + (1.0 - a) * t.clamp(0.0, 1.0) })
            }
            _ => (w * b, a),
        })
    }

    pub fn scalar(&self, base: Option<Shared<f64>>, layer: Option<Shared<f64>>) -> Option<Shared<f64>> {
        // Masks name rig objects, so they leave the face alone (estimate).
        if self.unary() {
            return base;
        }
        let (w, share) = match self.mixed(base, layer) {
            Ok(value) => return value,
            Err(mix) => mix,
        };
        let (a, b, w) = (base.map_or(0.0, |a| a.0), layer?.0, w as f64);
        Some((
            match self.kind {
                Operation::Add => a + b * w,
                Operation::Subtract => a - b * w,
                _ => a + (b - a) * w,
            },
            share,
        ))
    }

    pub fn pose(
        &self,
        joint: rbx_dom_weak::Ustr,
        base: Option<Shared<Xform>>,
        layer: Option<Shared<Xform>>,
    ) -> Option<Shared<Xform>> {
        if self.unary() {
            let (pose, share) = base?;
            let share = share * self.share(joint);
            return (share > 0.0).then_some((pose, share));
        }
        let (w, share) = match self.mixed(base, layer) {
            Ok(value) => return value,
            Err(mix) => mix,
        };
        // Add and Subtract apply their weighted delta even without a base.
        let a = base.map_or_else(super::super::anim_ik::ident, |a| a.0);
        let b = layer?.0;
        let qa = Quat::from_mat3(&a.rot);
        let qb = Quat::from_mat3(&b.rot);
        let (pos, q) = match self.kind {
            // Studio uses opposite multiplication
            // orders. Translation is component-wise in both operations.
            Operation::Add => (a.pos + b.pos * w, qa * weighted_rotation(qb, w)),
            Operation::Subtract => (a.pos - b.pos * w, weighted_rotation(qb, w).conjugate() * qa),
            _ => {
                if w == 1.0 {
                    return Some((b, share));
                }
                // Studio aligns hemispheres and
                // normalizes the linear sum with the raw, unclamped weight.
                let qa = if qa.dot(qb) < 0.0 { -qa } else { qa };
                (a.pos + (b.pos - a.pos) * w, qa * (1.0 - w) + qb * w)
            }
        };
        // An extreme authored weight can overflow a finite input or cancel
        // both coefficients. Never write an invalid pose to the rig.
        let norm = q.length_squared();
        if !pos.is_finite() || !norm.is_finite() || norm <= 0.0 {
            return base;
        }
        Some((Xform { pos, rot: Mat3::from_quat(q.normalize()) }, share))
    }
}

// Studio, SLERP from identity with the near-parallel NLERP
// threshold. The composed result is normalized above.
fn weighted_rotation(q: Quat, w: f32) -> Quat {
    let q = if q.w < 0.0 { -q } else { q };
    if w == 1.0 {
        return q;
    }
    if q.w > 1.0 - 0.001 {
        return Quat::from_xyzw(q.x * w, q.y * w, q.z * w, (q.w - 1.0) * w + 1.0);
    }
    let theta = q.w.acos();
    let inv_sin = (1.0 - q.w * q.w).sqrt().recip();
    Quat::IDENTITY * (((1.0 - w) * theta).sin() * inv_sin) + q * ((w * theta).sin() * inv_sin)
}

// The ClipNode makes one range query even if an update spans several
// periods. Both directions include departure and exclude arrival. Packed
// keyframes and curves detect a wrap from the sampled times alone.
fn collect_markers(
    clip: &Rc<Seq>,
    from: f32,
    to: f32,
    reverse: bool,
    wrapped: bool,
    terminal: bool,
    out: &mut MarkerFrames,
) {
    let frames = &clip.frames;
    let mut push = |i: usize| {
        if frames[i].fire && !frames[i].markers.is_empty() {
            out.push((clip.clone(), i));
        }
    };
    let can_wrap = wrapped || clip.packed || clip.curve;
    if reverse {
        // Unpacked reverse lookup returns frame zero
        // even before the first authored key. Its marker is delivered
        // by the endpoint query, never twice on the same crossing.
        let first = usize::from(!clip.packed && !clip.curve && !frames.is_empty());
        let upper = |t| frames.partition_point(|f| f.t as f32 <= t).max(first);
        let (a, b) = (upper(from), upper(to));
        if from < to && can_wrap {
            (0..a).rev().for_each(&mut push);
            (b..frames.len()).rev().for_each(&mut push);
        } else {
            (b..a).rev().for_each(&mut push);
        }
    } else {
        let lower = |t| frames.partition_point(|f| (f.t as f32) < t);
        let (a, b) = (lower(from), lower(to));
        if to < from && can_wrap {
            (a..frames.len()).for_each(&mut push);
            (0..b).for_each(&mut push);
        } else {
            (a..b).for_each(&mut push);
        }
    }
    if terminal {
        // The separate 0x2b0 endpoint query is skipped on trimmed clips.
        if clip.curve {
            let t = if reverse { 0.0 } else { clip.length };
            let start = frames.partition_point(|f| f.t < t);
            let end = frames.partition_point(|f| f.t <= t);
            (start..end).for_each(push);
        } else if !frames.is_empty() {
            push(if reverse { 0 } else { frames.len() - 1 });
        }
    }
}

/// Parameters are updated only by SetParameter. The per-frame pose path
/// never crosses into Luau to resolve bindings or revisit the authoring DOM.
pub(super) fn parameters(
    lua: &Lua,
    (me, name, value): (Value, Option<String>, Value),
) -> mlua::Result<Option<Table>> {
    let Some(r) = me_ref(&me) else {
        return Ok(None);
    };
    let mut state = tracks(lua);
    let Some(track) = state.all.get_mut(&r) else {
        return Ok(None);
    };
    if track.pending.is_some() {
        if let Value::Function(resolve) = value {
            track.resolve_parameters = Some(resolve);
        }
        return Ok(None);
    }
    let Some(graph) = track.seq.as_ref().and_then(|s| s.graph.as_ref()) else {
        return Ok(None);
    };
    if let (Some(node), Some(name)) = (&mut track.graph, name.as_deref()) {
        if !track.mirrored || track.origin_player.is_some() {
            if let Some(param) = Parameter::read(&value) {
                if crate::runtime::world(lua).is_ok_and(|w| w.has_peer) {
                    node.updates.record(name, param);
                }
            }
        }
        node.set_parameter(name, &value);
    }
    graph.raw_get("defaults")
}
