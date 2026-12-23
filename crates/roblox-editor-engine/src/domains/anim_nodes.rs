//! The definition of a graph as the loader in library.luau hands it over:
//! nodes, their inputs, their properties and what drives each property.
//! Nothing here changes while a track plays, except for parameter values.

use std::sync::Arc;

use mlua::{Table, Value};
use rbx_dom_weak::ustr;

use super::super::{Rc, Seq};
use super::{CompiledExpr, ExprVal, MaskTable, ParamTable};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Clip(usize),
    Speed,
    Mask,
    Over,
    Add,
    Subtract,
    OneShot,
    Composite,
    Blend,
    Select,
    Priority,
    Sequence,
    Random,
    Machine,
}

pub(super) struct Clip {
    /// The node that plays it.
    pub node: usize,
    asset: Arc<str>,
    pub pending: Option<String>,
    pub source: Option<Rc<Seq>>,
    pub has_markers: bool,
}

impl Clip {
    /// Asks for another asset when `AnimationId` changed with a parameter.
    /// Returns whether one more clip is pending.
    pub fn request(&mut self, id: &Arc<str>) -> bool {
        if self.asset == *id || id.is_empty() {
            return false;
        }
        self.asset = id.clone();
        self.source = None;
        self.pending.replace(id.to_string()).is_none()
    }
}

pub(super) struct Node {
    pub kind: Kind,
    props: Props,
    pub vals: Vals,
    /// Inputs by pin, for named pins in the order of `NAMED`.
    pub inputs: Vec<Slot>,
    /// The order in which a layered node updates its inputs.
    pub order: Vec<u16>,
    /// Active inputs of a blend with their weights; the sum is one.
    pub weights: Vec<(u16, f32)>,
    pub mask: Option<Arc<MaskTable>>,
    /// First state and transitions of a state machine, highest priority first.
    pub entry: usize,
    pub edges: Vec<Edge>,
}

pub(super) struct Slot {
    name: Box<str>,
    pub child: Option<usize>,
    props: Props,
    pub vals: SlotVals,
}

pub(super) struct Edge {
    /// Empty for a transition from any state.
    pub from: Vec<usize>,
    pub to: usize,
    pub priority: i32,
    props: Props,
    pub vals: EdgeVals,
}

/// Properties of a node, read from its attributes. Enums are plain numbers.
#[derive(Clone, Debug)]
pub(super) struct Vals {
    pub id: Arc<str>,
    pub speed: f32,
    pub reverse: bool,
    pub trim: bool,
    pub trim_start: f32,
    pub trim_end: f32,
    pub play_mode: i32,
    pub weight: f32,
    pub invert: bool,
    selection: Arc<str>,
    pub interrupt: i32,
    pub wait: i32,
    pub when: i32,
    duration: f32,
    cubic: bool,
    pub loops: u32,
    pub plays: u32,
    pub seed: f64,
    pub trigger: bool,
    pub cancel: bool,
    pub interruptible: bool,
    pub blend: i32,
    pub in_duration: f32,
    pub in_cubic: bool,
    pub out_duration: f32,
    pub out_cubic: bool,
    pub out_when: i32,
    pub synced: bool,
    plane: bool,
    polar: bool,
    x: f32,
    y: f32,
}

impl Vals {
    /// The part of a clip of this length that its trim lets through.
    pub fn range(&self, length: f32) -> (f32, f32) {
        if !self.trim {
            return (0.0, length);
        }
        let end = self.trim_end.min(length).max(0.0);
        (self.trim_start.clamp(0.0, end), end)
    }
}

/// Properties of one input, read from the attributes of its ObjectValue.
#[derive(Clone, Debug)]
pub(super) struct SlotVals {
    pub weight: f32,
    x: f32,
    y: f32,
    trigger: bool,
    pub interrupt: Option<i32>,
    pub interrupt_trigger: bool,
    pub wait: Option<i32>,
    pub wait_trigger: bool,
    pub when: Option<i32>,
    duration: Option<f32>,
    cubic: Option<bool>,
    pub blend: i32,
    extrapolate: bool,
}

#[derive(Clone, Debug)]
pub(super) struct EdgeVals {
    /// Waits for the state to finish instead of for the expression.
    pub on_finish: bool,
    pub before: bool,
    pub condition: bool,
    pub duration: f32,
    pub cubic: bool,
}

