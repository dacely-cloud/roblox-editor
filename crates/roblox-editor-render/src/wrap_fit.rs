//! Fitting one garment onto a body and what it wears already (wrap.rs has the
//! rules). It takes only files and numbers, so the browser's decode workers do
//! it as well as a thread, and one fitting serves all who wear the same.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Vec2, Vec3};
use roblox_editor_core::asset_work::Pace;
use roblox_editor_core::assets::content_blocking;
use roblox_editor_core::math::Xform;
use roblox_editor_core::mesh::{MeshData, SkinBone};
use roblox_editor_core::offload::{kind, Reader, Writer};

use crate::clothing::{Away, Desk, Parsed, Work};
use crate::skin::Base;

/// Vertices worked on before work that shares its thread may give way.
const BREATH: usize = 32;

/// WrapLayer.AutoSkin: where a garment's per-frame skinning weights come
/// from. Disabled / EnabledPreserve keep the garment mesh's own weights
/// (its bones are named like the body parts); EnabledOverride, or a garment
/// with no weights, takes them from the body it fits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AutoSkin {
    Disabled,
    EnabledPreserve,
    EnabledOverride,
}

/// A body part with a cage.
#[derive(Clone)]
pub(crate) struct BodyPart {
    pub name: String,
    pub xf: Xform,
    pub size: Vec3,
    pub initial_size: Option<Vec3>,
    pub mesh: String,
    pub cage: String,
    pub origin: Xform,
}

/// A garment to put on.
#[derive(Clone)]
pub(crate) struct Layer {
    pub xf: Xform,
    pub size: Vec3,
    pub initial_size: Option<Vec3>,
    pub mesh: String,
    pub inner: String,
    pub inner_origin: Xform,
    pub outer: String,
    pub outer_origin: Xform,
    pub order: i32,
    pub puffiness: f32,
    pub auto_skin: AutoSkin,
    /// The body part the accessory is held to (the garment is drawn with it).
    pub attached: Option<usize>,
}

fn write_xform(out: &mut Writer, xf: &Xform) {
    out.list(&[xf.pos, xf.rot.x_axis, xf.rot.y_axis, xf.rot.z_axis]);
}

fn read_xform(from: &mut Reader) -> Result<Xform, String> {
    let [pos, x, y, z] = values(from)?;
    Ok(Xform { pos, rot: glam::Mat3::from_cols(x, y, z) })
}

fn write_text(out: &mut Writer, text: &str) {
    out.bytes(text.as_bytes());
}

fn read_text(from: &mut Reader) -> Result<String, String> {
    String::from_utf8(from.bytes()?.to_vec()).map_err(|e| e.to_string())
}

/// A list of exactly `N`.
fn values<T: bytemuck::Pod, const N: usize>(from: &mut Reader) -> Result<[T; N], String> {
    from.list()?.try_into().map_err(|_| "layered clothing: damaged list".to_string())
}

/// An `initial_size` as a list of one or none.
fn read_size(from: &mut Reader) -> Result<Option<Vec3>, String> {
    from.list().map(|size| size.first().copied())
}

impl BodyPart {
    fn write(&self, out: &mut Writer) {
        [&self.name, &self.mesh, &self.cage].into_iter().for_each(|text| write_text(out, text));
        write_xform(out, &self.xf);
        write_xform(out, &self.origin);
        out.list(&[self.size]);
        out.list(self.initial_size.as_slice());
    }

    fn read(from: &mut Reader) -> Result<Self, String> {
        let (name, mesh, cage) = (read_text(from)?, read_text(from)?, read_text(from)?);
        let (xf, origin) = (read_xform(from)?, read_xform(from)?);
        let [size] = values(from)?;
        Ok(BodyPart { name, xf, size, initial_size: read_size(from)?, mesh, cage, origin })
    }
}

impl Layer {
    fn write(&self, out: &mut Writer) {
        [&self.mesh, &self.inner, &self.outer].into_iter().for_each(|text| write_text(out, text));
        [&self.xf, &self.inner_origin, &self.outer_origin].into_iter().for_each(|xf| write_xform(out, xf));
        out.list(&[self.size]);
        out.list(self.initial_size.as_slice());
        out.list(&[self.puffiness]);
        out.list(&[self.order, self.auto_skin as i32, self.attached.map_or(-1, |part| part as i32)]);
    }

    fn read(from: &mut Reader) -> Result<Self, String> {
        let (mesh, inner, outer) = (read_text(from)?, read_text(from)?, read_text(from)?);
        let (xf, inner_origin, outer_origin) = (read_xform(from)?, read_xform(from)?, read_xform(from)?);
        let [size] = values(from)?;
        let initial_size = read_size(from)?;
        let [puffiness] = values(from)?;
        let [order, auto_skin, attached]: [i32; 3] = values(from)?;
        let auto_skin = match auto_skin {
            1 => AutoSkin::EnabledPreserve,
            2 => AutoSkin::EnabledOverride,
            _ => AutoSkin::Disabled,
        };
        let attached = usize::try_from(attached).ok();
        Ok(Layer { xf, size, initial_size, mesh, inner, inner_origin, outer, outer_origin, order, puffiness, auto_skin, attached })
    }

