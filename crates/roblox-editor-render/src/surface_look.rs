//! A SurfaceAppearance's surface controls, coat and occlusion (Roblox
//! devforum 5027583, Dec 2026): Roughness / Metalness without their maps,
//! RoughnessScale / MetalnessScale on them, SpecularWeight, the Coat*
//! properties, OcclusionStrength and MicroOcclusionStrength. Each distinct
//! setting is a slot of four vec4 rows behind the part shader's material
//! constants (`sa_look` in shader.wgsl); a part carries its slot in its
//! instance tint. Slot 0 is none: the part draws as before these existed.

use roblox_editor_core::mech;
use std::sync::Mutex;

/// The vec4 rows one slot takes.
pub const ROWS: usize = 4;

/// Map presence bits in row 1's w.
pub const HAS_ROUGHNESS_MAP: u32 = 1;
pub const HAS_METALNESS_MAP: u32 = 2;
pub const HAS_NORMAL_MAP: u32 = 4;
pub const HAS_OCCLUSION_MAP: u32 = 8;

/// The properties as Roblox defines them (defaults from the post).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceControls {
    pub roughness: f32,
    pub roughness_scale: f32,
    pub metalness: f32,
    pub metalness_scale: f32,
    pub specular_weight: f32,
    pub coat_weight: f32,
    pub coat_flatten_normal: f32,
    pub coat_roughness: f32,
    /// sRGB, 0..1.
    pub coat_color: [f32; 3],
    pub coat_darkening: f32,
    pub occlusion_strength: f32,
    pub micro_occlusion_strength: f32,
}

impl Default for SurfaceControls {
    fn default() -> Self {
        SurfaceControls {
            roughness: 0.5,
            roughness_scale: 1.0,
            metalness: 0.0,
            metalness_scale: 1.0,
            specular_weight: 1.0,
            coat_weight: 0.0,
            coat_flatten_normal: 1.0,
            coat_roughness: 0.1,
            coat_color: [1.0; 3],
            coat_darkening: 0.0,
            occlusion_strength: 1.0,
            micro_occlusion_strength: 0.0,
        }
    }
}

impl SurfaceControls {
    /// Each value clamped to the range Roblox gives it (NaN reads as the
    /// default).
    pub fn clamped(self) -> Self {
        let d = SurfaceControls::default();
        let c = |v: f32, dflt: f32, lo: f32, hi: f32| if v.is_nan() { dflt } else { v.clamp(lo, hi) };
        SurfaceControls {
            roughness: c(self.roughness, d.roughness, 0.0, 1.0),
            roughness_scale: c(self.roughness_scale, d.roughness_scale, 0.0, f32::MAX),
            metalness: c(self.metalness, d.metalness, 0.0, 1.0),
            metalness_scale: c(self.metalness_scale, d.metalness_scale, 0.0, f32::MAX),
            specular_weight: c(self.specular_weight, d.specular_weight, 0.0, 1.0),
            coat_weight: c(self.coat_weight, d.coat_weight, 0.0, 1.0),
            coat_flatten_normal: c(self.coat_flatten_normal, d.coat_flatten_normal, 0.0, 1.0),
            coat_roughness: c(self.coat_roughness, d.coat_roughness, 0.0, 1.0),
            coat_color: self.coat_color.map(|v| c(v, 1.0, 0.0, 1.0)),
            coat_darkening: c(self.coat_darkening, d.coat_darkening, 0.0, 1.0),
            occlusion_strength: c(self.occlusion_strength, d.occlusion_strength, 0.0, 4.0),
            micro_occlusion_strength: c(self.micro_occlusion_strength, d.micro_occlusion_strength, 0.0, 4.0),
        }
    }