/// Documented for OneShotNode and state machine transitions. The page names
/// no default for the other nodes, so theirs is an estimate.
const BLEND_SECONDS: f32 = 0.15;

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Number,
    Bool,
    Text,
    Enum,
}

/// Every documented property of nodes, inputs and transitions.
const PROPERTIES: &[(&str, Want)] = &[
    ("AnimationId", Want::Text),
    ("Speed", Want::Number),
    ("Reverse", Want::Bool),
    ("Trim", Want::Bool),
    ("TrimStart", Want::Number),
    ("TrimEnd", Want::Number),
    ("PlayMode", Want::Enum),
    ("Weight", Want::Number),
    ("Invert", Want::Bool),
    ("Selection", Want::Text),
    ("DefaultInterruptible", Want::Enum),
    ("DefaultWaitFor", Want::Enum),
    ("DefaultTransitionWhen", Want::Enum),
    ("DefaultTransitionDuration", Want::Number),
    ("DefaultTransitionCurve", Want::Enum),
    ("LoopCount", Want::Number),
    ("PlayCount", Want::Number),
    ("Seed", Want::Number),
    ("Trigger", Want::Bool),
    ("Cancel", Want::Bool),
    ("Interruptible", Want::Bool),
    ("BlendMode", Want::Enum),
    ("TransitionInDuration", Want::Number),
    ("TransitionInCurve", Want::Enum),
    ("TransitionOutDuration", Want::Number),
    ("TransitionOutCurve", Want::Enum),
    ("TransitionOutWhen", Want::Enum),
    ("PhaseSync", Want::Enum),
    ("InputMode", Want::Enum),
    ("Position", Want::Number),
    ("X", Want::Number),
    ("Y", Want::Number),
    ("TransitionOverrideInterruptible", Want::Enum),
    ("InterruptibleTrigger", Want::Bool),
    ("TransitionOverrideWaitFor", Want::Enum),
    ("WaitForTrigger", Want::Bool),
    ("TransitionOverrideWhen", Want::Enum),
    ("TransitionOverrideDuration", Want::Number),
    ("TransitionOverrideCurve", Want::Enum),
    ("Extrapolate", Want::Bool),
    ("WaitFor", Want::Enum),
    ("When", Want::Enum),
    ("Expression", Want::Bool),
    ("Duration", Want::Number),
    ("Curve", Want::Enum),
];

fn fits(want: Want, value: &ExprVal) -> bool {
    match want {
        Want::Number => value.number().is_some(),
        Want::Bool => value.boolean().is_some(),
        Want::Text => matches!(value, ExprVal::Str(_)),
        Want::Enum => matches!(value, ExprVal::Enum(_)) || value.number().is_some(),
    }
}

enum Source {
    Param(usize),
    Expr(CompiledExpr),
}

struct Prop {
    key: &'static str,
    want: Want,
    /// The last value of the right type; a failed expression keeps it.
    value: Option<ExprVal>,
    source: Option<Source>,
}

pub(super) struct Props(Vec<Prop>);

impl Props {
    fn parse(attrs: &Table, params: &ParamTable) -> Self {
        let mut props = Vec::new();
        for &(key, want) in PROPERTIES {
            let raw: Value = attrs.raw_get(key).unwrap_or(Value::Nil);
            let text = match &raw {
                Value::String(s) => Some(s.to_string_lossy()),
                _ => None,
            };
            let mut source = None;
            let mut value = None;
            if let Some(name) = text.as_deref().and_then(|t| t.strip_prefix("param::")) {
                source = params.slot(name).filter(|&s| fits(want, params.get(s))).map(Source::Param);
            } else if key == "Expression" {
                source = text.as_deref().and_then(|t| CompiledExpr::parse(t, params)).map(Source::Expr);
            } else {
                value = ExprVal::from_lua(&raw).filter(|v| fits(want, v));
            }
            // A wired value node replaces the property.
            if let Ok(text) = attrs.raw_get::<String>(format!("{key}Expr")) {
                if let Some(expr) = CompiledExpr::parse(&text, params) {
                    if value.is_none() {
                        value = source.as_ref().and_then(|s| s.eval(params)).filter(|v| fits(want, v));
                    }
                    source = Some(Source::Expr(expr));
                }
            }
            if value.is_some() || source.is_some() {
                props.push(Prop { key, want, value, source });
            }
        }
        let mut props = Self(props);
        props.refresh(params);
        props
    }

