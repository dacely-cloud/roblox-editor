//! A Studio Camera can exist solely because Workspace replenished it. Reading
//! CFrame through Document::prop would give that camera the API default pose,
//! placing the viewer at the origin, often inside or below the level.
use crate::{
    game::{set_camera_focus_position, Game},
    play::spawn_surface,
};
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Attributes, Ref, Variant},
    ustr, Instance,
};
use roblox_editor_core::{
    doc::{self, Document},
    math::Xform,
    mech,
};
use roblox_editor_render::camera::Camera;

// A headless build can be saved many times before the entry is created.
// Remember what we actually wrote. Editing either transform takes ownership
// of the view, including an edit back to the origin.
const GENERATED_POSE: &str = "NexaOpeningCFrame";
const GENERATED_FOCUS: &str = "NexaOpeningFocus";

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Missing,
    FocusOnly,
    Generated,
    Saved,
}

fn source(camera: &Instance) -> Source {
    let props = &camera.properties;
    let focus = props.get(&ustr("Focus"));
    let Some(pose @ Variant::CFrame(_)) = props.get(&ustr("CFrame")) else {
        return if focus.is_some() {
            Source::FocusOnly
        } else {
            Source::Missing
        };
    };
    if let Some(Variant::Attributes(attrs)) = props.get(&ustr("Attributes")) {
        if attrs.get(GENERATED_POSE) == Some(pose)
            && focus.is_some()
            && attrs.get(GENERATED_FOCUS) == focus
        {
            return Source::Generated;
        }
    }
    Source::Saved
}

fn rotation(view: &Camera) -> Mat3 {
    Mat3::from_cols(view.right(), view.up(), -view.forward())
}

/// Old headless exports predate the marker. Recognize the exact minimal camera
/// and basis emitted by frame_preview, with an identity pivot on its optical
/// axis. This only affects the initial viewport. Never rewrite an unmarked pose.
fn old_framing(camera: &Instance) -> bool {
    let props = &camera.properties;
    if camera.name != camera.class.as_str()
        || !props.contains_key(&ustr("FieldOfView"))
        || !props
            .keys()
            .all(|key| matches!(key.as_str(), "CFrame" | "Focus" | "FieldOfView"))
    {
        return false;
    }
    let (Some(Variant::CFrame(pose)), Some(Variant::CFrame(focus))) =
        (props.get(&ustr("CFrame")), props.get(&ustr("Focus")))
    else {
        return false;
    };
    let pose = Xform::from_cframe(pose);
    let focus = Xform::from_cframe(focus);
    if focus.rot != Mat3::IDENTITY
        || pose.pos.x != focus.pos.x
        || !pose.pos.is_finite()
        || !focus.pos.is_finite()
    {
        return false;
    }
    let mut view = Camera::default();
    if pose.rot != rotation(&view) {
        view.pitch = -std::f32::consts::FRAC_PI_4;
        if pose.rot != rotation(&view) {
            return false;
        }
    }
    // frame_preview computes one distance in f64. Its y and z must round
    // to the recorded f32 coordinates for that same distance.
    let mut near = view.near as f64;
    let mut far = f64::INFINITY;
    for axis in [1, 2] {
        let x = pose.pos[axis];
        let pivot = focus.pos[axis] as f64;
        let back = pose.rot.z_axis[axis] as f64;
        let edge = |adjacent: f32| ((x as f64 + adjacent as f64) * 0.5 - pivot) / back;
        near = near.max(edge(x.next_down()));
        far = far.min(edge(x.next_up()));
    }
    near < far
}

pub(super) fn open(game: &mut Game) {
    let camera = game.doc.ensure_current_camera();
    let item = camera.and_then(|id| game.doc.dom.get_by_ref(id));
    let origin = item.map_or(Source::Missing, source);
    let old = origin == Source::Saved && item.is_some_and(old_framing);
    if origin == Source::Saved && game.use_saved_camera() {
        if old {
            let _ = look_from_entry(&game.doc, &mut game.cam);
        }
        return;
    }
    if let Some(view) = fit(&game.doc, camera, origin) {
        game.cam = view;
        game.apply_camera_projection_from_doc();
    } else if origin != Source::Generated || !game.use_saved_camera() {
        game.frame_all();
    }
}

/// Write an opening pose when exporting a place from the headless editor.
/// Do not move a creator's camera, even if it is at the origin. No scene,
/// renderer, game session or asset downloads are needed on the VM.
pub fn frame_unposed_place(doc: &mut Document) {
    let Some(id) = doc.ensure_current_camera() else {
        return;
    };
    let Some(camera) = doc.dom.get_by_ref(id) else {
        return;
    };
    let origin = source(camera);
    if origin == Source::Saved {
        return;
    }
    let Some(view) = fit(doc, Some(id), origin) else {
        return;
    };
    let pose = Xform {
        pos: view.pos,
        rot: rotation(&view),
    };
    if let Some(camera) = doc.dom.get_by_ref_mut(id) {
        let pose = Variant::CFrame(pose.to_cframe());
        camera.properties.insert(ustr("CFrame"), pose.clone());
        if origin != Source::FocusOnly {
            set_camera_focus_position(camera, view.focus);
            let focus = camera.properties[&ustr("Focus")].clone();
            let key = ustr("Attributes");
            if !camera.properties.contains_key(&key) {
                camera
                    .properties
                    .insert(key, Variant::Attributes(Attributes::new()));
            }
            if let Some(Variant::Attributes(attrs)) = camera.properties.get_mut(&key) {
                attrs.insert(GENERATED_POSE.into(), pose);
                attrs.insert(GENERATED_FOCUS.into(), focus);
            }
        }
    }
}

