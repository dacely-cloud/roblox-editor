//! What stands below an instance, kept until the tree changes. A character's step asks
//! for its model's parts, joints and controllers in one place after the other, every
//! step, for every character, and the model is the same for minutes.

use super::{is_a, Derived, Document, Ref, Ustr};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// An instance and everything below it, in the order of `WeakDom::descendants_of`.
#[derive(Default)]
pub struct Below {
    /// Every BasePart.
    pub parts: Vec<Ref>,
    /// Everything else, with its class.
    pub others: Vec<(Ref, Ustr)>,
}

impl Below {
    /// How many instances there are, the one asked about with them.
    pub fn count(&self) -> usize {
        self.parts.len() + self.others.len()
    }

    /// The first instance of exactly this class (no BasePart's).
    pub fn first(&self, class: &str) -> Option<Ref> {
        self.others.iter().find(|(_, c)| c == class).map(|(r, _)| *r)
    }
}

/// The tops asked about, each with the tree it was read from.
type Kept = Mutex<HashMap<Ref, (u64, Arc<Below>), rustc_hash::FxBuildHasher>>;

impl Document {
    /// `top` and what stands below it now (nothing when `top` isn't here): read again
    /// only after the tree changed.
    pub fn below(&self, top: Ref) -> Arc<Below> {
        let stamp = self.dom.tree_stamp();
        let mut kept = self.derived::<Kept>(Derived::Below).lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, below)) = kept.get(&top).filter(|(at, _)| *at == stamp) {
            return below.clone();
        }
        // (Tops that left since the last look go with what was known of them.)
        kept.retain(|r, _| self.dom.get_by_ref(*r).is_some());
        let mut below = Below::default();
        if self.dom.get_by_ref(top).is_none() {
            return Arc::new(below);
        }
        for i in self.dom.descendants_of(top) {
            if is_a(&i.class, "BasePart") {
                below.parts.push(i.referent());
            } else {
                below.others.push((i.referent(), i.class));
            }
        }
        let below = Arc::new(below);
        kept.insert(top, (stamp, below.clone()));
        below
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    fn walked(d: &Document, top: Ref) -> (Vec<Ref>, Vec<Ref>) {
        d.dom.descendants_of(top).map(|i| i.referent()).partition(|r| is_a(&d.class_of(*r).unwrap(), "BasePart"))
    }

    /// Every way to change a tree is seen, in this document and in a copy of it.
    #[test]
    fn follows_the_tree() {
        let model = InstanceBuilder::new("Model")
            .with_child(InstanceBuilder::new("Part").with_child(InstanceBuilder::new("Attachment")))
            .with_child(InstanceBuilder::new("Folder").with_child(InstanceBuilder::new("MeshPart")));
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let top = dom.insert(root, model);
        let mut d = Document::from_weak_dom(dom);
        let same = |d: &Document| {
            let (parts, others) = walked(d, top);
            let below = d.below(top);
            assert_eq!(below.parts, parts);
            assert_eq!(below.others.iter().map(|o| o.0).collect::<Vec<_>>(), others);
            assert_eq!(below.count(), parts.len() + others.len());
        };
        same(&d);
        assert!(Arc::ptr_eq(&d.below(top), &d.below(top)));
        let part = d.below(top).parts[0];
        d.dom.get_by_ref_mut(part).unwrap().name = "Renamed".into();
        assert!(Arc::ptr_eq(&d.below(top), &d.below(top)));

        let leaf = d.dom.insert_leaf(top, rbx_dom_weak::ustr("WedgePart"), "W".into());
        same(&d);
        d.dom.transfer_within(leaf, part);
        same(&d);
        let copy = d.dom.clone();
        let stamp = copy.tree_stamp();
        assert_eq!(stamp, d.dom.tree_stamp());
        let twin = d.dom.clone_within(part);
        d.dom.transfer_within(twin, top);
        assert_ne!(stamp, d.dom.tree_stamp());
        same(&d);
        d.dom.destroy(twin);
        assert_ne!(stamp, d.dom.tree_stamp());
        same(&d);
        d.dom.detach_matching_children(part, |r| r == leaf);
        same(&d);
        let mut away = WeakDom::new(InstanceBuilder::new("DataModel"));
        let there = away.root_ref();
        d.dom.transfer(part, &mut away, there);
        same(&d);
        d.dom.detach_descendants(top);
        same(&d);
        d.dom = copy;
        same(&d);
        d.dom.destroy(top);
        assert_eq!(d.below(top).count(), 0);
    }
}
