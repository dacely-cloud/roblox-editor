//! Static shallow water for rainy places. Only inspect already supplied or
//! embedded mesh data. The same generated local assets go to both the packed
//! place and Studio's content folder. Original geometry and physics stay put.

mod contact;
mod grid;
mod mesh;
mod seams;
#[cfg(test)]
mod tests;

use super::super::{attribute, entries, number, payload, text};
use super::{asset_id, attributes, finish, service, Input, Source, SourceKind, MAX_TRIANGLES};
use crate::doc::{f32_of, is_a, vec3_of};
use crate::math::{rv3, Xform};
use crate::mech::{RAIN_MIN_AREA, RAIN_SLOPE, STREAM_FOCUS_LIMIT};
use crate::mesh::MeshData;
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Content, ContentId, Enum, Ref, SharedString, Variant},
    Instance, InstanceBuilder, WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const FOLDER: &str = "NexaWetCovers";
const SCHEMA: &str = "wet-1";
const LINK: &str = "NexaWetCover";
const MARK: &str = "NexaWetCoverage";
// A separate range from generated skies. All ids fit in an exact Luau number.
const FIRST_ID: u64 = 8_900_000_000_000_000;
const ID_COUNT: u64 = 100_000_000_000_000;
// Export budget only. Never ask a client to reconstruct missing data.
const MAX_FACES: usize = 256 * 1024;
const MAX_BYTES: usize = 16 << 20;
const MAX_RECEIVERS: usize = 256;

#[derive(Clone, Copy)]
struct Bounds {
    at: Xform,
    size: Vec3,
}

