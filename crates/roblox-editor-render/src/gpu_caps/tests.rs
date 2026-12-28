use super::*;

fn info(name: &str, backend: wgpu::Backend, device_type: wgpu::DeviceType) -> wgpu::AdapterInfo {
    wgpu::AdapterInfo {
        name: name.into(),
        vendor: 0,
        device: 0,
        device_type,
        device_pci_bus_id: String::new(),
        driver: String::new(),
        driver_info: String::new(),
        backend,
        subgroup_min_size: 0,
        subgroup_max_size: 0,
        transient_saves_memory: None,
        limit_bucket: None,
    }
}

#[test]
fn depth_loads_become_float_loads() {
    let src = "@group(0) @binding(0) var depth_tex: texture_depth_2d;\n@group(0) @binding(1) var ms: texture_depth_multisampled_2d;\nfn f(p: vec2<i32>) -> f32 { return textureLoad(depth_tex, p, 0) + textureLoad( ms, max(p, vec2<i32>(0)), i32(1)) + textureLoad(other, p, 0).x; }";
    let out = depth_as_float(src);
    assert!(out.contains("var depth_tex: texture_2d<f32>;"));
    assert!(out.contains("var ms: texture_multisampled_2d<f32>;"));
    assert!(out.contains("textureLoad(depth_tex, p, 0).x + textureLoad( ms, max(p, vec2<i32>(0)), i32(1)).x + textureLoad(other, p, 0).x;"), "{out}");
}

#[test]
fn gl_shader_strips_multisampled_shading() {
    let out = gl_shader(include_str!("../shader.wgsl"));
    assert!(!out.contains("sample_index"), "gl_shader left @builtin(sample_index) in WGSL");
    assert!(!out.contains("texture_multisampled_2d"), "gl_shader left texture_multisampled_2d in WGSL");
    assert!(!out.contains("texture_depth_multisampled_2d"), "gl_shader left texture_depth_multisampled_2d in WGSL");
}

#[test]
fn old_intel_names() {
    assert!(old_intel(0x8086, "Intel(R) HD Graphics 4600"));
    assert!(old_intel(0x8086, "Mesa Intel(R) HD Graphics 4600 (HSW GT2)"));
    assert!(old_intel(0x8086, "Intel(R) HD Graphics 5500"));
    assert!(old_intel(0x8086, "Intel(R) Iris(TM) Pro Graphics 5200"));
    assert!(old_intel(0x8086, "Intel(R) HD Graphics"));
    assert!(!old_intel(0x8086, "Intel(R) UHD Graphics 620"));
    assert!(!old_intel(0x8086, "Intel(R) HD Graphics 520"));
    assert!(!old_intel(0x8086, "Intel(R) Iris(R) Xe Graphics"));
    assert!(!old_intel(0x8086, "Intel(R) Arc(TM) A770 Graphics"));
    assert!(!old_intel(0x1002, "AMD Radeon RX 9070"));
}

#[test]
fn old_amd_apu_names() {
    // Pre-Ryzen A-series / Bristol Ridge / Kaveri APUs
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) R7 Graphics"));
    assert!(old_amd_apu(0x1002, "Radeon (TM) R7 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) R5 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) R3 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon R8 Graphics (CARRIZO)"));
    // Ryzen Vega APUs (including RX Vega 10/11 iGPUs)
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) Vega 3 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) Vega 8 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) RX Vega 10 Graphics"));
    assert!(old_amd_apu(0x1002, "AMD Radeon(TM) RX Vega 11 Graphics"));
    // Discrete AMD GPUs must not be flagged
    assert!(!old_amd_apu(0x1002, "AMD Radeon RX 9070"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon RX 7900 XTX"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon RX 580 Series"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon RX Vega 56"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon RX Vega 64"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon Pro Vega 20"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon R7 260X"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon R9 290"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon R7 200 Series"));
    assert!(!old_amd_apu(0x1002, "AMD Radeon Graphics (RADV RENOIR)"));
    // Non-AMD GPUs must not be flagged
    assert!(!old_amd_apu(0x8086, "Intel(R) HD Graphics 4600"));
    assert!(!old_amd_apu(0x10de, "NVIDIA GeForce RTX 4090"));

    // Even if a Windows DX12/Vulkan driver misreports an AMD APU as DiscreteGpu
    // with unknown VRAM, weak_reason() must still engage weak-GPU mode.
    let kaveri_misreported = GpuCaps {
        name: "Radeon (TM) R7 Graphics".into(),
        vendor: 0x1002,
        backend: wgpu::Backend::Dx12,
        device_type: wgpu::DeviceType::DiscreteGpu,
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: FULL_SAMPLED_TEXTURES,
            max_texture_dimension_2d: 8192,
            ..wgpu::Limits::default()
        },
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::compliant(),
        r8_storage: true,
        vram_bytes: None,
    };
    let reason = kaveri_misreported
        .weak_reason()
        .expect("AMD APU should trigger weak-GPU mode even when misreported as DiscreteGpu");
    assert!(reason.contains("AMD APU"), "{reason}");
}

