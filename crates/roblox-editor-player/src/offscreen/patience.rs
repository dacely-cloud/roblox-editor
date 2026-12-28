//! How long a picture waits for what is still loading: as long as something
//! arrives, and `QUIET` after the last arrival. What it then gave up never
//! holds a later picture again; only what is new does: for `QUIET` when it is here
//! and only waits to be decoded, for `NEW_QUIET` when it may come over the network.
use crate::game::Loading;
use roblox_editor_core::time::{Duration, Instant};

/// Our choice: the longest single decode of a busy virtual machine, with room.
const QUIET: Duration = Duration::from_secs(30);

/// The same for the network once something was given up: a film asks for new
/// files all the time, and each may cost no more than this without an arrival.
const NEW_QUIET: Duration = Duration::from_secs(2);

/// The wait for `Game::loading_left`.
#[derive(Default)]
pub struct Patience {
    last: Option<Seen>,
    /// What was left when it was given up.
    given: Option<Loading>,
    /// The picture is taken without what is left now.
    over: bool,
}

/// The last arrival.
struct Seen {
    since: Instant,
    /// The most that had arrived, and the least that was left since. Numbers
    /// that go up and down between the same values are no arrivals.
    most: [usize; 5],
    least: Loading,
}

impl Patience {
    /// Whether the picture still waits for what is `left`.
    pub fn waits(&mut self, left: Option<Loading>) -> bool {
        self.waits_at(left, Instant::now())
    }

    fn waits_at(&mut self, left: Option<Loading>, now: Instant) -> bool {
        let Some(left) = left else {
            *self = Self::default();
            return false;
        };
        let seen = self.last.get_or_insert(Seen { since: now, most: left.arrived, least: left });
        let came = more(&left.arrived, &seen.most);
        if came {
            seen.most = each(seen.most, left.arrived, usize::max);
            seen.least = left;
            // (what came after all may be asked for anew. The parts that lack
            // something change with the view, so they are not counted off)
            if let Some(given) = &mut self.given {
                given.coming = each(given.coming, left.coming, usize::min);
                given.here = each(given.here, left.here, usize::min);
            }
        }
        if came || exceeds(&seen.least, &left) {
            seen.since = now;
            seen.least = less(&seen.least, &left);
        }
        let quiet = match &self.given {
            None => QUIET,
            Some(given) if !exceeds(&left, given) => {
                self.over = true;
                return false;
            }
            Some(given) => {
                if self.over {
                    seen.since = now;
                }
                if more(&left.here, &given.here) { QUIET } else { NEW_QUIET }
            }
        };
        self.over = now.duration_since(seen.since) > quiet;
        if self.over {
            let given = self.given.unwrap_or(left);
            self.given = Some(Loading {
                parts: given.parts.max(left.parts),
                coming: each(given.coming, left.coming, usize::max),
                here: each(given.here, left.here, usize::max),
                ..left
            });
        }
        !self.over
    }

    /// Nothing arrived for too long: the picture is taken without the rest.
    pub fn gave_up(&self) -> bool {
        self.over
    }

    /// Lets the quiet time pass (tests).
    pub fn expire(&mut self) {
        if let Some(seen) = &mut self.last {
            seen.since = Instant::now().checked_sub(QUIET * 2).expect("a clock older than a minute");
        }
    }
}

fn each<const N: usize>(a: [usize; N], b: [usize; N], pick: fn(usize, usize) -> usize) -> [usize; N] {
    std::array::from_fn(|i| pick(a[i], b[i]))
}

/// Whether more is left of any kind in `a` than in `b`.
fn exceeds(a: &Loading, b: &Loading) -> bool {
    a.parts > b.parts || more(&a.coming, &b.coming) || more(&a.here, &b.here)
}

fn more(a: &[usize], b: &[usize]) -> bool {
    a.iter().zip(b).any(|(a, b)| a > b)
}