impl Bounds {
    fn read(p: &Instance) -> Option<Self> {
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

    fn world(&self, mesh: &MeshData) -> Vec<[Vec3; 3]> {
        let center = mesh.min + (mesh.max - mesh.min) * 0.5;
        let scale = self.size / (mesh.max - mesh.min).max(Vec3::splat(f32::EPSILON));
        mesh.positions
            .chunks_exact(3)
            .map(|face| [0, 1, 2].map(|i| self.at.apply((face[i] - center) * scale)))
            .collect()
    }
}

fn find(dom: &WeakDom, class: &str) -> Option<Ref> {
    dom.root()
        .children()
        .iter()
        .copied()
        .find(|&r| dom.get_by_ref(r).is_some_and(|o| o.class == class))
}

fn weather(dom: &WeakDom, ws: Ref) -> Option<f32> {
    let world = dom.get_by_ref(ws)?;
    let off = |o, key| attribute(o, key) == Some(&Variant::Bool(false));
    let lighting = find(dom, "Lighting").and_then(|r| dom.get_by_ref(r));
    if off(world, "Mirrors") || off(world, "Air") || off(world, "Puddles") || lighting.is_some_and(|o| off(o, "Finish")) {
        return None;
    }
    let rain = number(world, "Rain").is_some_and(|v| v > 0.0)
        || ["RainOwner", "RainByMaker"]
            .iter()
            .any(|key| !matches!(attribute(world, key), None | Some(Variant::Bool(false))));
    let wet = number(world, "Wet").unwrap_or(0.58) as f32;
    (rain && wet.is_finite() && wet > 0.0).then_some(wet.min(1.0))
}

fn receiver(dom: &WeakDom, p: &Instance, bounds: Bounds, alpha: f32) -> Option<u64> {
    let size = bounds.size;
    if p.class != "MeshPart"
        || alpha != 0.0
        || size.x * size.z < RAIN_MIN_AREA
        || bounds.at.rot.y_axis.y < (1.0 + RAIN_SLOPE.powi(2)).sqrt().recip()
        || attribute(p, LINK).is_some()
    {
        return None;
    }
    let mut opt_in = false;
    let mut cur = Some(p);
    while let Some(o) = cur {
        if matches!(o.class.as_str(), "Tool" | "Accessory")
            || ["NoMirror", "Mirrored", "Waves"]
                .iter()
                .any(|key| attribute(o, key) == Some(&Variant::Bool(true)))
            || ["Puddle", "Cover", "Pane"].iter().any(|key| attribute(o, key).is_some())
            || attribute(o, "Puddles") == Some(&Variant::Bool(false))
            || number(o, "Gloss").is_some_and(|v| v <= 0.0)
        {
            return None;
        }
        opt_in |= attribute(o, "Puddles") == Some(&Variant::Bool(true));
        if o.class == "Workspace" {
            break;
        }
        cur = dom.get_by_ref(o.parent());
    }
    // Automatic pooling is for low, load-bearing surfaces. A maker can also
    // opt decorative geometry in when separate parts provide collisions.
    if !opt_in && (p.properties.get(&"CanCollide".into()) == Some(&Variant::Bool(false)) || size.y > size.x.min(size.z) * 0.5) {
        return None;
    }
    asset_id(finish::uri(p, ["MeshContent", "MeshId"])?)
}

fn decode(id: u64, sources: &HashMap<u64, &Source>, old: &HashMap<u64, &Instance>) -> Option<MeshData> {
    let mesh = if let Some(source) = sources.get(&id) {
        crate::mesh::parse(&source.input.read().ok()?).ok()?
    } else {
        crate::mesh::parse(&payload(old.get(&id)?).ok()?).ok()?
    };
    // Vertex alpha may carry an authored cut-out. Never repurpose that channel.
    if mesh.skin.is_some()
        || mesh.positions.is_empty()
        || !(mesh.max - mesh.min).is_finite()
        || (mesh.max - mesh.min).x < f32::EPSILON
        || (mesh.max - mesh.min).z < f32::EPSILON
        || mesh.positions.len() > MAX_TRIANGLES as usize * 3
        || mesh.colors.iter().any(|c| !c.is_finite() || c.w < 1.0)
        || mesh.positions.iter().chain(&mesh.normals).any(|v| !v.is_finite())
        || mesh.uvs.iter().any(|v| !v.is_finite())
    {
        return None;
    }
    Some(mesh)
}

struct Cover {
    part: Ref,
    bounds: Bounds,
    origin: u64,
    min: Vec3,
    max: Vec3,
    surface: mesh::Surface,
}

// The split MeshPart's CFrame carries the centre of the clipped subset.
// Store positions relative to that centre so applying Size / InitialSize
// directly and fitting the mesh to its bounds give the same world points.
// Keep min/max in source coordinates for prototype() below.
fn center_subset(file: &mut mesh::File) -> Option<()> {
    let center = file.min + (file.max - file.min) * 0.5;
    if center == Vec3::ZERO {
        return Some(());
    }
    // Writer emits FileMesh 2.00. Only the first three floats of each
    // vertex change. Leave UVs, normals, coverage and indices intact.
    let stride = usize::from(*file.bytes.get(15)?);
    if stride < 12 {
        return None;
    }
    let count = u32::from_le_bytes(file.bytes.get(17..21)?.try_into().ok()?) as usize;
    let vertices = file.bytes.get_mut(25..)?.get_mut(..count.checked_mul(stride)?)?;
    for vertex in vertices.chunks_exact_mut(stride) {
        for (word, offset) in vertex[..12].chunks_exact_mut(4).zip(center.to_array()) {
            let value = f32::from_le_bytes(word[..].try_into().ok()?);
            word.copy_from_slice(&(value - offset).to_le_bytes());
        }
    }
    Some(())
}

fn collect(dom: &WeakDom, sources: &[Source], ws: Ref, wet: f32, studio: bool) -> Option<Vec<Cover>> {
    let files: HashMap<_, _> = sources.iter().filter(|s| s.kind == SourceKind::Mesh).map(|s| (s.id, s)).collect();
    let embedded: HashMap<_, _> = entries(dom)
        .into_iter()
        .filter(|e| e.format == "mesh")
        .map(|e| (e.id, e.module))
        .collect();
    let mut geometry = HashMap::new();
    let mut tiles = Vec::new();
    let mut blockers = Vec::new();
    let mut grid = grid::Grid::default();
    let mut seams = studio.then(seams::Seams::default);
    let mut remaining = MAX_FACES;
    let mut stack = vec![ws];
    while let Some(r) = stack.pop() {
        let Some(p) = dom.get_by_ref(r) else { continue };
        stack.extend(p.children().iter().rev().copied());
        if p.class == "Terrain" || !is_a(&p.class, "BasePart") || p.properties.get(&"Anchored".into()) != Some(&Variant::Bool(true)) {
            continue;
        }
        let alpha = f32_of(p.properties.get(&"Transparency".into()).cloned()).unwrap_or(0.0);
        if alpha >= 1.0 {
            continue;
        }
        let Some(bounds) = Bounds::read(p) else { continue };
        if let Some(id) = receiver(dom, p, bounds, alpha) {
            let source = geometry.entry(id).or_insert_with(|| decode(id, &files, &embedded));
            if let Some(source) = source {
                remaining = remaining.checked_sub(source.positions.len() / 3)?;
                let support = bounds.world(source);
                if support.iter().any(|&t| grid::gentle(t)) {
                    if tiles.len() == MAX_RECEIVERS {
                        return None;
                    }
                    for &face in &support {
                        grid.add(face)?;
                    }
                    if let Some(joins) = &mut seams {
                        joins.add(r, &support);
                    }
                    tiles.push((r, bounds, id, support));
                    continue;
                }
            }
        }
        blockers.push(bounds);
    }
    grid.shade(&blockers)?;
    grid.fill(wet);
    let mut covers = Vec::new();
    let mut bytes_left = MAX_BYTES;
    let mut faces_left = MAX_FACES;
    for (part, bounds, origin, support) in tiles {
        let source = geometry.get(&origin)?.as_ref()?;
        let Some(mut surface) = mesh::bake(source, &support, &grid, part, seams.as_ref()) else {
            continue;
        };
        let mut bytes = 0;
        let mut faces = 0;
        for file in std::iter::once(&surface.main).chain(surface.pool.iter()) {
            bytes += file.bytes.len();
            faces += u32::from_le_bytes(file.bytes.get(21..25)?.try_into().ok()?) as usize;
        }
        if bytes > bytes_left || faces > faces_left {
            continue;
        }
        if let Some(pool) = &mut surface.pool {
            center_subset(&mut surface.main)?;
            center_subset(pool)?;
        }
        bytes_left -= bytes;
        faces_left -= faces;
        covers.push(Cover {
            part,
            bounds,
            origin,
            min: source.min,
            max: source.max,
            surface,
        });
    }
    Some(covers)
}

fn identity(bytes: &[u8]) -> u64 {
    let sha = Sha256::new().chain_update(SCHEMA).chain_update(bytes).finalize();
    FIRST_ID + u64::from_be_bytes(sha[..8].try_into().expect("SHA-256 prefix")) % ID_COUNT
}

fn remove_previous(dom: &mut WeakDom, sources: &mut Vec<Source>) -> bool {
    let Some(storage) = find(dom, "ReplicatedStorage").and_then(|r| dom.get_by_ref(r)) else {
        return true;
    };
    let Some(folder) = storage
        .children()
        .iter()
        .filter_map(|&r| dom.get_by_ref(r))
        .find(|o| o.name == FOLDER)
    else {
        return true;
    };
    if folder.class != "Folder" || text(folder, "Schema") != Some(SCHEMA) {
        return false;
    }
    let root = folder.referent();
    let mut ids = HashSet::new();
    for part in folder.children().iter().filter_map(|&r| dom.get_by_ref(r)) {
        let Ok(id) = part.name.parse::<u64>() else { return false };
        if part.class != "MeshPart"
            || attribute(part, MARK) != Some(&Variant::Bool(true))
            || !part.children().is_empty()
            || !(FIRST_ID..FIRST_ID + ID_COUNT).contains(&id)
        {
            return false;
        }
        ids.insert(id);
    }
    dom.destroy(root);
    let links: Vec<_> = dom
        .descendants()
        .filter(|p| {
            text(p, LINK)
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|id| ids.contains(&id))
        })
        .map(|p| p.referent())
        .collect();
    for r in links {
        finish::set(dom, r, LINK, None);
    }
    // A Studio re-export may include last time's files. Keep anything used
    // by an authored object or whose bytes do not belong to this generator.
    if sources.iter().any(|s| ids.contains(&s.id)) {
        let used = super::references(dom, &super::stores(dom).into_iter().collect());
        sources.retain(|s| {
            !ids.contains(&s.id)
                || used.contains_key(&s.id)
                || s.kind != SourceKind::Mesh
                || !s.input.read().is_ok_and(|data| identity(&data) == s.id)
        });
    }
    true
}