#[test]
fn a_real_gpu_through_gl_beats_warp() {
    use wgpu::{Backend as B, DeviceType as D};
    let warp = info("Microsoft Basic Render Driver", B::Dx12, D::Cpu);
    let gl = info("Intel(R) HD Graphics 4600", B::Gl, D::IntegratedGpu);
    let dx = info("Intel(R) HD Graphics 4600", B::Dx12, D::IntegratedGpu);
    assert!(adapter_rank(&gl, false, None) < adapter_rank(&warp, false, None));
    assert!(adapter_rank(&dx, false, None) < adapter_rank(&gl, false, None));
    assert!(adapter_rank(&warp, true, None) < adapter_rank(&gl, true, None));
}

/// A hybrid laptop: the discrete GPU by default, the integrated one when
/// WGPU_ADAPTER_NAME names it, but never a software adapter over a real
/// GPU, even a named one (WGPU_FORCE_FALLBACK_ADAPTER=1 picks that).
#[test]
fn a_named_adapter_ranks_first_among_real_gpus() {
    use wgpu::{Backend as B, DeviceType as D};
    let igpu = info("AMD Radeon 780M Graphics (RADV PHOENIX)", B::Vulkan, D::IntegratedGpu);
    let dgpu = info("AMD Radeon RX 7700S (RADV NAVI33)", B::Vulkan, D::DiscreteGpu);
    let dgpu_gl = info("AMD Radeon RX 7700S (radeonsi, navi33, LLVM 21.1.8, DRM 3.64)", B::Gl, D::DiscreteGpu);
    let sw = info("llvmpipe (LLVM 21.1.8, 256 bits)", B::Vulkan, D::Cpu);
    assert!(adapter_rank(&dgpu, false, None) < adapter_rank(&igpu, false, None));
    assert!(adapter_rank(&igpu, false, Some("780m")) < adapter_rank(&dgpu, false, Some("780m")));
    assert!(adapter_rank(&dgpu, false, Some("7700s")) < adapter_rank(&dgpu_gl, false, Some("7700s")));
    assert!(adapter_rank(&dgpu_gl, false, Some("7700s")) < adapter_rank(&igpu, false, Some("7700s")));
    assert!(adapter_rank(&igpu, false, Some("llvmpipe")) < adapter_rank(&sw, false, Some("llvmpipe")));
    assert!(adapter_rank(&sw, true, Some("llvmpipe")) < adapter_rank(&dgpu, true, Some("llvmpipe")));
}

#[test]
fn limits_never_exceed_the_adapter() {
    let mut gl = wgpu::Limits::downlevel_defaults();
    gl.max_sampled_textures_per_shader_stage = 16;
    let asked = required_limits(&gl);
    assert!(asked.check_limits(&gl));
    assert_eq!(asked.max_sampled_textures_per_shader_stage, 16);
    // A capable adapter gets exactly what it always got.
    let big = wgpu::Limits { max_sampled_textures_per_shader_stage: 1_000_000, max_texture_dimension_2d: 32768, ..wgpu::Limits::default() }
        .or_better_values_from(&wgpu::Limits::default());
    let asked = required_limits(&big);
    assert_eq!(asked.max_sampled_textures_per_shader_stage, 24);
    assert_eq!(asked.max_texture_dimension_2d, 8192);
}