    /// The key of this garment over what has the key `under`: all that goes
    /// into the fitting, and nothing of who wears it. Without its place for a
    /// `posed` body, whose own key says whose it is.
    pub(crate) fn key(&self, under: &str, posed: bool) -> String {
        let mut out = Writer::default();
        write_text(&mut out, under);
        match posed {
            false => self.write(&mut out),
            true => Layer { xf: AT_ORIGIN, ..self.clone() }.write(&mut out),
        }
        blake3::hash(&out.0).to_hex().to_string()
    }
}

/// The key of a bare body. `posed`: whose pose its frames are, when they are
/// no body at rest (they are not in the key: its owner keeps moving).
pub(crate) fn body_key(body: &[BodyPart], posed: Option<&str>) -> String {
    let mut out = Writer::default();
    for part in body {
        match posed {
            None => part.write(&mut out),
            Some(_) => BodyPart { xf: AT_ORIGIN, ..part.clone() }.write(&mut out),
        }
    }
    write_text(&mut out, posed.unwrap_or_default());
    blake3::hash(&out.0).to_hex().to_string()
}

const AT_ORIGIN: Xform = Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY };

/// Every file an outfit is fitted from.
pub(crate) fn files(body: &[BodyPart], layers: &[Layer]) -> Arc<[String]> {
    let bodies = body.iter().flat_map(|part| [&part.mesh, &part.cage]);
    let garments = layers.iter().flat_map(|l| [&l.mesh, &l.inner, &l.outer]);
    let mut ids: Vec<String> = bodies.chain(garments).cloned().collect();
    ids.sort();
    ids.dedup();
    ids.into()
}

/// What a garment goes on.
pub(crate) enum Under {
    Body(Vec<BodyPart>),
    Worn(Arc<Worn>),
}

/// One garment to fit.
pub(crate) struct Fitting {
    pub under: Under,
    pub layer: Layer,
    /// The files of the whole outfit: all are asked for before the first layer.
    pub files: Arc<[String]>,
}

/// A body's cages at the frames its parts were fitted at.
pub(crate) struct Body {
    names: Vec<String>,
    pub frames: Vec<Xform>,
    points: Vec<Vec3>,
    uvs: Vec<Vec2>,
    /// The body part of each point.
    parts: Vec<u32>,
}

/// A body with its garments up to one.
pub(crate) struct Worn {
    pub body: Arc<Body>,
    /// The body's cages as this garment left them.
    points: Vec<Vec3>,
    pub garment: Option<Fit>,
    /// Inner cage vertices found on the body by UV, out of all.
    pub matched: (usize, usize),
}

/// The fitted garment.
pub(crate) struct Fit {
    pub base: Arc<Base>,
    /// The body part it is drawn with.
    pub owner: usize,
    /// The body part of each bone.
    pub bones: Vec<u32>,
}

/// A fitted garment as plain lists.
struct Cloth {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    extent: Vec3,
    center: Vec3,
    corner_bones: Vec<[u16; 4]>,
    corner_weights: Vec<[f32; 4]>,
    owner: usize,
    bones: Vec<u32>,
}

impl Cloth {
    fn skinned(self, body: &Body) -> Fit {
        let n = self.positions.len() as u32;
        let inv = body.frames[self.owner].inverse();
        // (skin.rs binds at pos − center: the garment's own centre frame)
        let bone = |part: &u32| {
            let (name, frame) = (&body.names[*part as usize], &body.frames[*part as usize]);
            roblox_editor_core::mesh::SkinBone { name: name.clone(), parent: None, rot: inv.rot * frame.rot, pos: inv.apply(frame.pos) }
        };
        let base = Base {
            positions: self.positions,
            normals: self.normals,
            uvs: self.uvs,
            colors: Vec::new(),
            extent: self.extent,
            center: self.center,
            skin: roblox_editor_core::mesh::Skin {
                bones: self.bones.iter().map(bone).collect(),
                corner_bones: self.corner_bones,
                corner_weights: self.corner_weights,
                corner_vertex: (0..n).collect(),
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts: (0..n).collect(),
            corner_unique: (0..n).collect(),
            facs: None,
            whole: true,
        };
        Fit { base: Arc::new(base), owner: self.owner, bones: self.bones }
    }
}

impl Body {
    fn write(&self, out: &mut Writer) {
        out.u32(self.names.len() as u32);
        for (name, frame) in self.names.iter().zip(&self.frames) {
            write_text(out, name);
            write_xform(out, frame);
        }
        out.list(&self.points);
        out.list(&self.uvs);
        out.list(&self.parts);
    }

