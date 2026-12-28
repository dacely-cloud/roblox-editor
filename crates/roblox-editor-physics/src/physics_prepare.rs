//! The shapes of a place's meshes and unions, made before Play asks for them.
//!
//! `Physics::build` makes each different shape once and keeps it for the whole
//! program. Where no other thread can help (a browser's worker) that held the
//! start of Play for up to 70 ms, so a place that waits for Play makes them a
//! few at a time. What is still missing at Play is made there.
use super::*;
use roblox_editor_core::time::Instant;
use std::sync::Arc;
use std::time::Duration;

/// Which parts of a document still have to be looked at.
#[derive(Default)]
pub struct Shapes {
    parts: Vec<Ref>,
    /// Parts whose mesh is not here yet, with its address.
    waiting: Vec<(Ref, Arc<str>)>,
}

impl Shapes {
    pub fn of(doc: &Document) -> Self {
        let parts = doc.workspace().map(|ws| doc.subtree(ws)).unwrap_or_default();
        Self { parts, waiting: Vec::new() }
    }

    /// Makes shapes for about `time`, one at least. True while some are left.
    pub fn work(&mut self, doc: &Document, time: Duration) -> bool {
        let begun = Instant::now();
        while let Some(r) = self.parts.pop() {
            self.make(doc, r);
            if begun.elapsed() >= time {
                break;
            }
        }
        !self.parts.is_empty()
    }

    /// Takes up the parts whose meshes have come since. True if there are any.
    pub fn arrived(&mut self) -> bool {
        for (r, mesh) in std::mem::take(&mut self.waiting) {
            if resident(&mesh) {
                self.parts.push(r);
            } else {
                self.waiting.push((r, mesh));
            }
        }
        !self.parts.is_empty()
    }

    fn make(&mut self, doc: &Document, r: Ref) {
        if !doc.class_of(r).is_some_and(|c| c == "MeshPart" || doc::is_a(c.as_str(), "PartOperation")) {
            return;
        }
        let Some((_, sig)) = part_sig(doc, r) else { return };
        let Some(mesh) = sig.mesh.as_ref().filter(|_| sig.fidelity != crate::collision::FIDELITY_BOX) else { return };
        // (stored pieces need no mesh. A mesh that is not here must not be asked for:
        // that would order its download, or note it as missing)
        if sig.pieces.is_none() && !resident(mesh) {
            return self.waiting.push((r, mesh.clone()));
        }
        let _ = collider(&sig);
    }
}

fn resident(mesh: &str) -> bool {
    match roblox_editor_core::assets::asset_ref(mesh) {
        Some(a) => roblox_editor_core::studio_vfs::cached_rbx_asset(a.id).is_some(),
        // (one of our own that is not installed yet has no number)
        None => !roblox_editor_core::embedded_assets::address::is_ours(mesh),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{types::{CFrame, ContentId, Enum, Vector3}, InstanceBuilder};

    fn mesh_part(doc: &mut Document, mesh: &str, x: f32, stored: bool) -> Ref {
        let obj = crate::collision::l_prism_obj();
        let mut part = InstanceBuilder::new("MeshPart")
            .with_property("Anchored", true)
            .with_property("Size", Vector3::new(8.0, 8.0, x))
            .with_property("InitialSize", Vector3::new(8.0, 8.0, 8.0))
            .with_property("CFrame", CFrame::new(Vector3::new(x * 10.0, 4.0, 0.0), CFrame::identity().orientation))
            .with_property("MeshId", ContentId::from(mesh));
        if stored {
            let (positions, ..) = roblox_editor_core::assets::load_mesh(obj.as_bytes()).unwrap();
            let config = crate::physics_mesh::build_physical_config(&positions, Vec3::splat(8.0), crate::collision::FIDELITY_PRECISE);
            for (key, value) in config.dom_properties() {
                part = part.with_property(key, value);
            }
        } else {
            part = part.with_property("CollisionFidelity", Enum::from_u32(crate::collision::FIDELITY_DEFAULT));
        }
        let ws = doc.workspace().unwrap();
        doc.dom.insert(ws, part)
    }

    #[test]
    fn shapes_made_before_play_are_the_ones_play_takes() {
        let mut doc = Document::new_place();
        let parts: Vec<Ref> = (1..=5).map(|i| mesh_part(&mut doc, "rbxassetid://990000000000101", i as f32, true)).collect();
        let mut shapes = Shapes::of(&doc);
        let mut turns = 1;
        while shapes.work(&doc, Duration::ZERO) {
            turns += 1;
        }
        assert!(turns >= parts.len(), "a slice without time makes one shape");
        assert!(!shapes.arrived(), "stored pieces wait for no mesh");
        let keys: Vec<_> = parts.iter().map(|&r| {
            let (_, sig) = part_sig(&doc, r).unwrap();
            let pieces = sig.pieces.as_ref().expect("precomputed pieces");
            crate::physics_mesh::collider_shape(pieces, sig.piece_scale, !sig.collide, sig.anchored).unwrap()
        }).collect();
        let physics = Physics::new(&mut doc);
        for (r, made) in parts.iter().zip(keys) {
            let used = physics.world.colliders[physics.parts[r].collider].shared_shape();
            assert!(Arc::ptr_eq(&used.0, &made.0), "Play built the shape again");
        }
    }

    #[test]
    fn a_mesh_that_is_not_here_waits_and_is_not_asked_for() {
        let mut doc = Document::new_place();
        mesh_part(&mut doc, "rbxassetid://990000000000102", 1.0, false);
        let mut shapes = Shapes::of(&doc);
        while shapes.work(&doc, Duration::ZERO) {}
        assert_eq!(shapes.waiting.len(), 1);
        assert!(!shapes.arrived());
        assert_eq!(shapes.waiting.len(), 1, "it still waits");
    }
}