#[test]
fn low_vram_discrete_triggers_weak_mode_and_tight_budget() {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: usize = 1024 * 1024;
    let mx150 = GpuCaps {
        name: "NVIDIA GeForce MX150".into(),
        vendor: 0x10de,
        backend: wgpu::Backend::Vulkan,
        device_type: wgpu::DeviceType::DiscreteGpu,
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: FULL_SAMPLED_TEXTURES,
            max_texture_dimension_2d: 8192,
            ..wgpu::Limits::default()
        },
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::compliant(),
        r8_storage: true,
        vram_bytes: Some(2 * GIB),
    };
    assert!(mx150.is_low_vram());
    assert!(mx150.weak_reason().unwrap().contains("low VRAM"));
    assert_eq!(mx150.initial_texture_max_dim(), 512);
    let b2 = texture_vram_budget_for(mx150.device_type, mx150.vram_bytes, true);
    assert!(b2 >= 384 * MIB && b2 <= 600 * MIB, "unexpected 2 GiB part budget: {b2}");
    let g2 = gui_vram_budget_for(mx150.device_type, mx150.vram_bytes, true);
    assert_eq!(g2, 256 * MIB);

    let rx9070 = GpuCaps { vram_bytes: Some(16 * GIB), ..mx150.clone() };
    assert!(!rx9070.is_low_vram());
    assert!(rx9070.weak_reason().is_none());
    assert_eq!(rx9070.initial_texture_max_dim(), u32::MAX);
    assert!(texture_vram_budget_for(rx9070.device_type, rx9070.vram_bytes, false) > 4096 * MIB);
}

#[test]
fn integrated_gpu_triggers_weak_mode_even_with_shared_memory() {
    const MIB: u64 = 1024 * 1024;
    let renoir = GpuCaps {
        name: "AMD Radeon Graphics (RADV RENOIR)".into(),
        vendor: 0x1002,
        backend: wgpu::Backend::Vulkan,
        device_type: wgpu::DeviceType::IntegratedGpu,
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: FULL_SAMPLED_TEXTURES,
            max_texture_dimension_2d: 8192,
            ..wgpu::Limits::default()
        },
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::compliant(),
        r8_storage: true,
        vram_bytes: Some(5619 * MIB),
    };
    assert!(!renoir.is_low_vram());
    let reason = renoir.weak_reason().expect("integrated GPU should trigger weak-GPU mode");
    assert!(reason.contains("integrated GPU"), "{reason}");
    assert_eq!(renoir.initial_texture_max_dim(), u32::MAX);

    // Apple Silicon Macs report IntegratedGpu on Metal (vendor 0x106b or 0)
    // and should keep full quality by default.
    let apple_m3 = GpuCaps {
        name: "Apple M3 Max".into(),
        vendor: 0x106b,
        backend: wgpu::Backend::Metal,
        vram_bytes: Some(24 * 1024 * MIB),
        ..renoir.clone()
    };
    assert!(apple_m3.weak_reason().is_none());
    assert!(!apple_m3.use_depth_prepass());
    let apple_m1_zero_vendor = GpuCaps {
        name: "Apple M1".into(),
        vendor: 0,
        backend: wgpu::Backend::Metal,
        vram_bytes: Some(10 * 1024 * MIB),
        ..renoir
    };
    assert!(apple_m1_zero_vendor.weak_reason().is_none());
    assert!(!apple_m1_zero_vendor.use_depth_prepass());
    let mut web = GpuCaps {
        backend: wgpu::Backend::BrowserWebGpu,
        device_type: wgpu::DeviceType::Other,
        ..apple_m1_zero_vendor
    };
    assert!(!web.use_depth_prepass());
    web.name.clear();
    assert!(web.use_depth_prepass(), "an anonymous adapter might have an immediate renderer");
    web.vendor = 0x106b;
    assert!(!web.use_depth_prepass());
    web.backend = wgpu::Backend::Metal;
    web.vendor = 0x8086;
    web.name = "Intel Iris Plus Graphics".into();
    assert!(web.use_depth_prepass());
}

