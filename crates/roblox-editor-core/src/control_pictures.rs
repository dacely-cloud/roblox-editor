//! The pictures Roblox's default player scripts name with `rbxasset://`, for
//! isolated players that have those scripts but no Studio files: thumbstick,
//! jump button, lock and tap markers. Each is drawn here from plain shapes at
//! the size and in the sprite rectangles the scripts cut out. No Studio
//! picture is embedded or copied. character_audio.rs holds the sounds.
use std::sync::{Arc, OnceLock};

const WHITE: f32 = 1.0;
const DARK: f32 = 0.04;
/// Opacity of the controls' plates, so the game stays visible beneath a thumb.
const PLATE: f32 = 0.5;

struct Picture {
    uri: &'static str,
    draw: fn() -> Canvas,
    bytes: OnceLock<Arc<Vec<u8>>>,
}

const fn picture(uri: &'static str, draw: fn() -> Canvas) -> Picture {
    Picture { uri, draw, bytes: OnceLock::new() }
}

static PICTURES: [Picture; 15] = [
    picture("rbxasset://textures/ui/Input/TouchControlsSheetV2.png", touch_sheet),
    picture("rbxasset://textures/ui/TouchControlsSheet.png", classic_sheet),
    picture("rbxasset://textures/ui/Input/JumpButtonRegular.png", || jump_picture(false)),
    picture("rbxasset://textures/ui/Input/JumpButtonPressed.png", || jump_picture(true)),
    picture("rbxasset://textures/ui/traildot.png", trail_dot),
    picture("rbxasset://textures/ui/waypoint.png", waypoint),
    picture("rbxasset://textures/Cursors/CrossMouseIcon.png", cross),
    picture("rbxasset://textures/Cursors/KeyboardMouse/ArrowFarCursor.png", mouse_arrow),
    picture("rbxasset://textures/Cursors/Gamepad/Pointer.png", pointer),
    picture("rbxasset://textures/Cursors/Gamepad/PointerOver.png", pointer_over),
    picture("rbxasset://textures/Cursors/DragDetector/HoverCursor.png", || drag_cursor(11.0)),
    picture("rbxasset://textures/Cursors/DragDetector/ActivatedCursor.png", || drag_cursor(8.5)),
    picture("rbxasset://textures/MouseLockedCursor.png", lock_cursor),
    picture("rbxasset://textures/ui/VR/edgeBlur.png", edge_blur),
    picture("rbxasset://textures/face.png", face),
];

/// The PNG for one of the paths above. Studio's own file is used where there is one.
pub(super) fn offline_picture(uri: &str) -> Option<Arc<Vec<u8>>> {
    let picture = PICTURES.iter().find(|p| uri.eq_ignore_ascii_case(p.uri))?;
    #[cfg(not(target_arch = "wasm32"))]
    if crate::assets::resolve(picture.uri, None).is_some_and(|p| p.is_file()) {
        return None;
    }
    Some(picture.bytes.get_or_init(|| Arc::new((picture.draw)().png())).clone())
}

/// Grey level and opacity per pixel. Shapes are signed distances in pixels,
/// negative inside, and replace what lies under them.
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<[f32; 2]>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![[0.0; 2]; (width * height) as usize] }
    }

    /// Set grey and opacity from (x, y) at each pixel's centre.
    fn shade(&mut self, colour: impl Fn(f32, f32) -> [f32; 2]) {
        for (i, pixel) in self.pixels.iter_mut().enumerate() {
            let i = i as u32;
            *pixel = colour((i % self.width) as f32 + 0.5, (i / self.width) as f32 + 0.5);
        }
    }

    fn fill(&mut self, grey: f32, alpha: f32, shape: impl Fn(f32, f32) -> f32) {
        for (i, [g, a]) in self.pixels.iter_mut().enumerate() {
            let i = i as u32;
            let cover = 0.5 - shape((i % self.width) as f32 + 0.5, (i / self.width) as f32 + 0.5);
            let cover = cover.clamp(0.0, 1.0);
            let mixed = *a * (1.0 - cover) + alpha * cover;
            if mixed > 0.0 {
                *g = (*g * *a * (1.0 - cover) + grey * alpha * cover) / mixed;
            }
            *a = mixed;
        }
    }

    fn png(&self) -> Vec<u8> {
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let raw = self.pixels.iter().flat_map(|&[g, a]| [level(g), level(g), level(g), level(a)]).collect();
        let image = image::RgbaImage::from_raw(self.width, self.height, raw).expect("four bytes per pixel");
        let mut file = std::io::Cursor::new(Vec::new());
        image.write_to(&mut file, image::ImageFormat::Png).expect("PNG in memory");
        file.into_inner()
    }
}

