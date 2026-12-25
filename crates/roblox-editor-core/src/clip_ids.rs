//! The temporary ID of each registered clip, kept until something in the clip
//! changes. A game registers the same clip again for each body it spawns, or
//! the copy that each body brings, and the ID is a hash of all the clip holds.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use rbx_dom_weak::types::Ref;
use rbx_dom_weak::WeakDom;
use rustc_hash::{FxHashMap, FxHashSet};

struct Kept {
    /// Empty until the clip or a copy of it that is still equal was registered.
    id: Arc<OnceLock<Box<str>>>,
    parts: Vec<Ref>,
    /// The clip as it is now, made ahead for whoever registers it.
    copy: Option<Ref>,
}

#[derive(Default)]
pub struct ClipIds {
    clips: FxHashMap<Ref, Kept>,
    /// Each instance of a clip, itself too → the clip.
    parts: FxHashMap<Ref, Ref>,
    /// How many clips there may be before the destroyed ones are looked for.
    room: usize,
    /// Clips that nobody registered yet, in a game that registers clips.
    ahead: Option<VecDeque<Ref>>,
    /// Whether the scripts of the game were read for calls that register clips.
    read: bool,
    /// The IDs that a copy was made ahead for.
    made: FxHashSet<Box<str>>,
    /// Copies of clips that changed since.
    stale: Vec<Ref>,
}

impl ClipIds {
    pub fn get(&self, clip: Ref) -> Option<&str> {
        self.clips.get(&clip)?.id.get().map(|id| &**id)
    }

    /// Keeps the ID of `clip`, whose instances are `parts`.
    pub fn keep(&mut self, dom: &WeakDom, clip: Ref, id: &str, parts: Vec<Ref>) {
        if !self.clips.contains_key(&clip) {
            self.insert(dom, clip, Arc::default(), parts);
        }
        if let Some(kept) = self.clips.get(&clip) {
            // (one that is there already is the same)
            let _ = kept.id.set(id.into());
        }
    }

    /// Whether nobody asked this before, and no clip was registered yet.
    pub fn read_scripts(&mut self) -> bool {
        !std::mem::replace(&mut self.read, true) && self.ahead.is_none()
    }

    /// Clips will be registered. `clips` are those that the game holds.
    pub fn expect(&mut self, clips: impl FnOnce() -> VecDeque<Ref>) {
        self.ahead.get_or_insert_with(clips);
    }

    /// Whether there is work for `read_scripts`, `next` or `take_stale`.
    pub fn busy(&self) -> bool {
        !self.read
            || !self.stale.is_empty() || self.ahead.as_ref().is_some_and(|clips| !clips.is_empty())
    }

    /// The next clip to look at before it is registered.
    pub fn next(&mut self) -> Option<Ref> {
        self.ahead.as_mut()?.pop_front()
    }

    /// Whether a clip with this ID has no copy yet. The answer is yes once.
    pub fn wants_copy(&mut self, clip: Ref) -> bool {
        let Some(id) = self.get(clip).map(Box::from) else { return false };
        self.made.insert(id)
    }

    /// Keeps a copy of `clip` for as long as the clip stays as it is.
    pub fn keep_copy(&mut self, clip: Ref, copy: Ref) {
        match self.clips.get_mut(&clip) {
            Some(kept) => kept.copy = Some(copy),
            None => self.stale.push(copy),
        }
    }

    /// The copy of `clip`, which belongs to the caller now.
    pub fn take_copy(&mut self, clip: Ref) -> Option<Ref> {
        self.wants_copy(clip); // (none is made later for a clip that is registered now)
        self.clips.get_mut(&clip)?.copy.take()
    }

    /// The copies that nobody can take any more.
    pub fn take_stale(&mut self) -> Vec<Ref> {
        std::mem::take(&mut self.stale)
    }

    /// `copy` was cloned from `clip` just now, so both have one ID.
    pub fn copied(&mut self, dom: &WeakDom, clip: Ref, copy: Ref) {
        let parts = |clip| dom.descendants_of(clip).map(|i| i.referent()).collect::<Vec<_>>();
        let (from, to) = (parts(clip), parts(copy));
        if from.len() != to.len() {
            return; // a part of it is not Archivable
        }
        let id = match self.clips.get(&clip) {
            Some(kept) => kept.id.clone(),
            None => {
                let id = Arc::default();
                self.insert(dom, clip, Arc::clone(&id), from);
                id
            }
        };
        self.insert(dom, copy, id, to);
    }

    fn insert(&mut self, dom: &WeakDom, clip: Ref, id: Arc<OnceLock<Box<str>>>, parts: Vec<Ref>) {
        if self.clips.len() >= self.room {
            let gone: Vec<Ref> = self.clips.keys().copied().filter(|clip| dom.get_by_ref(*clip).is_none()).collect();
            for clip in gone {
                self.changed(clip);
            }
            self.room = (self.clips.len() * 2).max(64);
        }
        for part in &parts {
            // (a clip inside another one: the later one counts)
            self.changed(*part);
        }
        self.parts.extend(parts.iter().map(|part| (*part, clip)));
        self.clips.insert(clip, Kept { id, parts, copy: None });
    }

    /// `r` changed, or came to or left its parent.
    #[inline]
    pub(crate) fn changed(&mut self, r: Ref) {
        if self.parts.is_empty() {
            return;
        }
        let Some(kept) = self.parts.get(&r).and_then(|clip| self.clips.remove(clip)) else { return };
        for part in kept.parts {
            self.parts.remove(&part);
        }
        self.stale.extend(kept.copy);
    }
}

#[cfg(test)]
mod tests {
    use rbx_dom_weak::InstanceBuilder;

    use super::*;

    /// Bodies come and go with their clips for as long as a game runs.
    #[test]
    fn destroyed_clips_are_forgotten() {
        let mut dom = WeakDom::new(InstanceBuilder::new("Folder"));
        let clip = InstanceBuilder::new("KeyframeSequence").with_child(InstanceBuilder::new("Keyframe"));
        let first = dom.insert(dom.root_ref(), clip);
        let mut ids = ClipIds::default();
        for _ in 0..1000 {
            let copy = dom.clone_within(first);
            ids.copied(&dom, first, copy);
            dom.destroy(copy);
        }
        assert!(ids.clips.len() <= 65 && ids.parts.len() <= 130, "{} {}", ids.clips.len(), ids.parts.len());
        let last = dom.clone_within(first);
        ids.copied(&dom, first, last);
        ids.keep(&dom, last, "id", vec![last]);
        assert_eq!(ids.get(first), Some("id"));
    }
}
