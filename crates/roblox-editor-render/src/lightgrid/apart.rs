//! The light grid built on a decode worker of the browser. The page has one thread
//! for its frames, and a grid from nothing held them for a fifth of a second.
use super::{build_grid, dims, geometry_key, prim_chunks, prim_key, union, GridBuild, GridPrim, GridState, Kept, Kind, LightGrid, LocalLights, Occupancy, Prim};
use crate::render::LightRaw;
use glam::Vec3;
use roblox_editor_core::offload::{Reader, Writer};
use std::sync::Arc;

const KINDS: [Kind; 8] = [Kind::CylinderY, Kind::CylinderX, Kind::Ellipsoid, Kind::Block, Kind::Ball, Kind::CornerWedge, Kind::Wedge, Kind::Mesh];

/// What a grid is built from.
pub struct Scenery {
    pub origin: [i32; 3],
    pub prims: Vec<GridPrim>,
    pub terrain: Option<Arc<Vec<u8>>>,
    pub shadows: bool,
    pub sun: Vec3,
    pub lights: Vec<LightRaw>,
}

impl Scenery {
    fn build(&self) -> GridBuild {
        build_grid(self.origin, &self.prims, self.terrain.clone(), self.shadows, self.sun, &self.lights, None)
    }

    fn write(&self) -> Vec<u8> {
        let mut out = Writer::default();
        origin_out(&mut out, self.origin);
        out.u32(u32::from(self.shadows));
        out.f32s(&self.sun.to_array());
        out.bytes(self.terrain.as_ref().map_or(&[], |plane| plane.as_slice()));
        out.list(&self.lights);
        out.u32(self.prims.len() as u32);
        for (p, boxes) in &self.prims {
            out.u32(KINDS.iter().position(|kind| *kind == p.kind).unwrap_or(3) as u32);
            out.f32s(&p.size.to_array());
            out.f32s(&p.rot);
            out.f32s(&p.pos.to_array());
            out.f32s(&[p.transparency]);
            out.u32(boxes.as_ref().map_or(0, |boxes| boxes.len() as u32 + 1));
            for (lo, hi) in boxes.iter().flatten() {
                out.f32s(&lo.to_array());
                out.f32s(&hi.to_array());
            }
        }
        out.0
    }

    fn read(from: &mut Reader) -> Result<Scenery, String> {
        let origin = origin_in(from)?;
        let shadows = from.u32()? != 0;
        let sun = Vec3::from_array(from.f32s()?);
        let terrain = Some(from.bytes()?).filter(|plane| !plane.is_empty()).map(|plane| Arc::new(plane.to_vec()));
        if terrain.as_ref().is_some_and(|plane| plane.len() != voxels()) {
            return Err("light grid: the ground isn't its size".into());
        }
        let lights = from.list()?;
        let mut prims = Vec::new();
        for _ in 0..from.u32()? {
            let kind = *KINDS.get(from.u32()? as usize).ok_or("light grid: no such shape")?;
            let size = Vec3::from_array(from.f32s()?);
            let rot = from.f32s()?;
            let pos = Vec3::from_array(from.f32s()?);
            let transparency = from.f32()?;
            let boxes = match from.u32()? {
                0 => None,
                more => Some((1..more).map(|_| Ok((Vec3::from_array(from.f32s()?), Vec3::from_array(from.f32s()?)))).collect::<Result<_, String>>()?),
            };
            prims.push((Prim { kind, size, rot, pos, transparency }, boxes));
        }
        Ok(Scenery { origin, prims, terrain, shadows, sun, lights })
    }

