//! Sparse terrain inspection for the offline command environment. The
//! occupied chunks of Workspace.Terrain can be far apart. Their enclosing
//! box, even for two cells, can be much too large to materialize.

use mlua::{Lua, Table};
use roblox_editor_core::{terrain, terrain_mat};
use roblox_editor_engine::runtime::world;
use sha2::{Digest, Sha256};

/// Read the pending edit when called before the next frame. No reference
/// to the command's world or its storage escapes into the Luau environment.
pub(super) fn snapshot(lua: &Lua, with_cells: bool) -> mlua::Result<Option<Table>> {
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
    let mut colors = [[0; 3]; terrain::MATERIAL_SLOTS];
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
        colors[slot] = color;
    }
    let result = lua.create_table()?;
    result.set("digest", roblox_editor_core::lower_hex(digest.finalize()))?;
    if with_cells {
        result.set("land", cells(lua, grid, &colors)?)?;
    }
    Ok(Some(result))
}

/// Terrain:ReadVoxels traversal order, without constructing the per-cell
/// material and occupancy tables in Luau. Runs alternate value and count.
/// Air is zero and a solid or liquid has one of 256 nonzero fill levels.
fn cells(
    lua: &Lua,
    grid: &terrain::Voxels,
    palette: &[[u8; 3]; terrain::MATERIAL_SLOTS],
) -> mlua::Result<Table> {
    const LEVELS: u32 = u8::MAX as u32 + 1;
    let mut keys: Vec<_> = grid.chunk_keys().collect();
    keys.sort_unstable();
    let sample = grid.sampler();
    let boxes = lua.create_table_with_capacity(keys.len(), 0)?;
    let names = lua.create_table()?;
    let colors = lua.create_table()?;
    let mut ids = [0u32; terrain::MATERIAL_SLOTS];
    let mut next_id = 0;
    for key in keys {
        let Some((low, high)) = grid.chunk_bounds(key) else {
            continue;
        };
        let runs = lua.create_table()?;
        let (mut last, mut count) = (0, 0);
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let (mut m, mut share) = sample.get(x, y, z);
                    if m == 0 {
                        share = grid.water(x, y, z);
                        if share > 0.0 {
                            m = terrain::WATER;
                        }
                    }
                    let slot = m as usize;
                    if m != 0 && ids[slot] == 0 {
                        next_id += 1;
                        ids[slot] = next_id;
                        names.raw_push(terrain::material_name(m))?;
                        colors.raw_push(
                            lua.create_sequence_from(palette[slot].map(|n| f64::from(n) / 255.0))?,
                        )?;
                    }
                    let value = ids[slot] * (LEVELS + 1) + (share * LEVELS as f32).round() as u32;
                    if count > 0 && value != last {
                        runs.raw_push(last)?;
                        runs.raw_push(count)?;
                        count = 0;
                    }
                    last = value;
                    count += 1;
                }
            }
        }
        runs.raw_push(last)?;
        runs.raw_push(count)?;
        let chunk = lua.create_table()?;
        let at = low.map(|p| i64::from(p) * terrain::VOXEL as i64);
        let size = [0, 1, 2].map(|axis| high[axis] - low[axis] + 1);
        chunk.set("at", lua.create_sequence_from(at)?)?;
        chunk.set("n", lua.create_sequence_from(size)?)?;
        chunk.set("runs", runs)?;
        boxes.raw_push(chunk)?;
    }
    let land = lua.create_table()?;
    land.set("names", names)?;
    land.set("colors", colors)?;
    land.set("boxes", boxes)?;
    land.set("levels", LEVELS)?;
    Ok(land)
}