    fn refresh(&mut self, params: &ParamTable) -> bool {
        let mut changed = false;
        for prop in &mut self.0 {
            let Some(source) = &prop.source else { continue };
            let next = source.eval(params).filter(|v| fits(prop.want, v));
            if next.is_some() && next != prop.value {
                prop.value = next;
                changed = true;
            }
        }
        changed
    }

    fn volatile(&self) -> bool {
        self.0.iter().any(|p| matches!(&p.source, Some(Source::Expr(e)) if e.draws()))
    }

    fn get(&self, key: &str) -> Option<&ExprVal> {
        self.0.iter().find(|p| p.key == key)?.value.as_ref()
    }

    fn number(&self, key: &str) -> Option<f32> {
        self.get(key)?.number().map(|n| n as f32)
    }

    fn bool(&self, key: &str) -> Option<bool> {
        self.get(key)?.boolean()
    }

    fn text(&self, key: &str) -> Arc<str> {
        match self.get(key) {
            Some(ExprVal::Str(s)) => s.clone(),
            _ => Arc::from(""),
        }
    }

    fn item(&self, key: &str) -> Option<i32> {
        match self.get(key)? {
            ExprVal::Enum(value) => Some(*value),
            value => value.number().map(|n| n as i32),
        }
    }

    /// Only CubicV2 is supported beside Linear.
    fn cubic(&self, key: &str) -> Option<bool> {
        self.item(key).map(|style| style == 5)
    }

    fn seconds(&self, key: &str) -> Option<f32> {
        self.number(key).map(|n| n.max(0.0))
    }

    fn count(&self, key: &str) -> u32 {
        self.number(key).map_or(0, |n| n.max(0.0) as u32)
    }

    fn node(&self) -> Vals {
        Vals {
            id: self.text("AnimationId"),
            speed: self.number("Speed").unwrap_or(1.0),
            reverse: self.bool("Reverse").unwrap_or(false),
            trim: self.bool("Trim").unwrap_or(false),
            trim_start: self.number("TrimStart").unwrap_or(0.0),
            trim_end: self.number("TrimEnd").unwrap_or(0.0),
            play_mode: self.item("PlayMode").unwrap_or(0),
            weight: self.number("Weight").unwrap_or(1.0),
            invert: self.bool("Invert").unwrap_or(false),
            selection: self.text("Selection"),
            interrupt: self.item("DefaultInterruptible").unwrap_or(0),
            wait: self.item("DefaultWaitFor").unwrap_or(0),
            when: self.item("DefaultTransitionWhen").unwrap_or(0),
            duration: self.seconds("DefaultTransitionDuration").unwrap_or(BLEND_SECONDS),
            cubic: self.cubic("DefaultTransitionCurve").unwrap_or(false),
            loops: self.count("LoopCount"),
            plays: self.count("PlayCount"),
            seed: self.get("Seed").and_then(ExprVal::number).unwrap_or(-1.0),
            trigger: self.bool("Trigger").unwrap_or(false),
            cancel: self.bool("Cancel").unwrap_or(false),
            interruptible: self.bool("Interruptible").unwrap_or(true),
            blend: self.item("BlendMode").unwrap_or(0),
            in_duration: self.seconds("TransitionInDuration").unwrap_or(BLEND_SECONDS),
            in_cubic: self.cubic("TransitionInCurve").unwrap_or(false),
            out_duration: self.seconds("TransitionOutDuration").unwrap_or(BLEND_SECONDS),
            out_cubic: self.cubic("TransitionOutCurve").unwrap_or(false),
            out_when: self.item("TransitionOutWhen").unwrap_or(0),
            synced: self.item("PhaseSync").unwrap_or(0) == 0,
            plane: false,
            polar: self.item("InputMode").unwrap_or(0) == 1,
            x: self.number("X").or(self.number("Position")).unwrap_or(0.0),
            y: self.number("Y").unwrap_or(0.0),
        }
    }

    fn slot(&self) -> SlotVals {
        SlotVals {
            weight: self.number("Weight").unwrap_or(1.0),
            x: self.number("X").or(self.number("Position")).unwrap_or(0.0),
            y: self.number("Y").unwrap_or(0.0),
            trigger: self.bool("Trigger").unwrap_or(false),
            interrupt: self.item("TransitionOverrideInterruptible"),
            interrupt_trigger: self.bool("InterruptibleTrigger").unwrap_or(false),
            wait: self.item("TransitionOverrideWaitFor"),
            wait_trigger: self.bool("WaitForTrigger").unwrap_or(false),
            when: self.item("TransitionOverrideWhen"),
            duration: self.seconds("TransitionOverrideDuration"),
            cubic: self.cubic("TransitionOverrideCurve"),
            blend: self.item("BlendMode").unwrap_or(0),
            extrapolate: self.bool("Extrapolate").unwrap_or(false),
        }
    }

