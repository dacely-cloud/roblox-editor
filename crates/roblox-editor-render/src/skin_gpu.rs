//! GPU skinning: a compute pass that writes a skinned part's deformed
//! positions and normals into that part's own vertex buffer.
//!
//! - Per skinned mesh (content id), once: a storage buffer of its vertices
//!   (rest position, its tangent's four snorm bytes in the position's w,
//!   and normal in the renderer's unit box, four weights and four bone
//!   indices), 64 bytes each, and the index by which its corners share them
//!   (`Share`): corners alike in every bit are posed and held once.
//! - Per skinned part: its mesh slot (a copy of the mesh made with STORAGE
//!   usage, uvs and vertex colours written once), a palette buffer (3 × vec4
//!   per bone: rows of current × bind⁻¹ in part space) and its parameters.
//! - Per frame the CPU only computes the palette (skin.rs `matrices`) and
//!   writes it (48 bytes a bone). The palettes and parameters of all parts
//!   lie in one buffer (`Arena`), written once a frame: two small writes a
//!   part were 38% of the drawing thread's instructions in a city with some
//!   thirty skinned parts. The dispatch rewrites words 0..6 and 16
//!   of each 68-byte vertex (shader `Vertex`: pos, normal, tangent) and
//!   leaves uv, projection and colour alone.
//!
//! A part whose bones are all at rest draws the shared mesh and costs
//! nothing here.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Vec3;
use egui_wgpu::wgpu;
use wgpu::util::DeviceExt;

use roblox_editor_core::math::Xform;

const SHADER: &str = r#"
struct Params {
    to_part: vec4<f32>,
    from_part: vec4<f32>,
    extent: vec4<f32>,
    // x: vertices, y: bones
    counts: vec4<u32>,
    // the world origin in part space (studs)
    origin: vec4<f32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> palette: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> dst: array<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= params.counts.x) {
        return;
    }
    let pp = src[i * 4u].xyz * params.to_part.xyz;
    let n_raw = src[i * 4u + 1u].xyz * params.from_part.xyz;
    let n = select(vec3<f32>(0.0), normalize(n_raw), dot(n_raw, n_raw) > 0.0);
    let w = src[i * 4u + 2u];
    let ids = bitcast<vec4<u32>>(src[i * 4u + 3u]);
    let rest_t = bitcast<u32>(src[i * 4u].w);
    let t4 = unpack4x8snorm(rest_t);
    let tp = t4.xyz * params.to_part.xyz;
    var q = vec3<f32>(0.0);
    var m = vec3<f32>(0.0);
    var mt = vec3<f32>(0.0);
    var total = 0.0;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let wk = w[k];
        let b = ids[k];
        if (wk > 0.0 && b < params.counts.y) {
            let r0 = palette[b * 3u];
            let r1 = palette[b * 3u + 1u];
            let r2 = palette[b * 3u + 2u];
            q = q + vec3<f32>(dot(r0.xyz, pp) + r0.w, dot(r1.xyz, pp) + r1.w, dot(r2.xyz, pp) + r2.w) * wk;
            m = m + vec3<f32>(dot(r0.xyz, n), dot(r1.xyz, n), dot(r2.xyz, n)) * wk;
            mt = mt + vec3<f32>(dot(r0.xyz, tp), dot(r1.xyz, tp), dot(r2.xyz, tp)) * wk;
            total = total + wk;
        }
    }
    // Weight short of 1 pulls toward the world origin (Studio blends in world space).
    // (u8 weights: a real shortfall is ≥ 1/255; below 1e-4 it is rounding.)
    let short = 1.0 - total;
    if (abs(short) > 1e-4) {
        q = q + params.origin.xyz * short;
    }
    let p = q * params.from_part.xyz;
    var nn = vec3<f32>(0.0);
    if (dot(m, m) > 0.0) {
        nn = normalize(m) * params.to_part.xyz;
    }
    // The tangent turns with the bones (unit box → part, rotated, back),
    // keeping its handedness; none stays none.
    var tt = 0u;
    let tb = mt * params.from_part.xyz;
    if (t4.w != 0.0 && dot(tb, tb) > 0.0) {
        tt = pack4x8snorm(vec4<f32>(normalize(tb), t4.w));
    }
    let o = i * 17u;
    dst[o] = bitcast<u32>(p.x);
    dst[o + 1u] = bitcast<u32>(p.y);
    dst[o + 2u] = bitcast<u32>(p.z);
    dst[o + 3u] = bitcast<u32>(nn.x);
    dst[o + 4u] = bitcast<u32>(nn.y);
    dst[o + 5u] = bitcast<u32>(nn.z);
    dst[o + 16u] = tt;
}
"#;

