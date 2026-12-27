//! A Studio Camera can exist solely because Workspace replenished it. Reading
//! CFrame through Document::prop would give that camera the API default pose,
//! placing the viewer at the origin, often inside or below the level.
use crate::game::{set_camera_focus_position, Game};
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Ref, Variant},
    ustr,
};
use roblox_editor_core::{
    doc::{self, Document},
    math::Xform,
};
use roblox_editor_render::camera::Camera;

fn authored(doc: &Document, camera: Ref) -> bool {
    doc.dom.get_by_ref(camera).is_some_and(|item| {
        matches!(
            item.properties.get(&ustr("CFrame")),
            Some(Variant::CFrame(_))
        )
    })
}

pub(super) fn open(game: &mut Game) {
    let camera = game.doc.ensure_current_camera();
    if camera.is_some_and(|id| authored(&game.doc, id)) && game.use_saved_camera() {
        return;
    }
    if let Some(view) = fit(&game.doc, camera) {
        game.cam = view;
    } else {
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
    if authored(doc, id) {
        return;
    }
    let Some(view) = fit(doc, Some(id)) else {
        return;
    };
    let pose = Xform {
        pos: view.pos,
        rot: Mat3::from_cols(view.right(), view.up(), -view.forward()),
    };
    if let Some(camera) = doc.dom.get_by_ref_mut(id) {
        camera
            .properties
            .insert(ustr("CFrame"), Variant::CFrame(pose.to_cframe()));
        if !camera.properties.contains_key(&ustr("Focus")) {
            set_camera_focus_position(camera, view.focus);
        }
    }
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

fn fit(doc: &Document, camera: Option<Ref>) -> Option<Camera> {
    let Bounds { low, high } = visible_bounds(doc)?;
    let center = (low + high) * 0.5;
    let half = (high - low) * 0.5;
    if !center.is_finite() || !half.is_finite() {
        return None;
    }
    let mut view = Camera::default();
    if let Some(fov) = camera.and_then(|id| doc::f32_of(doc.prop(id, "FieldOfView"))) {
        if (1.0..=120.0).contains(&fov) {
            view.fov_deg = fov;
        }
    }
    // For broad levels, look midway between the horizon and overhead.
    if half.y < half.x.min(half.z) {
        view.pitch = -std::f32::consts::FRAC_PI_4;
    }
    view.frame_preview(center, half);
    // A supplied Focus alone controls the orbit pivot. Use the same pivot
    // in the raw preview as after export, retaining the full stored transform.
    if let Some(Variant::CFrame(focus)) = camera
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