fn disc(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| (x - cx).hypot(y - cy) - r
}

fn ring(cx: f32, cy: f32, r: f32, width: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| ((x - cx).hypot(y - cy) - r).abs() - width / 2.0
}

fn block(x0: f32, y0: f32, x1: f32, y1: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| (x0 - x).max(x - x1).max(y0 - y).max(y - y1)
}

/// An upward arrow with a line beneath it, `s` pixels from its middle to its tip.
fn arrow(cx: f32, cy: f32, s: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let (dx, y) = ((x - cx).abs(), y - cy);
        let slope = (dx - y - s) * std::f32::consts::FRAC_1_SQRT_2;
        let head = slope.max(y - 0.05 * s);
        let stem = block(-0.36 * s, 0.0, 0.36 * s, 0.6 * s)(dx, y);
        let line = block(-0.36 * s, 0.74 * s, 0.36 * s, 0.9 * s)(dx, y);
        head.min(stem).min(line)
    }
}

/// One jump button in the square of side `size` at (left, top).
fn jump(canvas: &mut Canvas, left: f32, top: f32, size: f32, pressed: bool) {
    let r = size / 2.0;
    let (cx, cy) = (left + r, top + r);
    let (plate, mark) = if pressed { (WHITE, DARK) } else { (DARK, WHITE) };
    canvas.fill(plate, PLATE, disc(cx, cy, r));
    canvas.fill(mark, PLATE, ring(cx, cy, r * 0.93, r * 0.05));
    canvas.fill(mark, PLATE, arrow(cx, cy, r * 0.42));
}

/// DynamicThumbstick cuts (1, 1, 144, 144) for all its discs, TouchJump cuts
/// (1, 146, 144, 144) and, held, (146, 146, 144, 144).
fn touch_sheet() -> Canvas {
    let mut sheet = Canvas::new(512, 512);
    sheet.fill(WHITE, PLATE, disc(73.0, 73.0, 72.0));
    sheet.fill(0.0, PLATE / 2.0, ring(73.0, 73.0, 65.5, 3.0));
    jump(&mut sheet, 1.0, 146.0, 144.0, false);
    jump(&mut sheet, 146.0, 146.0, 144.0, true);
    sheet
}

/// ClassicThumbstick cuts its ring at (0, 0, 220, 220) and its knob at
/// (220, 0, 111, 111). Games' own jump buttons use the sheet's jump button at
/// (0, 222, 174, 174) and, held, (176, 222, 174, 174).
fn classic_sheet() -> Canvas {
    let mut sheet = Canvas::new(512, 512);
    sheet.fill(DARK, PLATE / 2.0, disc(110.0, 110.0, 109.0));
    sheet.fill(0.75, 0.9, ring(110.0, 110.0, 103.0, 12.0));
    sheet.fill(0.55, 0.9, disc(275.5, 55.5, 54.5));
    sheet.fill(0.8, 0.9, disc(275.5, 55.5, 46.0));
    jump(&mut sheet, 0.0, 222.0, 174.0, false);
    jump(&mut sheet, 176.0, 222.0, 174.0, true);
    sheet
}

fn jump_picture(pressed: bool) -> Canvas {
    let mut canvas = Canvas::new(120, 120);
    jump(&mut canvas, 0.0, 0.0, 120.0, pressed);
    canvas
}

