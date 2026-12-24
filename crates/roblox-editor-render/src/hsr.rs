//! Hidden surface removal under layered clothing, as Studio does it
//! (checks/mesh-deform/AUDIT.md (d), measured 2026-11-14 on Studio 0.747):
//!
//! - It is not occlusion: with the jacket fully transparent the arms and
//!   most of the upper torso are still not drawn. It applies in Edit, after
//!   CreateHumanoidModelFromDescription, Humanoid:AddAccessory, re-parenting
//!   the accessory or toggling its WrapLayer.
//! - It comes from data Roblox computes for each asset: every WrapLayer and
//!   WrapTarget names an HSR asset (HSRAssetId, not readable from scripts),
//!   a model holding one binary blob plus the mesh ids it was computed for.
//!   A mesh that isn't the listed one gets no HSR (the same jacket mesh
//!   bytes loaded from a local file hide nothing).
//! - The blob (`parse`): a version byte; u32 cage vertex count, u32 face
//!   count, u32 list length; one bit per *inner* cage vertex (set = not
//!   covered by this garment; the 0.744 build's strings describe it as
//!   sampled with rays per face); from version 18 a u32; per face of the
//!   render mesh (all LODs) a u16 offset and u16 count into a list of u16
//!   cage vertex indices (the cage triangles the face lies over); then per
//!   face data and a hash, not needed here.
//! - A body face is dropped when every cage vertex its list names is
//!   covered by a garment (cages pair by UV, as for fitting). Against
//!   Studio's transparent-jacket picture this gives the same body (IoU 0.94,
//!   differences a few pixels along the torso strip's edges).
//!
//! The body part is then drawn from a copy of its mesh without those faces
//! (a generated `rbxtemp://roblox-editor/hsr/…` mesh with the same bounds).

use std::collections::HashSet;
use std::sync::Arc;

use glam::{Vec2, Vec3};
use rbx_dom_weak::types::{Ref, Variant};

use roblox_editor_core::doc::Document;
use crate::clothing::{Desk, Parsed, Work};
use roblox_editor_core::asset_work::Pace;
use crate::scene::content_string;

