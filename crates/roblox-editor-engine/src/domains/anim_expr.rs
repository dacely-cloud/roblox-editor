//! Animation Graph expressions: the Luau subset that Roblox documents for
//! value nodes and state machine transitions
//! (create.roblox.com/docs/animation/expressions). The text comes from
//! assets, so it is parsed and evaluated here with bounds and never runs as a
//! script.

use glam::{Mat3, Vec2, Vec3};
use mlua::{Table, Value};
use std::collections::HashMap;
use std::sync::Arc;

use crate::ltypes::{LColor3, LEnumItem, LVector2, LVector3};

// Bounds of this evaluator. Roblox documents none for expression text.
const MAX_EXPR_BYTES: usize = 4096;
const MAX_TOKENS: usize = 1024;
const MAX_DEPTH: usize = 48;
const MAX_STRING: usize = 256;
const MAX_ARGS: usize = 32;

/// Names that a local or a parameter cannot take over.
const RESERVED: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while", "math", "Vector2",
    "Vector3", "Color3", "CFrame",
];

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ExprVal {
    Nil,
    Number(f64),
    Bool(bool),
    Str(Arc<str>),
    Vec2(Vec2),
    Vec3(Vec3),
    Color(Vec3),
    CFrame(Vec3, Mat3),
    /// An EnumItem, by value. Only a parameter can hold one.
    Enum(i32),
}

impl ExprVal {
    pub(super) fn from_lua(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Integer(i) => Self::Number(*i as f64),
            Value::Number(n) if n.is_finite() => Self::Number(*n),
            Value::Boolean(b) => Self::Bool(*b),
            Value::String(s) => Self::Str(Arc::from(s.to_string_lossy().as_ref())),
            Value::Vector(v) => Self::Vec3(Vec3::new(v.x(), v.y(), v.z())),
            Value::UserData(u) => {
                if let Ok(e) = u.borrow::<LEnumItem>() {
                    Self::Enum(e.value as i32)
                } else if let Ok(v) = u.borrow::<LVector2>() {
                    Self::Vec2(v.0)
                } else if let Ok(v) = u.borrow::<LVector3>() {
                    Self::Vec3(v.0)
                } else if let Ok(c) = u.borrow::<LColor3>() {
                    Self::Color(Vec3::from_array(c.0))
                } else if let Some(c) = crate::ltypes::cframe_of(u) {
                    Self::CFrame(c.pos, c.rot)
                } else {
                    return None;
                }
            }
            _ => return None,
        })
    }

    fn truthy(&self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }

    pub(super) fn number(&self) -> Option<f64> {
        match self {
            Self::Number(n) if (*n as f32).is_finite() => Some(*n),
            _ => None,
        }
    }

    pub(super) fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct ParamTable {
    indices: HashMap<String, usize>,
    values: Vec<ExprVal>,
}

impl ParamTable {
    pub(super) fn from_defaults(defaults: &Table) -> Self {
        let mut table = Self::default();
        for pair in defaults.pairs::<String, Value>() {
            let Ok((name, value)) = pair else { continue };
            let Some(value) = ExprVal::from_lua(&value) else { continue };
            table.indices.insert(name, table.values.len());
            table.values.push(value);
        }
        table
    }

    pub(super) fn slot(&self, name: &str) -> Option<usize> {
        self.indices.get(name).copied()
    }

    pub(super) fn get(&self, slot: usize) -> &ExprVal {
        &self.values[slot]
    }