/// Which corners of a skinned mesh are one vertex.
pub struct Share {
    /// The first corner of every vertex.
    pub firsts: Vec<u32>,
    /// Every corner's vertex, for all the parts that show this mesh.
    pub index: Arc<[u32]>,
    pub ibuf: wgpu::Buffer,
}

/// The first corner of every vertex and every corner's vertex, where `row`
/// says all that a corner is. Only corners of one mesh vertex are compared,
/// so this looks nothing up. None when it saves less than a quarter.
fn shared<R: PartialEq>(base: &crate::skin::Base, row: impl Fn(usize) -> R) -> Option<(Vec<u32>, Vec<u32>)> {
    const NONE: u32 = u32::MAX;
    let n = base.positions.len();
    if n < 48 || base.corner_unique.len() != n {
        return None;
    }
    // By mesh vertex its first vertex here, and by vertex the next one that
    // comes from the same mesh vertex.
    let mut head = vec![NONE; base.firsts.len()];
    let mut next: Vec<u32> = Vec::new();
    let mut firsts: Vec<u32> = Vec::new();
    let mut index = Vec::with_capacity(n);
    for (corner, &from) in base.corner_unique.iter().enumerate() {
        let start = head.get_mut(from as usize)?;
        let mut at = *start;
        while at != NONE && row(firsts[at as usize] as usize) != row(corner) {
            at = next[at as usize];
        }
        if at == NONE {
            if firsts.len() >= n - n.div_ceil(4) {
                return None;
            }
            at = firsts.len() as u32;
            firsts.push(corner as u32);
            next.push(std::mem::replace(start, at));
        }
        index.push(at);
    }
    Some((firsts, index))
}

/// A skinned mesh's vertices for the GPU.
pub struct Source {
    buf: wgpu::Buffer,
    /// The mesh's corners.
    corners: usize,
    /// How many vertices they are.
    vertices: u32,
    /// None: every corner is a vertex.
    pub share: Option<Share>,
    /// The rest box (centre, half size; unit box) of the corners that each
    /// bone moves, for the bones that move any.
    boxes: Vec<(u32, Vec3, Vec3)>,
    /// The least and the most weight any corner has in all.
    weight: [f32; 2],
}

/// What each bone moves, and the least and the most weight a corner has.
fn bone_boxes(base: &crate::skin::Base) -> (Vec<(u32, Vec3, Vec3)>, [f32; 2]) {
    let mut boxes: std::collections::BTreeMap<u32, (Vec3, Vec3)> = Default::default();
    let mut weight = [1.0f32; 2];
    for (i, p) in base.positions.iter().enumerate() {
        let weights = base.skin.corner_weights.get(i).copied().unwrap_or([0.0; 4]);
        let bones = base.skin.corner_bones.get(i).copied().unwrap_or([0; 4]);
        for (_, bone) in weights.iter().zip(bones).filter(|(w, _)| **w > 0.0) {
            let (lo, hi) = boxes.entry(bone as u32).or_insert((*p, *p));
            (*lo, *hi) = (lo.min(*p), hi.max(*p));
        }
        let all = weights.iter().sum::<f32>();
        weight = [weight[0].min(all), weight[1].max(all)];
    }
    (boxes.into_iter().map(|(bone, (lo, hi))| (bone, (lo + hi) * 0.5, (hi - lo) * 0.5)).collect(), weight)
}

impl Source {
    /// `corners`, one a corner of the mesh, as this source's vertices.
    pub fn vertices_of<T: Copy>(&self, corners: Vec<T>) -> Vec<T> {
        match &self.share {
            Some(share) => share.firsts.iter().map(|&c| corners[c as usize]).collect(),
            None => corners,
        }
    }

