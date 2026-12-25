//! Whether what a picture is about can be told from what is around it: a black
//! figure before black rock is lost, however much a lamp beside it shines, and
//! its maker, who knows where it stands, no longer sees that.
//!
//! A figure that has its outline can still have lost its colour: a face so dark, or
//! so green under a green lamp, that nobody can say what skin it has. So a second
//! picture of the same moment shows only the paint of things, without any light, and
//! what arrives is held against that. A dark skin is held against its own dark paint.
//!
//! It is measured on the first picture of each pair of `Movement`, for the
//! character or thing that has the middle of the picture. The result is a list
//! of numbers for each shot; what to say of them is decided by whoever reads it.
use super::movement::FINE;
use serde_json::{json, Value};

/// Steps of 255 in one channel, or in brightness, from which an edge is seen on a phone.
const EDGE: f32 = 16.0;
/// What is no brighter than this in any channel looks black.
const BLACK: f32 = 24.0;
/// Paint darker than this looks nearly the same with and without light, so nothing is said of it.
const PALE: f32 = 40.0;
/// The share of its own brightness, both counted as light, below which a paint is too dark to be named.
const ARRIVES: f32 = 0.12;
/// How far the colour of light may turn a paint, in steps of Lab at equal brightness. On skin a candle
/// or a low sun turns it 15 to 30 steps, a green, blue or red lamp alone 45 to 70.
const TURNED: f32 = 34.0;
/// Fewer small pixels than this say nothing of a colour.
const ENOUGH: usize = 40;

/// The main thing of one picture.
#[derive(Clone, Debug)]
pub(super) struct Read {
    t: f64,
    path: String,
    person: bool,
    /// How much of the picture it has.
    share: f32,
    /// Its middle brightness, the one of its brightest tenth, and the middle one of what is right beside it.
    light: f32,
    lit: f32,
    around: f32,
    /// How much of its outline differs from what is behind it, and how much of it is black.
    edge: f32,
    black: f32,
    colour: Option<Colour>,
}

/// How the paint of the main thing arrives in the picture.
#[derive(Clone, Copy, Debug)]
struct Colour {
    /// It was looked at on its head alone.
    head: bool,
    /// The shares of its paint that are too dark, and turned too far by the colour of the light.
    dark: f32,
    turned: f32,
    /// Its own paint and what is seen of it, in the middle, as red, green and blue.
    paint: Cell,
    seen: Cell,
}

type Cell = [f32; 3];

fn brightness(of: &Cell) -> f32 {
    // (red and blue weigh the same, for either may come first)
    of[0] * 0.14 + of[1] * 0.72 + of[2] * 0.14
}

/// Light in place of a value of the picture.
fn linear(of: &Cell) -> Cell {
    of.map(|v| (v / 255.0).powf(2.2))
}

/// The two colour axes of Lab for light of this colour, at one brightness for all.
fn hue(light: &Cell) -> [f32; 2] {
    let [r, g, b] = *light;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.9505;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.089;
    let root = |v: f32| (v / y.max(1e-6) * 0.2).cbrt();
    [500.0 * (root(x) - root(y)), 200.0 * (root(y) - root(z))]
}

impl Read {
    /// Holds what the picture `seen` shows of the thing against its own `paint`: on the pixels of its
    /// `head` when enough of them are there, or else on all of it.
    pub(super) fn colour(&mut self, seen: &[Cell], paint: &[Cell], own: &[bool], head: Option<&[bool]>, [cols, _]: [usize; 2], blue_first: bool) {
        let ordered = |of: &Cell| if blue_first { [of[2], of[1], of[0]] } else { *of };
        let across = cols * FINE;
        let inside = |at: &usize| own.get(at / across / FINE * cols + at % across / FINE).copied().unwrap_or(false);
        let told = |at: &usize| paint[*at].iter().any(|v| *v >= PALE);
        let all: Vec<usize> = (0..seen.len().min(paint.len())).filter(inside).filter(told).collect();
        let face: Vec<usize> = all.iter().copied().filter(|at| head.is_some_and(|head| head[*at])).collect();
        let on_head = face.len() >= ENOUGH;
        let pixels = if on_head { face } else { all };
        if pixels.len() < ENOUGH {
            return;
        }
        let (mut dark, mut turned) = (0usize, 0usize);
        for at in &pixels {
            let (there, here) = (linear(&ordered(&paint[*at])), linear(&ordered(&seen[*at])));
            let light = |of: &Cell| 0.2126 * of[0] + 0.7152 * of[1] + 0.0722 * of[2];
            if light(&here) < ARRIVES * light(&there) {
                dark += 1;
                continue;
            }
            let (a, b) = (hue(&there), hue(&here));
            turned += usize::from((a[0] - b[0]).hypot(a[1] - b[1]) > TURNED);
        }
        let middle = |of: &[Cell]| [0, 1, 2].map(|channel| at_share(pixels.iter().map(|at| ordered(&of[*at])[channel]).collect(), 0.5));
        let count = pixels.len() as f32;
        self.colour = Some(Colour { head: on_head, dark: dark as f32 / count, turned: turned as f32 / count, paint: middle(paint), seen: middle(seen) });
    }
}