    /// Whether the value changed. A value of another type is ignored.
    pub(super) fn set(&mut self, name: &str, value: &Value) -> bool {
        let Some(slot) = self.slot(name) else { return false };
        let Some(value) = ExprVal::from_lua(value) else { return false };
        let old = &mut self.values[slot];
        if std::mem::discriminant(old) != std::mem::discriminant(&value) || *old == value {
            return false;
        }
        *old = value;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Func {
    Abs,
    Acos,
    Asin,
    Atan,
    Atan2,
    Ceil,
    Clamp,
    Cos,
    Cosh,
    Deg,
    Exp,
    Floor,
    Fmod,
    IsFinite,
    IsInf,
    IsNan,
    Ldexp,
    Lerp,
    Log,
    Log10,
    Map,
    Max,
    Min,
    Modf,
    Pow,
    Rad,
    Random,
    Round,
    Sign,
    Sin,
    Sinh,
    Sqrt,
    Tan,
    Tanh,
    Vector2,
    Vector3,
    Color3,
    FromRgb,
    CFrame,
    Angles,
    Orientation,
    LookAt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Member {
    X,
    Y,
    Z,
    R,
    G,
    B,
    Magnitude,
    Unit,
    Position,
    Rotation,
    LookVector,
    RightVector,
    UpVector,
}

#[derive(Clone, Debug)]
enum Node {
    Const(ExprVal),
    Param(usize),
    Local(usize),
    Neg(Box<Node>),
    Not(Box<Node>),
    Binary(BinOp, Box<Node>, Box<Node>),
    If(Vec<(Node, Node)>, Box<Node>),
    Call(Func, Vec<Node>),
    Member(Box<Node>, Member),
}

#[derive(Clone, Debug)]
enum Stmt {
    /// Locals are numbered in the order of their declarations.
    Local(Node),
    Value(Node),
    Return(Node),
    If(Vec<(Node, Vec<Stmt>)>, Vec<Stmt>),
}

#[derive(Clone, Debug)]
pub(super) struct CompiledExpr {
    body: Vec<Stmt>,
    draws: bool,
}

impl CompiledExpr {
    pub(super) fn parse(src: &str, schema: &ParamTable) -> Option<Self> {
        if src.len() > MAX_EXPR_BYTES {
            return None;
        }
        let tokens = tokenize(src)?;
        let mut parser = Parser { tokens, pos: 0, schema, locals: Vec::new(), draws: false };
        let body = parser.block(true)?;
        let whole = parser.pos == parser.tokens.len() && !body.is_empty();
        whole.then_some(Self { body, draws: parser.draws })
    }

    /// Whether the value changes without a parameter, through math.random.
    pub(super) fn draws(&self) -> bool {
        self.draws
    }

    /// `None` after an operation that would raise an error in Luau.
    pub(super) fn eval(&self, params: &ParamTable) -> Option<ExprVal> {
        let mut last = ExprVal::Nil;
        run(&self.body, params, &mut Vec::new(), &mut last)?;
        Some(last)
    }
}

/// Runs the statements. The last standalone expression is the result unless a
/// `return` came first; the answer says whether one did.
fn run(body: &[Stmt], params: &ParamTable, locals: &mut Vec<ExprVal>, out: &mut ExprVal) -> Option<bool> {
    for stmt in body {
        match stmt {
            Stmt::Local(node) => {
                let value = eval(node, params, locals)?;
                locals.push(value);
            }
            Stmt::Value(node) => *out = eval(node, params, locals)?,
            Stmt::Return(node) => {
                *out = eval(node, params, locals)?;
                return Some(true);
            }
            Stmt::If(arms, otherwise) => {
                let mut chosen = otherwise;
                for (condition, arm) in arms {
                    if eval(condition, params, locals)?.truthy() {
                        chosen = arm;
                        break;
                    }
                }
                if run(chosen, params, locals, out)? {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Str(Arc<str>),
    Word(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "..", "//", "==", "~=", "<=", ">=", "<", ">", "+", "-", "*", "/", "%", "^", "(", ")", ",", ".",
    "=", ";",
];

fn tokenize(src: &str) -> Option<Vec<Token>> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if !b.is_ascii() || out.len() >= MAX_TOKENS {
            return None;
        }
        if src[i..].starts_with("--") {
            i = src[i..].find('\n').map_or(bytes.len(), |n| i + n);
        } else if b.is_ascii_digit() || (b == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < bytes.len() {
                let exponent = matches!(bytes[i], b'+' | b'-') && matches!(bytes[i - 1], b'e' | b'E');
                // Two dots start a concatenation, not a fraction.
                let fraction = bytes[i] == b'.' && bytes.get(i + 1) != Some(&b'.');
                if !(bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || fraction || exponent) {
                    break;
                }
                i += 1;
            }
            let text = src[start..i].replace('_', "");
            let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
            out.push(Token::Number(match hex {
                Some(digits) => u64::from_str_radix(digits, 16).ok()? as f64,
                None => text.parse().ok()?,
            }));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token::Word(src[start..i].to_owned()));
        } else if matches!(b, b'"' | b'\'') {
            let end = src[i + 1..].find(b as char)? + i + 1;
            let text = &src[i + 1..end];
            // Escapes are not in the documented subset.
            if text.len() > MAX_STRING || text.contains(['\\', '\n']) {
                return None;
            }
            out.push(Token::Str(Arc::from(text)));
            i = end + 1;
        } else {
            let op = OPS.iter().find(|op| src[i..].starts_with(**op))?;
            out.push(Token::Op(op));
            i += op.len();
        }
    }
    Some(out)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    schema: &'a ParamTable,
    locals: Vec<String>,
    draws: bool,
}

impl Parser<'_> {
    fn op(&mut self, op: &str) -> bool {
        let hit = matches!(self.tokens.get(self.pos), Some(Token::Op(o)) if *o == op);
        self.pos += usize::from(hit);
        hit
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(self.tokens.get(self.pos), Some(Token::Word(w)) if w == word)
    }

    fn word(&mut self, word: &str) -> bool {
        let hit = self.at_word(word);
        self.pos += usize::from(hit);
        hit
    }

    fn name(&mut self) -> Option<String> {
        let Some(Token::Word(w)) = self.tokens.get(self.pos) else { return None };
        self.pos += 1;
        Some(w.clone())
    }

    /// Statements up to the end of the text or of an `if` body. Inside a body
    /// only `return` and a standalone expression are documented.
    fn block(&mut self, top: bool) -> Option<Vec<Stmt>> {
        let mut out = Vec::new();
        while self.pos < self.tokens.len() {
            if !top && ["end", "else", "elseif"].iter().any(|w| self.at_word(w)) {
                break;
            }
            if self.word("return") {
                out.push(Stmt::Return(self.expr(0)?));
                self.op(";");
                break;
            }
            if top && self.word("local") {
                let name = self.name()?;
                if RESERVED.contains(&name.as_str()) || !self.op("=") {
                    return None;
                }
                out.push(Stmt::Local(self.expr(0)?));
                self.locals.push(name);
            } else if top && self.at_word("if") {
                let start = self.pos;
                match self.if_block() {
                    Some(stmt) => out.push(stmt),
                    // The value form `if a then b else c` has no `end`.
                    None => {
                        self.pos = start;
                        out.push(Stmt::Value(self.expr(0)?));
                    }
                }
            } else {
                out.push(Stmt::Value(self.expr(0)?));
            }
            self.op(";");
        }
        Some(out)
    }

    fn if_block(&mut self) -> Option<Stmt> {
        let mut arms = Vec::new();
        let mut otherwise = Vec::new();
        while self.word(if arms.is_empty() { "if" } else { "elseif" }) {
            let condition = self.expr(0)?;
            if !self.word("then") {
                return None;
            }
            arms.push((condition, self.block(false)?));
        }
        if self.word("else") {
            otherwise = self.block(false)?;
        }
        self.word("end").then_some(Stmt::If(arms, otherwise))
    }

    fn binary_op(&self) -> Option<(BinOp, u8, u8)> {
        // Luau's left and right binding powers; `..` and `^` bind to the right.
        Some(match self.tokens.get(self.pos)? {
            Token::Word(w) if w == "or" => (BinOp::Or, 1, 2),
            Token::Word(w) if w == "and" => (BinOp::And, 3, 4),
            Token::Op(op) => match *op {
                "<" => (BinOp::Lt, 5, 6),
                ">" => (BinOp::Gt, 5, 6),
                "<=" => (BinOp::Le, 5, 6),
                ">=" => (BinOp::Ge, 5, 6),
                "==" => (BinOp::Eq, 5, 6),
                "~=" => (BinOp::Ne, 5, 6),
                ".." => (BinOp::Concat, 8, 7),
                "+" => (BinOp::Add, 9, 10),
                "-" => (BinOp::Sub, 9, 10),
                "*" => (BinOp::Mul, 11, 12),
                "/" => (BinOp::Div, 11, 12),
                "//" => (BinOp::FloorDiv, 11, 12),
                "%" => (BinOp::Mod, 11, 12),
                "^" => (BinOp::Pow, 16, 15),
                _ => return None,
            },
            _ => return None,
        })
    }

    fn expr(&mut self, depth: usize) -> Option<Node> {
        self.binary(0, depth)
    }

    fn binary(&mut self, min: u8, depth: usize) -> Option<Node> {
        const UNARY: u8 = 13;
        if depth > MAX_DEPTH {
            return None;
        }
        let mut lhs = if self.op("-") {
            Node::Neg(Box::new(self.binary(UNARY, depth + 1)?))
        } else if self.word("not") {
            Node::Not(Box::new(self.binary(UNARY, depth + 1)?))
        } else {
            self.postfix(depth + 1)?
        };
        while let Some((op, left, right)) = self.binary_op() {
            if left < min {
                break;
            }
            self.pos += 1;
            let rhs = self.binary(right, depth + 1)?;
            lhs = Node::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    fn postfix(&mut self, depth: usize) -> Option<Node> {
        let mut node = self.primary(depth)?;
        while self.op(".") {
            let member = match self.name()?.as_str() {
                "X" => Member::X,
                "Y" => Member::Y,
                "Z" => Member::Z,
                "R" => Member::R,
                "G" => Member::G,
                "B" => Member::B,
                "Magnitude" => Member::Magnitude,
                "Unit" => Member::Unit,
                "Position" => Member::Position,
                "Rotation" => Member::Rotation,
                "LookVector" => Member::LookVector,
                "RightVector" => Member::RightVector,
                "UpVector" => Member::UpVector,
                _ => return None,
            };
            node = Node::Member(Box::new(node), member);
        }
        Some(node)
    }

    fn primary(&mut self, depth: usize) -> Option<Node> {
        let token = self.tokens.get(self.pos)?.clone();
        self.pos += 1;
        let name = match token {
            Token::Number(n) => return Some(Node::Const(ExprVal::Number(n))),
            Token::Str(s) => return Some(Node::Const(ExprVal::Str(s))),
            Token::Op("(") => {
                let node = self.expr(depth + 1)?;
                return self.op(")").then_some(node);
            }
            Token::Op(_) => return None,
            Token::Word(w) => w,
        };
        match name.as_str() {
            "true" => return Some(Node::Const(ExprVal::Bool(true))),
            "false" => return Some(Node::Const(ExprVal::Bool(false))),
            "nil" => return Some(Node::Const(ExprVal::Nil)),
            "if" => {
                let mut arms = Vec::new();
                loop {
                    let condition = self.expr(depth + 1)?;
                    if !self.word("then") {
                        return None;
                    }
                    arms.push((condition, self.expr(depth + 1)?));
                    if !self.word("elseif") {
                        break;
                    }
                }
                if !self.word("else") {
                    return None;
                }
                return Some(Node::If(arms, Box::new(self.expr(depth + 1)?)));
            }
            "math" | "Vector2" | "Vector3" | "Color3" | "CFrame" => {
                if !self.op(".") {
                    return None;
                }
                let member = self.name()?;
                if let Some(value) = constant(&name, &member) {
                    return Some(Node::Const(value));
                }
                let (func, least, most) = function(&name, &member)?;
                self.draws |= func == Func::Random;
                let args = self.arguments(depth + 1)?;
                return (least..=most).contains(&args.len()).then_some(Node::Call(func, args));
            }
            _ => {}
        }
        if let Some(i) = self.locals.iter().rposition(|l| *l == name) {
            return Some(Node::Local(i));
        }
        if RESERVED.contains(&name.as_str()) {
            return None;
        }
        self.schema.slot(&name).map(Node::Param)
    }

    fn arguments(&mut self, depth: usize) -> Option<Vec<Node>> {
        if !self.op("(") {
            return None;
        }
        let mut args = Vec::new();
        if self.op(")") {
            return Some(args);
        }
        loop {
            args.push(self.expr(depth)?);
            if !self.op(",") {
                return self.op(")").then_some(args);
            }
        }
    }
}

fn constant(library: &str, member: &str) -> Option<ExprVal> {
    Some(match (library, member) {
        ("math", "pi") => ExprVal::Number(std::f64::consts::PI),
        ("math", "huge") => ExprVal::Number(f64::INFINITY),
        ("Vector2", "zero") => ExprVal::Vec2(Vec2::ZERO),
        ("Vector2", "one") => ExprVal::Vec2(Vec2::ONE),
        ("Vector2", "xAxis") => ExprVal::Vec2(Vec2::X),
        ("Vector2", "yAxis") => ExprVal::Vec2(Vec2::Y),
        ("Vector3", "zero") => ExprVal::Vec3(Vec3::ZERO),
        ("Vector3", "one") => ExprVal::Vec3(Vec3::ONE),
        ("Vector3", "xAxis") => ExprVal::Vec3(Vec3::X),
        ("Vector3", "yAxis") => ExprVal::Vec3(Vec3::Y),
        ("Vector3", "zAxis") => ExprVal::Vec3(Vec3::Z),
        ("CFrame", "identity") => ExprVal::CFrame(Vec3::ZERO, Mat3::IDENTITY),
        _ => return None,
    })
}

/// The function with its smallest and largest argument count. Studio does not
/// support math.frexp, math.noise and math.randomseed either.
fn function(library: &str, member: &str) -> Option<(Func, usize, usize)> {
    Some(match (library, member) {
        ("math", "abs") => (Func::Abs, 1, 1),
        ("math", "acos") => (Func::Acos, 1, 1),
        ("math", "asin") => (Func::Asin, 1, 1),
        ("math", "atan") => (Func::Atan, 1, 1),
        ("math", "atan2") => (Func::Atan2, 2, 2),
        ("math", "ceil") => (Func::Ceil, 1, 1),
        ("math", "clamp") => (Func::Clamp, 3, 3),
        ("math", "cos") => (Func::Cos, 1, 1),
        ("math", "cosh") => (Func::Cosh, 1, 1),
        ("math", "deg") => (Func::Deg, 1, 1),
        ("math", "exp") => (Func::Exp, 1, 1),
        ("math", "floor") => (Func::Floor, 1, 1),
        ("math", "fmod") => (Func::Fmod, 2, 2),
        ("math", "isfinite") => (Func::IsFinite, 1, 1),
        ("math", "isinf") => (Func::IsInf, 1, 1),
        ("math", "isnan") => (Func::IsNan, 1, 1),
        ("math", "ldexp") => (Func::Ldexp, 2, 2),
        ("math", "lerp") => (Func::Lerp, 3, 3),
        ("math", "log") => (Func::Log, 1, 2),
        ("math", "log10") => (Func::Log10, 1, 1),
        ("math", "map") => (Func::Map, 5, 5),
        ("math", "max") => (Func::Max, 1, MAX_ARGS),
        ("math", "min") => (Func::Min, 1, MAX_ARGS),
        ("math", "modf") => (Func::Modf, 1, 1),
        ("math", "pow") => (Func::Pow, 2, 2),
        ("math", "rad") => (Func::Rad, 1, 1),
        ("math", "random") => (Func::Random, 0, 2),
        ("math", "round") => (Func::Round, 1, 1),
        ("math", "sign") => (Func::Sign, 1, 1),
        ("math", "sin") => (Func::Sin, 1, 1),
        ("math", "sinh") => (Func::Sinh, 1, 1),
        ("math", "sqrt") => (Func::Sqrt, 1, 1),
        ("math", "tan") => (Func::Tan, 1, 1),
        ("math", "tanh") => (Func::Tanh, 1, 1),
        ("Vector2", "new") => (Func::Vector2, 0, 2),
        ("Vector3", "new") => (Func::Vector3, 0, 3),
        ("Color3", "new") => (Func::Color3, 0, 3),
        ("Color3", "fromRGB") => (Func::FromRgb, 3, 3),
        ("CFrame", "new") => (Func::CFrame, 0, 3),
        ("CFrame", "Angles" | "fromEulerAnglesXYZ") => (Func::Angles, 3, 3),
        ("CFrame", "fromOrientation" | "fromEulerAnglesYXZ") => (Func::Orientation, 3, 3),
        ("CFrame", "lookAt") => (Func::LookAt, 2, 3),
        _ => return None,
    })
}

fn eval(node: &Node, params: &ParamTable, locals: &[ExprVal]) -> Option<ExprVal> {
    Some(match node {
        Node::Const(v) => v.clone(),
        Node::Param(slot) => params.get(*slot).clone(),
        Node::Local(i) => locals.get(*i)?.clone(),
        Node::Neg(inner) => match eval(inner, params, locals)? {
            ExprVal::Number(n) => ExprVal::Number(-n),
            ExprVal::Vec2(v) => ExprVal::Vec2(-v),
            ExprVal::Vec3(v) => ExprVal::Vec3(-v),
            _ => return None,
        },
        Node::Not(inner) => ExprVal::Bool(!eval(inner, params, locals)?.truthy()),
        Node::Binary(op @ (BinOp::And | BinOp::Or), lhs, rhs) => {
            let l = eval(lhs, params, locals)?;
            if l.truthy() == (*op == BinOp::And) {
                return eval(rhs, params, locals);
            }
            l
        }
        Node::Binary(op, lhs, rhs) => {
            return binary(*op, eval(lhs, params, locals)?, eval(rhs, params, locals)?);
        }
        Node::If(arms, otherwise) => {
            for (condition, value) in arms {
                if eval(condition, params, locals)?.truthy() {
                    return eval(value, params, locals);
                }
            }
            return eval(otherwise, params, locals);
        }
        Node::Member(inner, member) => return member_of(eval(inner, params, locals)?, *member),
        Node::Call(func, args) => {
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                values.push(eval(arg, params, locals)?);
            }
            return call(*func, &values);
        }
    })
}

fn binary(op: BinOp, l: ExprVal, r: ExprVal) -> Option<ExprVal> {
    use ExprVal as V;
    Some(match (op, l, r) {
        (BinOp::Eq, l, r) => V::Bool(l == r),
        (BinOp::Ne, l, r) => V::Bool(l != r),
        (_, V::Number(a), V::Number(b)) => match op {
            BinOp::Add => V::Number(a + b),
            BinOp::Sub => V::Number(a - b),
            BinOp::Mul => V::Number(a * b),
            BinOp::Div => V::Number(a / b),
            BinOp::FloorDiv => V::Number((a / b).floor()),
            BinOp::Mod => V::Number(a - (a / b).floor() * b),
            BinOp::Pow => V::Number(a.powf(b)),
            BinOp::Lt => V::Bool(a < b),
            BinOp::Le => V::Bool(a <= b),
            BinOp::Gt => V::Bool(a > b),
            BinOp::Ge => V::Bool(a >= b),
            _ => return None,
        },
        (BinOp::Concat, V::Str(a), V::Str(b)) if a.len() + b.len() <= MAX_STRING => {
            V::Str(Arc::from(format!("{a}{b}")))
        }
        (BinOp::Add, V::Vec2(a), V::Vec2(b)) => V::Vec2(a + b),
        (BinOp::Sub, V::Vec2(a), V::Vec2(b)) => V::Vec2(a - b),
        (BinOp::Mul, V::Vec2(a), V::Vec2(b)) => V::Vec2(a * b),
        (BinOp::Div, V::Vec2(a), V::Vec2(b)) => V::Vec2(a / b),
        (BinOp::Mul, V::Vec2(a), V::Number(n)) | (BinOp::Mul, V::Number(n), V::Vec2(a)) => V::Vec2(a * n as f32),
        (BinOp::Div, V::Vec2(a), V::Number(n)) => V::Vec2(a / n as f32),
        (BinOp::Add, V::Vec3(a), V::Vec3(b)) => V::Vec3(a + b),
        (BinOp::Sub, V::Vec3(a), V::Vec3(b)) => V::Vec3(a - b),
        (BinOp::Mul, V::Vec3(a), V::Vec3(b)) => V::Vec3(a * b),
        (BinOp::Div, V::Vec3(a), V::Vec3(b)) => V::Vec3(a / b),
        (BinOp::Mul, V::Vec3(a), V::Number(n)) | (BinOp::Mul, V::Number(n), V::Vec3(a)) => V::Vec3(a * n as f32),
        (BinOp::Div, V::Vec3(a), V::Number(n)) => V::Vec3(a / n as f32),
        (BinOp::Mul, V::CFrame(p, m), V::CFrame(q, n)) => V::CFrame(p + m * q, m * n),
        (BinOp::Mul, V::CFrame(p, m), V::Vec3(v)) => V::Vec3(p + m * v),
        (BinOp::Add, V::CFrame(p, m), V::Vec3(v)) => V::CFrame(p + v, m),
        (BinOp::Sub, V::CFrame(p, m), V::Vec3(v)) => V::CFrame(p - v, m),
        _ => return None,
    })
}

fn member_of(value: ExprVal, member: Member) -> Option<ExprVal> {
    use ExprVal as V;
    let number = |f: f32| V::Number(f as f64);
    Some(match (value, member) {
        (V::Vec2(v), Member::X) => number(v.x),
        (V::Vec2(v), Member::Y) => number(v.y),
        (V::Vec2(v), Member::Magnitude) => number(v.length()),
        (V::Vec2(v), Member::Unit) => V::Vec2(v / v.length()),
        (V::Vec3(v) | V::CFrame(v, _), Member::X) => number(v.x),
        (V::Vec3(v) | V::CFrame(v, _), Member::Y) => number(v.y),
        (V::Vec3(v) | V::CFrame(v, _), Member::Z) => number(v.z),
        (V::Vec3(v), Member::Magnitude) => number(v.length()),
        (V::Vec3(v), Member::Unit) => V::Vec3(v / v.length()),
        (V::Color(c), Member::R) => number(c.x),
        (V::Color(c), Member::G) => number(c.y),
        (V::Color(c), Member::B) => number(c.z),
        (V::CFrame(p, _), Member::Position) => V::Vec3(p),
        (V::CFrame(_, m), Member::Rotation) => V::CFrame(Vec3::ZERO, m),
        (V::CFrame(_, m), Member::LookVector) => V::Vec3(-m.z_axis),
        (V::CFrame(_, m), Member::RightVector) => V::Vec3(m.x_axis),
        (V::CFrame(_, m), Member::UpVector) => V::Vec3(m.y_axis),
        _ => return None,
    })
}

fn look_at(at: Vec3, target: Vec3, up: Vec3) -> ExprVal {
    let back = (at - target).normalize_or_zero();
    if back == Vec3::ZERO {
        return ExprVal::CFrame(at, Mat3::IDENTITY);
    }
    // Straight up or down has no right vector of its own.
    let right = up.cross(back).try_normalize().unwrap_or(Vec3::X);
    ExprVal::CFrame(at, Mat3::from_cols(right, back.cross(right), back))
}

fn call(func: Func, args: &[ExprVal]) -> Option<ExprVal> {
    use ExprVal as V;
    match (func, args) {
        (Func::CFrame, []) => return constant("CFrame", "identity"),
        (Func::CFrame, [V::Vec3(p)]) => return Some(V::CFrame(*p, Mat3::IDENTITY)),
        (Func::CFrame | Func::LookAt, [V::Vec3(a), V::Vec3(b)]) => return Some(look_at(*a, *b, Vec3::Y)),
        (Func::LookAt, [V::Vec3(a), V::Vec3(b), V::Vec3(up)]) => return Some(look_at(*a, *b, *up)),
        _ => {}
    }
    let mut n = [0.0f64; MAX_ARGS];
    for (slot, arg) in n.iter_mut().zip(args) {
        let V::Number(v) = arg else { return None };
        *slot = *v;
    }
    let count = args.len();
    let [a, b, c, d, e] = [n[0], n[1], n[2], n[3], n[4]];
    let v3 = Vec3::new(a as f32, b as f32, c as f32);
    Some(V::Number(match func {
        Func::Abs => a.abs(),
        Func::Acos => a.acos(),
        Func::Asin => a.asin(),
        Func::Atan => a.atan(),
        Func::Atan2 => a.atan2(b),
        Func::Ceil => a.ceil(),
        // Luau raises an error when the bounds are the wrong way round.
        Func::Clamp if b <= c => a.max(b).min(c),
        Func::Cos => a.cos(),
        Func::Cosh => a.cosh(),
        Func::Deg => a.to_degrees(),
        Func::Exp => a.exp(),
        Func::Floor => a.floor(),
        Func::Fmod => a % b,
        Func::IsFinite => return Some(V::Bool(a.is_finite())),
        Func::IsInf => return Some(V::Bool(a.is_infinite())),
        Func::IsNan => return Some(V::Bool(a.is_nan())),
        Func::Ldexp => a * 2f64.powf(b.trunc()),
        Func::Lerp if c == 1.0 => b,
        Func::Lerp => a + (b - a) * c,
        Func::Log if count == 1 => a.ln(),
        Func::Log => a.ln() / b.ln(),
        Func::Log10 => a.log10(),
        Func::Map => d + (a - b) * (e - d) / (c - b),
        Func::Max => n[..count].iter().copied().fold(f64::NEG_INFINITY, f64::max),
        Func::Min => n[..count].iter().copied().fold(f64::INFINITY, f64::min),
        // Studio returns the integer part only, for now.
        Func::Modf => a.trunc(),
        Func::Pow => a.powf(b),
        Func::Rad => a.to_radians(),
        Func::Random => {
            let u = super::random_unit();
            let (low, high) = match count {
                0 => return Some(V::Number(u)),
                1 => (1.0, a.floor()),
                _ => (a.floor(), b.floor()),
            };
            if low > high {
                return None;
            }
            low + (u * (high - low + 1.0)).floor()
        }
        Func::Round => a.round(),
        Func::Sign if a == 0.0 => 0.0,
        Func::Sign => a.signum(),
        Func::Sin => a.sin(),
        Func::Sinh => a.sinh(),
        Func::Sqrt => a.sqrt(),
        Func::Tan => a.tan(),
        Func::Tanh => a.tanh(),
        Func::Vector2 => return Some(V::Vec2(Vec2::new(a as f32, b as f32))),
        Func::Vector3 => return Some(V::Vec3(v3)),
        Func::Color3 => return Some(V::Color(v3)),
        Func::FromRgb => return Some(V::Color(v3 / 255.0)),
        Func::CFrame if count == 3 => return Some(V::CFrame(v3, Mat3::IDENTITY)),
        Func::Angles => {
            let m = Mat3::from_rotation_x(v3.x) * Mat3::from_rotation_y(v3.y) * Mat3::from_rotation_z(v3.z);
            return Some(V::CFrame(Vec3::ZERO, m));
        }
        Func::Orientation => {
            let m = Mat3::from_rotation_y(v3.y) * Mat3::from_rotation_x(v3.x) * Mat3::from_rotation_z(v3.z);
            return Some(V::CFrame(Vec3::ZERO, m));
        }
        _ => return None,
    }))
}
