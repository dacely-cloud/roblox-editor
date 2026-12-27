//! Sparse terrain inspection for the offline command environment. The
//! occupied chunks of Workspace.Terrain can be far apart. Their enclosing
//! box, even for two cells, can be much too large to materialize.

use mlua::{Lua, Table};
use roblox_editor_core::{terrain, terrain_mat};
use roblox_editor_engine::runtime::world;
use sha2::{Digest, Sha256};

/// Read the pending edit when called before the next frame. No reference
/// to the command's world or its storage escapes into the Luau environment.
pub(super) fn snapshot(lua: &Lua, with_bounds: bool) -> mlua::Result<Option<Table>> {
    let world = world(lua)?;
    let doc = world.d();
    let Some(id) = doc.workspace().and_then(|ws| doc.find_child(ws, "Terrain")) else {
        return Ok(None);
    };
    let saved;
    let grid = match &world.terrain_edit {
        Some((target, grid)) if *target == id => grid.as_ref(),
        _ => {
            let Some(blob) = terrain::Voxels::from_dom(&doc.dom) else {
                return Ok(None);
            };
            saved = blob.map_err(mlua::Error::runtime)?;
            &saved
        }
    };
    if grid.count() == 0 {
        return Ok(None);
    }

    // Canonical SmoothGrid orders chunks by coordinate, regardless of insertion
    // order. Include the effective colours of the materials the terrain uses.
    let mut digest = Sha256::new();
    digest.update(grid.encode());
    let palette = doc
        .prop(id, "MaterialColors")
        .as_ref()
        .and_then(terrain_mat::material_colors_bytes);
    let materials = lua.create_table()?;
    for (slot, used) in terrain::materials_present(grid)
        .into_iter()
        .enumerate()
        .skip(1)
    {
        if !used {
            continue;
        }
        let color = palette
            .as_deref()
            .and_then(|bytes| bytes.get(slot * 3..slot * 3 + 3))
            .and_then(|rgb| <[u8; 3]>::try_from(rgb).ok())
            .unwrap_or_else(|| terrain::material_color(slot as u8));
        digest.update([slot as u8]);
        digest.update(color);
        if with_bounds {
            materials.set(
                terrain::material_name(slot as u8),
                lua.create_sequence_from(color)?,
            )?;
        }
    }
    let result = lua.create_table()?;
    result.set("digest", format!("{:x}", digest.finalize()))?;
    if with_bounds {
        let mut keys: Vec<_> = grid.chunk_keys().collect();
        keys.sort_unstable();
        let boxes = lua.create_table_with_capacity(keys.len(), 0)?;
        for key in keys {
            if let Some((low, high)) = grid.chunk_bounds(key) {
                // Inclusive cell bounds. The command can read each region
                // through Terrain:ReadVoxels without reading the space between.
                boxes.raw_push(lua.create_sequence_from(low.into_iter().chain(high))?)?;
            }
        }
        result.set("bounds", boxes)?;
        result.set("materials", materials)?;
    }
    Ok(Some(result))
}