    /// The box (unit box) that holds every corner in this pose: a corner is
    /// a weighted mean of what its bones make of it, so it stays inside the
    /// box around the turned boxes of all bones. Weight that is missing pulls
    /// it that much toward the world's origin.
    fn posed_box(&self, req: &Request) -> Option<(Vec3, Vec3)> {
        let to_part = req.base.extent * req.scale;
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let mut least = self.weight[0];
        for (bone, mid, half) in &self.boxes {
            let Some(x) = req.palette.get(*bone as usize) else {
                least = 0.0; // (the shader leaves such a bone out)
                continue;
            };
            let (mid, half) = (x.pos + x.rot * (*mid * to_part), *half * to_part);
            let half = x.rot.x_axis.abs() * half.x + x.rot.y_axis.abs() * half.y + x.rot.z_axis.abs() * half.z;
            (lo, hi) = (lo.min(mid - half), hi.max(mid + half));
        }
        if least < 1.0 - 1e-4 || lo.x > hi.x {
            let pulled = req.origin * (1.0 - least);
            (lo, hi) = (lo.min(Vec3::ZERO), hi.max(Vec3::ZERO));
            (lo, hi) = (lo + pulled.min(Vec3::ZERO), hi + pulled.max(Vec3::ZERO));
        }
        // (rounding on the GPU)
        let more = (hi - lo) * 1e-3 + Vec3::splat(1e-4) + (self.weight[1] - 1.0).max(0.0) * lo.abs().max(hi.abs());
        let from_part = 1.0 / to_part.max(Vec3::splat(1e-6));
        let (lo, hi) = ((lo - more) * from_part, (hi + more) * from_part);
        (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
    }
}

// The index buffer can outlive the source in a mesh slot. Only the storage
// buffer is exclusive to the source and safe to free with it.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
impl Drop for Source {
    fn drop(&mut self) {
        self.buf.destroy();
    }
}

/// One skinned part's GPU state.
struct Job {
    src: Arc<Source>,
    /// The mesh slot's vertex buffer, which the pass writes.
    vbuf: wgpu::Buffer,
    /// Made by `encode`, and again when the arena got a new buffer.
    bind: Option<wgpu::BindGroup>,
    bones: u32,
    /// Its bytes in the arena: the parameters, then the palette.
    at: Region,
    due: bool,
    /// Its bytes changed since the arena was last uploaded.
    written: bool,
    /// `Source::posed_box` of the pose it holds.
    posed: Option<(Vec3, Vec3)>,
}

/// `len` bytes of the arena from `start`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Region {
    start: usize,
    len: usize,
}

const PARAMS_BYTES: usize = 80;
/// Changed regions no further apart than this go up in one write: the bytes
/// between them cost less than another write.
const UPLOAD_GAP: usize = 4096;

/// The parameters and palettes of every skinned part, in one GPU buffer.
struct Arena {
    buf: Option<wgpu::Buffer>,
    /// What `buf` holds, or will after the next upload.
    data: Vec<u8>,
    /// Regions of parts that went away.
    free: Vec<Region>,
    /// What a binding's offset has to be a multiple of.
    align: usize,
}

impl Arena {
    fn new(align: usize) -> Self {
        Arena { buf: None, data: Vec::new(), free: Vec::new(), align }
    }

    /// Room for the parameters and `bones` matrices.
    fn take(&mut self, bones: u32) -> Region {
        let len = (self.palette_at() + bones as usize * 48).next_multiple_of(self.align);
        if let Some(i) = self.free.iter().position(|f| f.len == len) {
            return self.free.swap_remove(i);
        }
        let start = self.data.len();
        self.data.resize(start + len, 0);
        Region { start, len }
    }

    /// Where a region's palette starts within it.
    fn palette_at(&self) -> usize {
        PARAMS_BYTES.next_multiple_of(self.align)
    }

