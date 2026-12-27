//! Our own stand-ins for the Studio content textures the water and clouds
//! read, made when that content is absent and a picture needs them (the web and Nexa
//! previews, offline captures). Nothing here comes from Roblox's files: the
//! pictures are generated from fixed seeds and may be redistributed.
//!
//! * Water ripples (`water.rs`): the 25 animated frames Studio keeps in
//!   PlatformContent textures/water/normal_01..25.dds, in the same layout
//!   (normal X in .w, Y in .y, the glint's roughness in .x). A spectrum of
//!   short gravity waves on one 20-stud tile, tileable, its dispersion
//!   rounded to whole cycles per loop so frame 25 is frame 1 again and the
//!   24 transitions loop without a seam. Each mip keeps the slope variance
//!   it averages away as roughness (Toksvig), so far water turns rough
//!   instead of mirror-flat.
//! * Clouds (`clouds.rs`): the distance field (sky/clouds.dds, 256×256×32,
//!   repeating every 32 km), its 3D detail (cloudDetail3D.dds, 64³), the
//!   advection flow (cloudAdvection.dds) and the noise the march starts
//!   from (bn.dds). Each has the mean and the spread measured in the
//!   original, so that a Clouds.Cover clouds as much of the sky (the shader
//!   cuts the field at Cover²): a few banks at 0.5, no gap from 0.9.

use roblox_editor_core::mech;
use std::f32::consts::{PI, TAU};

/// One texture level: width, height, depth and its texels.
pub(crate) type Level = (u32, u32, u32, Vec<u8>);

/// Makes the water frames one at a time, so a picture never waits for the 23 it does
/// not show.
pub(crate) struct WaterFrames {
    size: u32,
    scale: f32,
    fft: Fft,
    spectrum: WaterSpectrum,
}

impl WaterFrames {
    /// `size` is `water::SIZE` or half of it.
    pub(crate) fn new(size: u32) -> Self {
        let scale = if size == crate::water::SIZE { mech::WATER_PROC_SLOPE_SCALE } else { mech::WATER_PROC_SLOPE_SCALE_HALF };
        WaterFrames { size, scale, fft: Fft::new(size as usize), spectrum: WaterSpectrum::new(size as usize) }
    }

    /// Frame `i` of `water::FRAMES` as RGBA8 with its full mip chain (what
    /// `water.rs` uploads). The last one closes the loop: it is the first again.
    pub(crate) fn frame(&self, i: u32) -> Vec<u8> {
        let (sx, sy) = self.slopes(i);
        let mut data = Vec::with_capacity((self.size * self.size * 4) as usize * 4 / 3 + 4);
        water_frame(&mut data, self.size, &sx, &sy, self.scale);
        data
    }

    fn slopes(&self, i: u32) -> (Vec<f32>, Vec<f32>) {
        let intervals = crate::water::FRAMES - 1;
        self.spectrum.slopes(&self.fft, (i % intervals) as f32 / intervals as f32)
    }
}

/// Appends one frame and its mips: the normal's tangent-plane X and Y from
/// the slopes, roughness widened by what each mip averages away.
fn water_frame(data: &mut Vec<u8>, size: u32, sx: &[f32], sy: &[f32], scale: f32) {
    let r0 = 0.089 + 0.911 * mech::WATER_PROC_ROUGHNESS;
    let mut moments: Vec<[f32; 3]> = sx
        .iter()
        .zip(sy)
        .map(|(&x, &y)| {
            let (x, y) = (-x * scale, -y * scale);
            let k = 1.0 / (1.0 + x * x + y * y).sqrt();
            let (nx, ny) = (x * k, y * k);
            [nx, ny, nx * nx + ny * ny]
        })
        .collect();
    let mut side = size;
    loop {
        for [nx, ny, m2] in &moments {
            let variance = (m2 - nx * nx - ny * ny).max(0.0);
            let r = (r0.powi(4) + variance).powf(0.25);
            let rough = ((r - 0.089) / 0.911).clamp(0.0, 1.0);
            data.extend_from_slice(&[unorm(rough), snorm(*ny), 128, snorm(*nx)]);
        }
        if side == 1 {
            break;
        }
        let half = side / 2;
        let at = |x: u32, y: u32| moments[(y * side + x) as usize];
        let mut next = Vec::with_capacity((half * half) as usize);
        for y in 0..half {
            for x in 0..half {
                let q = [at(2 * x, 2 * y), at(2 * x + 1, 2 * y), at(2 * x, 2 * y + 1), at(2 * x + 1, 2 * y + 1)];
                next.push([0, 1, 2].map(|c| q.iter().map(|m| m[c]).sum::<f32>() * 0.25));
            }
        }
        moments = next;
        side = half;
    }
}