    fn edge(&self) -> EdgeVals {
        let conditional = self.0.iter().any(|p| p.key == "Expression");
        EdgeVals {
            // Without WaitFor, an expression decides if there is one (estimate).
            on_finish: self.item("WaitFor").map_or(!conditional, |w| w == 0),
            before: self.item("When").unwrap_or(0) == 1,
            condition: self.bool("Expression").unwrap_or(false),
            duration: self.seconds("Duration").unwrap_or(BLEND_SECONDS),
            cubic: self.cubic("Curve").unwrap_or(false),
        }
    }
}

impl Source {
    fn eval(&self, params: &ParamTable) -> Option<ExprVal> {
        match self {
            Self::Param(slot) => Some(params.get(*slot).clone()),
            Self::Expr(expr) => expr.eval(params),
        }
    }
}

/// The node type with its named pins, bottom operand first. Types without
/// names take any number of inputs.
fn node_type(name: &str) -> Option<(Kind, &'static [&'static str])> {
    Some(match name {
        "ClipNode" => (Kind::Clip(0), &[]),
        "SpeedNode" => (Kind::Speed, &["Pose"]),
        "MaskNode" => (Kind::Mask, &["Pose"]),
        "OverNode" => (Kind::Over, &["Base", "Over"]),
        "AddNode" => (Kind::Add, &["Base", "Additive"]),
        "SubtractNode" => (Kind::Subtract, &["A", "B"]),
        "OneShotNode" => (Kind::OneShot, &["Base", "OneShot"]),
        "CompositeNode" => (Kind::Composite, &["Base"]),
        "Blend1DNode" | "Blend2DNode" => (Kind::Blend, &[]),
        "SelectNode" => (Kind::Select, &[]),
        "PrioritySelectNode" => (Kind::Priority, &[]),
        "SequenceNode" => (Kind::Sequence, &[]),
        "RandomSequenceNode" => (Kind::Random, &[]),
        "StateMachineNode" => (Kind::Machine, &[]),
        _ => return None,
    })
}

/// Adds the node of `path` and its subtree and returns its index.
pub(super) fn parse(
    path: &Table,
    params: &ParamTable,
    nodes: &mut Vec<Node>,
    clips: &mut Vec<Clip>,
    remaining: usize,
) -> Option<usize> {
    let name: String = path.raw_get("kind").ok()?;
    let remaining = remaining.checked_sub(1)?;
    let (mut kind, pins) = node_type(&name)?;
    let props = Props::parse(&path.raw_get("attrs").ok()?, params);
    let mut vals = props.node();
    vals.plane = name == "Blend2DNode";
    let index = nodes.len();
    if let Kind::Clip(clip) = &mut kind {
        *clip = clips.len();
        let id = vals.id.clone();
        if id.is_empty() {
            return None;
        }
        let pending = Some(id.to_string());
        clips.push(Clip { node: index, asset: id, pending, source: None, has_markers: false });
    }
    nodes.push(Node {
        kind,
        props,
        vals,
        inputs: Vec::new(),
        order: Vec::new(),
        weights: Vec::new(),
        mask: None,
        entry: 0,
        edges: Vec::new(),
    });
    let mut inputs: Vec<Slot> = pins.iter().map(|pin| Slot::empty(pin)).collect();
    let mut order = Vec::new();
    // The loader lists the inputs in update order.
    for input in path.raw_get::<Table>("inputs").ok()?.sequence_values::<Table>() {
        let input = input.ok()?;
        let name: String = input.raw_get("name").ok()?;
        let props = Props::parse(&input.raw_get("attrs").ok()?, params);
        let child = match input.raw_get::<Option<Table>>("node").ok()? {
            Some(node) if !is_empty_clip(&node, params) => Some(parse(&node, params, nodes, clips, remaining)?),
            _ => None,
        };
        let slot = Slot { vals: props.slot(), name: name.into(), child, props };
        let at = pins.iter().position(|pin| *pin == &*slot.name).unwrap_or(inputs.len());
        order.push(at as u16);
        if at < inputs.len() {
            inputs[at] = slot;
        } else {
            inputs.push(slot);
        }
    }
    let node = &mut nodes[index];
    node.inputs = inputs;
    node.order = order;
    if let Ok(table) = path.raw_get::<Table>("mask") {
        node.mask = Some(Arc::new(mask(&table)));
    }
    if kind == Kind::Machine {
        node.entry = path.raw_get::<usize>("entry").ok()?.checked_sub(1)?;
        for edge in path.raw_get::<Table>("transitions").ok()?.sequence_values::<Table>() {
            let edge = edge.ok()?;
            let props = Props::parse(&edge.raw_get("attrs").ok()?, params);
            let from = edge.raw_get::<Vec<usize>>("from").ok()?;
            node.edges.push(Edge {
                from: from.into_iter().map(|i| i - 1).collect(),
                to: edge.raw_get::<usize>("to").ok()? - 1,
                priority: edge.raw_get("priority").ok()?,
                vals: props.edge(),
                props,
            });
        }
        node.edges.sort_by_key(|e| std::cmp::Reverse(e.priority));
    }
    node.weigh();
    Some(index)
}

