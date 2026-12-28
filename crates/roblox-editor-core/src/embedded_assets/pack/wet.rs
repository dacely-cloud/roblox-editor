//! Static shallow water for rainy places. Only inspect already supplied or
//! embedded mesh data. The same generated local assets go to both the packed
//! place and Studio's content folder. Original geometry and physics stay put.

mod contact;
mod grid;
mod mesh;
mod seams;
#[cfg(test)]
mod tests;

use super::super::{attribute, entries, payload, text};
use super::super::wet::{
    eligible, find, identity, weather, Bounds, FIRST_ID, FOLDER, ID_COUNT, LINK, MARK,
    MAX_BYTES, MAX_FACES, MAX_RECEIVERS, SCHEMA,
};
use super::{asset_id, attributes, finish, service, Input, Source, SourceKind, MAX_TRIANGLES};
use crate::doc::{f32_of, is_a};
use crate::math::rv3;
use crate::mesh::MeshData;
use glam::Vec3;
use rbx_dom_weak::{
    types::{Content, ContentId, Enum, Ref, SharedString, Variant},
    Instance, InstanceBuilder, WeakDom,
};
use std::collections::{HashMap, HashSet};

const BODY: &str = "NexaWetBody";
const FILM: &str = "NexaWetFilm";

impl Bounds {
    fn world(&self, mesh: &MeshData) -> Vec<[Vec3; 3]> {
        let center = mesh.min + (mesh.max - mesh.min) * 0.5;
        let scale = self.size / (mesh.max - mesh.min).max(Vec3::splat(f32::EPSILON));
        mesh.positions
            .chunks_exact(3)
            .map(|face| [0, 1, 2].map(|i| self.at.apply((face[i] - center) * scale)))
            .collect()
    }
}

