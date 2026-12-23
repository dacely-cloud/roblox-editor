//! What a player streams besides the cubes around their foci: their camera's
//! view (Player.FrustumStreaming) and the places they are likely to need soon
//! (Workspace.PredictiveStreamingMode). Roblox's creator docs, "Frustum
//! Streaming" and "Predictive streaming"; the thresholds they leave open are
//! estimates (docs/MECHANICS.md, "Streaming").

use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::{doc::Document, mech};
use serde::{Deserialize, Serialize};

/// A client's camera, as its server streams by it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub eye: [f32; 3],
    pub look: [f32; 3],
    pub up: [f32; 3],
    /// Tangents of half the horizontal and the vertical field of view.
    pub tan: [f32; 2],
    /// How far the client draws, in studs.
    pub range: f32,
}

impl View {
    /// The client's own CurrentCamera on a view of this many pixels.
    pub fn of(d: &Document, size: [f32; 2], range: f32) -> Option<Self> {
        let Some(Variant::Ref(camera)) = d.prop(d.workspace()?, "CurrentCamera") else { return None };
        let Some(Variant::CFrame(cf)) = d.prop(camera, "CFrame") else { return None };
        let Some(Variant::Float32(fov)) = d.prop(camera, "FieldOfView") else { return None };
        let (p, o) = (cf.position, cf.orientation);
        let tan = (fov.clamp(1.0, 120.0).to_radians() * 0.5).tan();
        let aspect = if size[0] > 0.0 && size[1] > 0.0 { size[0] / size[1] } else { 16.0 / 9.0 };
        let view = Self {
            eye: [p.x, p.y, p.z],
            look: [-o.x.z, -o.y.z, -o.z.z],
            up: [o.x.y, o.y.y, o.z.y],
            tan: [tan * aspect, tan],
            range,
        };
        view.valid().then_some(view)
    }

    /// Whether a view a client sent can be used.
    pub fn valid(&self) -> bool {
        let unit = |v: [f32; 3]| (Vec3::from(v).length_squared() - 1.0).abs() < 0.01;
        Vec3::from(self.eye).is_finite()
            && unit(self.look)
            && unit(self.up)
            && Vec3::from(self.look).dot(self.up.into()).abs() < 0.01
            && self.tan.iter().all(|t| *t > 0.0 && *t < 100.0)
            && self.range >= 0.0
    }

    /// Whether it differs from `old` enough to stream anew.
    pub fn moved(&self, old: &Self) -> bool {
        let far = |a: f32, b: f32, by: f32| (a - b).abs() > by * b.max(a);
        Vec3::from(self.eye).distance_squared(old.eye.into()) > mech::STREAM_VIEW_STEP * mech::STREAM_VIEW_STEP
            || Vec3::from(self.look).dot(old.look.into()) < mech::STREAM_VIEW_TURN.to_radians().cos()
            || far(self.tan[0], old.tan[0], 0.02)
            || far(self.tan[1], old.tan[1], 0.02)
            || far(self.range, old.range, 0.02)
    }

    /// How late a box in view streams in, from 0 up: the whole depth at the
    /// view's middle first, then outward. None out of view.
    pub fn order(&self, center: Vec3, half: Vec3) -> Option<f32> {
        let (look, up, to) = (Vec3::from(self.look), Vec3::from(self.up), center - Vec3::from(self.eye));
        let right = look.cross(up);
        let inside = |n: Vec3| n.dot(to) + n.abs().dot(half) >= 0.0;
        let [x, y] = self.tan;
        if !(inside(look) && inside(look * x - right) && inside(look * x + right) && inside(look * y - up) && inside(look * y + up)) {
            return None;
        }
        let range = self.range.min(mech::STREAM_VIEW_RANGE);
        let near = (to.abs() - half).max(Vec3::ZERO).length();
        if near > range {
            return None;
        }
        let off = look.angle_between(to.normalize_or(look)).to_degrees();
        Some((off / mech::STREAM_VIEW_RING).floor() + near / range.max(1.0) * 0.999)
    }
}

/// How far a client draws at its graphics quality, for `View::range`.
pub fn draw_range(distance: f32) -> f32 {
    if distance.is_nan() { 0.0 } else { distance.clamp(0.0, mech::STREAM_VIEW_RANGE) }
}

/// Player.FrustumStreaming and the state its Automatic mode needs.
#[derive(Default)]
pub struct Sight {
    /// The client's camera now, and as the last selection used it.
    pub view: Option<View>,
    used: Option<View>,
    since: Option<f64>,
}