#[test]
fn mobile_gpu_renderer_detection() {
    let linux_desktop_ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/158.0.0.0 Safari/537.36";
    let win_ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/158.0.0.0 Safari/537.36";

    assert!(is_mobile_gpu_renderer("ANGLE (Qualcomm, Adreno (TM) 610, OpenGL ES 3.2)", linux_desktop_ua));
    assert!(is_mobile_gpu_renderer("Adreno (TM) 740", linux_desktop_ua));
    assert!(is_mobile_gpu_renderer("ANGLE (ARM, Mali-G710, OpenGL ES 3.2)", linux_desktop_ua));
    assert!(is_mobile_gpu_renderer("ANGLE (ARM, Immortalis-G720, OpenGL ES 3.2)", linux_desktop_ua));
    assert!(is_mobile_gpu_renderer("PowerVR Rogue GE8320", linux_desktop_ua));
    assert!(is_mobile_gpu_renderer("ANGLE (Samsung, Samsung Xclipse 920, OpenGL ES 3.2)", linux_desktop_ua));

    assert!(!is_mobile_gpu_renderer(
        "ANGLE (Qualcomm, Qualcomm(R) Adreno(TM) X1-85 GPU (0x00000000) Direct3D11 vs_5_0 ps_5_0, D3D11)",
        win_ua,
    ));
    assert!(!is_mobile_gpu_renderer("ANGLE (AMD, AMD Radeon RX 9070, OpenGL 4.6)", linux_desktop_ua));
    assert!(!is_mobile_gpu_renderer("none", linux_desktop_ua));
    assert!(!is_mobile_gpu_renderer("webgl2", linux_desktop_ua));
}

#[test]
fn powervr_gles_triggers_tight_bindings() {
    let pvr = GpuCaps {
        name: "ANGLE (Imagination Technologies, PowerVR Rogue GE8320, OpenGL ES 3.2)".into(),
        vendor: 0,
        backend: wgpu::Backend::Gl,
        device_type: wgpu::DeviceType::Other,
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: 16,
            ..wgpu::Limits::downlevel_webgl2_defaults()
        },
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::empty(),
        r8_storage: false,
        vram_bytes: None,
    };
    assert!(pvr.reduced_bindings());
    assert!(pvr.tight_bindings());

    let mali = GpuCaps {
        name: "ANGLE (ARM, Mali-G57 MC2, OpenGL ES 3.2)".into(),
        ..pvr.clone()
    };
    assert!(mali.reduced_bindings());
    assert!(!mali.tight_bindings());
}

#[test]
fn depth_prepass_disabled_on_mali_and_gles() {
    let base = GpuCaps {
        name: "Mali-G52 MC2".into(),
        vendor: 0x13B5,
        backend: wgpu::Backend::Vulkan,
        device_type: wgpu::DeviceType::IntegratedGpu,
        limits: wgpu::Limits::default(),
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::all(),
        r8_storage: true,
        vram_bytes: None,
    };
    assert!(!base.use_depth_prepass());

    let gl_desktop = GpuCaps {
        name: "AMD Radeon RX 9070".into(),
        backend: wgpu::Backend::Gl,
        device_type: wgpu::DeviceType::DiscreteGpu,
        ..base.clone()
    };
    assert!(!gl_desktop.use_depth_prepass());

    let vk_desktop = GpuCaps {
        name: "AMD Radeon RX 9070".into(),
        backend: wgpu::Backend::Vulkan,
        device_type: wgpu::DeviceType::DiscreteGpu,
        ..base
    };
    assert!(vk_desktop.use_depth_prepass());
}

#[test]
fn android_pipeline_cache_excludes_arm32_and_low_limit_drivers() {
    assert!(android_skip_pipeline_cache(32, 128));
    assert!(android_skip_pipeline_cache(32, 16));
    assert!(android_skip_pipeline_cache(64, 16));
    assert!(android_skip_pipeline_cache(64, 13));
    assert!(!android_skip_pipeline_cache(64, 24));
}

