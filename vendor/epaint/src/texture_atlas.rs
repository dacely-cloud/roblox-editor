use std::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use ecolor::Color32;
use emath::{Rect, remap_clamp};

use crate::{ColorImage, ImageDelta, TextOptions};

static ATLAS_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Rectu {
    /// inclusive
    min_x: usize,

    /// inclusive
    min_y: usize,

    /// exclusive
    max_x: usize,

    /// exclusive
    max_y: usize,
}

impl Rectu {
    const NOTHING: Self = Self {
        min_x: usize::MAX,
        min_y: usize::MAX,
        max_x: 0,
        max_y: 0,
    };
    const EVERYTHING: Self = Self {
        min_x: 0,
        min_y: 0,
        max_x: usize::MAX,
        max_y: usize::MAX,
    };
}

#[derive(Copy, Clone, Debug)]
struct PrerasterizedDisc {
    r: f32,
    uv: Rectu,
}

/// A pre-rasterized disc (filled circle), somewhere in the texture atlas.
#[derive(Copy, Clone, Debug)]
pub struct PreparedDisc {
    /// The radius of this disc in texels.
    pub r: f32,

    /// Width in texels.
    pub w: f32,

    /// Where in the texture atlas the disc is.
    /// Normalized in 0-1 range.
    pub uv: Rect,
}

/// Contains font data in an atlas, where each character occupied a small rectangle.
///
/// More characters can be added, possibly expanding the texture.
#[derive(Clone)]
pub struct TextureAtlas {
    /// Shared with the [`ImageDelta`] sent last, until the next letter is added.
    image: Arc<ColorImage>,

    /// What part of the image that is dirty
    dirty: Rectu,

    /// Used for when allocating new rectangles.
    cursor: (usize, usize),

    row_height: usize,

    /// Set when someone requested more space than was available.
    overflowed: bool,

    /// pre-rasterized discs of radii `2^i`, where `i` is the index.
    discs: Vec<PrerasterizedDisc>,

    /// Controls how to convert glyph coverage to alpha.
    options: TextOptions,

    /// Roblox editor: lay text out without rasterizing glyphs (see
    /// [`crate::text::Fonts::set_measure_only`]).
    pub(crate) measure_only: bool,

    /// Roblox editor: the height last uploaded, when the image has grown taller
    /// since (`take_delta` then sends a full image marked
    /// [`crate::ImageDelta::grown`], with `dirty` the texels that changed).
    grown_from: Option<usize>,

    /// Roblox editor: monotonic generation bumped whenever this atlas is created
    /// fresh or wraps around on overflow (invalidating cached glyph positions).
    generation: u64,

    /// Roblox editor: the full atlas this one took over from, for its letters.
    previous: Option<PreviousAtlas>,

    /// Roblox editor: passes begun since this atlas took over from a full one.
    passes: u32,

    /// Roblox editor: how much smaller than drawn letters are rasterized, 1 for
    /// not at all, because those in use did not fit otherwise.
    shrink: f32,
}

/// Roblox editor: a full atlas whose letters the next one still copies.
#[derive(Clone)]
struct PreviousAtlas {
    image: Arc<ColorImage>,
    generation: u64,
}

