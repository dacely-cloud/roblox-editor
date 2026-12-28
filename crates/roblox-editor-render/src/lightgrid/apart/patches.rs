//! Deferred lamp changes use the same regions and the same summation order
//! as an update on the page. The worker only needs lamps that can reach a
//! filter input or a direction tile, and occupancy under their shadow boxes.
use super::{LightRaw, LocalLights, Occupancy, Reader, Writer, box_in, dims, origin_in, volume};
#[cfg(any(target_arch = "wasm32", test))]
use super::{box_out, geometry_key, origin_out};
#[cfg(any(target_arch = "wasm32", test))]
use crate::lightgrid::{DeferredLights, Kept, LocalPatch};
use crate::lightgrid::{casts_grid_shadow, light_box, union};
#[cfg(any(target_arch = "wasm32", test))]
use std::sync::Arc;

type Bounds = ([usize; 3], [usize; 3]);

fn shadows(origin: [i32; 3], lights: &[LightRaw]) -> Option<Bounds> {
    lights
        .iter()
        .filter(|l| casts_grid_shadow(l))
        .filter_map(|l| light_box(origin, l, dims()))
        .fold(None, |area, bx| Some(union(area, bx)))
}

fn rows((lo, hi): Bounds) -> impl Iterator<Item = std::ops::Range<usize>> {
    let [nx, _, nz] = dims();
    (lo[1]..=hi[1]).flat_map(move |y| {
        (lo[2]..=hi[2]).map(move |z| {
            let at = (y * nz + z) * nx;
            at + lo[0]..at + hi[0] + 1
        })
    })
}

