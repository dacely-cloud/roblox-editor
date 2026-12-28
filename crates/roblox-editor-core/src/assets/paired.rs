//! Lossless wire form for generated 2.00 files with repeating triangle
//! pairs. Only the creator can publish the compact form. Every ordinary
//! asset lookup and every installed viewer asset has standard file bytes.
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Generated(Storage);

#[derive(Clone)]
enum Storage {
    File(Arc<Vec<u8>>),
    Shared(Arc<Mutex<Payload>>),
}

#[derive(Clone)]
pub enum Payload {
    File(Arc<Vec<u8>>),
    Pairs(Arc<Vec<u8>>),
}

impl Generated {
    pub fn file(bytes: Arc<Vec<u8>>) -> Self {
        Self(Storage::File(bytes))
    }

    pub fn pairs(bytes: Vec<u8>) -> Option<Self> {
        Surface::read(&bytes)?;
        Some(Self(Storage::Shared(Arc::new(Mutex::new(Payload::Pairs(Arc::new(bytes)))))))
    }

    pub fn payload(&self) -> Payload {
        match &self.0 {
            Storage::File(v) => Payload::File(Arc::clone(v)),
            Storage::Shared(lock) => lock.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    // A local reader and the next publication share a single representation.
    // The first direct read replaces the packed source, including its copy in
    // the sender's retirement table. No registry lock is held while expanding.
    pub fn canonical(self) -> Option<Arc<Vec<u8>>> {
        match self.0 {
            Storage::File(bytes) => Some(bytes),
            Storage::Shared(lock) => {
                let mut body = lock.lock().unwrap_or_else(|e| e.into_inner());
                match &*body {
                    Payload::File(bytes) => Some(Arc::clone(bytes)),
                    Payload::Pairs(pairs) => {
                        let bytes = Arc::new(expand(pairs)?);
                        *body = Payload::File(Arc::clone(&bytes));
                        Some(bytes)
                    }
                }
            }
        }
    }
}

// Two bits per second-triangle corner, then the four UVs. A row is
// four XYZ positions, normals and packed colors in first-use order.
const UV: usize = 2 * size_of::<f32>();
const VECTOR: usize = 3 * size_of::<f32>();
const VALUE: usize = VECTOR * 2 + 4;
pub const HEAD: usize = 1 + 4 * UV;
pub const ROW: usize = 4 * VALUE;
const HEADER: &[u8] = b"version 2.00\n\x0c\x00\x28\x0c";
const START: usize = HEADER.len() + 2 * size_of::<u32>();
const VERTEX: usize = 40;
const PAIR: usize = 6 * VERTEX;
const RECORD: usize = PAIR + 6 * size_of::<u32>();

struct Surface {
    second: [usize; 3],
    corners: [[u8; VERTEX]; 4],
}

impl Surface {
    fn head(data: &[u8]) -> Option<(Self, &[u8])> {
        let (head, tail) = data.split_at_checked(HEAD)?;
        let bits = head[0];
        let [i, j, k] = [bits & 3, bits >> 2 & 3, bits >> 4].map(usize::from);
        if i == j || i == k || j == k || i.max(j).max(k) != 3 {
            return None;
        }
        let mut corners = [[0; VERTEX]; 4];
        for (v, u) in corners.iter_mut().zip(head[1..].as_chunks::<UV>().0) {
            v[2 * VECTOR..2 * VECTOR + UV].copy_from_slice(u);
        }
        Some((Self { second: [i, j, k], corners }, tail))
    }

    fn read(bytes: &[u8]) -> Option<(Self, &[[u8; ROW]])> {
        let (layout, data) = Self::head(bytes)?;
        let (rows, tail) = data.as_chunks::<ROW>();
        if rows.is_empty() || !tail.is_empty() {
            return None;
        }
        Some((layout, rows))
    }

    #[inline]
    fn fill(&mut self, row: &[u8; ROW]) {
        for (corner, value) in self.corners.iter_mut().zip(row.as_chunks::<VALUE>().0) {
            corner[..2 * VECTOR].copy_from_slice(&value[..2 * VECTOR]);
            corner[VERTEX - 4..].copy_from_slice(&value[2 * VECTOR..]);
        }
    }
}

pub fn expand(bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut surface, rows) = Surface::read(bytes)?;
    let count = u32::try_from(rows.len().checked_mul(6)?).ok()?;
    let length = START.checked_add(rows.len().checked_mul(RECORD)?)?;
    let mut out = Vec::new();
    out.try_reserve_exact(length).ok()?;
    out.extend_from_slice(HEADER);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(count / 3).to_le_bytes());
    let [i,j,k] = surface.second;
    for row in rows {
        surface.fill(row);
        out.extend_from_slice(surface.corners[..3].as_flattened());
        out.extend_from_slice(&surface.corners[i]);
        out.extend_from_slice(&surface.corners[j]);
        out.extend_from_slice(&surface.corners[k]);
    }
    for first in (0..count).step_by(6) {
        let indices: [[u8; 4]; 6] = std::array::from_fn(|i| (first + i as u32).to_le_bytes());
        out.extend_from_slice(indices.as_flattened());
    }
    Some(out)
}

// As for a raw file delta, the first row is an anchor. A bitmap
// selects complete replacement rows among all subsequent pairs.
pub fn patch(data: &[u8], prior: &[u8]) -> Option<Vec<u8>> {
    let (mut surface, data) = Surface::head(data)?;
    let counts = prior.strip_prefix(HEADER)?.first_chunk::<8>()?;
    let vertices = u32::from_le_bytes(counts[..4].try_into().ok()?);
    let faces = u32::from_le_bytes(counts[4..].try_into().ok()?);
    if vertices == 0 || vertices % 6 != 0 || vertices / 3 != faces {
        return None;
    }
    let rows = (vertices / 6) as usize;
    if prior.len() != START.checked_add(rows.checked_mul(RECORD)?)? {
        return None;
    }
    let n = rows - 1;
    let bits = u8::BITS as usize;
    let (mask, mut values) = data.split_at_checked(n.div_ceil(bits))?;
    if n % bits != 0 && mask.last()? >> (n % bits) != 0 {
        return None;
    }
    let mut out = prior.to_vec();
    let cells = out[START + PAIR..START + rows * PAIR].as_chunks_mut::<PAIR>().0;
    for (group, &byte) in mask.iter().enumerate() {
        let mut rest = byte;
        while rest != 0 {
            let at = group * bits + rest.trailing_zeros() as usize;
            surface.fill(values.split_off(..ROW)?.try_into().ok()?);
            let now = cells.get_mut(at)?.as_chunks_mut::<VERTEX>().0;
            now[..3].copy_from_slice(&surface.corners[..3]);
            for (target, i) in now[3..].iter_mut().zip(surface.second) {
                *target = surface.corners[i];
            }
            rest &= rest - 1;
        }
    }
    values.is_empty().then_some(out)
}

// The stored source may already have been read locally. Any ordinary
// file delta must agree at least on these first position and normal
// bytes. Reject unrelated files before requesting either expansion.
pub fn same_anchor(compact: &[u8], file: &[u8]) -> bool {
    let Some((_, rows)) = Surface::read(compact) else {
        return false;
    };
    if rows.len().checked_mul(RECORD).and_then(|n| START.checked_add(n)) != Some(file.len()) {
        return false;
    }
    file.starts_with(HEADER) && file[START..START + 2 * VECTOR] == rows[0][..2 * VECTOR]
}
