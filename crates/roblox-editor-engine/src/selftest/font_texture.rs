//! The font texture: letters that share texels, and one that starts over.

use std::sync::Arc;

use egui::epaint::text::{Fonts, Glyph, TextOptions};
use egui::{Color32, FontDefinitions, FontId, Galley};

/// One pass that lays `text` out at every one of `sizes`.
fn pass(fonts: &mut Fonts, options: TextOptions, text: &str, sizes: impl Iterator<Item = f32>) -> Vec<Arc<Galley>> {
    fonts.begin_pass(options);
    let mut view = fonts.with_pixels_per_point(1.0);
    sizes.map(|size| view.layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE)).collect()
}

fn letters(galleys: &[Arc<Galley>]) -> impl Iterator<Item = &Glyph> {
    galleys.iter().flat_map(|g| &g.rows).flat_map(|r| &r.row.glyphs).filter(|g| g.chr != ' ')
}

#[test]
fn letters_that_do_not_fit_are_drawn_from_smaller_ones() {
    let small = TextOptions { max_texture_side: 1024, small_texture: true, ..Default::default() };
    let large = TextOptions { max_texture_side: 8192, ..Default::default() };
    let text = "Goblin Lv.0123456789 Dark Knight";
    let sizes = || (0..40).map(|i| 20.0 + i as f32 * 3.0);
    let mut fonts = Fonts::new(small, FontDefinitions::default());
    let expected = pass(&mut Fonts::new(large, FontDefinitions::default()), large, text, sizes());
    for round in 0..12 {
        let generation = fonts.font_atlas_generation();
        let galleys = pass(&mut fonts, small, text, sizes());
        assert!(round < 8 || generation == fonts.font_atlas_generation(), "still starting over in pass {round}");
        assert!(fonts.font_atlas_fill_ratio() < 1.0, "the texture ran over in pass {round}");
        let image = fonts.image();
        assert!(image.width() <= 1024 && image.height() <= 1024);
        for (drawn, exact) in letters(&galleys).zip(letters(&expected)) {
            let (d, e) = (drawn.uv_rect, exact.uv_rect);
            assert_eq!(drawn.pos, exact.pos);
            let any = (d.min[1]..d.max[1])
                .flat_map(|y| (d.min[0]..d.max[0]).map(move |x| (x, y)))
                .any(|(x, y)| image[(usize::from(x), usize::from(y))].a() > 100);
            assert!(any, "{:?} is empty in pass {round}", drawn.chr);
            // (texels of the smaller letter, as large as they are drawn)
            let texel = (d.size.x / f32::from(d.max[0] - d.min[0])).max(1.0);
            let off = (d.offset + d.remainder + d.size * 0.5) - (e.offset + e.size * 0.5);
            assert!(off.length() <= 2.0 * texel, "{:?} is {off:?} off in pass {round}", drawn.chr);
        }
    }
}

#[test]
fn a_text_that_keeps_changing_its_size_does_not_fill_a_small_texture() {
    let options = TextOptions { max_texture_side: 4096, small_texture: true, ..Default::default() };
    let mut fonts = Fonts::new(options, FontDefinitions::default());
    let generation = fonts.font_atlas_generation();
    for i in 0..3000 {
        let size = 12.0 + (i as f32 * 0.37) % 88.0;
        pass(&mut fonts, options, "Goblin Lv.0123456789 Dark Knight", std::iter::once(size));
    }
    assert_eq!(generation, fonts.font_atlas_generation(), "filled up to {}", fonts.font_atlas_fill_ratio());
}

#[test]
fn a_new_texture_takes_the_letters_in_use_over_unchanged() {
    let options = TextOptions { max_texture_side: 1024, ..Default::default() };
    let mut fonts = Fonts::new(options, FontDefinitions::default());
    let texels = |fonts: &Fonts, galleys: &[Arc<Galley>]| -> Vec<_> {
        let image = fonts.image();
        letters(galleys)
            .map(|g| {
                let [min, max] = [g.uv_rect.min, g.uv_rect.max].map(|p| p.map(usize::from));
                (g.uv_rect.offset, g.uv_rect.size, image.region_by_pixels(min, [max[0] - min[0], max[1] - min[1]]))
            })
            .collect()
    };
    let kept = || [14.0, 23.0, 40.0].into_iter();
    let first = pass(&mut fonts, options, "Goblin Lv.17", kept());
    let before = texels(&fonts, &first);
    let generation = fonts.font_atlas_generation();
    let mut size = 41.0;
    while !fonts.atlas_needs_recreate() {
        pass(&mut fonts, options, "Goblin Lv.17", kept().chain([size]));
        size += 1.0;
    }
    let after = pass(&mut fonts, options, "Goblin Lv.17", kept());
    assert_ne!(generation, fonts.font_atlas_generation());
    assert!(before == texels(&fonts, &after));
    assert!(fonts.font_atlas_fill_ratio() < 0.2);
}
