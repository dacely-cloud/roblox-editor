//! Separate WebAssembly workers cannot resolve each other's terrain registry.
//! Send real SmoothGrid bytes inside the existing snapshot property. The
//! initial image is complete and later deltas name only changed chunks.
use super::{Body, Delta, Document, MissingSnapshot, PropMap, PropertyEdit, Ref, Variant};
use rbx_dom_weak::ustr;
use roblox_editor_core::{
    terrain::Voxels,
    terrain_store::{self, Shared},
};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Source {
    // The sole Workspace.Terrain, the simulator's grid and the last sent revision.
    base: Option<(Ref, u64, u64)>,
}

#[derive(Default)]
pub(super) struct Receiver {
    grid: Option<(Ref, Arc<Shared>)>,
}

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Patch {
    terrain: Ref,
    keys: Vec<[i32; 3]>,
}

impl Source {
    pub(super) fn prepare(&mut self, mut body: Body) -> (Body, Option<Patch>) {
        let mut patch = None;
        match &mut body {
            Body::Replace { mirror, .. } => {
                self.base = None;
                for id in terrain_store::stand_ins(&mirror.dom) {
                    if let Some(node) = mirror.dom.get_by_ref_mut(id) {
                        self.encode(id, &mut node.properties, false);
                    }
                }
            }
            Body::Delta(delta) => {
                if self.base.is_some_and(|(id, ..)| delta.deleted.contains(&id)) {
                    self.base = None;
                }
                for node in delta.tree.values_mut().filter(|node| node.class == "Terrain") {
                    self.encode(node.referent(), &mut node.properties, false);
                }
                // SmoothGrid changes use Map, never a single-value pose edit.
                for edit in &mut delta.properties {
                    if let PropertyEdit::Map(id, props) = edit {
                        if let Some(change) = self.encode(*id, props, patch.is_none()) {
                            patch = Some(change);
                        }
                    }
                }
            }
        }
        (body, patch)
    }

    fn encode(&mut self, id: Ref, props: &mut PropMap, incremental: bool) -> Option<Patch> {
        let key = ustr("SmoothGrid");
        let base = self.base.filter(|(r, ..)| *r == id);
        if base.is_some() {
            self.base = None;
        }
        let Some(Variant::BinaryString(raw)) = props.get(&key) else {
            return None;
        };
        let grid = match terrain_store::resolve(raw.as_ref())? {
            Ok(grid) => grid,
            Err(error) => {
                log::warn!("{error}");
                props.insert(key, Variant::BinaryString(Voxels::empty().encode().into()));
                return None;
            }
        };
        let since = base.and_then(|(_, store, revision)| (incremental && store == grid.id()).then_some(revision));
        let sent = grid.encode_since(since);
        self.base = Some((id, grid.id(), sent.revision));
        props.insert(key, Variant::BinaryString(sent.bytes.into()));
        sent.keys.map(|keys| Patch { terrain: id, keys })
    }
}

impl Receiver {
    /// Validate the base before the document changes. The new stand-in
    /// belongs only to the drawing worker and remains alive between frames.
    pub(super) fn prepare(
        &mut self,
        doc: &Document,
        mut delta: Delta,
        patch: Option<Patch>,
    ) -> Result<Delta, MissingSnapshot> {
        if let Some(Patch { terrain, keys }) = patch {
            let key = ustr("SmoothGrid");
            let value = delta
                .properties
                .iter_mut()
                .find_map(|edit| match edit {
                    PropertyEdit::Map(id, props) if *id == terrain => props.get_mut(&key),
                    _ => None,
                })
                .ok_or(MissingSnapshot)?;
            let Variant::BinaryString(bytes) = value else {
                return Err(MissingSnapshot);
            };
            *value = terrain_store::apply_patch(&mut self.grid, &doc.dom, terrain, keys, bytes.as_ref())
                .map_err(|_| MissingSnapshot)?;
        } else if let Some((id, _)) = &self.grid {
            if delta.deleted.contains(id)
                || delta.tree.contains_key(id)
                || delta
                    .properties
                    .iter()
                    .any(|edit| matches!(edit, PropertyEdit::Map(r, _) if r == id))
            {
                self.grid = None;
            }
        }
        Ok(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        camera::Camera,
        snapshot::{SnapshotReceiver, SnapshotSource},
    };
    use rbx_dom_weak::InstanceBuilder;

    #[test]
    fn workers_transfer_a_grid_then_just_changed_or_deleted_chunks() {
        let mut live = Document::empty();
        let workspace = live.dom.insert(live.dom.root_ref(), InstanceBuilder::new("Workspace"));
        let id = live.dom.insert(workspace, InstanceBuilder::new("Terrain"));
        let mut mirror = Document::empty();
        let mut camera = Camera::default();
        let mut source = SnapshotSource::default();
        let mut receiver = SnapshotReceiver::default();
        let grid = Shared::new();
        let rock = roblox_editor_core::terrain::material_index("Rock").unwrap();
        assert!(grid.write((-64..64).map(|x| ([x * 32, 0, 0], (rock, 255, 0)))));
        let send = |source: &mut SnapshotSource, live: &mut Document, grid: &Shared| {
            live.set_prop_live(id, ustr("SmoothGrid"), Variant::BinaryString(grid.stand_in().into()));
            source.capture(live, &Camera::default())
        };
        let same = |mirror: &Document, grid: &Shared| {
            let voxels = Voxels::from_dom(&mirror.dom).unwrap().unwrap();
            assert_eq!(voxels.encode(), grid.read(Voxels::encode));
        };
        let first = send(&mut source, &mut live, &grid);
        assert!(first.terrain_patch.is_none());
        first.apply(&mut receiver, &mut mirror, &mut camera).unwrap();
        assert!(!terrain_store::has_stand_in(&mirror.dom));
        same(&mirror, &grid);

        for cell in [(rock, 120, 0), (0, 0, 0)] {
            assert!(grid.write([([-32, 0, 0], cell)]));
            let next = send(&mut source, &mut live, &grid);
            let patch = next.terrain_patch.as_ref().unwrap();
            assert_eq!(patch.keys, [[-1, 0, 0]]);
            assert_eq!(patch.terrain, id);
            next.apply(&mut receiver, &mut mirror, &mut camera).unwrap();
            let local = receiver.terrain.grid.as_ref().unwrap().1.id();
            assert_ne!(local, grid.id());
            same(&mirror, &grid);
        }

        // A patch after a lost publication cannot be applied to the older
        // grid. Its chunks must stay untouched until a full image arrives.
        let before = grid.read(Voxels::encode);
        assert!(grid.write([([0, 0, 0], (rock, 75, 0))]));
        drop(send(&mut source, &mut live, &grid));
        assert!(grid.write([([32, 0, 0], (rock, 80, 0))]));
        let later = send(&mut source, &mut live, &grid);
        assert!(later.terrain_patch.is_some());
        assert!(matches!(
            later.apply(&mut receiver, &mut mirror, &mut camera),
            Err(MissingSnapshot)
        ));
        assert_eq!(Voxels::from_dom(&mirror.dom).unwrap().unwrap().encode(), before);

        // Rejoining with no access to the first worker's registry must
        // provide a fresh base. Drop the source before the receiver reads it.
        source.reset();
        let full = send(&mut source, &mut live, &grid);
        let expected = grid.read(Voxels::encode);
        drop(grid);
        full.apply(&mut receiver, &mut mirror, &mut camera).unwrap();
        assert!(receiver.terrain.grid.is_none());
        assert_eq!(Voxels::from_dom(&mirror.dom).unwrap().unwrap().encode(), expected);
    }
}
