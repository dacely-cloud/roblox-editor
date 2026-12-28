//! Placement and mesh identity shared between wet exports and the script-free
//! opening view. A Studio shell and its transparent cap belong to Play only.
use super::{attribute, entries, number, text};
use crate::doc::{content_string, f32_of, vec3_of};
use crate::math::{rv3, Xform};
use crate::mech::{RAIN_MIN_AREA, RAIN_SLOPE, STREAM_FOCUS_LIMIT};
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Ref, Variant},
    Instance, WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(super) const FOLDER: &str = "NexaWetCovers";
pub(super) const SCHEMA: &str = "wet-1";
pub(super) const LINK: &str = "NexaWetCover";
pub(super) const MARK: &str = "NexaWetCoverage";
// A separate range from generated skies. All ids fit in an exact Luau number.
pub(super) const FIRST_ID: u64 = 8_900_000_000_000_000;
pub(super) const ID_COUNT: u64 = 100_000_000_000_000;
// Validate within the same limits used to generate the files.
pub(super) const MAX_FACES: usize = 256 * 1024;
pub(super) const MAX_BYTES: usize = 16 << 20;
pub(super) const MAX_RECEIVERS: usize = 256;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub(super) at: Xform,
    pub(super) size: Vec3,
}

impl Bounds {
    pub(super) fn read(p: &Instance) -> Option<Self> {
        let at = match p.properties.get(&"CFrame".into()) {
            Some(Variant::CFrame(cf)) => Xform::from_cframe(cf),
            None => Xform {
                pos: Vec3::ZERO,
                rot: Mat3::IDENTITY,
            },
            _ => return None,
        };
        let size = vec3_of(
            p.properties
                .get(&"Size".into())
                .or_else(|| p.properties.get(&"size".into()))
                .cloned(),
        )?;
        (size.is_finite()
            && size.min_element() > 0.0
            && size.max_element() < STREAM_FOCUS_LIMIT
            && at.pos.is_finite()
            && at.pos.abs().max_element() < STREAM_FOCUS_LIMIT
            && at.rot.is_finite()
            && at.rot.to_cols_array().iter().all(|v| v.abs() <= 1.0001))
        .then_some(Self { at, size })
    }
}

pub(super) fn identity(bytes: &[u8]) -> u64 {
    let sha = Sha256::new()
        .chain_update(SCHEMA)
        .chain_update(bytes)
        .finalize();
    FIRST_ID + u64::from_be_bytes(sha[..8].try_into().expect("SHA-256 prefix")) % ID_COUNT
}

pub(super) fn find(dom: &WeakDom, class: &str) -> Option<Ref> {
    dom.root()
        .children()
        .iter()
        .copied()
        .find(|&r| dom.get_by_ref(r).is_some_and(|o| o.class == class))
}

pub(super) fn weather(dom: &WeakDom, ws: Ref) -> Option<f32> {
    let world = dom.get_by_ref(ws)?;
    let off = |o, key| attribute(o, key) == Some(&Variant::Bool(false));
    let lighting = find(dom, "Lighting").and_then(|r| dom.get_by_ref(r));
    if off(world, "Mirrors")
        || off(world, "Air")
        || off(world, "Puddles")
        || lighting.is_some_and(|o| off(o, "Finish"))
    {
        return None;
    }
    let rain = number(world, "Rain").is_some_and(|v| v > 0.0)
        || ["RainOwner", "RainByMaker"]
            .iter()
            .any(|key| !matches!(attribute(world, key), None | Some(Variant::Bool(false))));
    let wet = number(world, "Wet").unwrap_or(0.58) as f32;
    (rain && wet.is_finite() && wet > 0.0).then_some(wet.min(1.0))
}

pub(super) fn eligible(dom: &WeakDom, p: &Instance, bounds: Bounds, alpha: f32) -> bool {
    let size = bounds.size;
    if p.class != "MeshPart"
        || alpha != 0.0
        || size.x * size.z < RAIN_MIN_AREA
        || bounds.at.rot.y_axis.y < (1.0 + RAIN_SLOPE.powi(2)).sqrt().recip()
    {
        return false;
    }
    let mut opt_in = false;
    let mut cur = Some(p);
    while let Some(o) = cur {
        if matches!(o.class.as_str(), "Tool" | "Accessory")
            || ["NoMirror", "Mirrored", "Waves"]
                .iter()
                .any(|key| attribute(o, key) == Some(&Variant::Bool(true)))
            || ["Puddle", "Cover", "Pane"]
                .iter()
                .any(|key| attribute(o, key).is_some())
            || attribute(o, "Puddles") == Some(&Variant::Bool(false))
            || number(o, "Gloss").is_some_and(|v| v <= 0.0)
        {
            return false;
        }
        opt_in |= attribute(o, "Puddles") == Some(&Variant::Bool(true));
        if o.class == "Workspace" {
            break;
        }
        cur = dom.get_by_ref(o.parent());
    }
    // Automatic pooling is for low, load-bearing surfaces. A maker can also
    // opt decorative geometry in when separate parts provide collisions.
    if !opt_in
        && (p.properties.get(&"CanCollide".into()) == Some(&Variant::Bool(false))
            || size.y > size.x.min(size.z) * 0.5)
    {
        return false;
    }
    true
}