    fn read(from: &mut Reader) -> Result<Self, String> {
        let (mut names, mut frames) = (Vec::new(), Vec::new());
        for _ in 0..from.u32()? {
            names.push(read_text(from)?);
            frames.push(read_xform(from)?);
        }
        Ok(Body { names, frames, points: from.list()?, uvs: from.list()?, parts: from.list()? })
    }
}

impl Worn {
    fn write(&self, out: &mut Writer) {
        out.list(&self.points);
        out.list(&[self.matched.0 as u32, self.matched.1 as u32]);
        out.u32(self.garment.is_some() as u32);
        if let Some(Fit { base, owner, bones }) = &self.garment {
            out.list(&base.positions);
            out.list(&base.normals);
            out.list(&base.uvs);
            out.list(&[base.extent, base.center]);
            out.list(&base.skin.corner_bones);
            out.list(&base.skin.corner_weights);
            out.u32(*owner as u32);
            out.list(bones);
        }
    }

    /// All of it, to compare.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut out = Writer::default();
        self.body.write(&mut out);
        self.write(&mut out);
        out.0
    }

    fn read(from: &mut Reader, body: Arc<Body>) -> Result<Self, String> {
        let points = from.list()?;
        let [found, all]: [u32; 2] = values(from)?;
        let mut garment = None;
        if from.u32()? == 1 {
            let (positions, normals, uvs) = (from.list()?, from.list()?, from.list()?);
            let [extent, center] = values(from)?;
            let (corner_bones, corner_weights) = (from.list()?, from.list()?);
            let (owner, bones) = (from.u32()? as usize, from.list::<u32>()?);
            if owner >= body.frames.len() || bones.iter().any(|part| *part as usize >= body.frames.len()) {
                return Err("layered clothing: damaged answer".into());
            }
            let cloth = Cloth { positions, normals, uvs, extent, center, corner_bones, corner_weights, owner, bones };
            garment = Some(cloth.skinned(&body));
        }
        Ok(Worn { body, points, garment, matched: (found as usize, all as usize) })
    }
}

impl Work for Fitting {
    type Made = Result<Arc<Worn>, String>;
    const NAME: &'static str = "layered clothing";
    const SPARE: usize = 16;
    const AWAY: Option<Away<Self>> = Some(Away { kind: kind::CLOTHING, pack: Fitting::pack, read: Fitting::answer });

    fn desk() -> &'static Desk<Self> {
        static DESK: Desk<Fitting> = Desk::new();
        &DESK
    }

    fn contents(&self) -> Vec<String> {
        self.files.to_vec()
    }

    async fn run(&self, pace: &Pace) -> Self::Made {
        let read = |id: &str| content_blocking(id);
        match &self.under {
            Under::Body(parts) => {
                let body = Arc::new(bare(parts, &read, pace).await?);
                fit(&body, &body.points, &self.layer, &read, pace).await
            }
            Under::Worn(worn) => fit(&worn.body, &worn.points, &self.layer, &read, pace).await,
        }
        .map(Arc::new)
    }

    fn unused(made: &Self::Made) -> bool {
        let garment = |worn: &Arc<Worn>| worn.garment.as_ref().map_or(1, |fit| Arc::strong_count(&fit.base));
        made.as_ref().map_or(true, |worn| Arc::strong_count(worn) == 1 && garment(worn) == 1)
    }

    fn failed(made: &Self::Made) -> bool {
        made.is_err()
    }
}

/// How a request says what the garment goes on.
const ON_BODY: u32 = 0;
const ON_WORN: u32 = 1;

