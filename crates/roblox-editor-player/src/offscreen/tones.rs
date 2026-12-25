//! How much of the range from black to white a recording uses, and how much
//! colour: a world in which nothing is bright looks flat and unlit, and its
//! maker, who has looked at it for long, no longer sees that.
//!
//! One picture a second is measured as it is written to the file. Black is left
//! out, for bars are none of the picture. The result is a list of numbers for
//! each shot, and what to say of them is decided by whoever reads it.
use serde_json::{json, Value};

/// Seconds from one measured picture to the next.
const EVERY: f64 = 1.0;
/// Every so many pixels one is read, along both sides.
const APART: usize = 4;
/// What is no brighter than this is a bar or nothing at all.
const BLACK: u8 = 4;
/// The least share of a picture that has to be left to be measured.
const LEFT: f32 = 0.02;

/// The brightness of 255 below which 1, 50, 99 and 99.9 % of a picture lie, and its mean colour.
type Tone = [f32; 5];

#[derive(Default)]
pub(super) struct Tones {
    next: f64,
    seen: Vec<(f64, Tone)>,
}

impl Tones {
    /// One picture of the file, at second `t` of it. A new shot after a cut is measured soon.
    pub(super) fn picture(&mut self, bytes: &[u8], stride: usize, size: [u32; 2], t: f64, cut: Option<f64>) {
        let fresh = cut.is_some_and(|cut| self.seen.last().is_none_or(|(last, _)| *last < cut));
        if t + 1e-6 < self.next && !fresh {
            return;
        }
        self.next = t + EVERY;
        self.seen.extend(measured(bytes, stride, size).map(|tone| (t, tone)));
    }

    /// The middle one of each number for every shot between the camera's `cuts`, from the second `lead` on.
    pub(super) fn report(&self, cuts: &[f64], lead: f64) -> Vec<Value> {
        let mut shots: Vec<(f64, Vec<(f64, Tone)>)> = Vec::new();
        for (t, tone) in self.seen.iter().filter(|(t, _)| *t + 1e-6 >= lead) {
            let from = cuts.iter().rev().copied().find(|cut| *cut <= *t + 1e-6).unwrap_or(lead).max(lead);
            match shots.last_mut().filter(|(start, _)| *start == from) {
                Some((_, own)) => own.push((*t, *tone)),
                None => shots.push((from, vec![(*t, *tone)])),
            }
        }
        let second = |t: f64| ((t - lead) * 100.0).round() / 100.0;
        shots
            .into_iter()
            .map(|(from, own)| {
                let middle = |i: usize| {
                    let mut all: Vec<f32> = own.iter().map(|(_, tone)| tone[i]).collect();
                    all.sort_by(f32::total_cmp);
                    all[all.len() / 2].round() as u32
                };
                let to = cuts.iter().copied().find(|cut| *cut > from).unwrap_or(own[own.len() - 1].0);
                json!({ "from": second(from), "to": second(to), "dark": middle(0), "middle": middle(1), "bright": middle(2), "peak": middle(3), "colour": middle(4) })
            })
            .collect()
    }
}

fn measured(bytes: &[u8], stride: usize, [w, h]: [u32; 2]) -> Option<Tone> {
    let (w, h) = (w as usize, h as usize);
    let mut counts = [0usize; 256];
    let (mut n, mut all, mut colour) = (0usize, 0usize, 0usize);
    for y in (0..h).step_by(APART) {
        for pixel in bytes[y * stride..][..w * 4].chunks_exact(4).step_by(APART) {
            let (low, high) = (pixel[0].min(pixel[1]).min(pixel[2]), pixel[0].max(pixel[1]).max(pixel[2]));
            all += 1;
            if high > BLACK {
                n += 1;
                colour += usize::from(high - low);
                // (red and blue weigh the same, for either may come first)
                counts[(usize::from(pixel[0]) * 14 + usize::from(pixel[1]) * 72 + usize::from(pixel[2]) * 14) / 100] += 1;
            }
        }
    }
    if (n as f32) < LEFT * all as f32 || n == 0 {
        return None;
    }
    let below = |share: f64| {
        let mut left = (share * n as f64).ceil() as usize;
        counts.iter().position(|count| {
            left = left.saturating_sub(*count);
            left == 0
        })
    };
    Some([below(0.01)? as f32, below(0.5)? as f32, below(0.99)? as f32, below(0.999)? as f32, colour as f32 / n as f32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shot_tells_its_range_without_its_bars() {
        let mut tones = Tones::default();
        // Half of it a bar, the rest dark, with a small light in the second shot.
        for i in 0..90u32 {
            let lamp = i >= 40;
            let bytes: Vec<u8> = (0..200 * 100u32)
                .flat_map(|at| match (at / 200, at % 200) {
                    (0..50, _) => [0, 0, 0, 255],
                    (_, 0..8) if lamp => [250, 250, 250, 255],
                    _ => [10, 30, 10, 255],
                })
                .collect();
            tones.picture(&bytes, 800, [200, 100], f64::from(i) / 30.0, lamp.then_some(40.0 / 30.0));
        }
        let told = tones.report(&[40.0 / 30.0], 0.0);
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!((&told[0]["middle"], &told[0]["bright"], &told[0]["colour"]), (&json!(24), &json!(24), &json!(20)));
        assert_eq!((&told[1]["from"], &told[1]["middle"], &told[1]["bright"]), (&json!(1.33), &json!(24), &json!(250)));
    }
}
