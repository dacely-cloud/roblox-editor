//! World assets for native no-render playtests. Drawing normally requests these
//! from the VFS. Here we only report missing IDs, without fetching or decoding.

use rbx_dom_weak::types::Ref;
use roblox_editor_core::{
    doc::{content_string, Document, Mark, Reader},
    studio_vfs::trace_preview_preload as request,
};
use std::collections::HashSet;

fn visual(key: &str) -> bool {
    matches!(
        key,
        "Texture"
            | "TextureID"
            | "TextureId"
            | "TextureContent"
            | "MeshId"
            | "MeshContent"
            | "ColorMap"
            | "ColorMapContent"
            | "MetalnessMap"
            | "MetalnessMapContent"
            | "NormalMap"
            | "NormalMapContent"
            | "RoughnessMap"
            | "RoughnessMapContent"
            | "EmissiveMaskContent"
            | "ShirtTemplate"
            | "ShirtTemplateContent"
            | "PantsTemplate"
            | "PantsTemplateContent"
            | "Graphic"
            | "BaseTextureContent"
            | "OverlayTextureContent"
    )
}

fn inspect(doc: &Document, world: Ref, id: Ref) {
    let Some(instance) = doc.dom.get_by_ref(id) else {
        return;
    };
    if !matches!(
        instance.class.as_str(),
        "Decal"
            | "Texture"
            | "ParticleEmitter"
            | "Beam"
            | "Trail"
            | "MeshPart"
            | "SpecialMesh"
            | "FileMesh"
            | "SurfaceAppearance"
            | "Shirt"
            | "Pants"
            | "ShirtGraphic"
            | "CharacterMesh"
    ) || !doc.in_world(world, id)
    {
        return;
    }
    // Explicit properties only. The engine supplies stock defaults.
    for (key, value) in &instance.properties {
        if visual(key.as_str()) {
            if let Some(uri) = content_string(Some(value.clone())) {
                request(&uri);
            }
        }
    }
}

pub(super) fn trace(doc: &mut Document) {
    // The GPU effects pass normally owns this journal cursor. Ignore movement,
    // poses and tint changes without allocating a copy of the frame's journal.
    let Some(world) = doc.workspace() else { return };
    let mut roots = Vec::new();
    let mut changed = Vec::new();
    if !doc.visit_marks_for(Reader::Effects, |mark| match *mark {
        Mark::Tree(id) => roots.push(id),
        Mark::Prop(id, key) if visual(key.as_str()) => changed.push(id),
        _ => {}
    }) {
        for instance in doc.dom.descendants_of(world) {
            inspect(doc, world, instance.referent());
        }
        return;
    }

    // A model and its children may all have been reparented on this tick.
    // Traverse overlapping subtrees once, keeping the journal's root order.
    let mut seen = HashSet::new();
    roots.reverse();
    while let Some(id) = roots.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(instance) = doc.dom.get_by_ref(id) {
            inspect(doc, world, id);
            roots.extend(instance.children().iter().rev().copied());
        }
    }
    for id in changed {
        if seen.insert(id) {
            inspect(doc, world, id);
        }
    }
}
