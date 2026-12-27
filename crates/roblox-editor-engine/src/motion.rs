//! Fixed-clock Play diagnostics. Resolve the actual Luau writer on the VM stack,
//! then measure the corresponding client value once per simulation frame.
#[path = "motion/projection.rs"]
mod projection;

use super::{Side, script_of_function, world};
use mlua::Lua;
use projection::{Evidence, Step, Trail, View};
use rbx_dom_weak::{
    Ustr,
    types::{Ref, Variant},
    ustr,
};
use roblox_editor_core::{
    RefMap,
    doc::{self, Document},
    math::Xform,
    mech,
};
use roblox_editor_render::camera::Camera;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
};

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Session {
    tracks: HashMap<(Ref, Ustr), Track>,
    readings: BTreeMap<(String, usize, bool), Reading>,
}

#[derive(Default)]
struct Track {
    script: String,
    author: Option<Ref>,
    writes: usize,
    continuous: bool,
    line: usize,
    server: bool,
    last: Option<Variant>,
    changed: Option<f64>,
    intervals: usize,
    elapsed: f64,
    held: usize,
    trail: Option<Box<Trail>>,
}

struct Reading {
    id: Ref,
    object: String,
    rate: f64,
    intervals: usize,
    elapsed: f64,
    screen: Evidence,
}

pub(crate) fn watches(key: &str) -> bool {
    !cfg!(target_arch = "wasm32")
        && matches!(
            key,
            "PivotTo"
                | "CFrame"
                | "Position"
                | "Orientation"
                | "Rotation"
                | "Transform"
                | "C0"
                | "C1"
                | "OffsetStudsU"
                | "OffsetStudsV"
                | "VectorVelocity"
                | "AngularVelocity"
                | "AssemblyLinearVelocity"
                | "AssemblyAngularVelocity"
                | "Attachment0"
        )
        && SESSION.with_borrow(Option::is_some)
}

pub(crate) fn writer(lua: &Lua, r: Ref, key: &str, tween: bool) {
    if !watches(key) {
        return;
    }
    let site = (0..)
        .map_while(|level| {
            lua.inspect_stack(level, |d| {
                Some((script_of_function(&d.function())?, d.current_line()?))
            })
        })
        .flatten()
        .next();
    let Some((script, line)) = site else { return };
    let Ok(w) = world(lua) else { return };
    let Some(inst) = w.d().dom.get_by_ref(r) else {
        return;
    };
    let (target, property, continuous) = if doc::is_a(inst.class.as_str(), "BasePart") {
        (r, "CFrame", tween || key.starts_with("Assembly"))
    } else if matches!(
        inst.class.as_str(),
        "LinearVelocity"
            | "AngularVelocity"
            | "AlignPosition"
            | "AlignOrientation"
            | "HingeConstraint"
    ) {
        let Some(Variant::Ref(attachment)) = w.d().prop(r, "Attachment0") else {
            return;
        };
        let Some(a) = w.d().dom.get_by_ref(attachment) else {
            return;
        };
        (a.parent(), "CFrame", true)
    } else {
        (r, key, tween)
    };
    SESSION.with_borrow_mut(|session| {
        let Some(s) = session else { return };
        let track = s.tracks.entry((target, ustr(property))).or_default();
        if track.line != line || track.author != Some(script) {
            *track = Track::default();
            track.author = Some(script);
            track.script = w.full_name(script);
            track.line = line;
            track.server = w.side == Side::Server;
        }
        track.writes += 1;
        track.continuous = continuous;
    });
}

fn pose(doc: &Document, r: Ref, property: Ustr) -> Option<Variant> {
    match property.as_str() {
        "PivotTo" => match doc.prop(r, "PrimaryPart") {
            Some(Variant::Ref(part)) if part.is_some() => doc.prop(part, "CFrame"),
            _ => doc.prop(r, "WorldPivotData"),
        },
        _ => doc.prop_key(r, property),
    }
}