    /// The worker's build, with what the page knows already put back.
    fn read_build(&self, from: &mut Reader) -> Result<GridBuild, String> {
        let n = voxels();
        let mut plane = |n: usize| Ok::<_, String>(Some(from.bytes()?).filter(|plane| plane.len() == n).ok_or("light grid: not its size")?.to_vec());
        let data = plane(2 * n)?;
        let planes = [plane(n)?, plane(n)?, plane(n)?];
        let (sky_leave, sun_leave) = (plane(n)?, plane(n)?);
        let (locals, local) = lamps_in(from, self.origin, &self.lights)?;
        let mut prims: super::PrimTable = Default::default();
        for p in &self.prims {
            prims.entry(prim_key(p)).or_insert((0, prim_chunks(self.origin, &p.0))).0 += 1;
        }
        let state = GridState {
            origin: self.origin,
            shadows: self.shadows,
            sun: self.sun.to_array().map(f32::to_bits),
            terrain: self.terrain.clone(),
            prims,
            sky_leave,
            sun_leave,
            data: data.clone(),
            scratch_occ: None,
            scratch_changed: Vec::new(),
        };
        Ok(GridBuild {
            grid: LightGrid { origin: self.origin, data, local },
            patches: Vec::new(),
            occ: Arc::new(Occupancy { origin: self.origin, planes }),
            locals,
            state,
            incremental: false,
            changed: None,
        })
    }
}

fn voxels() -> usize {
    dims().iter().product()
}

fn origin_out(out: &mut Writer, origin: [i32; 3]) {
    origin.iter().for_each(|v| out.u32(*v as u32));
}

fn origin_in(from: &mut Reader) -> Result<[i32; 3], String> {
    Ok([from.u32()? as i32, from.u32()? as i32, from.u32()? as i32])
}

fn box_out(out: &mut Writer, (lo, hi): ([usize; 3], [usize; 3])) {
    lo.iter().chain(&hi).for_each(|v| out.u32(*v as u32));
}

fn box_in(from: &mut Reader) -> Result<([usize; 3], [usize; 3]), String> {
    let mut corner = || Ok::<_, String>([from.u32()? as usize, from.u32()? as usize, from.u32()? as usize]);
    let (lo, hi) = (corner()?, corner()?);
    let inside = (0..3).all(|k| lo[k] <= hi[k] && hi[k] < dims()[k]);
    inside.then_some((lo, hi)).ok_or_else(|| "light grid: a lamp outside it".into())
}

fn volume((lo, hi): ([usize; 3], [usize; 3])) -> usize {
    (0..3).map(|k| hi[k] - lo[k] + 1).product()
}

/// The lamps' channel, each lamp's own field once, and the sum of them all where any reaches.
fn lamps_out(out: &mut Writer, locals: &LocalLights, channel: &[u8]) {
    out.bytes(channel);
    let mut fields: Vec<([u32; 24], &Kept)> = Vec::new();
    let which: Vec<u32> = locals
        .lights
        .iter()
        .zip(&locals.kept)
        .map(|(light, kept)| {
            let Some(kept) = kept else { return u32::MAX };
            let key = geometry_key(light);
            let at = fields.iter().position(|field| field.0 == key).unwrap_or_else(|| {
                fields.push((key, kept));
                fields.len() - 1
            });
            at as u32
        })
        .collect();
    out.list(&which);
    out.u32(fields.len() as u32);
    for (_, kept) in &fields {
        box_out(out, kept.bx);
        out.list(&kept.field);
    }
    let Some(reach) = fields.iter().fold(None, |all, (_, kept)| Some(union(all, kept.bx))) else { return };
    let [nx, _, nz] = dims();
    let (lo, hi) = reach;
    let mut sum: Vec<Vec3> = Vec::with_capacity(volume(reach));
    for y in lo[1]..=hi[1] {
        for z in lo[2]..=hi[2] {
            let row = (y * nz + z) * nx;
            sum.extend_from_slice(&locals.raw[row + lo[0]..=row + hi[0]]);
        }
    }
    out.list(&sum);
}