fn unorm(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn snorm(v: f32) -> u8 {
    unorm(v * 0.5 + 0.5)
}

/// The ripple spectrum: complex height amplitudes per wave number (cycles
/// per tile) and each wave's whole cycles per animation loop.
struct WaterSpectrum {
    n: usize,
    /// h0(k) for every grid wave number (row-major, ky by kx).
    h0: Vec<(f32, f32)>,
    cycles: Vec<f32>,
}

impl WaterSpectrum {
    fn new(n: usize) -> Self {
        let half = n as i32 / 2;
        let wind = glam::Vec2::from_array(mech::WATER_PROC_WIND).normalize();
        let (k_min, k_max) = (mech::WATER_PROC_K_MIN, mech::WATER_PROC_K_MAX);
        let dispersion = mech::WATER_PROC_MAX_CYCLES / k_max.sqrt();
        let mut h0 = vec![(0.0, 0.0); n * n];
        let mut cycles = vec![0.0; n * n];
        for row in 0..n {
            for col in 0..n {
                let (kx, ky) = (wave_number(col, half), wave_number(row, half));
                if kx == -half || ky == -half || (kx == 0 && ky == 0) {
                    continue;
                }
                let k = glam::Vec2::new(kx as f32, ky as f32);
                let len = k.length();
                let toward = (k / len).dot(wind).max(0.0);
                let spread = 0.2 + 0.8 * toward * toward;
                let power = spread * (-(k_min / len).powi(2) - (len / k_max).powi(2)).exp() / len.powi(4);
                let (a, b) = gaussian_pair(hash(col as u32, row as u32, 0, 0x5eed_0a7e));
                let amp = (power * 0.5).sqrt();
                h0[row * n + col] = (a * amp, b * amp);
                cycles[row * n + col] = (dispersion * len.sqrt()).round().max(1.0);
            }
        }
        Self { n, h0, cycles }
    }

    /// The surface slopes (∂h/∂x, ∂h/∂y) at `phase` of the loop (0..1), up to
    /// a common scale: one inverse FFT of (i kx − ky)·H(k, t).
    fn slopes(&self, fft: &Fft, phase: f32) -> (Vec<f32>, Vec<f32>) {
        let n = self.n;
        let half = n as i32 / 2;
        let mut re = vec![0.0; n * n];
        let mut im = vec![0.0; n * n];
        for row in 0..n {
            for col in 0..n {
                let i = row * n + col;
                let (kx, ky) = (wave_number(col, half) as f32, wave_number(row, half) as f32);
                let mirror = ((n - row) % n) * n + (n - col) % n;
                let (s, c) = (TAU * self.cycles[i] * phase).sin_cos();
                let (ar, ai) = self.h0[i];
                let (br, bi) = self.h0[mirror];
                // H = h0(k) e^{iωt} + conj(h0(−k)) e^{−iωt}
                let hr = ar * c - ai * s + br * c - bi * s;
                let hi = ar * s + ai * c - br * s - bi * c;
                // × (−ky + i kx)
                re[i] = -ky * hr - kx * hi;
                im[i] = -ky * hi + kx * hr;
            }
        }
        fft.inverse_2d(&mut re, &mut im);
        (re, im)
    }
}

/// The signed wave number of FFT bin `i`.
fn wave_number(i: usize, half: i32) -> i32 {
    let i = i as i32;
    if i < half { i } else { i - 2 * half }
}

/// A radix-2 complex FFT of one power-of-two length.
struct Fft {
    n: usize,
    bits: u32,
    /// e^{+2πik/n} for the inverse transform.
    twiddle: Vec<(f32, f32)>,
}

impl Fft {
    fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2, "FFT length {n}");
        let twiddle = (0..n / 2)
            .map(|k| {
                let (s, c) = (TAU * k as f32 / n as f32).sin_cos();
                (c, s)
            })
            .collect();
        Self { n, bits: n.trailing_zeros(), twiddle }
    }

    /// Unscaled inverse transform of one line, in place.
    fn inverse(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - self.bits);
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let (wr, wi) = self.twiddle[k * step];
                    let (a, b) = (start + k, start + k + len / 2);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len *= 2;
        }
    }

    /// Unscaled inverse transform of an n × n grid (rows, then columns).
    fn inverse_2d(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        for row in 0..n {
            let span = row * n..(row + 1) * n;
            self.inverse(&mut re[span.clone()], &mut im[span]);
        }
        let (mut cr, mut ci) = (vec![0.0; n], vec![0.0; n]);
        for col in 0..n {
            for row in 0..n {
                cr[row] = re[row * n + col];
                ci[row] = im[row * n + col];
            }
            self.inverse(&mut cr, &mut ci);
            for row in 0..n {
                re[row * n + col] = cr[row];
                im[row * n + col] = ci[row];
            }
        }
    }
}