    /// Joins `regions` (sorted here) into the spans to write.
    fn spans(mut regions: Vec<Region>) -> Vec<Region> {
        regions.sort_unstable_by_key(|r| r.start);
        let mut out: Vec<Region> = Vec::new();
        for r in regions {
            match out.last_mut() {
                Some(l) if r.start <= l.start + l.len + UPLOAD_GAP => l.len = r.start + r.len - l.start,
                _ => out.push(r),
            }
        }
        out
    }
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
impl Drop for Arena {
    fn drop(&mut self) {
        if let Some(b) = &self.buf {
            b.destroy();
        }
    }
}

pub struct SkinGpu {
    /// None without compute shaders (OpenGL < 4.3): skinned parts then draw
    /// their mesh at rest.
    pipeline: Option<wgpu::ComputePipeline>,
    sources: HashMap<String, Arc<Source>>,
    /// Meshes whose corners a script made differ: they stay a vertex each,
    /// or every edit could lay the parts' buffers out anew.
    apart: std::collections::HashSet<String>,
    jobs: HashMap<u32, Job>,
    due: Vec<u32>,
    arena: Arena,
    /// Bytes written to the GPU for skinning since the last `take_bytes`.
    pub bytes: u64,
}

/// What one part needs skinned: its mesh's corners and this frame's
/// palette (current × bind⁻¹ per mesh bone, part space).
pub struct Request<'a> {
    pub key: &'a str,
    pub base: &'a crate::skin::Base,
    pub palette: &'a [Xform],
    pub scale: Vec3,
    /// The world origin in part space (skin::origin_of).
    pub origin: Vec3,
}

impl SkinGpu {
    pub fn is_available(&self) -> bool {
        self.pipeline.is_some()
    }

