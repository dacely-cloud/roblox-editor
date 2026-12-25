use super::{mip_dirty_rect, push_surface, GuiBatch, SurfacePlace, SurfaceStore};
use egui::epaint::{Mesh, Vertex};
use rbx_dom_weak::types::Ref;
use std::sync::Arc;

#[test]
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
fn identical_effect_uploads_skip_only_unchanged_bytes() {
    let mut previous = Vec::new();
    assert!(super::changed(&mut previous, &[1, 2], 2));
    assert!(!super::changed(&mut previous, &[1, 2], 2));
    assert!(super::changed(&mut previous, &[2, 1], 2));
    assert!(super::changed(&mut previous, &[2, 1, 3], 2));
    assert!(super::changed(&mut previous, &[2, 1], 2));
    assert!(!super::changed(&mut previous, &[], 2));
    assert!(super::changed(&mut previous, &[2], 2));
}

#[test]
fn only_lit_strips_request_the_realistic_local_grid() {
    let mut f = super::FxFrame::default();
    let mut vertex = super::FxVertex::default();
    let tex = egui::TextureId::default();
    for mode in [0.0, 1.0, 2.0, 0.0] {
        vertex.look[2] = mode;
        f.push_strip(tex, true, &[vertex; 3], &[0, 1, 2]);
        assert_eq!(!f.lit_strips.is_empty(), f.strips.len() >= 9);
    }
    f.clear();
    assert!(f.lit_strips.is_empty());
}

#[test]
fn interleaved_emitters_split_only_across_transparent_instances() {
    let mut f = super::FxFrame::default();
    for depth in [30.0, 24.0, 15.0, 10.0, 8.0] {
        f.sort_depth = depth;
        f.push_particles(egui::TextureId::default(), &[super::FxParticle::default()]);
    }
    let groups = |parts: &[f32]| f.interleaved(parts, 7).into_iter()
        .map(|(slot, d)| (slot, d.start..d.end))
        .collect::<Vec<_>>();
    assert_eq!(groups(&[]), [(7, 0..5)]);
    // Parts go first on ties, preserving stable effect order.
    assert_eq!(groups(&[20.0, 10.0]), [(7, 0..2), (8, 2..3), (9, 3..5)]);
}

#[test]
fn interleaved_strip_crossing_a_part_uses_a_single_object_key() {
    let mut f = super::FxFrame {
        cam_back: [0.0, 0.0, 1.0, 0.0],
        sort_depth: 10.9,
        ..Default::default()
    };
    let rows = [2.0, 2.0, 10.0, 10.0, 20.0, 20.0].map(|depth| super::FxVertex {
        at: [0.0, 0.0, -depth],
        ..Default::default()
    });
    f.push_strip(egui::TextureId::default(), true, &rows, &[0, 1, 3, 0, 3, 2, 2, 3, 5, 2, 5, 4]);
    let groups = f.interleaved(&[10.0], 1).into_iter()
        .map(|(slot, d)| (slot, d.start..d.end))
        .collect::<Vec<_>>();
    assert_eq!(groups, [(1, 0..12)]);
    assert_eq!(f.interleaved(&[], 1).len(), 1);
}

fn fan(n: usize, texture: u64) -> Arc<Mesh> {
    let mut m = Mesh::with_texture(egui::TextureId::Managed(texture));
    for i in 0..n {
        m.vertices.push(Vertex { pos: egui::pos2(i as f32, texture as f32), uv: egui::pos2(0.5, 0.5), color: egui::Color32::WHITE });
    }
    for i in 1..n as u32 - 1 {
        m.indices.extend([0, i, i + 1]);
    }
    Arc::new(m)
}