#[test]
fn android_vram_budgets_scale_for_3gb_budget_vs_12gb_flagship() {
    const MIB: usize = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;

    let meminfo_3gb = "MemTotal:        2987652 kB\nMemFree:          412000 kB\n";
    let meminfo_12gb = "MemTotal:       11894272 kB\nMemFree:         4120000 kB\n";
    let ram_3gb = parse_meminfo_total_bytes(meminfo_3gb).expect("3 GB meminfo");
    let ram_12gb = parse_meminfo_total_bytes(meminfo_12gb).expect("12 GB meminfo");
    assert!(ram_3gb < 4 * GIB);
    assert!(ram_12gb > 6 * GIB);
    assert!(android_low_ram_for(32, Some(ram_12gb), false));
    assert!(android_low_ram_for(32, None, false));
    assert!(!android_low_ram_for(64, Some(ram_12gb), false));
    assert!(android_low_ram_for(64, Some(ram_12gb), true));
    assert!(android_low_ram_for(64, Some(ram_3gb), false));

    // 3 GB budget Android (e.g. Poco C71) -> (64 MiB, 32 MiB)
    assert_eq!(android_vram_budgets_for(Some(ram_3gb), false), (64 * MIB, 32 * MIB));
    // 4 GiB boundary -> (64 MiB, 32 MiB)
    assert_eq!(android_vram_budgets_for(Some(4 * GIB), false), (64 * MIB, 32 * MIB));
    // 6 GiB mid-range -> (128 MiB, 64 MiB)
    assert_eq!(android_vram_budgets_for(Some(6 * GIB), false), (128 * MIB, 64 * MIB));
    // 12 GB flagship -> (160 MiB, 96 MiB)
    assert_eq!(android_vram_budgets_for(Some(ram_12gb), false), (160 * MIB, 96 * MIB));
    // OS low_memory override forces budget tier even on 12 GB device
    assert_eq!(android_vram_budgets_for(Some(ram_12gb), true), (64 * MIB, 32 * MIB));
    // Unknown total RAM -> conservative middle ground (96 MiB, 48 MiB)
    assert_eq!(android_vram_budgets_for(None, false), (96 * MIB, 48 * MIB));
}

#[test]
fn ios_vram_budgets_scale_for_2gb_3gb_and_leave_4gb_plus_unchanged() {
    const MIB: usize = 1024 * 1024;
    const MIB64: u64 = 1024 * 1024;

    // 2 GB iPhone 8 / iPad 6 (~1.95–2.0 GiB) -> (64 MiB, 32 MiB)
    assert_eq!(ios_vram_budgets_for(Some(1950 * MIB64), false), (64 * MIB, 32 * MIB));
    assert_eq!(ios_vram_budgets_for(Some(2048 * MIB64), false), (64 * MIB, 32 * MIB));
    // 3 GB iPhone 8 Plus / X / XR (~2.9–3.0 GiB) -> (96 MiB, 48 MiB)
    assert_eq!(ios_vram_budgets_for(Some(2900 * MIB64), false), (96 * MIB, 48 * MIB));
    assert_eq!(ios_vram_budgets_for(Some(3072 * MIB64), false), (96 * MIB, 48 * MIB));
    // 4 GB+ iPhone 11–17 (~3.8–8.0 GiB) -> unchanged (160 MiB, 96 MiB)
    assert_eq!(ios_vram_budgets_for(Some(3800 * MIB64), false), (160 * MIB, 96 * MIB));
    assert_eq!(ios_vram_budgets_for(Some(6144 * MIB64), false), (160 * MIB, 96 * MIB));
    // OS low_memory override forces budget tier even on 6 GB iPhone
    assert_eq!(ios_vram_budgets_for(Some(6144 * MIB64), true), (64 * MIB, 32 * MIB));
    // Unknown RAM -> unchanged standard iOS tier
    assert_eq!(ios_vram_budgets_for(None, false), (160 * MIB, 96 * MIB));
}

