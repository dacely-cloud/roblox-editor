//! What a guest shows of the bodies others step. Their places arrive as the
//! line brings them, several in one picture and none in the next; each
//! assembly is shown on the way between two of them, by the clock of the one
//! that steps it (`repl::Repl`, the receiver Studio has). Only the guest's own
//! copy is late by that: what is hit or touched the host decides from its own.
use super::wire::Change;
use super::*;
use roblox_editor_physics::physics::repl::{Repl, Sample};
use rustc_hash::{FxHashMap, FxHashSet};

/// A step no sent velocity explains is a teleport from this distance and
/// from this speed on, and is not shown as a way (estimates: a script that
/// moves a character itself stays far below, a write to another place is far
/// above).
const JUMP: f32 = 2.0;
const JUMP_SPEED: f32 = 150.0;

#[derive(Default)]
pub(super) struct Shown {
    assemblies: FxHashMap<Ref, Assembly>,
    /// The assembly that has the newest place of a part other than a root:
    /// what another one still says of it is older.
    of: FxHashMap<Ref, Ref>,
    /// When what is gone was last forgotten.
    swept: f64,
}

struct Assembly {
    root: Ref,
    repl: Repl,
    /// The root's newest place, and the other parts' relative to it.
    newest: Xform,
    parts: FxHashMap<Ref, Xform>,
    /// Where the guest's copy has the root.
    at: Xform,
    /// By a player's clock, not the host's.
    owned: bool,
    /// Its parts moved in it since they were last written.
    posed: bool,
}

/// Whether the guest steps this part itself.
fn steps(s: &PlaySession, r: Ref) -> bool {
    s.physics.character_of(r).is_some() || s.physics.link_owns(r) || s.physics.owned().contains(&r)
}

fn assembly_root(mirror: &Document, r: Ref) -> Ref {
    roblox_editor_engine::runtime::domains::world::part::with_graph(mirror, |g| g.root(mirror, r))
}

/// Where a part is that has `x` relative to its root at `root`.
fn placed(root: &Xform, x: &Xform) -> Xform {
    Xform { pos: root.apply(x.pos), rot: root.rot * x.rot }
}

impl Shown {
    /// Keeps the places `frame` brings for `show`, but for bodies this guest
    /// steps itself and whatever a script of the host put somewhere.
    pub(super) fn arrived(&mut self, s: &PlaySession, mirror: &Document, frame: &mut Update, moving: &FxHashMap<Ref, Vec3>) {
        // (Under Server Authority the guest predicts from the raw state.)
        if s.authority.server || frame.changes.is_empty() {
            return;
        }
        let own = |r: &Ref| steps(s, *r);
        let root = |r: Ref| assembly_root(mirror, r);
        let mut moved: FxHashMap<Ref, Vec<(Ref, Xform)>> = FxHashMap::default();
        for change in &frame.changes {
            match change {
                Change::Moved(id, cf) if mirror.exists(*id) && !own(id) => {
                    moved.entry(root(*id)).or_default().push((*id, Xform::from_cframe(cf)));
                }
                Change::Set(id, key, Some(Variant::CFrame(cf))) if key == "CFrame" => self.put(*id, cf),
                Change::Refresh(id, _, props) => {
                    if let Some((_, Variant::CFrame(cf))) = props.iter().find(|(key, _)| key == "CFrame") {
                        self.put(*id, cf);
                    }
                }
                _ => {}
            }
        }
        let mut taken: FxHashSet<Ref> = FxHashSet::default();
        for (root, parts) in moved {
            let place = parts.iter().find(|(r, _)| *r == root).map(|(_, x)| *x);
            let known = self.assemblies.contains_key(&root);
            if own(&root) || !known && place.is_none() {
                parts.iter().for_each(|(r, x)| self.put(*r, &x.to_cframe()));
                continue;
            }
            let Some(at) = roblox_editor_render::scene::xform_of(mirror, root) else { continue };
            taken.extend(parts.iter().map(|(r, _)| *r));
            self.of.remove(&root);
            self.of.extend(parts.iter().filter(|(r, _)| *r != root).map(|(r, _)| (*r, root)));
            let a = self.assemblies.entry(root).or_insert_with(|| Assembly {
                root,
                repl: Repl::default(),
                newest: at,
                parts: FxHashMap::default(),
                at,
                owned: false,
                posed: false,
            });
            if let Some(place) = place {
                let clock = frame.clocks.iter().find(|(r, _)| *r == root).map(|(_, c)| *c);
                let told = frame.simulation.as_ref();
                let v = told.and_then(|f| f.velocity(root)).or_else(|| moving.get(&root).copied()).unwrap_or(Vec3::ZERO);
                let (w, com) = told.and_then(|f| f.spin(root)).unwrap_or((Vec3::ZERO, place.pos));
                a.at = at;
                a.sample(s.time, clock, frame.clock, place, v + w.cross(place.pos - com), w);
            }
            for (r, x) in parts.into_iter().filter(|(r, _)| *r != root) {
                a.parts.insert(r, a.newest.to_local(&x));
                a.posed = true;
            }
        }
        frame.changes.retain(|c| !matches!(c, Change::Moved(id, _) if taken.contains(id)));
    }

