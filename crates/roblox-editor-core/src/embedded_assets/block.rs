//! Block compression for embedded textures: BC1 (opaque colour), BC3 (colour
//! with alpha), BC4 (one channel) and BC5 (two channels, normal maps).
//!
//! The layouts are the standard DXT1 / DXT5 / ATI1 / ATI2 ones, so the same
//! bytes decode in `texture.rs` (wrapped in a DDS header) and in the Luau
//! loader that Roblox Studio runs. Encoding uses the principal axis of each
//! block's colours plus one least-squares refinement, which is close to
//! libsquish's range fit.

/// A block-compressed format of the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
}

impl Block {
    /// Bytes per 4x4 block.
    pub fn block_bytes(self) -> usize {
        match self {
            Block::Bc1 | Block::Bc4 => 8,
            Block::Bc3 | Block::Bc5 => 16,
        }
    }

    /// Payload size of a `width` x `height` image.
    pub fn size(self, width: u32, height: u32) -> usize {
        width.div_ceil(4) as usize * height.div_ceil(4) as usize * self.block_bytes()
    }
}

/// Encodes straight RGBA8 pixels (row-major, top-left origin). BC4 reads the
/// red channel, BC5 red and green.
pub fn encode(format: Block, rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (bw, bh) = (width.div_ceil(4) as usize, height.div_ceil(4) as usize);
    let row_bytes = bw * format.block_bytes();
    let mut out = vec![0u8; row_bytes * bh];
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 32);
    let rows_per = bh.div_ceil(threads).max(1);
    let work = |chunk: usize, rows: &mut [u8]| {
        for (i, row) in rows.chunks_mut(row_bytes).enumerate() {
            let by = chunk * rows_per + i;
            for bx in 0..bw {
                let texels = gather(rgba, width, height, bx, by);
                let dst = &mut row[bx * format.block_bytes()..][..format.block_bytes()];
                encode_block(format, &texels, dst);
            }
        }
    };
    if threads == 1 {
        work(0, &mut out);
    } else {
        std::thread::scope(|scope| {
            for (chunk, rows) in out.chunks_mut(row_bytes * rows_per).enumerate() {
                scope.spawn(move || work(chunk, rows));
            }
        });
    }
    out
}

/// The 16 texels of block (`bx`, `by`), edges clamped.
fn gather(rgba: &[u8], width: u32, height: u32, bx: usize, by: usize) -> [[u8; 4]; 16] {
    let mut texels = [[0u8; 4]; 16];
    for (i, t) in texels.iter_mut().enumerate() {
        let x = (bx * 4 + i % 4).min(width as usize - 1);
        let y = (by * 4 + i / 4).min(height as usize - 1);
        let p = (y * width as usize + x) * 4;
        t.copy_from_slice(&rgba[p..p + 4]);
    }
    texels
}

fn encode_block(format: Block, texels: &[[u8; 4]; 16], dst: &mut [u8]) {
    let channel = |c: usize| -> [u8; 16] { std::array::from_fn(|i| texels[i][c]) };
    match format {
        Block::Bc1 => dst.copy_from_slice(&color_block(texels)),
        Block::Bc3 => {
            dst[..8].copy_from_slice(&single_block(&channel(3)));
            dst[8..].copy_from_slice(&color_block(texels));
        }
        Block::Bc4 => dst.copy_from_slice(&single_block(&channel(0))),
        Block::Bc5 => {
            dst[..8].copy_from_slice(&single_block(&channel(0)));
            dst[8..].copy_from_slice(&single_block(&channel(1)));
        }
    }
}

fn expand565(c: u16) -> [i32; 3] {
    let (r, g, b) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
    [((r << 3) | (r >> 2)) as i32, ((g << 2) | (g >> 4)) as i32, ((b << 3) | (b >> 2)) as i32]
}

fn pack565(c: [f32; 3]) -> u16 {
    let q = |v: f32, max: f32| (v.clamp(0.0, 255.0) * max / 255.0).round() as u16;
    (q(c[0], 31.0) << 11) | (q(c[1], 63.0) << 5) | q(c[2], 31.0)
}

/// The four-colour palette exactly as `texture.rs` decodes it.
fn palette(c0: u16, c1: u16) -> [[i32; 3]; 4] {
    let (p0, p1) = (expand565(c0), expand565(c1));
    let mix = |wa: i32, wb: i32| std::array::from_fn(|k| (p0[k] * wa + p1[k] * wb) / (wa + wb));
    [p0, p1, mix(2, 1), mix(1, 2)]
}

/// A block's red, green and blue, a channel at a time.
type Channels = [[i16; 16]; 3];

