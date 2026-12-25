//! What is gone or another from one picture of a recording to the next: an
//! effect that ends within a frame, a glow whose pattern is exchanged, a thing
//! that leaves without a way. A person sees it as a fault at once, and a look at
//! single pictures or at two of them a second shows nothing.
//!
//! Whatever moves changes a spot over several pictures, or the spots beside it
//! in the pictures before and after. A jump changes it once. The picture that
//! is written to the file is judged, so it makes no difference what jumped.
//! Light that flares up is no jump, and neither is its going back to what was
//! there, unless it flares up elsewhere at the same moment. A cut of the camera is known to `movement.rs`, which leaves it out.
use serde_json::{json, Value};
use std::collections::VecDeque;

/// Squares across the picture that are compared.
const ACROSS: usize = 96;
/// Every so many pixels one is read, along both sides.
const APART: usize = 3;
/// Steps of the 255 that a square changes by in a jump, and how many times more than it and
/// the squares `BESIDE` it do in the pictures before and after.
const STEP: f32 = 12.0;
const TIMES: f32 = 2.5;
const BESIDE: usize = 2;
/// A square that gets so much brighter flares up.
const FLARE: f32 = 6.0;
/// Seconds within which a flare is over, and how near the square is then to what it was.
const FLASH: f64 = 0.35;
const NEAR: f32 = 10.0;
/// The share of the picture that jumps for a person to see it.
const SHARE: f32 = 0.04;
/// Below this rate everything that moves fast would count.
const RATE: f64 = 20.0;
/// Jumps closer than this are told as one row, and the most rows.
const TOGETHER: f64 = 0.5;
const ROWS: usize = 12;

/// The mean colours of the squares.
type Small = Vec<[f32; 3]>;

struct Jump {
    t: f64,
    share: f32,
    /// The middle of what jumped, in shares of the picture.
    middle: [f32; 2],
}

#[derive(Default)]
pub(super) struct Jumps {
    past: VecDeque<(f64, Small)>,
    found: Vec<Jump>,
}

impl Jumps {
    /// One picture of the file, at second `t` of it.
    pub(super) fn picture(&mut self, bytes: &[u8], stride: usize, [w, h]: [u32; 2], t: f64) {
        let (w, h) = (w as usize, h as usize);
        let down = (ACROSS * h / w.max(1)).max(2);
        self.past.push_back((t, softened(shrunk(bytes, stride, [w, h], down), down)));
        while self.past.len() > 4 && self.past.front().is_some_and(|(first, _)| t - first > FLASH + 0.1) {
            self.past.pop_front();
        }
        // The one before the last is judged, for a jump is seen by what follows it.
        let count = self.past.len();
        if count >= 3 && t - self.past[count - 2].0 <= 1.0 / RATE {
            self.found.extend(self.judged(count - 2, down));
        }
    }

    fn judged(&self, at: usize, down: usize) -> Option<Jump> {
        let small = |i: usize| &self.past[i].1;
        let (t, now) = (&self.past[at].0, small(at));
        let step = changes(small(at - 1), now);
        let many = step.iter().filter(|step| **step > STEP).count();
        let enough = |n: usize| n as f32 >= SHARE * now.len() as f32;
        if !enough(many) {
            return None;
        }
        let after = beside(&changes(now, small(at + 1)), down);
        let before = if at >= 2 { beside(&changes(small(at - 2), small(at - 1)), down) } else { vec![0.0; now.len()] };
        let light = |pixel: &[f32; 3]| pixel.iter().sum::<f32>() / 3.0;
        let jumped = |i: &usize| step[*i] > STEP && step[*i] > TIMES * before[*i].max(after[*i]);
        let (flares, others): (Vec<usize>, Vec<usize>) = (0..now.len()).filter(jumped).partition(|i| light(&now[*i]) > light(&small(at - 1)[*i]) + FLARE);
        // What goes out here while it lights up there is no flash that ends, but a pattern that hops.
        let hops = enough(flares.len());
        let back = |i: usize| (0..at - 1).any(|old| t - self.past[old].0 <= FLASH + 1e-6 && change(&small(old)[i], &now[i]) < NEAR);
        let (mut n, mut x, mut y) = (0, 0.0, 0.0);
        for i in others.into_iter().filter(|i| hops || !back(*i)) {
            n += 1;
            x += ((i % ACROSS) as f32 + 0.5) / ACROSS as f32;
            y += ((i / ACROSS) as f32 + 0.5) / down as f32;
        }
        enough(n).then(|| Jump { t: *t, share: n as f32 / now.len() as f32, middle: [x / n as f32, y / n as f32] })
    }

    /// The jumps that none of the camera's `cuts` made, from the second `lead` on, which is their second 0.
    pub(super) fn report(&self, cuts: &[f64], lead: f64) -> Vec<Value> {
        let mut rows: Vec<(f64, usize, &Jump)> = Vec::new();
        for jump in self.found.iter().filter(|jump| jump.t > lead + 1e-6 && !cuts.iter().any(|cut| (cut - jump.t).abs() < 0.5 / RATE)) {
            match rows.last_mut().filter(|(to, ..)| jump.t - *to <= TOGETHER) {
                Some((to, times, largest)) => {
                    (*to, *times) = (jump.t, *times + 1);
                    if jump.share > largest.share {
                        *largest = jump;
                    }
                }
                None => rows.push((jump.t, 1, jump)),
            }
        }
        // The largest are told, in the order of the film.
        rows.sort_by(|a, b| b.2.share.total_cmp(&a.2.share));
        rows.truncate(ROWS);
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let round = |t: f64| ((t - lead) * 100.0).round() / 100.0;
        let share = |v: f32| (f64::from(v) * 100.0).round() / 100.0;
        rows.into_iter()
            .map(|(to, times, jump)| json!({ "at": round(jump.t), "to": round(to), "times": times, "share": share(jump.share), "middle": jump.middle.map(share) }))
            .collect()
    }
}