fn lamps_in(from: &mut Reader, origin: [i32; 3], lights: &[LightRaw]) -> Result<(LocalLights, Vec<u8>), String> {
    let wrong = || "light grid: not these lamps".to_string();
    let channel = from.bytes()?.to_vec();
    let which: Vec<u32> = from.list()?;
    if channel.len() != 4 * super::channel_dims(dims(), lights).iter().product::<usize>() || which.len() != lights.len() {
        return Err(wrong());
    }
    let mut fields = Vec::new();
    for _ in 0..from.u32()? {
        let bx = box_in(from)?;
        let field: Vec<f32> = from.list()?;
        if field.len() != volume(bx) {
            return Err(wrong());
        }
        fields.push(Kept { bx, field: Arc::new(field) });
    }
    let kept = which.iter().map(|at| if *at == u32::MAX { Ok(None) } else { fields.get(*at as usize).cloned().map(Some).ok_or_else(wrong) });
    let kept = kept.collect::<Result<Vec<_>, _>>()?;
    let mut raw = Vec::new();
    if let Some(reach) = fields.iter().fold(None, |all, kept| Some(union(all, kept.bx))) {
        let sum: Vec<Vec3> = from.list()?;
        if sum.len() != volume(reach) {
            return Err(wrong());
        }
        raw = vec![Vec3::ZERO; voxels()];
        let [nx, _, nz] = dims();
        let (lo, hi) = reach;
        let mut rows = sum.chunks_exact(hi[0] - lo[0] + 1);
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                let at = (y * nz + z) * nx + lo[0];
                if let Some(row) = rows.next() {
                    raw[at..at + row.len()].copy_from_slice(row);
                }
            }
        }
    }
    Ok((LocalLights { origin, dims: dims(), raw, lights: lights.to_vec(), kept, filter_scratch: Default::default() }, channel))
}

/// A decode worker's part of [`build`].
pub(crate) fn offloaded(request: &[u8]) -> Result<Vec<u8>, String> {
    let build = Scenery::read(&mut Reader::new(request))?.build();
    let mut out = Writer::default();
    out.bytes(&build.grid.data);
    for plane in build.occ.planes.iter().chain([&build.state.sky_leave, &build.state.sun_leave]) {
        out.bytes(plane);
    }
    lamps_out(&mut out, &build.locals, &build.grid.local);
    Ok(out.0)
}

fn lamps_request(occ: &Occupancy, lights: &[LightRaw]) -> Vec<u8> {
    let mut out = Writer::default();
    origin_out(&mut out, occ.origin);
    occ.planes.iter().for_each(|plane| out.bytes(plane));
    out.list(lights);
    out.0
}

/// A decode worker's part of [`lamps`].
pub(crate) fn lamps_offloaded(request: &[u8]) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let origin = origin_in(&mut from)?;
    let planes = [from.bytes()?.to_vec(), from.bytes()?.to_vec(), from.bytes()?.to_vec()];
    if planes.iter().any(|plane| plane.len() != voxels()) {
        return Err("light grid: not its size".into());
    }
    let (locals, channel) = LocalLights::build(&Occupancy { origin, planes }, &from.list::<LightRaw>()?);
    let mut out = Writer::default();
    lamps_out(&mut out, &locals, &channel);
    Ok(out.0)
}

/// Runs `kind` on a decode worker, else `here`. Also the seconds this thread worked for it.
#[cfg(target_arch = "wasm32")]
async fn run<T>(kind: u32, request: impl FnOnce() -> Vec<u8>, read: impl FnOnce(&mut Reader) -> Result<T, String>, here: impl FnOnce() -> T) -> (T, f32) {
    use roblox_editor_core::{offload::Outcome, time::Instant};
    let began = Instant::now();
    let request = request();
    let asked = began.elapsed();
    let answer = roblox_editor_core::offload::run(kind, &request, 0).await;
    let began = Instant::now();
    let made = match answer {
        Outcome::Done(answer) => read(&mut Reader::new(&answer)).ok(),
        _ => None,
    };
    let made = made.unwrap_or_else(here);
    (made, (asked + began.elapsed()).as_secs_f32())
}