/// Best indices for a palette (the first of equals), and the summed squared error.
fn fit(texels: &Channels, pal: &[[i32; 3]; 4]) -> (u32, u64) {
    let (mut best, mut least) = ([0i32; 16], [i32::MAX; 16]);
    for (k, colour) in pal.iter().enumerate() {
        let c = colour.map(|v| v as i16);
        for i in 0..16 {
            let square = |ch: usize| {
                let d = (texels[ch][i] - c[ch]) as i32;
                d * d
            };
            let d = square(0) + square(1) + square(2);
            best[i] = if d < least[i] { k as i32 } else { best[i] };
            least[i] = least[i].min(d);
        }
    }
    let bits = best.iter().enumerate().fold(0u32, |bits, (i, &k)| bits | (k as u32) << (2 * i));
    (bits, least.iter().sum::<i32>() as u64)
}

/// One colour block in four-colour mode (`c0 > c1`, or a solid `c0 == c1`
/// with every index 0), valid for BC1 and as BC3's colour half.
fn color_block(texels: &[[u8; 4]; 16]) -> [u8; 8] {
    let channels: Channels = std::array::from_fn(|c| std::array::from_fn(|i| texels[i][c] as i16));
    let px: Vec<[f32; 3]> = texels.iter().map(|t| [t[0] as f32, t[1] as f32, t[2] as f32]).collect();
    let mean: [f32; 3] = std::array::from_fn(|c| px.iter().map(|p| p[c]).sum::<f32>() / 16.0);
    let mut cov = [[0f32; 3]; 3];
    for p in &px {
        let d: [f32; 3] = std::array::from_fn(|c| p[c] - mean[c]);
        for a in 0..3 {
            for b in 0..3 {
                cov[a][b] += d[a] * d[b];
            }
        }
    }
    let mut axis = [1f32, 1.0, 1.0];
    for _ in 0..8 {
        let next: [f32; 3] = std::array::from_fn(|a| (0..3).map(|b| cov[a][b] * axis[b]).sum());
        let len = next.iter().map(|v| v * v).sum::<f32>().sqrt();
        if len < 1e-6 {
            break;
        }
        axis = next.map(|v| v / len);
    }
    let proj = |p: &[f32; 3]| (0..3).map(|c| (p[c] - mean[c]) * axis[c]).sum::<f32>();
    let (lo, hi) = px.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(proj(p)), hi.max(proj(p))));
    let inset = (hi - lo) / 16.0;
    let end = |t: f32| -> [f32; 3] { std::array::from_fn(|c| mean[c] + axis[c] * t) };
    let mut ends = (end(hi - inset), end(lo + inset));
    let mut best = finish(&channels, pack565(ends.0), pack565(ends.1));
    for _ in 0..2 {
        let Some(refined) = least_squares(&px, best.2) else { break };
        if refined.0 == ends.0 && refined.1 == ends.1 {
            break;
        }
        ends = refined;
        let candidate = finish(&channels, pack565(ends.0), pack565(ends.1));
        if candidate.1 < best.1 {
            best = candidate;
        } else {
            break;
        }
    }
    for _ in 0..2 {
        let (c0, c1) = (u16::from_le_bytes([best.0[0], best.0[1]]), u16::from_le_bytes([best.0[2], best.0[3]]));
        let mut improved = false;
        for (shift, max) in [(11u16, 31u16), (5, 63), (0, 31)] {
            for end in 0..2 {
                for step in [-1i32, 1] {
                    let c = if end == 0 { c0 } else { c1 };
                    let v = ((c >> shift) & max) as i32 + step;
                    if !(0..=max as i32).contains(&v) {
                        continue;
                    }
                    let moved = (c & !(max << shift)) | ((v as u16) << shift);
                    let candidate = if end == 0 { finish(&channels, moved, c1) } else { finish(&channels, c0, moved) };
                    if candidate.1 < best.1 {
                        best = candidate;
                        improved = true;
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
    best.0
}

/// Orders the endpoints for four-colour mode and picks indices.
fn finish(texels: &Channels, a: u16, b: u16) -> ([u8; 8], u64, [u8; 16]) {
    let (c0, c1) = if a >= b { (a, b) } else { (b, a) };
    let (bits, error) = if c0 == c1 {
        let pal = palette(c0, c1);
        (0, fit(texels, &[pal[0]; 4]).1)
    } else {
        fit(texels, &palette(c0, c1))
    };
    let mut out = [0u8; 8];
    out[..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..].copy_from_slice(&bits.to_le_bytes());
    let weights: [u8; 16] = std::array::from_fn(|i| ((bits >> (2 * i)) & 3) as u8);
    (out, error, weights)
}

/// Endpoints minimising the squared error for fixed indices.
fn least_squares(px: &[[f32; 3]], indices: [u8; 16]) -> Option<([f32; 3], [f32; 3])> {
    const W: [f32; 4] = [1.0, 0.0, 2.0 / 3.0, 1.0 / 3.0];
    let (mut aa, mut bb, mut ab) = (0f32, 0f32, 0f32);
    let (mut ax, mut bx) = ([0f32; 3], [0f32; 3]);
    for (p, &k) in px.iter().zip(indices.iter()) {
        let a = W[k as usize];
        let b = 1.0 - a;
        aa += a * a;
        bb += b * b;
        ab += a * b;
        for c in 0..3 {
            ax[c] += a * p[c];
            bx[c] += b * p[c];
        }
    }
    let det = aa * bb - ab * ab;
    if det.abs() < 1e-6 {
        return None;
    }
    let e0 = std::array::from_fn(|c| (ax[c] * bb - bx[c] * ab) / det);
    let e1 = std::array::from_fn(|c| (bx[c] * aa - ax[c] * ab) / det);
    Some((e0, e1))
}

/// The eight-value palette of a BC4 block, as `texture.rs` decodes it.
fn single_palette(a0: u8, a1: u8) -> [i32; 8] {
    let (a0, a1) = (a0 as i32, a1 as i32);
    let mut pal = [a0, a1, 0, 0, 0, 0, 0, 255];
    if a0 > a1 {
        for i in 1..7 {
            pal[i as usize + 1] = ((7 - i) * a0 + i * a1) / 7;
        }
    } else {
        for i in 1..5 {
            pal[i as usize + 1] = ((5 - i) * a0 + i * a1) / 5;
        }
    }
    pal
}

/// One BC4 block: the eight-value mode across the block's range, or the
/// six-value mode with exact 0 and 255 when it fits better.
fn single_block(values: &[u8; 16]) -> [u8; 8] {
    let encode = |a0: u8, a1: u8| -> (u64, [u8; 8]) {
        let pal = single_palette(a0, a1);
        let (mut bits, mut error) = (0u64, 0u64);
        for (i, &v) in values.iter().enumerate() {
            let (k, e) = (0..8u64)
                .map(|k| (k, (v as i32 - pal[k as usize]).pow(2) as u64))
                .min_by_key(|&(_, e)| e)
                .unwrap_or((0, 0));
            bits |= k << (3 * i);
            error += e;
        }
        let mut out = [0u8; 8];
        out[0] = a0;
        out[1] = a1;
        out[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
        (error, out)
    };
    let (lo, hi) = (*values.iter().min().unwrap_or(&0), *values.iter().max().unwrap_or(&0));
    let mut best = if hi > lo { encode(hi, lo) } else { encode(lo, lo) };
    let inner: Vec<u8> = values.iter().copied().filter(|&v| v != 0 && v != 255).collect();
    if inner.len() < 16 {
        let (ilo, ihi) = (
            inner.iter().copied().min().unwrap_or(0),
            inner.iter().copied().max().unwrap_or(0),
        );
        let six = encode(ilo, ihi);
        if six.0 < best.0 {
            best = six;
        }
    }
    best.1
}

/// A DDS file around block data that `texture::decode` reads.
pub fn dds(format: Block, width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + data.len());
    let le = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(b"DDS ");
    le(&mut out, 124);
    le(&mut out, 0x1 | 0x2 | 0x4 | 0x1000 | 0x80000);
    le(&mut out, height);
    le(&mut out, width);
    le(&mut out, data.len() as u32);
    le(&mut out, 0);
    le(&mut out, 1);
    out.extend_from_slice(&[0u8; 44]);
    le(&mut out, 32);
    le(&mut out, 0x4);
    out.extend_from_slice(match format {
        Block::Bc1 => b"DXT1",
        Block::Bc3 => b"DXT5",
        Block::Bc4 => b"ATI1",
        Block::Bc5 => b"ATI2",
    });
    out.extend_from_slice(&[0u8; 20]);
    le(&mut out, 0x1000);
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let f = &f;
        (0..height).flat_map(|y| (0..width).flat_map(move |x| f(x, y))).collect()
    }

    fn decoded(format: Block, rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
        let data = encode(format, rgba, width, height);
        assert_eq!(data.len(), format.size(width, height));
        let img = crate::texture::decode(&dds(format, width, height, &data)).expect("decodes");
        assert_eq!((img.width, img.height), (width, height));
        img.pixels
    }

    fn mean_error(a: &[u8], b: &[u8], channels: &[usize]) -> f64 {
        let mut sum = 0f64;
        for (pa, pb) in a.chunks(4).zip(b.chunks(4)) {
            for &c in channels {
                sum += (pa[c] as f64 - pb[c] as f64).abs();
            }
        }
        sum / (a.len() / 4 * channels.len()) as f64
    }

    /// Error of the plain bounding-box BC1 encoder (per-channel min and max
    /// as endpoints), the baseline a fitted encoder must beat.
    fn bounding_box_error(src: &[u8], width: u32, height: u32) -> f64 {
        let mut out = src.to_vec();
        for by in 0..height.div_ceil(4) as usize {
            for bx in 0..width.div_ceil(4) as usize {
                let t = gather(src, width, height, bx, by);
                let lo: [f32; 3] = std::array::from_fn(|c| t.iter().map(|p| p[c]).min().unwrap() as f32);
                let hi: [f32; 3] = std::array::from_fn(|c| t.iter().map(|p| p[c]).max().unwrap() as f32);
                let (c0, c1) = (pack565(hi), pack565(lo));
                let pal = if c0 > c1 { palette(c0, c1) } else { [palette(c0, c0)[0]; 4] };
                for i in 0..16 {
                    let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                    if x < width as usize && y < height as usize {
                        let k = (0..4)
                            .min_by_key(|&k| (0..3).map(|c| (t[i][c] as i32 - pal[k][c]).pow(2)).sum::<i32>())
                            .unwrap();
                        let o = (y * width as usize + x) * 4;
                        for c in 0..3 {
                            out[o + c] = pal[k][c] as u8;
                        }
                    }
                }
            }
        }
        mean_error(src, &out, &[0, 1, 2])
    }

    /// The first of equally near colours is taken, as a plain search takes it.
    #[test]
    fn fit_matches_a_plain_search() {
        let mut seed = 1u32;
        let mut next = |range: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % range
        };
        for round in 0..5000 {
            let range = [4, 40, 256][round % 3];
            let texels: Channels = std::array::from_fn(|_| std::array::from_fn(|_| next(range) as i16));
            let mut pal = palette(next(65536) as u16, next(65536) as u16);
            if round % 5 == 0 {
                pal[3] = pal[1];
            }
            let (mut bits, mut error) = (0u32, 0u64);
            for i in 0..16 {
                let far = |k: usize| (0..3).map(|c| (texels[c][i] as i32 - pal[k][c]).pow(2)).sum::<i32>();
                let k = (0..4).min_by_key(|&k| far(k)).unwrap();
                bits |= (k as u32) << (2 * i);
                error += far(k) as u64;
            }
            assert_eq!(fit(&texels, &pal), (bits, error));
        }
    }

    #[test]
    fn bc1_fits_lines_and_beats_the_bounding_box() {
        let line = image(37, 21, |x, y| {
            let t = (x + y) as u8;
            [40 + t * 3, 200 - t * 2, 10 + t, 255]
        });
        let out = decoded(Block::Bc1, &line, 37, 21);
        assert!(mean_error(&line, &out, &[0, 1, 2]) < 2.0);
        assert!(out.chunks(4).all(|p| p[3] == 255));
        let plane = image(37, 21, |x, y| [(x * 6) as u8, (y * 11) as u8, ((x + y) * 3) as u8, 255]);
        let fitted = mean_error(&plane, &decoded(Block::Bc1, &plane, 37, 21), &[0, 1, 2]);
        assert!(fitted < bounding_box_error(&plane, 37, 21), "{fitted}");
    }

    #[test]
    fn bc1_solid_and_two_colour_blocks_are_exact() {
        let solid = image(8, 8, |_, _| [200, 16, 64, 255]);
        let out = decoded(Block::Bc1, &solid, 8, 8);
        assert!(mean_error(&solid, &out, &[0, 1, 2]) < 4.0);
        let pair = image(4, 4, |x, _| if x < 2 { [255, 255, 255, 255] } else { [0, 0, 0, 255] });
        assert_eq!(decoded(Block::Bc1, &pair, 4, 4), pair);
    }

    #[test]
    fn bc3_keeps_alpha() {
        let src = image(16, 16, |x, y| {
            let t = ((x + y) * 2) as u8;
            [t, 128, 255 - t, ((x * 3 + y * 13) % 256) as u8]
        });
        let out = decoded(Block::Bc3, &src, 16, 16);
        assert!(mean_error(&src, &out, &[3]) < 2.0);
        assert!(mean_error(&src, &out, &[0, 1, 2]) < 2.0);
    }

    #[test]
    fn bc4_and_bc5_channels() {
        let src = image(13, 9, |x, y| [(x * 19) as u8, (y * 28) as u8, 0, 255]);
        let grey = decoded(Block::Bc4, &src, 13, 9);
        assert!(mean_error(&src, &grey, &[0]) < 2.0);
        assert!(grey.chunks(4).all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255));
        let normal = decoded(Block::Bc5, &src, 13, 9);
        assert!(mean_error(&src, &normal, &[0, 1]) < 2.0);
    }

    #[test]
    fn bc4_uses_exact_extremes_when_they_fit_better() {
        let values: [u8; 16] = std::array::from_fn(|i| match i % 4 {
            0 => 0,
            1 => 255,
            _ => 100 + i as u8,
        });
        let block = single_block(&values);
        assert!(block[0] <= block[1], "six-value mode");
    }
}