fn less(a: &Loading, b: &Loading) -> Loading {
    Loading {
        parts: a.parts.min(b.parts),
        coming: each(a.coming, b.coming, usize::min),
        here: each(a.here, b.here, usize::min),
        ..*b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `files` on their way and `came` finished.
    fn files(files: usize, came: usize) -> Option<Loading> {
        Some(Loading { parts: files, coming: [files, 0, 0], arrived: [came, 0, 0, 0, 0], ..Loading::default() })
    }

    /// A clock that every pass moves on by a tenth of a second.
    struct Clock {
        patience: Patience,
        start: Instant,
        now: Instant,
    }

    impl Clock {
        fn new() -> Self {
            let now = Instant::now();
            Clock { patience: Patience::default(), start: now, now }
        }

        fn waits(&mut self, left: Option<Loading>) -> bool {
            self.now += Duration::from_millis(100);
            self.patience.waits_at(left, self.now)
        }

        /// Passes until the picture is taken, with what is `left` in each.
        fn picture(&mut self, left: impl Fn(usize) -> Option<Loading>) {
            assert!((0..1000).any(|pass| !self.waits(left(pass))), "it never ends");
        }

        fn seconds(&self) -> f32 {
            self.now.duration_since(self.start).as_secs_f32()
        }
    }

    #[test]
    fn waits_while_something_arrives_and_not_after() {
        let mut patience = Patience::default();
        assert!(!patience.waits(None));
        for left in (1..5).rev() {
            assert!(patience.waits(files(left, 0)));
            // (long ago, but less is left now)
            patience.expire();
        }
        assert!(patience.waits(files(9, 1)), "one came while more were asked for");
        patience.expire();
        assert!(!patience.waits(files(12, 1)) && patience.gave_up(), "a request is no arrival");
        assert!(!patience.waits(files(12, 1)), "it stays given up");
        assert!(!patience.waits(None) && !patience.gave_up());
    }

    #[test]
    fn what_was_given_up_holds_no_later_picture() {
        let mut clock = Clock::new();
        // One file never comes, and every picture asks for one more, which
        // comes with the third pass.
        for picture in 0..100 {
            clock.picture(|pass| if pass < 2 { files(2, picture) } else { files(1, picture + 1) });
        }
        let seconds = clock.seconds();
        assert!((60.0..65.0).contains(&seconds), "30 s once and 0.3 s a picture, not {seconds} s");
        // Ten more that never come cost 2 s each, once.
        for stuck in 2..12 {
            clock.picture(|_| files(stuck, 100));
        }
        let more = clock.seconds() - seconds;
        assert!((20.0..23.0).contains(&more), "{more} s");
        // New requests in every pass do not go on for ever.
        clock.picture(|pass| files(20 + pass, 100));
        assert!(clock.seconds() - seconds - more < 3.0);
    }

    /// A material that is `decoding` beside the one that never comes.
    fn material(decoding: bool, came: usize) -> Option<Loading> {
        let packs = 1 + decoding as usize;
        let here = [0, 0, decoding as usize, 0, 0, 0, 0];
        Some(Loading { parts: packs, coming: [0, packs, 0], here, arrived: [0, 0, 0, came, 0] })
    }

    #[test]
    fn what_is_here_is_waited_for_after_giving_up() {
        let mut clock = Clock::new();
        clock.picture(|_| material(false, 0));
        let given = clock.seconds();
        // Three packs that take 5 s each to decode, one after the other.
        for came in 0..3 {
            for _ in 0..50 {
                assert!(clock.waits(material(true, came)), "{} s", clock.seconds() - given);
            }
        }
        clock.picture(|_| material(false, 3));
        let decoded = clock.seconds() - given;
        assert!(decoded < 18.0, "no wait after the last one: {decoded} s");
        // A pack that is downloaded for 5 s is not waited for; once its file
        // is here, it is.
        let downloading = Some(Loading { parts: 2, coming: [0, 2, 0], ..material(false, 3).unwrap() });
        clock.picture(|_| downloading);
        assert!(clock.seconds() - given - decoded < 3.0);
        assert!((0..50).all(|_| clock.waits(material(true, 3))));
        // One that never ends costs the 30 s once.
        let before = clock.seconds();
        for _ in 0..100 {
            clock.picture(|_| material(true, 3));
        }
        assert!(clock.seconds() - before < 36.0, "{} s", clock.seconds() - before);
    }

    /// Memory for two of the three textures that a picture needs: whichever is
    /// decoded drives out another, for ever.
    #[test]
    fn a_budget_smaller_than_the_picture_ends() {
        let mut clock = Clock::new();
        let mut kept = std::collections::VecDeque::new();
        let mut known = std::collections::HashSet::new();
        let kept = std::cell::RefCell::new((&mut kept, &mut known));
        clock.picture(|pass| {
            let (kept, known) = &mut *kept.borrow_mut();
            let decoding = (0..3).find(|texture| !kept.contains(texture)).expect("one does not fit");
            // Ten passes for each: under way in nine, here with the tenth.
            let here = pass % 10 != 9;
            if !here {
                kept.push_back(decoding);
                known.insert(decoding);
                if kept.len() > 2 {
                    kept.pop_front();
                }
            }
            Some(Loading {
                parts: 1,
                here: [here as usize, 0, 0, 0, 0, 0, 0],
                arrived: [0, known.len(), 0, 0, 0],
                ..Loading::default()
            })
        });
        assert!((30.0..34.0).contains(&clock.seconds()), "{} s", clock.seconds());
    }

    /// Each is only asked for when the one before is here, a tenth of a second
    /// later: the 30 s run once after the last, not once for each.
    #[test]
    fn thousands_in_a_row_end_with_the_last() {
        let mut clock = Clock::new();
        assert!((0..5000).all(|came| clock.waits(files(1, came))));
        assert!((499.0..501.0).contains(&clock.seconds()), "{} s", clock.seconds());
        assert!(!clock.waits(None), "nothing is left: no wait at all");

        let mut clock = Clock::new();
        assert!((0..5000).all(|came| clock.waits(files(1, came))));
        let last = clock.seconds();
        clock.picture(|_| files(1, 4999));
        let after = clock.seconds() - last;
        assert!((30.0..31.0).contains(&after), "one never comes: {after} s");
    }

    #[test]
    fn numbers_that_go_up_and_down_end() {
        let mut clock = Clock::new();
        clock.picture(|pass| files(1 + pass % 2, 0));
        assert!(clock.seconds() < 31.0, "{} s", clock.seconds());
        // Also above what was given up.
        for _ in 0..100 {
            clock.picture(|pass| files(3 + pass % 2, 0));
        }
        assert!(clock.seconds() < 45.0, "{} s", clock.seconds());
    }
}
