//! Pictures as the graphics card keeps them: every level in 4x4 blocks, a
//! quarter (BC5, BC7) or an eighth (BC1, BC4) of what RGBA8 takes. Only for
//! drawing: what a place holds and what is exported stays as it is.
//!
//! Blocks need `wgpu::Features::TEXTURE_COMPRESSION_BC`, which many phones
//! lack; whoever uploads asks the device and keeps RGBA8 there.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use texture_compressor::{encode_into, Effort, ImageView, Settings};

/// What a picture is read for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// sRGB colour with straight alpha.
    Colour,
    /// Two channels of a data picture, the first as red and the second as green.
    /// A normal's x and y: the shader makes z from them (`mat_normal`).
    Pair([usize; 2]),
    /// One channel of a data picture, as red.
    One(usize),
}

/// How a block is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
    Bc7,
}

impl Format {
    /// Bytes of a 4x4 block.
    pub fn block_bytes(self) -> usize {
        match self {
            Format::Bc1 | Format::Bc4 => 8,
            Format::Bc3 | Format::Bc5 | Format::Bc7 => 16,
        }
    }

    /// Bytes of one level, its sides rounded up to whole blocks.
    pub fn level_bytes(self, width: u32, height: u32) -> usize {
        width.div_ceil(4) as usize * height.div_ceil(4) as usize * self.block_bytes()
    }

    /// Bytes of a picture with all its levels.
    pub fn chain_bytes(self, width: u32, height: u32) -> usize {
        let levels = u32::BITS - width.max(height).leading_zeros();
        (0..levels).map(|level| self.level_bytes((width >> level).max(1), (height >> level).max(1))).sum()
    }

    fn holds(self, r#use: Use) -> bool {
        match r#use {
            Use::Colour => matches!(self, Format::Bc1 | Format::Bc3 | Format::Bc7),
            Use::Pair(_) => self == Format::Bc5,
            Use::One(_) => self == Format::Bc4,
        }
    }

    /// The quick setting for what is large. A small level has much in every block
    /// and little to pack, so it gets more care.
    fn settings(self, width: u32, height: u32) -> Settings {
        let format = match self {
            Format::Bc1 => texture_compressor::Format::Bc1,
            Format::Bc3 => texture_compressor::Format::Bc3,
            Format::Bc4 => texture_compressor::Format::Bc4,
            Format::Bc5 => texture_compressor::Format::Bc5,
            Format::Bc7 => texture_compressor::Format::Bc7,
        };
        Settings::new(format, if width.max(height) > SMALL { Effort::Fast } else { Effort::Balanced })
    }
}

/// A picture with all of its levels, the largest first, without gaps: the order
/// of wgpu's `TextureDataOrder::LayerMajor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocks {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub format: Format,
    pub bytes: Vec<u8>,
}

/// Packs a picture. `chain` is its RGBA8 followed by every halved level down to
/// 1x1 (`texture::mip_chain`, `texture::data_mip_chain`). The bytes are the same
/// for any number of `threads`. Sides that are no multiple of 4 are refused, for
/// no graphics card takes them.
pub fn pack(width: u32, height: u32, chain: &[u8], r#use: Use, threads: usize) -> Result<Blocks, String> {
    let format = match r#use {
        Use::Colour => Format::Bc7,
        Use::Pair(_) => Format::Bc5,
        Use::One(_) => Format::Bc4,
    };
    let sizes = sizes(width, height)?;
    let bytes = packed(&sizes, chain, Vec::new(), format, r#use, threads)?;
    Ok(Blocks { width, height, levels: sizes.len() as u32, format, bytes })
}

