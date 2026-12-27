use super::*;

pub(super) fn mip_tex_bytes(tex: &wgpu::Texture) -> usize {
    let s = tex.size();
    (s.width as usize).saturating_mul(s.height as usize).saturating_mul(16) / 3
}

/// Downsamples one mip level into the next (each texel the average of the
/// 2 × 2 under it: a bilinear tap at their shared corner).
pub(super) const MIP_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VOut;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}
@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(src, samp, in.uv, 0.0);
}
"#;

/// The texture key and this copy identify both ends of every downsample.
/// Native render targets reuse their level bindings from the first draw.
/// Font atlases retain them on first change. Static images keep none.
pub(super) struct MipCopy {
    pub(super) texture: wgpu::Texture,
    view: wgpu::TextureView,
    pub(super) used: u64,
    revision: TextureRevision,
    updates: MipUpdates,
}

impl MipCopy {
    pub(super) fn new(texture: wgpu::Texture, view: wgpu::TextureView, used: u64, revision: TextureRevision) -> Self {
        Self { texture, view, used, revision, updates: MipUpdates::default() }
    }
}

#[derive(Default)]
pub(super) struct MipUpdates(Vec<(wgpu::TextureView, wgpu::BindGroup)>);

impl Drop for MipUpdates {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            egui_wgpu::prewarm::drop_gpu_later(std::mem::take(&mut self.0));
        }
    }
}