fn prototype(id: u64, cover: &Cover, file: &mesh::File, pool: bool) -> InstanceBuilder {
    // Clipping changes a mesh's bounding box. A MeshPart renders around
    // its own centre, so transform the subset back into the source frame.
    let span = cover.max - cover.min;
    let scale = cover.bounds.size / span.max(Vec3::splat(f32::EPSILON));
    let mut at = cover.bounds.at;
    let mut size = cover.bounds.size;
    let natural = file.max - file.min;
    if cover.surface.pool.is_some() {
        let offset = ((file.min - cover.min) + (file.max - cover.max)) * 0.5;
        at.pos = at.apply(offset * scale);
        size = (natural * scale).max(Vec3::splat(0.001));
    }
    let natural = natural.max(Vec3::splat(0.001));
    let uri = format!("rbxassetid://{id}");
    let mut flags = attributes(&[
        (MARK, Variant::Bool(true)),
        ("NexaWetOrigin", Variant::String(cover.origin.to_string())),
        ("NexaWetPosition", Variant::Vector3(rv3(cover.bounds.at.pos))),
        ("NexaWetSize", Variant::Vector3(rv3(cover.bounds.size))),
    ]);
    if pool {
        if let Some(data) = contact::encode(file, at, size / natural) {
            flags.insert("NexaWetContact".to_string(), Variant::String(data));
        }
    }
    let mut part = InstanceBuilder::new("MeshPart")
        .with_name(id.to_string())
        .with_property("MeshContent", Variant::Content(Content::from_uri(uri.as_str())))
        .with_property("MeshId", Variant::ContentId(ContentId::from(uri.as_str())))
        .with_property("CFrame", Variant::CFrame(at.to_cframe()))
        .with_property("Size", Variant::Vector3(rv3(size)))
        .with_property("InitialSize", Variant::Vector3(rv3(natural)))
        .with_property("MeshSize", Variant::Vector3(rv3(natural)))
        .with_property("Attributes", Variant::Attributes(flags))
        .with_property("Anchored", Variant::Bool(true))
        .with_property("Transparency", Variant::Float32(0.0))
        .with_property("CollisionFidelity", Variant::Enum(Enum::from_u32(1)))
        .with_property(
            "PhysicalConfigData",
            Variant::SharedString(SharedString::new(b"CSGPHS\0\0\0\0BLOCK".to_vec())),
        );
    for key in ["CanCollide", "CanTouch", "CanQuery", "CastShadow"] {
        part = part.with_property(key, Variant::Bool(false));
    }
    part
}

