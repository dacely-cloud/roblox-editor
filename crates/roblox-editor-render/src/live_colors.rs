//! Transfer sparse EditableMesh colours without uploading intervening vertices.
//! The CPU snapshot remains authoritative. Scatter its actual float bits, so
//! neither the projection nor any neighbouring colour is re-encoded on the GPU.

use super::{try_create_buffer_with_data_sized, Renderer, Vertex, VertexChange};
use egui_wgpu::wgpu;
use rustc_hash::FxHashMap;
use std::sync::Arc;

// The same workgroup width supported by GpuCaps::compute for skinning.
const LANES: u32 = 64;
const CHANNELS: usize = size_of::<[f32; 4]>() / size_of::<u32>();

const SHADER: &str = r#"
@group(0) @binding(0) var<storage, read> source: array<u32>;
@group(0) @binding(1) var<storage, read_write> destination: array<u32>;

@compute @workgroup_size(LANES)
fn scatter(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= source[0]) { return; }
    let start = 1u + i * (WORDS + 1u);
    let at = source[start] * STRIDE + OFFSET;
    for (var j = 0u; j < WORDS; j++) {
        destination[at + j] = source[start + 1u + j];
    }
}
"#;

pub(super) fn supported(caps: &crate::gpu_caps::GpuCaps, bytes: usize) -> bool {
    caps.compute()
        && caps.limits.max_compute_workgroup_size_x >= LANES
        && caps.limits.max_storage_buffers_per_shader_stage >= 2
        && bytes <= caps.limits.max_storage_buffer_binding_size as usize
}

fn pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
    let stride = size_of::<Vertex>() / size_of::<u32>();
    let offset = std::mem::offset_of!(Vertex, color) / size_of::<u32>();
    let code = SHADER.replace("LANES", &LANES.to_string())
        .replace("WORDS", &format!("{CHANNELS}u"))
        .replace("STRIDE", &format!("{stride}u"))
        .replace("OFFSET", &format!("{offset}u"));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("live colors"),
        source: wgpu::ShaderSource::Wgsl(code.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("live colors"),
        layout: None,
        module: &module,
        entry_point: Some("scatter"),
        compilation_options: Default::default(),
        cache: crate::pipeline_cache::current(),
    })
}

/// The CPU snapshot includes every untouched word between edited colours.
/// Split distant runs without turning a dense stroke into one upload per
/// corner. For a span of n corners, splitting past sqrt(n) bounds both the
/// number of writes and the largest gap copied by a write by O(sqrt(n)).
fn write_color_ranges(vertices: &[Vertex], corners: &[u32], mut write: impl FnMut(u64, &[u8])) -> u64 {
    let (&first, rest) = corners.split_first().expect("validated nonempty colour update");
    let last = rest.last().copied().unwrap_or(first);
    let stride = size_of::<Vertex>();
    let offset = std::mem::offset_of!(Vertex, color);
    let color_bytes = size_of_val(&vertices[first as usize].color);
    let bytes: &[u8] = bytemuck::cast_slice(vertices);
    let mut total = 0;
    let mut upload = |start: u32, end: u32| {
        let from = start as usize * stride + offset;
        let to = end as usize * stride + offset + color_bytes;
        write(from as u64, &bytes[from..to]);
        total += (to - from) as u64;
    };
    let mut start = first;
    if last - first > rest.len() as u32 {
        let distance = (last - first).isqrt();
        let mut previous = first;
        for &next in rest {
            if next - previous > distance {
                upload(start, previous);
                start = next;
            }
            previous = next;
        }
    }
    upload(start, last);
    total
}

struct Paint {
    vertices: Arc<[Vertex]>,
    corners: Vec<u32>,
    target: wgpu::Buffer,
}

fn upload_ranges(queue: &wgpu::Queue, target: &wgpu::Buffer, vertices: &[Vertex], corners: &[u32]) {
    let bytes = write_color_ranges(vertices, corners, |offset, data| {
        queue.write_buffer(target, offset, data);
    });
    roblox_editor_core::bench::add("live_mesh_bytes", 0.0, bytes);
}

impl Paint {
    fn upload(&self, queue: &wgpu::Queue) {
        upload_ranges(queue, &self.target, &self.vertices, &self.corners);
    }
}

struct Binding {
    input: wgpu::Buffer,
    group: wgpu::BindGroup,
}

#[derive(Default)]
pub(super) struct LiveColors {
    pending: FxHashMap<u32, Paint>,
    bindings: FxHashMap<u32, Binding>,
    pipeline: Option<(wgpu::ComputePipeline, crate::ahead::Ticket)>,
    words: Vec<u32>,
    ready: Vec<(u32, u32)>,
}

impl LiveColors {
    pub(super) fn recycle(&mut self, owner: u32) {
        self.pending.remove(&owner);
        self.bindings.remove(&owner);
    }

