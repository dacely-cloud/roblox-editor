//! Rank fixed engine packs for the bounded capture prefetch. Keep these separate
//! from authored dependencies, which require their own authorization.
use rbx_dom_weak::{ustr, Instance};
use roblox_editor_core::{
    doc::{self, Document},
    terrain, terrain_mat,
};
use roblox_editor_render::matpack;
use std::{cmp::Reverse, collections::HashMap};

pub(super) struct Materials {
    modern: bool,
    counts: HashMap<u64, (usize, usize)>,
}

impl Materials {
    pub(super) fn new(document: &Document) -> Self {
        let modern = doc::use_2022_materials(document);
        let mut result = Self {
            modern,
            counts: HashMap::new(),
        };
        if let Some(Ok(voxels)) = terrain::Voxels::from_dom(&document.dom) {
            for (slot, present) in terrain::materials_present(&voxels).into_iter().enumerate() {
                if present {
                    if let Some(mat) = terrain_mat::material(slot as u8, modern) {
                        for face in mat.faces.iter().flatten() {
                            result.counts.entry(face.pack).or_default().0 += 1;
                        }
                    }
                }
            }
        }
        result
    }

    pub(super) fn inspect(&mut self, instance: &Instance) {
        let Some(material) = doc::enum_u32(instance.properties.get(&ustr("Material")).cloned())
        else {
            return;
        };
        if doc::is_a(&instance.class, "BasePart") {
            if let Some(row) = matpack::entry(material, self.modern) {
                self.counts.entry(row.pack).or_default().0 += 1;
                self.counts.entry(row.detail).or_default().1 += 1;
            }
        }
    }

    pub(super) fn ranked(self) -> Vec<String> {
        let mut packs: Vec<_> = self
            .counts
            .into_iter()
            .filter(|(id, _)| matpack::preview::standard(*id))
            .collect();
        packs.sort_unstable_by_key(|&(id, counts)| (Reverse(counts), id));
        // Keep the extra JSON under 768 bytes in the bounded edit report.
        packs
            .into_iter()
            .take(32)
            .map(|(id, _)| id.to_string())
            .collect()
    }
}