/// Black that fades out over `reach` pixels around a shape.
fn glow(canvas: &mut Canvas, reach: f32, shape: &impl Fn(f32, f32) -> f32) {
    canvas.shade(|x, y| [0.0, 0.3 * (1.0 - shape(x, y).max(0.0) / reach).clamp(0.0, 1.0).powi(2)]);
}

/// Click-to-move draws a row of these on the ground.
fn trail_dot() -> Canvas {
    let mut canvas = Canvas::new(246, 246);
    let dot = disc(123.0, 123.0, 75.0);
    glow(&mut canvas, 48.0, &dot);
    canvas.fill(WHITE, 0.7, dot);
    canvas
}

/// A pin that stands near the picture's lower edge, where click-to-move ends.
fn waypoint() -> Canvas {
    let mut canvas = Canvas::new(263, 311);
    let (cx, cy, r, tip) = (131.5, 130.0, 101.0, 283.0);
    // Straight sides from the tip touch the round head.
    let sin = r / (tip - cy);
    let cos = (1.0f32 - sin * sin).sqrt();
    let pin = move |x: f32, y: f32| {
        let (dx, dy): (f32, f32) = ((x - cx).abs(), y - cy);
        if dy * cos > dx * sin { dx * cos + dy * sin - r } else { dx.hypot(dy) - r }
    };
    glow(&mut canvas, 28.0, &pin);
    canvas.fill(0.92, 0.7, pin);
    canvas
}

/// The faint cross at the pointer while the camera follows a held mouse button.
fn cross() -> Canvas {
    let mut canvas = Canvas::new(64, 64);
    canvas.fill(WHITE, 0.35, |x, y| block(25.0, 31.0, 39.0, 33.0)(x, y).min(block(31.0, 25.0, 33.0, 39.0)(x, y)));
    canvas
}

fn pointer() -> Canvas {
    let mut canvas = Canvas::new(14, 14);
    canvas.fill(0.0, 0.5, disc(7.0, 7.0, 7.0));
    canvas.fill(WHITE, 1.0, disc(7.0, 7.0, 5.0));
    canvas
}

/// The mouse's arrow. Icons lie with their middle on the mouse, so its tip is there.
fn mouse_arrow() -> Canvas {
    let inside = |x: f32, y: f32| {
        let (x, y) = (x - 32.0, y - 32.0);
        let slope = std::f32::consts::FRAC_1_SQRT_2;
        let head = (-x).max((x - y) * slope).max((y + 0.42 * x - 17.0) * 0.92);
        let stem = ((x - 0.45 * y).abs() * 0.91 - 2.0).max(8.0 - y).max(y - 22.0);
        head.min(stem)
    };
    let mut canvas = Canvas::new(64, 64);
    canvas.fill(0.0, 0.9, |x, y| inside(x, y) - 1.4);
    canvas.fill(WHITE, 1.0, inside);
    canvas
}

/// The pad's dot over something it can click: the dot in a ring.
fn pointer_over() -> Canvas {
    let mut canvas = Canvas::new(24, 24);
    canvas.fill(0.0, 0.5, disc(12.0, 12.0, 12.0));
    canvas.fill(WHITE, 1.0, ring(12.0, 12.0, 9.5, 2.0));
    canvas.fill(WHITE, 1.0, disc(12.0, 12.0, 5.0));
    canvas
}

/// Arrows to the four sides, white with a dark edge; `reach` pixels from the
/// middle to each tip.
fn drag_cursor(reach: f32) -> Canvas {
    let mut canvas = Canvas::new(25, 25);
    let arrows = |x: f32, y: f32| {
        let (dx, dy) = ((x - 12.5).abs(), (y - 12.5).abs());
        let (along, across) = (dx.max(dy), dx.min(dy));
        let head = ((along + across - reach) * std::f32::consts::FRAC_1_SQRT_2).max(reach - 4.0 - along);
        let stem = (across - 1.0).max(along - reach + 3.0);
        head.min(stem)
    };
    canvas.fill(DARK, 1.0, |x, y| arrows(x, y) - 1.2);
    canvas.fill(WHITE, 1.0, arrows);
    canvas
}