fn at_share(mut all: Vec<f32>, share: f32) -> f32 {
    all.sort_by(f32::total_cmp);
    all.get(((all.len() as f32 * share) as usize).min(all.len().saturating_sub(1))).copied().unwrap_or(0.0)
}

/// `small` has `FINE` pixels along each side of a cell, `own` marks the cells of the thing.
/// Nothing for a thing without an outline in the picture.
pub(super) fn read(small: &[Cell], own: &[bool], [cols, rows]: [usize; 2], t: f64, path: &str, person: bool) -> Option<Read> {
    let pixels = |cell: usize| {
        let (x, y) = (cell % cols * FINE, cell / cols * FINE);
        (0..FINE * FINE).filter_map(move |k| small.get((y + k / FINE) * cols * FINE + x + k % FINE))
    };
    let mean = |cell: usize| {
        let sum = pixels(cell).fold([0.0; 3], |sum: Cell, p| [sum[0] + p[0], sum[1] + p[1], sum[2] + p[2]]);
        sum.map(|v| v / (FINE * FINE) as f32)
    };
    let (mut edges, mut seen) = (0usize, 0usize);
    let mut beside = vec![false; own.len()];
    for cell in (0..own.len()).filter(|cell| own[*cell]) {
        let (x, y) = ((cell % cols) as isize, (cell / cols) as isize);
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            // The next cell still holds some of the thing, so the one after it counts too.
            let behind = [1, 2].into_iter().filter_map(|far| {
                let (x, y) = (x + dx * far, y + dy * far);
                let inside = (0..cols as isize).contains(&x) && (0..rows as isize).contains(&y);
                inside.then(|| y as usize * cols + x as usize)
            });
            let behind: Vec<usize> = behind.take_while(|next| !own[*next]).collect();
            if behind.is_empty() {
                continue;
            }
            let here = mean(cell);
            seen += 1;
            edges += usize::from(behind.iter().any(|next| {
                let there = mean(*next);
                (brightness(&here) - brightness(&there)).abs() >= EDGE || here.iter().zip(there).any(|(a, b)| (a - b).abs() >= EDGE)
            }));
            behind.iter().for_each(|next| beside[*next] = true);
        }
    }
    if seen == 0 {
        return None;
    }
    let of = |cells: &[bool]| -> Vec<Cell> { (0..cells.len()).filter(|cell| cells[*cell]).flat_map(pixels).copied().collect() };
    let (inside, outside) = (of(own), of(&beside));
    let tones = |of: &[Cell]| of.iter().map(brightness).collect::<Vec<f32>>();
    let dark = inside.iter().filter(|p| p.iter().all(|v| *v <= BLACK)).count();
    Some(Read {
        t,
        path: path.to_owned(),
        person,
        share: own.iter().filter(|own| **own).count() as f32 / own.len() as f32,
        light: at_share(tones(&inside), 0.5),
        lit: at_share(tones(&inside), 0.9),
        around: at_share(tones(&outside), 0.5),
        edge: edges as f32 / seen as f32,
        black: dark as f32 / inside.len().max(1) as f32,
        colour: None,
    })
}