impl TextureAtlas {
    pub fn new(size: [usize; 2], options: TextOptions) -> Self {
        assert!(size[0] >= 1024, "Tiny texture atlas");
        let mut atlas = Self {
            image: Arc::new(ColorImage::filled(size, Color32::TRANSPARENT)),
            dirty: Rectu::EVERYTHING,
            cursor: (0, 0),
            row_height: 0,
            overflowed: false,
            measure_only: false,
            grown_from: None,
            generation: ATLAS_GENERATION.fetch_add(1, Ordering::Relaxed),
            discs: vec![], // will be filled in below
            options,
            previous: None,
            passes: 0,
            shrink: 1.0,
        };

        // Make the top left pixel fully white for `WHITE_UV`, i.e. painting something with solid color:
        let (pos, image) = atlas.allocate((1, 1));
        assert_eq!(
            pos,
            (0, 0),
            "Expected the first allocation to be at (0, 0), but was at {pos:?}"
        );
        image[pos] = Color32::WHITE;

        // Allocate a series of anti-aliased discs used to render small filled circles:
        // TODO(emilk): these circles can be packed A LOT better.
        // In fact, the whole texture atlas could be packed a lot better.
        // for r in [1, 2, 4, 8, 16, 32, 64] {
        //     let w = 2 * r + 3;
        //     let hw = w as i32 / 2;
        const LARGEST_CIRCLE_RADIUS: f32 = 8.0; // keep small so that the initial texture atlas is small
        for i in 0.. {
            let r = 2.0_f32.powf(i as f32 / 2.0 - 1.0);
            if r > LARGEST_CIRCLE_RADIUS {
                break;
            }
            let hw = (r + 0.5).ceil() as i32;
            let w = (2 * hw + 1) as usize;
            let ((x, y), image) = atlas.allocate((w, w));
            for dx in -hw..=hw {
                for dy in -hw..=hw {
                    let distance_to_center = ((dx * dx + dy * dy) as f32).sqrt();
                    let coverage =
                        remap_clamp(distance_to_center, (r - 0.5)..=(r + 0.5), 1.0..=0.0);
                    image[((x as i32 + hw + dx) as usize, (y as i32 + hw + dy) as usize)] = options
                        .color_transfer_function
                        .color_from_coverage(coverage);
                }
            }
            atlas.discs.push(PrerasterizedDisc {
                r,
                uv: Rectu {
                    min_x: x,
                    min_y: y,
                    max_x: x + w,
                    max_y: y + w,
                },
            });
        }

        atlas
    }

    pub fn options(&self) -> &TextOptions {
        &self.options
    }

    pub fn size(&self) -> [usize; 2] {
        self.image.size
    }

    /// Roblox editor: monotonic generation bumped on creation or overflow wrap-around.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Roblox editor: whether pixels or height changed since the last `take_delta`.
    #[inline]
    pub fn has_dirty(&self) -> bool {
        self.dirty != Rectu::NOTHING || self.grown_from.is_some()
    }

    /// Returns the locations and sizes of pre-rasterized discs (filled circles) in this atlas.
    pub fn prepared_discs(&self) -> Vec<PreparedDisc> {
        let size = self.size();
        let inv_w = 1.0 / size[0] as f32;
        let inv_h = 1.0 / size[1] as f32;
        self.discs
            .iter()
            .map(|disc| {
                let r = disc.r;
                let Rectu {
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                } = disc.uv;
                let w = max_x - min_x;
                let uv = Rect::from_min_max(
                    emath::pos2(min_x as f32 * inv_w, min_y as f32 * inv_h),
                    emath::pos2(max_x as f32 * inv_w, max_y as f32 * inv_h),
                );
                PreparedDisc { r, w: w as f32, uv }
            })
            .collect()
    }

    fn max_height(&self) -> usize {
        // the initial width is set to the max size
        self.image.height().max(self.image.width())
    }

    /// Maximum pixel height this atlas can hold without overflowing.
    #[inline]
    pub(crate) fn max_height_px(&self) -> usize {
        self.max_height()
    }

    /// Roblox editor: drops the rows below what is allocated (down to a
    /// power-of-two height of at least 32).
    pub(crate) fn shrink_to_used(&mut self) {
        let used = self.cursor.1 + self.row_height;
        let mut height = 32;
        while height <= used {
            height *= 2;
        }
        if height < self.image.height() {
            let image = Arc::make_mut(&mut self.image);
            image.size[1] = height;
            image.pixels.truncate(image.width() * height);
            image.pixels.shrink_to_fit();
            self.dirty = Rectu::EVERYTHING;
        }
    }