/// Packs the levels under one that is in blocks already, in its format. `top`
/// goes along as it is, `below` is the RGBA8 of every level under it.
pub fn repack(width: u32, height: u32, top: &[u8], top_format: Format, below: &[u8], r#use: Use, threads: usize) -> Result<Blocks, String> {
    if !top_format.holds(r#use) {
        return Err(format!("{top_format:?} blocks are not for {:?}", r#use));
    }
    let sizes = sizes(width, height)?;
    if top.len() != top_format.level_bytes(width, height) {
        return Err(format!("{} bytes of {top_format:?} blocks for {width}x{height}", top.len()));
    }
    let bytes = packed(&sizes[1..], below, top.to_vec(), top_format, r#use, threads)?;
    Ok(Blocks { width, height, levels: sizes.len() as u32, format: top_format, bytes })
}

/// A colour picture that is drawn at sides that [`whole`] allows, as BC7. `chain`
/// is that of [`pack`]. `bc1` holds the blocks its first level was unpacked from:
/// they are written over as they are, so that nothing is lost and nothing searched.
pub fn colour(width: u32, height: u32, chain: &[u8], bc1: Option<&[u8]>, threads: usize) -> Result<Blocks, String> {
    let Some(bc1) = bc1 else { return pack(width, height, chain, Use::Colour, threads) };
    let below = chain.get(width as usize * height as usize * 4..).ok_or("a picture without its smaller levels")?;
    repack(width, height, &bc7_of_bc1(bc1)?, Format::Bc7, below, Use::Colour, threads)
}

/// Whether a picture has whole blocks however often it is halved down to one block.
pub fn whole(width: u32, height: u32) -> bool {
    width.is_power_of_two() && height.is_power_of_two() && width.min(height) >= 4
}

/// BC1 blocks as BC7 blocks of mode 5, which has the same four steps between two
/// colours: no channel moves by more than 2. A block of three colours has a step
/// that mode 5 lacks and is packed from its texels.
fn bc7_of_bc1(bc1: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = vec![0; bc1.len() * 2];
    let settings = Settings::new(texture_compressor::Format::Bc7, Effort::Balanced);
    for (block, room) in bc1.chunks_exact(8).zip(out.chunks_exact_mut(16)) {
        let ends = [u16::from_le_bytes([block[0], block[1]]), u16::from_le_bytes([block[2], block[3]])];
        let picks = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
        // (a pick of two or three has its upper bit set)
        if ends[0] <= ends[1] && picks & 0xAAAA_AAAA != 0 {
            let mut texels = [[0; 4]; 16];
            crate::texture::decode_bc1_color(block, &mut texels, true);
            let packed = ImageView::rgba8(texels.as_flattened(), 4, 4, 16).and_then(|view| encode_into(view, &settings, room));
            packed.map_err(|_| "a BC1 block could not be written as BC7")?;
        } else {
            room.copy_from_slice(&mode_5(ends.map(crate::texture::rgb565), picks).to_le_bytes());
        }
    }
    Ok(out)
}

/// An opaque BC7 block of mode 5: `picks` has two bits a texel in BC1's order,
/// which names both ends before the two steps between them.
fn mode_5(ends: [[u8; 3]; 2], picks: u32) -> u128 {
    /// The seven bits that a card widens to the value nearest to `v`.
    fn seven(v: u8) -> u8 {
        let wide = |s: u8| (s << 1) | (s >> 6);
        let low = v >> 1;
        [low, low.saturating_sub(1)].into_iter().min_by_key(|&s| wide(s).abs_diff(v)).unwrap_or(low)
    }
    let step = |texel: usize| [0, 3, 1, 2][(picks >> (2 * texel)) as usize & 3];
    // The upper bit of the first texel's step isn't stored: it has to be 0.
    let turned = step(0) >= 2;
    let (first, second) = if turned { (ends[1], ends[0]) } else { (ends[0], ends[1]) };
    let (mut block, mut at) = (0u128, 0);
    let mut put = |value: u128, bits: u32| {
        block |= value << at;
        at += bits;
    };
    put(1 << 5, 6);
    put(0, 2);
    for channel in 0..3 {
        put(seven(first[channel]).into(), 7);
        put(seven(second[channel]).into(), 7);
    }
    put(0xFFFF, 16);
    for texel in 0..16 {
        let step = if turned { 3 - step(texel) } else { step(texel) };
        put(step, if texel == 0 { 1 } else { 2 });
    }
    block
}

/// Two BC4 pictures of one size as one BC5 picture.
pub fn side_by_side(red: &[u8], green: &[u8]) -> Vec<u8> {
    debug_assert_eq!(red.len(), green.len());
    red.chunks_exact(8).zip(green.chunks_exact(8)).flat_map(|(red, green)| [red, green]).flatten().copied().collect()
}

/// The sides of every level, the largest first.
fn sizes(width: u32, height: u32) -> Result<Vec<(u32, u32)>, String> {
    if width == 0 || height == 0 || width % 4 != 0 || height % 4 != 0 {
        return Err(format!("a picture of {width}x{height} has no whole 4x4 blocks"));
    }
    let levels = 32 - width.max(height).leading_zeros();
    Ok((0..levels).map(|level| ((width >> level).max(1), (height >> level).max(1))).collect())
}

/// Levels up to this side are packed with more care.
const SMALL: u32 = 128;

/// Rows of texels that one thread packs at a time: whole blocks, few enough that
/// all threads end together.
const STRIP: usize = 64;

/// Some rows of one level and where their blocks go.
struct Strip<'a> {
    rgba: &'a [u8],
    width: u32,
    height: u32,
    settings: Settings,
    out: &'a mut [u8],
}

/// `out` with the blocks of the levels `sizes` of `chain` after it.
fn packed(sizes: &[(u32, u32)], chain: &[u8], mut out: Vec<u8>, format: Format, r#use: Use, threads: usize) -> Result<Vec<u8>, String> {
    let texels: usize = sizes.iter().map(|&(w, h)| w as usize * h as usize).sum();
    if chain.len() != texels * 4 {
        return Err(format!("{} bytes for levels of {}", chain.len(), texels * 4));
    }
    let last = match r#use {
        Use::Colour => 3,
        Use::Pair([red, green]) => red.max(green),
        Use::One(red) => red,
    };
    if last > 3 {
        return Err(format!("RGBA8 has no channel {last}"));
    }
    let start = out.len();
    let blocks: usize = sizes.iter().map(|&(w, h)| format.level_bytes(w, h)).sum();
    out.reserve_exact(blocks);
    out.resize(start + blocks, 0);
    let mut strips = Vec::new();
    let (mut from, mut to) = (chain, &mut out[start..]);
    for &(width, height) in sizes {
        let (level, below) = from.split_at(width as usize * height as usize * 4);
        let (room, rest) = to.split_at_mut(format.level_bytes(width, height));
        (from, to) = (below, rest);
        let row = width as usize * 4;
        let rows = format.level_bytes(width, STRIP as u32);
        strips.extend(level.chunks(row * STRIP).zip(room.chunks_mut(rows)).map(|(rgba, out)| Strip {
            rgba,
            width,
            height: (rgba.len() / row) as u32,
            settings: format.settings(width, height),
            out,
        }));
    }
    work_off(strips, format, r#use, threads)?;
    Ok(out)
}

fn work_off(strips: Vec<Strip>, format: Format, r#use: Use, threads: usize) -> Result<(), String> {
    let threads = if cfg!(target_arch = "wasm32") { 1 } else { threads.clamp(1, strips.len().max(1)) };
    let (left, failed) = (Mutex::new(strips.into_iter()), AtomicBool::new(false));
    let work = || {
        let mut picked = Vec::new();
        loop {
            let Some(strip) = left.lock().unwrap_or_else(|e| e.into_inner()).next() else { break };
            if write(strip, r#use, &mut picked).is_err() {
                failed.store(true, Ordering::Relaxed);
            }
        }
    };
    if threads == 1 {
        work();
    } else {
        std::thread::scope(|scope| (0..threads).for_each(|_| drop(scope.spawn(work))));
    }
    if failed.into_inner() {
        return Err(format!("{format:?} blocks could not be written"));
    }
    Ok(())
}

/// `picked` is room for the channels that are packed, kept from strip to strip.
fn write(strip: Strip, r#use: Use, picked: &mut Vec<u8>) -> Result<(), texture_compressor::Error> {
    let Strip { rgba, width, height, settings, out } = strip;
    let row = width as usize;
    picked.clear();
    let view = match r#use {
        Use::Colour => ImageView::rgba8(rgba, width, height, row * 4)?,
        Use::Pair([red, green]) => {
            picked.extend(rgba.chunks_exact(4).flat_map(|t| [t[red], t[green]]));
            ImageView::rg8(picked, width, height, row * 2)?
        }
        Use::One(red) => {
            picked.extend(rgba.chunks_exact(4).map(|t| t[red]));
            ImageView::r8(picked, width, height, row)?
        }
    };
    encode_into(view, &settings, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture with slopes, an edge and a little grain, and its levels.
    fn chain(width: u32, height: u32) -> Vec<u8> {
        let texel = |x: u32, y: u32| {
            let grain = (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)) % 9;
            let lit = if x > width / 3 { 90 } else { 0 };
            [(x * 100 / width + lit + grain) as u8, (y * 200 / height + grain) as u8, (lit + 40) as u8, (255 - x * 80 / width) as u8]
        };
        let top: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |x| texel(x, y))).collect();
        crate::texture::data_mip_chain(width, height, &top)
    }

    /// Every level of `blocks` against `chain`: the root of the mean squared error of `channels`.
    fn errors(blocks: &Blocks, chain: &[u8], channels: &[usize]) -> Vec<f64> {
        let (mut at, mut from, mut out) = (0, 0, Vec::new());
        for (w, h) in sizes(blocks.width, blocks.height).unwrap() {
            let (w, h) = (w as usize, h as usize);
            let (mut sum, size) = (0f64, blocks.format.block_bytes());
            for by in 0..h.div_ceil(4) {
                for bx in 0..w.div_ceil(4) {
                    let block = &blocks.bytes[at..at + size];
                    at += size;
                    let (mut texels, each) = ([0u8; 64], channels.len());
                    match blocks.format {
                        Format::Bc1 => bcdec_rs::bc1(block, &mut texels, 16),
                        Format::Bc3 => bcdec_rs::bc3(block, &mut texels, 16),
                        Format::Bc4 => bcdec_rs::bc4(block, &mut texels, 4, false),
                        Format::Bc5 => bcdec_rs::bc5(block, &mut texels, 8, false),
                        Format::Bc7 => bcdec_rs::bc7(block, &mut texels, 16),
                    }
                    for (y, x) in (0..4).flat_map(|y| (0..4).map(move |x| (y, x))) {
                        if by * 4 + y < h && bx * 4 + x < w {
                            let source = from + ((by * 4 + y) * w + bx * 4 + x) * 4;
                            for (k, c) in channels.iter().enumerate() {
                                let stride = if matches!(blocks.format, Format::Bc4 | Format::Bc5) { each } else { 4 };
                                sum += (f64::from(texels[(y * 4 + x) * stride + k]) - f64::from(chain[source + c])).powi(2);
                            }
                        }
                    }
                }
            }
            from += w * h * 4;
            out.push((sum / (w * h * channels.len()) as f64).sqrt());
        }
        assert_eq!((at, from), (blocks.bytes.len(), chain.len()));
        out
    }

    #[test]
    fn every_level_comes_back_as_it_was_for_any_number_of_threads() {
        for (width, height) in [(256, 256), (300, 20), (4, 132)] {
            let chain = chain(width, height);
            for (r#use, channels) in [(Use::Colour, vec![0, 1, 2, 3]), (Use::Pair([3, 1]), vec![3, 1]), (Use::One(2), vec![2])] {
                let blocks = pack(width, height, &chain, r#use, 1).unwrap();
                assert_eq!(blocks, pack(width, height, &chain, r#use, 7).unwrap());
                let errors = errors(&blocks, &chain, &channels);
                assert_eq!(errors.len(), blocks.levels as usize);
                // (the whole picture in one block is only roughly itself)
                let allowed = |level: usize| if (width.max(height) >> level) > 16 { 4.0 } else { 16.0 };
                assert!(errors.iter().enumerate().all(|(level, e)| *e < allowed(level)), "{width}x{height} {:?} {errors:?}", r#use);
            }
        }
    }

    #[test]
    fn a_file_in_bc1_is_drawn_as_it_was() {
        let source = chain(64, 32);
        let mut bc1 = crate::embedded_assets::block::encode(crate::embedded_assets::block::Block::Bc1, &source[..64 * 32 * 4], 64, 32);
        // Every pick between two far ends, both ways round, and a block of three colours.
        for (at, ends) in [(0, [0xF81Fu16, 0x07E0u16]), (8, [0xFFFF, 0]), (16, [0x07E0, 0xF81F])] {
            bc1[at..at + 2].copy_from_slice(&ends[0].to_le_bytes());
            bc1[at + 2..at + 4].copy_from_slice(&ends[1].to_le_bytes());
            bc1[at + 4..at + 8].copy_from_slice(&[0b0001_1011, 0b1110_0100, 0b0100_1110, 0b1011_0001]);
        }
        let mut most = [0; 128];
        for (i, (from, to)) in bc1.chunks_exact(8).zip(bc7_of_bc1(&bc1).unwrap().chunks_exact(16)).enumerate() {
            let (mut texels, mut drawn) = ([[0; 4]; 16], [0; 64]);
            crate::texture::decode_bc1_color(from, &mut texels, true);
            bcdec_rs::bc7(to, &mut drawn, 16);
            most[i] = texels.as_flattened().iter().zip(&drawn).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        }
        assert!(most[..2].iter().chain(&most[3..]).all(|&most| most <= 2), "{most:?}");
        assert!(most[2] < 40, "{most:?}");
    }

    #[test]
    fn a_top_in_blocks_stays_as_it_is() {
        let chain = chain(64, 32);
        let (top, below) = chain.split_at(64 * 32 * 4);
        for format in [Format::Bc1, Format::Bc3] {
            let block = if format == Format::Bc1 { crate::embedded_assets::block::Block::Bc1 } else { crate::embedded_assets::block::Block::Bc3 };
            let stored = crate::embedded_assets::block::encode(block, top, 64, 32);
            let blocks = repack(64, 32, &stored, format, below, Use::Colour, 3).unwrap();
            assert!(blocks.bytes.starts_with(&stored));
            let errors = errors(&blocks, &chain, &[0, 1, 2]);
            assert!(errors[..3].iter().all(|e| *e < 10.0), "{format:?} {errors:?}");
        }
        let one = |channel| pack(64, 32, &chain, Use::One(channel), 1).unwrap().bytes[..Format::Bc4.level_bytes(64, 32)].to_vec();
        let both = repack(64, 32, &side_by_side(&one(0), &one(1)), Format::Bc5, below, Use::Pair([0, 1]), 2).unwrap();
        assert_eq!(both, pack(64, 32, &chain, Use::Pair([0, 1]), 1).unwrap());
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let chain = chain(16, 16);
        assert!(pack(6, 16, &chain, Use::Colour, 1).is_err());
        assert!(pack(0, 16, &[], Use::Colour, 1).is_err());
        assert!(pack(16, 16, &chain[..1024], Use::Colour, 1).is_err());
        assert!(pack(16, 16, &chain, Use::One(4), 1).is_err());
        assert!(repack(16, 16, &[0; 256], Format::Bc7, &chain[1024..], Use::One(0), 1).is_err());
        assert!(repack(16, 16, &[0; 128], Format::Bc7, &chain[1024..], Use::Colour, 1).is_err());
    }
}
