//! Public built-in materials enter the isolated player as three bounded
//! KTX2 chains. No URLs, credentials or network calls enter the renderer.
use super::{ACR_REPS, KTX2_MAGIC, PRE_2022, TERRAIN_BIT, Y2022, Y2022_4K};
use roblox_editor_core::{terrain, terrain_mat, texture_pack::ACR_BIT};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

const MAGIC: &[u8; 8] = b"NEXAMAT1";
const MAX_BYTES: usize = 4 << 20;
static STANDARD: LazyLock<HashSet<u64>> = LazyLock::new(|| {
    let mut ids = HashSet::new();
    for row in PRE_2022.iter().chain(&Y2022).chain(&Y2022_4K) {
        ids.extend([row.pack, row.detail]);
    }
    for current in [false, true] {
        for slot in 0..terrain::MATERIAL_SLOTS {
            if let Some(mat) = terrain_mat::material(slot as u8, current) {
                ids.extend(mat.faces.iter().flatten().map(|face| face.pack));
            }
        }
    }
    ids.remove(&0);
    ids.remove(&super::PLASTIC_LOCAL_DETAIL_PACK);
    ids
});

pub fn standard(id: u64) -> bool {
    STANDARD.contains(&id)
}

fn word(bytes: &[u8], index: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(index..index + 4)?.try_into().ok()?,
    ))
}

fn chains(bytes: &[u8]) -> Option<[&[u8]; 3]> {
    if bytes.len() > MAX_BYTES || !bytes.starts_with(MAGIC) {
        return None;
    }
    let mut offset = 20;
    let mut maps = [&[][..]; ACR_REPS.len()];
    for (i, map) in maps.iter_mut().enumerate() {
        let length = word(bytes, 8 + i * 4)? as usize;
        if !(104..=2 << 20).contains(&length) {
            return None;
        }
        let end = offset + length;
        *map = bytes.get(offset..end)?;
        offset = end;
        let size = word(map, 20)?;
        if !map.starts_with(KTX2_MAGIC)
            || !size.is_power_of_two()
            || size > 1024
            || size != word(map, 24)?
            || word(map, 28)? != 0
            || word(map, 32)? != 0
            || word(map, 36)? != 1
            || !(1..=size.ilog2() + 1).contains(&word(map, 40)?)
        {
            return None;
        }
    }
    (offset == bytes.len()).then_some(maps)
}

pub fn valid(id: u64, bytes: &[u8]) -> bool {
    standard(id) && chains(bytes).is_some()
}

pub(super) fn decode(id: u64, bytes: &[u8]) -> Result<([bool; 5], super::Pixels), String> {
    let maps = chains(bytes).ok_or("Invalid built-in material")?;
    let reps = maps
        .into_iter()
        .map(super::ktx2_levels)
        .collect::<Result<Vec<_>, _>>()?;
    super::combine_acr(id, &reps)
}

// Isolated from the user-upload VFS so a public map never evicts a
// character, audio clip, texture override or script-owned binding.
static CONTENT: LazyLock<Mutex<HashMap<u64, Arc<Vec<u8>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn content(id: u64) -> Option<Arc<Vec<u8>>> {
    CONTENT.lock().ok()?.get(&id).cloned()
}

pub fn install(id: u64, bytes: Vec<u8>) -> bool {
    if !valid(id, &bytes) {
        return false;
    }
    {
        let Ok(mut content) = CONTENT.lock() else {
            return false;
        };
        if content.contains_key(&id)
            || content.len() >= 128
            || content.values().map(|data| data.len()).sum::<usize>() + bytes.len() > 32 << 20
        {
            return false;
        }
        content.insert(id, Arc::new(bytes));
    }
    roblox_editor_core::studio_vfs::resolved_preview_asset(id);
    delivered(id);
    true
}

/// A static preview may have already cached fallback pixels before Play
/// begins tracing misses. Revisit only those packs, without scanning the DOM.
pub fn request_missing() {
    let ids: Vec<u64> = super::store()
        .states
        .lock()
        .expect("material states")
        .keys()
        .map(|key| key & !(TERRAIN_BIT | ACR_BIT))
        .filter(|id| standard(*id))
        .collect();
    for id in ids {
        if content(id).is_none() {
            let _ = roblox_editor_core::studio_vfs::read_rbx_asset(id);
        }
    }
}

pub fn remove(id: u64) {
    if let Ok(mut cache) = CONTENT.lock() {
        cache.remove(&id);
    }
}

/// Keep the texture-array index stable, including across a Play restart.
/// If the temporary map is still being built, invalidate it on the first
/// lookup after completion so a late job cannot overwrite a real texture.
fn delivered(id: u64) {
    let store = super::store();
    let states = store.states.lock().expect("material states");
    let mut stale = store.stale.lock().expect("material refresh");
    for key in [id, id | TERRAIN_BIT, id | TERRAIN_BIT | ACR_BIT] {
        if states.contains_key(&key) {
            stale.insert(key);
        }
    }
    store
        .generation
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// CLI only. A host-created directory contains at most eight public packs.
/// Staging precedes user snapshot installation so explicit bindings win.
#[cfg(not(target_arch = "wasm32"))]
pub fn install_staged(directory: &std::path::Path) {
    use std::io::Read;
    let Ok(dir) = std::fs::read_dir(directory) else {
        return;
    };
    let mut remaining = 8usize << 20;
    for item in dir.take(8).flatten() {
        let Some(id) = item
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u64>().ok())
        else {
            continue;
        };
        if !standard(id) || !item.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(file) = std::fs::File::open(item.path()) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file
            .take((remaining.min(MAX_BYTES) + 1) as u64)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= remaining
            && valid(id, &bytes)
        {
            remaining -= bytes.len();
            install(id, bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unlisted_and_oversized_materials() {
        assert!(standard(115089551732435));
        assert!(!standard(42));
        assert!(!standard(super::super::PLASTIC_LOCAL_DETAIL_PACK));
        assert!(!valid(115089551732435, b"NEXAMAT1"));
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!valid(115089551732435, &bytes));
    }
}
