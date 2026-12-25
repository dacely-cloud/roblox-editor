//! Which piece of its material a part shows. Studio takes it from the
//! address of the part, so its ground differs at every start and between
//! players. Ours is the same for the same part everywhere: from its UniqueId,
//! else from its place (our own rule). A Play server gives the parts without
//! a UniqueId one, before any player hears of them: a player who joins after
//! a part moved shows the same piece of ground as the others.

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
        Some(Variant::UniqueId(id)) if id.index() == 0 && id.time() == 0 && !id.is_nil() => id.random() as u64,
        Some(Variant::UniqueId(id)) if !id.is_nil() => hash([i64::from(id.index()), i64::from(id.time()), id.random()]),
        _ => at(pos),
    }
}

impl Document {
    /// Gives the parts of the subtree of `root` that have no UniqueId the one
    /// that keeps the ground they show where they stand now. Nothing anyone
    /// sees changes by it, so it leaves no marks.
    pub fn keep_ground(&mut self, root: Ref) {
        if self.dom.get_by_ref(root).is_none() {
            return;
        }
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
            if let Some(i) = self.dom.get_by_ref_mut(r) {
                i.properties.insert(id, Variant::UniqueId(UniqueId::new(0, 0, random)));
            }
        }
    }
}
