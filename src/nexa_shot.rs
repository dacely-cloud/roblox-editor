//! Temporary offscreen viewpoint, independent of the game camera. The first
//! frame is drawn before timed Luau probes run. Install at draw time so the
//! first sample and later spawns use the same view, even in a one-frame clip.
use glam::{Mat3, Vec3};
use roblox_editor_core::math::Xform;
use roblox_editor_engine::runtime::domains::world::camera::Shot as Seen;
use roblox_editor_render::camera::Camera;
use std::sync::OnceLock;

pub(crate) struct Shot {
    eye: Vec3,
    focus: Vec3,
    rotation: Mat3,
    fov: f32,
}

static SHOT: OnceLock<Shot> = OnceLock::new();

impl Shot {
    /// Eye XYZ, target XYZ and field of view, as `--nexa-shot` and each
    /// `--nexa-views` camera give them.
    pub(crate) fn new(values: [f32; 7]) -> Option<Self> {
        let [x, y, z, a, b, c, fov] = values;
        if values.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.0) || !(1.0..=120.0).contains(&fov) {
            return None;
        }
        let eye = Vec3::new(x, y, z);
        let focus = Vec3::new(a, b, c);
        let back = (eye - focus).try_normalize()?;
        let up = if back.y.abs() > 0.999 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let right = up.cross(back).normalize();
        let rotation = Mat3::from_cols(right, back.cross(right), back);
        Some(Self {
            eye,
            focus,
            rotation,
            fov,
        })
    }

    pub(crate) fn rotation(&self) -> Mat3 {
        self.rotation
    }

    /// As the place's scripts see it (Game::look_from), carried forward by `walk`.
    pub(crate) fn seen(&self, walk: f32) -> Seen {
        let ahead = (self.focus - self.eye).with_y(0.0).normalize_or_zero() * walk;
        Seen { at: Xform { pos: self.eye + ahead, rot: self.rotation }, fov: self.fov }
    }

    /// Returns the gameplay camera so the caller restores it before the next
    /// tick. `walk`: studs the eye and target are carried forward, level
    /// (a timed `--frame-time` frame, src/nexa_views.rs).
    pub(crate) fn apply(&self, camera: &mut Camera, walk: f32) -> Camera {
        let original = camera.clone();
        let ahead = (self.focus - self.eye).with_y(0.0).normalize_or_zero() * walk;
        camera.pos = self.eye + ahead;
        camera.focus = self.focus + ahead;
        camera.set_rotation(self.rotation);
        camera.fov_deg = self.fov;
        camera.ortho = None;
        original
    }
}

pub fn configure(input: &str) -> Result<(), &'static str> {
    let invalid = "expected eye XYZ, target XYZ and field of view for --nexa-shot";
    let mut fields = input.split(',');
    let mut values = [0f32; 7];
    for value in &mut values {
        *value = fields.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
    }
    if fields.next().is_some() {
        return Err(invalid);
    }
    SHOT.set(Shot::new(values).ok_or(invalid)?)
        .map_err(|_| "duplicate --nexa-shot")
}

/// The fixed `--nexa-shot` camera of a recording, if one was given.
pub fn apply(camera: &mut Camera) -> Option<Camera> {
    Some(SHOT.get()?.apply(camera, 0.0))
}

/// The same as the place's scripts see it.
pub fn seen() -> Option<Seen> {
    Some(SHOT.get()?.seen(0.0))
}