    /// The host put a part somewhere, and the guest's copy has it there: its
    /// assembly is shown at its newest place, not on the way there.
    fn put(&mut self, id: Ref, cf: &rbx_dom_weak::types::CFrame) {
        let holder = self.of.remove(&id);
        if let Some(a) = self.assemblies.get_mut(&id) {
            a.newest = Xform::from_cframe(cf);
            a.arrive();
        }
        if let Some(a) = holder.and_then(|r| self.assemblies.get_mut(&r)) {
            a.parts.remove(&id);
            a.arrive();
        }
    }

    /// The guest steps these bodies from now on, from where its copy has them.
    pub(super) fn hand_over(&mut self, mirror: &Document, bodies: impl Iterator<Item = Ref>) {
        for id in bodies {
            if let Some(a) = self.assemblies.get_mut(&assembly_root(mirror, id)) {
                a.arrive();
            }
        }
    }

    /// Where everything is in this frame.
    pub(super) fn show(&mut self, s: &PlaySession, mirror: &Document) -> Vec<Change> {
        let now = s.time;
        if now - self.swept > 5.0 {
            self.swept = now;
            self.assemblies.retain(|r, a| {
                a.parts.retain(|r, _| mirror.exists(*r));
                mirror.exists(*r)
            });
            self.of.retain(|r, root| self.assemblies.get(root).is_some_and(|a| a.parts.contains_key(r)));
        }
        let mut out = Vec::new();
        // The newest places of what leaves its assembly: a body at rest is
        // told no more, and would stay where it was shown last.
        let mut left: Vec<(Ref, Xform)> = Vec::new();
        self.assemblies.retain(|root, a| {
            if a.repl.settled() && !a.posed {
                return true;
            }
            // (Taken over by this guest, or welded to something else.)
            if steps(s, *root) || assembly_root(mirror, *root) != *root {
                left.push((*root, a.newest));
                left.extend(a.parts.iter().filter(|(r, _)| self.of.get(*r) == Some(root)).map(|(r, x)| (*r, placed(&a.newest, x))));
                return false;
            }
            a.parts.retain(|r, x| {
                let stays = assembly_root(mirror, *r) == *root;
                if !stays && self.of.get(r) == Some(root) {
                    left.push((*r, placed(&a.newest, x)));
                }
                stays && self.of.get(r) == Some(root)
            });
            if let Some(x) = a.repl.shown(now) {
                a.at = x;
            }
            a.posed = false;
            a.write(&mut out);
            true
        });
        for (r, x) in left {
            // (Another assembly has a newer place, or this guest its own.)
            let newer = self.assemblies.contains_key(&r) || self.of.get(&r).is_some_and(|root| self.assemblies.get(root).is_some_and(|a| a.parts.contains_key(&r)));
            if !newer && !steps(s, r) && mirror.exists(r) {
                out.push(Change::Moved(r, x.to_cframe()));
            }
            if !newer {
                self.of.remove(&r);
            }
        }
        out
    }
}

impl Assembly {
    fn write(&self, out: &mut Vec<Change>) {
        out.push(Change::Moved(self.root, self.at.to_cframe()));
        out.extend(self.parts.iter().map(|(r, x)| {
            Change::Moved(*r, placed(&self.at, x).to_cframe())
        }));
    }

    /// Shown at its newest place from the next picture on.
    fn arrive(&mut self) {
        self.repl.clear();
        self.at = self.newest;
        self.posed = true;
    }

    fn sample(&mut self, now: f64, owner: Option<[f64; 2]>, host: [f64; 2], place: Xform, v: Vec3, w: Vec3) {
        // (A player's clock is that player's word, and moves nothing but this
        // picture of the player: one that runs back is waited for, one that is
        // a second off is a new clock, `Repl::same_clock`.)
        let [before, t] = owner.unwrap_or(host);
        let before = before.min(t);
        if self.owned != owner.is_some() || !self.repl.same_clock(now, t) {
            self.owned = owner.is_some();
            self.repl.clear();
        }
        let last = self.repl.newest();
        if last.is_some_and(|last| before - last > 0.5 * (t - before)) {
            self.repl.rest(now, before);
        }
        let gap = (t - last.map_or(before, |last| last.max(before))) as f32;
        let off = (place.pos - self.newest.pos).length() - v.length() * gap;
        if off > JUMP.max(JUMP_SPEED * gap) {
            self.repl.clear();
            self.at = place;
        }
        self.newest = place;
        self.repl.receive_at(now, Sample::new(t, &place, v, w), &self.at);
    }
}

#[cfg(test)]
#[path = "play_network_shown_tests.rs"]
mod tests;