/// A clip node without an asset gives an empty pose.
fn is_empty_clip(node: &Table, params: &ParamTable) -> bool {
    node.raw_get::<String>("kind").is_ok_and(|k| k == "ClipNode")
        && node
            .raw_get::<Table>("attrs")
            .is_ok_and(|a| Props::parse(&a, params).text("AnimationId").is_empty())
}

/// Weights by part or bone name. Masks made from a HumanoidRigDescription
/// name its joints, so those also count for the part they move.
fn mask(table: &Table) -> MaskTable {
    const JOINTS: &[(&str, &str)] = &[
        ("Root", "LowerTorso"),
        ("Waist", "UpperTorso"),
        ("Chest", "UpperTorso"),
        ("Neck", "Head"),
        ("LeftShoulder", "LeftUpperArm"),
        ("LeftElbow", "LeftLowerArm"),
        ("LeftWrist", "LeftHand"),
        ("RightShoulder", "RightUpperArm"),
        ("RightElbow", "RightLowerArm"),
        ("RightWrist", "RightHand"),
        ("LeftHip", "LeftUpperLeg"),
        ("LeftKnee", "LeftLowerLeg"),
        ("LeftAnkle", "LeftFoot"),
        ("RightHip", "RightUpperLeg"),
        ("RightKnee", "RightLowerLeg"),
        ("RightAnkle", "RightFoot"),
    ];
    let mut weights = MaskTable::default();
    for (name, weight) in table.pairs::<String, f64>().flatten() {
        weights.insert(ustr(&name), (weight as f32).clamp(0.0, 1.0));
    }
    for (joint, part) in JOINTS {
        if let Some(&weight) = weights.get(&ustr(joint)) {
            weights.entry(ustr(part)).or_insert(weight);
        }
    }
    weights
}

impl Slot {
    fn empty(name: &str) -> Self {
        let props = Props(Vec::new());
        Self { name: name.into(), child: None, vals: props.slot(), props }
    }
}

impl Node {
    pub fn volatile(&self) -> bool {
        self.props.volatile()
            || self.inputs.iter().any(|i| i.props.volatile())
            || self.edges.iter().any(|e| e.props.volatile())
    }

    pub fn refresh(&mut self, params: &ParamTable) {
        let mut moved = false;
        if self.props.refresh(params) {
            self.vals = Vals { plane: self.vals.plane, ..self.props.node() };
            moved = true;
        }
        for input in &mut self.inputs {
            if input.props.refresh(params) {
                input.vals = input.props.slot();
                moved = true;
            }
        }
        for edge in &mut self.edges {
            if edge.props.refresh(params) {
                edge.vals = edge.props.edge();
            }
        }
        if moved {
            self.weigh();
        }
    }

    /// The connected input that `Selection` names.
    pub fn selected(&self) -> Option<usize> {
        self.inputs.iter().position(|i| i.child.is_some() && *i.name == *self.vals.selection)
    }

    /// The first connected input whose trigger is true.
    pub fn triggered(&self) -> Option<usize> {
        self.inputs.iter().position(|i| i.child.is_some() && i.vals.trigger)
    }

    /// The connected input after `now`, or the first one.
    pub fn next_input(&self, now: Option<usize>) -> Option<usize> {
        let start = now.map_or(0, |now| now + 1);
        (start..self.inputs.len()).find(|&i| self.inputs[i].child.is_some())
    }

