//! Prepare disconnected scenery in the offline edit transaction. Studio's
//! lighting grid fills each physics piece even on non-interactive scenery.

use mlua::{AnyUserData, Error, Lua};
use rbx_dom_weak::{
    types::{Enum, SharedString, Variant},
    ustr,
};
use roblox_editor_core::{
    assets,
    doc::{content_string, vec3_of},
    mesh,
};
use roblox_editor_engine::runtime::{LInst, world};
use roblox_editor_physics::physics_mesh;

/// Refine the placeholder box on an unparented scenery template. Keep the
/// asset's mass properties and flags intact. There is no active assembly
/// or live collider to replace. Connected meshes already have one box.
pub(super) fn prepare(lua: &Lua, part: AnyUserData) -> mlua::Result<usize> {
    let id = part.borrow::<LInst>()?.0;
    let mut runtime = world(lua)?;
    let doc = runtime.d();
    let instance = doc
        .dom
        .get_by_ref(id)
        .ok_or_else(|| Error::runtime("missing scenery template"))?;
    if instance.class != "MeshPart"
        || instance.parent().is_some()
        || !matches!(doc.prop(id, "Anchored"), Some(Variant::Bool(true)))
        || !["CanCollide", "CanTouch", "CanQuery"]
            .iter()
            .all(|name| matches!(doc.prop(id, name), Some(Variant::Bool(false))))
        || physics_mesh::fidelity(doc, id) != Some(physics_mesh::FIDELITY_BOX)
    {
        return Err(Error::runtime(
            "expected a detached, anchored, non-interactive MeshPart with box fidelity",
        ));
    }
    let Some(triangles) =
        content_string(doc.prop(id, "MeshId")).and_then(|key| assets::mesh_triangles(&key))
    else {
        return Ok(0);
    };
    let bounds = mesh::component_bounds(&triangles);
    if bounds.len() > 1 {
        let size = vec3_of(doc.prop(id, "InitialSize"))
            .or_else(|| vec3_of(doc.prop(id, "MeshSize")))
            .ok_or_else(|| Error::runtime("missing original mesh size"))?;
        let data = physics_mesh::encode_component_boxes(&bounds, size).map_err(Error::runtime)?;
        let instance = runtime
            .dm()
            .dom
            .get_by_ref_mut(id)
            .ok_or_else(|| Error::runtime("missing scenery template"))?;
        instance.properties.insert(
            ustr("PhysicalConfigData"),
            Variant::SharedString(SharedString::new(data)),
        );
        instance.properties.insert(
            ustr("CollisionFidelity"),
            Variant::Enum(Enum::from_u32(physics_mesh::FIDELITY_DEFAULT)),
        );
    }
    Ok(bounds.len())
}

/// A light bake can split UV seams without changing a single triangle.
/// Keep the exact authored solids and inertia instead of recomputing
/// them from the new UVs. The caller still uses the usual ApplyMesh path.
pub(super) fn reuse_physics(
    lua: &Lua,
    (replacement, original): (AnyUserData, AnyUserData),
) -> mlua::Result<bool> {
    let target = replacement.borrow::<LInst>()?.0;
    let source = original.borrow::<LInst>()?.0;
    let mut runtime = world(lua)?;
    let doc = runtime.d();
    let Some(part) = doc.dom.get_by_ref(target) else {
        return Ok(false);
    };
    if target == source
        || part.class != "MeshPart"
        || part.parent().is_some()
        || !doc.class_of(source).is_some_and(|kind| kind == "MeshPart")
        || physics_mesh::fidelity(doc, target) != Some(physics_mesh::FIDELITY_BOX)
        || !matches!(doc.prop(source, "PhysicalConfigData"), Some(Variant::SharedString(data)) if !data.data().is_empty())
    {
        return Ok(false);
    }
    let size = |id| vec3_of(doc.prop(id, "InitialSize"));
    let geometry =
        |id| content_string(doc.prop(id, "MeshId")).and_then(|key| assets::mesh_triangles(&key));
    if size(source).is_none_or(|extent| Some(extent) != size(target)) {
        return Ok(false);
    }
    let (Some(before), Some(after)) = (geometry(source), geometry(target)) else {
        return Ok(false);
    };
    if before.is_empty() || before != after {
        return Ok(false);
    }
    let fields =
        physics_mesh::MESH_PHYSICS_PROPERTIES.map(|key| (ustr(key), doc.prop(source, key)));
    let instance = runtime
        .dm()
        .dom
        .get_by_ref_mut(target)
        .ok_or_else(|| Error::runtime("missing replacement template"))?;
    for (name, value) in fields {
        if let Some(value) = value {
            instance.properties.insert(name, value);
        } else {
            instance.properties.remove(&name);
        }
    }
    Ok(true)
}
