//! One frame of local surface lighting. The half-size color and nearest
//! depth textures belong to the viewport, as does this view of them.
//! A new target (including a resize or MSAA change) starts without a view.
use super::{wgpu, Globals, Instant, Mat4, Ref, Vec3};
use roblox_editor_core::mech as m;

pub(super) fn supported(limits: &wgpu::Limits) -> bool {
    // Eight shared textures + three material maps + scene and depth.
    limits.max_sampled_textures_per_shader_stage >= 13
}

#[derive(Clone, Copy)]
pub(super) struct View {
    owner: (u64, Ref),
    at: Instant,
    pos: Vec3,
    vp: Mat4,
    near: f32,
    focal: f32,
    inverse_encoding: f32,
}

impl View {
    pub(super) fn new(owner: (u64, Ref), g: &Globals) -> Option<Self> {
        let vp = Mat4::from_cols_array_2d(&g.view_proj);
        let pos = Vec3::from_slice(&g.cam_pos);
        let near = g.ssao[2];
        let focal = g.ssao[1];
        // Reverse-Z perspective only. A camera-relative point's clip W
        // is exactly the view depth that fs_ssao_down stored.
        if !vp.is_finite()
            || !pos.is_finite()
            || vp.w_axis.w != 0.0
            || !(near > 0.0 && focal > 0.0 && g.params[1] > 0.0)
        {
            return None;
        }
        Some(Self {
            owner,
            at: Instant::now(),
            pos,
            vp,
            near,
            focal,
            inverse_encoding: 4.0 / g.params[1].max(1e-4),
        })
    }

    pub(super) fn reproject(self, previous: Self, g: &mut Globals) {
        // Even an identical view in another player's document is unrelated.
        if self.owner != previous.owner || self.near != previous.near {
            return;
        }
        let delta = self.pos - previous.pos;
        let age = self.at.saturating_duration_since(previous.at).as_secs_f32();
        let zoom = self.focal.max(previous.focal) / self.focal.min(previous.focal);
        // Include roll as well as the look vector. Fade the last portion
        // before a cut rather than switching between two sharp pictures.
        let turn = |row| {
            let now = self.vp.row(row).truncate().normalize_or_zero();
            let before = previous.vp.row(row).truncate().normalize_or_zero();
            (1.0 - now.dot(before)) / (1.0 - m::REFLECTION_MAX_TURN.to_radians().cos())
        };
        let change = (age / m::REFLECTION_MAX_GAP)
            .max(delta.length() / m::REFLECTION_MAX_MOVE)
            .max((zoom - 1.0) / (m::REFLECTION_MAX_ZOOM - 1.0))
            .max(turn(3))
            .max(turn(1));
        if change >= 1.0 {
            return;
        }
        // The fragment shader has already subtracted the current camera.
        // Translate once here, before multiplying by the old camera axes.
        g.reflection_view = (previous.vp * Mat4::from_translation(delta)).to_cols_array_2d();
        let confidence = (2.0 * (1.0 - change)).min(1.0);
        g.reflection = [
            confidence,
            previous.inverse_encoding,
            g.reflection[2],
            previous.focal,
        ];
    }
}