/// The cloud texture Studio keeps at `id`, as levels with mips, and whether
/// its texels are RGBA8 (else R8). None for any other id.
pub(crate) fn cloud_texture(id: &str) -> Option<(Vec<Level>, bool)> {
    match id {
        "rbxasset://sky/clouds.dds" => Some((mips(cloud_field(), 1), false)),
        "rbxasset://sky/cloudDetail3D.dds" => Some((mips(cloud_detail(), 1), false)),
        "rbxasset://sky/cloudAdvection.dds" => Some((mips(cloud_advection(), 4), true)),
        "rbxasset://sky/bn.dds" => Some((mips(march_noise(), 1), false)),
        _ => None,
    }
}

/// The cloud layer's distance field: 256² over the 32 km tile, 32 slices up
/// the layer. Below Cover² the shader is in cloud. The banks change with the
/// height: two noises, each slice a turn further from one to the other, which
/// keeps the spread.
fn cloud_field() -> Level {
    const SIDE: usize = 256;
    const SLICES: usize = 32;
    let noise = |seed: u32| {
        let (low, high) = (worley2(8, seed + 10), worley2(16, seed + 11));
        let gradients = [0, 1, 2, 3, 4].map(|octave| perlin2(3 << octave, seed + octave));
        let mut out = Vec::with_capacity(SIDE * SIDE);
        for z in 0..SIDE {
            for x in 0..SIDE {
                let p = [(x as f32 + 0.5) / SIDE as f32, (z as f32 + 0.5) / SIDE as f32];
                let mut fbm = 0.0;
                let mut amp = 1.0;
                for noise in &gradients {
                    fbm += amp * noise(p);
                    amp *= 0.5;
                }
                let cells = 0.65 * low(p) + 0.35 * high(p);
                out.push(0.55 * fbm - 0.45 * cells);
            }
        }
        normalize_noise(out)
    };
    let (low, high) = (noise(11), noise(51));
    let mut out = Vec::with_capacity(SIDE * SIDE * SLICES);
    for slice in 0..SLICES {
        let (sin, cos) = (slice as f32 / (SLICES - 1) as f32 * PI).sin_cos();
        out.extend(low.iter().zip(&high).map(|(a, b)| unorm(mech::CLOUD_FIELD[0] - mech::CLOUD_FIELD[1] * (cos * a + sin * b))));
    }
    (SIDE as u32, SIDE as u32, SLICES as u32, out)
}

/// The detail the shader adds to the field (64³, repeating): billowy cells
/// over gradient noise.
fn cloud_detail() -> Level {
    const SIDE: usize = 64;
    let (smooth, fine) = (perlin3(4, 34), perlin3(8, 35));
    let mut values = vec![0.0; SIDE * SIDE * SIDE];
    add_cells::<SIDE>(4, 31, 0.625, &mut values);
    add_cells::<SIDE>(8, 32, 0.25, &mut values);
    add_cells::<SIDE>(16, 33, 0.125, &mut values);
    for z in 0..SIDE {
        for y in 0..SIDE {
            for x in 0..SIDE {
                let p = [x, y, z].map(|v| (v as f32 + 0.5) / SIDE as f32);
                let v = &mut values[(z * SIDE + y) * SIDE + x];
                let grad = smooth(p) + 0.5 * fine(p);
                *v = 0.6 * (1.0 - *v) + 0.4 * (0.5 + 0.35 * grad);
            }
        }
    }
    let out = normalize_noise(values).into_iter().map(|v| unorm(mech::CLOUD_DETAIL[0] + mech::CLOUD_DETAIL[1] * v)).collect();
    (SIDE as u32, SIDE as u32, SIDE as u32, out)
}

