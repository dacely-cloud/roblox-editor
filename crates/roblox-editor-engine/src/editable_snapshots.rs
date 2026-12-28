//! A mesh file belongs to the EditableMesh's latest snapshot and the
//! MeshParts using that generation. Drawing and ownership are independent:
//! an unparented part can return to the scene or be cloned after Destroy.
use super::{live, HashMap, HashSet, LiveSet, Ref, Vec3};
use roblox_editor_core::{assets, editable_source::MESH_OBJ_PREFIX};

pub(super) struct Snapshot {
    pub(super) bounds: (Vec3, Vec3),
    owners: usize,
}

/// Links belong to the world that owns the DOM, including detached subtrees.
#[derive(Default)]
pub(crate) struct Links {
    parts: HashMap<Ref, (Ref, String)>,
    exposed: HashSet<String>,
}

impl Links {
    pub(crate) fn has_parts(&self) -> bool {
        !self.parts.is_empty()
    }

    pub(crate) fn mesh(&self, part: Ref) -> Option<Ref> {
        self.parts.get(&part).map(|(mesh, _)| *mesh)
    }

    pub(crate) fn attach(&mut self, part: Ref, mesh: Ref, id: &str) {
        if self.parts.get(&part).is_some_and(|(old, key)| *old == mesh && key == id) {
            return;
        }
        let retained = live(|l| l.retain_snapshot(id));
        self.detach(part);
        if retained {
            self.parts.insert(part, (mesh, id.to_owned()));
        }
    }

    pub(crate) fn copy_from(&mut self, source: Ref, part: Ref) {
        if source != part {
            match self.parts.get(&source).cloned() {
                Some((mesh, id)) => self.attach(part, mesh, &id),
                None => self.detach(part),
            }
        }
    }

    /// A raw id returned to Lua may outlive all parts. The world owns it
    /// from this point on, even when the callback stores just the string.
    pub(crate) fn keep_uri(&mut self, id: &str) {
        if id.starts_with(MESH_OBJ_PREFIX) && !self.exposed.contains(id) && live(|l| l.retain_snapshot(id)) {
            self.exposed.insert(id.to_owned());
        }
    }

    pub(crate) fn detach(&mut self, part: Ref) {
        if let Some((_, id)) = self.parts.remove(&part) {
            live(|l| l.release_snapshot(&id));
        }
    }

    pub(super) fn clear(&mut self) {
        if !self.parts.is_empty() || !self.exposed.is_empty() {
            live(|l| {
                for (_, (_, id)) in self.parts.drain() {
                    l.release_snapshot(&id);
                }
                for id in self.exposed.drain() {
                    l.release_snapshot(&id);
                }
            });
        }
    }
}

impl LiveSet {
    pub(super) fn new_snapshot(&mut self, mesh: Ref, id: &str, bounds: (Vec3, Vec3)) {
        let ids = self.of_em.entry(mesh).or_default();
        let previous = ids.last().cloned();
        ids.push(id.to_owned());
        self.snapshots.insert(id.to_owned(), Snapshot { bounds, owners: 0 });
        // Content.fromObject still resolves the current generation without
        // any MeshParts. Older generations have only their explicit owners.
        if let Some(old) = previous {
            self.retire_if_unused(&old);
        }
    }

    fn retain_snapshot(&mut self, id: &str) -> bool {
        let Some(snapshot) = self.snapshots.get_mut(id) else { return false };
        snapshot.owners += 1;
        true
    }

    fn release_snapshot(&mut self, id: &str) {
        if let Some(snapshot) = self.snapshots.get_mut(id) {
            snapshot.owners -= 1;
            self.retire_if_unused(id);
        }
    }

    pub(super) fn has_snapshot_owners(&self, mesh: Ref) -> bool {
        self.of_em.get(&mesh).is_some_and(|ids| {
            ids.iter().any(|id| self.snapshots.get(id).is_some_and(|s| s.owners != 0))
        })
    }

    pub(super) fn retire_if_unused(&mut self, id: &str) -> bool {
        if !self.snapshots.get(id).is_some_and(|s| s.owners == 0) {
            return false;
        }
        if let Some(em) = self.by_id.get(id).map(|x| x.em) {
            if let Some(ids) = self.of_em.get_mut(&em) {
                if ids.last().is_some_and(|last| last == id) && !self.dying.contains_key(&em) {
                    return false;
                }
                ids.retain(|key| key != id);
                if ids.is_empty() {
                    self.of_em.remove(&em);
                    self.edits.remove(&em);
                    self.changed.remove(&em);
                    self.dying.remove(&em);
                }
            }
        }
        self.snapshots.remove(id);
        self.forget_copy(id);
        assets::retire_generated(id);
        true
    }

    fn forget_copy(&mut self, id: &str) {
        self.moved.remove(id);
        let last = self.by_id.remove(id);
        if self.frozen.remove(id).is_some() || last.is_some_and(|x| !x.users.is_empty() || x.em.is_none()) {
            self.replaced.push(id.to_owned());
        }
    }
}

/// The sender has released the last owner. Forget streamed geometry as
/// well as the file, including any pending edits before the next draw.
pub(crate) fn forget_received(id: &str) {
    if id.starts_with(MESH_OBJ_PREFIX) {
        live(|l| {
            if l.by_id.get(id).is_some_and(|x| x.em.is_none()) {
                l.forget_copy(id);
                assets::unregister_generated(id);
            }
        });
    }
}