impl Sight {
    /// The view to stream by, and whether the last selection is out of date.
    pub fn update(&mut self, mode: u32, time: f64, focus: Option<Vec3>, velocity: Vec3, target: f32) -> bool {
        let view = self.view.filter(|v| v.range > target);
        let wanted = match (mode, &view) {
            (1, Some(_)) => true,
            (3, Some(v)) => {
                let quick = velocity.length() > mech::STREAM_VIEW_SPEED
                    && velocity.normalize().dot(v.look.into()) > mech::STREAM_VIEW_AHEAD;
                let zoomed = v.tan[1].atan().to_degrees() * 2.0 < mech::STREAM_VIEW_FOV;
                let away = focus.is_some_and(|p| p.distance(v.eye.into()) > mech::STREAM_VIEW_AWAY);
                if quick || zoomed || away {
                    time - *self.since.get_or_insert(time) >= mech::STREAM_VIEW_DELAY
                } else {
                    self.since = None;
                    false
                }
            }
            _ => false,
        };
        let now = view.filter(|_| wanted);
        let changed = match (&now, &self.used) {
            (Some(a), Some(b)) => a.moved(b),
            (a, b) => a.is_some() != b.is_some(),
        };
        if changed {
            self.used = now;
        }
        changed
    }

    pub fn active(&self) -> Option<&View> {
        self.used.as_ref()
    }
}

/// A temporary focus: where, and until when.
pub struct Guess {
    pub at: Vec3,
    pub until: f64,
}

/// Workspace.PredictiveStreamingMode's temporary foci.
#[derive(Default)]
pub struct Foresight {
    pub guesses: Vec<Guess>,
    alive: bool,
    last: Option<(Vec3, f64)>,
    /// The focus's velocity over the last quarter second.
    pub velocity: Vec3,
}

impl Foresight {
    /// A new character is no move of the old one.
    pub fn restart(&mut self) {
        self.last = None;
        self.velocity = Vec3::ZERO;
    }

    /// Follows the focus; the place it left when it was moved there at once.
    pub fn follow(&mut self, focus: Option<Vec3>, time: f64) -> Option<Vec3> {
        let Some(p) = focus else {
            self.last = None;
            self.velocity = Vec3::ZERO;
            return None;
        };
        let Some((from, at)) = self.last else {
            self.last = Some((p, time));
            return None;
        };
        let passed = (time - at) as f32;
        let gone = p.distance(from);
        if gone > mech::STREAM_JUMP && gone > mech::STREAM_JUMP_SPEED * passed {
            self.last = Some((p, time));
            self.velocity = Vec3::ZERO;
            return Some(from);
        }
        if passed >= 0.25 {
            self.velocity = (p - from) / passed;
            self.last = Some((p, time));
        }
        None
    }

    /// The guesses at this moment. `taken` tells the places another focus or
    /// a request already holds.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self, d: &Document, on: bool, player: Ref, character: Ref, left: Option<Vec3>, focus: Option<Vec3>,
        target: f32, time: f64, taken: impl Fn(Vec3) -> bool,
    ) -> bool {
        let before = self.guesses.len();
        if !on {
            self.guesses.clear();
            self.alive = false;
            return before != 0;
        }
        self.guesses.retain(|g| g.until > time);
        let mut changed = before != self.guesses.len();
        let mut places: Vec<Vec3> = left.into_iter().collect();
        let alive = d.dom.get_by_ref(character).into_iter().flat_map(|c| c.children()).any(|&h| {
            d.class_of(h).is_some_and(|c| c == "Humanoid")
                && !matches!(d.prop(h, "Health"), Some(Variant::Float32(v)) if v <= 0.0)
        });
        if std::mem::replace(&mut self.alive, alive) && !alive {
            places.extend(spawns(d, player));
        }
        if let Some(p) = focus.filter(|_| self.velocity.length() > mech::STREAM_VIEW_SPEED) {
            places.push(p + self.velocity.normalize() * (target + mech::STREAM_GUESS_RADIUS));
        }
        for at in places {
            let until = time + mech::STREAM_GUESS_TIME;
            if let Some(g) = self.guesses.iter_mut().find(|g| g.at.distance_squared(at) < 64.0 * 64.0) {
                g.until = until;
            } else if at.is_finite() && !taken(at) {
                self.guesses.push(Guess { at, until });
                changed = true;
            }
        }
        changed
    }
}

/// Where a player's next character may appear.
fn spawns(d: &Document, player: Ref) -> Vec<Vec3> {
    let at = |r: Ref| match d.prop(r, "CFrame") {
        Some(Variant::CFrame(cf)) => Some(Vec3::new(cf.position.x, cf.position.y, cf.position.z)),
        _ => None,
    };
    if let Some(Variant::Ref(r)) = d.prop(player, "RespawnLocation") {
        if let Some(p) = d.exists(r).then(|| at(r)).flatten() {
            return vec![p];
        }
    }
    let neutral = !matches!(d.prop(player, "Neutral"), Some(Variant::Bool(false)));
    let team = d.prop(player, "TeamColor");
    let Some(ws) = d.workspace() else { return Vec::new() };
    let is = |r: Ref, name: &str| !matches!(d.prop(r, name), Some(Variant::Bool(false)));
    d.dom
        .descendants_of(ws)
        .filter(|i| i.class == "SpawnLocation")
        .map(|i| i.referent())
        .filter(|&r| is(r, "Enabled") && (is(r, "Neutral") || (!neutral && d.prop(r, "TeamColor") == team)))
        .filter_map(at)
        .collect()
}
