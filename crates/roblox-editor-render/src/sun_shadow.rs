//! The sun's shadow map as Studio draws it (Realistic / ShadowMap / Future;
//! docs/MECHANICS.md "Sun shadow cascades"): four orthographic cascades of
//! EVSM moments in one atlas. Each cascade's depth is drawn, warped and
//! blurred across (ShadowEvsmHBlurD), then blurred down into the atlas
//! (ShadowEvsmVBlurL); the part and beam shaders pick a cascade by the
//! distance to its sphere and test with Chebyshev on both warps.
//!
//! Sources: Studio (cascade spheres), Studio
//! (ShadowObjectDirectionalNew: sphere radius − blur for the shader, blur
//! width), Studio (blur level), Studio (blur passes
//! and their kernel tables), shaders_vulkan_desktop.pack, and a running
//! Studio's Globals / matrices / blur constants.

use roblox_editor_core::mech;
use egui_wgpu::wgpu;
use glam::{DVec3, Mat4, Vec3, Vec4};

pub const CASCADES: usize = 4;
/// Uniform bytes per pass (a dynamic offset each).
const PASS_STRIDE: u64 = 256;
const ATLAS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Kernel tables by blur level − 1 (levels 1..24). Across: the centre weight
/// and one per texel either side (.data Studio, 9 floats a row; shader
/// ShadowEvsmHBlurDFS_3..17 by table Studio). Down: the centre weight
/// and one per bilinear tap pair at these texel offsets
/// (Studio; ShadowEvsmVBlurLFS_3..9 by table Studio).
const EVSM_H_WEIGHTS: [[f32; 9]; 24] = [
    [0.666666687, 0.166666672, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.375, 0.25, 0.0625, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.312805474, 0.234604105, 0.0938416421, 0.0151515203, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.276816607, 0.221453294, 0.11072664, 0.0294117592, 0.0, 0.0, 0.0, 0.0, 0.0],
    [0.246575341, 0.205479443, 0.117416829, 0.0440313108, 0.0097847404, 0.0, 0.0, 0.0, 0.0],
    [0.227027029, 0.194594592, 0.121621624, 0.0540540516, 0.0162162203, 0.0, 0.0, 0.0, 0.0],
    [0.209887147, 0.183651254, 0.122434162, 0.0612170808, 0.0222607609, 0.00549317989, 0.0, 0.0, 0.0],
    [0.197277129, 0.175357446, 0.122750208, 0.0669546574, 0.0278977808, 0.00840133987, 0.0, 0.0, 0.0],
    [0.187015116, 0.168313593, 0.122409888, 0.0714057684, 0.0329565108, 0.0114066703, 0.0, 0.0, 0.0],
    [0.176652253, 0.160592958, 0.120444722, 0.0741198286, 0.0370599106, 0.0148239704, 0.00463249022, 0.0, 0.0],
    [0.168921813, 0.154844984, 0.11911153, 0.076571703, 0.0408382416, 0.0178667307, 0.00630589994, 0.0, 0.0],
    [0.162252873, 0.149771884, 0.117677912, 0.0784519389, 0.0441292115, 0.0207666904, 0.00807593018, 0.0, 0.0],
    [0.156444594, 0.14526999, 0.116215989, 0.0798984915, 0.0469991118, 0.0234995596, 0.00989454985, 0.0, 0.0],
    [0.150020525, 0.140019163, 0.113765568, 0.0803051069, 0.049075339, 0.0258291308, 0.0116231097, 0.00437232014, 0.0],
    [0.145248607, 0.136170566, 0.112140462, 0.0809903294, 0.0511517897, 0.0281334799, 0.0133969001, 0.00539217982, 0.0],
    [0.140973747, 0.132681176, 0.110567637, 0.0814708918, 0.0529560782, 0.0302606206, 0.0151303103, 0.00644642022, 0.0],
    [0.137124404, 0.129506379, 0.109058008, 0.0817935094, 0.0545290001, 0.0322216786, 0.0168113094, 0.00751789985, 0.0],
    [0.133642241, 0.126608446, 0.10761717, 0.0819940269, 0.0559050217, 0.0340291411, 0.0184324495, 0.00859261956, 0.0],
    [0.129244164, 0.122781947, 0.105241671, 0.0813231096, 0.0565726012, 0.0353578702, 0.0198004097, 0.00990020018, 0.00440008985],
    [0.126181602, 0.120172963, 0.103785731, 0.081223622, 0.0575333983, 0.0368213691, 0.0212430991, 0.0110149402, 0.00511407992],
    [0.123362191, 0.117754817, 0.102395497, 0.0810630992, 0.0583654307, 0.0381620117, 0.0226145294, 0.01211493, 0.00584858004],
    [0.120758623, 0.115508243, 0.101069711, 0.0808557719, 0.0590869114, 0.0393912718, 0.0239161309, 0.0131951096, 0.00659755012],
    [0.118347518, 0.113416366, 0.0998064131, 0.0806128681, 0.0597132407, 0.0405196995, 0.0251501594, 0.0142517602, 0.00735573983],
    [0.116108812, 0.111464463, 0.0986031666, 0.0803433284, 0.0602574907, 0.0415568911, 0.0263193697, 0.01528221, 0.00811867975],
];
const EVSM_V_WEIGHTS: [[f32; 5]; 24] = [
    [0.666666687, 0.166666672, 0.0, 0.0, 0.0],
    [0.375, 0.3125, 0.0, 0.0, 0.0],
    [0.322580636, 0.338709682, 0.0, 0.0, 0.0],
    [0.294117659, 0.352941185, 0.0, 0.0, 0.0],
    [0.246575341, 0.322896272, 0.0538160503, 0.0, 0.0],
    [0.227027029, 0.31621623, 0.0702702701, 0.0, 0.0],
    [0.212218657, 0.309485525, 0.0844051391, 0.0, 0.0],
    [0.200648561, 0.303202271, 0.096473448, 0.0, 0.0],
    [0.191381156, 0.297510713, 0.106798723, 0.0, 0.0],
    [0.176652253, 0.281037688, 0.111179739, 0.0194564499, 0.0],
    [0.168921813, 0.273956507, 0.117409937, 0.0241726302, 0.0],
    [0.162252873, 0.267449796, 0.122581147, 0.0288426206, 0.0],
    [0.156444594, 0.261485994, 0.126897603, 0.0333941095, 0.0],
    [0.151343986, 0.256023556, 0.130521819, 0.0377826318, 0.0],
    [0.146832094, 0.251018077, 0.133582726, 0.0419831388, 0.0],
    [0.142815024, 0.246425942, 0.136182755, 0.0459837914, 0.0],
    [0.139217645, 0.242206156, 0.13840352, 0.0497815013, 0.0],
    [0.135979071, 0.238321215, 0.140310317, 0.0533789285, 0.0],
    [0.129244164, 0.228023633, 0.137895703, 0.0551582798, 0.0143002998],
    [0.126181602, 0.223958686, 0.138757005, 0.0580644682, 0.0161290206],
    [0.123362191, 0.220150322, 0.139428526, 0.0607765391, 0.01796351],
    [0.120758623, 0.216577947, 0.139942676, 0.0633073971, 0.0197926592],
    [0.118347518, 0.213222787, 0.140326098, 0.0656698495, 0.0216074996],
    [0.116108812, 0.21006763, 0.140600815, 0.067876257, 0.0234008897],
];
const EVSM_V_OFFSETS: [[f32; 4]; 24] = [
    [1.0, 0.0, 0.0, 0.0],
    [1.20000005, 0.0, 0.0, 0.0],
    [1.28571427, 0.0, 0.0, 0.0],
    [1.33333337, 0.0, 0.0, 0.0],
    [1.36363637, 3.18181825, 0.0, 0.0],
    [1.38461542, 3.23076916, 0.0, 0.0],
    [1.39999998, 3.26666665, 0.0, 0.0],
    [1.41176474, 3.29411769, 0.0, 0.0],
    [1.42105258, 3.31578946, 0.0, 0.0],
    [1.42857146, 3.33333325, 5.23809528, 0.0],
    [1.43478262, 3.347826, 5.2608695, 0.0],
    [1.44000006, 3.3599999, 5.28000021, 0.0],
    [1.44444442, 3.37037039, 5.29629612, 0.0],
    [1.4482758, 3.37931037, 5.3103447, 0.0],
    [1.45161295, 3.38709688, 5.32258081, 0.0],
    [1.4545455, 3.3939395, 5.33333349, 0.0],
    [1.45714283, 3.4000001, 5.34285736, 0.0],
    [1.45945942, 3.40540552, 5.35135126, 0.0],
    [1.46153843, 3.41025639, 5.35897446, 7.30769253],
    [1.46341467, 3.41463423, 5.36585379, 7.31707335],
    [1.46511626, 3.41860461, 5.3720932, 7.32558155],
    [1.4666667, 3.42222214, 5.37777758, 7.33333349],
    [1.46808505, 3.42553186, 5.38297892, 7.34042549],
    [1.46938777, 3.42857146, 5.38775492, 7.34693861],
];

/// Texels the widest kernel reads to each side, with the bilinear tap's
/// neighbour (`EVSM_H_WEIGHTS`: 8, `EVSM_V_OFFSETS`: 7.35).
const KERNEL_REACH: u32 = 9;

/// One cascade: an orthographic box around a sphere, looking down the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cascade {
    pub centre: Vec3,
    /// The camera slice's radius before extending the map for reuse.
    pub radius: f32,
    /// The centre used for receiver selection when the map is wider than
    /// the original sphere. Caster projection still uses `centre`.
    receiver: Option<Vec3>,
    margin: f32,
    /// The radius the shaders test against (radius − the blur's reach).
    pub test_radius: f32,
    /// Blur level (0..=24): 0 = unblurred sharp depth-to-EVSM, 1..=24 = kernel table.
    pub level: u32,
    /// Continuous blur radius in tile texels (`0.0` skips the blur pass;
    /// `0.0..1.0` smoothly blends between identity and level 1).
    pub blur_texels: f32,
    /// Effective `Lighting.ShadowSoftness` used to build this cascade.
    pub softness: f32,
    /// Texels across its square tile, and the tile's corner in the atlas.
    pub tile: u32,
    pub origin: [u32; 2],
    /// Light space: x, y of the tile (y up) and the way the light travels.
    pub right: Vec3,
    pub up: Vec3,
    pub travel: Vec3,
}

