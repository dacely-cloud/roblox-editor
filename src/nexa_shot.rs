//! Temporary offscreen viewpoint, independent of the game camera. The first
//! frame is drawn before timed Luau probes run. Install at draw time so the
//! first sample and later spawns use the same view, even in a one-frame clip.
use glam::{Mat3, Vec3};
use rustudio_render::camera::Camera;
use std::sync::OnceLock;

struct Shot {
    eye: Vec3,
    focus: Vec3,
    rotation: Mat3,
    fov: f32,
}

static SHOT: OnceLock<Shot> = OnceLock::new();

pub fn configure(input: &str) -> Result<(), &'static str> {
    let invalid = "expected eye XYZ, target XYZ and field of view for --nexa-shot";
    let mut fields = input.split(',');
    let mut values = [0f32; 7];
    for value in &mut values {
        *value = fields.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
        if !value.is_finite() || value.abs() > 1_000_000.0 {
            return Err(invalid);
        }
    }
    let [x, y, z, a, b, c, fov] = values;
    if fields.next().is_some() || !(1.0..=120.0).contains(&fov) {
        return Err(invalid);
    }
    let eye = Vec3::new(x, y, z);
    let focus = Vec3::new(a, b, c);
    let back = (eye - focus).try_normalize().ok_or(invalid)?;
    let up = if back.y.abs() > 0.999 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let right = up.cross(back).normalize();
    let rotation = Mat3::from_cols(right, back.cross(right), back);
    SHOT.set(Shot {
        eye,
        focus,
        rotation,
        fov,
    })
    .map_err(|_| "duplicate --nexa-shot")
}

/// Return the gameplay camera so the caller restores it before the next tick.
pub fn apply(camera: &mut Camera) -> Option<Camera> {
    let shot = SHOT.get()?;
    let original = camera.clone();
    camera.pos = shot.eye;
    camera.focus = shot.focus;
    camera.set_rotation(shot.rotation);
    camera.fov_deg = shot.fov;
    camera.ortho = None;
    Some(original)
}