pub(super) fn constants() -> String {
    // The three face texture slots of a terrain material share this mask.
    let dry = [
        "Air",
        "Water",
        "Grass",
        "Sand",
        "Snow",
        "Ground",
        "CrackedLava",
        "LeafyGrass",
        "Cardboard",
        "Carpet",
    ]
    .into_iter()
    .filter_map(roblox_editor_core::terrain::material_index)
    .fold(0u32, |mask, slot| mask | (1 << slot));
    format!(
        "const REFLECTION_STEPS: u32 = {}u;\n\
         const REFLECTION_WET_STRETCH: f32 = {:?};\n\
         const REFLECTION_ROUGH_LIMIT: f32 = {:?};\n\
         const REFLECTION_THICKNESS: f32 = {:?};\n\
         const REFLECTION_REACH: f32 = {:?};\n\
         const REFLECTION_WET_GRAIN: f32 = {:?};\n\
         const REFLECTION_WET_LIMIT: f32 = {:?};\n\
         const REFLECTION_WET_GAIN: f32 = {:?};\n\
         const REFLECTION_WET_FACE: f32 = {:?};\n\
         const RAIN_CONTOUR: f32 = {:?};\n\
         const REFLECTION_POOL_FULL: f32 = {:?};\n\
         const REFLECTION_POOL_ABSORPTION: f32 = {:?};\n\
         const REFLECTION_BLUR: f32 = {:?};\n\
         const REFLECTION_TERRAIN_DRY: u32 = {}u;\n",
        m::REFLECTION_STEPS,
        m::REFLECTION_WET_STRETCH,
        m::REFLECTION_ROUGH_LIMIT,
        m::REFLECTION_THICKNESS,
        m::REFLECTION_REACH,
        m::REFLECTION_WET_GRAIN,
        m::REFLECTION_WET_LIMIT,
        m::REFLECTION_WET_GAIN,
        m::REFLECTION_WET_FACE,
        m::RAIN_CONTOUR,
        m::REFLECTION_POOL_FULL,
        m::REFLECTION_POOL_ABSORPTION,
        m::REFLECTION_BLUR,
        dry,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use roblox_editor_core::time::Duration;

    fn camera(position: Vec3, yaw: f32) -> Globals {
        let mut g = Globals::zeroed();
        let projection = Mat4::perspective_infinite_reverse_rh(1.0, 1.5, 0.1);
        g.view_proj = (projection * Mat4::from_rotation_y(yaw)).to_cols_array_2d();
        g.cam_pos = position.extend(0.0).to_array();
        g.params[1] = 2.0;
        g.ssao = [
            0.5 * projection.x_axis.x,
            0.5 * projection.y_axis.y,
            0.1,
            0.0,
        ];
        g
    }

    #[test]
    fn moving_view_hits_the_previous_world_point_even_with_ao_off() {
        let owner = (1, Ref::new());
        let old = View::new(owner, &camera(Vec3::new(1536.0, 8.0, 12.0), 0.23)).unwrap();
        let mut g = camera(old.pos + Vec3::new(1.0, 0.3, -0.5), 0.4);
        g.params[1] = 1.0;
        let mut next = View::new(owner, &g).unwrap();
        next.at = old.at;
        next.reproject(old, &mut g);
        let point = Vec3::new(1537.0, 3.0, -4.0);
        let history = Mat4::from_cols_array_2d(&g.reflection_view);
        let hit = history * (point - next.pos).extend(1.0);
        let expected = old.vp * (point - old.pos).extend(1.0);
        assert!(hit.abs_diff_eq(expected, 1e-4));
        assert_eq!(g.reflection[0], 1.0);
        assert_eq!(g.reflection[1], 2.0, "decode with the original exposure");
    }

    #[test]
    fn history_does_not_survive_cuts_or_other_clients() {
        let owner = (1, Ref::new());
        let g = camera(Vec3::ZERO, 0.0);
        let old = View::new(owner, &g).unwrap();
        for cut in [
            View {
                owner: (2, owner.1),
                ..old
            },
            View {
                owner: (1, Ref::new()),
                ..old
            },
            View {
                near: old.near * 2.0,
                ..old
            },
            View {
                at: old.at + Duration::from_secs(1),
                ..old
            },
            View {
                pos: Vec3::Z * m::REFLECTION_MAX_MOVE,
                ..old
            },
            View {
                focal: old.focal * 2.0,
                ..old
            },
            View {
                vp: old.vp * Mat4::from_rotation_z(1.0),
                ..old
            },
            View::new(owner, &camera(Vec3::ZERO, 1.0)).unwrap(),
        ] {
            let mut out = g;
            cut.reproject(old, &mut out);
            assert_eq!(out.reflection[0], 0.0);
        }
        let mut ortho = g;
        ortho.view_proj = Mat4::IDENTITY.to_cols_array_2d();
        assert!(View::new(owner, &ortho).is_none());
    }
}