/// World-space blur reach in studs for `Lighting.ShadowSoftness` (`0..=1`).
/// Produces zero blur at `softness == 0.0`, ramps smoothly across `0.0..0.05`
/// so sharp values like `0.02` don't snap to a wide floor, and matches the
/// linear formula (`softness * 1.71 + 0.05`) identically for `softness >= 0.05`.
pub fn softness_blur_studs(softness: f32) -> f32 {
    let s = if softness.is_finite() {
        softness.clamp(0.0, mech::SHADOW_SOFTNESS_MAX)
    } else {
        0.0
    };
    if s <= 0.0 {
        return 0.0;
    }
    let base = mech::SHADOW_SOFTNESS_BLUR[1] * (s / 0.05).min(1.0);
    s * mech::SHADOW_SOFTNESS_BLUR[0] + base
}

/// Separable EVSM kernel weights `(hw, vw, vo)` for a continuous texel radius:
/// `<= 0.0` is identity (no blur), `(0.0, 1.0)` blends smoothly between identity
/// and level 1, and `>= 1.0` selects the rounded table entry (`1..=24`).
pub fn evsm_kernel_weights(blur_texels: f32) -> ([f32; 9], [f32; 5], [f32; 4]) {
    if !blur_texels.is_finite() || blur_texels <= 0.0 {
        let mut hw = [0.0; 9];
        let mut vw = [0.0; 5];
        hw[0] = 1.0;
        vw[0] = 1.0;
        return (hw, vw, [0.0; 4]);
    }
    if blur_texels < 1.0 {
        let t = blur_texels;
        let mut hw = [0.0; 9];
        let mut vw = [0.0; 5];
        hw[0] = 1.0 - t * (1.0 - EVSM_H_WEIGHTS[0][0]);
        hw[1] = t * EVSM_H_WEIGHTS[0][1];
        vw[0] = 1.0 - t * (1.0 - EVSM_V_WEIGHTS[0][0]);
        vw[1] = t * EVSM_V_WEIGHTS[0][1];
        return (hw, vw, EVSM_V_OFFSETS[0]);
    }
    let k = ((blur_texels + 0.5) as usize).clamp(1, EVSM_H_WEIGHTS.len()) - 1;
    (EVSM_H_WEIGHTS[k], EVSM_V_WEIGHTS[k], EVSM_V_OFFSETS[k])
}

/// Light space as Studio's look-at builds it: up is +Y, or +Z
/// once the light is steeper than |y| ≥ 0.7.
fn light_basis(travel: Vec3) -> (Vec3, Vec3) {
    let up = if travel.y.abs() >= mech::SUN_CASCADE_UP_FLIP { Vec3::Z } else { Vec3::Y };
    let right = travel.cross(up).normalize_or(Vec3::X);
    (right, right.cross(travel))
}

/// The four cascades for a camera (position, forward, tan of half the
/// horizontal / vertical field of view), the direction to the sun and
/// Lighting.ShadowSoftness.
///
/// As Studio: cascade i spans view depths SPLITS[i]..SPLITS[i+1]; its
/// sphere sits at the far plane's centre and reaches the farthest of the
/// slice's corners. Cascade 0's is then moved to start at the
/// camera; the others snap to a grid of radius / 4 in light space,
/// so they stay put while the camera moves a little.
pub fn cascades(cam: Vec3, forward: Vec3, tan_half: [f32; 2], sun: Vec3, softness: f32) -> [Cascade; CASCADES] {
    let travel = -sun.normalize_or(Vec3::Y);
    let (right, up) = light_basis(travel);
    let softness = if softness.is_finite() {
        softness.clamp(0.0, mech::SHADOW_SOFTNESS_MAX)
    } else {
        0.0
    };
    let blur = softness_blur_studs(softness);
    let hyp = (tan_half[0] * tan_half[0] + tan_half[1] * tan_half[1]).sqrt();
    let origins = mech::SUN_CASCADE_ORIGINS;
    std::array::from_fn(|i| {
        let (near, far) = (mech::SUN_CASCADE_SPLITS[i], mech::SUN_CASCADE_SPLITS[i + 1]);
        let to_far = far * hyp;
        let to_near = ((near * hyp).powi(2) + (far - near).powi(2)).sqrt();
        let radius = to_far.max(to_near);
        let centre = if i == 0 {
            cam + forward * (radius - blur)
        } else {
            let c = (cam + forward * far).as_dvec3();
            let step = (2.0 / mech::SUN_CASCADE_SNAP * radius) as f64;
            let snap = |axis: Vec3| {
                let a = axis.as_dvec3();
                a * ((c.dot(a) / step).round() * step)
            };
            let s: DVec3 = snap(right) + snap(up) + snap(travel);
            s.as_vec3()
        };
        let tile = mech::SUN_CASCADE_TILES[i];
        // The blur's reach in texels: 0 at softness == 0 (no blur pass),
        // continuous fractional radius in (0, 1), and discrete table levels 1..=24 above.
        let blur_texels = if blur <= 0.0 {
            0.0
        } else {
            (tile as f32 * blur / radius).min(EVSM_H_WEIGHTS.len() as f32)
        };
        let level = if blur_texels <= 0.0 {
            0
        } else {
            ((blur_texels + 0.5) as u32).min(EVSM_H_WEIGHTS.len() as u32)
        };
        Cascade {
            centre,
            radius,
            receiver: None,
            margin: 0.0,
            test_radius: radius - blur,
            level,
            blur_texels,
            softness,
            tile,
            origin: origins[i],
            right,
            up,
            travel,
        }
    })
}

/// The smallest radius (studs) of a moving caster in each cascade,
/// `cull_texels` (quality::Profile::shadow_cull_texels) of Studio's tile for
/// it. A lower quality level's smaller tile must not raise it: a character's
/// limbs would lose their shadow, and any part would when it starts to move.
pub fn smallest_casters(cascades: &[Cascade; CASCADES], cull_texels: f32) -> [f32; CASCADES] {
    std::array::from_fn(|i| cull_texels * 2.0 * cascades[i].radius / mech::SUN_CASCADE_TILES[i] as f32)
}

/// Blur level `level` on a map with `divisor` times fewer texels across: the
/// kernel reaches as many studs over fewer texels (one at least).
fn coarser_level(level: u32, divisor: u32) -> u32 {
    if level == 0 { 0 } else { ((level + divisor / 2) / divisor).max(1) }
}

/// Reserve a grid cell of extra texels around the near map. The smaller
/// atlases already double its tile to preserve the detail of a face.
fn near_tile(tile: u32) -> u32 {
    tile + (tile as f32 / mech::SUN_CASCADE_SNAP) as u32
}

fn atlas(scale: u32) -> [u32; 2] {
    let [w, h] = mech::SUN_SHADOW_ATLAS;
    let near = mech::SUN_CASCADE_TILES[0];
    // Keep RGBA16F rows aligned for direct GPU readback after downscaling.
    let row = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT / 8 * scale;
    [(w - near + near_tile(if scale > 1 { near * 2 } else { near })).next_multiple_of(row), h]
}

impl Cascade {
    /// Scales the tile resolution down by `divisor` while keeping the blur
    /// radius consistent in world studs.
    pub fn scale_tile(&mut self, divisor: u32) {
        let d = divisor.max(1);
        if d <= 1 {
            return;
        }
        self.tile = (self.tile / d).max(1);
        self.blur_texels /= d as f32;
        self.level = if self.blur_texels <= 0.0 {
            0
        } else {
            ((self.blur_texels + 0.5) as u32).min(EVSM_H_WEIGHTS.len() as u32)
        };
    }

    /// Keep stationary receivers on the same shadow texels (and depth grid) as
    /// the camera moves. Only the near cascade follows the camera continuously;
    /// cascades 1..3 already snap all three light-space axes in `cascades()`.
    pub fn stabilize_for_side(&mut self, side: u32) {
        let step = 2.0 * self.radius as f64 / side.max(1) as f64;
        if !step.is_finite() || step <= 0.0 {
            return;
        }
        let centre = self.centre.as_dvec3();
        let correction = |axis: Vec3| {
            let a = axis.as_dvec3();
            let offset = centre.dot(a);
            a * ((offset / step).round() * step - offset)
        };
        self.centre = (centre + correction(self.right) + correction(self.up) + correction(self.travel)).as_vec3();
    }

    /// Keep the original receiver sphere and its texel density. Extend the
    /// map by one cell of the cascade grid, half on either side. While the
    /// camera stays in that margin the same depth texels serve the new view.
    fn guarded(self, last: Option<Cascade>) -> Self {
        let tile = near_tile(self.tile);
        let margin = self.radius * ((tile - self.tile) as f32 / self.tile.max(1) as f32);
        // Extend the far plane by the margin. Keep the original depth
        // scale by spending the same amount from the extra range toward
        // the sun. Even the rearmost receiver must fit after a camera move.
        if !(margin > 0.0 && margin * 2.0 < mech::SUN_CASCADE_PANCAKE && self.centre.is_finite()) {
            return self;
        }
        let centre = last.filter(|c| {
            c.receiver.is_some() && c.travel == self.travel && c.radius == self.radius && c.tile == tile
                && self.centre.distance_squared(c.centre) < margin * margin
        }).map_or(self.centre, |c| c.centre);
        Cascade { centre, tile, receiver: Some(self.centre), margin, ..self }
    }

    pub(crate) fn has_margin(&self) -> bool {
        self.receiver.is_some()
    }

    fn half_span(&self) -> f32 {
        self.radius + self.margin
    }

    /// The map's centre, half its width, and how far beside a caster its
    /// blurred shadow reaches on a tile of `side` texels. The kernel's level
    /// follows the tile, but never reads further than the table's widest.
    pub(crate) fn receivers(&self, side: u32) -> (Vec3, f32, f32) {
        let half = self.half_span();
        (self.centre, half, (KERNEL_REACH + 1) as f32 * 2.0 * half / side.max(1) as f32)
    }

    fn receiver_matrix(&self) -> Mat4 {
        let local = self.local_rel();
        match self.receiver {
            Some(at) => local * Mat4::from_translation(at - self.centre),
            None => local,
        }
    }

    /// The nearest cascade on a tile twice as wide, blurred over the same
    /// studs. On an atlas half as wide as Studio's it then has Studio's
    /// texels: the shade of a hat on a face needs them.
    pub fn on_larger_tile(self) -> Cascade {
        Cascade { tile: self.tile * 2, level: self.level * 2, blur_texels: self.blur_texels * 2.0, ..self }
    }

