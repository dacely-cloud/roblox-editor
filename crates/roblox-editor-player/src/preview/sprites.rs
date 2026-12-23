//! Original grayscale masks for built-in effects in a preview with no Studio
//! textures installed. Roblox editor still handles simulation, tint and blending.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureId, TextureOptions};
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
        "sparkle.png" | "particles/sparkles_main.dds" => Mask::Star,
        "particles/forcefield_glow_main.dds" | "particles/explosion01_core_main.dds" => {
            Mask::Glow
        }
        "particles/forcefield_vortex_main.dds"
        | "particles/explosion01_shockwave_main.dds"
        | "particles/explosion01_implosion_main.dds" => Mask::Ring,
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
    Glow,
    Ring,
}

impl Mask {
    fn draw(self) -> ColorImage {
        const SIDE: usize = 64;
        let mut pixels = Vec::with_capacity(SIDE * SIDE);
        let normalized = |n| (n as f32 + 0.5) * (2.0 / SIDE as f32) - 1.0;
        for y in 0..SIDE {
            for x in 0..SIDE {
                pixels.push(self.pixel(normalized(x), normalized(y)));
            }
        }
        ColorImage::new([SIDE, SIDE], pixels)
    }

    fn pixel(&self, x: f32, y: f32) -> Color32 {
        let radius = (x * x + y * y).sqrt();
        let falloff = (1.0 - radius).max(0.0);
        let (light, alpha) = match self {
            Self::Glow => (1.0, falloff * falloff),
            Self::Ring => (1.0, 1.0 - (radius - 0.71).abs() * 8.0),
            Self::Ember => (1.0, 1.0 - 32.0 * x * x - 3.0 * y * y),
            Self::Star => {
                let axis = x.abs().min(y.abs());
                let diagonal = (x.abs() - y.abs()).abs();
                let rays = (1.0 - axis * 18.0).max(0.72 - diagonal * 21.0);
                let core = (1.0 - radius * 3.0).max(0.0);
                (1.0, core + rays.max(0.0) * falloff)
            }
            Self::Flame => {
                let bend = 0.13 * (y * 6.0).sin();
                let width = 0.58 + 0.35 * y;
                let edge = 1.0 - ((x - bend) / width).powi(2) - y * y;
                (0.30 + edge * 0.65, edge * falloff * 1.5)
            }
            Self::Smoke => {
                let swirl = (7.0 * x + 4.0 * y).sin() * (9.0 * y - 3.0 * x).cos();
                (0.82 + swirl * 0.13, falloff * (1.0 + swirl * 0.35))
            }
        };
        let channel = |f: f32| (255.0 * f.clamp(0.0, 1.0)) as u8;
        let value = channel(light);
        // Store straight RGBA, like roblox_editor_engine's decode_fx_image. The
        // effect shaders apply alpha themselves after sampling the texture.
        Color32::from_rgba_premultiplied(value, value, value, channel(alpha))
    }
}
