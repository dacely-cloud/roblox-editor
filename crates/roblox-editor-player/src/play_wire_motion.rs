//! What moves, on the line between a host and its guest.
use super::*;
use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
use rustc_hash::FxHashMap;

/// An update on the line. What the solver moves is most of a busy place's
/// stream (605 parts a step on 40 cars were 98 % of it), and the parts of an
/// assembly share their velocity and spin to the bit. So these three lists go
/// as bytes beside the rest: each part's id once, each value once. The other
/// end has the same lists in the same order (`decode_update`).
#[derive(Serialize, Deserialize)]
struct Packed<U> {
    update: U,
    /// Where in `changes` the moves were: runs of (others before it, moves).
    runs: Vec<(u32, u32)>,
    ids: Vec<Ref>,
    #[serde(with = "bytes")]
    moves: Vec<u8>,
    #[serde(with = "bytes")]
    velocities: Vec<u8>,
    #[serde(with = "bytes")]
    spins: Vec<u8>,
}

mod bytes {
    use serde::{de, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct V;
        impl de::Visitor<'_> for V {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
        }
        d.deserialize_bytes(V)
    }
}

/// The ids of an update's moving parts, each once.
#[derive(Default)]
struct Ids {
    list: Vec<Ref>,
    at: FxHashMap<Ref, u32>,
}

impl Ids {
    fn put(&mut self, r: Ref, out: &mut Vec<u8>) {
        let at = *self.at.entry(r).or_insert_with(|| {
            self.list.push(r);
            self.list.len() as u32 - 1
        });
        put_number(at, out);
    }
}

fn put_number(mut n: u32, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_floats(v: &[f32], out: &mut Vec<u8>) {
    out.extend(v.iter().flat_map(|f| f.to_le_bytes()));
}

/// Values of parts: how many differ, those, then each part with its value's
/// number (0: none).
fn pack_values<const N: usize>(list: impl ExactSizeIterator<Item = (Ref, Option<[f32; N]>)>, ids: &mut Ids) -> Vec<u8> {
    let (mut values, mut rows) = (Vec::new(), Vec::with_capacity(list.len() * 4));
    let mut seen: FxHashMap<[u32; N], u32> = Default::default();
    for (r, value) in list {
        ids.put(r, &mut rows);
        let number = value.map_or(0, |v| {
            let next = seen.len() as u32 + 1;
            *seen.entry(v.map(f32::to_bits)).or_insert_with(|| {
                put_floats(&v, &mut values);
                next
            })
        });
        put_number(number, &mut rows);
    }
    let mut out = Vec::with_capacity(values.len() + rows.len() + 5);
    put_number(seen.len() as u32, &mut out);
    out.append(&mut values);
    out.append(&mut rows);
    out
}

struct Unpack<'a> {
    data: &'a [u8],
}

impl Unpack<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let (head, rest) = self.data.split_first_chunk().ok_or("Short Play motion")?;
        self.data = rest;
        Ok(*head)
    }

    fn number(&mut self) -> Result<u32, String> {
        let mut n = 0u32;
        for shift in (0..32).step_by(7) {
            let [b] = self.take()?;
            n |= u32::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err("Invalid Play motion number".into())
    }

    fn floats<const N: usize>(&mut self) -> Result<[f32; N], String> {
        let mut out = [0.0; N];
        for f in &mut out {
            *f = f32::from_le_bytes(self.take()?);
        }
        Ok(out)
    }

    fn id(&mut self, ids: &[Ref]) -> Result<Ref, String> {
        ids.get(self.number()? as usize).copied().ok_or_else(|| "Unknown Play motion part".into())
    }

    fn values<const N: usize>(mut self, ids: &[Ref]) -> Result<Vec<(Ref, Option<[f32; N]>)>, String> {
        if self.data.is_empty() {
            return Ok(Vec::new());
        }
        let count = self.number()? as usize;
        if count > self.data.len() / (4 * N) {
            return Err("Short Play motion".into());
        }
        let values = (0..count).map(|_| self.floats()).collect::<Result<Vec<[f32; N]>, _>>()?;
        let mut out = Vec::with_capacity(self.data.len() / 2);
        while !self.data.is_empty() {
            let id = self.id(ids)?;
            let value = match self.number()? as usize {
                0 => None,
                n => Some(*values.get(n - 1).ok_or("Unknown Play motion value")?),
            };
            out.push((id, value));
        }
        Ok(out)
    }
}