    /// The cascade on a tile `divisor` times smaller (the lower quality
    /// levels), blurred over the same studs: fewer texels reach as far.
    pub fn on_smaller_tile(self, divisor: u32) -> Cascade {
        let divisor = divisor.max(1);
        Cascade { tile: (self.tile / divisor).max(1), level: coarser_level(self.level, divisor), blur_texels: self.blur_texels / divisor as f32, ..self }
    }

    /// Keep stationary receivers on the same shadow texels as the camera
    /// moves. Only the near cascade follows the camera continuously, as
    /// Studio's does; on a map with fewer texels than Studio's its edges
    /// would crawl over the ground while the camera only turns.
    ///
    /// The centre moves whole texels from `last`, where it was the frame
    /// before, and is returned for the next one. Counted from the world's
    /// origin instead, the texels would slide over the ground far from it
    /// while the sun turns.
    pub fn stabilize_xy(&mut self, atlas_scale: u32, last: Option<DVec3>) -> Option<DVec3> {
        let step = 2.0 * self.radius as f64 / (self.tile / atlas_scale.max(1)).max(1) as f64;
        let centre = self.centre.as_dvec3();
        if !(step.is_finite() && step > 0.0 && centre.is_finite()) { return last; }
        let last = last.unwrap_or(centre);
        let correction = |axis: Vec3| {
            let a = axis.as_dvec3().normalize();
            let offset = (centre - last).dot(a);
            a * ((offset / step).round() * step - offset)
        };
        let at = centre + correction(self.right) + correction(self.up);
        self.centre = at.as_vec3();
        Some(at)
    }

    /// Studs from depth 0 to depth 1.
    fn depth(&self) -> f32 {
        2.0 * self.radius + mech::SUN_CASCADE_PANCAKE
    }

    fn matrix_at(&self, depth: f32, sx: f32, sy: f32, ox: f32, oy: f32, c: Vec3) -> Mat4 {
        let r = self.half_span();
        let x = self.right * (sx / r);
        let y = self.up * (sy / r);
        let z = self.travel / depth;
        Mat4::from_cols(
            Vec4::new(x.x, y.x, z.x, 0.0),
            Vec4::new(x.y, y.y, z.y, 0.0),
            Vec4::new(x.z, y.z, z.z, 0.0),
            Vec4::new(ox - x.dot(c), oy - y.dot(c), (depth - r) / depth - z.dot(c), 1.0),
        )
    }

    fn matrix(&self, depth: f32, sx: f32, sy: f32, ox: f32, oy: f32) -> Mat4 {
        self.matrix_at(depth, sx, sy, ox, oy, self.centre)
    }

    fn matrix_rel(&self, depth: f32, sx: f32, sy: f32, ox: f32, oy: f32) -> Mat4 {
        self.matrix_at(depth, sx, sy, ox, oy, Vec3::ZERO)
    }

    /// World to clip space. The map's far side is depth 1. The depth span
    /// includes SUN_CASCADE_PANCAKE beyond the original sphere. Casters
    /// nearer the sun are flattened onto depth 0.
    pub fn view_proj(&self) -> Mat4 {
        self.matrix(self.depth(), 1.0, 1.0, 0.0, 0.0)
    }

    /// Cascade-relative (`p - self.centre`) to clip space, avoiding `f32`
    /// cancellation far from the world origin.
    pub fn view_proj_rel(&self) -> Mat4 {
        self.matrix_rel(self.depth(), 1.0, 1.0, 0.0, 0.0)
    }

    /// The same box reaching SUN_CASCADE_CASTER_DEPTH toward the sun: what
    /// can cast into the cascade.
    pub fn caster_view_proj(&self) -> Mat4 {
        self.matrix(2.0 * self.half_span() + mech::SUN_CASCADE_CASTER_DEPTH, 1.0, 1.0, 0.0, 0.0)
    }

    /// Cascade-relative caster frustum matrix (`p - self.centre`).
    pub fn caster_view_proj_rel(&self) -> Mat4 {
        self.matrix_rel(2.0 * self.half_span() + mech::SUN_CASCADE_CASTER_DEPTH, 1.0, 1.0, 0.0, 0.0)
    }

    /// `caster_view_proj_rel` narrowed to what can cast into the blurred
    /// texels of `area` in a tile `side` texels across.
    pub fn area_casters(&self, area: TexelRect, side: u32) -> Mat4 {
        let whole = self.caster_view_proj_rel();
        if area == TexelRect::all(side) {
            return whole;
        }
        let area = area.grown([KERNEL_REACH + 1; 2], side);
        let clip = |v: u32| 2.0 * v as f32 / side as f32 - 1.0;
        // (v runs down the tile, y up)
        let (x0, x1, y0, y1) = (clip(area.min[0]), clip(area.max[0]), -clip(area.max[1]), -clip(area.min[1]));
        let (sx, sy) = (2.0 / (x1 - x0), 2.0 / (y1 - y0));
        Mat4::from_translation(Vec3::new(-0.5 * (x0 + x1) * sx, -0.5 * (y0 + y1) * sy, 0.0)) * Mat4::from_scale(Vec3::new(sx, sy, 1.0)) * whole
    }

    /// World to the tile's own (u, v, depth), 0..1 with v down.
    pub fn local(&self) -> Mat4 {
        self.matrix(self.depth(), 0.5, -0.5, 0.5, 0.5)
    }

    /// Cascade-relative (`p - self.centre`) to the tile's own (u, v, depth).
    pub fn local_rel(&self) -> Mat4 {
        self.matrix_rel(self.depth(), 0.5, -0.5, 0.5, 0.5)
    }

    /// The tile in the atlas that is `scale` times smaller than Studio's:
    /// corner and size in UV.
    fn rect(&self, scale: u32) -> [f32; 4] {
        let [w, h] = atlas(scale).map(|v| v as f32);
        let t = self.tile as f32;
        [self.origin[0] as f32 / w, self.origin[1] as f32 / h, t / w, t / h]
    }
}

/// What the shaders read (Globals / the beams' constants).
/// `sun_casc` is receiver-relative (`p - sun_sphere.xyz`) so sampling remains
/// exact far from the world origin. `scale`: `SunShadows::scale`.
pub fn uniforms(c: &[Cascade; CASCADES], scale: u32) -> ([[[f32; 4]; 4]; CASCADES], [[f32; 4]; CASCADES], [[f32; 4]; CASCADES]) {
    (
        c.map(|c| c.receiver_matrix().to_cols_array_2d()),
        c.map(|c| c.receiver.unwrap_or(c.centre).extend(c.test_radius * c.test_radius).to_array()),
        c.map(|c| c.rect(scale)),
    )
}

/// A map snapped to its grid comes back to the same place from every camera
/// that rounds to it, except for the last bit of its centre; a map with a
/// margin stays where it is and its receivers' centre and offset round. A
/// camera whose look flips by one bit a frame would then never stand still
/// for the views that keep their picture. Apart by rounding only, it is the
/// same map: keep the centre and matrix it had.
pub(crate) fn hold_centres(
    now: &mut [[f32; 4]; CASCADES], casc: &mut [[[f32; 4]; 4]; CASCADES],
    last: &[[f32; 4]; CASCADES], last_casc: &[[[f32; 4]; 4]; CASCADES],
) {
    for i in 0..CASCADES {
        let (a, b) = (now[i], last[i]);
        let (m, l) = (casc[i], last_casc[i]);
        // (an axis near zero rounds like the longest one)
        let longest = a[..3].iter().fold(0f32, |m, v| m.max(v.abs()));
        let step = longest.next_up() - longest;
        // The offset moves with the centre, and rounds in clip space itself.
        let offset = |k: usize| (0..3).map(|c| m[c][k].abs()).sum::<f32>() * step + 4.0 * f32::EPSILON;
        if m[..3] == l[..3] && a[3] == b[3]
            && (0..3).all(|k| (a[k] - b[k]).abs() <= step && (m[3][k] - l[3][k]).abs() <= offset(k)) {
            now[i] = b;
            casc[i] = l;
        }
    }
}

/// Clip space whose depth 0..1 also holds `extra` depths in front of the near
/// plane. Without a depth clamp, moving the vertices in front of that plane
/// onto it would tilt every tall or wide caster away from the sun, and its
/// shadow would come off the ground; the blur undoes this per texel instead.
fn extend_near(extra: f32) -> Mat4 {
    let k = 1.0 / (1.0 + extra);
    Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::new(0.0, 0.0, k, 0.0), Vec4::new(0.0, 0.0, extra * k, 1.0))
}

// Sample both depths only when moving casters overlap a cached cascade.
// The nearer caster wins before exponentiation and filtering, exactly as
// if both had drawn into the same depth buffer.
// GLES 3.2 §8.17: a depth texture without comparison requires nearest
// filtering. A samplerless texelFetch leaves GL's default filters in effect,
// so an incomplete texture can return zero for every caster (even clear sky).
// Sample texel centres in the full depth texture, not the smaller active tile.
pub(crate) fn blur_shader(gl: bool, both: bool) -> String {
    let read = if gl {
        r#"
@group(0) @binding(1) var depth_tex: texture_2d<f32>;
@group(0) @binding(2) var depth_sampler: sampler;
fn read_depth(px: vec2<i32>) -> f32 {
    let uv = (vec2<f32>(px) + 0.5) / vec2<f32>(textureDimensions(depth_tex));
    return textureSampleLevel(depth_tex, depth_sampler, uv, 0.0).x;
}
"#
    } else {
        r#"
@group(0) @binding(1) var depth_tex: texture_depth_2d;
fn read_depth(px: vec2<i32>) -> f32 {
    return textureLoad(depth_tex, px, 0);
}
"#
    };
    let merge = if !both {
        "fn nearest_depth(px: vec2<i32>) -> f32 { return read_depth(px); }"
    } else if gl {
        r#"
@group(1) @binding(1) var moving_depth: texture_2d<f32>;
fn nearest_depth(px: vec2<i32>) -> f32 {
    let uv = (vec2<f32>(px) + 0.5) / vec2<f32>(textureDimensions(moving_depth));
    return min(read_depth(px), textureSampleLevel(moving_depth, depth_sampler, uv, 0.0).x);
}
"#
    } else {
        r#"
@group(1) @binding(1) var moving_depth: texture_depth_2d;
fn nearest_depth(px: vec2<i32>) -> f32 {
    return min(read_depth(px), textureLoad(moving_depth, px, 0));
}
"#
    };
    format!(
        "const EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\n{read}{merge}{BLUR_WGSL}",
        mech::EVSM_POS_EXP, mech::EVSM_NEG_EXP
    )
}

