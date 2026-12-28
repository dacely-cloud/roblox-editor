//! A map that a script redraws goes into the texture that is there, once for
//! each image and one image a frame. This is a test program of its own, since
//! the store of EditableImages belongs to the process.
use glam::Vec3;
use rbx_dom_weak::types::Ref;
use roblox_editor_core::{
    assets::{AssetStore, Composite, Composed, LiveMaking, LiveMap, TextureCache},
    editable_source::{self, EditableSource, IMG_PREFIX},
    texture::Rgba,
    vertex::Vertex,
};
use std::sync::{Arc, Mutex};

/// Images by their number: generation, whether the renderer follows, and the
/// value of every byte.
struct Images(Mutex<Vec<(u64, bool, u8)>>);

static IMAGES: Images = Images(Mutex::new(Vec::new()));

impl Images {
    fn at(id: &str) -> Option<usize> {
        editable_source::image_key(id)?.0.strip_prefix(IMG_PREFIX)?.parse().ok()
    }

    fn write(&self, image: usize, value: u8) {
        let mut all = self.0.lock().unwrap();
        all[image].0 += 1;
        all[image].2 = value;
    }

    fn uri(&self, image: usize) -> String {
        format!("{IMG_PREFIX}{image}@{}", self.0.lock().unwrap()[image].0)
    }
}

impl EditableSource for Images {
    fn content_uri(&self, _: Ref, _: Option<(Ref, &str)>) -> Option<String> {
        None
    }
    fn image_pixels(&self, id: &str) -> Option<(u64, Rgba)> {
        let (made, _, value) = *self.0.lock().unwrap().get(Self::at(id)?)?;
        Some((made, Rgba { width: 2, height: 2, pixels: vec![value; 16] }))
    }
    fn image_generation(&self, id: &str) -> Option<u64> {
        self.0.lock().unwrap().get(Self::at(id)?).map(|image| image.0)
    }
    fn follow_image(&self, id: &str, followed: bool) {
        if let Some(at) = Self::at(id) {
            self.0.lock().unwrap()[at].1 = followed;
        }
    }
    fn is_live(&self, _: &str) -> bool {
        false
    }
    fn live_build(&self, _: &str) -> Option<(Vec<Vertex>, Vec3, Vec3)> {
        None
    }
    fn live_bounds(&self, _: &str) -> Option<(Vec3, Vec3)> {
        None
    }
}

/// The slot, the map and the first byte of everything written in one frame.
fn frame(textures: &mut TextureCache) -> Vec<(u32, &'static str, u8)> {
    let mut written = Vec::new();
    let pack = |maps: &[Option<Arc<Rgba>>]| (2, 2, maps.iter().flatten().next().map_or(vec![0; 16], |map| map.pixels.clone()));
    let mask = |mask: Option<&Rgba>, _: Option<&Rgba>| mask.cloned().unwrap();
    textures.refresh_live(&LiveMaking { pack: &pack, mask: &mask }, &mut |slot, map| {
        written.push(match map {
            LiveMap::Color(_, _, pixels) => (slot, "color", pixels[0]),
            LiveMap::Packed(_, _, pixels) => (slot, "packed", pixels[0]),
            LiveMap::Mask(_, _, pixels) => (slot, "mask", pixels[0]),
            LiveMap::Separate { key, image, color, normal, roughness, metalness, emissive, tint_mask } => {
                assert_eq!(key, IMAGES.uri(2));
                assert!(normal && emissive && !roughness && !color && !metalness && !tint_mask);
                (slot, "separate", image.pixels[0])
            }
        });
        true
    });
    written.sort_unstable();
    written
}

fn surface(textures: &mut TextureCache, name: &str, color: &str, maps: &[Option<String>], slot: u32) -> String {
    let key = format!("{name}|{color}|{maps:?}");
    textures.follow_surface(&key, Some(color), maps);
    let made = textures.composite(
        &key,
        &[],
        || Some(Composite::new(Rgba { width: 2, height: 2, pixels: vec![0; 16] })),
        &mut |_, _| slot,
    );
    assert!(matches!(made, Composed::Ready(at) if at == slot));
    key
}

#[test]
fn a_redrawn_map_is_written_in_place_one_image_a_frame() {
    *IMAGES.0.lock().unwrap() = vec![(1, false, 0); 3];
    editable_source::install(&IMAGES);
    let mut textures = TextureCache::default();
    let mask = |image| vec![None, None, None, Some(IMAGES.uri(image))];

    // A newly created color map and emissive mask must be usable by the
    // first draw, even before the decoder has handed out its first turn.
    let (color, glow) = (IMAGES.uri(0), IMAGES.uri(1));
    let mut store = AssetStore::default();
    let mut wait = Vec::new();
    let key = format!("emissive|{color}|{glow}");
    assert!(textures.gather(&key, &[&color, &glow], 2, None, &mut store, &mut wait));
    assert!(wait.is_empty());
    assert_eq!(textures.fetch_pixels(&color, None, &mut store).unwrap().pixels[3], 0);
    assert!(textures.fetch_pixels(&glow, None, &mut store).is_some());

    let first = surface(&mut textures, "a", &IMAGES.uri(0), &mask(1), 4);
    surface(&mut textures, "b", &IMAGES.uri(0), &[], 5);
    assert_eq!(IMAGES.0.lock().unwrap().iter().map(|image| image.1).collect::<Vec<_>>(), [true, true, false]);
    assert!(frame(&mut textures).is_empty(), "nothing was drawn again");

    IMAGES.write(0, 7);
    IMAGES.write(1, 9);
    let (one, two) = (frame(&mut textures), frame(&mut textures));
    assert_eq!(one, [(4, "color", 7), (5, "color", 7)], "both that show the image, and only its texture");
    assert_eq!(two, [(4, "mask", 9)], "the next image has the next frame");
    assert!(frame(&mut textures).is_empty());

    // Drawn in every frame, neither keeps the other waiting, and the surface
    // stays the one it is under the names that its images have by now.
    let mut turns = Vec::new();
    for value in 10..14 {
        IMAGES.write(0, value);
        IMAGES.write(1, value);
        turns.push(frame(&mut textures).len());
    }
    turns.sort_unstable();
    assert_eq!(turns, [1, 1, 2, 2]);
    let now = format!("a|{}|{:?}", IMAGES.uri(0), mask(1));
    assert_ne!(first, now);
    assert_eq!(textures.composite_index(&now), Some(4));

    // A map of the cloud beside a drawn one in the same texture: made anew as before.
    let mixed = vec![Some(IMAGES.uri(2)), Some("rbxassetid://1".to_string())];
    surface(&mut textures, "c", "rbxassetid://2", &mixed, 6);
    assert!(!IMAGES.0.lock().unwrap()[2].1);

    // With native bindings the two references update together and the asset
    // alongside them does not need to be fetched again.
    let mut separate = TextureCache::default();
    let mut maps = mixed;
    maps.extend([None, Some(IMAGES.uri(2))]);
    let key = surface(&mut separate, "d", "rbxassetid://2", &maps, 7);
    separate.follow_separate_surface(&key, Some("rbxassetid://2"), &maps, false);
    assert!(IMAGES.0.lock().unwrap()[2].1);
    IMAGES.write(2, 27);
    assert_eq!(frame(&mut separate), [(7, "separate", 27)]);
    assert!(frame(&mut separate).is_empty());
}