fn receiver(dom: &WeakDom, p: &Instance, bounds: Bounds, alpha: f32) -> Option<u64> {
    if attribute(p, LINK).is_some() || !eligible(dom, p, bounds, alpha) {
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
    contact: Option<String>,
}

impl Cover {
    // Match the MeshPart's placement even for a temporary native cap. The
    // clipped subset has its own centre and minimum renderable thickness.
    fn placement(&self, file: &mesh::File) -> (Bounds, Vec3) {
        let mut bounds = self.bounds;
        let natural = file.max - file.min;
        if self.surface.pool.is_some() {
            let scale = bounds.size / (self.max - self.min).max(Vec3::splat(f32::EPSILON));
            let offset = ((file.min - self.min) + (file.max - self.max)) * 0.5;
            bounds.at.pos = bounds.at.apply(offset * scale);
            bounds.size = (natural * scale).max(Vec3::splat(0.001));
        }
        (bounds, natural.max(Vec3::splat(0.001)))
    }
}

// The split MeshPart's CFrame carries the centre of the clipped subset.
// Store positions relative to that centre so applying Size / InitialSize
// directly and fitting the mesh to its bounds give the same world points.
// Keep min/max in source coordinates for Cover::placement.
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

struct Budget {
    bytes: usize,
    faces: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            bytes: MAX_BYTES,
            faces: MAX_FACES,
        }
    }

    // Claim a whole group, crediting only the shell it would replace. A
    // later ID conflict may still require that shell, so never spend savings.
    fn claim<'a>(&mut self, files: impl Iterator<Item = &'a mesh::File>, replacing: Option<&mesh::File>) -> bool {
        let mut bytes = 0;
        let mut faces = 0;
        for file in files {
            bytes += file.bytes.len();
            let Some(count) = file.faces() else { return false };
            faces += count;
        }
        if let Some(old) = replacing {
            bytes = bytes.saturating_sub(old.bytes.len());
            let Some(count) = old.faces() else { return false };
            faces = faces.saturating_sub(count);
        }
        if bytes > self.bytes || faces > self.faces {
            return false;
        }
        self.bytes -= bytes;
        self.faces -= faces;
        true
    }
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
    let mut budget = Budget::new();
    let mut staged = Budget::new();
    for (part, bounds, origin, support) in tiles {
        let source = geometry.get(&origin)?.as_ref()?;
        let Some(mut surface) = mesh::bake(source, &support, &grid, part, seams.as_ref()) else {
            continue;
        };
        let files = std::iter::once(&surface.main).chain(surface.pool.iter().filter(|_| studio));
        if !budget.claim(files, None) {
            continue;
        }
        if let Some(pool) = &mut surface.pool {
            if studio {
                center_subset(&mut surface.main)?;
            }
            center_subset(pool)?;
        }
        if let Some(film) = &surface.film {
            if !staged.claim(film.files(), None) {
                surface.film = None;
            }
        }
        let mut cover = Cover {
            part,
            bounds,
            origin,
            min: source.min,
            max: source.max,
            surface,
            contact: None,
        };
        if let Some(pool) = &cover.surface.pool {
            let (placed, natural) = cover.placement(pool);
            cover.contact = contact::encode(pool, placed.at, placed.size / natural);
        }
        // The native shader uses the intact, alpha-coded main mesh. Drop
        // this tile's temporary cap before baking the next receiver.
        if !studio {
            cover.surface.pool = None;
        }
        covers.push(cover);
    }
    // Keep room for all the original two-piece covers before spending
    // anything on triangles that cross from shelter into open rain.
    for cover in &mut covers {
        let surface = &mut cover.surface;
        let Some(film) = &mut surface.film else { continue };
        if !budget.claim(film.files(), Some(&surface.main))
            || center_subset(&mut film.top).is_none()
            || film.body.as_mut().is_some_and(|file| center_subset(file).is_none())
        {
            surface.film = None;
        }
    }
    Some(covers)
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
    let parts = folder.children().iter().filter_map(|&r| dom.get_by_ref(r));
    let bodies: HashSet<_> = parts.clone().filter_map(|p| text(p, BODY)).collect();
    for part in parts {
        let id = if part.name.starts_with("body-") && bodies.contains(part.name.as_str()) {
            // Body names identify a placement. Its file may serve multiple
            // tiles, including after rewriting the URI to the Studio mount.
            finish::uri(part, ["MeshContent", "MeshId"]).and_then(asset_id)
        } else {
            part.name.parse::<u64>().ok()
        };
        let Some(id) = id else { return false };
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

fn prototype(id: u64, cover: &Cover, file: &mesh::File) -> InstanceBuilder {
    let (Bounds { at, size }, natural) = cover.placement(file);
    let uri = format!("rbxassetid://{id}");
    let flags = attributes(&[
        (MARK, Variant::Bool(true)),
        ("NexaWetOrigin", Variant::String(cover.origin.to_string())),
        ("NexaWetPosition", Variant::Vector3(rv3(cover.bounds.at.pos))),
        ("NexaWetSize", Variant::Vector3(rv3(cover.bounds.size))),
    ]);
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

/// Studio cannot sample the render target. Split out the pool, and when
/// possible separate the exposed top from the opaque body for this copy.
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
    let mut bodies = HashMap::<u64, usize>::new();
    for mut cover in covers {
        let water = cover.surface.pool.as_ref().map(|f| identity(&f.bytes));
        if water.is_some_and(|id| reserved.contains(&id)) {
            continue;
        }
        let available = |id| water != Some(id) && !reserved.contains(&id);
        let mut body = None;
        let mut top_id = None;
        if let Some(split) = cover.surface.film.take() {
            let top = identity(&split.top.bytes);
            let candidate = split.body.map(|file| (identity(&file.bytes), file));
            let fits = candidate.as_ref().is_none_or(|(id, file)| {
                *id != top
                    && (available(*id)
                        || bodies
                            .get(id)
                            .is_some_and(|&i| matches!(&sources[i].input, Input::Bytes(bytes) if bytes == &file.bytes)))
            });
            if fits && available(top) {
                top_id = Some(top);
                body = candidate;
                cover.surface.main = split.top;
            }
        }
        let id = top_id.unwrap_or_else(|| identity(&cover.surface.main.bytes));
        if !available(id) {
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
        let main = dom.insert(parent, prototype(id, &cover, &cover.surface.main));
        if top_id.is_some() {
            finish::set(dom, main, FILM, Some(Variant::Bool(true)));
        }
        if let Some((key, file)) = &body {
            // The lookup key belongs to the tile, not the shared mesh. Each
            // prototype keeps its own world transform and source attributes.
            let name = format!("body-{id}");
            dom.insert(parent, prototype(*key, &cover, file).with_name(name.clone()));
            finish::set(dom, main, BODY, Some(Variant::String(name)));
        }
        let receiver = if let (Some(cap), Some(file)) = (water, &cover.surface.pool) {
            let pool = dom.insert(parent, prototype(cap, &cover, file));
            finish::set(dom, main, "NexaWetWindow", Some(Variant::String(cap.to_string())));
            pool
        } else {
            main
        };
        if let Some(data) = cover.contact {
            finish::set(dom, receiver, "NexaWetContact", Some(Variant::String(data)));
        }
        finish::set(dom, cover.part, LINK, Some(Variant::String(id.to_string())));
        let pair = water.zip(cover.surface.pool);
        let extra = body.filter(|(key, _)| !bodies.contains_key(key));
        let body_id = extra.as_ref().map(|(key, _)| *key);
        for (key, file) in std::iter::once((id, cover.surface.main)).chain(pair).chain(extra) {
            if body_id == Some(key) {
                bodies.insert(key, sources.len());
            }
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