    /// The shader rows, or None when nothing differs from the defaults (and
    /// no occlusion map is set): the part then draws exactly as before.
    /// `maps`: the HAS_* bits of the maps the SurfaceAppearance sets.
    pub fn rows(self, maps: u32) -> Option<[[f32; 4]; ROWS]> {
        let s = self.clamped();
        if s == SurfaceControls::default() && maps & HAS_OCCLUSION_MAP == 0 {
            return None;
        }
        // Micro-occlusion needs a normal map; occlusion strength only
        // counts with an occlusion map.
        let occlusion = if maps & HAS_OCCLUSION_MAP != 0 { s.occlusion_strength } else { 0.0 };
        let micro = if maps & HAS_NORMAL_MAP != 0 { s.micro_occlusion_strength * mech::SA_MICRO_OCCLUSION_GAIN } else { 0.0 };
        // The coat tints what is seen through it (linear: the sRGB value
        // squared, as the part shader treats colours).
        let tint = s.coat_color.map(|v| v * v);
        Some([
            [s.roughness, s.roughness_scale, s.metalness, s.metalness_scale],
            [s.specular_weight, occlusion, micro, maps as f32],
            [s.coat_weight, s.coat_roughness, s.coat_flatten_normal, s.coat_darkening * s.coat_weight * mech::SA_COAT_DARKENING],
            [tint[0], tint[1], tint[2], 0.0],
        ])
    }
}

struct Slots {
    rows: Vec<[[f32; 4]; ROWS]>,
    generation: u64,
}

static SLOTS: Mutex<Slots> = Mutex::new(Slots { rows: Vec::new(), generation: 0 });

/// The slot (1..) holding `rows`, adding it when new; 0 when the table is
/// full (that part draws as before).
pub fn slot(rows: [[f32; 4]; ROWS]) -> u16 {
    let mut s = SLOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(i) = s.rows.iter().position(|r| *r == rows) {
        return i as u16 + 1;
    }
    if s.rows.len() + 1 >= mech::SA_LOOK_SLOTS {
        return 0;
    }
    s.rows.push(rows);
    s.generation += 1;
    s.rows.len() as u16
}

/// Every slot's rows from slot 1 on, when they changed after `generation`
/// (with the new generation).
pub fn changed_since(generation: u64) -> Option<(u64, Vec<[f32; 4]>)> {
    let s = SLOTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    (s.generation != generation).then(|| (s.generation, s.rows.iter().flatten().copied().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_leave_the_part_as_before() {
        assert_eq!(SurfaceControls::default().rows(HAS_NORMAL_MAP | HAS_ROUGHNESS_MAP), None);
        let nan = SurfaceControls { roughness: f32::NAN, ..Default::default() };
        assert_eq!(nan.rows(0), None, "NaN reads as the default");
        assert!(SurfaceControls::default().rows(HAS_OCCLUSION_MAP).is_some(), "an occlusion map alone counts");
    }

    #[test]
    fn values_clamp_to_roblox_ranges() {
        let s = SurfaceControls {
            roughness: 2.0,
            metalness_scale: -1.0,
            occlusion_strength: 9.0,
            micro_occlusion_strength: 9.0,
            coat_weight: 1.0,
            coat_darkening: 1.0,
            ..Default::default()
        };
        let r = s.rows(HAS_NORMAL_MAP | HAS_OCCLUSION_MAP).unwrap();
        assert_eq!(r[0], [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(r[1][1], 4.0);
        assert_eq!(r[1][2], 4.0 * mech::SA_MICRO_OCCLUSION_GAIN);
        assert_eq!(r[2][3], mech::SA_COAT_DARKENING);
        let no_normal = s.rows(HAS_OCCLUSION_MAP).unwrap();
        assert_eq!(no_normal[1][2], 0.0, "micro-occlusion needs a normal map");
        let no_occlusion = s.rows(HAS_NORMAL_MAP).unwrap();
        assert_eq!(no_occlusion[1][1], 0.0, "strength without a map does nothing");
    }

    #[test]
    fn equal_settings_share_a_slot() {
        let a = SurfaceControls { coat_weight: 0.37, ..Default::default() }.rows(0).unwrap();
        let b = SurfaceControls { coat_weight: 0.38, ..Default::default() }.rows(0).unwrap();
        let (sa, sb) = (slot(a), slot(b));
        assert!(sa > 0 && sb > 0 && sa != sb);
        assert_eq!(slot(a), sa);
        let (_, rows) = changed_since(0).unwrap();
        assert_eq!(rows[(sa as usize - 1) * ROWS + 2][0], 0.37);
    }
}
