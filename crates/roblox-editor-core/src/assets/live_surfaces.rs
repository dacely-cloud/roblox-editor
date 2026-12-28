//! Surfaces with a map that a script redraws (an EditableImage in a
//! SurfaceAppearance or a Decal): the new pixels go into the texture that is
//! there, once for each image, however many parts show it. Nothing else of the
//! surface is made again and no part is redone.
//!
//! The display shows the new pixels of a single EditableImage a frame, as
//! Roblox does (EditableImage documentation, "Update Limitations"): three
//! written in one frame take three frames, the longest waiting first.
use super::TextureCache;
use crate::editable_source::{follow_image, image_generation, image_key, image_pixels};
use crate::texture::{self, Rgba};
use std::sync::Arc;

/// The images a surface is made of: its colour map, then NormalMap,
/// RoughnessMap, MetalnessMap, the emissive mask and the occlusion map.
#[derive(Debug, Clone, Default)]
struct Sources {
    color: Option<String>,
    maps: Vec<Option<String>>,
}

impl Sources {
    fn ids(&self) -> impl Iterator<Item = &str> {
        self.color.iter().chain(self.maps.iter().flatten()).map(String::as_str)
    }

    /// Whether each texture with an EditableImage in it is made of those alone,
    /// whose pixels are at hand. A picture of the cloud beside them, in a
    /// texture of its own, stays as it is.
    fn writable(&self) -> bool {
        let shares = [0..3, 3..5].map(|range| self.maps.get(range.start..range.end.min(self.maps.len())).unwrap_or_default());
        shares.iter().all(|maps| {
            let drawn = maps.iter().flatten().filter(|id| image_key(id).is_some()).count();
            drawn == 0 || drawn == maps.iter().flatten().count()
        })
    }
}

/// A surface whose maps are written in place.
#[derive(Debug, Default)]
pub(super) struct LiveSurface {
    sources: Sources,
    /// Its drawn maps can be written ([`Sources::writable`]).
    pub(super) followed: bool,
    /// Full bindings update each channel from its own source. Color may carry
    /// a tint mask, which has its own mip filter.
    separate_tint: Option<bool>,
}

/// One texture of a surface, with its mip levels, for the slot it is drawn from.
#[derive(Debug)]
pub enum LiveMap {
    Color(u32, u32, Vec<u8>),
    /// Normal, roughness and metalness, packed as the surface has them.
    Packed(u32, u32, Vec<u8>),
    /// The emissive mask, with the occlusion map in its green.
    Mask(u32, u32, Vec<u8>),
    /// Native-resolution channels sharing the image chosen for this frame.
    /// Its mips are generated on the GPU, without repacking unrelated maps.
    Separate {
        key: String,
        image: Rgba,
        color: bool,
        normal: bool,
        roughness: bool,
        metalness: bool,
        emissive: bool,
        tint_mask: bool,
    },
}

/// Makes the packed map and the mask of a surface from its images.
pub struct LiveMaking<'a> {
    /// NormalMap, RoughnessMap and MetalnessMap.
    pub pack: &'a dyn Fn(&[Option<Arc<Rgba>>]) -> (u32, u32, Vec<u8>),
    /// The emissive mask and the occlusion map.
    pub mask: &'a dyn Fn(Option<&Rgba>, Option<&Rgba>) -> Rgba,
}

impl TextureCache {
    /// Says what the surface `key` is made of, so that a map written later goes
    /// into its texture. Nothing for a surface without an EditableImage.
    pub fn follow_surface(&mut self, key: &str, color: Option<&str>, maps: &[Option<String>]) {
        self.track_surface(key, color, maps, None);
    }

    /// Separate bindings can refresh an editable channel even when a sibling
    /// references an asset whose pixels have already been released.
    pub fn follow_separate_surface(&mut self, key: &str, color: Option<&str>, maps: &[Option<String>], tint_mask: bool) {
        self.track_surface(key, color, maps, Some(tint_mask));
    }

    fn track_surface(&mut self, key: &str, color: Option<&str>, maps: &[Option<String>], separate_tint: Option<bool>) {
        let Some(base) = crate::editable_source::strip_generations(key) else { return };
        let sources = Sources { color: color.map(str::to_string), maps: maps.to_vec() };
        let followed = separate_tint.is_some() || sources.writable();
        self.live_surfaces.insert(base, LiveSurface { sources, followed, separate_tint });
        self.follow_images();
    }

