//! Geometry that a mesh contributes to the light grid, shared across gathers.
use glam::Vec3;
use rbx_dom_weak::types::Ref;
use roblox_editor_core::doc::{enum_u32, vec3_of, Document};
use roblox_editor_physics::physics_mesh::{self, Geometry, Pieces, FIDELITY_BOX, FIDELITY_DEFAULT};
use std::sync::Arc;

/// A saved collider belongs to its part. Two instances of the same render
/// asset can have different stored pieces, fidelity or initial dimensions.
pub(crate) enum GridMesh {
    PartBox,
    Asset(u32),
    Stored {
        pieces: Arc<Pieces>,
        initial: Option<Vec3>,
    },
}

impl GridMesh {
    pub(crate) fn read(doc: &Document, part: Ref) -> Self {
        let Some(instance) = doc.dom.get_by_ref(part) else {
            return Self::PartBox;
        };
        let props = &instance.properties;
        let explicit = enum_u32(
            props
                .get(&roblox_editor_core::ukey!("CollisionFidelity"))
                .cloned(),
        );
        if explicit == Some(FIDELITY_BOX) {
            return Self::PartBox;
        }
        // Missing PhysicalConfigData reflects a default BLOCK blob. Only a
        // serialized property can establish the fidelity of a saved mesh.
        if props.contains_key(&roblox_editor_core::ukey!("PhysicalConfigData")) {
            match physics_mesh::of_part(doc, part) {
                Some(Geometry::Block) if explicit.is_none() => return Self::PartBox,
                Some(Geometry::Pieces(pieces))
                    if explicit.is_none_or(|fid| fid == pieces.fidelity) =>
                {
                    if pieces.hulls.is_empty() {
                        return Self::Asset(pieces.fidelity);
                    }
                    let initial = vec3_of(doc.prop(part, "InitialSize"))
                        .or_else(|| vec3_of(doc.prop(part, "MeshSize")))
                        .filter(|v| v.max_element() > 0.0);
                    return Self::Stored { pieces, initial };
                }
                _ => {}
            }
        }
        Self::Asset(explicit.unwrap_or(FIDELITY_DEFAULT))
    }

    /// Keep the decoded hulls shared and apply each part's current dimensions.
    pub(crate) fn bounds(&self, size: Vec3) -> Option<Vec<(Vec3, Vec3)>> {
        let Self::Stored { pieces, initial } = self else {
            return None;
        };
        let scale = physics_mesh::scale(initial.unwrap_or(size), size);
        Some(
            pieces
                .hulls
                .iter()
                .map(|h| (h.lo * scale, h.hi * scale))
                .collect(),
        )
    }
}