/// An HSR asset's blob, parsed.
pub struct Hsr {
    /// Per cage vertex: covered by this garment (empty for body parts).
    pub covered: Vec<bool>,
    /// Per render-mesh face: (offset, count) into `list`.
    pub faces: Vec<(u16, u16)>,
    pub list: Vec<u16>,
    /// The mesh ids it was computed for (render mesh first).
    pub mesh_ids: Vec<u64>,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// The mesh ids an asset was computed for: a zero byte, per id its count of
/// digits and the digits, then a hash of 32 hex digits.
fn mesh_ids(bytes: &[u8]) -> Vec<u64> {
    const HASH: usize = 32;
    let mut rest = bytes.get(1..bytes.len().saturating_sub(HASH)).unwrap_or_default();
    let mut ids = Vec::new();
    while let Some((&digits, tail)) = rest.split_first() {
        let Some((id, after)) = tail.split_at_checked(digits.into()) else { break };
        let Some(id) = std::str::from_utf8(id).ok().and_then(|id| id.parse().ok()) else { break };
        ids.push(id);
        rest = after;
    }
    ids
}

/// The blob (see the module notes) and the bytes of `mesh_ids`.
pub fn parse(blob: &[u8], ids: &[u8]) -> Option<Hsr> {
    let ver = *blob.first()?;
    let (n1, n2, n3) = (u32_at(blob, 1)? as usize, u32_at(blob, 5)? as usize, u32_at(blob, 9)? as usize);
    let mut rest = blob.get(13..)?;
    // Each part is cut out before anything is reserved for it: the counts
    // are the file's word only, and a wrong one asked for gigabytes.
    let mut cut = |count: usize, size: usize| {
        let (part, after) = rest.split_at_checked(count.checked_mul(size)?)?;
        rest = after;
        Some(part)
    };
    let bits = cut(n1.div_ceil(8), 1)?;
    if ver >= 18 {
        cut(1, 4)?;
    }
    let pair = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    let faces = cut(n2, 4)?.chunks_exact(4).map(|f| (pair(f), pair(&f[2..]))).collect();
    let list = cut(n3, 2)?.chunks_exact(2).map(pair).collect();
    let covered = (0..n1).map(|k| (bits[k / 8] >> (k % 8)) & 1 == 0).collect();
    Some(Hsr { covered, faces, list, mesh_ids: mesh_ids(ids) })
}

/// The numeric asset id of a content string (rbxassetid://N, …?id=N).
pub fn asset_number(id: &str) -> Option<u64> {
    let tail = id.rsplit(|c: char| c == '=' || c == '/').next()?;
    let d: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    d.parse().ok()
}

/// A mesh's vertex uvs in file order (versions 2–7, including Draco and gzip).
pub fn raw_uvs(bytes: &[u8]) -> Option<Vec<Vec2>> {
    roblox_editor_core::mesh::stored(bytes).map(|s| s.uv)
}

fn uv_key(uv: Vec2) -> (i64, i64) {
    ((uv.x * 1e4).round() as i64, (uv.y * 1e4).round() as i64)
}

/// An HSR asset's bytes: its HiddenSurfaceRemovalAsset's blob, parsed.
fn read_hsr(bytes: &[u8]) -> Result<Hsr, String> {
    let dom = Document::decode(bytes)?;
    let inst = dom
        .descendants()
        .find(|i| i.class == "HiddenSurfaceRemovalAsset")
        .ok_or("no HiddenSurfaceRemovalAsset")?;
    let blob = |k: &str| -> Vec<u8> {
        match inst.properties.iter().find(|(n, _)| n.as_str() == k).map(|(_, v)| v) {
            Some(Variant::BinaryString(b)) => AsRef::<[u8]>::as_ref(b).to_vec(),
            Some(Variant::String(s)) => s.as_bytes().to_vec(),
            _ => Vec::new(),
        }
    };
    parse(&blob("HSRData"), &blob("HSRMeshIdData")).ok_or_else(|| "unreadable HSR data".into())
}

fn load(id: u64) -> Result<Arc<Hsr>, String> {
    static READ: Parsed<Hsr> = Parsed::new(256);
    READ.get(&roblox_editor_core::assets::public_cached(id)?, read_hsr).map_err(|e| format!("HSR {id}: {e}"))
}

fn cage_uvs(id: &str) -> Result<Arc<Vec<Vec2>>, String> {
    static READ: Parsed<Vec<Vec2>> = Parsed::new(256);
    READ.get(&roblox_editor_core::assets::content_blocking(id)?, |bytes| raw_uvs(bytes).ok_or_else(|| "cage format".into()))
}

fn content_id(asset: u64) -> String {
    format!("rbxassetid://{asset}")
}

/// One garment's part in a body part's HSR.
struct Garment {
    hsr: u64,
    mesh: Option<u64>,
    inner: String,
}

/// A body part to draw without the faces its garments hide.
pub(crate) struct Trim {
    mesh: String,
    hsr: u64,
    cage: String,
    garments: Vec<Garment>,
}

impl Work for Trim {
    /// The trimmed mesh's id, or None when nothing is hidden.
    type Made = Option<String>;
    const NAME: &'static str = "hsr";

    fn desk() -> &'static Desk<Self> {
        static DESK: Desk<Trim> = Desk::new();
        &DESK
    }

    fn contents(&self) -> Vec<String> {
        let garments = self.garments.iter().flat_map(|g| [content_id(g.hsr), g.inner.clone()]);
        [self.mesh.clone(), self.cage.clone(), content_id(self.hsr)].into_iter().chain(garments).collect()
    }

    fn unused(_: &Self::Made) -> bool {
        // (a short name: the mesh itself is with the generated files)
        false
    }

    async fn run(&self, _: &Pace) -> Self::Made {
        let mesh = hidden_mesh(self).unwrap_or_else(|e| {
            if std::env::var_os("ROBLOX_EDITOR_HSR_TRACE").is_some() {
                eprintln!("hsr: {e}");
            }
            None
        })?;
        let hash = blake3::hash(&mesh).to_hex().to_string();
        let id = format!("rbxtemp://roblox-editor/hsr/{}", &hash[..32]);
        roblox_editor_core::assets::register_generated(&id, mesh);
        Some(id)
    }
}

/// Forgets the bodies of the place that was open.
pub(crate) fn release() {
    Trim::desk().clear();
}

pub enum Look {
    /// Nothing hidden (no garment, no HSR data, or it doesn't apply).
    None,
    Pending,
    /// Draw this mesh id instead.
    Ready(String),
}

fn child_of_class(doc: &Document, parent: Ref, class: &str) -> Option<Ref> {
    doc.dom
        .get_by_ref(parent)?
        .children()
        .iter()
        .copied()
        .find(|c| doc.class_of(*c).is_some_and(|k| k == class))
}

fn content(doc: &Document, r: Ref, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| content_string(doc.prop(r, k))).filter(|s| !s.is_empty())
}