const BLUR_WGSL: &str = r#"
struct SunPass {
    vp: mat4x4<f32>,
    rect: vec4<f32>,            // x tile texels, y the depth map's extra range toward the sun (in cascade depths), zw the tile's corner in the atlas
    hw: array<vec4<f32>, 3>,    // across: centre weight, then one per texel out
    vw: array<vec4<f32>, 2>,    // down: centre weight, then one per tap pair
    vo: vec4<f32>,              // down: the tap pairs' texel offsets
    centre: vec4<f32>,          // the cascade's sphere centre (grass sink)
};
@group(0) @binding(0) var<uniform> u: SunPass;
@group(1) @binding(0) var moments_tex: texture_2d<f32>;
@group(1) @binding(2) var moments_sampler: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    return vec4<f32>(2.0 * xy - vec2<f32>(1.0), 0.0, 1.0);
}

fn moments(px: vec2<i32>) -> vec4<f32> {
    let hi = i32(u.rect.x) - 1;
    let d = nearest_depth(clamp(px, vec2<i32>(0), vec2<i32>(hi)));
    let z = 2.0 * max(d - u.rect.y * (1.0 - d), 0.0) - 1.0;
    let ep = exp(EVSM_POS_EXP * z);
    let en = -exp(-EVSM_NEG_EXP * z);
    return vec4<f32>(ep, ep * ep, en, en * en);
}

// Direct depth-to-EVSM conversion straight into the atlas tile (no blur when ShadowSoftness == 0).
@fragment
fn fs_direct(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(p.xy - u.rect.zw));
    return moments(px);
}

// ShadowEvsmHBlurDFS_N: depth to moments, blurred across.
@fragment
fn fs_h(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(p.xy));
    var sum = moments(px) * u.hw[0].x;
    for (var i = 1; i < 9; i++) {
        let w = u.hw[i / 4][i % 4];
        if (w <= 0.0) { break; }
        sum += (moments(px + vec2<i32>(i, 0)) + moments(px - vec2<i32>(i, 0))) * w;
    }
    return sum;
}

// ShadowEvsmVBlurLFS_N: blurred down with bilinear tap pairs, into the atlas.
@fragment
fn fs_v(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(moments_tex));
    let at = p.xy - u.rect.zw;
    let lo = 0.5;
    let hi = u.rect.x - 0.5;
    var sum = textureSampleLevel(moments_tex, moments_sampler, at / size, 0.0) * u.vw[0].x;
    for (var i = 1; i < 5; i++) {
        let w = u.vw[i / 4][i % 4];
        if (w <= 0.0) { break; }
        let o = u.vo[i - 1];
        let a = vec2<f32>(at.x, clamp(at.y + o, lo, hi)) / size;
        let b = vec2<f32>(at.x, clamp(at.y - o, lo, hi)) / size;
        sum += (textureSampleLevel(moments_tex, moments_sampler, a, 0.0) + textureSampleLevel(moments_tex, moments_sampler, b, 0.0)) * w;
    }
    return sum;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PassRaw {
    vp: [[f32; 4]; 4],
    rect: [f32; 4],
    hw: [f32; 12],
    vw: [f32; 8],
    vo: [f32; 4],
    /// The cascade's sphere centre: Studio's caster Globals CameraPosition
    /// (cb0[11]) in the sun passes, which the grass caster's distance sink
    /// measures from (GrassShadowVS_; capture checks/grass-full-re/sweep
    /// writer-constants-f32.json event 267: clip (0, 0, 0.518) of its box).
    centre: [f32; 4],
}

/// What a cascade's tile was last drawn from.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    cascade: Cascade,
    scene: u64,
    area: TexelRect,
}

/// Texels of a cascade's tile, `[from, to)` across and down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TexelRect {
    pub min: [u32; 2],
    pub max: [u32; 2],
}

impl TexelRect {
    pub fn all(side: u32) -> Self {
        TexelRect { min: [0; 2], max: [side; 2] }
    }

    pub(crate) fn union(self, other: Self) -> Self {
        TexelRect {
            min: std::array::from_fn(|k| self.min[k].min(other.min[k])),
            max: std::array::from_fn(|k| self.max[k].max(other.max[k])),
        }
    }

    /// Larger by `x` and `y` texels on each side, inside the tile.
    fn grown(self, [x, y]: [u32; 2], side: u32) -> Self {
        TexelRect {
            min: [self.min[0].saturating_sub(x), self.min[1].saturating_sub(y)],
            max: [(self.max[0] + x).min(side), (self.max[1] + y).min(side)],
        }
    }

    fn size(self) -> [u32; 2] {
        std::array::from_fn(|k| self.max[k] - self.min[k])
    }

    pub(crate) fn primitive() -> wgpu::PrimitiveState {
        wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() }
    }

    /// On virtual Metal even a matching viewport and scissor let an
    /// oversized triangle write past the right edge of a depth clear.
    /// Both shaders put the four vertices exactly on the rectangle.
    pub(crate) fn draw_quad(self, pass: &mut wgpu::RenderPass, origin: [u32; 2]) {
        let [x, y] = [origin[0] + self.min[0], origin[1] + self.min[1]];
        let [w, h] = self.size();
        pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(x, y, w, h);
        pass.draw(0..4, 0..1);
    }

    fn holds(self, other: Self) -> bool {
        self.union(other) == self
    }

    /// What both have, if anything.
    fn common(self, other: Self) -> Option<Self> {
        let min = std::array::from_fn(|k| self.min[k].max(other.min[k]));
        let max = std::array::from_fn(|k| self.max[k].min(other.max[k]));
        (min[0] < max[0] && min[1] < max[1]).then_some(TexelRect { min, max })
    }
}

/// Blocks across a tile that `read_areas` counts in, so that a strip that
/// moves a little asks for the same area as in the frame before.
const AREA_BLOCKS: u32 = 8;