#[test]
fn powervr_vulkan_preferred_over_gles_and_rogue_uses_tight_bindings() {
    use wgpu::{Backend as B, DeviceType as D};
    let pvr_vk = info("PowerVR Rogue GE8320", B::Vulkan, D::IntegratedGpu);
    let pvr_gl = info("PowerVR Rogue GE8320", B::Gl, D::IntegratedGpu);
    let dxt_vk = info("PowerVR DXT-48-1536", B::Vulkan, D::IntegratedGpu);
    let dxt_gl = info("PowerVR DXT-48-1536", B::Gl, D::IntegratedGpu);
    let sw = info("llvmpipe", B::Vulkan, D::Cpu);
    // Vulkan must always beat GLES, including on PowerVR (Android EGL
    // `create_window_surface` fails with BadSurface/BadAlloc on PowerVR).
    assert!(adapter_rank(&pvr_vk, false, None) < adapter_rank(&pvr_gl, false, None));
    assert!(adapter_rank(&dxt_vk, false, None) < adapter_rank(&dxt_gl, false, None));
    assert!(adapter_rank(&pvr_gl, false, None) < adapter_rank(&sw, false, None));
    assert!(is_powervr_gpu("PowerVR Rogue GE8320"));
    assert!(is_powervr_gpu("PowerVR B-Series BXM-8-256"));
    assert!(is_powervr_gpu("PowerVR BXM-8-256"));
    assert!(is_powervr_gpu("IMG BXM-8-256"));
    assert!(is_powervr_gpu("PowerVR DXT-48-1536"));
    assert!(is_powervr_gpu("Imagination GE8300"));
    assert!(!is_powervr_gpu("Mali-G57 MC2"));
    assert!(is_powervr_rogue_gpu("PowerVR Rogue GE8320"));
    assert!(is_powervr_rogue_gpu("Imagination GE8300"));
    assert!(!is_powervr_rogue_gpu("PowerVR B-Series BXM-8-256"));
    assert!(!is_powervr_rogue_gpu("PowerVR BXM-8-256"));
    assert!(!is_powervr_rogue_gpu("PowerVR DXT-48-1536"));
    assert!(is_powervr_legacy_vulkan_gpu("PowerVR Rogue GE8320"));
    assert!(is_powervr_legacy_vulkan_gpu("PowerVR B-Series BXM-8-256"));
    assert!(is_powervr_legacy_vulkan_gpu("PowerVR BXM-8-256"));
    assert!(is_powervr_legacy_vulkan_gpu("IMG BXM-8-256"));
    assert!(is_powervr_legacy_vulkan_gpu("PowerVR BXE-4-32"));
    assert!(!is_powervr_legacy_vulkan_gpu("PowerVR DXT-48-1536"));
    assert!(!is_powervr_legacy_vulkan_gpu("Mali-G57 MC2"));

    assert!(single_context_backend_for(B::Gl, "Mali-G57 MC2"));
    assert!(single_context_backend_for(B::Vulkan, "PowerVR Rogue GE8320"));
    assert!(single_context_backend_for(B::Vulkan, "PowerVR B-Series BXM-8-256"));
    assert!(!single_context_backend_for(B::Vulkan, "PowerVR DXT-48-1536"));
    assert!(!single_context_backend_for(B::Vulkan, "Mali-G57 MC2"));

    let bxm_vk = info("PowerVR B-Series BXM-8-256", B::Vulkan, D::IntegratedGpu);
    let bxm_gl = info("PowerVR B-Series BXM-8-256", B::Gl, D::IntegratedGpu);
    let vk_limits = wgpu::Limits {
        max_sampled_textures_per_shader_stage: 16,
        ..wgpu::Limits::downlevel_defaults()
    };
    assert!(skip_pipeline_cache(&pvr_vk, &vk_limits));
    assert!(skip_pipeline_cache(&bxm_vk, &wgpu::Limits::default()));
    assert!(skip_pipeline_cache(&dxt_vk, &wgpu::Limits::default()));
    assert!(!skip_pipeline_cache(&pvr_gl, &vk_limits));
    assert!(skip_timestamp_queries(&pvr_vk));
    assert!(skip_timestamp_queries(&bxm_vk));
    assert!(!skip_timestamp_queries(&bxm_gl));
    assert!(!skip_timestamp_queries(&dxt_vk));
    assert!(skip_depth_clip_control(&pvr_vk));
    assert!(skip_depth_clip_control(&bxm_vk));
    assert!(!skip_depth_clip_control(&bxm_gl));
    assert!(!skip_depth_clip_control(&dxt_vk));

    let pvr_vk_caps = GpuCaps {
        name: "PowerVR Rogue GE8320".into(),
        vendor: 0x1010,
        backend: wgpu::Backend::Vulkan,
        device_type: wgpu::DeviceType::IntegratedGpu,
        limits: vk_limits.clone(),
        features: wgpu::Features::empty(),
        downlevel: wgpu::DownlevelFlags::compliant(),
        r8_storage: false,
        vram_bytes: None,
    };
    assert!(pvr_vk_caps.tight_bindings());
    assert!(!pvr_vk_caps.use_mesh_pool());
    assert!(!pvr_vk_caps.use_world_gui_staging_belt());
    assert!(!pvr_vk_caps.use_depth_texture_copy());
    assert!(!pvr_vk_caps.use_sun_cache());
    assert!(!pvr_vk_caps.use_grass_shadows());

    let bxm_vk_caps = GpuCaps {
        name: "PowerVR BXM-8-256".into(),
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: 64,
            ..wgpu::Limits::default()
        },
        ..pvr_vk_caps.clone()
    };
    assert!(!bxm_vk_caps.tight_bindings());
    assert!(!bxm_vk_caps.use_mesh_pool());
    assert!(!bxm_vk_caps.use_world_gui_staging_belt());
    assert!(!bxm_vk_caps.use_depth_texture_copy());
    assert!(!bxm_vk_caps.use_sun_cache());
    assert!(!bxm_vk_caps.use_grass_shadows());

    let dxt_vk_caps = GpuCaps {
        name: "PowerVR DXT-48-1536".into(),
        limits: wgpu::Limits {
            max_sampled_textures_per_shader_stage: 64,
            ..wgpu::Limits::default()
        },
        ..pvr_vk_caps.clone()
    };
    assert!(!dxt_vk_caps.tight_bindings());
    assert!(dxt_vk_caps.use_mesh_pool());
    assert!(dxt_vk_caps.use_world_gui_staging_belt());
    assert!(dxt_vk_caps.use_depth_texture_copy());
    assert!(dxt_vk_caps.use_sun_cache());
    assert!(dxt_vk_caps.use_grass_shadows());

    let low_vk_caps = GpuCaps {
        name: "Mali-G52".into(),
        backend: wgpu::Backend::Vulkan,
        limits: vk_limits,
        ..pvr_vk_caps.clone()
    };
    assert!(low_vk_caps.tight_bindings());
    assert!(low_vk_caps.use_mesh_pool());
    assert!(low_vk_caps.use_world_gui_staging_belt());
    assert!(low_vk_caps.use_sun_cache());
    assert!(low_vk_caps.use_grass_shadows());

    let pvr_gl_caps = GpuCaps {
        backend: wgpu::Backend::Gl,
        ..pvr_vk_caps
    };
    assert!(pvr_gl_caps.use_mesh_pool());
    assert!(pvr_gl_caps.use_world_gui_staging_belt());
    assert!(!pvr_gl_caps.use_sun_cache());
    assert!(pvr_gl_caps.use_grass_shadows());

    let low_webgpu_caps = GpuCaps {
        name: "SwiftShader".into(),
        backend: wgpu::Backend::BrowserWebGpu,
        ..low_vk_caps
    };
    assert!(low_webgpu_caps.reduced_bindings() && !low_webgpu_caps.tight_bindings());
}