/// The whole map can extend through haze or enclose the camera in a roof.
/// Start inside it, at the same entrance and facing as the first player.
fn look_from_entry(doc: &Document, view: &mut Camera) -> Option<()> {
    let space = doc.workspace()?;
    let (top, yaw, _) = doc.dom.descendants_of(space).find_map(|item| {
        let id = item.referent();
        if item.class != "SpawnLocation"
            || matches!(doc.prop(id, "Enabled"), Some(Variant::Bool(false)))
        {
            return None;
        }
        spawn_surface(doc, id).filter(|(top, yaw, _)| top.is_finite() && yaw.is_finite())
    })?;
    view.pos = top;
    view.pos.y += mech::SPAWN_LIFT;
    view.pos.y += mech::R15_SPAWN_HEIGHT;
    view.pos.y += mech::PLAY_CAMERA_FOCUS_HEIGHT;
    view.set_rotation(Mat3::from_rotation_y(yaw));
    view.focus = view.pos + view.forward() * mech::PLAY_CAMERA_ZOOM;
    Some(())
}

/// One world-space box. A Model includes its complete visible hierarchy,
/// even if a single outer part is the only piece at either end.
#[derive(Clone, Copy)]
struct Bounds {
    low: Vec3,
    high: Vec3,
}

impl Bounds {
    const EMPTY: Self = Self {
        low: Vec3::INFINITY,
        high: Vec3::NEG_INFINITY,
    };

    fn union(self, other: Self) -> Self {
        Self {
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }

    /// An ungrouped floor or backdrop lies wholly beyond the subject
    /// on its thin axis, and extends past it on both other axes.
    fn backs(self, subject: Self) -> bool {
        if !subject.low.is_finite() {
            return false;
        }
        let size = self.high - self.low;
        let covers = |i: usize| self.low[i] < subject.low[i] && self.high[i] > subject.high[i];
        (0..3).any(|i| {
            let u = (i + 1) % 3;
            let v = (i + 2) % 3;
            size[i] < size[u].min(size[v])
                && (self.high[i] <= subject.low[i] || self.low[i] >= subject.high[i])
                && covers(u)
                && covers(v)
        })
    }
}

fn visible_bounds(doc: &Document) -> Option<Bounds> {
    let workspace = doc.dom.get_by_ref(doc.workspace()?)?;
    let mut pending: Vec<_> = workspace.children().iter().map(|&id| (id, false)).collect();
    let mut models = Bounds::EMPTY;
    let mut loose = Vec::new();
    let mut before = Bounds::EMPTY;
    while let Some((id, grouped)) = pending.pop() {
        let part = doc.dom.get_by_ref(id)?;
        if part.class == "ViewportFrame" {
            continue;
        }
        let grouped = grouped || doc::is_a(part.class.as_str(), "Model");
        pending.extend(part.children().iter().map(|&child| (child, grouped)));
        if part.class == "Terrain" || !doc::is_a(part.class.as_str(), "BasePart") {
            continue;
        }
        if doc::f32_of(doc.prop(id, "Transparency")).is_some_and(|alpha| alpha >= 1.0) {
            continue;
        }
        let Some(size) = doc::vec3_of(doc.prop(id, "Size")) else {
            continue;
        };
        let Some(pose) = doc::xform_of(doc, id) else {
            continue;
        };
        let half = pose.rot.abs() * (size.abs() * 0.5);
        let bounds = Bounds {
            low: pose.pos - half,
            high: pose.pos + half,
        };
        if !bounds.low.is_finite() || !bounds.high.is_finite() {
            continue;
        }
        if grouped {
            models = models.union(bounds);
        } else {
            loose.push((bounds, before));
            before = before.union(bounds);
        }
    }

    // With no Model, compare each loose piece to all the others. Prefix
    // and suffix unions avoid rescanning the scene for each candidate.
    let mut result = models;
    let mut after = Bounds::EMPTY;
    for (bounds, before) in loose.into_iter().rev() {
        let subject = if models.low.is_finite() {
            models
        } else {
            before.union(after)
        };
        if !bounds.backs(subject) {
            result = result.union(bounds);
        }
        after = after.union(bounds);
    }
    result.low.is_finite().then_some(result)
}

fn fit(doc: &Document, camera: Option<Ref>, origin: Source) -> Option<Camera> {
    let mut view = Camera::default();
    if let Some(fov) = camera.and_then(|id| doc::f32_of(doc.prop(id, "FieldOfView"))) {
        if (1.0..=120.0).contains(&fov) {
            view.fov_deg = fov;
        }
    }
    if matches!(origin, Source::Missing | Source::Generated)
        && look_from_entry(doc, &mut view).is_some()
    {
        return Some(view);
    }
    let Bounds { low, high } = visible_bounds(doc)?;
    let center = (low + high) * 0.5;
    let half = (high - low) * 0.5;
    if !center.is_finite() || !half.is_finite() {
        return None;
    }
    // For broad levels, look midway between the horizon and overhead.
    if half.y < half.x.min(half.z) {
        view.pitch = -std::f32::consts::FRAC_PI_4;
    }
    view.frame_preview(center, half);
    // A supplied Focus alone controls the orbit pivot. Use the same pivot
    // in the raw preview as after export, retaining the full stored transform.
    if let Some(Variant::CFrame(focus)) = camera
        .filter(|_| origin == Source::FocusOnly)
        .and_then(|id| doc.dom.get_by_ref(id))
        .and_then(|item| item.properties.get(&ustr("Focus")))
    {
        let position = roblox_editor_core::math::v3(focus.position);
        if position.is_finite() {
            view.focus = position;
        }
    }
    Some(view)
}