/// For every shot between the `cuts` the thing that was its main one most often, with the middle
/// one of each number, from the second `lead` on.
pub(super) fn report(reads: &[Read], cuts: &[f64], lead: f64, end: f64) -> Vec<Value> {
    let mut shots: Vec<(f64, Vec<&Read>)> = Vec::new();
    for read in reads.iter().filter(|read| read.t + 1e-6 >= lead) {
        let from = cuts.iter().rev().copied().find(|cut| *cut <= read.t + 1e-6).unwrap_or(lead).max(lead);
        match shots.last_mut().filter(|(start, _)| *start == from) {
            Some((_, own)) => own.push(read),
            None => shots.push((from, vec![read])),
        }
    }
    let second = |t: f64| ((t - lead) * 100.0).round() / 100.0;
    shots
        .into_iter()
        .filter_map(|(from, all)| {
            let times = |path: &str| all.iter().filter(|read| read.path == path).count();
            // (the first of those that are equal)
            let main = all.iter().rev().max_by_key(|read| times(&read.path))?;
            let own: Vec<&&Read> = all.iter().filter(|read| read.path == main.path).collect();
            let middle = |of: fn(&Read) -> f32| at_share(own.iter().map(|read| of(read)).collect(), 0.5);
            let two = |v: f32| (f64::from(v) * 100.0).round() / 100.0;
            // (the moment in the middle of the shot by how much of the paint is lost)
            let mut colours: Vec<Colour> = own.iter().filter_map(|read| read.colour).collect();
            colours.sort_by(|a, b| (a.dark + a.turned).total_cmp(&(b.dark + b.turned)));
            let colour = colours.get(colours.len() / 2).map(|c| {
                let code = |of: Cell| of.iter().fold("#".to_owned(), |all, v| format!("{all}{:02x}", v.round() as u8));
                json!({ "head": c.head, "dark": two(c.dark), "turned": two(c.turned), "paint": code(c.paint), "seen": code(c.seen) })
            });
            Some(json!({
                "from": second(from),
                "to": second(cuts.iter().copied().find(|cut| *cut > from).unwrap_or(end)),
                "thing": main.path,
                "person": main.person,
                "samples": own.len(),
                "share": two(middle(|r| r.share)),
                "light": middle(|r| r.light).round() as u32,
                "lit": middle(|r| r.lit).round() as u32,
                "around": middle(|r| r.around).round() as u32,
                "edge": two(middle(|r| r.edge)),
                "black": two(middle(|r| r.black)),
                "colour": colour,
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: [usize; 2] = [16, 9];

    /// A figure of 3 x 5 cells in the middle, of the colour `figure`, before `wall`. `rim` lights its outermost pixels.
    fn picture(figure: Cell, wall: Cell, rim: Option<Cell>) -> (Vec<Cell>, Vec<bool>) {
        let [cols, rows] = GRID;
        let inside = |x: usize, y: usize| (6..9).contains(&x) && (2..7).contains(&y);
        let own = (0..cols * rows).map(|c| inside(c % cols, c / cols)).collect();
        let small = (0..cols * rows * FINE * FINE)
            .map(|at| {
                let (x, y) = (at % (cols * FINE), at / (cols * FINE));
                if !inside(x / FINE, y / FINE) {
                    return wall;
                }
                let outermost = x == 6 * FINE || x == 9 * FINE - 1 || y == 2 * FINE || y == 7 * FINE - 1;
                rim.filter(|_| outermost).unwrap_or(figure)
            })
            .collect();
        (small, own)
    }

    fn told(figure: Cell, wall: Cell, rim: Option<Cell>) -> Value {
        let (small, own) = picture(figure, wall, rim);
        let seen = read(&small, &own, GRID, 0.0, "Somebody", true).expect("it has an outline");
        report(&[seen], &[], 0.0, 2.0).remove(0)
    }

    #[test]
    fn a_dark_figure_before_dark_rock_has_no_edge_until_a_rim_lights_it() {
        let lost = told([6.0, 9.0, 7.0], [14.0, 18.0, 20.0], None);
        assert_eq!((&lost["edge"], &lost["black"]), (&json!(0.0), &json!(1.0)), "{lost}");
        let lifted = told([6.0, 9.0, 7.0], [14.0, 18.0, 20.0], Some([190.0, 210.0, 230.0]));
        assert_eq!(lifted["edge"], json!(1.0), "{lifted}");
        assert!(lifted["black"].as_f64().is_some_and(|v| v < 0.95), "{lifted}");
    }

    #[test]
    fn a_silhouette_before_a_bright_sky_is_black_and_has_its_edge() {
        let shape = told([4.0, 4.0, 4.0], [120.0, 160.0, 220.0], None);
        assert_eq!((&shape["edge"], &shape["black"]), (&json!(1.0), &json!(1.0)), "{shape}");
    }

    const PINK: Cell = [230.0, 190.0, 160.0];
    const BROWN: Cell = [85.0, 55.0, 40.0];

    /// What the light `lamp` leaves of a face of the colour `paint`: its colour row.
    fn under(paint: Cell, lamp: Cell, blue_first: bool) -> Value {
        let turned = |of: Cell| if blue_first { [of[2], of[1], of[0]] } else { of };
        let lit = [0, 1, 2].map(|c| ((paint[c] / 255.0).powf(2.2) * lamp[c]).powf(1.0 / 2.2) * 255.0);
        let (seen, own) = picture(turned(lit), [120.0; 3], None);
        let (paints, _) = picture(turned(paint), [120.0; 3], None);
        let mut read = read(&seen, &own, GRID, 0.0, "Somebody", true).expect("it has an outline");
        read.colour(&seen, &paints, &own, None, GRID, blue_first);
        report(&[read], &[], 0.0, 2.0).remove(0)["colour"].clone()
    }

    #[test]
    fn a_paint_is_lost_in_the_dark_and_in_the_light_of_a_coloured_lamp_whatever_skin_it_is() {
        for paint in [PINK, BROWN] {
            for (lamp, dark, turned) in [
                ([1.0, 1.0, 1.0], 0.0, 0.0),
                ([0.3, 0.3, 0.3], 0.0, 0.0),
                ([1.0, 0.72, 0.45], 0.0, 0.0),
                ([0.62, 0.75, 1.0], 0.0, 0.0),
                ([0.05, 0.05, 0.05], 1.0, 0.0),
                ([0.2, 1.0, 0.3], 0.0, 1.0),
                ([0.2, 0.35, 1.0], 0.0, 1.0),
            ] {
                let told = under(paint, lamp, false);
                assert_eq!((&told["dark"], &told["turned"]), (&json!(dark), &json!(turned)), "{paint:?} under {lamp:?}: {told}");
                assert_eq!(told, under(paint, lamp, true), "the order of the channels says nothing");
            }
        }
        assert_eq!(under(PINK, [1.0; 3], true)["paint"], json!("#e6bea0"));
        assert_eq!(under([20.0, 18.0, 22.0], [0.01; 3], false), Value::Null, "black cloth has no colour to lose");
    }

    #[test]
    fn a_face_is_looked_at_before_the_coat_below_it() {
        let (seen, own) = picture([90.0; 3], [10.0; 3], None);
        let mut paint = seen.clone();
        let face: Vec<bool> = (0..seen.len()).map(|at| own[at / (GRID[0] * FINE) / FINE * GRID[0] + at % (GRID[0] * FINE) / FINE] && at / (GRID[0] * FINE) < 4 * FINE).collect();
        paint.iter_mut().zip(&face).filter(|(_, face)| **face).for_each(|(p, _)| *p = [250.0; 3]);
        let mut read = read(&seen, &own, GRID, 0.0, "Somebody", true).expect("it has an outline");
        read.colour(&seen, &paint, &own, Some(&face), GRID, false);
        let told = report(&[read], &[], 0.0, 2.0).remove(0)["colour"].clone();
        assert_eq!((&told["head"], &told["dark"], &told["paint"]), (&json!(true), &json!(1.0), &json!("#fafafa")), "{told}");
    }

    #[test]
    fn colour_alone_parts_a_figure_from_a_wall_as_bright_as_it() {
        let red = told([150.0, 60.0, 60.0], [40.0, 80.0, 70.0], None);
        assert_eq!(red["edge"], json!(1.0), "{red}");
    }

    #[test]
    fn each_shot_tells_of_what_was_most_often_in_its_middle() {
        let (small, own) = picture([90.0; 3], [10.0; 3], None);
        let one = |t: f64, path: &str| read(&small, &own, GRID, t, path, false).expect("it has an outline");
        let told = report(&[one(1.0, "Lead"), one(2.0, "Gate"), one(3.0, "Gate"), one(5.0, "Lead")], &[4.0], 1.0, 6.0);
        let rows: Vec<(&Value, &Value, &Value)> = told.iter().map(|row| (&row["thing"], &row["from"], &row["to"])).collect();
        assert_eq!(rows, [(&json!("Gate"), &json!(0.0), &json!(3.0)), (&json!("Lead"), &json!(3.0), &json!(5.0))]);
    }
}