/// What a body MeshPart (`part`, mesh `mesh_id`) is drawn with under its
/// character's layered clothing.
pub fn body_mesh(doc: &Document, part: Ref, mesh_id: &str) -> Look {
    if std::env::var_os("ROBLOX_EDITOR_NO_HSR").is_some() {
        return Look::None;
    }
    let Some(wt) = child_of_class(doc, part, "WrapTarget") else { return Look::None };
    let Some(body_hsr) = content(doc, wt, &["HSRContent", "HSRAssetId"]).and_then(|s| asset_number(&s)) else { return Look::None };
    let Some(cage) = content(doc, wt, &["CageMeshContent", "CageMeshId"]) else { return Look::None };
    let Some(model) = doc.dom.get_by_ref(part).map(|i| i.parent()) else { return Look::None };
    let mut garments = Vec::new();
    for c in doc.dom.get_by_ref(model).map(|m| m.children().to_vec()).unwrap_or_default() {
        if !doc.class_of(c).is_some_and(|k| roblox_editor_core::doc::is_a(&k, "Accoutrement")) {
            continue;
        }
        let Some(h) = roblox_editor_core::default_scripts::child_named(doc, c, "Handle") else { continue };
        if !crate::wrap::is_layered_handle(doc, h) {
            continue;
        }
        let Some(w) = child_of_class(doc, h, "WrapLayer") else { continue };
        let (Some(hsr), Some(inner)) = (
            content(doc, w, &["HSRContent", "HSRAssetId"]).and_then(|s| asset_number(&s)),
            content(doc, w, &["ReferenceMeshContent", "ReferenceMeshId"]),
        ) else {
            continue;
        };
        let mesh = content(doc, h, &["MeshContent", "MeshId"]).and_then(|s| asset_number(&s));
        garments.push(Garment { hsr, mesh, inner });
    }
    if garments.is_empty() {
        return Look::None;
    }
    let key = format!(
        "{mesh_id}|{body_hsr}|{cage}|{}",
        garments.iter().map(|g| format!("{}:{:?}:{}", g.hsr, g.mesh, g.inner)).collect::<Vec<_>>().join(",")
    );
    let job = || Trim { mesh: mesh_id.to_string(), hsr: body_hsr, cage: cage.clone(), garments };
    match Trim::desk().ask(&key, None, job) {
        Some(Some(id)) => Look::Ready(id),
        Some(None) => Look::None,
        None => Look::Pending,
    }
}

/// The faces of a body mesh its garments hide (indices of the render
/// mesh's faces), or None when the HSR data doesn't apply.
pub fn hidden_faces(body: &Hsr, mesh: u64, body_cage_uvs: &[Vec2], covered: &HashSet<(i64, i64)>) -> Option<Vec<bool>> {
    if body.mesh_ids.first() != Some(&mesh) {
        return None;
    }
    // How many of the list's entries before each one are covered: faces may
    // share their entries, and thousands of long shared ranges read one by
    // one held the player for seconds.
    let mut before = Vec::with_capacity(body.list.len() + 1);
    let mut n = 0u32;
    before.push(n);
    for v in &body.list {
        n += u32::from(body_cage_uvs.get(*v as usize).is_some_and(|uv| covered.contains(&uv_key(*uv))));
        before.push(n);
    }
    Some(
        body.faces
            .iter()
            .map(|(off, cnt)| {
                let (off, cnt) = (*off as usize, *cnt as usize);
                cnt > 0 && before.get(off + cnt).is_some_and(|end| (end - before[off]) as usize == cnt)
            })
            .collect(),
    )
}

/// The bytes of the job's body mesh without the hidden faces; None when all stay.
fn hidden_mesh(job: &Trim) -> Result<Option<Vec<u8>>, String> {
    let mesh_no = asset_number(&job.mesh).ok_or("no mesh id")?;
    let body = load(job.hsr)?;
    let body_uvs = cage_uvs(&job.cage)?;
    let mut covered = HashSet::new();
    for g in &job.garments {
        let Ok(h) = load(g.hsr) else { continue };
        // The data is for the garment's own mesh only.
        if g.mesh.is_none() || h.mesh_ids.first() != g.mesh.as_ref() {
            continue;
        }
        let Ok(uvs) = cage_uvs(&g.inner) else { continue };
        for (k, c) in h.covered.iter().enumerate() {
            if *c {
                if let Some(uv) = uvs.get(k) {
                    covered.insert(uv_key(*uv));
                }
            }
        }
    }
    let Some(hide) = hidden_faces(&body, mesh_no, &body_uvs, &covered) else { return Ok(None) };
    if !hide.iter().any(|h| *h) {
        return Ok(None);
    }
    let bytes = roblox_editor_core::assets::content_blocking(&job.mesh)?;
    let m = roblox_editor_core::mesh::parse(&bytes)?;
    let tris = m.positions.len() / 3;
    let keep: Vec<usize> = (0..tris).filter(|t| !hide.get(*t).copied().unwrap_or(false)).collect();
    Ok(Some(if let Some(sk) = &m.skin {
        if sk.bones.len() > 255 {
            return Ok(None);
        }
        let facs = roblox_editor_core::mesh::parse_mesh_facs(&bytes);
        encode_trimmed_skinned(&m, sk, &keep, facs.as_ref())
    } else {
        encode_trimmed_unskinned(&m, &keep)
    }))
}

