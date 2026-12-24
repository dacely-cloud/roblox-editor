//! The two lanes of the legacy solver (velocity v, position p; DUAL §0.3), side by
//! side in one register: what the kernels of dual.rs and linsys.rs compute with.
//! Written with arrays and plain operators, which become f64x2 / f32x4 operations in
//! WebAssembly as on the desktop. The order of operations is part of the result.

use std::ops::{Add, Mul, Sub};

use glam::Vec4;

/// One f64 value per lane.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[repr(C, align(16))]
pub struct Pair(pub [f64; 2]);

/// One side of a row, or a body's correction: (lin v, lin p, ang v, ang p) over x, y, z.
pub type Side = [Vec4; 3];

impl Pair {
    pub const ZERO: Pair = Pair([0.0; 2]);

    #[inline(always)]
    pub fn each(self, o: Pair, f: impl Fn(f64, f64) -> f64) -> Pair {
        Pair([f(self.0[0], o.0[0]), f(self.0[1], o.0[1])])
    }

    /// The first two of `v`.
    #[inline(always)]
    pub fn widen(v: Vec4) -> Pair {
        Pair([v.x as f64, v.y as f64])
    }

    /// (v, p, v, p) in f32.
    #[inline(always)]
    pub fn narrow(self) -> Vec4 {
        let [v, p] = self.0.map(|x| x as f32);
        Vec4::new(v, p, v, p)
    }

    /// self / d; 0 where d is 0.
    #[inline(always)]
    pub fn over(self, d: Pair) -> Pair {
        self.each(d, |x, d| if d != 0.0 { x / d } else { 0.0 })
    }

    /// Within its bounds. Written out: `f64::max` and `f64::min` are calls into a
    /// maths library in WebAssembly, and this runs for every row of every sweep.
    #[inline(always)]
    pub fn within(self, lo: Pair, hi: Pair) -> Pair {
        self.each(lo, |x, lo| if x > lo { x } else { lo }).each(hi, |x, hi| if x < hi { x } else { hi })
    }
}

impl Add for Pair {
    type Output = Pair;
    #[inline(always)]
    fn add(self, o: Pair) -> Pair {
        self.each(o, |a, b| a + b)
    }
}

impl Sub for Pair {
    type Output = Pair;
    #[inline(always)]
    fn sub(self, o: Pair) -> Pair {
        self.each(o, |a, b| a - b)
    }
}

impl Mul for Pair {
    type Output = Pair;
    #[inline(always)]
    fn mul(self, o: Pair) -> Pair {
        self.each(o, |a, b| a * b)
    }
}

/// Linear + angular part per lane, in the first two (and again in the others).
#[inline(always)]
pub fn sum_lanes(v: Vec4) -> Vec4 {
    v + Vec4::new(v.z, v.w, v.x, v.y)
}

/// Bodies' corrections u while the rows of the connectors between them act on them:
/// read once, changed in place, written back when other bodies' turn comes.
pub struct Held {
    pair: [u32; 2],
    at: [Side; 2],
}

impl Held {
    /// `pair` holds indices into `u`; one beyond it is a side that does not move.
    #[inline(always)]
    pub fn take(u: &[Side], pair: [u32; 2]) -> Held {
        Held { pair, at: pair.map(|b| u.get(b as usize).copied().unwrap_or_default()) }
    }

    #[inline(always)]
    pub fn put(&self, u: &mut [Side]) {
        for (b, at) in self.pair.iter().zip(&self.at) {
            if let Some(u) = u.get_mut(*b as usize) {
                *u = *at;
            }
        }
    }

    #[inline(always)]
    pub fn turn_to(&mut self, u: &mut [Side], pair: [u32; 2]) {
        if pair != self.pair {
            self.put(u);
            *self = Held::take(u, pair);
        }
    }

    /// J·u per lane.
    #[inline(always)]
    pub fn dot(&self, j: &[Side; 2]) -> Pair {
        let mut s = Vec4::ZERO;
        for (j, u) in j.as_flattened().iter().zip(self.at.as_flattened()) {
            s += *j * *u;
        }
        Pair::widen(sum_lanes(s))
    }

    /// u += change, side A first (both may be the same body).
    #[inline(always)]
    pub fn add(&mut self, change: impl Fn(usize, usize) -> Vec4) {
        for i in 0..3 {
            self.at[0][i] += change(0, i);
        }
        if self.pair[0] == self.pair[1] {
            self.at[1] = self.at[0];
        }
        for i in 0..3 {
            self.at[1][i] += change(1, i);
        }
        if self.pair[0] == self.pair[1] {
            self.at[0] = self.at[1];
        }
    }

    /// u += d·W.
    #[inline(always)]
    pub fn push(&mut self, d: Pair, w: &[Side; 2]) {
        let d = d.narrow();
        self.add(|side, i| d * w[side][i]);
    }
}
