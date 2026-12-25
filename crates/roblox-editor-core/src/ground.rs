//! Which piece of its material a part shows. Studio takes it from the
//! address of the part, so its ground differs at every start and between
//! players. Ours is the same for the same part everywhere: from its UniqueId,
//! else from its place (our own rule). A Play server gives the parts without
//! a UniqueId one, before any player hears of them: a player who joins after
//! a part moved shows the same piece of ground as the others.

use std::sync::atomic::{AtomicU32, Ordering};

use rbx_dom_weak::types::{Ref, UniqueId, Variant};
use rbx_dom_weak::PropMap;

use crate::doc::{is_a, Document};
use crate::mech::{MATERIAL_UV_FNV_OFFSET, MATERIAL_UV_FNV_PRIME};

fn hash(values: impl IntoIterator<Item = i64>) -> u64 {
    values
        .into_iter()
        .flat_map(i64::to_le_bytes)
        .fold(MATERIAL_UV_FNV_OFFSET, |h, b| (h ^ u64::from(b)).wrapping_mul(MATERIAL_UV_FNV_PRIME))
}

fn at(pos: [f32; 3]) -> u64 {
    hash(pos.map(|v| (f64::from(v) * 100.0).round() as i64))
}

/// The identity of a part with these properties that stands at `pos`.
pub fn identity(props: &PropMap, pos: [f32; 3]) -> u64 {
    match props.get(&crate::ukey!("UniqueId")) {
        Some(Variant::UniqueId(id)) if id.time() == 0 && !id.is_nil() => id.random() as u64,
        Some(Variant::UniqueId(id)) if !id.is_nil() => hash([i64::from(id.index()), i64::from(id.time()), id.random()]),
        _ => at(pos),
    }
}

impl Document {
    /// Gives the parts of the subtree of `root` that have no UniqueId the one
    /// that keeps the ground they show where they stand now. Nothing anyone
    /// sees changes by it, so it leaves no marks. Parts at one place show one
    /// ground (`random`) and differ in their number (`index`).
    pub fn keep_ground(&mut self, root: Ref) {
        if self.dom.get_by_ref(root).is_none() {
            return;
        }
        static NUMBER: AtomicU32 = AtomicU32::new(1);
        let id = crate::ukey!("UniqueId");
        let new: Vec<(Ref, i64)> = self
            .dom
            .descendants_of(root)
            .filter(|i| !matches!(i.properties.get(&id), Some(Variant::UniqueId(u)) if !u.is_nil()))
            .filter(|i| is_a(&i.class, "BasePart"))
            .map(|i| {
                let pos = match i.properties.get(&crate::ukey!("CFrame")) {
                    Some(Variant::CFrame(cf)) => [cf.position.x, cf.position.y, cf.position.z],
                    _ => [0.0; 3],
                };
                (i.referent(), at(pos) as i64)
            })
            .collect();
        for (r, random) in new {
            // (a place saved from Play brings numbers of its own)
            while !self.dom.set_unique_id(r, Some(UniqueId::new(NUMBER.fetch_add(1, Ordering::Relaxed), 0, random))) {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    /// Parts at one place, without a place, and a place saved from Play and
    /// opened again: each part has an id of its own, so the web page can
    /// rebuild the tree as its worker sends it, and keeps its ground.
    #[test]
    fn parts_at_one_place_have_an_id_each() {
        let there = Variant::CFrame(CFrame::new(Vector3::new(4.0, 5.0, 6.0), Matrix3::identity()));
        let twin = || InstanceBuilder::new("Part").with_name("Twin");
        let fill = |d: &mut Document, parts: &mut Vec<Ref>| {
            let ws = d.workspace().unwrap();
            for _ in 0..3 {
                parts.push(d.dom.insert(ws, twin().with_property("CFrame", there.clone())));
                parts.push(d.dom.insert(ws, twin()));
            }
            d.keep_ground(d.dom.root_ref());
        };
        let check = |d: &Document, parts: &[Ref]| {
            for pair in parts.chunks(2) {
                let ground = |r| identity(&d.dom.get_by_ref(r).unwrap().properties, [9.0; 3]);
                assert_eq!((ground(pair[0]), ground(pair[1])), (at([4.0, 5.0, 6.0]), at([0.0; 3])));
            }
            let nodes = d.dom.descendants().map(|i| (i.referent(), i.clone())).collect();
            let _ = WeakDom::from_raw(d.dom.root_ref(), nodes);
        };
        let (mut d, mut parts) = (Document::new_place(), Vec::new());
        fill(&mut d, &mut parts);
        fill(&mut d, &mut parts);
        check(&d, &parts);

        let file = std::env::temp_dir().join(format!("rustudio-ground-{}.rbxl", std::process::id()));
        d.save_to(&file).unwrap();
        let again = Document::open(&file);
        std::fs::remove_file(&file).unwrap();
        let mut d = again.unwrap();
        let ws = d.workspace().unwrap();
        let children = d.dom.get_by_ref(ws).unwrap().children().to_vec();
        let mut parts: Vec<Ref> = children.into_iter().filter(|r| d.dom.get_by_ref(*r).is_some_and(|i| i.name == "Twin")).collect();
        assert_eq!(parts.len(), 12);
        fill(&mut d, &mut parts);
        check(&d, &parts);
    }

    /// An id that is taken is refused, and one that is given back is free.
    #[test]
    fn an_id_belongs_to_one_part() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let [a, b] = [0, 1].map(|_| d.dom.insert(ws, InstanceBuilder::new("Part")));
        let id = Some(UniqueId::new(1, 0, 7));
        assert!(d.dom.set_unique_id(a, id));
        assert!(!d.dom.set_unique_id(b, id));
        assert_eq!(d.dom.get_unique_id(b), None);
        // An edit cannot give it to the other one either, nor can undo take it from the first.
        let edit = (b, crate::ukey!("UniqueId"), Variant::UniqueId(UniqueId::new(1, 0, 7)));
        d.set_props("Id", vec![edit.clone()], None);
        assert_eq!(d.dom.get_unique_id(b), None);
        d.strip_cloned_ids(&[a]);
        d.set_props("Id", vec![edit], None);
        assert_eq!(d.dom.get_unique_id(b), id);
        d.undo();
        assert_eq!(d.dom.get_unique_id(b), None);
        assert!(d.dom.set_unique_id(a, id));
        d.redo();
        assert_eq!((d.dom.get_unique_id(a), d.dom.get_unique_id(b)), (id, None));
    }
}