/// A version 2.00 copy without the hidden faces, plus a zero-area triangle
/// across the original bounds so it stretches to the part the same way.
fn encode_trimmed_unskinned(m: &roblox_editor_core::mesh::MeshData, keep: &[usize]) -> Vec<u8> {
    let n = keep.len() * 3 + 3;
    let mut b = Vec::with_capacity(32 + n * 36 + (n / 3) * 12);
    b.extend_from_slice(b"version 2.00\n");
    b.extend_from_slice(&12u16.to_le_bytes());
    b.push(36);
    b.push(12);
    b.extend_from_slice(&(n as u32).to_le_bytes());
    b.extend_from_slice(&((n / 3) as u32).to_le_bytes());
    let mut vert = |p: Vec3, nn: Vec3, uv: Vec2| {
        for f in [p.x, p.y, p.z, nn.x, nn.y, nn.z, uv.x, uv.y, 0.0] {
            b.extend_from_slice(&f.to_le_bytes());
        }
    };
    for t in keep {
        for k in 0..3 {
            let i = t * 3 + k;
            vert(m.positions[i], m.normals.get(i).copied().unwrap_or(Vec3::Y), m.uvs.get(i).copied().unwrap_or_default());
        }
    }
    vert(m.min, Vec3::Y, Vec2::ZERO);
    vert(m.max, Vec3::Y, Vec2::ZERO);
    vert(m.max, Vec3::Y, Vec2::ZERO);
    for t in 0..n / 3 {
        for k in 0..3 {
            b.extend_from_slice(&((t * 3 + k) as u32).to_le_bytes());
        }
    }
    b
}