/// A SurfaceGui's kept meshes are uploaded the first frame they are
/// drawn, once per GUI, and drawn from there with nothing uploaded; a
/// frame that draws nothing leaves its new vertices for the next one;
/// a full buffer starts over with the frame's meshes alone.
#[test]
fn kept_surface_meshes_are_uploaded_once() {
    let mut dom = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel"));
    let a = dom.insert(dom.root_ref(), rbx_dom_weak::InstanceBuilder::new("SurfaceGui"));
    let b = dom.insert(dom.root_ref(), rbx_dom_weak::InstanceBuilder::new("SurfaceGui"));
    let place = |k: f32| SurfacePlace { clip: [[k; 4]; 3], rel: [[k; 4]; 3] };
    let frame = |list: &[(Ref, f32, &Arc<Mesh>)]| {
        let mut out = Vec::new();
        for (root, k, m) in list {
            push_surface(&mut out, *root, place(*k), Arc::clone(m));
        }
        out
    };
    let indices = |store: &SurfaceStore, batches: &[GuiBatch]| {
        let mut out = Vec::new();
        for g in batches {
            store.indices(g.surface.as_ref().expect("surface"), &mut out);
        }
        out
    };
    let (m1, m2, m3) = (fan(4, 1), fan(6, 1), fan(5, 2));
    let mut store = SurfaceStore::default();
    let mut allocs = Vec::new();
    // Every mesh new; m1, drawn by both GUIs, kept once for each.
    let f1 = frame(&[(a, 1.0, &m1), (a, 1.0, &m2), (b, 2.0, &m3), (b, 2.0, &m1)]);
    assert_eq!(f1.len(), 3);
    assert!(store.prepare(&f1, |_, n| {
        allocs.push(n);
        n
    }));
    assert_eq!(allocs, [1 << 16]);
    assert_eq!((store.write_at, store.pending.len()), (0, 19));
    assert_eq!(store.places, [place(1.0), place(2.0)]);
    let first = indices(&store, &f1);
    let want: Vec<([f32; 2], u32)> = f1
        .iter()
        .flat_map(|g| {
            let s = g.surface.as_ref().unwrap();
            let slot = u32::from(s.root == b);
            s.meshes.iter().flat_map(move |m| m.indices.iter().map(move |&i| ([m.vertices[i as usize].pos.x, m.vertices[i as usize].pos.y], slot)))
        })
        .collect();
    let got: Vec<([f32; 2], u32)> = first.iter().map(|&i| (store.pending[i as usize].pos, store.pending[i as usize].slot)).collect();
    assert_eq!(got, want);
    store.flushed();
    // The same meshes, moved: nothing to upload, the same indices.
    let f2 = frame(&[(a, 3.0, &m1), (a, 3.0, &m2), (b, 2.0, &m3), (b, 2.0, &m1)]);
    assert!(store.prepare(&f2, |_, _| unreachable!()));
    assert!(store.pending.is_empty());
    assert_eq!(indices(&store, &f2), first);
    assert_eq!(store.places[0], place(3.0));
    // New meshes go after the kept ones; a frame that drew nothing
    // (not flushed) leaves its vertices to the next.
    let (m4, m5) = (fan(7, 1), fan(3, 1));
    assert!(store.prepare(&frame(&[(a, 1.0, &m1), (a, 1.0, &m4)]), |_, _| unreachable!()));
    assert_eq!((store.write_at, store.pending.len()), (19, 7));
    assert!(store.prepare(&frame(&[(a, 1.0, &m5)]), |_, _| unreachable!()));
    assert_eq!((store.write_at, store.pending.len()), (19, 10));
    store.flushed();
    // Full: the frame's meshes alone, from the start.
    let big = fan(70_000, 1);
    allocs.clear();
    assert!(store.prepare(&frame(&[(b, 1.0, &m3), (a, 1.0, &big)]), |_, n| {
        allocs.push(n);
        n
    }));
    assert_eq!(allocs, [(2 * 70_005usize).next_power_of_two()]);
    assert_eq!((store.write_at, store.pending.len()), (0, 70_005));
    assert_eq!((store.pending[0].slot, store.pending[5].slot), (0, 1));
}

#[test]
fn partial_mips_cover_every_bilinear_tap_of_the_dirty_texel() {
    for source in 1u32..=33 {
        for target in [source, (source / 2).max(1)] {
            for dirty in 0..source {
                let [left, _, right, _] = mip_dirty_rect(
                    [dirty, 0, dirty + 1, 1], [source, 1], [target, 1],
                );
                for dst in 0..target {
                    let sample = (f64::from(dst) + 0.5) * f64::from(source) / f64::from(target) - 0.5;
                    let first = (sample.floor() as i32).clamp(0, source as i32 - 1) as u32;
                    let second = (sample.ceil() as i32).clamp(0, source as i32 - 1) as u32;
                    if first == dirty || second == dirty {
                        assert!((left..right).contains(&dst), "{source} -> {target}, src {dirty}, dst {dst}");
                    }
                }
            }
        }
    }
}

#[test]
fn mip_dirty_rect_clamps_out_of_bounds_inputs_safely() {
    // Out-of-bounds dirty rect (e.g. stale atlas rect against smaller texture)
    // must never underflow or exceed target bounds.
    let r = mip_dirty_rect([830, 400, 900, 450], [512, 256], [512, 256]);
    assert!(r[0] < r[2] && r[2] <= 512, "x out of bounds: {r:?}");
    assert!(r[1] < r[3] && r[3] <= 256, "y out of bounds: {r:?}");
    // Downsampled through every mip level down to 1x1 stays valid.
    let mut rect = [830, 400, 900, 450];
    let mut src = [1024, 512];
    for l in 0..=10 {
        let dst = [(1024u32 >> l).max(1), (512u32 >> l).max(1)];
        rect = mip_dirty_rect(rect, src, dst);
        assert!(rect[0] < rect[2] && rect[2] <= dst[0], "level {l}: {rect:?} vs {dst:?}");
        assert!(rect[1] < rect[3] && rect[3] <= dst[1], "level {l}: {rect:?} vs {dst:?}");
        src = dst;
    }
}