fn change(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

fn changes(a: &Small, b: &Small) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| change(a, b)).collect()
}

/// The mean colours of the picture's squares, `ACROSS` by `down` of them.
fn shrunk(bytes: &[u8], stride: usize, [w, h]: [usize; 2], down: usize) -> Small {
    let column: Vec<usize> = (0..w).step_by(APART).map(|x| x * ACROSS / w).collect();
    let mut sums = vec![[0u32; 4]; ACROSS * down];
    for y in (0..h).step_by(APART) {
        let sums = &mut sums[y * down / h * ACROSS..][..ACROSS];
        for (pixel, x) in bytes[y * stride..][..w * 4].chunks_exact(4).step_by(APART).zip(&column) {
            for channel in 0..3 {
                sums[*x][channel] += u32::from(pixel[channel]);
            }
            sums[*x][3] += 1;
        }
    }
    sums.into_iter().map(|[a, b, c, n]| [a, b, c].map(|v| v as f32 / n.max(1) as f32)).collect()
}

/// The squares with what lies beside them mixed in, twice, so that a fine edge that moves by a square is none.
fn softened(mut small: Small, down: usize) -> Small {
    for _ in 0..2 {
        for (step, along) in [(1, ACROSS), (ACROSS, down)] {
            small = (0..small.len())
                .map(|i| {
                    let place = i / step % along;
                    let (a, b) = (if place > 0 { i - step } else { i }, if place + 1 < along { i + step } else { i });
                    std::array::from_fn(|c| (small[a][c] + small[i][c] + small[b][c]) / 3.0)
                })
                .collect();
        }
    }
    small
}

/// The largest value among the squares `BESIDE` each.
fn beside(values: &[f32], down: usize) -> Vec<f32> {
    let mut most = values.to_vec();
    for (step, along) in [(1, ACROSS), (ACROSS, down)] {
        most = (0..most.len())
            .map(|i| {
                let place = i / step % along;
                let (low, high) = (place.saturating_sub(BESIDE), (place + BESIDE).min(along - 1));
                (low..=high).map(|at| most[i - place * step + at * step]).fold(0.0, f32::max)
            })
            .collect();
    }
    most
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [480, 270];

    /// A dark picture with a bright disc at a place and of a strength.
    fn disc(x: f32, strength: f32) -> Vec<u8> {
        let [w, h] = SIZE;
        (0..w * h)
            .flat_map(|i| {
                let away = ((i % w) as f32 - x * w as f32).hypot((i / w) as f32 - 135.0) / 70.0;
                let v = 20.0 + 200.0 * strength * (1.0 - away).max(0.0);
                [v as u8, v as u8, (v / 2.0) as u8, 255]
            })
            .collect()
    }

    fn told(frames: impl IntoIterator<Item = (f32, f32)>, cuts: &[f64]) -> Vec<Value> {
        let mut jumps = Jumps::default();
        for (i, (x, strength)) in frames.into_iter().enumerate() {
            jumps.picture(&disc(x, strength), SIZE[0] as usize * 4, SIZE, i as f64 / 30.0);
        }
        jumps.report(cuts, 0.0)
    }

    #[test]
    fn a_thing_that_is_gone_within_a_picture_is_told_and_one_that_moves_or_fades_is_not() {
        let gone = told((0..40).map(|i| (0.25, if i < 20 { 1.0 } else { 0.0 })), &[]);
        assert_eq!(gone.len(), 1, "{gone:?}");
        assert_eq!((&gone[0]["at"], &gone[0]["times"], &gone[0]["middle"]), (&json!(0.67), &json!(1), &json!([0.25, 0.5])));
        assert!(told((0..40).map(|i| (0.25, if i < 20 { 1.0 } else { 0.0 })), &[20.0 / 30.0]).is_empty(), "the camera's cut");
        assert!(told((0..40).map(|i| (0.02 * i as f32, 1.0)), &[]).is_empty(), "it flies across");
        assert!(told((0..40).map(|i| (0.5, (1.0 - i as f32 / 10.0).max(0.0))), &[]).is_empty(), "it fades");
    }

    #[test]
    fn a_flash_is_none_and_a_pattern_that_keeps_changing_is_one_row() {
        assert!(told((0..40).map(|i| (0.5, if (20..24).contains(&i) { 1.0 } else { 0.0 })), &[]).is_empty());
        let places = [0.2, 0.7, 0.4, 0.9, 0.55, 0.3];
        let row = told((0..60).map(|i| (if i < 20 { 0.5 } else { places[i / 5 % 6] }, 1.0)), &[]);
        assert_eq!(row.len(), 1, "{row:?}");
        assert!(row[0]["times"].as_u64() > Some(3), "{row:?}");
    }
}