pub(in super::super) fn encode_update(mut update: Update) -> Result<Vec<u8>, String> {
    let mut ids = Ids::default();
    let mut moves = Vec::new();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut others = Vec::new();
    for change in std::mem::take(&mut update.changes) {
        let Change::Moved(r, cf) = change else {
            others.push(change);
            continue;
        };
        ids.put(r, &mut moves);
        let (p, m) = (cf.position, cf.orientation);
        put_floats(&[p.x, p.y, p.z, m.x.x, m.x.y, m.x.z, m.y.x, m.y.y, m.y.z, m.z.x, m.z.y, m.z.z], &mut moves);
        match runs.last_mut() {
            Some((at, n)) if *at as usize == others.len() => *n += 1,
            _ => runs.push((others.len() as u32, 1)),
        }
    }
    update.changes = others;
    let (mut velocities, mut spins) = (Vec::new(), Vec::new());
    if let Some(frame) = update.simulation.as_mut() {
        let (v, w) = frame.take_motion();
        if !v.is_empty() {
            velocities = pack_values(v.into_iter().map(|(r, v)| (r, v.map(|v| v.to_array()))), &mut ids);
        }
        if !w.is_empty() {
            let flat = |(w, c): (Vec3, Vec3)| [w.x, w.y, w.z, c.x, c.y, c.z];
            spins = pack_values(w.into_iter().map(|(r, w)| (r, w.map(flat))), &mut ids);
        }
    }
    encode(&Packed { update, runs, ids: ids.list, moves, velocities, spins })
}

pub(in super::super) fn decode_update(data: &[u8]) -> Result<Update, String> {
    let Packed { mut update, runs, ids, moves, velocities, spins } = decode::<Packed<Update>>(data)?;
    if !moves.is_empty() || !runs.is_empty() {
        let mut others = std::mem::take(&mut update.changes).into_iter();
        let mut moves = Unpack { data: &moves };
        let mut out = Vec::with_capacity(others.len() + moves.data.len() / 49);
        let mut before = 0;
        for (at, n) in runs {
            let between = at.checked_sub(before).ok_or("Invalid Play motion order")?;
            before = at;
            if between as usize > others.len() {
                return Err("Invalid Play motion order".into());
            }
            out.extend(others.by_ref().take(between as usize));
            for _ in 0..n {
                let id = moves.id(&ids)?;
                let [x, y, z, a, b, c, d, e, f, g, h, i] = moves.floats()?;
                let turn = Matrix3::new(Vector3::new(a, b, c), Vector3::new(d, e, f), Vector3::new(g, h, i));
                out.push(Change::Moved(id, CFrame::new(Vector3::new(x, y, z), turn)));
            }
        }
        if !moves.data.is_empty() {
            return Err("Invalid Play motion order".into());
        }
        out.extend(others);
        update.changes = out;
    }
    let velocities = Unpack { data: &velocities }.values::<3>(&ids)?;
    let spins = Unpack { data: &spins }.values::<6>(&ids)?;
    if !velocities.is_empty() || !spins.is_empty() {
        let frame = update.simulation.as_mut().ok_or("Play motion without its frame")?;
        frame.put_motion(
            velocities.into_iter().map(|(r, v)| (r, v.map(Vec3::from_array))).collect(),
            spins
                .into_iter()
                .map(|(r, w)| (r, w.map(|[a, b, c, d, e, f]| (Vec3::new(a, b, c), Vec3::new(d, e, f)))))
                .collect(),
        );
    }
    Ok(update)
}

#[cfg(test)]
pub(in super::super) mod tests {
    use super::*;

    pub(in super::super::super) fn update(changes: Vec<Change>, simulation: Option<Box<simulation::Frame>>) -> Update {
        Update {
            simulation,
            lifecycle: vec![],
            bodies: vec![],
            character: None,
            chat: vec![],
            sounds: vec![],
            kicked: None,
            ack: None,
            schemas: vec![],
            welcome: None,
            rtt: None,
            persistent_loaded: false,
            changes,
            clock: [0.0; 2],
            clocks: vec![],
            scripts: vec![],
            calls: vec![],
            streamed: vec![],
        }
    }

    fn place(n: f32) -> CFrame {
        let row = |k: f32| Vector3::new(n + k, -0.0, k / 3.0);
        CFrame::new(Vector3::new(n, f32::MIN_POSITIVE, 1e7 + n), Matrix3::new(row(0.1), row(0.2), row(0.3)))
    }