#[test]
fn curve_add_shader_validates() {
    use egui_wgpu::wgpu;
    let base = super::SHADER.replace("texture_depth_multisampled_2d", "texture_depth_2d");
    let src = format!(
        "const EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\nconst EVSM_SHADOW_BIAS: f32 = {:?};\nconst EVSM_BLEED_CUT: f32 = {:?};\n{}{base}",
        roblox_editor_core::mech::EVSM_POS_EXP,
        roblox_editor_core::mech::EVSM_NEG_EXP,
        roblox_editor_core::mech::EVSM_SHADOW_BIAS,
        roblox_editor_core::mech::EVSM_BLEED_CUT,
        super::fx_constants(),
    );
    let module = wgpu::naga::front::wgsl::parse_str(&src)
        .unwrap_or_else(|e| panic!("world_gui WGSL parse failed: {}", e.emit_to_string(&src)));
    let _info = wgpu::naga::valid::Validator::new(
        wgpu::naga::valid::ValidationFlags::all(),
        wgpu::naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("world_gui WGSL validation failed");
    assert!(module.entry_points.iter().any(|e| e.name == "fs_fx_curve_add"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_hdr_curve_add"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_fx_curve_crazy"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_hdr_curve_crazy"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_fx_curve_modulate"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_hdr_curve_modulate"));
    assert!(module.entry_points.iter().any(|e| e.name == "vs_surface"));
    assert!(module.entry_points.iter().any(|e| e.name == "vs_layered"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_fx_layered"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_fx_gui"));
    assert!(module.entry_points.iter().any(|e| e.name == "fs_hdr_gui"));
}

#[test]
fn uniform_fallback_shader_validates_and_layouts_match() {
    use egui_wgpu::wgpu;
    assert_eq!(std::mem::size_of::<super::SurfacePlace>(), 96);
    assert_eq!(std::mem::size_of::<super::GuiVertex>(), 60);
    // Mirror WorldGuiPass::new's non-storage-buffer (WebGL2 / OpenGL 4.0) rewrite.
    let base = super::SHADER
        .replace("texture_depth_multisampled_2d", "texture_depth_2d")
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
            &format!(
                "@group(0) @binding(8) var<uniform> places: array<Place, {}>;",
                super::UNIFORM_MAX_PLACES
            ),
        )
        .replace(
            "let g = glass[glass_idx[list.x + i]];",
            "let slot = list.x + i; if (slot >= 256u) { break; } let gi = glass_idx[slot >> 2u][slot & 3u]; if (gi >= 64u) { continue; } let g = glass[gi];",
        );
    let src = format!(
        "const EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\nconst EVSM_SHADOW_BIAS: f32 = {:?};\nconst EVSM_BLEED_CUT: f32 = {:?};\n{}{base}",
        roblox_editor_core::mech::EVSM_POS_EXP,
        roblox_editor_core::mech::EVSM_NEG_EXP,
        roblox_editor_core::mech::EVSM_SHADOW_BIAS,
        roblox_editor_core::mech::EVSM_BLEED_CUT,
        super::fx_constants(),
    );
    let gl = super::pipeline::gl_depth_sampling(crate::gpu_caps::gl_shader(&src));
    for name in ["scene_depth", "refractive_depth"] {
        assert!(!gl.contains(&format!("textureLoad({name},")));
        assert!(gl.contains(&format!("textureSampleLevel({name}, depth_sampler,")));
    }
    for src in [&src, &gl] {
        let module = wgpu::naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("world_gui uniform WGSL parse failed: {}", e.emit_to_string(src)));
        let _info = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("world_gui uniform WGSL validation failed");
    }
}

/// The world GUI pass and the main view (`postfx.wgsl` `apply_tonemap`,
/// Default) use the exact same display-referred tone curve with no extra `sqrt`.
#[test]
fn world_gui_tone_curve_is_the_main_views() {
    let [a, b, c, d, e] = roblox_editor_core::mech::TONE_CURVE_DEFAULT;
    let postfx = include_str!("../postfx.wgsl");
    let main = &postfx[postfx.find("// Studio Default tonemapper").unwrap()..];
    let main = &main[..main.find('}').unwrap()];
    assert!(main.contains(&format!("y * {a:?}")), "{main}");
    for k in [b, c, d] {
        assert!(main.contains(&format!("vec3<f32>({k:?})")), "{k} in {main}");
    }
    assert_eq!(e, 1.0, "postfx's Default branch has no output scale");
    let gui = &super::SHADER[super::SHADER.find("fn tonemap(").unwrap()..];
    let gui = &gui[..gui.find("\n}").unwrap()];
    let curved = &gui[gui.find("if (tone.e_on.y > 0.5)").unwrap()..];
    let curved = &curved[..curved.find('}').unwrap()];
    assert!(
        curved.contains("return clamp(y * (a * y + b) / (y * (a * y + c) + d) * tone.e_on.x"),
        "{curved}"
    );
    assert!(!curved.contains("sqrt"), "{curved}");
    let curve = |x: f32| x * (a * x + b) / (x * (a * x + c) + d) * e;
    for (x, level) in [(0.25, 129.5), (2.0, 245.2), (4.0, 253.4)] {
        assert!((curve(x) * 255.0 - level).abs() < 0.05, "{x}: {}", curve(x) * 255.0);
    }
}
