use super::*;

impl WorldGuiPass {
    /// The world GUIs (`batches`) and, into the scene, the effects (`fx`),
    /// uploaded into the kept buffers: the depth / tone bind group, and per
    /// draw its kind, its texture's bind group and its index / instance
    /// range.
    #[allow(clippy::too_many_arguments)]
    fn upload(
        &mut self,
        rs: &egui_wgpu::RenderState,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        batches: &[GuiBatch],
        fx: Option<&FxFrame>,
        refractive_depth: Option<&wgpu::TextureView>,
        parts: &[f32],
        base: u32,
        tone_curve: Option<[f32; 5]>,
        fog: [f32; 4],
        fog_rgb: [f32; 3],
        exposure: f32,
    ) -> Option<Upload> {
        let fx_any = fx.is_some_and(|f| !f.draws.is_empty());
        if !fx_any && batches.iter().all(GuiBatch::is_empty) {
            return None;
        }
        let device = &rs.device;
        let t = tone_curve.unwrap_or([0.0; 5]);
        let exp_scale = 0.25 * exposure.max(1e-4);
        let u: [f32; 16] = [
            t[0], t[1], t[2], t[3], t[4], if tone_curve.is_some() { 1.0 } else { 0.0 }, roblox_editor_core::mech::NEAR, roblox_editor_core::mech::FX_LIGHT_CLAMP,
            fog[0], fog[1], fog[2], fog[3], fog_rgb[0], fog_rgb[1], fog_rgb[2], exp_scale,
        ];
        let mut u = u.to_vec();
        u.extend(self.sun_cascades.local.iter().flatten().flatten().copied());
        u.extend(self.sun_cascades.sphere.iter().flatten().copied());
        u.extend(self.sun_cascades.rect.iter().flatten().copied());
        u.extend(self.lightgrid);
        u.extend(self.sun_params);
        let empty = FxFrame::default();
        let f = fx.unwrap_or(&empty);
        u.extend(f.vp.iter().flatten().copied());
        let cam = if fx.is_some() && self.gui_lighting.cam_pos == [0.0; 3] {
            f.cam
        } else {
            [
                self.gui_lighting.cam_pos[0],
                self.gui_lighting.cam_pos[1],
                self.gui_lighting.cam_pos[2],
                f.cam[3],
            ]
        };
        u.extend(cam);
        let mut amb = f.light[0];
        amb[3] = if self.storage_buffers {
            self.n_lights as f32
        } else {
            self.n_lights.min(crate::render::UNIFORM_MAX_LIGHTS as u32) as f32
        };
        u.extend(amb);
        u.extend(f.light[1]);
        u.extend(f.light[2]);
        u.extend(f.light[3]);
        u.extend(f.right);
        u.extend_from_slice(&f.cam_back[..3]);
        u.push(if refractive_depth.is_some() { 1.0 } else { 0.0 });
        u.extend([
            self.gui_lighting.ambient[0],
            self.gui_lighting.ambient[1],
            self.gui_lighting.ambient[2],
            roblox_editor_core::mech::GUI_LIGHT_CAP,
        ]);
        u.extend([
            self.gui_lighting.sky_ambient[0],
            self.gui_lighting.sky_ambient[1],
            self.gui_lighting.sky_ambient[2],
            0.0,
        ]);
        u.extend([
            self.gui_lighting.lamp0[0],
            self.gui_lighting.lamp0[1],
            self.gui_lighting.lamp0[2],
            0.0,
        ]);
        u.extend([
            self.gui_lighting.lamp1[0],
            self.gui_lighting.lamp1[1],
            self.gui_lighting.lamp1[2],
            0.0,
        ]);
        u.extend([
            self.gui_lighting.sun_dir[0],
            self.gui_lighting.sun_dir[1],
            self.gui_lighting.sun_dir[2],
            0.0,
        ]);
        let texture_groups = roblox_editor_core::bench::scope("fx_texture_groups");
        // A bind group per egui texture (and sampler).
        self.frame += 1;
        self.sync_oom_pressure();
        // (effects' textures unused for a while are let go)
        let frame = self.frame;
        // (let-go copies and bind groups are freed on another thread:
        // freeing a large texture costs an integrated GPU's driver tens of
        // milliseconds)
        let gone_mips: Vec<_> = self.mips.extract_if(|_, entry| frame - entry.used >= 300).collect();
        let egui = rs.renderer.read();
        let gone_groups: Vec<_> = self.tex_groups.extract_if(|_, (_, _, used)| frame - *used >= 300).collect();
        if !gone_groups.is_empty() {
            egui_wgpu::prewarm::drop_gpu_later(gone_groups);
        }
        // The mip copies are this pass's own: destroyed on the drop thread,
        // about 8 MB a frame (wgpu holds its device lock while the driver
        // frees, so many at once still stall this thread), and only those no
        // kept bind group samples.
        for (tex, entry) in gone_mips {
            let sampled = self.tex_groups.values().any(|(t, _, _)| *t == tex);
            self.mips_release.push_back((entry.texture, !sampled));
        }
        let mut budget: u64 = if self.mips_release.len() > 8 { 32 << 20 } else { 16 << 20 };
        let mut first = true;
        while let Some((copy, _)) = self.mips_release.front() {
            let size = copy.size();
            let bytes = u64::from(size.width) * u64::from(size.height) * 16 / 3;
            if !first && bytes > budget {
                break;
            }
            first = false;
            budget = budget.saturating_sub(bytes);
            let (copy, destroy) = self.mips_release.pop_front().expect("front");
            if destroy {
                egui_wgpu::prewarm::destroy_later(vec![copy], ());
            } else {
                egui_wgpu::prewarm::drop_gpu_later(copy);
            }
        }
        // (kept from frame to frame while egui's texture for the id is the
        // same one: making the bind groups again each frame was most of
        // this pass's CPU time)
        let mut group = |this: &mut Self, id: egui::TextureId, wrap: bool| -> Option<wgpu::BindGroup> {
            let entry = egui.texture(&id);
            let nearest = !wrap
                && entry.and_then(|t| t.options).is_some_and(|o| o.magnification == egui::TextureFilter::Nearest);
            let (tex, native_gen) = match entry.and_then(|t| t.texture.clone()) {
                Some(t) => (t, None),
                None => {
                    let (t, g) = native(id)?;
                    (t, Some(g))
                }
            };
            let native_mipped = tex.mip_level_count() > 1;
            let mipped = !native_mipped
                && !nearest
                && tex.size().width.max(tex.size().height) > 1
                && crate::gpu_caps::world_gui_mips_budget() > 0;
            let revision = if let Some(generation) = native_gen {
                TextureRevision::Native(generation)
            } else if id == egui::TextureId::default() {
                this.font_texture_update.map_or(TextureRevision::UntrackedAtlas(frame), |(revision, _)| TextureRevision::Atlas(revision))
            } else {
                TextureRevision::Static
            };
            if let Some((t, bg, used)) = this.tex_groups.get_mut(&(id, wrap, nearest)) {
                if *t == tex {
                    let bg = bg.clone();
                    let first = std::mem::replace(used, frame) != frame;
                    if first && mipped {
                        this.mipped(device, encoder, &tex, revision);
                    }
                    return Some(bg);
                }
            }
            // (a static image's mip copy is made on another thread the first
            // time it is drawn; until it is, it draws as an image still
            // loading does: not at all. Fixed-step runs make it here.)
            const MAX_IN_FLIGHT_MIPS: usize = 4;
            if mipped
                && revision == TextureRevision::Static
                && !this.mips.contains_key(&tex)
                && !roblox_editor_core::sim_clock::on()
                && !crate::gpu_caps::single_context_backend(device)
                && !crate::gpu_health::oom_seen()
                && (this.mips_making.contains_key(&tex)
                    || (this.mips_making.len() < MAX_IN_FLIGHT_MIPS
                        && this.mips_vram_bytes().saturating_add(mip_tex_bytes(&tex))
                            <= crate::gpu_caps::world_gui_mips_budget()))
            {
                match this.mips_making.get(&tex).map(|(rx, _)| rx.try_recv()) {
                    Some(Ok((copy, view))) => {
                        this.mips_making.remove(&tex);
                        this.mips.insert(tex.clone(), MipCopy::new(copy, view, frame, revision));
                    }
                    Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return None,
                    Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                        this.mips_making.remove(&tex);
                    }
                    None => {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let (device, queue) = (device.clone(), rs.queue.clone());
                        let (copy_pipeline, pipeline, bgl) = (this.mip_copy_pipeline.clone(), this.mip_pipeline.clone(), this.mip_bgl.clone());
                        let source = tex.clone();
                        let need = mip_tex_bytes(&tex);
                        let made = crate::own_thread::spawn("gui-mips", None, move || {
                            // (GPU objects drop before the hold: render_thread::quiesce)
                            let Some(_gpu) = crate::render_thread::gpu_work() else { return };
                            let (device, queue, copy_pipeline, pipeline, bgl, source, tx) = (device, queue, copy_pipeline, pipeline, bgl, source, tx);
                            let size = source.size();
                            let key = mip_copy_key(size.width, size.height);
                            let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                            let copy = device.create_texture(&wgpu::TextureDescriptor {
                                label: Some("world gui effect texture"),
                                size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
                                mip_level_count: key.mip_levels,
                                sample_count: 1,
                                dimension: wgpu::TextureDimension::D2,
                                format: key.format,
                                usage: key.usage,
                                view_formats: &[],
                            });
                            if let Some(err) = crate::gpu_caps::pop_error_scope(oom) {
                                crate::gpu_health::mark_oom("world gui effect texture", &err.to_string());
                                return;
                            }
                            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("world gui mips") });
                            draw_mips(&device, &mut enc, &copy_pipeline, &pipeline, &bgl, &source, &copy, None, None);
                            queue.submit([enc.finish()]);
                            let view = copy.create_view(&Default::default());
                            let _ = tx.send((copy, view));
                        });
                        if made {
                            this.mips_making.insert(tex.clone(), (rx, need));
                            return None;
                        }
                    }
                }
            }
            let val = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let (view, sampler) = if nearest {
                (tex.create_view(&Default::default()), &this.sampler_nearest)
            } else if native_mipped {
                (tex.create_view(&Default::default()), if wrap { &this.sampler_mip_wrap } else { &this.sampler_mip })
            } else if mipped {
                (this.mipped(device, encoder, &tex, revision), if wrap { &this.sampler_mip_wrap } else { &this.sampler_mip })
            } else {
                (tex.create_view(&Default::default()), if wrap { &this.sampler_wrap } else { &this.sampler })
            };
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("world gui texture"),
                layout: &this.tex_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            });
            if crate::gpu_caps::pop_error_scope(val).is_some() {
                if mipped { this.release_unbound_mips(&tex); }
                return Some(this.white.clone());
            }
            if let Some((old_tex, old_bg, _)) = this.tex_groups.insert((id, wrap, nearest), (tex.clone(), bg.clone(), frame)) {
                if old_tex != tex {
                    egui_wgpu::prewarm::drop_gpu_later(old_bg);
                    // Release a replaced texture's mip copy immediately (e.g. a grown
                    // font atlas) if no other cached bind group still samples it.
                    this.release_unbound_mips(&old_tex);
                }
            }
            Some(bg)
        };
        // SurfaceGuis: the meshes new this frame staged into the kept buffer.
        let mut surfaces = self.surface.prepare(batches, |slot, n| {
            ensure_buf(device, slot, wgpu::BufferUsages::VERTEX, n * std::mem::size_of::<SurfaceVertex>()) / std::mem::size_of::<SurfaceVertex>()
        });
        let mut vertices = std::mem::take(&mut self.scratch_vertices);
        let mut indices = std::mem::take(&mut self.scratch_indices);
        let mut draws = std::mem::take(&mut self.scratch_draws);
        vertices.clear();
        indices.clear();
        draws.clear();
        self.scratch_maps.clear();
        // (the texture of the last draw when it is a SurfaceGui's: runs of
        // several GUIs with one texture are one draw)
        let mut surface_texture = None;
        for b in batches {
            let Some(id) = b.texture else { continue };
            if let Some(run) = &b.surface {
                if !surfaces {
                    continue;
                }
                let start = indices.len() as u32;
                let kind = Kind::Surface(self.surface.indices(run, &mut indices));
                let end = indices.len() as u32;
                if end == start {
                    continue;
                }
                if let Some(last) = draws.last_mut().filter(|d| d.0 == kind && d.3 == start && surface_texture == Some((id, b.wrap))) {
                    last.3 = end;
                    continue;
                }
                let Some(bg) = group(self, id, b.wrap) else {
                    indices.truncate(start as usize);
                    continue;
                };
                draws.push((kind, bg, start, end, 0));
                surface_texture = Some((id, b.wrap));
                continue;
            }
            if b.indices.is_empty() {
                continue;
            }
            let Some(bg) = group(self, id, b.wrap) else { continue };
            let base = vertices.len() as u32;
            let start = indices.len() as u32;
            vertices.extend_from_slice(&b.vertices);
            indices.extend(b.indices.iter().map(|i| base + i));
            draws.push((Kind::Gui, bg, start, indices.len() as u32, 0));
            surface_texture = None;
        }
        // Scene effects in transparent draw order. (An untextured effect
        // reads egui's white texel: a 1×1 white texture, not the font
        // atlas, whose mips would be refilled every frame for it.)
        for (at, d) in f.interleaved(parts, base) {
            let bg = if d.texture == egui::TextureId::default() { Some(self.white.clone()) } else { group(self, d.texture, d.wrap) };
            let Some(bg) = bg else { continue };
            let kind = match d.kind {
                FxKind::Strip => Kind::Strip,
                FxKind::Particles => Kind::Particles,
                FxKind::Sparkles => Kind::Sparkles,
                FxKind::CurveAdd => Kind::CurveAdd,
                FxKind::CurveCrazy => Kind::CurveCrazy,
                FxKind::CurveModulate => Kind::CurveModulate,
                FxKind::Layered(first, maps) => {
                    let maps = maps.map(|m| m.and_then(|m| group(self, m, true)).unwrap_or_else(|| self.white.clone()));
                    self.scratch_maps.push(maps);
                    Kind::Layered(first, self.scratch_maps.len() as u32 - 1)
                }
            };
            draws.push((kind, bg, d.start, d.end, at));
        }
        drop(texture_groups);
        drop(egui);
        self.scratch_vertices = vertices;
        self.scratch_indices = indices;
        self.scratch_draws = draws;
        if self.scratch_draws.is_empty() {
            return None;
        }
        // Size all vertex/index/storage buffers BEFORE touching `self.staging`,
        // so an OutOfMemory abort never leaves unfinished staging chunks or
        // invalid buffer copies in `encoder`. If any buffer cannot fit the full
        // frame under tight VRAM, clamp only that buffer's draws instead of
        // dropping every particle emitter, beam, trail, and world GUI.
        let st = wgpu::BufferUsages::STORAGE;
        let (v, i) = (wgpu::BufferUsages::VERTEX, wgpu::BufferUsages::INDEX);
        let pad = [FxGlass::default()];
        let mut uniform_glass = [FxGlass::default(); UNIFORM_MAX_GLASS];
        let mut uniform_glass_idx = [0u32; UNIFORM_MAX_GLASS_IDX];
        let (raw_glass, raw_glass_idx): (&[u8], &[u8]) = if self.storage_buffers {
            (
                bytemuck::cast_slice(if f.glass.is_empty() { &pad } else { &f.glass }),
                bytemuck::cast_slice(if f.glass_idx.is_empty() { &[0u32][..] } else { &f.glass_idx }),
            )
        } else {
            let n_glass = f.glass.len().min(UNIFORM_MAX_GLASS);
            uniform_glass[..n_glass].copy_from_slice(&f.glass[..n_glass]);
            let n_idx = f.glass_idx.len().min(UNIFORM_MAX_GLASS_IDX);
            uniform_glass_idx[..n_idx].copy_from_slice(&f.glass_idx[..n_idx]);
            (
                bytemuck::cast_slice(&uniform_glass),
                bytemuck::cast_slice(&uniform_glass_idx),
            )
        };
        let prev = &mut self.previous_fx;
        let (g0_cap, g1_cap, b0_cap, b1_cap, b2_cap, b3_cap, b4_cap, b5_cap) = {
            let [g0, g1] = &mut self.glass;
            let [b0, b1, b2, b3, b4, b5] = &mut self.bufs;
            let (g0_cap, g1_cap) = if self.storage_buffers {
                (
                    ensure_fx_buf(device, g0, &mut prev.glass, st, raw_glass.len()),
                    ensure_fx_buf(device, g1, &mut prev.glass_idx, st, raw_glass_idx.len()),
                )
            } else {
                (
                    ensure_fixed_uniform_buf(device, g0, raw_glass.len()),
                    ensure_fixed_uniform_buf(device, g1, raw_glass_idx.len()),
                )
            };
            let (b0_cap, b1_cap) = if self.scratch_indices.is_empty() {
                (0, 0)
            } else {
                (
                    ensure_buf(device, b0, v, std::mem::size_of_val(self.scratch_vertices.as_slice())),
                    ensure_buf(device, b1, i, std::mem::size_of_val(self.scratch_indices.as_slice())),
                )
            };
            let b2_cap = ensure_fx_buf(device, b2, &mut prev.vertices, v, std::mem::size_of_val(f.strips.as_slice()));
            let b3_cap = ensure_fx_buf(device, b3, &mut prev.indices, i, std::mem::size_of_val(f.indices.as_slice()));
            let b4_cap = ensure_fx_buf(device, b4, &mut prev.particles, v, std::mem::size_of_val(f.particles.as_slice()));
            let b5_cap = ensure_fx_buf(device, b5, &mut prev.layers, v, std::mem::size_of_val(f.layers.as_slice()));
            (g0_cap, g1_cap, b0_cap, b1_cap, b2_cap, b3_cap, b4_cap, b5_cap)
        };
        let min_g0 = if self.storage_buffers { std::mem::size_of::<FxGlass>() } else { raw_glass.len() };
        let min_g1 = if self.storage_buffers { std::mem::size_of::<u32>() } else { raw_glass_idx.len() };
        if g0_cap < min_g0 || g1_cap < min_g1 {
            self.scratch_draws.clear();
            return None;
        }
        let place_bytes = self.surface.placement_bytes();
        if surfaces && (self.places.size() as usize) < place_bytes {
            let mut grown = None;
            let usage = if self.storage_buffers { st } else { wgpu::BufferUsages::UNIFORM };
            ensure_buf(device, &mut grown, usage, place_bytes);
            match grown {
                Some(b) if b.size() as usize >= place_bytes => self.places = b,
                _ => surfaces = false,
            }
        }
        let glass_bytes: &[u8] = if raw_glass.len() <= g0_cap && raw_glass_idx.len() <= g1_cap {
            raw_glass
        } else {
            bytemuck::cast_slice(&pad)
        };
        let glass_idx_bytes: &[u8] = if raw_glass.len() <= g0_cap && raw_glass_idx.len() <= g1_cap {
            raw_glass_idx
        } else {
            bytemuck::cast_slice(&[0u32][..])
        };
        let gui_v_count = (b0_cap / std::mem::size_of::<GuiVertex>()).min(self.scratch_vertices.len());
        let gui_i_count = (b1_cap / std::mem::size_of::<u32>()).min(self.scratch_indices.len());
        let strip_v_count = (b2_cap / std::mem::size_of::<FxVertex>()).min(f.strips.len());
        let strip_i_count = (b3_cap / std::mem::size_of::<u32>()).min(f.indices.len());
        let part_count = (b4_cap / std::mem::size_of::<FxParticle>()).min(f.particles.len());
        let layer_count = (b5_cap / std::mem::size_of::<FxLayer>()).min(f.layers.len());

        // Clamp/filter draw ranges to uploaded buffer bounds so out-of-bounds
        // GPU draws can never happen even under severe VRAM pressure.
        let vertices_len = self.scratch_vertices.len();
        let scratch_indices = &self.scratch_indices;
        self.scratch_draws.retain_mut(|(kind, _, start, end, _)| match kind {
            Kind::Gui => {
                if *end as usize > gui_i_count {
                    return false;
                }
                if gui_v_count < vertices_len {
                    scratch_indices[*start as usize..*end as usize].iter().all(|&idx| (idx as usize) < gui_v_count)
                } else {
                    true
                }
            }
            Kind::Surface(_) => surfaces && *end as usize <= gui_i_count,
            Kind::Strip => {
                if *end as usize > strip_i_count {
                    return false;
                }
                if strip_v_count < f.strips.len() {
                    f.indices[*start as usize..*end as usize].iter().all(|&idx| (idx as usize) < strip_v_count)
                } else {
                    true
                }
            }
            Kind::Particles | Kind::Sparkles | Kind::CurveAdd | Kind::CurveCrazy | Kind::CurveModulate => {
                *end = (*end).min(part_count as u32);
                *start < *end
            }
            Kind::Layered(first, _) => {
                *end = (*end).min(part_count as u32).min(*start + (layer_count as u32).saturating_sub(*first));
                *start < *end
            }
        });
        if self.scratch_draws.is_empty() {
            return None;
        }
        // WebKit's WebGPU (iOS/macOS Safari) rejects `queue.submit` with
        // `Validation failure.` when a `StagingBelt` encodes multiple
        // `copyBufferToBuffer` commands from a still-mapped `mappedAtCreation`
        // chunk and schedules `map_buffer_on_submit`. Use `queue.write_buffer`
        // directly on `wasm32` (zero mapped staging chunks, also lower VRAM).
        let direct_queue = self.direct_queue;
        let queue = &rs.queue;
        let (Some(g0), Some(g1)) = (&self.glass[0], &self.glass[1]) else {
            self.scratch_draws.clear();
            return None;
        };
        let vert_bytes: &[u8] = bytemuck::cast_slice(&self.scratch_vertices[..gui_v_count]);
        let idx_bytes: &[u8] = bytemuck::cast_slice(&self.scratch_indices[..gui_i_count]);
        let strip_bytes: &[u8] = bytemuck::cast_slice(&f.strips[..strip_v_count]);
        let strip_idx_bytes: &[u8] = bytemuck::cast_slice(&f.indices[..strip_i_count]);
        let part_bytes: &[u8] = bytemuck::cast_slice(&f.particles[..part_count]);
        let layer_bytes: &[u8] = bytemuck::cast_slice(&f.layers[..layer_count]);
        let slot = usize::from(fx_any);
        {
            let _scope = roblox_editor_core::bench::scope("fx_tone_write");
            let data = bytemuck::cast_slice(&u);
            if !fx_any || changed(&mut prev.uniforms, data, 4096) {
                stage(&mut self.staging, queue, direct_queue, &self.tone_buf[slot], encoder, data);
            }
        }
        let glass_upload = roblox_editor_core::bench::scope("fx_glass_upload");
        // (storage bindings can't be empty)
        if fx_any && changed(&mut prev.glass, glass_bytes, 4096) {
            stage(&mut self.staging, queue, direct_queue, g0, encoder, glass_bytes);
        }
        if fx_any && changed(&mut prev.glass_idx, glass_idx_bytes, 4096) {
            stage(&mut self.staging, queue, direct_queue, g1, encoder, glass_idx_bytes);
        }
        drop(glass_upload);
        let surface = refractive_depth.unwrap_or(depth);
        let views = [depth, &self.sun_atlas, &self.sun_grid, &self.local_grid, surface];
        let buffers = [&self.lights, g0, g1, &self.places];
        let depth_bg = {
            let _bind = roblox_editor_core::bench::scope("fx_depth_binding");
            if self.depth_binding[slot].as_ref().is_none_or(|cached| {
                !cached.views.iter().eq(views) || !cached.buffers.iter().eq(buffers)
            }) {
                self.depth_binding[slot] = Some(DepthBinding {
                    views: views.map(Clone::clone),
                    buffers: buffers.map(Clone::clone),
                    group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("world gui depth"),
                        layout: &self.depth_bgl,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(depth) },
                            wgpu::BindGroupEntry { binding: 1, resource: self.tone_buf[slot].as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.sun_atlas) },
                            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sun_sampler) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.sun_grid) },
                            wgpu::BindGroupEntry { binding: 5, resource: self.lights.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 6, resource: g0.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 7, resource: g1.as_entire_binding() },
                            wgpu::BindGroupEntry {
                                binding: 8,
                                resource: if self.storage_buffers {
                                    self.places.as_entire_binding()
                                } else {
                                    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &self.places, offset: 0, size: wgpu::BufferSize::new(PLACE_PAGE_BYTES as u64),
                                    })
                                },
                            },
                            wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&self.local_grid) },
                            wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(surface) },
                            wgpu::BindGroupEntry {
                                binding: 11,
                                resource: wgpu::BindingResource::Sampler(self.depth_sampler.as_ref().unwrap_or(&self.sampler)),
                            },
                        ][..11 + usize::from(self.depth_sampler.is_some())],
                    }),
                });
            }
            self.depth_binding[slot].as_ref().expect("depth bindings initialized").group.clone()
        };
        let _buffers = roblox_editor_core::bench::scope("fx_draw_buffer_upload");
        let [b0, b1, b2, b3, b4, b5] = &self.bufs;
        if !self.scratch_indices.is_empty() {
            let _upload = roblox_editor_core::bench::scope("gui_world_mesh_upload");
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b0, vert_bytes);
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b1, idx_bytes);
        }
        if changed(&mut prev.vertices, strip_bytes, 256 << 10) {
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b2, strip_bytes);
        }
        if changed(&mut prev.indices, strip_idx_bytes, 32 << 10) {
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b3, strip_idx_bytes);
        }
        if changed(&mut prev.particles, part_bytes, 32 << 10) {
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b4, part_bytes);
        }
        if changed(&mut prev.layers, layer_bytes, 32 << 10) {
            fill_existing(&mut self.staging, queue, direct_queue, encoder, b5, layer_bytes);
        }
        if !self.surface.pending.is_empty() {
            let _upload = roblox_editor_core::bench::scope("gui_surface_upload");
            roblox_editor_core::bench::add("count: gui_surface_new_verts", self.surface.pending.len() as f64, 1);
            let data: &[u8] = bytemuck::cast_slice(&self.surface.pending);
            if let (Some(buf), Some(size)) = (&self.surface.buf, wgpu::BufferSize::new(data.len() as u64)) {
                let at = (self.surface.write_at * std::mem::size_of::<SurfaceVertex>()) as u64;
                if direct_queue {
                    queue.write_buffer(buf, at, data);
                } else {
                    self.staging.write_buffer(encoder, buf, at, size).copy_from_slice(data);
                }
                self.surface.flushed();
            }
        }
        if surfaces {
            stage(&mut self.staging, queue, direct_queue, &self.places, encoder, bytemuck::cast_slice(&self.surface.places));
        }
        if !direct_queue {
            self.staging.finish_and_recall_on_submit(encoder);
        }
        Some(Upload { depth_bg })
    }

    fn clear_scratch(&mut self) {
        const MAX_VERTS_CAP: usize = 131_072;
        const MAX_INDICES_CAP: usize = 262_144;
        const MAX_DRAWS_CAP: usize = 4_096;
        self.scratch_maps.clear();
        self.scratch_draws.clear();
        if self.scratch_draws.capacity() > MAX_DRAWS_CAP {
            self.scratch_draws.shrink_to(MAX_DRAWS_CAP);
        }
        self.scratch_vertices.clear();
        if self.scratch_vertices.capacity() > MAX_VERTS_CAP {
            self.scratch_vertices.shrink_to(MAX_VERTS_CAP);
        }
        self.scratch_indices.clear();
        if self.scratch_indices.capacity() > MAX_INDICES_CAP {
            self.scratch_indices.shrink_to(MAX_INDICES_CAP);
        }
    }

    fn record(&self, pass: &mut wgpu::RenderPass<'_>, shown: bool, up: &Upload, range: std::ops::Range<usize>) {
        let (gui, surface) = if shown { (Pipe::Gui, Pipe::Surface) } else { (Pipe::SceneGui, Pipe::SceneSurface) };
        let mut page = 0;
        pass.set_bind_group(0, &up.depth_bg, if self.storage_buffers { &[] } else { &[0] });
        let mut bound = None;
        for (kind, bg, start, end, _) in &self.scratch_draws[range] {
            if bound != Some(*kind) {
                let [b0, b1, b2, b3, b4, b5] = &self.bufs;
                match kind {
                    Kind::Gui => {
                        let (Some(vb), Some(ib)) = (b0, b1) else { continue };
                        pass.set_pipeline(self.pipes.get(gui));
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    Kind::Surface(offset) => {
                        let (Some(vb), Some(ib)) = (&self.surface.buf, b1) else { continue };
                        if page != *offset {
                            pass.set_bind_group(0, &up.depth_bg, &[*offset]);
                            page = *offset;
                        }
                        if !matches!(bound, Some(Kind::Surface(_))) {
                            pass.set_pipeline(self.pipes.get(surface));
                            pass.set_vertex_buffer(0, vb.slice(..));
                            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        }
                    }
                    Kind::Strip => {
                        let (Some(vb), Some(ib)) = (b2, b3) else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::Strip));
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    Kind::Particles => {
                        let Some(vb) = b4 else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::Particles));
                        pass.set_vertex_buffer(0, vb.slice(..));
                    }
                    Kind::Layered(first, maps) => {
                        let (Some(vb), Some(layers)) = (b4, b5) else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::Layered));
                        pass.set_vertex_buffer(0, vb.slice(u64::from(*start) * std::mem::size_of::<FxParticle>() as u64..));
                        pass.set_vertex_buffer(1, layers.slice(u64::from(*first) * std::mem::size_of::<FxLayer>() as u64..));
                        let [detail, warp] = &self.scratch_maps[*maps as usize];
                        pass.set_bind_group(2, detail, &[]);
                        pass.set_bind_group(3, warp, &[]);
                    }
                    Kind::Sparkles => {
                        let Some(vb) = b4 else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::Sparkles));
                        pass.set_vertex_buffer(0, vb.slice(..));
                    }
                    Kind::CurveAdd => {
                        let Some(vb) = b4 else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::CurveAdd));
                        pass.set_vertex_buffer(0, vb.slice(..));
                    }
                    Kind::CurveCrazy => {
                        let Some(vb) = b4 else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::CurveCrazy));
                        pass.set_vertex_buffer(0, vb.slice(..));
                    }
                    Kind::CurveModulate => {
                        let Some(vb) = b4 else { continue };
                        pass.set_pipeline(self.pipes.get(Pipe::CurveModulate));
                        pass.set_vertex_buffer(0, vb.slice(..));
                    }
                }
                bound = Some(*kind);
            }
            pass.set_bind_group(1, bg, &[]);
            let tris = match kind {
                Kind::Particles | Kind::Sparkles | Kind::CurveAdd | Kind::CurveCrazy | Kind::CurveModulate | Kind::Layered(..) => {
                    2 * (end - start)
                }
                _ => (end - start) / 3,
            };
            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::UI3D, 1, tris as u64);
            match kind {
                Kind::Particles | Kind::Sparkles | Kind::CurveAdd | Kind::CurveCrazy | Kind::CurveModulate => {
                    pass.draw(0..6, *start..*end)
                }
                Kind::Layered(..) => pass.draw(0..6, 0..*end - *start),
                _ => pass.draw_indexed(*start..*end, 0, 0..1),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_scene(
        &mut self,
        rs: &egui_wgpu::RenderState,
        enc: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        refractive_depth: Option<&wgpu::TextureView>,
        frame: &FxFrame,
        parts: &[f32],
        base: u32,
        fog: [f32; 4],
        fog_rgb: [f32; 3],
        exposure: f32,
    ) -> Option<Upload> {
        let _b = roblox_editor_core::bench::scope("fx_upload");
        self.upload(rs, enc, depth, &[], Some(frame), refractive_depth, parts, base, None, fog, fog_rgb, exposure)
    }

    pub(crate) fn scene_slots(&self) -> impl Iterator<Item = u32> + '_ {
        self.scratch_draws.iter().map(|d| d.4)
    }

    pub(crate) fn record_scene(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        effects: &Upload,
        range: std::ops::Range<usize>,
    ) {
        self.record(pass, false, effects, range);
    }

    /// Draws the world GUIs among `batches` onto `target` (the shown view),
    /// tested against `depth`. Effects go through `record_scene`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        rs: &egui_wgpu::RenderState,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        batches: &[GuiBatch],
        tone_curve: Option<[f32; 5]>,
        fog: [f32; 4],
        fog_rgb: [f32; 3],
    ) {
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("world gui") });
        let Some(up) = self.upload(rs, &mut enc, depth, batches, None, None, &[], 0, tone_curve, fog, fog_rgb, 1.0) else { return };
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world gui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.record(&mut pass, true, &up, 0..self.scratch_draws.len());
        }
        self.clear_scratch();
        crate::gpu_timing::submit(&rs.device, &rs.queue, "gpu: world gui", [enc]);
    }

    /// Draws world GUIs directly into the scene's R10G10B10A2
    /// sqrt-encoded buffer `hdr` (before postprocessing), recorded into `enc`.
    #[allow(clippy::too_many_arguments)]
    pub fn effects(
        &mut self,
        rs: &egui_wgpu::RenderState,
        enc: &mut wgpu::CommandEncoder,
        hdr: &wgpu::TextureView,
        size: [u32; 2],
        depth: &wgpu::TextureView,
        batches: &[GuiBatch],
        tone_curve: Option<[f32; 5]>,
        fog: [f32; 4],
        fog_rgb: [f32; 3],
        exposure: f32,
    ) {
        if batches.iter().all(GuiBatch::is_empty) {
            return;
        }
        let _ = size;
        self.sync_oom_pressure();
        let up = {
            let _b = roblox_editor_core::bench::scope("fx_upload");
            self.upload(rs, enc, depth, batches, None, None, &[], 0, tone_curve, fog, fog_rgb, exposure)
        };
        let Some(up) = up else { return };
        let _b = roblox_editor_core::bench::scope("fx_encode");
        // The main scene target (`hdr`) is already Studio's R10G10B10A2_UNORM
        // sqrt-encoded buffer, so world GUIs and effects blend directly into it
        // with zero intermediate texture VRAM or encode/decode passes.
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("effects"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: hdr,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.record(&mut pass, false, &up, 0..self.scratch_draws.len());
        }
        self.clear_scratch();
        crate::gpu_timing::mark(enc, "gpu: world gui effects");
    }
}
