//! Masks of our own for built-in effects in a preview with no Studio
//! textures installed. Roblox editor still handles simulation, tint and blending.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use roblox_editor_core::texture::Rgba;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Sprites {
    // One handle per requested built-in, scoped to this game's GPU context.
    textures: HashMap<String, TextureHandle>,
}

fn mask(id: &str) -> Option<Mask> {
    Some(match id.strip_prefix("rbxasset://textures/")? {
        "particles/fire_main.dds" => Mask::Flame,
        "particles/fire_sparks_main.dds" => Mask::Ember,
        "particles/smoke_main.dds" => Mask::Smoke,
        "sparkle.png" => Mask::Star,
        "particles/sparkles_main.dds" => Mask::Spark,
        "particles/forcefield_glow_main.dds" => Mask::Shell,
        "particles/forcefield_vortex_main.dds" => Mask::Vortex,
        "particles/explosion01_core_main.dds" => Mask::Core,
        "particles/explosion01_shockwave_main.dds" => Mask::Shockwave,
        "particles/explosion01_implosion_main.dds" => Mask::Implosion,
        _ => return None,
    })
}

/// Whether the preview draws this built-in itself when Studio's file is absent.
pub(crate) fn drawn(id: &str) -> bool {
    mask(id).is_some()
}

impl Sprites {
    pub(crate) fn missing(&mut self, ctx: &Context, id: &str) -> Option<TextureId> {
        let mask = mask(id)?;
        if let Some(texture) = self.textures.get(id) {
            return Some(texture.id());
        }
        // gui.fx_texture checked the regular asset store first. Only supply
        // a mask for Fetch::Unavailable, never while real bytes are decoding.
        if roblox_editor_core::assets::content_fetch_status(id) != 3 {
            return None;
        }
        let texture = ctx.load_texture(format!("fx:{id}"), mask.draw(), TextureOptions::LINEAR);
        let handle = texture.id();
        self.textures.insert(id.into(), texture);
        Some(handle)
    }
}

enum Mask {
    Flame,
    Ember,
    Smoke,
    Star,
    Spark,
    Shell,
    Vortex,
    Core,
    Shockwave,
    Implosion,
}

/// Scene materials and decals sample the same straight RGBA as the effect shaders.
pub(crate) fn texture(id: &str) -> Option<Rgba> {
    let mask = mask(id)?;
    let mut pixels = Vec::with_capacity(SIDE * SIDE * 4);
    mask.rasterize(|pixel| pixels.extend_from_slice(&pixel.to_array()));
    Some(Rgba { width: SIDE as u32, height: SIDE as u32, pixels })
}

const SIDE: usize = 64;

impl Mask {
    fn draw(self) -> ColorImage {
        let mut pixels = Vec::with_capacity(SIDE * SIDE);
        self.rasterize(|pixel| pixels.push(pixel));
        ColorImage::new([SIDE, SIDE], pixels)
    }

    fn rasterize(&self, mut write: impl FnMut(Color32)) {
        let normalized = |n| (n as f32 + 0.5) * (2.0 / SIDE as f32) - 1.0;
        for y in 0..SIDE {
            for x in 0..SIDE {
                write(self.pixel(normalized(x), normalized(y)));
            }
        }
    }

    /// Drawn by us, as bright and as dense from the middle to the rim as Studio's own
    /// (measured as means over rings): fifty flames add up, and with masks brighter
    /// than Studio's a fire burnt white.
    fn pixel(&self, x: f32, y: f32) -> Color32 {
        let r = (x * x + y * y).sqrt();
        let bell = |width: f32| (-(r / width).powi(2)).exp();
        // 1 up to `from`, 0 at the rim
        let body = |from: f32| {
            let t = ((1.0 - r) / (1.0 - from)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        const WHITE: [f32; 3] = [1.0; 3];
        let (light, tint, alpha) = match self {
            Self::Flame => {
                // Tongues that lean and fray upwards.
                let lean = x + 0.16 * (y * 5.0).sin() + 0.07 * (y * 13.0 + 1.0).sin();
                let tongues = 0.5 + 0.28 * (lean * 9.0).sin() + 0.22 * (lean * 17.0 + y * 4.0).sin();
                let alpha = (tongues * 0.92 * body(0.45)).max(0.0);
                (0.45 * alpha, [1.25, 0.96, 0.79], alpha)
            }
            Self::Ember => {
                let alpha = 0.49 * (1.0 - 20.0 * x * x - 1.6 * y * y).max(0.0);
                (0.2 * alpha, WHITE, alpha)
            }
            Self::Smoke => {
                let swirl = (7.0 * x + 4.0 * y).sin() * (9.0 * y - 3.0 * x).cos();
                (0.8 + 0.18 * body(0.6), WHITE, (0.28 + 0.03 * swirl) * body(0.5))
            }
            Self::Star => {
                let axis = x.abs().min(y.abs());
                let diagonal = (x.abs() - y.abs()).abs();
                let rays = (1.0 - axis * 18.0).max(0.72 - diagonal * 21.0).max(0.0);
                (bell(0.26), WHITE, bell(0.42) + rays * (1.0 - r).max(0.0))
            }
            Self::Spark => ((-2.7 * (r - 0.29)).exp(), WHITE, 0.72 * bell(0.42)),
            Self::Shell => (0.36 * r * body(0.8), [0.16, 0.96, 1.88], 0.06 * r * body(0.8)),
            Self::Vortex => {
                let arcs = 0.5 + 0.5 * (y.atan2(x) * 3.0 + r * 14.0).sin();
                (0.97, WHITE, 0.24 * arcs * (-((r - 0.78) / 0.09).powi(2)).exp() + 0.03 * body(0.6) * r)
            }
            Self::Core => {
                let body = (-(r / 0.56).powi(4)).exp();
                (0.5 * body, [1.8, 0.78, 0.42], 0.66 * body)
            }
            Self::Shockwave => (0.98, WHITE, 0.25 * (-((r - 0.43) / 0.14).powi(2)).exp()),
            Self::Implosion => (0.98, WHITE, 0.87 * bell(0.37)),
        };
        let channel = |f: f32| (255.0 * f.clamp(0.0, 1.0)) as u8;
        let [red, green, blue] = tint.map(|part| channel(light * part));
        // Store straight RGBA, like roblox_editor_engine's decode_fx_image. The
        // effect shaders apply alpha themselves after sampling the texture.
        Color32::from_rgba_premultiplied(red, green, blue, channel(alpha))
    }
}