/// The texels of each cascade's tile that are read this frame: all, or only
/// where `readers` (boxes in the world) can look one up. None: the cascade is
/// not read. The shaders take the first cascade whose sphere holds a point.
pub fn read_areas(cascades: &[Cascade; CASCADES], sides: [u32; CASCADES], readers: Option<&[(Vec3, Vec3)]>) -> [Option<TexelRect>; CASCADES] {
    let Some(readers) = readers else { return sides.map(|side| Some(TexelRect::all(side))) };
    let mut out = [None::<TexelRect>; CASCADES];
    for &(lo, hi) in readers {
        let (centre, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
        for (i, c) in cascades.iter().enumerate() {
            let side = sides[i] as f32;
            let rel = centre - c.centre;
            let k = 0.5 * side / c.half_span();
            let at = [0.5 * side + rel.dot(c.right) * k, 0.5 * side - rel.dot(c.up) * k];
            // (the neighbour a bilinear lookup reads, and one for rounding)
            let reach = [c.right, c.up].map(|axis| half.dot(axis.abs()) * k + 2.0);
            let rect = if at.iter().chain(&reach).all(|v| v.is_finite()) {
                TexelRect {
                    min: std::array::from_fn(|k| (at[k] - reach[k]).floor().clamp(0.0, side) as u32),
                    max: std::array::from_fn(|k| (at[k] + reach[k]).ceil().clamp(0.0, side) as u32),
                }
            } else {
                TexelRect::all(sides[i])
            };
            // The sphere stays with the camera while a guarded map rests.
            let seen = centre - c.receiver.unwrap_or(c.centre);
            let nearest = (seen.abs() - half).max(Vec3::ZERO).length();
            let read = i == CASCADES - 1 || !(nearest > c.test_radius + 0.01);
            if read && !rect.size().contains(&0) {
                out[i] = Some(out[i].map_or(rect, |o| o.union(rect)));
            }
            if (seen.abs() + half).length() < c.test_radius - 0.01 {
                break;
            }
        }
    }
    std::array::from_fn(|i| {
        let block = (sides[i] / AREA_BLOCKS).max(1);
        out[i].map(|r| TexelRect {
            min: r.min.map(|v| v / block * block),
            max: r.max.map(|v| (v.div_ceil(block) * block).min(sides[i])),
        })
    })
}

/// The texels that casters inside these spheres (world space) can cover in a
/// tile `side` texels across, two more on each side for rounding. None: no
/// texel of the tile. A sphere that is not finite covers the whole tile.
pub fn covered(c: &Cascade, side: u32, spheres: impl Iterator<Item = (Vec3, f32)>) -> Option<TexelRect> {
    let k = 0.5 * side as f32 / c.half_span();
    let half = 0.5 * side as f32;
    let mut out: Option<TexelRect> = None;
    for (centre, radius) in spheres {
        let rel = centre - c.centre;
        let at = [half + rel.dot(c.right) * k, half - rel.dot(c.up) * k];
        let reach = radius * k + 2.0;
        if !(at[0].is_finite() && at[1].is_finite() && reach.is_finite()) {
            return Some(TexelRect::all(side));
        }
        let rect = TexelRect {
            min: at.map(|a| (a - reach).floor().clamp(0.0, side as f32) as u32),
            max: at.map(|a| (a + reach).ceil().clamp(0.0, side as f32) as u32),
        };
        if rect.size().contains(&0) {
            continue;
        }
        out = Some(out.map_or(rect, |o| o.union(rect)));
    }
    out
}

/// The tile's moments match this static depth drawing outside the blur
/// kernel's reach of `dirty`. That region covers the previous moving casters
/// and any subsequent repairs to the static map.
#[derive(Clone, Copy, PartialEq)]
struct Blurred {
    cascade: Cascade,
    still: u64,
    dirty: Option<TexelRect>,
}

/// The part of the atlas that holds the local lights' faces (render.rs
/// LightShadows): every column from row `top`.
#[derive(Clone, Copy, Debug)]
pub struct LightArea {
    pub top: u32,
    pub size: [u32; 2],
}

/// Depth maps supplying the next horizontal blur. The shared map holds
/// just moving casters when the static depth is available separately.
pub enum SunDepth<'a> {
    Shared,
    Cached(&'a wgpu::BindGroup),
    Combined(&'a wgpu::BindGroup),
}

struct SunBlurTemp {
    #[cfg_attr(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")), allow(dead_code))]
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    v_bg: wgpu::BindGroup,
}

#[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
impl Drop for SunBlurTemp {
    fn drop(&mut self) {
        self.tex.destroy();
    }
}

/// The atlas, its passes and which tiles are current.
pub struct SunShadows {
    /// Rows below the cascades for the local lights, when they share the atlas.
    pub light_area: Option<LightArea>,
    pub atlas_view: wgpu::TextureView,
    /// Intermediate blur target (`side x side` `Rgba16Float`), allocated lazily
    /// on the first cascade that actually blurs (`ShadowSoftness > 0`).
    temp: Option<SunBlurTemp>,
    temp_side: u32,
    /// Integer downscale divisor when the full atlas cannot fit (e.g.
    /// WebGL2 / RFP contexts capped at 2048): `atlas` and its tiles divide
    /// cleanly by 2 or 4 while keeping the same UV rects in `Cascade::rect`.
    scale: u32,
    /// The depth pipelines clamp depth per fragment (`unclipped_depth`).
    depth_clamp: bool,
    pass_buf: wgpu::Buffer,
    /// Group 1 of the depth pipelines: the cascade's SunPass.
    pub pass_layout: wgpu::BindGroupLayout,
    pass_bg: wgpu::BindGroup,
    h_layout: wgpu::BindGroupLayout,
    depth_sampler: Option<wgpu::Sampler>,
    h_bg: wgpu::BindGroup,
    v_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    direct_pipe: wgpu::RenderPipeline,
    merged_direct_pipe: wgpu::RenderPipeline,
    h_pipe: wgpu::RenderPipeline,
    merged_pipe: wgpu::RenderPipeline,
    v_pipe: wgpu::RenderPipeline,
    drawn: [Option<Drawn>; CASCADES],
    blurred: [Option<Blurred>; CASCADES],
    last_tiles: Option<[u32; CASCADES]>,
    had_moving: bool,
    settled: [bool; CASCADES],
    needs_clear: bool,
    frame: u64,
}

impl SunShadows {
    /// `depth`: the square depth map the cascades are drawn into one at a
    /// time (at least the largest scaled tile across). `lights`: with room for
    /// the local lights' faces.
    pub fn new(device: &wgpu::Device, depth: &wgpu::TextureView, depth_side: u32, lights: bool) -> Self {
        let depth_clamp = device.features().contains(wgpu::Features::DEPTH_CLIP_CONTROL);
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let max_tile = mech::SUN_CASCADE_TILES.iter().copied().max().unwrap_or(1);
        let fits = |scale| {
            let [width, height] = atlas(scale);
            width / scale <= max_dim && height / scale + if lights { mech::SUN_SHADOW_LIGHT_ROWS } else { 0 } <= max_dim
        };
        let mut scale = if fits(1) {
            1
        } else if fits(2) {
            2
        } else {
            4
        };
        while (max_tile / scale).max(1) > depth_side.max(1) && scale < max_tile {
            scale = scale.saturating_mul(2);
        }
        #[cfg(target_arch = "wasm32")]
        {
            if roblox_editor_core::roblox_editor_settings::mobile_ui() {
                // 1/16th VRAM (928x512 + 512x512 = ~5.5 MB instead of ~86 MB) on mobile WebGL2.
                scale = scale.max(4);
            } else {
                // 1/4th VRAM (1856x1024 + 1024x1024 = ~23 MB instead of ~86 MB) on desktop WebGL2/WASM.
                scale = scale.max(2);
            }
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            // 1/16th VRAM (~5 MB) on 2 GB ultra-low-RAM iOS devices (matching
            // mobile WebGL2), 1/4th VRAM (~20 MB) on other mobile devices.
            scale = scale.max(mobile_sun_shadow_scale(roblox_editor_core::platform::ios_is_ultra_low_ram()));
        }
        let make_tex = |label: &str, [w, h]: [u32; 2]| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: ATLAS_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | if cfg!(test) { wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::empty() },
                view_formats: &[],
            })
        };
        let (atlas_view, temp_side, light_area) = loop {
            let side = (max_tile / scale).max(1);
            let mut atlas_size = atlas(scale).map(|side| (side / scale).max(1));
            let light_area = lights.then_some(LightArea { top: atlas_size[1], size: [atlas_size[0], mech::SUN_SHADOW_LIGHT_ROWS] });
            atlas_size[1] += light_area.map_or(0, |area| area.size[1]);
            let can_shrink = scale < max_tile;
            let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let atlas_tex = make_tex("sun shadow atlas", atlas_size);
            let val_err = crate::gpu_caps::pop_error_scope(val_scope);
            let oom_err = crate::gpu_caps::pop_error_scope(oom_scope);
            if let Some(err) = oom_err {
                egui_wgpu::prewarm::disable_after_oom();
                crate::gpu_health::mark_oom("sun shadow atlas", &err.to_string());
                if can_shrink {
                    scale = scale.saturating_mul(2);
                    continue;
                }
            } else if let Some(err) = val_err {
                log::warn!(target: "roblox_editor::gpu", "sun shadow atlas allocation failed (scale={scale}): {err}");
                if can_shrink {
                    scale = scale.saturating_mul(2);
                    continue;
                }
            }
            break (atlas_tex.create_view(&Default::default()), side, light_area);
        };
        let pass_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sun shadow passes"),
            size: CASCADES as u64 * PASS_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pass_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<PassRaw>() as u64),
            },
            count: None,
        };
        let pass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sun shadow pass"),
            entries: &[pass_entry],
        });
        let pass_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sun shadow pass"),
            layout: &pass_layout,
            entries: &[Self::pass_binding(&pass_buf)],
        });
        let gl = crate::gpu_caps::depth_loads_as_float(device);
        let mut h_entries = vec![
            pass_entry,
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: crate::gpu_caps::depth_sample_type(device),
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ];
        let depth_sampler = gl.then(|| {
            h_entries.push(crate::gpu_caps::depth_sampler_layout_entry(2));
            crate::gpu_caps::depth_nearest_sampler(device)
        });
        let h_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sun shadow blur across"),
            entries: &h_entries,
        });
        let h_bg = Self::depth_group(device, &h_layout, &pass_buf, depth, depth_sampler.as_ref());
        let v_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sun shadow blur down"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sun shadow blur"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = |both: bool| device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sun shadow blur"),
            source: wgpu::ShaderSource::Wgsl(
                crate::gpu_caps::shader_for(device, &blur_shader(gl, both)).into(),
            ),
        });
        let pipe = |module: &wgpu::ShaderModule, label: &str, entry: &str, layouts: &[Option<&wgpu::BindGroupLayout>]| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: TexelRect::primitive(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(ATLAS_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: crate::pipeline_cache::current(),
            })
        };
        let single = shader(false);
        let both = shader(true);
        let direct_pipe = pipe(&single, "sun shadow direct evsm", "fs_direct", &[Some(&h_layout)]);
        let merged_direct_pipe = pipe(&both, "sun shadow merge direct evsm", "fs_direct", &[Some(&h_layout), Some(&h_layout)]);
        let h_pipe = pipe(&single, "sun shadow blur across", "fs_h", &[Some(&h_layout)]);
        let merged_pipe = pipe(&both, "sun shadow merge and blur", "fs_h", &[Some(&h_layout), Some(&h_layout)]);
        let v_pipe = pipe(&single, "sun shadow blur down", "fs_v", &[Some(&pass_layout), Some(&v_layout)]);
        SunShadows {
            light_area,
            atlas_view,
            temp: None,
            temp_side,
            scale,
            depth_clamp,
            pass_buf,
            pass_layout,
            pass_bg,
            h_layout,
            depth_sampler,
            h_bg,
            v_layout,
            sampler,
            direct_pipe,
            merged_direct_pipe,
            h_pipe,
            merged_pipe,
            v_pipe,
            drawn: [None; CASCADES],
            blurred: [None; CASCADES],
            last_tiles: None,
            had_moving: false,
            settled: [false; CASCADES],
            needs_clear: true,
            frame: 0,
        }
    }

    /// A cascade's tile (`Cascade::rect`) in the UV of this atlas, taller by the
    /// light area.
    pub fn atlas_rect(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let k = self.light_area.map_or(1.0, |a| a.top as f32 / (a.top + a.size[1]) as f32);
        [x, y * k, w, h * k]
    }

    /// How many times fewer texels across the atlas has than Studio's.
    pub fn scale(&self) -> u32 {
        self.scale
    }

    pub(crate) fn near_map(&self, cascade: Cascade) -> Cascade {
        cascade.guarded(self.drawn[0].map(|state| state.cascade))
    }

    /// Lazily allocates the intermediate blur texture only when a cascade
    /// actually needs EVSM blurring (`ShadowSoftness > 0`).
    fn ensure_temp(&mut self, device: &wgpu::Device) -> bool {
        if self.temp.is_some() {
            return true;
        }
        if crate::gpu_health::oom_seen() {
            return false;
        }
        let side = self.temp_side.max(1);
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sun shadow blur"),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: ATLAS_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let v_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sun shadow blur down"),
            layout: &self.v_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let val_err = crate::gpu_caps::pop_error_scope(val_scope);
        let oom_err = crate::gpu_caps::pop_error_scope(oom_scope);
        if let Some(err) = oom_err {
            crate::gpu_health::mark_oom("sun shadow blur", &err.to_string());
            return false;
        }
        if let Some(err) = val_err {
            log::warn!(target: "roblox_editor::gpu", "sun shadow blur allocation failed ({side}x{side}): {err}");
            return false;
        }
        self.temp = Some(SunBlurTemp { tex, view, v_bg });
        true
    }

    /// Releases the intermediate blur target (e.g. when switching places).
    pub fn release_temp(&mut self) {
        self.temp = None;
    }

    /// Scaled square tile size in texels for cascade `tile`.
    pub fn tile_side(&self, tile: u32) -> u32 {
        (tile / self.scale).max(1)
    }

    /// Refresh changed projections and static geometry immediately. Moving
    /// casters also refresh periodically, staggered by cascade and platform. A cascade that
    /// is not read (`areas`, from [`read_areas`]) is never due, and one whose
    /// area grew is.
    pub fn plan(&mut self, cascades: &[Cascade; CASCADES], areas: &[Option<TexelRect>; CASCADES], scenes: &[u64; CASCADES], moving: bool) -> [bool; CASCADES] {
        self.plan_casters(cascades, areas, scenes, moving, false)
    }

    pub(crate) fn plan_casters(
        &mut self,
        cascades: &[Cascade; CASCADES],
        areas: &[Option<TexelRect>; CASCADES],
        scenes: &[u64; CASCADES],
        moving: bool,
        unchanged: bool,
    ) -> [bool; CASCADES] {
        // A distant cascade may still contain an older pose when the
        // casters stop. Let each take its turn once before skipping it.
        if !unchanged {
            self.settled.fill(false);
        }
        let tiles = cascades.map(|c| c.tile);
        if self.last_tiles != Some(tiles) {
            self.last_tiles = Some(tiles);
            self.drawn = [None; CASCADES];
            self.needs_clear = true;
        }
        // Refresh once when the last dynamic caster leaves. Otherwise its
        // shadow would stay in the atlas until the camera or scene moves.
        if self.had_moving && !moving {
            self.drawn = [None; CASCADES];
        }
        self.had_moving = moving;
        self.frame += 1;
        let f = self.frame;
        std::array::from_fn(|i| {
            let Some(area) = areas[i] else {
                self.drawn[i] = None;
                return false;
            };
            let now = Drawn { cascade: cascades[i], scene: scenes[i], area };
            let moved_or_edited = !self.drawn[i].is_some_and(|d| d.area.holds(area) && Drawn { area, ..d } == now);
            let moving = moving && !self.settled[i];
            let due = if cfg!(target_arch = "wasm32") {
                // Always redraw whenever a cascade's camera-relative projection
                // or static scene changed so the shadow map never desyncs from
                // the shader's cascade matrices when moving the camera (which
                // caused shading flicker). Still stagger periodic moving-caster
                // refreshes while stationary to save WebGL2 draw calls.
                let turn = moving && [f % 2 == 0, f % 4 == 1, f % 8 == 3, f % 16 == 7][i];
                moved_or_edited || turn
            } else if cfg!(any(target_os = "android", target_os = "ios")) {
                // On mobile TBDR GPUs (Mali/Adreno/Apple), keep cascade 0 fresh
                // whenever camera or casters move, stagger distant cascades for
                // moving casters, and skip redundant redraws when fully static.
                let turn = moving && [true, f % 4 == 1, f % 8 == 3, f % 16 == 7][i];
                moved_or_edited || turn
            } else {
                let turn = moving && [true, f % 2 == 0, f % 4 == 1, f % 8 == 3][i];
                moved_or_edited || turn
            };
            if due {
                self.drawn[i] = Some(now);
                self.settled[i] = true;
            }
            due
        })
    }

    /// No frame reads the maps for now: what casts may change meanwhile.
    pub fn unread(&mut self) {
        self.drawn = [None; CASCADES];
    }

    /// Nothing drawn is current any more (the depth map was lost).
    pub fn forget(&mut self) {
        self.drawn = [None; CASCADES];
        self.needs_clear = true;
    }

    /// Clears the shadow atlas to unshadowed EVSM moments whenever the atlas
    /// is newly created, was forgotten, or cascade tile dimensions changed.
    /// Whether it did: the light area is cleared with it.
    pub fn clear_atlas_if_needed(&mut self, encoder: &mut wgpu::CommandEncoder) -> bool {
        if !self.needs_clear {
            return false;
        }
        self.needs_clear = false;
        self.blurred = [None; CASCADES];
        let far_p = mech::EVSM_POS_EXP.exp() as f64;
        let far_n = -(-mech::EVSM_NEG_EXP).exp() as f64;
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("sun shadow atlas clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.atlas_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: far_p,
                        g: far_p * far_p,
                        b: far_n,
                        a: far_n * far_n,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: crate::gpu_timing::pass("gpu: sun shadow atlas clear").render(),
            occlusion_query_set: None,
            multiview_mask: None,
        }));
        true
    }

    /// Record that cascade `i` is being redrawn this frame outside `plan()`.
    pub fn mark_drawn(&mut self, i: usize, cascade: &Cascade, area: TexelRect, scene: u64) {
        if i < CASCADES {
            self.drawn[i] = Some(Drawn { cascade: *cascade, scene, area });
        }
    }

    /// Uploads the passes' constants; before any of them is encoded.
    pub fn upload(&self, queue: &wgpu::Queue, cascades: &[Cascade; CASCADES]) {
        let mut data = [0u8; CASCADES * PASS_STRIDE as usize];
        for (i, c) in cascades.iter().enumerate() {
            let scaled_blur = c.blur_texels / self.scale.max(1) as f32;
            let (hw, vw, vo) = evsm_kernel_weights(scaled_blur);
            let tile = self.tile_side(c.tile);
            let ox = c.origin[0] / self.scale;
            let oy = c.origin[1] / self.scale;
            let extra = if self.depth_clamp { 0.0 } else { mech::SUN_CASCADE_UNCLAMPED_DEPTH / c.depth() };
            let mut raw = PassRaw {
                vp: (extend_near(extra) * c.view_proj_rel()).to_cols_array_2d(),
                rect: [tile as f32, extra, ox as f32, oy as f32],
                hw: [0.0; 12],
                vw: [0.0; 8],
                vo,
                centre: c.centre.extend(0.0).to_array(),
            };
            raw.hw[..9].copy_from_slice(&hw);
            raw.vw[..5].copy_from_slice(&vw);
            let o = i * PASS_STRIDE as usize;
            data[o..o + std::mem::size_of::<PassRaw>()].copy_from_slice(bytemuck::bytes_of(&raw));
        }
        queue.write_buffer(&self.pass_buf, 0, &data);
    }

    /// The atlas may show a different cache entry if we revisited a projection.
    /// Only transfer its unchanged moments from the exact drawing we patched.
    pub(crate) fn repaired_depth(&mut self, i: usize, previous: u64, drawing: u64, rect: TexelRect) {
        if let Some(last) = self.blurred[i].as_mut().filter(|last| last.still == previous) {
            last.still = drawing;
            last.dirty = Some(last.dirty.map_or(rect, |area| area.union(rect)));
        }
    }

    /// Whether cascade `i`'s next blur can leave out what did not change.
    #[cfg(test)]
    pub fn keeps_blur(&self, i: usize) -> bool {
        self.blurred[i].is_some()
    }

    /// Binds cascade `i`'s constants as group 1 of a depth pass.
    pub fn bind(&self, pass: &mut wgpu::RenderPass, i: usize) {
        pass.set_bind_group(1, &self.pass_bg, &[(i as u64 * PASS_STRIDE) as u32]);
    }

    /// Creates a horizontal-blur bind group reading an alternate depth map
    /// (such as a `SunCache` slot's exact-sized `side x side` depth texture).
    pub fn bind_depth(&self, device: &wgpu::Device, depth: &wgpu::TextureView) -> wgpu::BindGroup {
        Self::depth_group(device, &self.h_layout, &self.pass_buf, depth, self.depth_sampler.as_ref())
    }

    fn pass_binding(pass_buf: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
        wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: pass_buf,
                offset: 0,
                size: wgpu::BufferSize::new(std::mem::size_of::<PassRaw>() as u64),
            }),
        }
    }

    fn depth_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        pass_buf: &wgpu::Buffer,
        depth: &wgpu::TextureView,
        sampler: Option<&wgpu::Sampler>,
    ) -> wgpu::BindGroup {
        let mut entries = vec![
            Self::pass_binding(pass_buf),
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(depth) },
        ];
        if let Some(sampler) = sampler {
            entries.push(wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sun shadow blur across"),
            layout,
            entries: &entries,
        })
    }

    fn bind_sources(&self, pass: &mut wgpu::RenderPass<'_>, depth: SunDepth<'_>, offset: &[u32], direct: bool) {
        let combined = matches!(depth, SunDepth::Combined(_));
        pass.set_pipeline(match (direct, combined) {
            (false, false) => &self.h_pipe,
            (false, true) => &self.merged_pipe,
            (true, false) => &self.direct_pipe,
            (true, true) => &self.merged_direct_pipe,
        });
        let first = match depth {
            SunDepth::Shared => &self.h_bg,
            SunDepth::Cached(bg) | SunDepth::Combined(bg) => bg,
        };
        pass.set_bind_group(0, first, offset);
        if combined {
            pass.set_bind_group(1, &self.h_bg, offset);
        }
    }

    /// Cascade `i`'s depth to blurred moments in its atlas tile. Cached
    /// depth bindings come from [`Self::bind_depth`].
    ///
    /// `still` names the cached depth of the still casters under this frame's
    /// moving ones, and `moving` the texels those can cover. For a matching
    /// drawing, blur the previous and current moving casters and any repaired
    /// depth, with room for the kernel around all three. Otherwise blur the
    /// full area that the receivers can read.
    pub fn blur_from(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        c: &Cascade,
        i: usize,
        area: TexelRect,
        depth: SunDepth<'_>,
        still: Option<(u64, Option<TexelRect>)>,
    ) {
        let offset = [(i as u64 * PASS_STRIDE) as u32];
        let tile = self.tile_side(c.tile);
        // The guarded map can stay fixed while the receiver follows the
        // camera. Only the lighting uniforms read that receiver. Depth and
        // both blur directions use the map centre, which remains in the key.
        let map = Cascade { receiver: None, ..*c };
        let now = still.map(|(still, moving)| Blurred { cascade: map, still, dirty: moving });
        let last = std::mem::replace(&mut self.blurred[i], now);
        let changed = match (last, now) {
            (Some(last), Some(now)) if last.still == now.still && last.cascade == now.cascade => {
                match (last.dirty, now.dirty) {
                    (Some(a), Some(b)) => a.union(b),
                    (Some(a), None) | (None, Some(a)) => a,
                    (None, None) => return,
                }
            }
            _ => area,
        };
        let Some(changed) = changed.common(area.grown([KERNEL_REACH; 2], tile)) else { return };
        let down = changed.grown([KERNEL_REACH; 2], tile);
        // (the pass down reads this many rows above and below its own)
        let across = down.grown([1, KERNEL_REACH], tile);
        let ox = c.origin[0] / self.scale;
        let oy = c.origin[1] / self.scale;
        fn begin<'a>(encoder: &'a mut wgpu::CommandEncoder, view: &wgpu::TextureView) -> wgpu::RenderPass<'a> {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sun shadow blur"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::pass("gpu: sun shadow blur").render(),
                occlusion_query_set: None,
                multiview_mask: None,
            })
        }
        let scaled_blur = c.blur_texels / self.scale.max(1) as f32;
        if scaled_blur <= 1e-4 || !self.ensure_temp(device) {
            // Sharp shadows (ShadowSoftness == 0) or OOM fallback: write unblurred
            // EVSM moments directly into the atlas tile in one pass without temp_tex.
            let mut pass = begin(encoder, &self.atlas_view);
            self.bind_sources(&mut pass, depth, &offset, true);
            TexelRect::all(tile).draw_quad(&mut pass, [ox, oy]);
            return;
        }
        let Some(temp) = self.temp.as_ref() else { return };
        {
            let mut pass = begin(encoder, &temp.view);
            self.bind_sources(&mut pass, depth, &offset, false);
            across.draw_quad(&mut pass, [0, 0]);
        }
        let mut pass = begin(encoder, &self.atlas_view);
        pass.set_pipeline(&self.v_pipe);
        pass.set_bind_group(0, &self.pass_bg, &offset);
        pass.set_bind_group(1, &temp.v_bg, &[]);
        down.draw_quad(&mut pass, [ox, oy]);
    }
}