    /// When this get high, it might be time to clear and start over!
    pub fn fill_ratio(&self) -> f32 {
        if self.overflowed {
            1.0
        } else {
            (self.cursor.1 + self.row_height) as f32 / self.max_height() as f32
        }
    }

    /// The texture options suitable for a font texture
    #[inline]
    pub fn texture_options() -> crate::textures::TextureOptions {
        crate::textures::TextureOptions::LINEAR
    }

    /// The full font atlas image.
    #[inline]
    pub fn image(&self) -> &ColorImage {
        &self.image
    }

    /// Call to get the change to the image since last call.
    pub fn take_delta(&mut self) -> Option<ImageDelta> {
        let texture_options = Self::texture_options();

        let dirty = core::mem::replace(&mut self.dirty, Rectu::NOTHING);
        let grown_from = self.grown_from.take();
        if dirty == Rectu::EVERYTHING {
            Some(ImageDelta::full(Arc::clone(&self.image), texture_options))
        } else if let Some(old_height) = grown_from {
            let changed = if dirty == Rectu::NOTHING {
                [0; 4]
            } else {
                [dirty.min_x, dirty.min_y, dirty.max_x - dirty.min_x, dirty.max_y - dirty.min_y]
            };
            let mut delta = ImageDelta::full(Arc::clone(&self.image), texture_options);
            delta.grown = Some(crate::image::GrownAtlas { old_height, changed });
            Some(delta)
        } else if dirty == Rectu::NOTHING {
            None
        } else {
            let pos = [dirty.min_x, dirty.min_y];
            let size = [dirty.max_x - dirty.min_x, dirty.max_y - dirty.min_y];
            let region = self.image.region_by_pixels(pos, size);
            Some(ImageDelta::partial(pos, region, texture_options))
        }
    }

    /// Returns the coordinates of where the rect ended up,
    /// and invalidates the region.
    pub fn allocate(&mut self, (w, h): (usize, usize)) -> ((usize, usize), &mut ColorImage) {
        /// On some low-precision GPUs (my old iPad) characters get muddled up
        /// if we don't add some empty pixels between the characters.
        /// On modern high-precision GPUs this is not needed.
        const PADDING: usize = 1;

        assert!(
            w <= self.image.width(),
            "Tried to allocate a {} wide glyph in a {} wide texture atlas",
            w,
            self.image.width()
        );
        if self.cursor.0 + w > self.image.width() {
            // New row:
            self.cursor.0 = 0;
            self.cursor.1 += self.row_height + PADDING;
            self.row_height = 0;
        }

        self.row_height = self.row_height.max(h);

        let required_height = self.cursor.1 + self.row_height;

        if required_height > self.max_height() {
            // This is a bad place to be - we need to start reusing space :/

            log::warn!("epaint texture atlas overflowed!");

            self.row_height = h;
            let restart_y = self.image.height() / 3;
            let y = if restart_y + h <= self.max_height() {
                restart_y
            } else {
                0
            };
            self.cursor = (0, y);
            self.overflowed = true; // this will signal the user that we need to recreate the texture atlas next frame.
            self.generation = ATLAS_GENERATION.fetch_add(1, Ordering::Relaxed);
            let need = (y + h).min(self.max_height());
            resize_to_min_height(Arc::make_mut(&mut self.image), need);
            // Overflow reuses old atlas rows and bumps generation: upload the
            // full atlas image instead of a partial delta or grown-only copy.
            self.dirty = Rectu::EVERYTHING;
            self.grown_from = None;
        } else {
            let old_height = self.image.height();
            if required_height > old_height && resize_to_min_height(Arc::make_mut(&mut self.image), required_height) {
                // (Roblox editor: the rows above stay as they were; see `grown_from`)
                if self.dirty != Rectu::EVERYTHING {
                    self.grown_from.get_or_insert(old_height);
                }
            }
        }

        let pos = self.cursor;
        self.cursor.0 += w + PADDING;

        self.dirty.min_x = self.dirty.min_x.min(pos.0);
        self.dirty.min_y = self.dirty.min_y.min(pos.1);
        self.dirty.max_x = self.dirty.max_x.max(pos.0 + w);
        self.dirty.max_y = self.dirty.max_y.max(pos.1 + h);

        (pos, Arc::make_mut(&mut self.image))
    }

