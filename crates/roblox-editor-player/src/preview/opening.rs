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

fn fit(doc: &Document, camera: Option<Ref>) -> Option<Camera> {
    let workspace = doc.workspace()?;
    let mut bounds = Vec::new();
    for part in doc.dom.descendants_of(workspace) {
        if part.class == "Terrain" || !doc::is_a(part.class.as_str(), "BasePart") {
            continue;
        }
        let id = part.referent();
        if doc::f32_of(doc.prop(id, "Transparency")).is_some_and(|alpha| alpha >= 1.0) {
            continue;
        }
        let Some(size) = doc::vec3_of(doc.prop(id, "Size")) else {
            continue;
        };
        // Match Game::frame_all's exclusion of oversized world backdrops.
        if !size.is_finite() || size.abs().max_element() > 200.0 {
            continue;
        }
        let Some(pose) = doc::xform_of(doc, id) else {
            continue;
        };
        let half = pose.rot.abs() * (size.abs() * 0.5);
        let low = pose.pos - half;
        let high = pose.pos + half;
        if low.is_finite() && high.is_finite() {
            bounds.push([low, high]);
        }
    }
    // Same central 80% as Game::frame_all, using rotated extents so one large
    // build is also visible. Partition in place instead of sorting six copies.
    let last = bounds.len().checked_sub(1)?;
    let trim = (last as f32 * 0.1).round() as usize;
    let mut low = Vec3::ZERO;
    let mut high = Vec3::ZERO;
    for axis in 0..3 {
        let mut select = |side: usize, index: usize| {
            bounds
                .select_nth_unstable_by(index, |a, b| a[side][axis].total_cmp(&b[side][axis]))
                .1[side][axis]
        };
        low[axis] = select(0, trim);
        high[axis] = select(1, last - trim);
    }
    let center = (low + high) * 0.5;
    let half = (high - low) * 0.5;
    let mut radius = half.length();
    if !center.is_finite() || !radius.is_finite() {
        return None;
    }
    let mut view = Camera::default();
    if let Some(fov) = camera.and_then(|id| doc::f32_of(doc.prop(id, "FieldOfView"))) {
        if (1.0..=120.0).contains(&fov) {
            view.fov_deg = fov;
        }
    }
    // For broad levels, look midway between the horizon and overhead. The
    // diagonal sphere wastes most of the viewport on sky and distant ground.
    // Fit the widest edge, keeping all corners in a square view at this FOV.
    if half.y < half.x.min(half.z) {
        view.pitch = -std::f32::consts::FRAC_PI_4;
        let tangent = (view.fov_deg.to_radians() * 0.5).tan();
        let forward = view.forward();
        let up = view.up();
        let mut extent = half.max_element();
        for y in [-half.y, half.y] {
            for z in [-half.z, half.z] {
                let corner = Vec3::new(half.x, y, z);
                let required = half.x.max(corner.dot(up).abs()) - corner.dot(forward) * tangent;
                extent = extent.max(required / roblox_editor_core::mech::FOCUS_DISTANCE_FACTOR);
            }
        }
        radius = extent;
    }
    view.frame(center, radius.clamp(8.0, 2000.0));
    Some(view)
}