/// Shift lock's sight: a ring with four marks, light with a dark edge.
fn lock_cursor() -> Canvas {
    let sight = |x: f32, y: f32| {
        let (dx, dy) = ((x - 16.0).abs(), (y - 16.0).abs());
        let (near, far) = (dx.min(dy), dx.max(dy));
        ring(16.0, 16.0, 10.5, 2.0)(x, y).min((near - 1.0).max(10.5 - far).max(far - 14.5))
    };
    let mut canvas = Canvas::new(32, 32);
    canvas.fill(0.0, 0.6, |x, y| sight(x, y) - 1.2);
    canvas.fill(WHITE, 0.8, sight);
    canvas
}

/// Comfort vignette: clear in the middle, black towards the edges.
fn edge_blur() -> Canvas {
    let mut canvas = Canvas::new(512, 512);
    canvas.shade(|x, y| {
        let t = (((x - 256.0).hypot(y - 256.0) - 90.0) / 70.0).clamp(0.0, 1.0);
        [0.0, t * t * (3.0 - 2.0 * t)]
    });
    canvas
}

/// The classic character's friendly face: two eyes and a smile.
fn face() -> Canvas {
    let mut canvas = Canvas::new(256, 256);
    canvas.fill(0.0, 1.0, |x, y| {
        let eye = ((x - 128.0).abs() - 34.0).hypot((y - 104.0) * 0.6) - 11.0;
        let smile = ring(128.0, 112.0, 60.0, 8.0)(x, y).max(146.0 - y);
        eye.min(smile)
    });
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(name: &str) -> image::RgbaImage {
        let p = PICTURES.iter().find(|p| p.uri.ends_with(name)).unwrap();
        image::load_from_memory(&(p.draw)().png()).unwrap().to_rgba8()
    }

    /// Every rectangle the stock scripts cut out holds a control that can be
    /// seen, and nothing of its neighbour.
    #[test]
    fn sprite_rectangles_hold_whole_controls() {
        for (name, rects) in [
            ("/Input/TouchControlsSheetV2.png", &[(1, 1, 144), (1, 146, 144), (146, 146, 144)][..]),
            ("/ui/TouchControlsSheet.png", &[(0, 0, 220), (220, 0, 111), (0, 222, 174), (176, 222, 174)]),
            ("JumpButtonRegular.png", &[(0, 0, 120)]),
            ("JumpButtonPressed.png", &[(0, 0, 120)]),
        ] {
            let sheet = decoded(name);
            for &(left, top, size) in rects {
                let alpha = |x: u32, y: u32| sheet.get_pixel(left + x, top + y)[3];
                let half = size / 2;
                assert!(alpha(half, half) > 50, "{name} {left},{top}: middle");
                for (x, y) in [(half, 6), (half, size - 7), (6, half), (size - 7, half)] {
                    assert!(alpha(x, y) > 50, "{name} {left},{top}: rim at {x},{y}");
                }
                for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                    assert_eq!(alpha(x, y), 0, "{name} {left},{top}: corner {x},{y}");
                }
            }
        }
        // A held button looks different from a free one.
        let sheet = decoded("TouchControlsSheetV2.png");
        assert!(sheet.get_pixel(40, 218)[0] < 60 && sheet.get_pixel(185, 218)[0] > 200);
    }

    #[test]
    fn the_arrow_points_at_the_mouse() {
        let arrow = decoded("ArrowFarCursor.png");
        assert!(arrow.get_pixel(33, 35)[3] > 200, "the tip");
        assert_eq!((arrow.get_pixel(28, 28)[3], arrow.get_pixel(32, 27)[3], arrow.get_pixel(26, 40)[3]), (0, 0, 0));
        let drawn = arrow.pixels().filter(|p| p[3] > 128).count();
        assert!((120..500).contains(&drawn), "{drawn}");
    }

    #[test]
    fn every_picture_decodes_and_shows_something() {
        for p in &PICTURES {
            let image = image::load_from_memory(&(p.draw)().png()).unwrap().to_rgba8();
            assert!(image.pixels().any(|p| p[3] > 80), "{}", p.uri);
        }
    }
}