/// The flow that bends the field (256², repeating): the curl of a smooth
/// potential, so it swirls without sources; .xy, 0.5 at rest.
fn cloud_advection() -> Level {
    const SIDE: usize = 256;
    let (low, high) = (perlin2(4, 41), perlin2(8, 42));
    let mut potential = Vec::with_capacity(SIDE * SIDE);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let p = [(x as f32 + 0.5) / SIDE as f32, (y as f32 + 0.5) / SIDE as f32];
            potential.push(low(p) + 0.5 * high(p));
        }
    }
    let at = |x: usize, y: usize| potential[(y % SIDE) * SIDE + x % SIDE];
    let mut flow = Vec::with_capacity(SIDE * SIDE);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let dx = at(x + 1, y) - at(x + SIDE - 1, y);
            let dy = at(x, y + 1) - at(x, y + SIDE - 1);
            flow.push([dy, -dx]);
        }
    }
    let rms = (flow.iter().map(|[a, b]| a * a + b * b).sum::<f32>() / flow.len() as f32).sqrt().max(1e-12);
    let scale = mech::CLOUD_FLOW_RMS / rms;
    let out = flow.iter().flat_map(|[a, b]| [snorm(a * scale), snorm(b * scale), 128, 255]).collect();
    (SIDE as u32, SIDE as u32, 1, out)
}

/// The noise the cloud march offsets its start by (128²): interleaved
/// gradient noise, evenly spread without clumps.
fn march_noise() -> Level {
    const SIDE: u32 = 128;
    let out = (0..SIDE * SIDE)
        .map(|i| {
            let (x, y) = ((i % SIDE) as f32, (i / SIDE) as f32);
            unorm((52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract())
        })
        .collect();
    (SIDE, SIDE, 1, out)
}

/// A level and its box-filtered mips down to 1 texel (a 3D texture halves
/// its depth too, until 1), `channels` bytes per texel.
fn mips(base: Level, channels: usize) -> Vec<Level> {
    let mut levels = vec![base];
    loop {
        let (w, h, d, ref data) = *levels.last().expect("a base level");
        if w == 1 && h == 1 && d == 1 {
            break;
        }
        let (w2, h2, d2) = ((w / 2).max(1), (h / 2).max(1), (d / 2).max(1));
        let mut out = Vec::with_capacity(w2 as usize * h2 as usize * d2 as usize * channels);
        for z in 0..d2 {
            for y in 0..h2 {
                for x in 0..w2 {
                    for c in 0..channels {
                        let (mut sum, mut taps) = (0u32, 0u32);
                        for sz in (z * 2..z * 2 + 2).filter(|&v| v < d) {
                            for sy in (y * 2..y * 2 + 2).filter(|&v| v < h) {
                                for sx in (x * 2..x * 2 + 2).filter(|&v| v < w) {
                                    sum += u32::from(data[((sz * h + sy) * w + sx) as usize * channels + c]);
                                    taps += 1;
                                }
                            }
                        }
                        out.push(((sum + taps / 2) / taps) as u8);
                    }
                }
            }
        }
        levels.push((w2, h2, d2, out));
    }
    levels
}

/// Centre the generated noise and give it unit standard deviation before calibration.
fn normalize_noise(mut values: Vec<f32>) -> Vec<f32> {
    let n = values.len() as f32;
    let mean = values.iter().sum::<f32>() / n;
    let spread = (values.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n).sqrt();
    for v in &mut values {
        *v = if spread > 0.0 { (*v - mean) / spread } else { 0.0 };
    }
    values
}

fn mix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^ (h >> 16)
}

fn hash(a: u32, b: u32, c: u32, seed: u32) -> u32 {
    mix32(a.wrapping_mul(0x9e37_79b1) ^ mix32(b.wrapping_mul(0x85eb_ca77) ^ mix32(c.wrapping_mul(0xc2b2_ae3d) ^ mix32(seed))))
}

/// 0..1 from a hash.
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Two independent standard normal numbers (Box-Muller).
fn gaussian_pair(h: u32) -> (f32, f32) {
    let u1 = unit(mix32(h ^ 0x68e3_1da4)).max(1e-7);
    let u2 = unit(mix32(h ^ 0xb529_7a4d));
    let r = (-2.0 * u1.ln()).sqrt();
    let (s, c) = (TAU * u2).sin_cos();
    (r * c, r * s)
}

fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// A periodic gradient field. Compute its angles once per lattice point.
/// The extra row and column repeat the start, so 0..1 needs no wrap here.
fn perlin2(period: u32, seed: u32) -> impl Fn([f32; 2]) -> f32 {
    let stride = (period + 1) as usize;
    let mut field = Vec::with_capacity(stride * stride);
    for y in 0..=period {
        for x in 0..=period {
            field.push((TAU * unit(hash(x % period, y % period, 0, seed))).sin_cos());
        }
    }
    move |p| {
        let q = p.map(|v| v * period as f32);
        let [x, y] = q.map(|v| v as usize);
        let f = [q[0] - x as f32, q[1] - y as f32];
        let corner = |dx: usize, dy: usize| {
            let (s, c) = field[(y + dy) * stride + x + dx];
            c * (f[0] - dx as f32) + s * (f[1] - dy as f32)
        };
        let (u, v) = (quintic(f[0]), quintic(f[1]));
        let a = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * u;
        let b = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * u;
        (a + (b - a) * v) * std::f32::consts::SQRT_2
    }
}

/// Gradient noise in 3D, as [`perlin2`].
fn perlin3(period: u32, seed: u32) -> impl Fn([f32; 3]) -> f32 {
    const GRADIENTS: [[f32; 3]; 12] = [
        [1.0, 1.0, 0.0], [-1.0, 1.0, 0.0], [1.0, -1.0, 0.0], [-1.0, -1.0, 0.0],
        [1.0, 0.0, 1.0], [-1.0, 0.0, 1.0], [1.0, 0.0, -1.0], [-1.0, 0.0, -1.0],
        [0.0, 1.0, 1.0], [0.0, -1.0, 1.0], [0.0, 1.0, -1.0], [0.0, -1.0, -1.0],
    ];
    let stride = (period + 1) as usize;
    let mut field = Vec::with_capacity(stride.pow(3));
    for z in 0..=period {
        for y in 0..=period {
            for x in 0..=period {
                let h = hash(x % period, y % period, z % period, seed);
                field.push(GRADIENTS[(h % 12) as usize]);
            }
        }
    }
    move |p| {
        let q = p.map(|v| v * period as f32);
        let [x, y, z] = q.map(|v| v as usize);
        let f = [q[0] - x as f32, q[1] - y as f32, q[2] - z as f32];
        let corner = |[dx, dy, dz]: [usize; 3]| {
            let g = field[((z + dz) * stride + y + dy) * stride + x + dx];
            g[0] * (f[0] - dx as f32) + g[1] * (f[1] - dy as f32) + g[2] * (f[2] - dz as f32)
        };
        let w = f.map(quintic);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let x00 = lerp(corner([0, 0, 0]), corner([1, 0, 0]), w[0]);
        let x10 = lerp(corner([0, 1, 0]), corner([1, 1, 0]), w[0]);
        let x01 = lerp(corner([0, 0, 1]), corner([1, 0, 1]), w[0]);
        let x11 = lerp(corner([0, 1, 1]), corner([1, 1, 1]), w[0]);
        lerp(lerp(x00, x10, w[1]), lerp(x01, x11, w[1]), w[2])
    }
}

/// Nearest feature point in a 3 by 3 neighbourhood. Points just across
/// the periodic boundary borrow the seed of their wrapped cell.
fn worley2(period: u32, seed: u32) -> impl Fn([f32; 2]) -> f32 {
    let stride = period as usize + 2;
    let mut points = Vec::with_capacity(stride * stride);
    for y in -1..=period as i32 {
        for x in -1..=period as i32 {
            let h = hash(x.rem_euclid(period as i32) as u32, y.rem_euclid(period as i32) as u32, 0, seed);
            points.push([x as f32 + unit(h), y as f32 + unit(mix32(h))]);
        }
    }
    move |p| {
        let [x, y] = p.map(|v| v * period as f32);
        let mut best = 1.0_f32;
        for row in y as usize..y as usize + 3 {
            let start = row * stride + x as usize;
            for [px, py] in &points[start..start + 3] {
                let dx = *px - x;
                let dy = *py - y;
                best = best.min(dx * dx + dy * dy);
            }
        }
        best.sqrt()
    }
}