impl Track {
    fn observe(&mut self, value: Variant, now: f64) -> Option<(Variant, usize)> {
        if self.last.as_ref() == Some(&value) {
            self.held += 1;
            return None;
        }
        let held = std::mem::take(&mut self.held);
        let previous = self.last.replace(value)?;
        let dt = now - self.changed.replace(now)?;
        if dt <= 0.0 || dt > mech::MOTION_IDLE_SECONDS {
            if let Some(trail) = self.trail.as_mut() {
                trail.discontinuity();
            }
            return None;
        }
        self.intervals += 1;
        self.elapsed += dt;
        Some((previous, held))
    }
}

/// Register the simulation thread before startup scripts create movers and tweens.
pub fn begin() {
    SESSION.set(Some(Session::default()));
}

/// Ignore setup poses and idle tails. Keep one
/// representative per source line, including readings for movers since destroyed.
pub fn sample(doc: &Document, map: &RefMap, now: f64, camera: Option<(&Camera, egui::Rect)>) {
    SESSION.with_borrow_mut(|session| {
        let Some(s) = session else { return };
        let view = camera.and_then(|(camera, viewport)| View::new(camera, viewport));
        s.tracks.retain(|&(r, key), t| {
            let id = if t.server {
                let Some(&id) = map.get(&r) else { return false };
                id
            } else {
                r
            };
            let Some(i) = doc.dom.get_by_ref(id) else {
                return false;
            };
            if !t.continuous && t.writes < 2 {
                return true;
            }
            let Some(value) = pose(doc, id, key) else {
                return true;
            };
            let Some((previous, held)) = t.observe(value, now) else {
                return true;
            };
            match (&view, previous, &t.last) {
                (Some(view), Variant::CFrame(before), Some(Variant::CFrame(after)))
                    if key == "PivotTo"
                        || key == "CFrame"
                            && (i.class == "Camera" || doc::is_a(i.class.as_str(), "BasePart")) =>
                {
                    Trail::observe(
                        &mut t.trail,
                        view,
                        doc,
                        i,
                        Step {
                            at: now,
                            held,
                            old: Xform::from_cframe(&before),
                            new: Xform::from_cframe(after),
                        },
                    );
                }
                _ => {
                    if let Some(trail) = t.trail.as_mut() {
                        trail.discontinuity();
                    }
                }
            }
            if t.intervals >= mech::MOTION_MIN_INTERVALS {
                let rate = t.intervals as f64 / t.elapsed;
                let site = (t.script.clone(), t.line, t.server);
                if s.readings
                    .get(&site)
                    .is_none_or(|prev| prev.id == id || prev.rate > rate)
                {
                    s.readings.insert(
                        site,
                        Reading {
                            id,
                            object: i.name.clone(),
                            rate,
                            intervals: t.intervals,
                            elapsed: t.elapsed,
                            screen: t.trail.as_ref().map(|trail| trail.evidence).unwrap_or_default(),
                        },
                    );
                }
            }
            true
        });
    });
}

/// Only structured harness data enters the report. Console text is never parsed.
pub fn finish() -> Option<serde_json::Value> {
    let session = SESSION.take()?;
    let rows: Vec<_> = session
        .readings
        .into_iter()
        .map(|((script, line, server), m)| {
            let mut row = serde_json::json!({
                "script":script, "line":line, "side":if server {"server"} else {"client"},
                "object":m.object, "intervals":m.intervals, "seconds":m.elapsed
            });
            if m.screen.measured() {
                row["screenMotion"] = serde_json::json!(m.screen);
            }
            row
        })
        .collect();
    Some(serde_json::Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_counts_changed_intervals_and_excludes_idle_tails() {
        for stride in [1, 6, 12] {
            let mut track = Track::default();
            for tick in 0..=120 {
                let pos = (tick.min(60) / stride) as f32;
                track.observe(Variant::Float32(pos), tick as f64 / 60.0);
            }
            assert_eq!(track.intervals, 60 / stride - 1);
            assert!((track.intervals as f64 / track.elapsed - 60.0 / stride as f64).abs() < 0.001);
            assert!(track.observe(Variant::Float32(101.), 2.1).is_none());
        }
    }
}