impl Fitting {
    /// The request a decode worker answers: the garment, what it goes on and
    /// the files of both.
    pub(crate) fn pack(&self) -> Result<Vec<u8>, String> {
        let mut out = Writer::default();
        self.layer.write(&mut out);
        let mut ids = vec![&self.layer.mesh, &self.layer.inner, &self.layer.outer];
        match &self.under {
            Under::Body(parts) => {
                out.u32(ON_BODY);
                out.u32(parts.len() as u32);
                parts.iter().for_each(|part| part.write(&mut out));
                ids.extend(parts.iter().flat_map(|part| [&part.mesh, &part.cage]));
            }
            Under::Worn(worn) => {
                out.u32(ON_WORN);
                worn.body.write(&mut out);
                out.list(&worn.points);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        out.u32(ids.len() as u32);
        for id in ids {
            write_text(&mut out, id);
            out.bytes(&content_blocking(id)?);
        }
        Ok(out.0)
    }

    /// Reads the worker's answer.
    pub(crate) fn answer(&self, answer: Result<Vec<u8>, String>) -> Result<Arc<Worn>, String> {
        let answer = answer?;
        let mut from = Reader::new(&answer);
        let body = match &self.under {
            Under::Body(_) => Arc::new(Body::read(&mut from)?),
            Under::Worn(worn) => worn.body.clone(),
        };
        Worn::read(&mut from, body).map(Arc::new)
    }
}

/// Fits the garment of a request ([`Fitting::pack`]): the decode worker's side.
pub(crate) fn offloaded(request: &[u8]) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let layer = Layer::read(&mut from)?;
    let (mut parts, mut worn) = (Vec::new(), None);
    if from.u32()? == ON_BODY {
        for _ in 0..from.u32()? {
            parts.push(BodyPart::read(&mut from)?);
        }
    } else {
        worn = Some((Arc::new(Body::read(&mut from)?), from.list()?));
    }
    let mut files = HashMap::new();
    for _ in 0..from.u32()? {
        files.insert(read_text(&mut from)?, Arc::new(from.bytes()?.to_vec()));
    }
    let read = |id: &str| files.get(id).cloned().ok_or_else(|| format!("{id}: not sent"));
    let pace = Pace::unbroken();
    let mut out = Writer::default();
    roblox_editor_core::asset_work::finish(async {
        let (body, points): (Arc<Body>, Vec<Vec3>) = match worn {
            Some(worn) => worn,
            None => {
                let body = bare(&parts, &read, &pace).await?;
                body.write(&mut out);
                let points = body.points.clone();
                (Arc::new(body), points)
            }
        };
        fit(&body, &points, &layer, &read, &pace).await?.write(&mut out);
        Ok(out.0)
    })
}

static GARMENTS: Parsed<MeshData> = Parsed::new(16);
static EXTENTS: Parsed<Vec3> = Parsed::new(256);
static CAGES: Parsed<Vec<(Vec3, Vec2)>> = Parsed::new(256);

/// Forgets the files read.
pub(crate) fn release() {
    GARMENTS.clear();
    EXTENTS.clear();
    CAGES.clear();
}

/// A garment's render mesh. (Kept for the next who wears it.)
fn garment_mesh(bytes: &[u8]) -> Result<Arc<MeshData>, String> {
    GARMENTS.get(bytes, roblox_editor_core::mesh::parse)
}

/// A body mesh's extent, which is all of it a fitting needs.
fn body_extent(bytes: &[u8]) -> Result<Vec3, String> {
    EXTENTS.get(bytes, |bytes| roblox_editor_core::mesh::parse(bytes).map(|m| m.max - m.min)).map(|extent| *extent)
}

fn cage(bytes: &[u8]) -> Result<Arc<Vec<(Vec3, Vec2)>>, String> {
    CAGES.get(bytes, |bytes| roblox_editor_core::mesh::parse(bytes).map(|m| cage_points(&m)))
}

/// A cage's distinct vertices (position, uv), welded from the triangle list.
fn cage_points(m: &MeshData) -> Vec<(Vec3, Vec2)> {
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for (p, uv) in m.positions.iter().zip(&m.uvs) {
        let k = (
            (p.x * 1e4) as i64,
            (p.y * 1e4) as i64,
            (p.z * 1e4) as i64,
            (uv.x * 1e5) as i64,
            (uv.y * 1e5) as i64,
        );
        if seen.insert(k, ()).is_none() {
            out.push((*p, *uv));
        }
    }
    out
}

/// Mesh-space point → world, the way a MeshPart stretches its mesh: the
/// part's Size over the render mesh's own extent (`fit`), then `origin` in
/// the part, then the part.
fn place(xf: &Xform, origin: &Xform, fit: Vec3, p: Vec3) -> Vec3 {
    xf.apply(origin.apply(p * fit))
}

fn fit_scale(size: Vec3, initial_size: Option<Vec3>, extent: Vec3) -> Vec3 {
    let base = initial_size.unwrap_or(extent);
    size / base.max(Vec3::splat(1e-4))
}

/// UV key for pairing template vertices.
fn uv_key(uv: Vec2) -> (i64, i64) {
    ((uv.x * 1e4).round() as i64, (uv.y * 1e4).round() as i64)
}

/// Applies Studio's `Puffiness` interpolation to an expanded outer-cage vertex:
/// positive puffiness lerps from the previous surface toward the expanded outer
/// cage (`1.0` = full expansion, `0.0` = flush with previous surface); negative
/// puffiness compresses from the previous surface toward the base body cage.
fn apply_puffiness(prev: Vec3, expanded: Vec3, base: Vec3, puffiness: f32) -> Vec3 {
    if puffiness >= 0.0 {
        prev.lerp(expanded, puffiness)
    } else {
        prev.lerp(base, -puffiness)
    }
}

/// Minimum outer-vs-inner displacement squared (`1e-3` studs) for a cage vertex
/// to count as covered by a garment layer.
const COVER_EPS_SQ: f32 = 1e-6;

fn nearest_k(points: &[Vec3], p: Vec3, k: usize) -> Vec<(usize, f32)> {
    let mut best: Vec<(usize, f32)> = Vec::with_capacity(k + 1);
    for (i, q) in points.iter().enumerate() {
        let d = q.distance_squared(p);
        if best.len() < k || d < best[best.len() - 1].1 {
            let at = best.partition_point(|b| b.1 <= d);
            best.insert(at, (i, d));
            best.truncate(k);
        }
    }
    best
}

/// A file by its id.
type Files<'a> = dyn Fn(&str) -> Result<Arc<Vec<u8>>, String> + 'a;

/// The body's cages, each in its place.
async fn bare(parts: &[BodyPart], read: &Files<'_>, pace: &Pace) -> Result<Body, String> {
    let mut body = Body {
        names: parts.iter().map(|part| part.name.clone()).collect(),
        frames: parts.iter().map(|part| part.xf).collect(),
        points: Vec::new(),
        uvs: Vec::new(),
        parts: Vec::new(),
    };
    for (n, part) in parts.iter().enumerate() {
        let s = fit_scale(part.size, part.initial_size, body_extent(&read(&part.mesh)?)?);
        pace.breathe().await;
        for (p, uv) in cage(&read(&part.cage)?)?.iter() {
            body.points.push(place(&part.xf, &part.origin, s, *p));
            body.uvs.push(*uv);
            body.parts.push(n as u32);
        }
        pace.breathe().await;
    }
    Ok(body)
}

/// The most pairs of cage vertices and other points one garment compares: about
/// a second of work. The template cage against Roblox's own garments makes
/// six million.
const MOST_PAIRS: usize = 1 << 28;

fn within_reach(cage: usize, others: usize) -> Result<(), String> {
    match cage.saturating_mul(others) <= MOST_PAIRS {
        true => Ok(()),
        false => Err(format!("the garment is too detailed: {cage} cage vertices against {others} points")),
    }
}

/// The body part each bone of a garment follows: the one of its name, or of
/// its nearest ancestor's. None for a bone without one, and for bones that are
/// each other's parents, in a damaged file.
fn bone_parts(bones: &[SkinBone], parts: &[String]) -> Vec<Option<usize>> {
    let mut found: Vec<Option<Option<usize>>> =
        bones.iter().map(|bone| parts.iter().position(|part| *part == bone.name).map(Some)).collect();
    for bone in 0..bones.len() {
        let (mut path, mut at, mut part) = (Vec::new(), Some(bone), None);
        while let Some(i) = at.filter(|i| *i < bones.len()) {
            if let Some(known) = found[i] {
                part = known;
                break;
            }
            // (known from here on, so a circle ends where it began)
            found[i] = Some(None);
            path.push(i);
            at = bones[i].parent;
        }
        for i in path {
            found[i] = Some(part);
        }
    }
    found.into_iter().map(Option::flatten).collect()
}

/// Fits the garment `l` over `under`, the body's cages as the garments below
/// it left them.
async fn fit(body: &Arc<Body>, under: &[Vec3], l: &Layer, read: &Files<'_>, pace: &Pace) -> Result<Worn, String> {
    // The body's points by their place on the template; layers move the points
    // and never drop one.
    let by_uv: HashMap<(i64, i64), usize> = body.uvs.iter().enumerate().map(|(i, uv)| (uv_key(*uv), i)).collect();
    let render = garment_mesh(&read(&l.mesh)?)?;
    pace.breathe().await;
    let inner_pts = cage(&read(&l.inner)?)?;
    pace.breathe().await;
    let outer_pts = cage(&read(&l.outer)?)?;
    pace.breathe().await;
    within_reach(inner_pts.len(), body.uvs.len())?;
    let s = fit_scale(l.size, l.initial_size, render.max - render.min);
    // Inner cage: where it is, and where its template point is on the target.
    let mut rest = Vec::with_capacity(inner_pts.len());
    let mut goal = Vec::with_capacity(inner_pts.len());
    let mut owner = Vec::with_capacity(inner_pts.len());
    let mut hits = 0;
    let mut on_target = Vec::with_capacity(inner_pts.len());
    let mut matched_inner: HashMap<(i64, i64), (Vec3, usize)> = HashMap::new();
    for (n, (p, uv)) in inner_pts.iter().enumerate() {
        if n % BREATH == 0 {
            pace.breathe().await;
        }
        let at = place(&l.xf, &l.inner_origin, s, *p);
        let k = uv_key(*uv);
        let j = match by_uv.get(&k) {
            Some(&j) => {
                hits += 1;
                on_target.push(true);
                matched_inner.insert(k, (at, j));
                j
            }
            // Not on the template: the nearest target point by UV (used only
            // by the IDW fallback / part-ownership lookup, not RBF centres).
            None => {
                on_target.push(false);
                body
                    .uvs
                    .iter()
                    .enumerate()
                    .min_by(|a, b| {
                        a.1.distance_squared(*uv)
                            .total_cmp(&b.1.distance_squared(*uv))
                    })
                    .map(|(j, _)| j)
                    .unwrap_or(0)
            }
        };
        rest.push(at);
        goal.push(under.get(j).copied().unwrap_or(at));
        owner.push(body.parts.get(j).map_or(0, |part| *part as usize));
    }
    let matched = (hits, inner_pts.len());
    if rest.is_empty() {
        return Ok(Worn { body: body.clone(), points: under.to_vec(), garment: None, matched });
    }
    // Studio's layered-clothing cage field (cage_rbf.rs): solve a single
    // inner-cage RBF from matched template inner vertices to the current
    // surface, then evaluate it on both the garment's render mesh and its
    // covered outer-cage vertices (those displaced from the inner cage).
    // Because the inner-cage RBF includes a linear polynomial, garment
    // thickness and flare scale and rotate with the body's local shape
    // instead of clamping to unscaled mannequin offsets, while also solving
    // a ~2x smaller (8x faster) system per layer.
    let mut covered_by_surf: HashMap<usize, (Vec3, f32)> = HashMap::new();
    for (p, uv) in outer_pts.iter() {
        let at_out = place(&l.xf, &l.outer_origin, s, *p);
        if let Some(&(at_in, surf_idx)) = matched_inner.get(&uv_key(*uv)) {
            let d2 = at_out.distance_squared(at_in);
            if d2 > COVER_EPS_SQ {
                match covered_by_surf.get_mut(&surf_idx) {
                    Some(entry) if d2 > entry.1 => *entry = (at_out, d2),
                    None => {
                        covered_by_surf.insert(surf_idx, (at_out, d2));
                    }
                    _ => {}
                }
            }
        }
    }
    let covered_outer: Vec<(usize, Vec3)> = covered_by_surf
        .into_iter()
        .map(|(surf_idx, (at_out, _))| (surf_idx, at_out))
        .collect();
    let corner_world: Vec<Vec3> = render
        .positions
        .iter()
        .map(|p| l.xf.apply((*p - (render.min + render.max) * 0.5) * s))
        .collect();
    // Each distinct render vertex once, and which of them a corner is.
    let mut uniq: Vec<Vec3> = Vec::new();
    let mut at: HashMap<[u32; 3], usize> = HashMap::new();
    let corner_ix: Vec<usize> = corner_world
        .iter()
        .map(|p| *at.entry(p.to_array().map(f32::to_bits)).or_insert_with(|| {
            uniq.push(*p);
            uniq.len() - 1
        }))
        .collect();
    within_reach(rest.len(), uniq.len() + covered_outer.len())?;
    let rbf_fit = {
        let mut c_rest = Vec::with_capacity(hits);
        let mut c_goal = Vec::with_capacity(hits);
        for k in 0..inner_pts.len() {
            if on_target[k] {
                c_rest.push(rest[k]);
                c_goal.push(goal[k]);
            }
        }
        let points: Vec<Vec3> = uniq.iter().copied().chain(covered_outer.iter().map(|(_, p)| *p)).collect();
        roblox_editor_core::cage_rbf::fit_points_paced(&c_rest, &c_goal, &points, &points, pace).await.map(|q| {
            let corners: Vec<Vec3> = corner_ix.iter().map(|i| q[*i]).collect();
            (corners, q[uniq.len()..].to_vec())
        })
    };
    // Fit a point bound to the inner cage: where it goes and its weight
    // per body part (target index, weight).
    let fit_weighted = |p: Vec3| -> (Vec3, Vec<(usize, f32)>) {
        let near = nearest_k(&rest, p, 4);
        let ws: Vec<f32> = near.iter().map(|(_, d)| 1.0 / (d + 1e-6)).collect();
        let total: f32 = ws.iter().sum();
        let (mut base, mut to) = (Vec3::ZERO, Vec3::ZERO);
        let mut per: Vec<(usize, f32)> = Vec::new();
        for ((i, _), w) in near.iter().zip(&ws) {
            base += rest[*i] * (w / total);
            to += goal[*i] * (w / total);
            let o = owner[*i];
            match per.iter_mut().find(|e| e.0 == o) {
                Some(e) => e.1 += w / total,
                None => per.push((o, w / total)),
            }
        }
        (to + (p - base), per)
    };
    // Fitted world positions and per-part skin weights.
    let n_corners = render.positions.len();
    let mut pos_w = Vec::with_capacity(n_corners);
    let mut infl: Vec<Vec<(usize, f32)>> = Vec::with_capacity(n_corners);
    let mut weight_by_part = vec![0f32; body.frames.len()];
    // The garment's own weights (Studio, AutoSkin Disabled: sleeve
    // markers weighted to the upper arm stay with it when the elbow
    // bends): each mesh bone is the body part of the same name, a
    // bone with no such part its nearest named ancestor's.
    let own = render.skin.as_ref().filter(|_| l.auto_skin != AutoSkin::EnabledOverride);
    let bone_part = own.map(|skin| bone_parts(&skin.bones, &body.names)).unwrap_or_default();
    let fallback = body
        .names
        .iter()
        .position(|name| name == "LowerTorso")
        .or_else(|| body.names.iter().position(|name| name == "UpperTorso"))
        .unwrap_or(0);
    // The search behind it is over the whole cage: only when the field or
    // the garment's own weights leave something to it, once per vertex.
    let mut by_cage: Option<Vec<_>> = None;
    if rbf_fit.is_none() || own.is_none() {
        let mut near = Vec::with_capacity(uniq.len());
        for some in uniq.chunks(BREATH) {
            near.extend(some.iter().map(|p| fit_weighted(*p)));
            pace.breathe().await;
        }
        by_cage = Some(near);
    }
    for i in 0..n_corners {
        let near = by_cage.as_ref().map(|all| &all[corner_ix[i]]);
        let q = match (&rbf_fit, near) {
            (Some((f, _)), _) => f[i],
            (None, Some(near)) => near.0,
            (None, None) => corner_world[i],
        };
        let mut per = near.filter(|_| own.is_none()).map(|near| near.1.clone()).unwrap_or_default();
        if let Some(sk) = own {
            // Raw u8/255 weights, as a skinned MeshPart uses them.
            for k in 0..4 {
                let (b, w) = (sk.corner_bones[i][k] as usize, sk.corner_weights[i][k]);
                if w <= 0.0 || b >= sk.bones.len() {
                    continue;
                }
                let t = bone_part[b].unwrap_or(fallback);
                match per.iter_mut().find(|e| e.0 == t) {
                    Some(e) => e.1 += w,
                    None => per.push((t, w)),
                }
            }
            for e in &per {
                weight_by_part[e.0] += e.1;
            }
        } else {
            per.sort_by(|a, b| b.1.total_cmp(&a.1));
            per.truncate(4);
            let t: f32 = per.iter().map(|e| e.1).sum();
            for e in &mut per {
                e.1 /= t.max(1e-6);
                weight_by_part[e.0] += e.1;
            }
        }
        pos_w.push(q);
        infl.push(per);
    }
    let src_nrm_w: Vec<Vec3> = (0..n_corners)
        .map(|i| (l.xf.rot * render.normals.get(i).copied().unwrap_or(Vec3::Y)).normalize_or_zero())
        .collect();
    pace.breathe().await;
    let nrm_w = deformed_normals(&corner_world, &src_nrm_w, &pos_w);

    pace.breathe().await;
    // The garment as one mesh skinned to the body parts, drawn with the part
    // the accessory is held to (scene.rs redraws that part when the others
    // move), else the one with most weight.
    let main = l.attached.unwrap_or_else(|| {
        (0..body.frames.len()).max_by(|a, b| weight_by_part[*a].total_cmp(&weight_by_part[*b])).unwrap_or(0)
    });
    let inv = body.frames[main].inverse();
    let local: Vec<Vec3> = pos_w.iter().map(|p| inv.apply(*p)).collect();
    let (lo, hi) = local.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(a, b), p| (a.min(*p), b.max(*p)));
    let center = (lo + hi) * 0.5;
    let extent = (hi - lo).max(Vec3::splat(1e-4));
    // Bones: the body parts used, at their place in the owner's space.
    let used: Vec<usize> = (0..body.frames.len()).filter(|i| weight_by_part[*i] > 0.0 || *i == main).collect();
    let bone = |part: usize| used.iter().position(|u| *u == part).unwrap_or(0) as u16;
    let cloth = Cloth {
        positions: local.iter().map(|p| (*p - center) / extent).collect(),
        normals: nrm_w.iter().map(|n| (inv.rot * *n).normalize_or_zero() * extent).collect(),
        uvs: (0..local.len()).map(|i| render.uvs.get(i).copied().unwrap_or_default()).collect(),
        extent,
        center,
        corner_bones: infl.iter().map(|per| std::array::from_fn(|k| per.get(k).map_or(0, |e| bone(e.0)))).collect(),
        corner_weights: infl.iter().map(|per| std::array::from_fn(|k| per.get(k).map_or(0.0, |e| e.1))).collect(),
        owner: main,
        bones: used.iter().map(|&i| i as u32).collect(),
    };
    // Advance only the template vertices covered by this layer's outer cage
    // (scaled by Puffiness), carrying uncovered body regions forward
    // unchanged so unrelated layers (e.g. shoes, jackets) never drift or
    // corrupt the surface worn by subsequent layers (e.g. skirts).
    let mut points = under.to_vec();
    for (k, &(surf_idx, at_out)) in covered_outer.iter().enumerate() {
        let expanded = match &rbf_fit {
            Some((_, f)) => f[k],
            None => fit_weighted(at_out).0,
        };
        let prev = points[surf_idx];
        points[surf_idx] =
            apply_puffiness(prev, expanded, body.points[surf_idx], l.puffiness);
    }
    Ok(Worn { body: body.clone(), points, garment: Some(cloth.skinned(body)), matched })
}