    pub(super) fn stage(
        &mut self, queue: &wgpu::Queue, owner: u32, target: &wgpu::Buffer,
        colors: Option<(&Arc<[Vertex]>, Vec<u32>)>,
    ) -> bool {
        // The stream normally supplies one merged edit per owner. Preserve
        // write order if another path touches that allocation in this batch.
        if let Some(previous) = self.pending.remove(&owner) {
            previous.upload(queue);
        }
        let Some((vertices, corners)) = colors else { return false };
        if !target.usage().contains(wgpu::BufferUsages::STORAGE) {
            upload_ranges(queue, target, vertices, &corners);
            return true;
        }
        self.pending.insert(owner, Paint { vertices: vertices.clone(), corners, target: target.clone() });
        true
    }

    fn submit(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.pending.is_empty() {
            return;
        }
        // While the pipeline compiles, transfer the same changed ranges
        // as a device without compute so the first frame stays current.
        let (pipeline, asked) = self.pipeline.get_or_insert_with(|| {
            let pipeline = crate::ahead::make(|| pipeline(device));
            (pipeline, crate::ahead::asked())
        });
        let ready = asked.ready();
        let groups = device.limits().max_compute_workgroups_per_dimension;
        for (owner, paint) in self.pending.drain() {
            let count = paint.corners.len() as u32;
            let dispatch = count.div_ceil(LANES);
            if !ready || dispatch > groups {
                paint.upload(queue);
                continue;
            }
            self.words.clear();
            self.words.reserve(1 + paint.corners.len() * (1 + CHANNELS));
            self.words.push(count);
            for &corner in &paint.corners {
                self.words.push(corner);
                self.words.extend(paint.vertices[corner as usize].color.map(f32::to_bits));
            }
            let bytes = bytemuck::cast_slice(&self.words);
            let size = bytes.len() as u64;
            if let Some(binding) = self.bindings.get(&owner).filter(|b| b.input.size() >= size) {
                queue.write_buffer(&binding.input, 0, bytes);
            } else {
                // Even at full coverage the rounded input fits inside the
                // storage binding already required for the vertex buffer.
                let Ok(input) = try_create_buffer_with_data_sized(
                    device, queue, "live color changes", size.next_power_of_two(), bytes, wgpu::BufferUsages::STORAGE,
                ) else {
                    paint.upload(queue);
                    continue;
                };
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("live color changes"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: input.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: paint.target.as_entire_binding() },
                    ],
                });
                self.bindings.insert(owner, Binding { input, group });
            }
            roblox_editor_core::bench::add("live_mesh_bytes", 0.0, size);
            self.ready.push((owner, dispatch));
        }
        if self.ready.is_empty() {
            return;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("live colors"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("live colors"), timestamp_writes: crate::gpu_timing::pass("gpu: live colors").compute(),
            });
            pass.set_pipeline(pipeline);
            for (owner, dispatch) in self.ready.drain(..) {
                pass.set_bind_group(0, &self.bindings[&owner].group, &[]);
                pass.dispatch_workgroups(dispatch, 1, 1);
            }
        }
        // Complete this batch before the next sync can overwrite an input
        // or replace the same target with a full CPU snapshot.
        queue.submit([encoder.finish()]);
    }
}

impl Renderer {
    /// Apply colours from the final snapshot. As for any other stream
    /// packet, validate the whole write before touching any allocation.
    pub fn write_live_colors(
        &mut self, queue: &wgpu::Queue, index: u32, vertices: &Arc<[Vertex]>, corners: Vec<u32>,
    ) -> bool {
        if corners.last().is_none_or(|&last| last as usize >= vertices.len())
            || corners.windows(2).any(|w| w[0] >= w[1])
        {
            return false;
        }
        self.write_vertex_runs(
            queue, index, &[(0, vertices.as_ref())], Some(vertices.len()),
            VertexChange::Attributes, Some((vertices, corners)),
        )
    }

    /// Submit one compute pass for all owners updated in this sync.
    pub fn submit_live_colors(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.live_meshes.colors.submit(device, queue);
    }
}

#[test]
fn live_color_uploads_match_sparse_and_dense_snapshots() {
    use bytemuck::Zeroable;
    let mut vertices = vec![Vertex::zeroed(); 129];
    let mut buffer = bytemuck::cast_slice::<Vertex, u8>(&vertices).to_vec();
    for (corners, runs, span) in [(vec![128], 1, 1), (vec![0, 2, 121, 122], 2, 5), ((0..129).collect(), 1, 129)] {
        for &i in &corners {
            vertices[i as usize].color = [i as f32, 0.5, -0.0, -1.25];
        }
        let mut writes = 0;
        let bytes = write_color_ranges(&vertices, &corners, |offset, data| {
            let at = offset as usize;
            assert_eq!(offset % wgpu::COPY_BUFFER_ALIGNMENT, 0);
            assert_eq!(data.len() as u64 % wgpu::COPY_BUFFER_ALIGNMENT, 0);
            buffer[at..at + data.len()].copy_from_slice(data);
            writes += 1;
        });
        assert_eq!(buffer, bytemuck::cast_slice::<Vertex, u8>(&vertices));
        assert_eq!(writes, runs);
        assert!(bytes <= (span * size_of::<Vertex>()) as u64);
    }
}