    /// Duration and curve of a blend with the overrides of `input`.
    pub fn blend_into(&self, input: usize) -> (f32, bool) {
        let slot = &self.inputs[input].vals;
        (slot.duration.unwrap_or(self.vals.duration), slot.cubic.unwrap_or(self.vals.cubic))
    }

    pub fn heaviest(&self) -> Option<usize> {
        let heavier = |a: &&(u16, f32), b: &&(u16, f32)| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0));
        self.weights.iter().max_by(heavier).map(|w| w.0 as usize)
    }

    pub fn layer_weight(&self, input: usize) -> f32 {
        let slot = &self.inputs[input].vals;
        if slot.extrapolate { slot.weight } else { slot.weight.clamp(0.0, 1.0) }
    }

    /// What an event of this input keeps of its weight on the way up.
    pub fn event_weight(&self, input: usize) -> f32 {
        match self.kind {
            Kind::Over if input == 1 => self.vals.weight,
            Kind::Composite if input > 0 => self.layer_weight(input),
            _ => 1.0,
        }
    }

    fn weigh(&mut self) {
        if self.kind != Kind::Blend {
            return;
        }
        let at = [self.vals.x, self.vals.y];
        let mut points: Vec<(u16, [f32; 2])> = self
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, i)| i.child.is_some())
            .map(|(i, slot)| (i as u16, [slot.vals.x, slot.vals.y]))
            .collect();
        // Only the first of several inputs at one position plays.
        for i in (1..points.len()).rev() {
            if points[..i].iter().any(|p| p.1 == points[i].1) {
                points.remove(i);
            }
        }
        self.weights = if self.vals.plane {
            plane_weights(&points, at, self.vals.polar)
        } else {
            line_weights(points, at[0])
        };
    }
}

/// The two inputs around the position, or the two nearest outside the range,
/// where the blend goes on beyond them.
fn line_weights(mut points: Vec<(u16, [f32; 2])>, x: f32) -> Vec<(u16, f32)> {
    points.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
    if points.len() < 2 {
        return points.iter().map(|p| (p.0, 1.0)).collect();
    }
    let upper = points.partition_point(|p| p.1[0] <= x).clamp(1, points.len() - 1);
    let ((a, from), (b, to)) = (points[upper - 1], points[upper]);
    let span = to[0] - from[0];
    let t = if span > 0.0 { (x - from[0]) / span } else { 1.0 };
    match t {
        0.0 => vec![(a, 1.0)],
        1.0 => vec![(b, 1.0)],
        t => vec![(a, 1.0 - t), (b, t)],
    }
}

/// Gradient band weights. Roblox does not document its method; this one gives
/// each input its full weight at its own point and blends smoothly between
/// any set of points. Directions count twice as much as magnitudes in polar
/// mode. Both are estimates.
fn plane_weights(points: &[(u16, [f32; 2])], at: [f32; 2], polar: bool) -> Vec<(u16, f32)> {
    const DIRECTION: f32 = 2.0;
    let difference = |from: [f32; 2], to: [f32; 2], scale: f32| {
        if !polar {
            return [to[0] - from[0], to[1] - from[1]];
        }
        // Without a magnitude there is no direction to differ in.
        let turn = if from[1] == 0.0 || to[1] == 0.0 {
            0.0
        } else {
            let turn = (to[0] - from[0]).rem_euclid(std::f32::consts::TAU);
            if turn > std::f32::consts::PI { turn - std::f32::consts::TAU } else { turn }
        };
        [(to[1] - from[1]) / scale, turn * DIRECTION]
    };
    let mut weights = Vec::with_capacity(points.len());
    for (i, &(input, point)) in points.iter().enumerate() {
        let mut weight = 1.0f32;
        for (j, &(_, other)) in points.iter().enumerate() {
            let scale = ((point[1].abs() + other[1].abs()) / 2.0).max(f32::MIN_POSITIVE);
            let axis = difference(point, other, scale);
            let length = axis[0] * axis[0] + axis[1] * axis[1];
            if i != j && length > 0.0 {
                let here = difference(point, at, scale);
                weight = weight.min((1.0 - (here[0] * axis[0] + here[1] * axis[1]) / length).clamp(0.0, 1.0));
            }
        }
        if weight > 0.0 {
            weights.push((input, weight));
        }
    }
    let total: f32 = weights.iter().map(|w| w.1).sum();
    for weight in &mut weights {
        weight.1 /= total;
    }
    if weights.is_empty() {
        weights.extend(points.first().map(|p| (p.0, 1.0)));
    }
    weights
}