/// Recomputes vertex normals after non-rigid RBF cage deformation by rotating
/// each authored vertex normal with its incident triangles' local tangent-frame
/// deformation rotation (`D * S^T`), weighted by deformed triangle area and
/// welded across coincident corners sharing the same authored normal (preserving
/// both smooth curved cloth and crisp authored hard edges, and bit-exact when
/// undeformed). Runs once during background fit (zero per-frame cost).
fn deformed_normals(src_pos: &[Vec3], src_nrm: &[Vec3], dst_pos: &[Vec3]) -> Vec<Vec3> {
    let n = src_pos.len();
    if n < 3 || src_nrm.len() != n || dst_pos.len() != n {
        return src_nrm.to_vec();
    }
    let key_of = |i: usize| -> ([i64; 3], [i32; 3]) {
        let p = src_pos[i];
        let nn = src_nrm[i];
        (
            [
                (p.x * 1e4).round() as i64,
                (p.y * 1e4).round() as i64,
                (p.z * 1e4).round() as i64,
            ],
            [
                (nn.x * 100.0).round() as i32,
                (nn.y * 100.0).round() as i32,
                (nn.z * 100.0).round() as i32,
            ],
        )
    };
    let mut keys = Vec::with_capacity(n);
    let mut accum: HashMap<([i64; 3], [i32; 3]), Vec3> = HashMap::with_capacity(n / 2);
    for i in 0..n {
        keys.push(key_of(i));
    }
    for tri in 0..n / 3 {
        let i0 = tri * 3;
        let sa = src_pos[i0 + 1] - src_pos[i0];
        let sb = src_pos[i0 + 2] - src_pos[i0];
        let sn_raw = sa.cross(sb);
        let da = dst_pos[i0 + 1] - dst_pos[i0];
        let db = dst_pos[i0 + 2] - dst_pos[i0];
        let dn_raw = da.cross(db);
        let area = dn_raw.length();
        let rot = if sn_raw.length_squared() > 1e-12
            && area > 1e-6
            && sa.length_squared() > 1e-12
            && da.length_squared() > 1e-12
        {
            let ns = sn_raw.normalize();
            let us = sa.normalize();
            let vs = ns.cross(us);
            let nd = dn_raw / area;
            let ud = da.normalize();
            let vd = nd.cross(ud);
            let s_mat = glam::Mat3::from_cols(us, vs, ns);
            let d_mat = glam::Mat3::from_cols(ud, vd, nd);
            d_mat * s_mat.transpose()
        } else {
            glam::Mat3::IDENTITY
        };
        let w = area.max(1e-6);
        for k in 0..3 {
            let idx = i0 + k;
            let rotated = rot * src_nrm[idx];
            *accum.entry(keys[idx]).or_insert(Vec3::ZERO) += rotated * w;
        }
    }
    (0..n)
        .map(|i| {
            let sum = accum.get(&keys[i]).copied().unwrap_or(src_nrm[i]);
            if sum.length_squared() > 1e-12 {
                sum.normalize()
            } else {
                src_nrm[i].normalize_or_zero()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bones_in_a_circle_follow_no_part() {
        let bone = |name: &str, parent| SkinBone { name: name.into(), parent, rot: glam::Mat3::IDENTITY, pos: Vec3::ZERO };
        let parts = ["LowerTorso".to_string(), "Head".to_string()];
        let bones = [bone("a", Some(1)), bone("b", Some(0)), bone("tail", Some(3)), bone("Head", Some(0)), bone("hat", Some(2)), bone("lost", Some(9))];
        assert_eq!(bone_parts(&bones, &parts), [None, None, Some(1), Some(1), Some(1), None]);
    }

    #[test]
    fn deformed_normals_preserve_identity_and_rotate_with_bend() {
        let src_pos = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ];
        let src_nrm = vec![Vec3::Y; 3];
        // Undeformed: bit-exact preservation.
        let same = deformed_normals(&src_pos, &src_nrm, &src_pos);
        for n in &same {
            assert!((*n - Vec3::Y).length() < 1e-5, "undeformed normal drifted: {n:?}");
        }
        // Rotated 90 deg around X so +Y becomes +Z (or -Z): normal must follow.
        let rot = glam::Mat3::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let dst_pos: Vec<Vec3> = src_pos.iter().map(|&p| rot * p).collect();
        let bent = deformed_normals(&src_pos, &src_nrm, &dst_pos);
        let expected = rot * Vec3::Y;
        for n in &bent {
            assert!((*n - expected).length() < 1e-5, "expected {expected:?}, got {n:?}");
        }
    }

    #[test]
    fn apply_puffiness_interpolates_positive_and_negative() {
        let base = Vec3::new(0.0, 0.0, 1.0);
        let prev = Vec3::new(0.0, 0.0, 1.2);
        let expanded = Vec3::new(0.0, 0.0, 1.6);
        assert!((apply_puffiness(prev, expanded, base, 1.0) - expanded).length() < 1e-6);
        assert!((apply_puffiness(prev, expanded, base, 0.0) - prev).length() < 1e-6);
        assert!(
            (apply_puffiness(prev, expanded, base, 0.5) - Vec3::new(0.0, 0.0, 1.4)).length() < 1e-6
        );
        assert!(
            (apply_puffiness(prev, expanded, base, -0.5) - Vec3::new(0.0, 0.0, 1.1)).length() < 1e-6
        );
        assert!((apply_puffiness(prev, expanded, base, -1.0) - base).length() < 1e-6);
    }
}