/// Downscale divisor applied to the sun-shadow EVSM atlas on mobile devices.
/// 2 GB ultra-low-RAM iOS devices use `4` (~5 MiB, matching mobile WebGL2);
/// other mobile devices use `2` (~20 MiB).
#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
fn mobile_sun_shadow_scale(ultra_low_ram_ios: bool) -> u32 {
    if ultra_low_ram_ios { 4 } else { 2 }
}

#[cfg(test)]
impl SunShadows {
    /// Keep the exact comparison, with bounded failure output for adapters
    /// we cannot inspect locally. Report the half-float bits of one texel
    /// and the largest bit-distance in each of its four moment channels.
    #[track_caller]
    pub(crate) fn assert_same_texels(
        &self,
        adapter: &wgpu::Adapter,
        kept: &[u8],
        fresh: &[u8],
        reason: std::fmt::Arguments<'_>,
    ) {
        assert_eq!(kept.len(), fresh.len(), "{reason}");
        if kept == fresh {
            return;
        }
        let width = self.atlas_view.texture().width() as usize;
        let bits = |pixel: &[u8]| -> [u16; 4] {
            std::array::from_fn(|i| u16::from_le_bytes([pixel[2 * i], pixel[2 * i + 1]]))
        };
        let mut first = None;
        let mut changed = 0;
        let mut peak = [0u16; 4];
        for (i, (a, b)) in kept.chunks_exact(8).zip(fresh.chunks_exact(8)).enumerate() {
            if a == b {
                continue;
            }
            let (a, b) = (bits(a), bits(b));
            first.get_or_insert(((i % width, i / width), a, b));
            changed += 1;
            for j in 0..4 {
                peak[j] = peak[j].max(a[j].abs_diff(b[j]));
            }
        }
        let gpu = adapter.get_info();
        panic!("{reason} on {} {:?}, {changed} texels differ, first {first:?}, peak {peak:?}", gpu.name, gpu.backend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A running Studio (a test place, ShadowSoftness 0.2): Globals
    /// spheres of radius 22.322 / 50.716 / 158.609 / 681.042, blur kernels
    /// of levels 7 / 6 / 3 / 1, cascade matrices 109.43 / 166.22 / 382.00 /
    /// 1426.87 studs deep with the sphere centre at depth 0.7924 in the first.
    #[test]
    fn cascades_match_studio() {
        // far corner at 1.13571 × the far plane's distance, as that view had
        let ty = 35f32.to_radians().tan();
        let tx = (1.13571f32 * 1.13571 - ty * ty).sqrt();
        let sun = Vec3::new(-0.474_896, 0.822_544, 0.312_882);
        let cam = Vec3::new(40.0, 150.0, 300.0);
        let c = cascades(cam, Vec3::new(0.9, -0.3, 0.1).normalize(), [tx, ty], sun, 0.2);
        let want_r = [22.322, 50.716, 158.609, 681.042];
        let want_depth = [109.43, 166.22, 382.00, 1426.87];
        for i in 0..CASCADES {
            assert!((c[i].test_radius - want_r[i]).abs() < 0.03, "radius {i}: {}", c[i].test_radius);
            let m = c[i].local();
            let depth = 1.0 / m.row(2).truncate().length();
            assert!((depth - want_depth[i]).abs() < 0.06, "depth {i}: {depth}");
            let at = m.project_point3(c[i].centre);
            assert!((at.x - 0.5).abs() < 1e-3 && (at.y - 0.5).abs() < 1e-3, "centre {i}: {at}");
        }
        assert_eq!(c.map(|c| c.level), [7, 6, 3, 1]);
        assert!((c[0].local().project_point3(c[0].centre).z - 0.79243).abs() < 2e-4);
        // Studio's light space for that sun: tile x along (−0.866, −0.5, 0),
        // tile y (down) along (−0.156, 0.271, −0.95).
        assert!((c[0].right - Vec3::new(-0.866, -0.5, 0.0)).length() < 2e-3);
        assert!((c[0].up - Vec3::new(0.156, -0.271, 0.95)).length() < 2e-3);
        // cascade 0 starts at the camera; the others sit on their grid
        assert!(((c[0].centre - cam).length() - c[0].test_radius).abs() < 1e-3);
        for c in &c[1..] {
            let step = c.radius / 4.0;
            for axis in [c.right, c.up, c.travel] {
                let k = c.centre.dot(axis) / step;
                assert!((k - k.round()).abs() < 2e-3, "snap {k}");
            }
        }
    }

    /// ShadowSoftness is in studs: a lower quality level's coarser map must
    /// not smear a shadow over more of the ground, or thin things lose theirs.
    #[test]
    fn a_smaller_tile_blurs_the_same_studs() {
        for softness in [0.0, 0.2, 0.5, 1.0] {
            for c in cascades(Vec3::ZERO, -Vec3::Z, [1.05, 0.7], Vec3::new(-0.47, 0.82, 0.31), softness) {
                assert_eq!(c.on_smaller_tile(1), c);
                for divisor in [2, 4] {
                    let small = c.on_smaller_tile(divisor);
                    let studs = |c: &Cascade| c.level as f32 * 2.0 * c.radius / c.tile as f32;
                    let texel = 2.0 * small.radius / small.tile as f32;
                    // (one texel is the least that a blur reaches)
                    assert!((studs(&small) - studs(&c)).abs() <= texel, "{softness} / {divisor}: {} {}", studs(&small), studs(&c));
                }
            }
        }
    }

    /// The nearest map with twice the texels has its own place in the smaller
    /// atlases, and Studio's texels and blur on the half as wide one.
    #[test]
    fn a_larger_near_tile_has_its_own_place() {
        for scale in [2, 4] {
            let studio = cascades(Vec3::ZERO, -Vec3::Z, [1.05, 0.7], Vec3::new(-0.47, 0.82, 0.31), 0.2);
            let mut maps = studio;
            maps[0] = maps[0].on_larger_tile();
            assert_eq!(maps[0].tile / 2, studio[0].tile);
            assert_eq!(coarser_level(maps[0].level, 2), studio[0].level);
            let rects = maps.map(|c| c.rect(scale));
            for (i, a) in rects.iter().enumerate() {
                assert!(a[0] + a[2] <= 1.0 + 1e-6 && a[1] + a[3] <= 1.0 + 1e-6, "{scale}: {a:?}");
                for b in &rects[i + 1..] {
                    // (neighbours touch: less than a hundredth of a texel is rounding)
                    let apart = |k: usize| a[k] + a[k + 2] <= b[k] + 1e-6 || b[k] + b[k + 2] <= a[k] + 1e-6;
                    assert!(apart(0) || apart(1), "{scale}: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn walking_in_the_near_map_keeps_texel_density_and_receiver_coverage() {
        for scale in [1, 2, 4] {
            for divisor in [1, 2, 4] {
                let mut maps = cascades(Vec3::new(2.0, 6.0, 11.0), -Vec3::Z, [1.05, 0.7], Vec3::new(-0.47, 0.82, 0.31), 0.2);
                if scale > 1 {
                    maps[0] = maps[0].on_larger_tile();
                }
                maps = maps.map(|c| c.on_smaller_tile(divisor));
                let old = maps[0];
                let anchored = old.guarded(None);
                assert!(anchored.has_margin());
                assert_eq!(anchored.depth(), old.depth());
                assert_eq!(anchored.level, old.level);
                assert!((anchored.half_span() / anchored.tile as f32 - old.radius / old.tile as f32).abs() < 1e-6);
                let before = smallest_casters(&maps, 1.0);
                for axis in [old.right, -old.right, old.up, -old.up, old.travel, -old.travel] {
                    let at = old.centre + axis * (anchored.margin * 0.99);
                    let next = Cascade { centre: at, ..old }.guarded(Some(anchored));
                    assert_eq!(next.centre, anchored.centre);
                    assert_eq!(next.view_proj_rel(), anchored.view_proj_rel());
                    maps[0] = next;
                    assert_eq!(smallest_casters(&maps, 1.0), before);
                    let (matrix, sphere, rect) = uniforms(&maps, scale);
                    assert_eq!(sphere[0], at.extend(old.test_radius.powi(2)).to_array());
                    let [x, y, w, h] = rect[0];
                    assert!(x + w <= 1.000001 && y + h <= 1.000001);
                    let edge = at + axis * old.radius;
                    let uv = Mat4::from_cols_array_2d(&matrix[0]).project_point3(edge - at);
                    assert!(uv.min_element() >= 0.0 && uv.max_element() <= 1.0, "{uv}");
                    let clip = next.view_proj_rel().project_point3(edge - next.centre);
                    let expected = Vec3::new(0.5 + clip.x * 0.5, 0.5 - clip.y * 0.5, clip.z);
                    assert!(uv.abs_diff_eq(expected, 1e-5));
                    let rect = covered(&next, next.tile, [(edge, 0.01)].into_iter()).unwrap();
                    for k in 0..2 {
                        let pixel = (uv[k] * next.tile as f32) as u32;
                        assert!(pixel >= rect.min[k] && pixel < rect.max[k]);
                    }
                }
                let out = old.centre + old.right * (anchored.margin * 1.1);
                assert_eq!(Cascade { centre: out, ..old }.guarded(Some(anchored)).centre, out);
                let turned = cascades(Vec3::X, -Vec3::Z, [1.05, 0.7], Vec3::Y, 0.2)[0];
                let moved = Cascade { centre: old.centre + Vec3::X, ..turned };
                assert_eq!(moved.guarded(Some(anchored)).centre, moved.centre);
            }
        }
    }

    /// A character near the camera casts at every level that has shadows.
    #[test]
    fn a_characters_limbs_cast_at_every_level() {
        let hand = Vec3::new(1.0, 0.3, 1.0).length() * 0.5;
        for level in 4..=21 {
            let profile = crate::quality::Profile::at(level);
            let maps = cascades(Vec3::ZERO, -Vec3::Z, [1.05, 0.7], Vec3::new(-0.47, 0.82, 0.31), 0.2)
                .map(|c| c.on_smaller_tile(profile.shadow_tile_divisor()));
            let smallest = smallest_casters(&maps, profile.shadow_cull_texels());
            assert!(smallest[0] < hand && smallest[1] < hand, "level {level}: {smallest:?}");
        }
    }

    #[test]
    fn kernels_sum_to_one() {
        for k in 0..EVSM_H_WEIGHTS.len() {
            let h = EVSM_H_WEIGHTS[k][0] + 2.0 * EVSM_H_WEIGHTS[k][1..].iter().sum::<f32>();
            let v = EVSM_V_WEIGHTS[k][0] + 2.0 * EVSM_V_WEIGHTS[k][1..].iter().sum::<f32>();
            assert!((h - 1.0).abs() < 1e-5 && (v - 1.0).abs() < 1e-5, "level {}", k + 1);
        }
    }

    #[test]
    fn kernels_stay_inside_their_reach() {
        for o in EVSM_V_OFFSETS.iter().flatten() {
            assert!(o.ceil() < KERNEL_REACH as f32, "{o}");
        }
        assert!(EVSM_H_WEIGHTS[0].len() as u32 <= KERNEL_REACH);
    }

    #[test]
    fn moving_casters_cover_the_texels_their_points_reach() {
        let sun = Vec3::new(-0.474_896, 0.822_544, 0.312_882);
        let c = cascades(Vec3::new(40.0, 15.0, 300.0), Vec3::new(0.9, -0.3, 0.1).normalize(), [0.9, 0.5], sun, 0.2)[2];
        let at = c.centre + c.right * 12.0 - c.up * 30.0;
        let rect = covered(&c, c.tile, [(at, 3.0)].into_iter()).expect("inside the tile");
        for k in 0..64 {
            let a = k as f32 * 0.7;
            let dir = Vec3::new(a.sin(), (a * 1.7).cos(), (a * 0.3).sin()).normalize();
            let uv = c.local_rel().project_point3(at + dir * 3.0 - c.centre) * c.tile as f32;
            assert!(uv.x > rect.min[0] as f32 && uv.x < rect.max[0] as f32, "{uv} {rect:?}");
            assert!(uv.y > rect.min[1] as f32 && uv.y < rect.max[1] as f32, "{uv} {rect:?}");
        }
        assert!(rect.size()[0] < 40, "{rect:?}");
        assert_eq!(covered(&c, c.tile, [(c.centre + c.right * c.radius * 3.0, 1.0)].into_iter()), None);
        assert_eq!(covered(&c, c.tile, [(Vec3::NAN, 1.0)].into_iter()), Some(TexelRect::all(c.tile)));
    }

    #[test]
    fn a_smaller_near_map_follows_whole_texels() {
        for (divisor, scale) in [(1, 2), (2, 1), (4, 1), (2, 2), (2, 4)] {
            let mut c = cascades(Vec3::ZERO, Vec3::NEG_Z, [0.9, 0.5], Vec3::Y, 0.2)[0].on_smaller_tile(divisor);
            let last = c.stabilize_xy(scale, None);
            let origin = c.centre;
            let step = 2.0 * c.radius / (mech::SUN_CASCADE_TILES[0] / divisor / scale) as f32;
            c.centre += 0.3 * step * c.right;
            let last = c.stabilize_xy(scale, last);
            assert!(c.centre.abs_diff_eq(origin, 1e-5), "{divisor} {scale}");
            c.centre += 0.8 * step * c.right;
            c.stabilize_xy(scale, last);
            assert!(c.centre.abs_diff_eq(origin + step * c.right, 1e-5), "{divisor} {scale}");
        }
    }

    #[test]
    fn a_turning_sun_does_not_slide_the_near_map_far_from_the_origin() {
        let cam = Vec3::new(3000.0, 20.0, -2000.0);
        let ground = cam + Vec3::new(4.0, -5.0, -6.0);
        let (mut last, mut before) = (None, None);
        for frame in 0..600 {
            // a day of ten minutes at 60 pictures a second, clear of where light space's up turns
            let turn = 1.0 + frame as f32 * std::f32::consts::TAU / 36000.0;
            let sun = Vec3::new(turn.cos(), turn.sin(), 0.3).normalize();
            let mut c = cascades(cam, Vec3::NEG_Z, [0.9, 0.5], sun, 0.2)[0].on_smaller_tile(4);
            last = c.stabilize_xy(1, last);
            let step = 2.0 * c.radius / c.tile as f32;
            // where in its texel the ground lies
            let at = [c.right, c.up].map(|a| (ground - c.centre).dot(a) / step);
            if let Some(before) = before.replace(at) {
                for (now, before) in at.into_iter().zip::<[f32; 2]>(before) {
                    let slid = now - before;
                    assert!((slid - slid.round()).abs() < 0.02, "frame {frame}: {slid}");
                }
            }
        }
    }

    #[test]
    fn near_cascade_texels_stay_locked_during_camera_motion_and_rotation() {
        let sun = Vec3::new(-0.474_896, 0.822_544, 0.312_882).normalize();
        let receiver = Vec3::new(3.7, 0.0, -8.2);
        let side = mech::SUN_CASCADE_TILES[0];
        let mut base = cascades(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Z, [1.2, 0.7], sun, 0.0)[0];
        base.stabilize_for_side(side);
        let base_uv = base.local_rel().project_point3(receiver - base.centre);
        let base_px = [base_uv.x * side as f32, base_uv.y * side as f32];

        for step_idx in 1..40 {
            let t = step_idx as f32 * 0.03;
            let cam = Vec3::new(t * 2.3, 5.0 + (t * 1.7).sin() * 0.4, -t * 1.9);
            let yaw = t * 0.6;
            let pitch = -0.35 + (t * 0.8).sin() * 0.15;
            let forward = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos()).normalize();
            let mut c = cascades(cam, forward, [1.2, 0.7], sun, 0.0)[0];
            c.stabilize_for_side(side);
            let uv = c.local_rel().project_point3(receiver - c.centre);
            let px = [uv.x * side as f32, uv.y * side as f32];
            let dx = px[0] - base_px[0];
            let dy = px[1] - base_px[1];
            assert!(
                (dx - dx.round()).abs() < 1e-3 && (dy - dy.round()).abs() < 1e-3,
                "step {step_idx}: sub-texel drift dx={dx} dy={dy}"
            );
        }
    }

    #[test]
    fn cascade_relative_projection_stays_exact_at_one_million_studs() {
        let sun = Vec3::new(-0.474_896, 0.822_544, 0.312_882).normalize();
        let cam = Vec3::new(1_000_000.0, 100.0, -1_000_000.0);
        let c = cascades(cam, Vec3::NEG_Z, [0.9, 0.5], sun, 0.2);
        let rel_m = c[0].local_rel();
        let at_centre = rel_m.project_point3(Vec3::ZERO);
        assert!((at_centre.x - 0.5).abs() < 1e-6 && (at_centre.y - 0.5).abs() < 1e-6, "centre UV drifted: {at_centre:?}");
        // Offset by 5 studs along cascade right: exact UV shift 5 * 0.5 / radius.
        let p_rel = c[0].right * 5.0;
        let uv = rel_m.project_point3(p_rel);
        let want_u = 0.5 + 5.0 * 0.5 / c[0].radius;
        assert!((uv.x - want_u).abs() < 1e-6, "UV error at 1M studs: got {}, want {want_u}", uv.x);
    }

    #[test]
    fn mobile_sun_shadow_scale_compacts_ultra_low_ram_ios() {
        assert_eq!(mobile_sun_shadow_scale(false), 2);
        assert_eq!(mobile_sun_shadow_scale(true), 4);
    }

    #[test]
    fn sharp_shadow_softness_skips_blur_and_scales_smoothly() {
        let ty = 35f32.to_radians().tan();
        let tx = (1.13571f32 * 1.13571 - ty * ty).sqrt();
        let sun = Vec3::new(-0.474_896, 0.822_544, 0.312_882);
        let cam = Vec3::new(40.0, 150.0, 300.0);
        let fwd = Vec3::new(0.9, -0.3, 0.1).normalize();

        // ShadowSoftness == 0.0 must produce zero blur across every cascade.
        let c0 = cascades(cam, fwd, [tx, ty], sun, 0.0);
        for (i, c) in c0.iter().enumerate() {
            assert_eq!(c.level, 0, "cascade {i} level at softness 0");
            assert_eq!(c.blur_texels, 0.0, "cascade {i} blur_texels at softness 0");
            assert_eq!(c.test_radius, c.radius, "cascade {i} test_radius at softness 0");
        }

        // ShadowSoftness == 0.02 must scale smoothly below level 1 instead of
        // clamping every cascade to a 3x3 blur.
        let c02 = cascades(cam, fwd, [tx, ty], sun, 0.02);
        assert!(c02[0].blur_texels > 0.0 && c02[0].blur_texels < 1.0, "c0={}", c02[0].blur_texels);
        assert!(c02[0].blur_texels > c02[2].blur_texels && c02[2].blur_texels > c02[3].blur_texels);

        // Scaling tiles down must scale blur_texels proportionally so world blur stays consistent.
        let mut half = cascades(cam, fwd, [tx, ty], sun, 0.2)[0];
        let full_blur = half.blur_texels;
        let full_tile = half.tile;
        half.scale_tile(2);
        assert_eq!(half.tile, full_tile / 2);
        assert!((half.blur_texels - full_blur * 0.5).abs() < 1e-5);
        assert!(half.level < 7);
    }

    #[test]
    fn evsm_kernel_weights_sum_to_one_across_radii() {
        for r in [0.0f32, 0.01, 0.25, 0.5, 0.9, 1.0, 3.0, 7.0, 24.0] {
            let (hw, vw, _) = evsm_kernel_weights(r);
            let h_sum = hw[0] + 2.0 * hw[1..].iter().sum::<f32>();
            let v_sum = vw[0] + 2.0 * vw[1..].iter().sum::<f32>();
            assert!((h_sum - 1.0).abs() < 1e-5, "r={r}: h_sum={h_sum}");
            assert!((v_sum - 1.0).abs() < 1e-5, "r={r}: v_sum={v_sum}");
            if r == 0.0 {
                assert_eq!(hw[0], 1.0);
                assert_eq!(hw[1], 0.0);
                assert_eq!(vw[0], 1.0);
                assert_eq!(vw[1], 0.0);
            }
        }
    }
}
