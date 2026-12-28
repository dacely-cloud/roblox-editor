//! Dedicated EditableMesh vertex buffers. Asset-cache eviction happens
//! before the world and ViewportFrame draws change, so their slots may
//! still be in use until both scenes have been updated.
use super::{BUILTIN_MESHES, Mesh, MeshFidelity, Renderer};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Default)]
pub(super) struct LiveMeshes {
    /// Both cull modes draw the same allocation. Each slot points at the
    /// original, including the original itself.
    pub(super) owner: FxHashMap<u32, u32>,
    pub(super) colors: super::live_colors::LiveColors,
    retired: FxHashSet<u32>,
    free: Vec<u32>,
}

impl Renderer {
    pub(super) fn insert_live_mesh(&mut self, mesh: Mesh, original: Option<u32>) -> u32 {
        let index = if let Some(index) = self.live_meshes.free.pop() {
            self.meshes[index as usize + BUILTIN_MESHES] = mesh;
            index
        } else {
            let index = (self.meshes.len() - BUILTIN_MESHES) as u32;
            self.meshes.push(mesh);
            index
        };
        self.live_meshes.owner.insert(index, original.unwrap_or(index));
        self.note_pose(index);
        index
    }

    /// A cache entry can also point at a regular mesh loaded from the last
    /// snapshot. Those allocations belong to the pool and must stay there.
    pub fn retire_live_mesh(&mut self, index: u32) {
        if let Some(&owner) = self.live_meshes.owner.get(&index) {
            self.live_meshes.retired.insert(owner);
        }
    }

    /// Called after both draw lists have seen the same updates. A retired
    /// allocation can outlive its cache entry, e.g. while a replacement is
    /// loading, or in another client window. Check these together and only
    /// when there are slots to reclaim.
    pub fn collect_live_meshes(&mut self) {
        if self.live_meshes.retired.is_empty() {
            return;
        }
        let scenes = self.extra_viewports.values().filter_map(|v| v.scene.as_ref().map(|scene| &scene.items));
        let mut ready = self.live_meshes.retired.clone();
        for items in std::iter::once(&self.items).chain(scenes) {
            // ViewportFrame items are in this table too.
            for index in items.values().flat_map(|item| &item.draws).filter_map(|draw| draw.custom_mesh) {
                if let Some(owner) = self.live_meshes.owner.get(&index) {
                    ready.remove(owner);
                    if ready.is_empty() {
                        return;
                    }
                }
            }
        }
        for index in ready {
            self.live_meshes.retired.remove(&index);
            // Live triangle lists have no LODs, hence only Precise aliases.
            for back in [true, false] {
                if let Some(alias) = self.cull_alias.remove(&(index, back, MeshFidelity::Precise)) {
                    self.recycle_live_slot(alias);
                }
            }
            self.recycle_live_slot(index);
        }
        self.mesh_gen = self.mesh_gen.wrapping_add(1);
    }

    fn recycle_live_slot(&mut self, index: u32) {
        let slot = index as usize + BUILTIN_MESHES;
        self.live_meshes.owner.remove(&index);
        self.live_meshes.colors.recycle(index);
        self.reposed.remove(&slot);
        self.left_box.remove(&slot);
        let key = self.meshes[slot].bind_key;
        if !self.wire_indices.is_empty() && key != self.meshes[0].bind_key {
            self.wire_indices.retain(|k, _| k.0 != key);
        }
        // Drop our handle. Submitted work can still own the buffer, as can
        // the built-in fallback after an allocation failure.
        self.meshes[slot] = self.meshes[0].clone();
        self.live_meshes.free.push(index);
    }
}
