use super::*;

// WebGL2 texelFetch without a sampler inherits the texture's linear filters.
// A non-comparison depth texture then reads as zero. Give both scene and
// refractive depth a nearest sampler and address the same pixel at level 0.
pub(super) fn gl_depth_sampling(source: String) -> String {
    let mut source = source;
    for (name, pos) in [("scene_depth", "in.pos"), ("refractive_depth", "pos")] {
        let load = format!("textureLoad({name}, vec2<i32>(floor({pos}.xy)), 0).x");
        let uv = format!("(floor({pos}.xy) + vec2<f32>(0.5)) / vec2<f32>(textureDimensions({name}))");
        source = source.replace(&load, &format!("textureSampleLevel({name}, depth_sampler, {uv}, 0.0).x"));
    }
    source.insert_str(0, "@group(0) @binding(11) var depth_sampler: sampler;\n");
    source
}

impl WorldGuiPass {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: wgpu::TextureFormat,
        samples: u32,
        storage_buffers: bool,
    ) -> Self {
        let storage_buffers = storage_buffers && device.limits().max_storage_buffers_per_shader_stage >= 4;
        let mut source = if samples == 1 { SHADER.replace("texture_depth_multisampled_2d", "texture_depth_2d") } else { SHADER.to_owned() };
        if !storage_buffers {
            source = source
                .replace(
                    "@group(0) @binding(5) var<storage, read> lights: array<Light>;",
                    "@group(0) @binding(5) var<uniform> lights: array<Light, 64>;",
                )
                .replace(
                    "@group(0) @binding(6) var<storage, read> glass: array<Glass>;",
                    "@group(0) @binding(6) var<uniform> glass: array<Glass, 64>;",
                )
                .replace(
                    "@group(0) @binding(7) var<storage, read> glass_idx: array<u32>;",
                    "@group(0) @binding(7) var<uniform> glass_idx: array<vec4<u32>, 64>;",
                )
                .replace(
                    "@group(0) @binding(8) var<storage, read> places: array<Place>;",
                    "@group(0) @binding(8) var<uniform> places: array<Place, 128>;",
                )
                .replace(
                    "let n = u32(tone.amb.w);",
                    "let n = min(u32(tone.amb.w), 64u);",
                )
                .replace(
                    "let g = glass[glass_idx[list.x + i]];",
                    "let slot = list.x + i; if (slot >= 256u) { break; } let gi = glass_idx[slot >> 2u][slot & 3u]; if (gi >= 64u) { continue; } let g = glass[gi];",
                );
        }
        let source = crate::gpu_caps::shader_for(device, &source);
        let gl = crate::gpu_caps::depth_loads_as_float(device);
        let source = if gl { gl_depth_sampling(source) } else { source };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("world gui"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "const EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\nconst EVSM_SHADOW_BIAS: f32 = {:?};\nconst EVSM_BLEED_CUT: f32 = {:?};\n{}{source}",
                    roblox_editor_core::mech::EVSM_POS_EXP,
                    roblox_editor_core::mech::EVSM_NEG_EXP,
                    roblox_editor_core::mech::EVSM_SHADOW_BIAS,
                    roblox_editor_core::mech::EVSM_BLEED_CUT,
                    fx_constants(),
                )
                .into(),
            ),
        });
        let fx_buf_binding = if storage_buffers {
            wgpu::BufferBindingType::Storage { read_only: true }
        } else {
            wgpu::BufferBindingType::Uniform
        };
        let depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world gui depth"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: crate::gpu_caps::depth_sample_type(device),
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: samples > 1,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }, count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false }, count: None,
                },
                // The frame's local lights (render.rs lights_buf).
                wgpu::BindGroupLayoutEntry {
                    binding: 5, visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: fx_buf_binding, has_dynamic_offset: false, min_binding_size: None }, count: None,
                },
                // Effects: the glass in view, and each effect's list of it.
                wgpu::BindGroupLayoutEntry {
                    binding: 6, visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: fx_buf_binding, has_dynamic_offset: false, min_binding_size: None }, count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7, visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: fx_buf_binding, has_dynamic_offset: false, min_binding_size: None }, count: None,
                },
                // SurfaceGuis' placements (SurfacePlace) by slot.
                wgpu::BindGroupLayoutEntry {
                    binding: 8, visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: fx_buf_binding, has_dynamic_offset: false, min_binding_size: None }, count: None,
                },
                // Studio LightMapTexture (s6): 3D voxel local light radiance.
                wgpu::BindGroupLayoutEntry {
                    binding: 9, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false }, count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 10, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: crate::gpu_caps::depth_sample_type(device),
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: samples > 1,
                    }, count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 11, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering), count: None,
                },
            ][..11 + usize::from(gl)],
        });
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world gui texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world gui"),
            bind_group_layouts: &[Some(&depth_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32x2, 3 => Unorm8x4, 4 => Float32x3, 5 => Float32, 6 => Float32x3, 7 => Float32x2];
        let strip_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x3, 3 => Unorm8x4, 4 => Float32x2, 5 => Float32x4, 6 => Float32x3, 7 => Uint32x2, 8 => Float32x4, 9 => Float32];
        let particle_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x3, 3 => Float32, 4 => Float32x3, 5 => Float32, 6 => Float32x2, 7 => Float32x2, 8 => Float32x2, 9 => Unorm8x4, 11 => Float32x4, 12 => Float32x3, 13 => Uint32x2];
        let surface_attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint32];
        let gui_into = |label: &str, vs_entry: &str, stride: usize, attributes: &[wgpu::VertexAttribute]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs_entry),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: stride as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        // egui's premultiplied blending.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: crate::pipeline_cache::current(),
            })
        };
        let pipeline = gui_into("world gui", "vs", std::mem::size_of::<GuiVertex>(), &attrs);
        let surface_pipeline = gui_into("world gui surfaces", "vs_surface", std::mem::size_of::<SurfaceVertex>(), &surface_attrs);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world gui"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sampler_wrap = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world gui wrap"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let tone_buf = ["world gui tone", "scene effects tone"].map(|label| device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: 736,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        let mip_sampler_desc = |wrap: bool| wgpu::SamplerDescriptor {
            label: Some("world gui effects"),
            address_mode_u: if wrap { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge },
            address_mode_v: if wrap { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge },
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        };
        let sampler_mip = device.create_sampler(&mip_sampler_desc(false));
        let sampler_mip_wrap = device.create_sampler(&mip_sampler_desc(true));
        let mip_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("world gui mip build"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mip_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("world gui mips"),
            source: wgpu::ShaderSource::Wgsl(MIP_SHADER.into()),
        });
        let mip_bgl = tex_bgl.clone();
        let mip_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world gui mips"),
            bind_group_layouts: &[Some(&mip_bgl)],
            immediate_size: 0,
        });
        let mip_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("world gui mips"),
            layout: Some(&mip_layout),
            vertex: wgpu::VertexState {
                module: &mip_module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &mip_module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        // Effects share the scene's read-only depth attachment, sample count
        // and color target. World GUIs still draw into the resolved scene.
        let fx_with = |label: &str, format: wgpu::TextureFormat, vs_entry: &str, fs_entry: &str, layout: &wgpu::PipelineLayout, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
            let scene = fs_entry != "fs_fx_gui";
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs_entry),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::Zero,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: scene.then_some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: if scene { samples } else { 1 }, ..Default::default() },
                multiview_mask: None,
                cache: crate::pipeline_cache::current(),
            })
        };
        let fx_into = |label: &str, format: wgpu::TextureFormat, vs_entry: &str, fs_entry: &str, stride: usize, step: wgpu::VertexStepMode, attributes: &[wgpu::VertexAttribute]| {
            fx_with(label, format, vs_entry, fs_entry, &layout, &[Some(wgpu::VertexBufferLayout { array_stride: stride as u64, step_mode: step, attributes })])
        };
        let fx_pipeline = fx_into("world gui effects", FX_BUF_FORMAT, "vs", "fs_fx_gui", std::mem::size_of::<GuiVertex>(), wgpu::VertexStepMode::Vertex, &attrs);
        let strip_pipeline = fx_into("effects strips", FX_BUF_FORMAT, "vs_strip", "fs_fx_strip", std::mem::size_of::<FxVertex>(), wgpu::VertexStepMode::Vertex, &strip_attrs);
        let particle_pipeline = fx_into("effects particles", FX_BUF_FORMAT, "vs_particle", "fs_fx_particle", std::mem::size_of::<FxParticle>(), wgpu::VertexStepMode::Instance, &particle_attrs);
        let sparkles_pipeline = fx_into("effects sparkles", FX_BUF_FORMAT, "vs_sparkles", "fs_fx_sparkles", std::mem::size_of::<FxParticle>(), wgpu::VertexStepMode::Instance, &particle_attrs);
        let curve_add_pipeline = fx_into("effects curve add", FX_BUF_FORMAT, "vs_sparkles", "fs_fx_curve_add", std::mem::size_of::<FxParticle>(), wgpu::VertexStepMode::Instance, &particle_attrs);
        let curve_crazy_pipeline = fx_into("effects curve crazy", FX_BUF_FORMAT, "vs_sparkles", "fs_fx_curve_crazy", std::mem::size_of::<FxParticle>(), wgpu::VertexStepMode::Instance, &particle_attrs);
        let curve_modulate_pipeline = fx_into("effects curve modulate", FX_BUF_FORMAT, "vs_particle", "fs_fx_curve_modulate", std::mem::size_of::<FxParticle>(), wgpu::VertexStepMode::Instance, &particle_attrs);
        let layered_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world gui layered particles"),
            bind_group_layouts: &[Some(&depth_bgl), Some(&tex_bgl), Some(&tex_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });
        let layered_attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x2, 5 => Unorm8x4, 6 => Float32x4, 7 => Float32x3, 8 => Uint32x2];
        let layer_attrs = wgpu::vertex_attr_array![9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4];
        let per_particle = |stride: usize, attributes| Some(wgpu::VertexBufferLayout { array_stride: stride as u64, step_mode: wgpu::VertexStepMode::Instance, attributes });
        let layered_pipeline = fx_with("effects layered particles", FX_BUF_FORMAT, "vs_layered", "fs_fx_layered", &layered_layout, &[
            per_particle(std::mem::size_of::<FxParticle>(), &layered_attrs),
            per_particle(std::mem::size_of::<FxLayer>(), &layer_attrs),
        ]);
        let surface_pipelines = [
            surface_pipeline,
            fx_into("world gui surfaces effects", FX_BUF_FORMAT, "vs_surface", "fs_fx_gui", std::mem::size_of::<SurfaceVertex>(), wgpu::VertexStepMode::Vertex, &surface_attrs),
        ];
        let no_lights = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("effects no lights"),
            size: if storage_buffers {
                std::mem::size_of::<crate::render::LightRaw>() as u64
            } else {
                (crate::render::UNIFORM_MAX_LIGHTS * std::mem::size_of::<crate::render::LightRaw>()) as u64
            },
            usage: if storage_buffers {
                wgpu::BufferUsages::STORAGE
            } else {
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST
            },
            mapped_at_creation: false,
        });
        let white = {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("effects white"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                tex.as_image_copy(),
                &[255u8; 4],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: None },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
            let view = tex.create_view(&Default::default());
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("effects white"),
                layout: &tex_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
                ],
            })
        };
        WorldGuiPass {
            white,
            fx_pipeline,
            strip_pipeline,
            particle_pipeline,
            sparkles_pipeline,
            layered_pipeline,
            curve_add_pipeline,
            curve_crazy_pipeline,
            curve_modulate_pipeline,
            surface_pipelines,
            surface: SurfaceStore { slot_cap: (!storage_buffers).then_some(UNIFORM_MAX_PLACES), ..Default::default() },
            places: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("world gui surface places"),
                size: if storage_buffers {
                    std::mem::size_of::<SurfacePlace>() as u64
                } else {
                    (UNIFORM_MAX_PLACES * std::mem::size_of::<SurfacePlace>()) as u64
                },
                usage: if storage_buffers {
                    wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST
                } else {
                    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST
                },
                mapped_at_creation: false,
            }),
            lights: no_lights,
            n_lights: 0,
            storage_buffers,
            bufs: Default::default(),
            previous_fx: Default::default(),
            glass: Default::default(),
            tex_groups: Default::default(),
            font_texture_update: None,
            last_oom_epoch: crate::gpu_health::oom_epoch(),
            scratch_vertices: Vec::new(),
            scratch_indices: Vec::new(),
            scratch_draws: Vec::new(),
            scratch_maps: Vec::new(),
            sun_atlas: device.create_texture(&wgpu::TextureDescriptor {
                label: Some("unshadowed GUI fallback"), size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[],
            }).create_view(&Default::default()),
            sun_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("sun shadow cascades"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            sun_grid: device.create_texture(&wgpu::TextureDescriptor {
                label: Some("unshadowed beam grid fallback"), size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rg8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[],
            }).create_view(&Default::default()),
            local_grid: device.create_texture(&wgpu::TextureDescriptor {
                label: Some("unlit local grid fallback"), size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[],
            }).create_view(&Default::default()),
            lightgrid: [0.0; 4],
            sun_params: [0.0, 580.0, 0.05, 0.0],
            sun_cascades: Default::default(),
            gui_lighting: Default::default(),
            tone_buf,
            staging: wgpu::util::StagingBelt::new(device.clone(), 64 << 10),
            pipeline,
            depth_bgl,
            depth_sampler: gl.then(|| device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("world depth nearest"),
                ..Default::default()
            })),
            depth_binding: [None, None],
            tex_bgl,
            sampler,
            sampler_wrap,
            mips: Default::default(),
            mips_making: Default::default(),
            mips_release: Default::default(),
            mip_pipeline,
            mip_bgl,
            mip_sampler,
            sampler_mip,
            sampler_mip_wrap,
            frame: 0,
        }
    }
}
