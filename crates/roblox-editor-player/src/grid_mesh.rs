//! Geometry that a mesh contributes to the light grid, shared across gathers.
use glam::Vec3;
use rbx_dom_weak::types::Ref;
use roblox_editor_core::doc::{enum_u32, vec3_of, Document};
use roblox_editor_physics::physics_mesh::{self, Geometry, Pieces, FIDELITY_BOX, FIDELITY_DEFAULT};
use roblox_editor_render::lightgrid::{GridPrim, Prim};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Bounds are shared by every instance of the same asset and fidelity.
/// A build returns just the entries it learned while resolving missing meshes.
pub(crate) type UnitBoxes = Arc<[(Vec3, Vec3)]>;
pub(crate) type HullCache = rustc_hash::FxHashMap<String, Vec<(u32, UnitBoxes, u64)>>;

pub(crate) fn stamp(initial: Option<Vec3>, boxes: impl IntoIterator<Item = (Vec3, Vec3)>) -> u64 {
    let mut hash = rustc_hash::FxHasher::default();
    initial.map(|v| v.to_array().map(f32::to_bits)).hash(&mut hash);
    for (lo, hi) in boxes {
        lo.to_array().map(f32::to_bits).hash(&mut hash);
        hi.to_array().map(f32::to_bits).hash(&mut hash);
    }
    hash.finish()
}

/// The render thread shares the collider. The build applies current dimensions.
pub(crate) enum Hulls {
    Stored(Arc<Pieces>, Option<Vec3>),
    Asset(UnitBoxes),
}

pub(crate) fn scaled(prims: Vec<(Prim, Option<Hulls>)>) -> Vec<GridPrim> {
    prims.into_iter().map(|(p, hulls)| {
        let bounds = hulls.map(|hulls| match hulls {
            Hulls::Stored(pieces, initial) => {
                let scale = physics_mesh::scale(initial.unwrap_or(p.size), p.size);
                pieces.hulls.iter().map(|h| (h.lo * scale, h.hi * scale)).collect()
            }
            Hulls::Asset(boxes) => boxes.iter().map(|(lo, hi)| (*lo * p.size, *hi * p.size)).collect(),
        });
        (p, bounds)
    }).collect()
}


/// A saved collider belongs to its part. Two instances of the same render
/// asset can have different stored pieces, fidelity or initial dimensions.
pub(crate) enum GridMesh {
    PartBox,
    Asset(u32),
    Stored {
        pieces: Arc<Pieces>,
        initial: Option<Vec3>,
        hash: u64,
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
                    let hash = stamp(initial, pieces.hulls.iter().map(|h| (h.lo, h.hi)));
                    return Self::Stored { pieces, initial, hash };
                }
                _ => {}
            }
        }
        Self::Asset(explicit.unwrap_or(FIDELITY_DEFAULT))
    }

    /// A part's own PhysicalConfigData always takes precedence over its mesh
    /// asset. Only the latter needs a lookup on the physics workers.
    pub(crate) fn resolve<'a>(&'a self, cache: &'a HullCache, id: Option<&'a str>) -> GeometryRef<'a> {
        match self {
            Self::PartBox => GeometryRef::Box,
            Self::Stored { pieces, initial, hash } => GeometryRef::Stored(pieces, *initial, *hash),
            Self::Asset(fid) => {
                let Some(id) = id.filter(|_| !cfg!(target_arch = "wasm32")) else {
                    return GeometryRef::Box;
                };
                match cache.get(id).and_then(|entries| entries.iter().find(|(f, _, _)| f == fid)) {
                    Some((_, boxes, hash)) => GeometryRef::Loaded(boxes, *hash),
                    None => GeometryRef::Missing(id, *fid),
                }
            }
        }
    }
}

pub(crate) enum GeometryRef<'a> {
    Box,
    Stored(&'a Arc<Pieces>, Option<Vec3>, u64),
    Loaded(&'a UnitBoxes, u64),
    Missing(&'a str, u32),
}