    /// The other end has every list as it was: its order, its bits, and what
    /// came to rest.
    #[test]
    fn an_update_arrives_as_it_was_sent() {
        let parts: Vec<Ref> = (0..300).map(|_| Ref::new()).collect();
        let write = |r: Ref| Change::Set(r, "Anchored".into(), Some(Variant::Bool(true)));
        let mut changes = vec![write(parts[0])];
        changes.extend(parts.iter().enumerate().map(|(i, r)| Change::Moved(*r, place(i as f32))));
        changes.extend([write(parts[1]), write(parts[2]), Change::Moved(parts[3], place(0.5))]);
        let speed = |i: usize| Vec3::new((i / 10) as f32, -0.0, 1.0 / 3.0);
        let mut frame = simulation::Frame::default();
        let still = Ref::new();
        let velocities: Vec<_> = parts.iter().enumerate().map(|(i, r)| (*r, Some(speed(i)))).chain([(still, None)]).collect();
        let spins: Vec<_> = parts.iter().enumerate().skip(7).map(|(i, r)| (*r, (i % 9 != 0).then(|| (speed(i), speed(i + 40))))).collect();
        frame.put_motion(velocities, spins);
        let sent = || Update { clock: [1.5, 2.5], clocks: vec![(still, [0.1, f64::MIN_POSITIVE])], ..update(vec![], None) };
        for (changes, frame) in [
            (changes, Some(Box::new(frame))),
            (vec![], None),
            (vec![write(parts[0])], None),
            (vec![Change::Moved(still, place(2.0))], Some(Box::default())),
        ] {
            let whole = Update { changes, simulation: frame, ..sent() };
            let plain = encode(&whole).unwrap();
            let packed = encode_update(whole).unwrap();
            let arrived = decode_update(&packed).unwrap();
            assert!(encode(&arrived).unwrap() == plain);
            if plain.len() > 10_000 {
                assert!(packed.len() * 2 < plain.len() + 300 * 18, "{} of {}", packed.len(), plain.len());
                for cut in [packed.len() / 3, packed.len() - 1] {
                    assert!(decode_update(&packed[..cut]).is_err());
                }
            }
        }
    }

    /// `cargo test … -- --ignored --nocapture`: what 20 walking players of 16
    /// parts are on the line, with and without their clocks.
    #[test]
    #[ignore = "a measurement"]
    fn size_of_twenty_players() {
        let players: Vec<Vec<Ref>> = (0..20).map(|_| (0..16).map(|_| Ref::new()).collect()).collect();
        for told in [false, true] {
            let mut spent = Vec::new();
            let mut size = 0;
            for step in 0..2000 {
                let changes = players.iter().flatten().map(|r| Change::Moved(*r, place(step as f32))).collect();
                let mut frame = simulation::Frame::default();
                let speed = |i: usize| Vec3::new(i as f32, step as f32, 0.0);
                let each = || players.iter().enumerate().flat_map(|(i, p)| p.iter().map(move |r| (i, *r)));
                frame.put_motion(
                    each().map(|(i, r)| (r, Some(speed(i)))).collect(),
                    each().map(|(i, r)| (r, Some((speed(i), speed(i + 40))))).collect(),
                );
                let at = f64::from(step) / 60.0;
                let clocks = players.iter().filter(|_| told).map(|p| (p[0], [at - 1.0 / 60.0, at])).collect();
                let whole = Update { clock: [at, at], clocks, ..update(changes, Some(Box::new(frame))) };
                let from = std::time::Instant::now();
                let sent = encode_update(whole).unwrap();
                spent.push(from.elapsed().as_secs_f64() * 1e6);
                size = std::hint::black_box(sent).len();
            }
            spent.sort_by(f64::total_cmp);
            println!("clocks {told}: {size} bytes a step, {:.1} us at the median, {:.1} at the 99th percentile", spent[1000], spent[1980]);
        }
    }

    #[test]
    fn motion_that_names_what_was_not_sent_is_refused() {
        let id = Ref::new();
        let bad = |runs, moves: &[u8], velocities: &[u8]| {
            let packed = Packed {
                update: update(vec![], Some(Box::default())),
                runs,
                ids: vec![id],
                moves: moves.to_vec(),
                velocities: velocities.to_vec(),
                spins: vec![],
            };
            decode_update(&encode(&packed).unwrap())
        };
        let mut one = vec![0];
        one.extend([0; 48]);
        assert_eq!(bad(vec![(0, 1)], &one, &[0, 0, 0]).unwrap().changes.len(), 1);
        assert!(bad(vec![(0, 2)], &one, &[]).is_err());
        assert!(bad(vec![], &one, &[]).is_err());
        assert!(bad(vec![(1, 1)], &one, &[]).is_err());
        assert!(bad(vec![(0, u32::MAX)], &[], &[]).is_err());
        one[0] = 1;
        assert!(bad(vec![(0, 1)], &one, &[]).is_err());
        assert!(bad(vec![], &[], &[0, 0, 1]).is_err());
        assert!(bad(vec![], &[], &[200, 1, 0]).is_err());
    }
}