/// Source part to full wet mesh for the read-only opening view. Never request
/// a file or accept a Studio-only split shell as a complete replacement.
pub fn preview_wet_covers(dom: &WeakDom) -> HashMap<Ref, Ref> {
    collect_preview(dom, crate::studio_vfs::cached_rbx_asset).unwrap_or_default()
}

fn id_of(part: &Instance) -> Option<u64> {
    let uri = ["MeshId", "MeshContent"]
        .into_iter()
        .find_map(|key| content_string(part.properties.get(&key.into()).cloned()))?;
    if let Some(address) = super::address::parse(&uri) {
        return Some(address.id);
    }
    let digits = uri.strip_prefix("rbxassetid://")?;
    let id = digits.parse::<u64>().ok()?;
    (digits == id.to_string()).then_some(id)
}

fn matches_placement(dom: &WeakDom, source: &Instance, cover: &Instance) -> bool {
    let (Some(base), Some(wet)) = (Bounds::read(source), Bounds::read(cover)) else {
        return false;
    };
    let Some(origin) = id_of(source) else {
        return false;
    };
    let alpha = f32_of(source.properties.get(&"Transparency".into()).cloned()).unwrap_or(0.0);
    source.properties.get(&"Anchored".into()) == Some(&Variant::Bool(true))
        && text(cover, "NexaWetOrigin") == Some(origin.to_string().as_str())
        && base.size == wet.size
        && base.at.pos == wet.at.pos
        && base.at.rot == wet.at.rot
        && attribute(cover, "NexaWetSize") == Some(&Variant::Vector3(rv3(base.size)))
        && attribute(cover, "NexaWetPosition") == Some(&Variant::Vector3(rv3(base.at.pos)))
        && eligible(dom, source, base, alpha)
}

pub(super) fn collect_preview(
    dom: &WeakDom,
    resident: impl Fn(u64) -> Option<std::sync::Arc<Vec<u8>>>,
) -> Option<HashMap<Ref, Ref>> {
    let ws = find(dom, "Workspace")?;
    let world = dom.get_by_ref(ws)?;
    if attribute(world, "NexaSurfaceReflections") != Some(&Variant::Bool(true)) {
        return None;
    }
    weather(dom, ws)?;
    let storage = dom.get_by_ref(find(dom, "ReplicatedStorage")?)?;
    let mut folders = storage
        .children()
        .iter()
        .filter_map(|&r| dom.get_by_ref(r))
        .filter(|o| o.name == FOLDER);
    let folder = folders.next()?;
    if folders.next().is_some()
        || folder.class != "Folder"
        || text(folder, "Schema") != Some(SCHEMA)
        || attribute(folder, "NexaWetFallback") == Some(&Variant::Bool(true))
        || folder.children().len() > MAX_RECEIVERS
    {
        return None;
    }

    // Check only resident v2 meshes written by this exporter. The normal
    // decoder still checks the geometry before it can replace a source draw.
    let mut meshes = HashSet::new();
    let mut seen = HashSet::new();
    for entry in entries(dom) {
        if !(FIRST_ID..FIRST_ID + ID_COUNT).contains(&entry.id) {
            continue;
        }
        if !seen.insert(entry.id) {
            return None;
        }
        if entry.kind == "mesh" && entry.format == "mesh" {
            meshes.insert(entry.id);
        }
    }
    let mut left = MAX_BYTES;
    let mut faces = MAX_FACES;
    let mut templates = HashMap::new();
    // A native full mask also carries contact data. Identify both members
    // of a Studio split by the shell's link, even when the cap fits the tile.
    let caps: HashSet<_> = folder
        .children()
        .iter()
        .filter_map(|&r| text(dom.get_by_ref(r)?, "NexaWetWindow"))
        .collect();
    for &r in folder.children() {
        let item = dom.get_by_ref(r)?;
        if item.class != "MeshPart"
            || attribute(item, MARK) != Some(&Variant::Bool(true))
            || attribute(item, "NexaWetWindow").is_some()
            || caps.contains(item.name.as_str())
        {
            continue;
        }
        let Some(id) = id_of(item) else { continue };
        if !meshes.contains(&id) || item.name != id.to_string() {
            continue;
        }
        let Some(bytes) = resident(id) else {
            continue;
        };
        left = left.checked_sub(bytes.len())?;
        if !bytes.starts_with(b"version 2.00\n\x0c\x00\x28\x0c") || bytes.len() < 25 {
            continue;
        }
        let count = u32::from_le_bytes(bytes[21..25].try_into().ok()?) as usize;
        faces = faces.checked_sub(count)?;
        if count == 0 || identity(&bytes) != id {
            continue;
        }
        if templates.insert(item.name.as_str(), item).is_some() {
            return None;
        }
    }
    if templates.is_empty() {
        return None;
    }

    // Two tiles of the same source mesh may have different water coverage.
    let mut links = HashMap::new();
    let mut pending = vec![ws];
    while let Some(r) = pending.pop() {
        let source = dom.get_by_ref(r)?;
        if source.class == "ViewportFrame" {
            continue;
        }
        pending.extend(source.children());
        let Some(key) = text(source, LINK) else {
            continue;
        };
        let Some(cover) = templates.remove(key) else {
            continue;
        };
        if matches_placement(dom, source, cover) {
            links.insert(r, cover.referent());
        }
        if templates.is_empty() {
            break;
        }
    }
    Some(links)
}
