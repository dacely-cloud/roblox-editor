//! The temporary ID of each registered clip, kept until something in the clip
//! changes. A game registers the same clip again for each body it spawns, and
//! the ID is a hash of all the clip holds.

use rbx_dom_weak::types::Ref;
use rustc_hash::FxHashMap;

struct Kept {
    id: Box<str>,
    parts: Vec<Ref>,
}

#[derive(Default)]
pub struct ClipIds {
    clips: FxHashMap<Ref, Kept>,
    /// Each instance of a clip, itself too → the clip.
    parts: FxHashMap<Ref, Ref>,
}

impl ClipIds {
    pub fn get(&self, clip: Ref) -> Option<&str> {
        self.clips.get(&clip).map(|kept| &*kept.id)
    }

    /// Keeps the ID of `clip`, whose instances are `parts`.
    pub fn keep(&mut self, clip: Ref, id: &str, parts: Vec<Ref>) {
        for part in &parts {
            // (a clip inside another one: the later one counts)
            self.changed(*part);
        }
        self.parts.extend(parts.iter().map(|part| (*part, clip)));
        self.clips.insert(clip, Kept { id: id.into(), parts });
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
    }
}