/// Generate deterministic masks from trusted pack inputs. Return only the
/// ids we generated so kit-only verification can still check every user file.
pub fn prepare_wet_covers(dom: &mut WeakDom, sources: &mut Vec<Source>) -> Vec<u64> {
    prepare(dom, sources, false)
}

/// Studio cannot sample the render target. Install the opaque shell and the
/// transmissive water as complementary meshes for the Studio copy alone.
pub(super) fn prepare_studio_covers(dom: &mut WeakDom, sources: &mut Vec<Source>) -> Vec<u64> {
    prepare(dom, sources, true)
}

fn prepare(dom: &mut WeakDom, sources: &mut Vec<Source>, studio: bool) -> Vec<u64> {
    let mut own = Vec::new();
    if !remove_previous(dom, sources) {
        return own;
    }
    let Some(ws) = find(dom, "Workspace") else { return own };
    let Some(covers) = weather(dom, ws).and_then(|wet| collect(dom, sources, ws, wet, studio)) else {
        return own;
    };
    let mut reserved: HashSet<_> = sources.iter().map(|s| s.id).collect();
    let mut folder = None;
    for cover in covers {
        let id = identity(&cover.surface.main.bytes);
        let water = cover.surface.pool.as_ref().map(|f| identity(&f.bytes));
        if reserved.contains(&id) || water.is_some_and(|cap| cap == id || reserved.contains(&cap)) {
            continue;
        }
        let parent = *folder.get_or_insert_with(|| {
            let storage = service(dom, "ReplicatedStorage");
            dom.insert(
                storage,
                InstanceBuilder::new("Folder").with_name(FOLDER).with_property(
                    "Attributes",
                    Variant::Attributes(attributes(&[("Schema", Variant::String(SCHEMA.into()))])),
                ),
            )
        });
        let main = dom.insert(parent, prototype(id, &cover, &cover.surface.main, false));
        if let (Some(cap), Some(file)) = (water, &cover.surface.pool) {
            dom.insert(parent, prototype(cap, &cover, file, true));
            finish::set(dom, main, "NexaWetWindow", Some(Variant::String(cap.to_string())));
        }
        finish::set(dom, cover.part, LINK, Some(Variant::String(id.to_string())));
        let pair = water.zip(cover.surface.pool);
        for (key, file) in std::iter::once((id, cover.surface.main)).chain(pair) {
            reserved.insert(key);
            sources.push(Source {
                id: key,
                kind: SourceKind::Mesh,
                input: Input::Bytes(file.bytes),
                priority: 0,
                max_size: None,
            });
            own.push(key);
        }
    }
    own
}