#[test]
fn android_vulkan_blocklist_skips_legacy_adreno_5xx_only() {
    use wgpu::{Backend as B, DeviceType as D};
    assert_eq!(adreno_model_number("Adreno (TM) 504"), Some(504));
    assert_eq!(adreno_model_number("Adreno (TM) 505"), Some(505));
    assert_eq!(adreno_model_number("Adreno (TM) 506"), Some(506));
    assert_eq!(adreno_model_number("Adreno (TM) 509"), Some(509));
    assert_eq!(adreno_model_number("Adreno (TM) 540"), Some(540));
    assert_eq!(adreno_model_number("Adreno(TM) 430"), Some(430));
    assert_eq!(adreno_model_number("Adreno (TM) 610"), Some(610));
    assert_eq!(adreno_model_number("Adreno (TM) 642L"), Some(642));
    assert_eq!(adreno_model_number("Adreno (TM) 740"), Some(740));
    assert_eq!(adreno_model_number("Adreno (TM) 830"), Some(830));
    assert_eq!(adreno_model_number("Qualcomm(R) Adreno(TM) X1-85 GPU"), None);
    assert_eq!(adreno_model_number("Mali-G52 MC2"), None);

    for name in ["Adreno (TM) 504", "Adreno (TM) 505", "Adreno (TM) 506", "Adreno (TM) 509", "Adreno (TM) 540", "Adreno (TM) 430"] {
        let mut vk = info(name, B::Vulkan, D::IntegratedGpu);
        vk.driver = "Qualcomm Technologies Inc. Adreno Vulkan Driver".into();
        assert!(
            android_vulkan_blocklist_reason(&vk).is_some(),
            "{name} on Qualcomm Vulkan should fall back to GLES"
        );
        let gl = info(name, B::Gl, D::IntegratedGpu);
        assert!(
            android_vulkan_blocklist_reason(&gl).is_none(),
            "{name} on GLES must not be blocklisted"
        );
    }

    // Open-source Turnip/Mesa drivers are not affected by Qualcomm's qglinternal bug.
    let mut turnip = info("Turnip Adreno (TM) 530", B::Vulkan, D::IntegratedGpu);
    turnip.driver = "turnip".into();
    assert!(android_vulkan_blocklist_reason(&turnip).is_none());

    // Legacy Mali r28p0 and earlier Vulkan drivers (including Mali-G52 r27p0)
    // are blocklisted, while newer Mali releases (r32p0+) and GLES/PanVK stay allowed.
    assert_eq!(mali_driver_release("v1.r20p0-01rel0.5a1b26bb"), Some(20));
    assert_eq!(mali_driver_release("v1.r27p0-01eac0"), Some(27));
    assert_eq!(mali_driver_release("v1.r32p1-01eac0"), Some(32));
    assert_eq!(mali_driver_release("OpenGL ES 3.2"), None);
    let mut mali_old = info("Mali-G72 MP3", B::Vulkan, D::IntegratedGpu);
    mali_old.driver = "Mali-G72 MP3".into();
    mali_old.driver_info = "v1.r20p0-01rel0.5a1b26bb5d6f760a7fe004c7d2efd431".into();
    assert!(android_vulkan_blocklist_reason(&mali_old).is_some());
    let mut mali_r27 = info("Mali-G52", B::Vulkan, D::IntegratedGpu);
    mali_r27.driver = "Mali-G52".into();
    mali_r27.driver_info = "v1.r27p0-01eac0".into();
    assert!(android_vulkan_blocklist_reason(&mali_r27).is_some());
    for (version, blocked) in [("v1.r28p0", true), ("v1.r29p0", false)] {
        mali_r27.driver_info = version.into();
        assert_eq!(android_vulkan_blocklist_reason(&mali_r27).is_some(), blocked, "{version}");
    }
    let mut mali_new = info("Mali-G52 MC2", B::Vulkan, D::IntegratedGpu);
    mali_new.driver_info = "v1.r32p1-01eac0".into();
    assert!(android_vulkan_blocklist_reason(&mali_new).is_none());
    let mut mali_panvk = info("Mali-G52 (PanVK)", B::Vulkan, D::IntegratedGpu);
    mali_panvk.driver = "Mesa PanVK".into();
    mali_panvk.driver_info = "v1.r27p0-01eac0".into();
    assert!(android_vulkan_blocklist_reason(&mali_panvk).is_none());
    let mut mali_gl = info("Mali-G72 MP3", B::Gl, D::IntegratedGpu);
    mali_gl.driver_info = "OpenGL ES 3.2 v1.r20p0-01rel0".into();
    assert!(android_vulkan_blocklist_reason(&mali_gl).is_none());

    // Adreno 6xx/7xx/8xx, X-series, Mali, and PowerVR stay on Vulkan.
    for name in [
        "Adreno (TM) 610",
        "Adreno (TM) 642L",
        "Adreno (TM) 740",
        "Adreno (TM) 830",
        "Qualcomm(R) Adreno(TM) X1-85 GPU",
        "Mali-G52 MC2",
        "PowerVR DXT-48-1536",
    ] {
        let vk = info(name, B::Vulkan, D::IntegratedGpu);
        assert!(
            android_vulkan_blocklist_reason(&vk).is_none(),
            "{name} should remain on Vulkan"
        );
    }
}

#[test]
fn safe_d2_array_layers_avoids_single_layer_and_cube_multiples_on_gl() {
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 1, 256), 2);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 4, 256), 4);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 6, 256), 7);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 8, 256), 8);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 12, 256), 13);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 16, 256), 16);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 18, 256), 19);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 24, 256), 25);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 48, 256), 49);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 256, 256), 256);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Gl, 24, 24), 24);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Vulkan, 1, 2048), 1);
    assert_eq!(safe_d2_array_layers_for(wgpu::Backend::Vulkan, 24, 2048), 24);
}