/// [`build_grid`] from nothing, on a decode worker; here if there is none.
#[cfg(target_arch = "wasm32")]
pub async fn build(scenery: Scenery) -> (GridBuild, f32) {
    let kind = roblox_editor_core::offload::kind::LIGHT_GRID;
    run(kind, || scenery.write(), |from| scenery.read_build(from), || scenery.build()).await
}

/// [`LocalLights::build`] on a decode worker; here if there is none.
#[cfg(target_arch = "wasm32")]
pub async fn lamps(occ: Arc<Occupancy>, lights: Vec<LightRaw>) -> ((LocalLights, Vec<u8>), f32) {
    let kind = roblox_editor_core::offload::kind::GRID_LAMPS;
    run(kind, || lamps_request(&occ, &lights), |from| lamps_in(from, occ.origin, &lights), || LocalLights::build(&occ, &lights)).await
}

#[test]
fn a_worker_builds_the_same_grid() {
    let still = roblox_editor_core::math::Xform { pos: Vec3::new(40.0, 20.0, 40.0), rot: glam::Mat3::from_rotation_y(0.4) };
    let lamp = |x: f32, range: f32, kind: f32| {
        let mut light: LightRaw = bytemuck::Zeroable::zeroed();
        light.pos_range = [x, 30.0, 44.0, range];
        light.color = [1.0, 0.5, 0.2, kind];
        light.dir = [0.0, -1.0, 0.0, 0.5];
        light.extra[2] = 1.0;
        light
    };
    let mut scenery = Scenery {
        origin: [0, 0, 0],
        prims: vec![
            (Prim::new(Kind::Block, Vec3::new(60.0, 4.0, 60.0), &still, 0.0), None),
            (Prim::new(Kind::Mesh, Vec3::splat(20.0), &still, 0.2), Some(vec![(Vec3::splat(-9.0), Vec3::splat(3.0))])),
        ],
        terrain: Some(Arc::new((0..voxels()).map(|i| (i % 97 == 0) as u8 * 200).collect())),
        shadows: true,
        sun: Vec3::new(0.3, 0.8, 0.2).normalize(),
        lights: vec![lamp(40.0, 30.0, 0.0), lamp(41.0, 20.0, 1.0), lamp(40.0, 30.0, 0.0), lamp(-9000.0, 9.0, 0.0)],
    };
    let answer = offloaded(&scenery.write()).unwrap();
    let from = |bytes: &[u8]| scenery.read_build(&mut Reader::new(bytes));
    assert!(from(&answer[..answer.len() - 1]).is_err());
    let (there, here) = (from(&answer).unwrap(), scenery.build());
    let same = |a: &GridBuild, b: &GridBuild| {
        assert!(a.grid.data == b.grid.data && a.grid.local == b.grid.local && a.occ.planes == b.occ.planes);
        assert!(a.state.sky_leave == b.state.sky_leave && a.state.sun_leave == b.state.sun_leave && a.state.prims == b.state.prims);
        assert!(a.locals.raw == b.locals.raw);
    };
    same(&there, &here);
    let (_, channel) = lamps_in(&mut Reader::new(&lamps_offloaded(&lamps_request(&here.occ, &scenery.lights)).unwrap()), scenery.origin, &scenery.lights).unwrap();
    assert!(channel == here.grid.local);
    // The next change is worked out on the worker's grid as on one built here.
    scenery.prims.pop();
    let next = |kept: GridBuild| build_grid(scenery.origin, &scenery.prims, scenery.terrain.clone(), true, scenery.sun, &scenery.lights, Some((kept.state, kept.occ, kept.locals)));
    let (a, b) = (next(there), next(here));
    assert!(a.incremental && a.patches.len() == b.patches.len() && a.changed == b.changed);
    same(&a, &b);
}