    pub fn new(device: &wgpu::Device, compute: bool) -> Self {
        let limits = device.limits();
        let arena = Arena::new(limits.min_uniform_buffer_offset_alignment.max(limits.min_storage_buffer_offset_alignment).max(16) as usize);
        if !compute {
            return SkinGpu { pipeline: None, sources: HashMap::new(), apart: Default::default(), jobs: HashMap::new(), due: Vec::new(), arena, bytes: 0 };
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skinning"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("skinning"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: crate::pipeline_cache::current(),
        });
        SkinGpu { pipeline: Some(pipeline), sources: HashMap::new(), apart: Default::default(), jobs: HashMap::new(), due: Vec::new(), arena, bytes: 0 }
    }

    /// The vertices of mesh `key`, uploaded once.
    pub fn source(&mut self, device: &wgpu::Device, key: &str, base: &crate::skin::Base) -> Arc<Source> {
        if let Some(s) = self.sources.get(key).filter(|s| s.corners == base.positions.len()) {
            return s.clone();
        }
        let n = base.positions.len();
        // (the same tangents the slot's rest copy got: vertex::corners)
        let tangents = roblox_editor_core::vertex::tangents(&base.positions, &base.normals, &base.uvs);
        // (as words: the tangent and bone ids are bits, not floats)
        let row = |i: usize| -> [[u32; 4]; 4] {
            let p = base.positions[i];
            let nm = base.normals.get(i).copied().unwrap_or(Vec3::Y);
            let ws = base.skin.corner_weights.get(i).copied().unwrap_or([0.0; 4]);
            let ids = base.skin.corner_bones.get(i).copied().unwrap_or([0; 4]);
            let t = tangents.get(i).copied().unwrap_or([0; 4]);
            [
                [p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), u32::from_le_bytes(t.map(|b| b as u8))],
                [nm.x.to_bits(), nm.y.to_bits(), nm.z.to_bits(), 0],
                ws.map(f32::to_bits),
                ids.map(|b| b as u32),
            ]
        };
        let look = |i: usize| {
            let uv = base.uvs.get(i).map(|u| u.to_array().map(f32::to_bits));
            (uv, base.colors.get(i).map(|c| c.to_array().map(f32::to_bits)))
        };
        let alike = if self.apart.contains(key) { None } else { shared(base, |i| (row(i), look(i))) };
        let share = alike.map(|(firsts, index)| Share {
            ibuf: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skinned mesh indices"),
                contents: bytemuck::cast_slice(&index),
                usage: wgpu::BufferUsages::INDEX,
            }),
            firsts,
            index: index.into(),
        });
        let data: Vec<[[u32; 4]; 4]> = match &share {
            Some(share) => share.firsts.iter().map(|&c| row(c as usize)).collect(),
            None => (0..n).map(row).collect(),
        };
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("skin source"),
            contents: bytemuck::cast_slice(&data),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let bytes = (data.len() * 64 + share.as_ref().map_or(0, |s| s.index.len() * 4)) as u64;
        self.bytes += bytes;
        roblox_editor_core::bench::add("skin_upload_bytes", 0.0, bytes);
        let (boxes, weight) = bone_boxes(base);
        let s = Arc::new(Source { buf, corners: n, vertices: data.len() as u32, share, boxes, weight });
        self.sources.insert(key.to_string(), s.clone());
        s
    }

    /// Queues `slot`'s vertices to be rewritten from `req` this frame.
    /// `vbuf` is the slot's vertex buffer (made with STORAGE usage), laid out
    /// as `src` (`Source::vertices_of`).
    pub fn queue(
        &mut self,
        slot: u32,
        vbuf: &wgpu::Buffer,
        src: Arc<Source>,
        req: &Request,
    ) {
        if self.pipeline.is_none() {
            return;
        }
        let bones = req.palette.len().max(1) as u32;
        let posed = src.posed_box(req);
        match self.jobs.get_mut(&slot) {
            Some(j) if j.bones == bones => {
                if j.vbuf != *vbuf || !Arc::ptr_eq(&j.src, &src) {
                    j.bind = None;
                    j.vbuf = vbuf.clone();
                    j.src = src;
                }
            }
            _ => {
                self.forget(slot);
                let at = self.arena.take(bones);
                self.jobs.insert(slot, Job { src, vbuf: vbuf.clone(), bind: None, bones, at, due: false, written: false, posed: None });
            }
        }
        let Some(job) = self.jobs.get_mut(&slot) else { return };
        job.posed = posed;
        let to_part = req.base.extent * req.scale;
        let from_part = Vec3::ONE / to_part.max(Vec3::splat(1e-6));
        let e = req.base.extent;
        let o = req.origin;
        let params: [[f32; 4]; 5] = [
            [to_part.x, to_part.y, to_part.z, 0.0],
            [from_part.x, from_part.y, from_part.z, 0.0],
            [e.x, e.y, e.z, 0.0],
            [f32::from_bits(job.src.vertices), f32::from_bits(req.palette.len() as u32), 0.0, 0.0],
            [o.x, o.y, o.z, 0.0],
        ];
        let palette_at = self.arena.palette_at();
        let bytes = &mut self.arena.data[job.at.start..job.at.start + job.at.len];
        bytes[..PARAMS_BYTES].copy_from_slice(bytemuck::cast_slice(&params));
        for (x, to) in req.palette.iter().zip(bytes[palette_at..].chunks_exact_mut(48)) {
            let r = x.rot.transpose(); // columns of the transpose = rows
            let rows: [[f32; 4]; 3] = [
                [r.x_axis.x, r.x_axis.y, r.x_axis.z, x.pos.x],
                [r.y_axis.x, r.y_axis.y, r.y_axis.z, x.pos.y],
                [r.z_axis.x, r.z_axis.y, r.z_axis.z, x.pos.z],
            ];
            to.copy_from_slice(bytemuck::cast_slice(&rows));
        }
        job.written = true;
        if !job.due {
            job.due = true;
            self.due.push(slot);
        }
    }

    /// Queues `slot` again with the palette and parameters it already
    /// holds (its vertex buffer was rewritten with the rest pose).
    pub fn again(&mut self, slot: u32) {
        if let Some(j) = self.jobs.get_mut(&slot).filter(|j| !j.due) {
            j.due = true;
            self.due.push(slot);
        }
    }

    /// Whether `slot` is laid out as `src`.
    pub fn holds(&self, slot: u32, src: &Arc<Source>) -> bool {
        self.jobs.get(&slot).is_some_and(|j| Arc::ptr_eq(&j.src, src))
    }

    /// Corners of `slot`'s mesh that were one vertex differ now: its next
    /// source keeps every corner apart.
    pub fn part_corners_of(&mut self, slot: u32) {
        let Some(j) = self.jobs.get(&slot) else { return };
        for (key, _) in self.sources.extract_if(|_, s| Arc::ptr_eq(s, &j.src)) {
            self.apart.insert(key);
        }
    }

    /// The box (unit box) that holds the corners of `slot`'s pose. None: not known.
    pub fn posed_box(&self, slot: u32) -> Option<(Vec3, Vec3)> {
        self.jobs.get(&slot)?.posed
    }

    /// Every pose's box as this half size around the origin (unit box), or as not known.
    #[cfg(test)]
    pub fn resize_boxes(&mut self, half: Option<f32>) {
        self.jobs.values_mut().for_each(|job| job.posed = half.map(|h| (Vec3::splat(-h), Vec3::splat(h))));
    }

    /// Forgets a part's job (its slot went back to the shared mesh or away).
    pub fn drop_slot(&mut self, slot: u32) {
        self.forget(slot);
    }

    fn forget(&mut self, slot: u32) {
        let Some(j) = self.jobs.remove(&slot) else { return };
        self.arena.free.push(j.at);
        if j.due {
            self.due.retain(|s| *s != slot);
        }
    }

    /// Drops all cached source buffers and per-slot skinning jobs (keeping the
    /// compiled compute pipeline) when switching places.
    pub fn clear(&mut self) {
        self.sources.clear();
        self.apart.clear();
        self.jobs.clear();
        self.due.clear();
        self.arena = Arena::new(self.arena.align);
    }

    /// Uploads this frame's palettes and records this frame's dispatches.
    pub fn encode(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder) {
        let Some(pipeline) = self.pipeline.as_ref().filter(|_| !self.due.is_empty()) else {
            self.due.clear();
            return;
        };
        let need = self.arena.data.len();
        let mut spans = if self.arena.buf.as_ref().is_none_or(|b| (b.size() as usize) < need) {
            // (a bind group keeps the old buffer alive until its last use)
            self.arena.buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("skin palettes"),
                size: need.next_power_of_two() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            for j in self.jobs.values_mut() {
                j.bind = None;
            }
            vec![Region { start: 0, len: need }]
        } else {
            Arena::spans(self.due.iter().filter_map(|s| self.jobs.get(s)).filter(|j| j.written).map(|j| j.at).collect())
        };
        let Some(buf) = &self.arena.buf else { return };
        for s in spans.drain(..) {
            queue.write_buffer(buf, s.start as u64, &self.arena.data[s.start..s.start + s.len]);
            self.bytes += s.len as u64;
            roblox_editor_core::bench::add("skin_upload_bytes", 0.0, s.len as u64);
        }
        let palette_at = self.arena.palette_at();
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("skinning"), timestamp_writes: crate::gpu_timing::pass("gpu: skinning").compute() });
        pass.set_pipeline(pipeline);
        for slot in self.due.drain(..) {
            let Some(j) = self.jobs.get_mut(&slot) else { continue };
            (j.due, j.written) = (false, false);
            let part = |start: usize, len: usize| {
                wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: buf,
                    offset: (j.at.start + start) as u64,
                    size: std::num::NonZeroU64::new(len as u64),
                })
            };
            let bind = j.bind.get_or_insert_with(|| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("skinning"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: part(0, PARAMS_BYTES) },
                        wgpu::BindGroupEntry { binding: 1, resource: j.src.buf.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 2, resource: part(palette_at, j.bones as usize * 48) },
                        wgpu::BindGroupEntry { binding: 3, resource: j.vbuf.as_entire_binding() },
                    ],
                })
            });
            pass.set_bind_group(0, &*bind, &[]);
            pass.dispatch_workgroups(j.src.vertices.div_ceil(64), 1, 1);
        }
    }

    pub fn take_bytes(&mut self) -> u64 {
        std::mem::take(&mut self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regions never overlap, come back when their part goes, and changed
    /// ones close together go up in one write.
    #[test]
    fn arena_regions_are_apart_reused_and_joined() {
        let mut a = Arena::new(256);
        let (x, y, z) = (a.take(1), a.take(20), a.take(1));
        assert_eq!((x, y.start, z.start), (Region { start: 0, len: 512 }, 512, 512 + y.len));
        assert_eq!(y.len, (256 + 20 * 48usize).next_multiple_of(256));
        a.free.push(x);
        assert_eq!(a.take(2), x, "the same room");
        assert_eq!(a.take(2).start, z.start + z.len, "none free");
        assert_eq!(Arena::spans(vec![z, x]), [Region { start: 0, len: z.start + z.len }]);
        let far = Region { start: z.start + z.len + UPLOAD_GAP + 1, len: 512 };
        assert_eq!(Arena::spans(vec![far, z]), [z, far]);
    }
}