/// Send each requested field back once. A change to a lamp's tint or
/// brightness alone never needs its field to cross the worker boundary.
#[cfg(any(target_arch = "wasm32", test))]
struct Request {
    bytes: Vec<u8>,
    fresh: Vec<([u32; 24], Bounds)>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl Request {
    fn new(occ: &Occupancy, lights: &[LightRaw], work: &DeferredLights) -> Self {
        let mut out = Writer::default();
        origin_out(&mut out, occ.origin);
        out.u32(work.directions as u32);
        out.u32(work.regions.len() as u32);
        let mut filter = Vec::with_capacity(work.regions.len());
        for &(lo, hi) in &work.regions {
            box_out(&mut out, (lo, hi));
            // Also contains both neighbours of every half-size direction sample.
            filter.push(crate::lightgrid::grow(lo, hi, dims()));
        }
        let mut lamps = Vec::new();
        let mut fresh = Vec::new();
        let mut asked = std::collections::HashSet::new();
        let mut indices = Vec::new();
        for light in lights {
            let Some((a, b)) = light_box(occ.origin, light, dims()) else {
                continue;
            };
            if !filter
                .iter()
                .any(|(lo, hi)| (0..3).all(|k| a[k] <= hi[k] && b[k] >= lo[k]))
            {
                continue;
            }
            let key = geometry_key(light);
            if !work.old.contains_key(&key) && asked.insert(key) {
                indices.push(lamps.len() as u32);
                fresh.push((key, (a, b)));
            }
            lamps.push(*light);
        }
        out.list(&lamps);
        out.list(&indices);
        // Only a shadow sweep reads occupancy, and only inside the lamp's box.
        if let Some(area) = shadows(occ.origin, &lamps) {
            let n = volume(area);
            out.0.reserve(3 * (4 + n));
            for plane in &occ.planes {
                out.u32(n as u32);
                for row in rows(area) {
                    out.0.extend_from_slice(&plane[row]);
                }
            }
        }
        Self {
            bytes: out.0,
            fresh,
        }
    }

    fn read(
        &self,
        from: &mut Reader,
        locals: &LocalLights,
        work: &mut DeferredLights,
    ) -> Result<Vec<LocalPatch>, String> {
        let mut fields = Vec::with_capacity(self.fresh.len());
        for &(key, bx) in &self.fresh {
            let weights: Vec<f32> = from.list()?;
            if weights.len() != volume(bx) {
                return Err("light grid: wrong updated field length".into());
            }
            fields.push((
                key,
                Kept {
                    bx,
                    field: Arc::new(weights),
                },
            ));
        }
        let mut patches = Vec::with_capacity(work.regions.len());
        let mut patch = |lo, hi| {
            let data = from.bytes()?;
            if data.len() != volume((lo, hi)) * 4 {
                return Err("light grid: wrong patch length".to_string());
            }
            patches.push(LocalPatch {
                lo,
                hi,
                data: data.to_vec(),
            });
            Ok(())
        };
        // Derive all destinations on the page, including the duplicated
        // boundary layers. The reply supplies only the texels.
        for &(lo, hi) in &work.regions {
            patch(lo, hi)?;
            if work.directions {
                for (a, b, _) in locals.direction_tiles(lo, hi) {
                    patch(a, b)?;
                }
            }
        }
        if from.left() != 0 {
            return Err("light grid: unexpected data after patches".into());
        }
        work.old.extend(fields);
        Ok(patches)
    }
}

/// Compute a self-contained job. No assumption about which worker answers
/// or what light, place or player it previously handled.
pub(super) fn offloaded(request: &[u8]) -> Result<Vec<u8>, String> {
    let mut from = Reader::new(request);
    let origin = origin_in(&mut from)?;
    let directions = from.u32()? != 0;
    let mut regions = Vec::new();
    for _ in 0..from.u32()? {
        regions.push(box_in(&mut from)?);
    }
    let lights = from.list::<LightRaw>()?;
    let fresh = from.list::<u32>()?;
    let mut occ = Occupancy {
        origin,
        planes: Default::default(),
    };
    if let Some(area) = shadows(origin, &lights) {
        let width = area.1[0] - area.0[0] + 1;
        for plane in &mut occ.planes {
            let bytes = from.bytes()?;
            if bytes.len() != volume(area) {
                return Err("light grid: wrong shadow volume".into());
            }
            plane.resize(super::voxels(), 0);
            for (row, pixels) in rows(area).zip(bytes.chunks_exact(width)) {
                plane[row].copy_from_slice(pixels);
            }
        }
    }
    if from.left() != 0 {
        return Err("light grid: unexpected data after lamp inputs".into());
    }
    let kept = LocalLights::keep(&occ, &lights, dims(), &Default::default());
    let mut out = Writer::default();
    for i in fresh {
        let Some(Some(k)) = kept.get(i as usize) else {
            return Err("light grid: absent requested field".into());
        };
        out.list(&k.field);
    }
    let mut locals = LocalLights {
        origin,
        dims: dims(),
        lights,
        kept,
        filter_scratch: Default::default(),
    };
    for p in locals.relight(&regions, directions) {
        out.bytes(&p.data);
    }
    Ok(out.0)
}

/// Update the existing grid on a decode worker. On refusal or malformed
/// data finish precisely the same change locally. Returns time on this thread.
#[cfg(target_arch = "wasm32")]
pub async fn lamps(
    occ: &Occupancy,
    locals: &mut LocalLights,
    lights: Vec<LightRaw>,
    mut work: DeferredLights,
) -> (Vec<LocalPatch>, f32) {
    use roblox_editor_core::{
        offload::{self, Outcome},
        time::Instant,
    };
    let started = Instant::now();
    let request = Request::new(occ, &lights, &work);
    let prepared = started.elapsed();
    let answer = offload::run(offload::kind::GRID_LAMPS, &request.bytes, 0).await;
    let started = Instant::now();
    let patches = match answer {
        Outcome::Done(bytes) => request
            .read(&mut Reader::new(&bytes), locals, &mut work)
            .ok(),
        _ => None,
    };
    let patches = if let Some(patches) = patches {
        locals.replace_lights(occ, lights, &work);
        patches
    } else {
        locals.finish_update(occ, lights, work)
    };
    (patches, (prepared + started.elapsed()).as_secs_f32())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lightgrid::{REALISTIC_GRID, local_dims};

    fn lamp(x: f32, y: f32, range: f32, kind: f32) -> LightRaw {
        let mut light: LightRaw = bytemuck::Zeroable::zeroed();
        light.pos_range = [x, y, 44., range];
        light.color = [1., 0.5, 0.2, kind];
        light.dir = [0., -1., 0., 0.45];
        light.extra[2] = 1.;
        light.extra[3] = REALISTIC_GRID;
        light.surface_u = [1., 0., 0., 6.];
        light.surface_v = [0., 0., 1., 3.];
        light
    }

    fn exchange(
        occ: &Occupancy,
        current: &mut LocalLights,
        lamps: &[LightRaw],
        applied: &mut [u8],
    ) {
        let mut work = current
            .update_here(occ, lamps, 0)
            .err()
            .expect("should defer");
        let request = Request::new(occ, lamps, &work);
        assert!(request.bytes.len() < super::super::voxels());
        let answer = offloaded(&request.bytes).unwrap();
        assert!(answer.len() < applied.len() / 8);
        assert!(offloaded(&request.bytes[..request.bytes.len() - 1]).is_err());
        let read = |bytes: &[u8], work: &mut DeferredLights| {
            request.read(&mut Reader::new(bytes), current, work)
        };
        let n = work.old.len();
        assert!(read(&answer[..answer.len() - 1], &mut work).is_err());
        let mut extra = answer.clone();
        extra.push(1);
        assert!(read(&extra, &mut work).is_err());
        assert_eq!(
            work.old.len(),
            n,
            "invalid replies must leave the local fallback intact"
        );
        let patches = read(&answer, &mut work).unwrap();
        let old = current.lights.clone();
        let (mut local, _) = LocalLights::build(occ, &old);
        let expected = local.update(occ, lamps, usize::MAX).unwrap();
        assert_eq!(patches.len(), expected.len());
        for (p, e) in patches.iter().zip(&expected) {
            assert_eq!((p.lo, p.hi), (e.lo, e.hi));
            assert!(p.data == e.data, "mismatch in {:?}..{:?}", p.lo, p.hi);
            current.write(applied, p.lo, p.hi, &p.data);
        }
        for light in lamps {
            if light_box(occ.origin, light, dims()).is_some() {
                assert!(work.old.contains_key(&geometry_key(light)));
            }
        }
        current.replace_lights(occ, lamps.to_vec(), &work);
        let (_, full) = LocalLights::build(occ, lamps);
        assert!(applied[..full.len()] == full);
        assert!(applied[full.len()..].iter().all(|b| *b == 0));
    }

    #[test]
    fn lamp_patches_reproduce_full_builds_across_changes_and_malformed_replies() {
        let mut occ = Occupancy::new([-2, -1, 4]);
        for plane in &mut occ.planes {
            for i in (65..plane.len()).step_by(17) {
                plane[i] = 123;
            }
        }
        let mut a = lamp(60., 28., 24., 0.);
        let mut b = lamp(72., 39., 20., 2.);
        let c = lamp(740., 112., 18., 1.);
        let edge = lamp(-7., 0., 23., 0.);
        let far = lamp(-1024., 32., 8., 0.);
        let (mut current, mut image) = LocalLights::build(&occ, &[a, b, a, c, far]);
        image.resize(local_dims(dims()).iter().product::<usize>() * 4, 0);
        let first = current.kept[0].as_ref().unwrap().field.clone();
        a.color[0] *= 0.25;
        exchange(&occ, &mut current, &[a, b, a, c, far], &mut image);
        assert!(Arc::ptr_eq(
            &first,
            &current.kept[0].as_ref().unwrap().field
        ));
        b.pos_range[1] += 12.;
        exchange(&occ, &mut current, &[a, b, b, c, far, edge], &mut image);
        a.extra[2] = 0.;
        a.extra[3] = -1.;
        exchange(&occ, &mut current, &[a], &mut image);
        a.color[2] = 0.1;
        exchange(&occ, &mut current, &[a], &mut image);
        exchange(&occ, &mut current, &[], &mut image);
        exchange(&occ, &mut current, &[c, edge], &mut image);
        let patches = current.update(&occ, &[edge], usize::MAX).unwrap();
        for p in patches {
            current.write(&mut image, p.lo, p.hi, &p.data);
        }
        assert!(image == LocalLights::build(&occ, &[edge]).1);
    }
}