/// A version 4.00 (or 5.00 when FACS data is present) skinned copy without the
/// hidden faces, preserving bones, bone names, vertex colors, per-corner bone
/// envelopes (direct bone indices with 0 subsets), optional FACS rig, and the
/// zero-area bounds-preserving triangle.
fn encode_trimmed_skinned(
    m: &roblox_editor_core::mesh::MeshData,
    sk: &roblox_editor_core::mesh::Skin,
    keep: &[usize],
    facs: Option<&roblox_editor_core::mesh::Facs>,
) -> Vec<u8> {
    let n = keep.len() * 3 + 3;
    let nf = n / 3;
    let mut names = Vec::new();
    let mut name_offs = Vec::with_capacity(sk.bones.len());
    for bone in &sk.bones {
        name_offs.push(names.len() as u32);
        names.extend_from_slice(bone.name.as_bytes());
        names.push(0);
    }
    let facs_bytes = facs.map(roblox_editor_core::mesh::encode_facs_block);
    let mut b = Vec::with_capacity(
        56 + n * 48 + nf * 12 + sk.bones.len() * 60 + names.len() + facs_bytes.as_ref().map_or(0, Vec::len),
    );
    if let Some(fb) = &facs_bytes {
        b.extend_from_slice(b"version 5.00\n");
        b.extend_from_slice(&32u16.to_le_bytes()); // header_size
        b.extend_from_slice(&0u16.to_le_bytes()); // lod_type
        b.extend_from_slice(&(n as u32).to_le_bytes()); // num_verts
        b.extend_from_slice(&(nf as u32).to_le_bytes()); // num_faces
        b.extend_from_slice(&0u16.to_le_bytes()); // num_lods
        b.extend_from_slice(&(sk.bones.len() as u16).to_le_bytes()); // num_bones
        b.extend_from_slice(&(names.len() as u32).to_le_bytes()); // names_len
        b.extend_from_slice(&0u16.to_le_bytes()); // num_subsets (direct u8 bone indices)
        b.push(0); // hq_lod_count
        b.push(0); // padding
        b.extend_from_slice(&1u32.to_le_bytes()); // facs_format
        b.extend_from_slice(&(fb.len() as u32).to_le_bytes()); // facs_size
    } else {
        b.extend_from_slice(b"version 4.00\n");
        b.extend_from_slice(&24u16.to_le_bytes()); // header_size
        b.extend_from_slice(&0u16.to_le_bytes()); // lod_type
        b.extend_from_slice(&(n as u32).to_le_bytes()); // num_verts
        b.extend_from_slice(&(nf as u32).to_le_bytes()); // num_faces
        b.extend_from_slice(&0u16.to_le_bytes()); // num_lods
        b.extend_from_slice(&(sk.bones.len() as u16).to_le_bytes()); // num_bones
        b.extend_from_slice(&(names.len() as u32).to_le_bytes()); // names_len
        b.extend_from_slice(&0u16.to_le_bytes()); // num_subsets (direct u8 bone indices)
        b.push(0); // hq_lod_count
        b.push(0); // padding
    }
    // 40-byte vertices: pos(12) + nrm(12) + uv(8) + tangent(4) + rgba(4)
    let mut vert = |p: Vec3, nn: Vec3, uv: Vec2, col: [u8; 4]| {
        for f in [p.x, p.y, p.z, nn.x, nn.y, nn.z, uv.x, uv.y] {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&[127u8, 0, 0, 127]);
        b.extend_from_slice(&col);
    };
    for &t in keep {
        for k in 0..3 {
            let i = t * 3 + k;
            let col = m.colors.get(i).map_or([255, 255, 255, 255], |c| {
                c.to_array().map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
            });
            vert(m.positions[i], m.normals.get(i).copied().unwrap_or(Vec3::Y), m.uvs.get(i).copied().unwrap_or_default(), col);
        }
    }
    vert(m.min, Vec3::Y, Vec2::ZERO, [255; 4]);
    vert(m.max, Vec3::Y, Vec2::ZERO, [255; 4]);
    vert(m.max, Vec3::Y, Vec2::ZERO, [255; 4]);
    // 8-byte per-vertex skinning envelopes: u8 bone[4], u8 weight[4]
    for &t in keep {
        for k in 0..3 {
            let i = t * 3 + k;
            let ids = sk.corner_bones.get(i).copied().unwrap_or([0; 4]);
            let ws = sk.corner_weights.get(i).copied().unwrap_or([0.0; 4]);
            for c in 0..4 {
                b.push(ids[c].min(255) as u8);
            }
            for c in 0..4 {
                b.push((ws[c] * 255.0).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    // Degenerate bounds triangle: bound to bone 0 so it stays zero-area inside bounds.
    for _ in 0..3 {
        b.extend_from_slice(&[0u8, 0, 0, 0, 255, 0, 0, 0]);
    }
    // 12-byte faces
    for t in 0..nf {
        for k in 0..3 {
            b.extend_from_slice(&((t * 3 + k) as u32).to_le_bytes());
        }
    }
    // 60-byte bone records
    for (bi, bone) in sk.bones.iter().enumerate() {
        b.extend_from_slice(&name_offs[bi].to_le_bytes());
        let parent = bone.parent.map_or(0xFFFFu16, |p| p as u16);
        b.extend_from_slice(&parent.to_le_bytes());
        b.extend_from_slice(&0xFFFFu16.to_le_bytes()); // lod_parent
        b.extend_from_slice(&1.0f32.to_le_bytes()); // culling radius (> 0)
        let cols = bone.rot.to_cols_array_2d();
        // Row-major R00 R01 R02 R10 R11 R12 R20 R21 R22
        for row in 0..3 {
            for col in 0..3 {
                b.extend_from_slice(&cols[col][row].to_le_bytes());
            }
        }
        for f in [bone.pos.x, bone.pos.y, bone.pos.z] {
            b.extend_from_slice(&f.to_le_bytes());
        }
    }
    b.extend_from_slice(&names);
    if let Some(fb) = &facs_bytes {
        b.extend_from_slice(fb);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_versions() {
        // version 16: 9 cage vertices (2 bytes of bits), 2 faces, 3 list entries
        let mut b = vec![16u8];
        for v in [9u32, 2, 3] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[0b1111_1110, 0b1]);
        for (o, c) in [(0u16, 2u16), (2, 1)] {
            b.extend_from_slice(&o.to_le_bytes());
            b.extend_from_slice(&c.to_le_bytes());
        }
        for v in [4u16, 5, 6] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let h = parse(&b, b"\0\x03111\x0b12345678901\x0f12467386956999033300000000000000000000000000000").unwrap();
        assert_eq!(h.covered[0], true);
        assert_eq!(h.covered[1], false);
        assert_eq!(h.covered[8], false);
        assert_eq!(h.faces, vec![(0, 2), (2, 1)]);
        assert_eq!(h.list, vec![4, 5, 6]);
        assert_eq!(h.mesh_ids, vec![111, 12_345_678_901, 124_673_869_569_990]);
        // version 18: no bits, a u32 before the table
        let mut b = vec![18u8];
        for v in [0u32, 1, 2] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&7u16.to_le_bytes());
        b.extend_from_slice(&8u16.to_le_bytes());
        let h = parse(&b, b"\0").unwrap();
        assert!(h.covered.is_empty());
        assert_eq!(h.list, vec![7, 8]);
    }

    /// Counts beyond the file, a file cut anywhere, ranges and vertices that
    /// don't exist: no data or no hidden face, never a crash or a reserve of
    /// what the counts claim.
    #[test]
    fn wild_numbers_hide_nothing() {
        let blob = |n: [u32; 3], faces: &[(u16, u16)], list: &[u16]| {
            let mut b = vec![18u8];
            n.iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
            b.extend_from_slice(&[0; 4]);
            faces.iter().for_each(|(o, c)| b.extend([o.to_le_bytes(), c.to_le_bytes()].concat()));
            list.iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
            b
        };
        let good = blob([0, 1, 2], &[(0, 2)], &[0, 1]);
        assert!(parse(&good, b"").is_some());
        for cut in 0..good.len() {
            assert!(parse(&good[..cut], b"").is_none(), "cut to {cut} bytes");
        }
        for wild in [3, 0x3fff_ffff, 0x4000_0000, u32::MAX] {
            assert!(parse(&blob([0, wild, 2], &[(0, 2)], &[0, 1]), b"").is_none());
            assert!(parse(&blob([0, 1, wild], &[(0, 2)], &[0, 1]), b"").is_none());
        }
        assert!(parse(&blob([u32::MAX, 1, 2], &[(0, 2)], &[0, 1]), b"").is_none());

        let mut body = parse(&blob([0, 4, 2], &[(0, 2), (1, 2), (u16::MAX, u16::MAX), (0, 1)], &[0, u16::MAX]), b"").unwrap();
        body.mesh_ids = vec![5];
        let uvs = [Vec2::new(0.1, 0.1)];
        let covered = [uv_key(uvs[0])].into_iter().collect();
        assert_eq!(hidden_faces(&body, 5, &uvs, &covered), Some(vec![false, false, false, true]));
    }

    #[test]
    fn a_face_goes_when_all_its_cage_vertices_are_covered() {
        let body = Hsr { covered: vec![], faces: vec![(0, 2), (2, 2), (4, 0)], list: vec![0, 1, 1, 2], mesh_ids: vec![5] };
        let uvs = [Vec2::new(0.1, 0.1), Vec2::new(0.2, 0.2), Vec2::new(0.3, 0.3)];
        let covered: HashSet<_> = [uv_key(uvs[0]), uv_key(uvs[1])].into_iter().collect();
        assert_eq!(hidden_faces(&body, 5, &uvs, &covered), Some(vec![true, false, false]));
        // another mesh than the data was made for: no HSR
        assert_eq!(hidden_faces(&body, 6, &uvs, &covered), None);
    }

    #[test]
    fn raw_uvs_reads_mesh_v6_and_skinned_hsr_roundtrips() {
        // 1. Mesh v6.00 COREMESH v1 UV extraction
        let mut core = Vec::new();
        core.extend_from_slice(&3u32.to_le_bytes()); // 3 verts
        for (i, uv) in [(0.1f32, 0.2f32), (0.3, 0.4), (0.5, 0.6)].into_iter().enumerate() {
            for f in [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, uv.0, uv.1] {
                core.extend_from_slice(&f.to_le_bytes());
            }
            core.extend_from_slice(&[127u8, 0, 0, 127, 255, 255, 255, 255]);
        }
        core.extend_from_slice(&1u32.to_le_bytes()); // 1 face
        for idx in [0u32, 1, 2] {
            core.extend_from_slice(&idx.to_le_bytes());
        }
        let mut v6 = Vec::from(&b"version 6.00\n"[..]);
        v6.extend_from_slice(b"COREMESH");
        v6.extend_from_slice(&1u32.to_le_bytes());
        v6.extend_from_slice(&(core.len() as u32).to_le_bytes());
        v6.extend_from_slice(&core);
        let uvs = raw_uvs(&v6).expect("v6 COREMESH UVs");
        assert_eq!(uvs.len(), 3);
        assert!((uvs[1] - Vec2::new(0.3, 0.4)).length() < 1e-6);

        // 2. encode_trimmed_skinned preserves bones, weights, bounds, and drops hidden triangles
        let mesh = roblox_editor_core::mesh::MeshData {
            positions: vec![
                Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(0.0, 0.0, 2.0), Vec3::new(1.0, 0.0, 2.0), Vec3::new(0.0, 1.0, 2.0),
            ],
            normals: vec![Vec3::Z; 6],
            uvs: vec![Vec2::new(0.25, 0.75); 6],
            colors: vec![glam::Vec4::new(1.0, 0.5, 0.25, 1.0); 6],
            colors_tint: false,
            projection_tags: vec![],
            min: Vec3::new(0.0, 0.0, 0.0),
            max: Vec3::new(1.0, 1.0, 2.0),
            skin: Some(roblox_editor_core::mesh::Skin {
                bones: vec![
                    roblox_editor_core::mesh::SkinBone { name: "Root".into(), parent: None, rot: glam::Mat3::IDENTITY, pos: Vec3::ZERO },
                    roblox_editor_core::mesh::SkinBone { name: "Arm".into(), parent: Some(0), rot: glam::Mat3::from_rotation_z(0.5), pos: Vec3::new(1.0, 2.0, 0.0) },
                ],
                corner_bones: vec![[0, 1, 0, 0]; 6],
                corner_weights: vec![[0.75, 0.25, 0.0, 0.0]; 6],
                corner_vertex: (0..6).collect(),
                vertex_bones: vec![],
                vertex_weights: vec![],
            }),
        };
        let bytes = encode_trimmed_skinned(&mesh, mesh.skin.as_ref().unwrap(), &[0], None);
        let parsed = roblox_editor_core::mesh::parse(&bytes).expect("trimmed skinned v4.00 must parse");
        // 1 kept triangle + 1 degenerate bounds triangle = 6 corners
        assert_eq!(parsed.positions.len(), 6);
        assert!((parsed.min - mesh.min).length() < 1e-5);
        assert!((parsed.max - mesh.max).length() < 1e-5);
        let sk = parsed.skin.expect("trimmed mesh must stay skinned");
        assert_eq!(sk.bones.len(), 2);
        assert_eq!(sk.bones[0].name, "Root");
        assert_eq!(sk.bones[1].name, "Arm");
        assert_eq!(sk.bones[1].parent, Some(0));
        assert!((sk.bones[1].pos - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-5);
        assert!(sk.bones[1].rot.abs_diff_eq(glam::Mat3::from_rotation_z(0.5), 1e-5));
        assert_eq!(sk.corner_bones[0][0], 0);
        assert_eq!(sk.corner_bones[0][1], 1);
        assert!((sk.corner_weights[0][0] - 0.75).abs() < 0.01);
        assert!((sk.corner_weights[0][1] - 0.25).abs() < 0.01);

        // 3. encode_trimmed_skinned preserves FACS data when present.
        let facs = roblox_editor_core::mesh::Facs {
            bones: vec!["Arm".into()],
            controls: vec!["JawDrop".into()],
            cols: 1,
            mats: [vec![0.0], vec![-0.4], vec![0.0], vec![15.0], vec![0.0], vec![0.0]],
            two: vec![],
            three: vec![],
        };
        let bytes_facs = encode_trimmed_skinned(&mesh, mesh.skin.as_ref().unwrap(), &[0], Some(&facs));
        let parsed_facs = roblox_editor_core::mesh::parse_mesh_facs(&bytes_facs).expect("trimmed skinned mesh keeps FACS");
        assert_eq!(parsed_facs, facs);
    }
}

#[cfg(test)]
mod probe {
    /// `HSR_PROBE=file.rbxm cargo test hsr::probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wrap_props() {
        let Ok(p) = std::env::var("HSR_PROBE") else { return };
        let dom = roblox_editor_core::doc::Document::decode(&std::fs::read(p).unwrap()).unwrap();
        for i in dom.descendants() {
            if i.class == "WrapTarget" || i.class == "WrapLayer" {
                let mut k: Vec<String> = i.properties.iter().map(|(n, v)| format!("{n}={v:?}")).collect();
                k.sort();
                println!("{} {}: {}", i.class, i.name, k.join(" | ").chars().take(900).collect::<String>());
                break;
            }
        }
    }
}

#[cfg(test)]
mod outfit {
    use super::*;
    use std::time::{Duration, Instant};

    fn print_fit(doc: &Document, body: Ref) {
        let start = Instant::now();
        let fit = loop {
            match crate::wrap::fitted(doc, body) {
                crate::wrap::Lookup::Pending | crate::wrap::Lookup::Refitting(_) => std::thread::sleep(Duration::from_millis(1)),
                crate::wrap::Lookup::Ready(fit) => break fit,
                crate::wrap::Lookup::Failed(e) => panic!("{e}"),
                crate::wrap::Lookup::None => panic!("no clothing"),
            }
        };
        println!("fitted in {:?}, {:?}", start.elapsed(), fit.matched);
        for g in &fit.garments {
            let (b, mut h) = (&g.base, blake3::Hasher::new());
            h.update(bytemuck::cast_slice(&b.positions));
            h.update(bytemuck::cast_slice(&b.normals));
            h.update(bytemuck::cast_slice(&b.uvs));
            h.update(bytemuck::cast_slice(&[b.extent, b.center]));
            h.update(bytemuck::cast_slice(&b.skin.corner_bones));
            h.update(bytemuck::cast_slice(&b.skin.corner_weights));
            for bone in &b.skin.bones {
                h.update(bytemuck::cast_slice(&[bone.pos, bone.rot.x_axis, bone.rot.y_axis, bone.rot.z_axis]));
            }
            println!("garment of {} corners, {} bones: {}", b.positions.len(), g.parts.len(), h.finalize().to_hex());
        }
    }

    /// A character's trimmed body and fitted clothing, as one hash each, and
    /// how long they took:
    /// `OUTFIT=body.rbxm,garment.rbxm cargo test hsr::outfit -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn prints_hashes() {
        let Ok(files) = std::env::var("OUTFIT") else { return };
        let mut paths = files.split(',');
        let mut dom = Document::decode(&std::fs::read(paths.next().unwrap()).unwrap()).unwrap();
        let body = dom.descendants().find(|i| i.class == "Model").unwrap().referent();
        for path in paths {
            let garment = Document::decode(&std::fs::read(path).unwrap()).unwrap();
            let accessory = garment.descendants().find(|i| i.class == "Accessory").unwrap().referent();
            let copy = garment.clone_into_external(accessory, &mut dom);
            dom.transfer_within(copy, body);
        }
        let mut doc = Document::from_play_dom(dom, "outfit".into());
        let layers: Vec<(Ref, Ref)> = doc
            .dom
            .descendants()
            .filter(|i| i.class == "WrapLayer")
            .map(|i| (i.referent(), i.parent()))
            .collect();
        let parts: Vec<(Ref, String, String)> = doc
            .dom
            .descendants()
            .filter(|i| i.class == "MeshPart" && i.parent() == body)
            .map(|i| (i.referent(), i.name.clone(), content(&doc, i.referent(), &["MeshContent", "MeshId"]).unwrap()))
            .collect();
        let start = Instant::now();
        for (part, name, mesh) in &parts {
            let look = loop {
                match body_mesh(&doc, *part, mesh) {
                    Look::Pending => std::thread::sleep(Duration::from_millis(1)),
                    Look::Ready(id) => break id,
                    Look::None => break "whole".into(),
                }
            };
            println!("{name}: {look}");
        }
        println!("trimmed in {:?}", start.elapsed());
        // A body part whose files aren't at hand is left out of the fitting.
        for (part, name, mesh) in &parts {
            let Some(target) = child_of_class(&doc, *part, "WrapTarget") else { continue };
            let cage = content(&doc, target, &["CageMeshContent", "CageMeshId"]);
            if [Some(mesh.clone()), cage].iter().flatten().any(|id| roblox_editor_core::assets::content_blocking(id).is_err()) {
                println!("{name}: not here");
                doc.dom.destroy(target);
            }
        }
        // (AutoSkin: the garment's own weights, then the body's)
        for auto_skin in [0, 2] {
            for (layer, handle) in &layers {
                doc.set_prop_live(*layer, rbx_dom_weak::ustr("AutoSkin"), Variant::Enum(rbx_dom_weak::types::Enum::from_u32(auto_skin)));
                // A file that isn't at hand: another of the garment's stands in for it.
                let files = [(*handle, ["MeshContent", "MeshId"]), (*layer, ["CageMeshContent", "CageMeshId"]), (*layer, ["ReferenceMeshContent", "ReferenceMeshId"])];
                let there = |id: &String| roblox_editor_core::assets::content_blocking(id).is_ok();
                let any = files.iter().filter_map(|(r, names)| content(&doc, *r, names)).find(there).unwrap();
                for (r, names) in files {
                    if content(&doc, r, &names).is_some_and(|id| there(&id)) {
                        continue;
                    }
                    println!("{}: not here", names[1]);
                    doc.dom.get_by_ref_mut(r).unwrap().properties.remove(&rbx_dom_weak::ustr(names[0]));
                    doc.set_prop_live(r, rbx_dom_weak::ustr(names[1]), Variant::ContentId(any.as_str().into()));
                }
            }
            print_fit(&doc, body);
        }
        let start = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(crate::wrap::fitted(&doc, body));
        }
        println!("looked up in {:?}", start.elapsed() / 1000);
    }
}