    /// Roblox editor: an empty atlas in place of this full one, which stays
    /// beside it for a few passes so that letters still in use are copied
    /// over instead of rasterized again ([`Self::copy_previous`]).
    ///
    /// Letters that filled an atlas as soon as it was new do not fit: the next
    /// one holds them smaller.
    pub(crate) fn start_over(&mut self, size: [usize; 2]) {
        let mut next = Self::new(size, self.options);
        next.measure_only = self.measure_only;
        if self.options.small_texture && self.previous.is_some() {
            next.shrink = (self.shrink * 0.7).max(0.1);
        }
        if !self.overflowed {
            next.previous = Some(PreviousAtlas {
                image: Arc::clone(&self.image),
                generation: self.generation,
            });
        }
        *self = next;
    }

    /// Roblox editor: a pass begins; lets go of the atlas before this one when
    /// everything on screen has been drawn from this one.
    pub(crate) fn begin_pass(&mut self) {
        const KEEP_PREVIOUS: u32 = 4;
        self.passes = self.passes.saturating_add(1);
        if self.passes > KEEP_PREVIOUS {
            self.previous = None;
        }
    }

    /// Roblox editor: copies a letter's texels over from the atlas before this
    /// one, given the generation and the place it had there.
    pub(crate) fn copy_previous(&mut self, generation: u64, min: [u16; 2], max: [u16; 2]) -> Option<[u16; 2]> {
        let previous = self.previous.as_ref().filter(|p| p.generation == generation)?;
        let from = Arc::clone(&previous.image);
        let [x0, y0] = min.map(usize::from);
        let (w, h) = (usize::from(max[0]) - x0, usize::from(max[1]) - y0);
        let ((x, y), image) = self.allocate((w, h));
        for row in 0..h {
            let (source, target) = ((y0 + row) * from.width() + x0, (y + row) * image.width() + x);
            image.pixels[target..target + w].copy_from_slice(&from.pixels[source..source + w]);
        }
        Some([x as u16, y as u16])
    }

    /// Roblox editor: the size in pixels to rasterize a letter at that is drawn
    /// `scale` pixels large, or `None` for just that size.
    ///
    /// A [`TextOptions::small_texture`] has a letter for every size drawn
    /// until it is half full. From then on nearly equal sizes share one, at
    /// most an eighth larger than drawn. In the last fifth, reached only in
    /// the pass before it starts over, letters are smaller than drawn, so that
    /// none is left out.
    pub(crate) fn raster_size(&self, scale: f32) -> Option<f32> {
        let fill = self.fill_ratio();
        if !self.options.small_texture || (fill <= 0.5 && self.shrink == 1.0) {
            return None;
        }
        /// Still readable, and so small that the last rows hold thousands.
        const SMALLEST: f32 = 8.0;
        let wanted = scale * self.shrink;
        let wanted = match fill {
            f if f <= 0.8 => wanted,
            f if f <= 0.9 => wanted * 0.5,
            f if f <= 0.95 => wanted * 0.25,
            _ => SMALLEST,
        };
        let wanted = wanted.max(SMALLEST).min(scale);
        let step = (wanted.log2().ceil() - 4.0).exp2().max(1.0);
        Some((wanted / step).ceil() * step)
    }
}

fn resize_to_min_height(image: &mut ColorImage, required_height: usize) -> bool {
    while required_height > image.height() {
        image.size[1] *= 2; // double the height
    }

    if image.width() * image.height() > image.pixels.len() {
        image
            .pixels
            .resize(image.width() * image.height(), Color32::TRANSPARENT);
        true
    } else {
        false
    }
}
