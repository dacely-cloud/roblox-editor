//! Screen measurements for the writer the Play harness is already sampling.
//! These are projected distances, not visibility tests or animation judgements.
use egui::Rect;
use glam::{DVec3, Mat4, Vec2, Vec3};
use rbx_dom_weak::{
    types::{Ref, Variant},
    Instance,
};
use roblox_editor_core::{
    doc::{self, Document},
    math::Xform,
};
use roblox_editor_render::camera::Camera;
use serde::Serialize;

/// One lens for both ends of each step. A camera pan cannot move a stationary part.
pub(super) struct View {
    eye: DVec3,
    clip: Mat4,
    size: Vec2,
}

impl View {
    pub(super) fn new(camera: &Camera, rect: Rect) -> Option<Self> {
        (rect.is_positive() && rect.is_finite()).then(|| Self {
            eye: camera.pos_d(),
            clip: camera.view_proj_rel(rect),
            size: Vec2::new(rect.width(), rect.height()),
        })
    }

    /// Viewport coordinates measured from the centre. Ignore points outside the frustum.
    fn point(&self, world: Vec3) -> Option<Vec2> {
        let clip = self.clip * (world.as_dvec3() - self.eye).as_vec3().extend(1.0);
        if clip.w > 0.0
            && clip.z >= 0.0
            && clip.z <= clip.w
            && clip.x.abs() <= clip.w
            && clip.y.abs() <= clip.w
        {
            Some(clip.truncate().truncate() / clip.w * self.size * 0.5)
        } else {
            None
        }
    }

    /// The centre and the face centres capture turns in place as well as translations.
    fn displacement(&self, old: Xform, new: Xform, size: Vec3) -> f32 {
        let half = size * 0.5;
        let mut peak = 0.0_f32;
        for axis in [Vec3::ZERO, Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z] {
            let p = axis * half;
            if let (Some(a), Some(b)) = (self.point(old.apply(p)), self.point(new.apply(p))) {
                peak = peak.max(a.distance(b));
            }
        }
        peak
    }
}

#[derive(Clone, Copy, Serialize)]
struct Peak {
    count: usize,
    at: f64,
    pixels: f32,
    width: f32,
    height: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    held: Option<usize>,
}

impl Peak {
    fn add(row: &mut Option<Self>, view: &View, at: f64, pixels: f32, held: Option<usize>) {
        if !pixels.is_finite() || pixels <= 0.0 {
            return;
        }
        let count = if let Some(previous) = row {
            previous.count += 1;
            if previous.pixels / previous.height >= pixels / view.size.y {
                return;
            }
            previous.count
        } else {
            1
        };
        *row = Some(Self { count, at, pixels, width: view.size.x, height: view.size.y, held });
    }
}

#[derive(Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    after_hold: Option<Peak>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_parent: Option<Peak>,
    #[serde(skip_serializing_if = "Option::is_none")]
    camera_reversal: Option<Peak>,
}

impl Evidence {
    fn released(&mut self, view: &View, step: Step, pixels: f32) {
        Peak::add(&mut self.after_hold, view, step.at, pixels, Some(step.held));
    }

    pub(super) fn measured(&self) -> bool {
        self.after_hold.is_some() || self.previous_parent.is_some() || self.camera_reversal.is_some()
    }
}

/// Two measured poses of the same writer, and the unchanged samples between them.
#[derive(Clone, Copy)]
pub(super) struct Step {
    pub(super) at: f64,
    pub(super) held: usize,
    pub(super) old: Xform,
    pub(super) new: Xform,
}

struct Reference {
    id: Ref,
    position: Vec3,
    travel: Option<Vec3>,
}

#[derive(Default)]
pub(super) struct Trail {
    parent: Option<Reference>,
    camera: Option<(Ref, Vec2)>,
    pub(super) evidence: Evidence,
}

fn reference(doc: &Document, id: Ref, name: &str) -> Option<Ref> {
    match doc.dom.get_by_ref(id)?.properties.get(&doc::key(name))? {
        Variant::Ref(r) if r.is_some() => Some(*r),
        _ => None,
    }
}

fn subject(doc: &Document, camera: Ref) -> Option<Ref> {
    if reference(doc, doc.workspace()?, "CurrentCamera")? != camera {
        return None;
    }
    let id = reference(doc, camera, "CameraSubject")?;
    let target = doc.dom.get_by_ref(id)?;
    if target.class == "Humanoid" {
        reference(doc, target.parent(), "PrimaryPart")
    } else if target.class == "Model" {
        reference(doc, id, "PrimaryPart")
    } else {
        Some(id)
    }
}

impl Trail {
    pub(super) fn discontinuity(&mut self) {
        self.parent = None;
        self.camera = None;
    }

    /// A translation matching the primary part's *previous* frame but not its
    /// current one is measurable. A constant offset at constant speed is not.
    fn follower(&mut self, view: &View, at: f64, old: Vec3, new: Vec3, id: Ref, position: Vec3) {
        let previous = self.parent.take().filter(|p| p.id == id);
        let travel = previous.as_ref().map(|p| position - p.position);
        self.parent = Some(Reference { id, position, travel });
        let (Some(last), Some(delta)) = (previous.and_then(|p| p.travel), travel) else {
            return;
        };
        if last == Vec3::ZERO || last != new - old || last == delta {
            return;
        }
        // The missing displacement is the primary part's current movement,
        // not the acceleration between its last two samples.
        if let (Some(a), Some(b)) = (view.point(new + delta), view.point(new)) {
            Peak::add(&mut self.evidence.previous_parent, view, at, a.distance(b), None);
        }
    }

    /// Project one subject through both camera poses, so a moving subject
    /// cannot be mistaken for a camera reversal.
    fn camera(&mut self, view: &View, step: Step, id: Ref, point: Vec3) {
        let previous = self.camera.take();
        let then = step.new.apply(step.old.to_local_point(point));
        if let (Some(a), Some(b)) = (view.point(then), view.point(point)) {
            let movement = b - a;
            if step.held > 0 {
                self.evidence.released(view, step, movement.length());
                return;
            }
            if previous.is_some_and(|(prior, change)| prior == id && movement.dot(change) < 0.0) {
                Peak::add(&mut self.evidence.camera_reversal, view, step.at, movement.length(), None);
            }
            self.camera = Some((id, movement));
        }
    }

    pub(super) fn observe(
        trail: &mut Option<Box<Self>>,
        view: &View,
        doc: &Document,
        item: &Instance,
        step: Step,
    ) {
        let id = item.referent();
        let camera = item.class == "Camera";
        if !camera && step.held > 0 {
            if let Some(t) = trail.as_mut() {
                t.discontinuity();
            }
            let size = doc::vec3_of(doc.prop(id, "Size")).unwrap_or(Vec3::ZERO);
            let pixels = view.displacement(step.old, step.new, size);
            if pixels > 0.0 {
                trail.get_or_insert_default().evidence.released(view, step, pixels);
            }
            return;
        }
        let target = if camera {
            subject(doc, id)
        } else {
            reference(doc, item.parent(), "PrimaryPart").filter(|&r| r != id)
        };
        if let Some((r, root)) = target.and_then(|r| Some((r, doc::xform_of(doc, r)?))) {
            let t = trail.get_or_insert_default();
            if camera {
                t.camera(view, step, r, root.pos);
            } else {
                t.follower(view, step.at, step.old.pos, step.new.pos, r, root.pos);
            }
        } else if let Some(t) = trail.as_mut() {
            t.discontinuity();
        }
    }
}