    /// An image is followed when every surface that shows it is.
    fn follow_images(&self) {
        for id in self.live_surfaces.values().flat_map(|live| live.sources.ids()) {
            if let Some((image, _)) = image_key(id) {
                let all = self.live_surfaces.values().filter(|live| live.shows(image)).all(|live| live.followed);
                follow_image(id, all);
            }
        }
    }

    /// Writes the pixels of the image that has waited longest into the surfaces
    /// that show it. `write` returns whether the slot took the map; true when
    /// something was written.
    pub fn refresh_live(&mut self, making: &LiveMaking, write: &mut dyn FnMut(u32, LiveMap) -> bool) -> bool {
        if self.live_surfaces.is_empty() {
            return false;
        }
        self.live_turn += 1;
        let mut next: Option<(u64, String, u64)> = None;
        for id in self.live_surfaces.values().filter(|live| live.followed).flat_map(|live| live.sources.ids()) {
            let Some((image, made)) = image_key(id) else { continue };
            let Some(now) = image_generation(id) else { continue };
            let (shown, turn) = self.live_shown.get(image).copied().unwrap_or((made, 0));
            if now > shown && next.as_ref().is_none_or(|(oldest, name, _)| (turn, image) < (*oldest, name.as_str())) {
                next = Some((turn, image.to_string(), now));
            }
        }
        let Some((_, image, now)) = next else { return false };
        let mut refused = Vec::new();
        for (base, live) in &self.live_surfaces {
            if !live.followed || !live.shows(&image) {
                continue;
            }
            let Some(&(_, slot)) = self.editable_composites.get(base) else { continue };
            if !live.maps_of(&image, making).into_iter().all(|map| write(slot, map)) {
                refused.push(base.clone());
            }
        }
        self.live_shown.insert(image, (now, self.live_turn));
        for base in refused {
            // (made anew with the next pixels: its parts are marked again)
            self.live_surfaces.remove(&base);
            self.editable_composites.entry(base).and_modify(|(key, _)| key.clear());
        }
        self.follow_images();
        true
    }
}

impl LiveSurface {
    fn shows(&self, image: &str) -> bool {
        self.sources.ids().any(|id| image_key(id).is_some_and(|(own, _)| own == image))
    }

    /// The textures that hold `image`, made from the pixels of now.
    fn maps_of(&self, image: &str, making: &LiveMaking) -> Vec<LiveMap> {
        let is = |id: Option<&String>| id.and_then(|id| image_key(id)).is_some_and(|(own, _)| own == image);
        let pixels = |at: usize| self.sources.maps.get(at)?.as_ref().and_then(|id| image_pixels(id)).map(|(_, img)| img);
        let at = |i: usize| self.sources.maps.get(i).and_then(Option::as_ref);
        let mut out = Vec::new();
        if let Some(tint_mask) = self.separate_tint {
            let source = self.sources.ids().find(|id| image_key(id).is_some_and(|(own, _)| own == image));
            if let Some((generation, pixels)) = source.and_then(image_pixels) {
                out.push(LiveMap::Separate {
                    key: format!("{image}@{generation}"),
                    image: pixels,
                    color: is(self.sources.color.as_ref()),
                    normal: is(at(0)),
                    roughness: is(at(1)),
                    metalness: is(at(2)),
                    emissive: is(at(3)),
                    tint_mask,
                });
            }
            return out;
        }
        if is(self.sources.color.as_ref()) {
            if let Some((_, img)) = self.sources.color.as_ref().and_then(|id| image_pixels(id)) {
                out.push(LiveMap::Color(img.width, img.height, texture::mip_chain(img.width, img.height, &img.pixels)));
            }
        }
        if (0..3).any(|i| is(at(i))) {
            let maps: Vec<_> = (0..3).map(|i| pixels(i).map(Arc::new)).collect();
            let (w, h, packed) = (making.pack)(&maps);
            out.push(LiveMap::Packed(w, h, packed));
        }
        if (3..5).any(|i| is(at(i))) {
            let (mask, occlusion) = (pixels(3), pixels(4));
            let mask = match (mask, occlusion) {
                (Some(mask), None) if at(4).is_none() => mask,
                (mask, occlusion) => (making.mask)(mask.as_ref(), occlusion.as_ref()),
            };
            out.push(LiveMap::Mask(mask.width, mask.height, texture::data_mip_chain(mask.width, mask.height, &mask.pixels)));
        }
        out
    }
}
