//! The speeds that scripts asked for since the last step, found by body: an explosion, wind or a
//! crowd asks thousands of times between two steps, and each push looks for what its body was
//! asked before.

use crate::runtime::VelocityRequest;
use glam::Vec3;
use rbx_dom_weak::types::Ref;

/// In the order of the calls.
#[derive(Default)]
pub struct VelocityRequests {
    asked: Vec<VelocityRequest>,
    /// The last requests that name a part, of the first `indexed` ones.
    last: rustc_hash::FxHashMap<Ref, Last>,
    indexed: usize,
    /// One of the indexed ones doesn't say under which root its body was published.
    unpublished: bool,
}

/// Places in `asked`, counted from one; 0: none.
#[derive(Clone, Copy, Default)]
struct Last {
    /// The part as the root of the pushed part, and as that part itself: of a body that had
    /// changed since physics published it, and of a whole one (`VelocityRequest::whole`).
    root: [usize; 2],
    part: [usize; 2],
    /// As the root under which physics had published a whole body.
    published: usize,
}

impl VelocityRequests {
    pub fn ask(&mut self, q: VelocityRequest) {
        self.asked.push(q);
    }

    pub fn iter(&self) -> std::slice::Iter<'_, VelocityRequest> {
        self.asked.iter()
    }

    /// The requests, to take some out or change them.
    pub fn change(&mut self) -> &mut Vec<VelocityRequest> {
        self.last.clear();
        self.indexed = 0;
        self.unpublished = false;
        &mut self.asked
    }

    fn index(&mut self) {
        for (i, q) in self.asked.iter().enumerate().skip(self.indexed) {
            let (at, whole) = (i + 1, usize::from(q.whole));
            self.last.entry(q.part).or_default().part[whole] = at;
            self.last.entry(q.root).or_default().root[whole] = at;
            if q.whole {
                match q.published {
                    Some(root) => self.last.entry(root).or_default().published = at,
                    None => self.unpublished = true,
                }
            }
        }
        self.indexed = self.asked.len();
    }

    /// The speed last asked for the assembly of `root` through any of its parts, or for `part`.
    /// `whole`: what was asked of the whole body that physics published counts too.
    pub(crate) fn of_body(&mut self, part: Ref, root: Ref, whole: bool) -> Option<Vec3> {
        self.index();
        let newest = |places: [usize; 2]| if whole { places[0].max(places[1]) } else { places[0] };
        let of_root = self.last.get(&root).map_or(0, |l| newest(l.root).max(newest(l.part)));
        let of_part = if part == root { 0 } else { self.last.get(&part).map_or(0, |l| newest(l.part)) };
        Some(self.asked[of_root.max(of_part).checked_sub(1)?].velocity)
    }

    /// The speed last asked for the whole body that physics published under the root `was`.
    /// `root_of`: the root under which the graph remembers a part's body now.
    pub(crate) fn of_published(&mut self, was: Ref, root_of: impl Fn(Ref) -> Option<Ref>) -> Option<Vec3> {
        self.index();
        let is_its = |q: &&VelocityRequest| q.whole && (q.part == was || root_of(q.part) == Some(was));
        let at = self.last.get(&was).map_or(0, |l| l.part[1].max(l.published));
        if !self.unpublished {
            let q = &self.asked[at.checked_sub(1)?];
            if is_its(&q) {
                return Some(q.velocity);
            }
        }
        // (A part of it was given a speed of its own since, or is held by one of several anchored ones.)
        self.asked.iter().rev().find(is_its).map(|q| q.velocity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the index finds is what a look through every request from the last one back finds.
    #[test]
    fn the_index_finds_the_last_request_of_a_body() {
        let parts: Vec<Ref> = (0..24).map(|_| Ref::new()).collect();
        let mut seed = 7u64;
        let mut roll = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let mut found = 0;
        for _ in 0..60 {
            let mut requests = VelocityRequests::default();
            let several_anchors = roll(3) == 0;
            // Parts that have a speed of their own since, which the graph forgets.
            let forgotten: Vec<bool> = parts.iter().map(|_| roll(5) == 0).collect();
            let was = |i: usize| i / 4 * 4;
            let root_of = |p: Ref| parts.iter().position(|x| *x == p).filter(|i| !forgotten[*i]).map(|i| parts[was(i)]);
            for i in 0..80 {
                let at = roll(parts.len());
                let (part, whole) = (parts[at], roll(2) == 0);
                let root = if whole { parts[was(at)] } else { parts[at / 2 * 2] };
                assert_eq!(
                    requests.of_body(part, root, whole),
                    requests.iter().rev().find(|q| (whole || !q.whole) && (q.root == root || q.part == root || q.part == part)).map(|q| q.velocity)
                );
                let asked = parts[was(at)];
                let slow = requests.iter().rev().find(|q| q.whole && (q.part == asked || root_of(q.part) == Some(asked))).map(|q| q.velocity);
                assert_eq!(requests.of_published(asked, root_of), slow);
                found += usize::from(slow.is_some());
                let published = (!several_anchors || roll(4) > 0).then_some(parts[was(at)]);
                requests.ask(VelocityRequest { part, velocity: Vec3::X * i as f32, push: None, root, body: None, whole, published });
                if roll(20) == 0 {
                    requests.change().retain(|q| q.part != part);
                }
            }
        }
        assert!(found > 1000, "{found}");
    }
}