/// Accumulate one octave of the repeating cell field into a grid. Visit
/// each point once, updating only texels closer than one cell (the range
/// of `sqrt(distance_squared).min(1.0)`). Include one cell across each seam.
fn add_cells<const SIDE: usize>(period: i32, seed: u32, weight: f32, values: &mut [f32]) {
    let mut distance = vec![1.0_f32; values.len()];
    let q: [f32; SIDE] = std::array::from_fn(|i| (i as f32 + 0.5) / SIDE as f32 * period as f32);
    let step = SIDE as f32 / period as f32;
    let span = |c: f32| {
        let lo = ((c - 1.0) * step) as usize;
        let hi = ((c + 1.0) * step).ceil() as usize;
        lo.min(SIDE)..hi.min(SIDE)
    };
    for z in -1..=period {
        for y in -1..=period {
            for x in -1..=period {
                let w = [x, y, z].map(|v| v.rem_euclid(period) as u32);
                let h = hash(w[0], w[1], w[2], seed);
                let fx = x as f32 + unit(h);
                let fy = y as f32 + unit(mix32(h));
                let fz = z as f32 + unit(mix32(mix32(h)));
                let xs = span(fx);
                for k in span(fz) {
                    let dz = fz - q[k];
                    for j in span(fy) {
                        let dy = fy - q[j];
                        if dy * dy + dz * dz >= 1.0 { continue; }
                        let row = (k * SIDE + j) * SIDE + xs.start;
                        for (best, &qx) in distance[row..row + xs.len()].iter_mut().zip(&q[xs.clone()]) {
                            let dx = fx - qx;
                            *best = best.min(dx * dx + dy * dy + dz * dz);
                        }
                    }
                }
            }
        }
    }
    for (v, d2) in values.iter_mut().zip(distance) {
        *v += weight * d2.sqrt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Byte offset of `layer`'s top level in [`water_normals`] output.
    fn layer_bytes(size: u32) -> usize {
        let mut total = 0;
        let mut s = size;
        loop {
            total += (s * s * 4) as usize;
            if s == 1 {
                return total;
            }
            s /= 2;
        }
    }

    #[test]
    fn water_frames_loop_tile_and_ripple() {
        let (size, frames) = (128, crate::water::FRAMES);
        let water = WaterFrames::new(size);
        let data: Vec<u8> = (0..frames).flat_map(|i| water.frame(i)).collect();
        let layer = layer_bytes(size);
        assert_eq!(data.len(), layer * frames as usize);
        let top = |f: usize| &data[f * layer..f * layer + (size * size * 4) as usize];
        // Frame 25 is frame 1 again: the loop has no seam.
        assert_eq!(top(0), top(24));
        // Neighbouring frames move a little, not a lot.
        let diff = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).abs()).sum::<i32>() as f32 / a.len() as f32;
        let step = diff(top(0), top(1));
        assert!(step > 0.5 && step < 20.0, "frame step {step}");
        // Normals vary (not flat) with a mean about level, X in .w, Y in .y.
        let px = top(5);
        let mean = |c: usize| px.chunks_exact(4).map(|p| p[c] as f32).sum::<f32>() / (size * size) as f32;
        assert!((mean(1) - 127.5).abs() < 8.0 && (mean(3) - 127.5).abs() < 8.0);
        let spread = px.chunks_exact(4).map(|p| (p[3] as f32 - mean(3)).powi(2)).sum::<f32>() / (size * size) as f32;
        assert!(spread.sqrt() > 10.0, "normal X spread {}", spread.sqrt());
        // Tileable: the seam across the wrap is no bigger than inside.
        let row = |y: u32, x: u32| px[((y * size + x) * 4 + 3) as usize] as i32;
        let seam: i32 = (0..size).map(|y| (row(y, size - 1) - row(y, 0)).abs()).sum();
        let inner: i32 = (0..size).map(|y| (row(y, size / 2 - 1) - row(y, size / 2)).abs()).sum();
        assert!(seam < inner * 2 + size as i32, "seam {seam} inner {inner}");
        // The far mips are rougher than the top.
        let last = &data[layer - 4..layer];
        assert!(last[0] > px[0], "1x1 roughness {} top {}", last[0], px[0]);
    }

    #[test]
    fn water_slopes_have_their_strength_over_the_whole_loop() {
        for size in [crate::water::SIZE / 2, crate::water::SIZE] {
            let water = WaterFrames::new(size);
            let slopes: Vec<_> = (0..crate::water::FRAMES).map(|i| water.slopes(i)).collect();
            let power: f64 = slopes.iter().flat_map(|(x, y)| x.iter().chain(y)).map(|v| f64::from(v * v)).sum();
            let rms = (power / (slopes.len() as f64 * f64::from(size * size) * 2.0)).sqrt();
            let strength = rms * f64::from(water.scale) / f64::from(mech::WATER_PROC_SLOPE_RMS);
            assert!((strength - 1.0).abs() < 2e-3, "{size}: {strength}");
        }
    }

    #[test]
    fn fallback_cloud_coverage_matches_the_measured_field() {
        let (w, h, d, field) = cloud_field();
        let area = (w * h) as usize;
        // Measure the area with cloud at any height before applying detail.
        for (cover, least, most) in [(0.5f32, 0.0, 0.08), (0.75, 0.75, 0.99), (0.91, 0.99, 1.0)] {
            let cut = unorm(cover * cover);
            let clouded = (0..area).filter(|i| (0..d as usize).any(|y| field[y * area + i] < cut)).count();
            let share = clouded as f32 / area as f32;
            assert!((least..=most).contains(&share), "cover {cover}: {share}");
        }
    }

    #[test]
    fn cloud_cells_match_point_search_at_periodic_seams() {
        const SIDE: usize = 8;
        let mut values = vec![0.0; SIDE.pow(3)];
        add_cells::<SIDE>(4, 31, 1.0, &mut values);
        // Independent point-by-point search, including all periodic images
        // within one cell of the grid. Compare before byte quantization.
        let mut points = Vec::new();
        for z in -1_i32..=4 {
            for y in -1_i32..=4 {
                for x in -1_i32..=4 {
                    let [a, b, c] = [x, y, z].map(|i| i.rem_euclid(4) as u32);
                    let h = hash(a, b, c, 31);
                    points.push([x as f32 + unit(h), y as f32 + unit(mix32(h)), z as f32 + unit(mix32(mix32(h)))]);
                }
            }
        }
        for (i, sample) in values.into_iter().enumerate() {
            let q = [i % SIDE, i / SIDE % SIDE, i / (SIDE * SIDE)].map(|x| (x as f32 + 0.5) * 0.5);
            let expected = points.iter().map(|p| {
                (0..3).map(|axis| (p[axis] - q[axis]).powi(2)).sum::<f32>().sqrt()
            }).fold(1.0, f32::min);
            assert_eq!(sample, expected, "voxel {i}");
        }
    }

    #[test]
    fn cloud_textures_have_full_mip_chains() {
        for (id, dims, rgba) in [
            ("rbxasset://sky/clouds.dds", (256, 256, 32), false),
            ("rbxasset://sky/cloudDetail3D.dds", (64, 64, 64), false),
            ("rbxasset://sky/cloudAdvection.dds", (256, 256, 1), true),
            ("rbxasset://sky/bn.dds", (128, 128, 1), false),
        ] {
            let (levels, is_rgba) = cloud_texture(id).expect(id);
            assert_eq!(is_rgba, rgba, "{id}");
            let (w, h, d, _) = &levels[0];
            assert_eq!((*w, *h, *d), dims, "{id}");
            let (lw, lh, ld, last) = levels.last().unwrap();
            assert_eq!((*lw, *lh, *ld), (1, 1, 1), "{id}");
            let bpp = if rgba { 4 } else { 1 };
            for (w, h, d, data) in &levels {
                assert_eq!(data.len(), (w * h * d) as usize * bpp, "{id}");
            }
            assert_eq!(last.len(), bpp);
        }
        assert!(cloud_texture("rbxasset://sky/other.dds").is_none());
    }

    #[test]
    fn inverse_fft_of_one_bin_is_a_wave() {
        let fft = Fft::new(8);
        let mut re = vec![0.0; 8];
        let mut im = vec![0.0; 8];
        re[1] = 1.0;
        fft.inverse(&mut re, &mut im);
        for (x, (r, i)) in re.iter().zip(&im).enumerate() {
            let (s, c) = (TAU * x as f32 / 8.0).sin_cos();
            assert!((r - c).abs() < 1e-5 && (i - s).abs() < 1e-5);
        }
    }
}