/// Draws `mipped`'s levels from `tex` (level 0 a copy, each next level the
/// 2 x 2 average of the one before), only inside `dirty` (level-0 texels)
/// when given, else whole (cleared first).
pub(super) fn draw_mips(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    tex: &wgpu::Texture,
    mipped: &wgpu::Texture,
    mut dirty: Option<[u32; 4]>,
    updates: Option<&mut MipUpdates>,
) {
    let size = tex.size();
    let levels = mipped.mip_level_count();
    let level_view = |l: u32| {
        mipped.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: l,
            mip_level_count: Some(1),
            ..Default::default()
        })
    };
    let mut uncached = Vec::new();
    let bindings = updates.map_or(&mut uncached, |cache| &mut cache.0);
    if bindings.is_empty() {
        let _scope = roblox_editor_core::bench::scope("gui_mip_bindings");
        bindings.reserve_exact(levels as usize);
        let source = tex.create_view(&Default::default());
        for l in 0..levels {
            let src = bindings.last().map_or(&source, |(view, _)| view);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("world gui mips"),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            });
            bindings.push((level_view(l), bg));
        }
    }
    let mut source_size = [size.width, size.height];
    for (l, (dst, bg)) in bindings.iter().enumerate() {
        let dst_size = [(size.width >> l).max(1), (size.height >> l).max(1)];
        dirty = dirty.map(|rect| mip_dirty_rect(rect, source_size, dst_size));
        source_size = dst_size;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("world gui mip"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: if dirty.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some([left, top, right, bottom]) = dirty {
            let l = left.min(dst_size[0].saturating_sub(1));
            let t = top.min(dst_size[1].saturating_sub(1));
            let r = right.min(dst_size[0]);
            let b = bottom.min(dst_size[1]);
            if r > l && b > t {
                pass.set_scissor_rect(l, t, r - l, b - t);
            }
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The mip-chain copy `WorldGuiPass` makes of a `width` x `height` egui
/// texture (every level is drawn when it is first used).
pub fn mip_copy_key(width: u32, height: u32) -> egui_wgpu::prewarm::Key {
    egui_wgpu::prewarm::Key {
        width,
        height,
        mip_levels: 32 - width.max(height).max(1).leading_zeros(),
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
    }
}

/// egui's font atlas texture at `width` x `height` (vendored egui-wgpu).
pub fn font_atlas_key(width: u32, height: u32) -> egui_wgpu::prewarm::Key {
    egui_wgpu::prewarm::Key {
        width,
        height,
        mip_levels: 1,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
    }
}

/// A dirty rectangle in the source mip can affect a bilinear tap just
/// outside its scaled bounds. Include a texel of padding on each side.
pub(super) fn mip_dirty_rect(rect: [u32; 4], source: [u32; 2], target: [u32; 2]) -> [u32; 4] {
    let max_x = target[0].max(1);
    let max_y = target[1].max(1);
    let src_x = source[0].max(1);
    let src_y = source[1].max(1);
    let lower = |v: u32, src: u32, dst: u32| -> u32 {
        let scaled = u64::from(v) * u64::from(dst) / u64::from(src);
        (scaled.min(u64::from(dst)) as u32).saturating_sub(1).min(dst - 1)
    };
    let upper = |v: u32, lo: u32, src: u32, dst: u32| -> u32 {
        let scaled = (u64::from(v) * u64::from(dst)).div_ceil(u64::from(src));
        (scaled.min(u64::from(dst)) as u32).saturating_add(1).clamp(lo + 1, dst)
    };
    let l = lower(rect[0], src_x, max_x);
    let t = lower(rect[1], src_y, max_y);
    let r = upper(rect[2], l, src_x, max_x);
    let b = upper(rect[3], t, src_y, max_y);
    [l, t, r, b]
}

impl WorldGuiPass {
    /// Copy and downsample a texture when its uploaded contents change.
    pub(super) fn mips_vram_bytes(&self) -> usize {
        let resident: usize = self.mips.values().map(|c| mip_tex_bytes(&c.texture)).sum();
        let in_flight: usize = self.mips_making.values().map(|(_, bytes)| *bytes).sum();
        let releasing: usize = self.mips_release.iter().map(|(c, _)| mip_tex_bytes(c)).sum();
        resident.saturating_add(in_flight).saturating_add(releasing)
    }

    /// Validation can fail after building the mip chain. Release the
    /// unbound copy just as for a replaced source, keeping shared users.
    pub(super) fn release_unbound_mips(&mut self, source: &wgpu::Texture) {
        if !self.tex_groups.values().any(|(texture, _, _)| texture == source) {
            if let Some(entry) = self.mips.remove(source) {
                self.mips_release.push_back((entry.texture, true));
            }
        }
    }

    /// ViewportFrame outputs each have one native ID. When that ID is
    /// retired, neither a bind group nor its optional mip copy should
    /// retain the image until the ordinary GUI cache expires.
    pub(crate) fn retire_viewport(&mut self, id: egui::TextureId) {
        for wrap in [false, true] {
            if let Some((texture, group, _)) = self.tex_groups.remove(&(id, wrap)) {
                if let Some(copy) = self.mips.remove(&texture) {
                    egui_wgpu::prewarm::destroy_later(vec![copy.texture], (texture, group));
                } else {
                    egui_wgpu::prewarm::drop_gpu_later((texture, group));
                }
            }
        }
    }

    /// Immediately frees all optional mipmap copies (and pending releases) so
    /// effects keep drawing directly from egui's base textures with zero extra
    /// mip VRAM.
    pub fn purge_mips(&mut self) {
        let mut freed = 0usize;
        let mut destroy = Vec::new();
        for (_, entry) in self.mips.drain() {
            let copy = entry.texture;
            freed = freed.saturating_add(mip_tex_bytes(&copy));
            destroy.push(copy);
        }
        self.mips_making.clear();
        while let Some((copy, _)) = self.mips_release.pop_front() {
            freed = freed.saturating_add(mip_tex_bytes(&copy));
            destroy.push(copy);
        }
        // Clear cached bind groups so subsequent draws rebind to egui's base
        // texture rather than holding views into destroyed mip copies.
        let old_groups: Vec<_> = self.tex_groups.drain().collect();
        if !old_groups.is_empty() {
            egui_wgpu::prewarm::drop_gpu_later(old_groups);
        }
        if !destroy.is_empty() {
            egui_wgpu::prewarm::destroy_later(destroy, ());
            crate::gpu_health::note_vram_reclaimed("world gui effect mips", freed);
        }
    }

    /// Evicts least-recently-used mipmap copies that have been idle for at
    /// least ~2 seconds until `need` bytes fit within `world_gui_mips_budget()`.
    /// Avoiding eviction of textures used in the last couple seconds prevents
    /// frame-to-frame GPU allocation/destruction thrashing when the visible
    /// working set exceeds the mip budget (overflow textures sample mip 0 directly).
    fn evict_mips_for(&mut self, need: usize) {
        const LRU_MIN_IDLE_FRAMES: u64 = 60;
        let budget = crate::gpu_caps::world_gui_mips_budget();
        if budget == 0 || budget == usize::MAX || self.mips_vram_bytes().saturating_add(need) <= budget {
            return;
        }
        let target = budget.saturating_sub(need);
        let cur = self.frame;
        let mut candidates: Vec<(u64, usize, wgpu::Texture)> = self
            .mips
            .iter()
            .filter(|(_, entry)| cur.saturating_sub(entry.used) >= LRU_MIN_IDLE_FRAMES)
            .map(|(k, entry)| (entry.used, mip_tex_bytes(&entry.texture), k.clone()))
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        let mut used_bytes = self.mips_vram_bytes();
        let mut freed = 0usize;
        for (_, bytes, key) in candidates {
            if used_bytes <= target {
                break;
            }
            if let Some(entry) = self.mips.remove(&key) {
                let copy = entry.texture;
                self.tex_groups.retain(|_, (t, _, _)| *t != key);
                self.mips_release.push_back((copy, true));
                used_bytes = used_bytes.saturating_sub(bytes);
                freed = freed.saturating_add(bytes);
            }
        }
        if freed > 0 {
            crate::gpu_health::note_vram_reclaimed("world gui effect mips (LRU)", freed);
        }
    }

    pub(super) fn sync_oom_pressure(&mut self) {
        let epoch = crate::gpu_health::oom_epoch();
        if epoch != self.last_oom_epoch {
            self.last_oom_epoch = epoch;
            self.purge_mips();
        }
    }

    pub(super) fn mipped(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, tex: &wgpu::Texture, revision: TextureRevision) -> wgpu::TextureView {
        if crate::gpu_caps::world_gui_mips_budget() == 0 {
            return tex.create_view(&Default::default());
        }
        let frame = self.frame;
        let size = tex.size();
        if let Some(entry) = self.mips.get_mut(tex) {
            if entry.texture.size() == size {
                entry.used = frame;
                let last = entry.revision;
                if last == revision {
                    return entry.view.clone();
                }
                let _scope = roblox_editor_core::bench::scope("gui_mip_update");
                let mut dirty = None;
                // The Context only tracks its latest delta. After skipped
                // revisions, refill the full copy to include every missed write.
                if let (TextureRevision::Atlas(previous), TextureRevision::Atlas(current)) = (last, revision) {
                    if previous.wrapping_add(1) == current {
                        dirty = self.font_texture_update.and_then(|(_, rect)| rect).filter(|r| {
                            r[0] < r[2] && r[1] < r[3] && r[2] <= size.width && r[3] <= size.height
                        });
                    }
                }
                draw_mips(
                    device, encoder, &self.mip_pipeline, &self.mip_bgl, &self.mip_sampler,
                    tex, &entry.texture, dirty, Some(&mut entry.updates),
                );
                entry.revision = revision;
                return entry.view.clone();
            }
        }
        if let Some(old) = self.mips.remove(tex) {
            self.mips_release.push_back((old.texture, true));
        }
        let levels = 32 - size.width.max(size.height).max(1).leading_zeros();
        let _scope = roblox_editor_core::bench::scope("gui_mip_new");
        if std::env::var_os("ROBLOX_EDITOR_ATLAS_TRACE").is_some() {
            eprintln!("[mips] new {}x{} ({} levels) for {:?}", size.width, size.height, levels, revision);
        }
        let need = mip_tex_bytes(tex);
        if !crate::gpu_health::oom_seen() {
            self.evict_mips_for(need);
        }
        if crate::gpu_health::oom_seen()
            || self.mips_vram_bytes().saturating_add(need) > crate::gpu_caps::world_gui_mips_budget()
        {
            return tex.create_view(&Default::default());
        }
        // (a grown font atlas's copy is made ahead of time: mip_copy_key)
        let mipped = match egui_wgpu::prewarm::take(mip_copy_key(size.width, size.height)) {
            Some(t) => t,
            None => {
                let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                let t = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("world gui effect texture"),
                    size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
                    mip_level_count: levels,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
                if let Some(err) = crate::gpu_caps::pop_error_scope(oom) {
                    crate::gpu_health::mark_oom("world gui effect texture", &err.to_string());
                    return tex.create_view(&Default::default());
                }
                t
            }
        };
        let view = mipped.create_view(&Default::default());
        let mut entry = MipCopy::new(mipped, view.clone(), frame, revision);
        // Native revisions replace pixels in the same source. Its mip copy
        // already owns both ends of every pass until this entry retires.
        let updates = matches!(revision, TextureRevision::Native(_)).then_some(&mut entry.updates);
        draw_mips(
            device, encoder, &self.mip_pipeline, &self.mip_bgl, &self.mip_sampler,
            tex, &entry.texture, None, updates,
        );
        self.mips.insert(tex.clone(), entry);
        view
    }
}

/// A repeatedly updated viewport should retain its level bindings. The
/// smallest mip must still follow the source colour after every submission.
#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))))]
#[test]
fn mip_views_reuse_bindings_and_refresh_every_level() {
    let _guard = crate::render::gpu_check::lock();
    let Some((_instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle_from_env()) else {
        eprintln!("no GPU adapter here: skipped");
        return;
    };
    let limits = crate::gpu_caps::required_limits(&adapter.limits());
    let desc = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).expect("mip test device");
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut pass = WorldGuiPass::new(&device, &queue, format, 1, false);
    let size = wgpu::Extent3d { width: 8, height: 4, depth_or_array_layers: 1 };
    let texture = |mip_level_count, usage| device.create_texture(&wgpu::TextureDescriptor {
        label: Some("live mip test"), size, mip_level_count, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[],
    });
    use wgpu::TextureUsages as Uses;
    let source = texture(1, Uses::TEXTURE_BINDING | Uses::COPY_DST);
    // Install a readable copy in place of the ordinary render-only texture.
    let copy = texture(4, Uses::TEXTURE_BINDING | Uses::RENDER_ATTACHMENT | Uses::COPY_SRC);
    let view = copy.create_view(&Default::default());
    pass.mips.insert(source.clone(), MipCopy::new(copy.clone(), view, 0, TextureRevision::Native(0)));
    let bytes = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("last level"), size: 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
    });
    let mut first = None;
    for (i, pixel) in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]].into_iter().enumerate() {
        queue.write_texture(source.as_image_copy(), &pixel.repeat(32),
            wgpu::TexelCopyBufferLayout { bytes_per_row: Some(32), ..Default::default() }, size);
        let mut enc = device.create_command_encoder(&Default::default());
        pass.mipped(&device, &mut enc, &source, TextureRevision::Native(i as u64 + 1));
        let levels = &pass.mips[&source].updates.0;
        assert_eq!(levels.len(), 4);
        assert_eq!(first.get_or_insert_with(|| levels.clone()), levels);
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { mip_level: 3, ..copy.as_image_copy() },
            wgpu::TexelCopyBufferInfo { buffer: &bytes, layout: Default::default() },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        queue.submit([enc.finish()]);
        bytes.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).expect("read mip");
        assert_eq!(&*bytes.slice(..).get_mapped_range().expect("mapped mip"), &pixel);
        bytes.unmap();
    }
    pass.purge_mips();
    assert!(pass.mips.is_empty());
}
