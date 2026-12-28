//! Exercise real hardware without racing another test for the same device.
//! The viewport prebuilds pipelines off-thread even for a single draw.
//! Let those jobs release the driver before the test binary can exit.

use super::*;
use std::sync::{Mutex, MutexGuard};

pub(super) struct TestDevice {
    // Keep the driver alive through worker teardown. Drop it before
    // releasing the lock so another test cannot race that teardown.
    device: egui_wgpu::wgpu::Device,
    _guard: MutexGuard<'static, ()>,
}

impl Drop for TestDevice {
    fn drop(&mut self) {
        roblox_editor_render::render_thread::wait();
        // (work that never ends is the failure here, not slow work: a software
        // renderer builds the pipelines for several seconds, longer than a
        // closing app waits)
        let limit = std::time::Duration::from_secs(120);
        let drained = roblox_editor_render::render_thread::drain_workers(limit);
        let finished = self.device.poll(egui_wgpu::wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(limit),
        });
        if !std::thread::panicking() {
            assert!(drained, "GPU work outlived the viewport test");
            finished.expect("finish viewport submissions before releasing the device");
        }
    }
}

/// Every viewport fixture must own the same lock, including decal and material tests.
pub(super) fn renderer() -> Option<(TestDevice, egui_wgpu::RenderState, roblox_editor_render::render::Renderer)> {
    static DEVICE: Mutex<()> = Mutex::new(());
    let guard = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    let (instance, adapter) = roblox_editor_render::gpu_caps::test_adapter(
        egui_wgpu::wgpu::InstanceDescriptor::new_without_display_handle(),
    )?;
    let limits = roblox_editor_render::gpu_caps::required_limits(&adapter.limits());
    let desc = egui_wgpu::wgpu::DeviceDescriptor {
        required_limits: limits,
        required_features: adapter.features()
            & egui_wgpu::wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        ..Default::default()
    };
    let (device, queue) =
        roblox_editor_render::gpu_caps::block_on(adapter.request_device(&desc)).expect("gpu device");
    let caps = roblox_editor_render::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
    let renderer = roblox_editor_render::render::Renderer::with_caps(&device, &queue, &caps);
    let rs = egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device: device.clone(),
        queue,
        target_format: egui_wgpu::wgpu::TextureFormat::Rgba8Unorm,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
            &device,
            egui_wgpu::wgpu::TextureFormat::Rgba8Unorm,
            Default::default(),
        ))),
        surface_config: egui_wgpu::SurfaceConfig::LOW_LATENCY,
    };

    Some((TestDevice { device, _guard: guard }, rs, renderer))
}

/// An input repaint can show the previous texture. It must leave the
/// elapsed particle time for the next draw and reject an obsolete size.
#[test]
fn waiting_page_shows_the_last_world_and_keeps_effect_time() {
    let _alone = crate::game::TOUCH_VM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_device, rs, renderer)) = renderer() else { return };
    let ctx = egui::Context::default();
    roblox_editor_engine::ti::install(&ctx);
    theme::apply(&ctx);
    let mut game = Game::new(Some(rs));
    game.doc = roblox_editor_core::doc::Document::new_place();
    game.renderer = Some(Box::new(renderer));
    game.show_core_gui = false;
    let started = roblox_editor_core::time::Instant::now();
    let size = egui::vec2(360.0, 240.0);
    game.viewport_rect = Rect::from_min_size(Pos2::ZERO, size);
    game.start_play_joined();
    game.play.as_mut().unwrap().game.kicked = Some("Test overlay".into());
    for step in 0..4 {
        let screen = if step == 3 { size * 1.5 } else { size };
        let raw = egui::RawInput {
            focused: true,
            time: Some(f64::from(step) * 0.02),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                if step == 2 {
                    game.draw_player_viewport(ui, started, false, Some(&mut |_| {}));
                } else {
                    let reused = game.repaint_player_viewport(ui);
                    assert_eq!(reused, step == 1);
                    if step == 0 {
                        game.draw_player_viewport(ui, started, false, None);
                    }
                }
            });
        });
        // This harness inspects paint order without submitting egui's atlas.
        out.textures_delta.clear();
        if step == 1 || step == 2 {
            let id = game.renderer.as_ref().unwrap().texture_id.unwrap();
            let world = out.shapes.iter().position(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.texture_id == id)).unwrap();
            let notice = out.shapes.iter().position(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Disconnected")).unwrap();
            assert!(notice > world, "the world covered the notice on pass {step}");
        }
        if step == 1 {
            assert!(game.effects_accum_dt > 0.0);
        } else if step == 2 {
            assert_eq!(game.effects_accum_dt, 0.0);
        }
    }
}

/// A full scene rebuild on the same `Document` (e.g. `mark_all()` or
/// `Reader::Scene` falling behind while hidden on another workspace) calls
/// `renderer.clear_items()`, which wipes the terrain water item. `sync_terrain`
/// must re-upload water even though `doc.id`, `terrain`, and voxels match.
#[test]
fn terrain_water_survives_full_scene_rebuild_on_same_doc() {
    let Some((_device, rs, renderer)) = renderer() else {
        return;
    };

    let mut doc = roblox_editor_core::doc::Document::new_place();
    let ws = doc.workspace().expect("Workspace");
    let terrain = doc.find_child(ws, "Terrain").unwrap_or_else(|| {
        doc.dom
            .insert(ws, rbx_dom_weak::InstanceBuilder::new("Terrain"))
    });
    let mut voxels = roblox_editor_core::terrain::Voxels::empty();
    for x in 0..4 {
        for z in 0..4 {
            voxels.set([x, 0, z], roblox_editor_core::terrain::WATER, 1.0);
        }
    }
    doc.dom.get_by_ref_mut(terrain).unwrap().properties.insert(
        rbx_dom_weak::ustr("SmoothGrid"),
        Variant::BinaryString(rbx_dom_weak::types::BinaryString::from(voxels.encode())),
    );

    let mut game = Game::new(Some(rs));
    game.doc = doc;
    game.renderer = Some(Box::new(renderer));
    let ctx = egui::Context::default();

    game.scene.sync(&mut game.doc);
    game.sync_view_draws(&ctx);
    assert!(
        game.renderer.as_ref().unwrap().terrain_water_chunk_count() > 0,
        "initial sync should upload chunked terrain water"
    );

    // A full water voxel row ends at y=4. The uploaded chunked water mesh
    // must retain that world-space top, not y=2 (a second WATER_RAY_DROP).
    let assert_water_height = |game: &Game| {
        let renderer = game.renderer.as_ref().unwrap();
        assert!(renderer.terrain_water_chunk_count() > 0);
        let (_, hi) = renderer.terrain_water_bounds().expect("water bounds");
        let top = hi.y;
        assert!((top - 4.0).abs() < 1e-4, "uploaded water top: {top}");
        assert!(voxels.under_drawn_water([8.0, top - 0.1, 8.0]));
        assert!(!voxels.under_drawn_water([8.0, top + 0.1, 8.0]));
    };
    assert_water_height(&game);

    // Simulate Reader::Scene falling behind JOURNAL_READER_LAG while hidden.
    game.doc.mark_all();
    game.scene.sync(&mut game.doc);
    game.sync_view_draws(&ctx);
    assert!(
        game.renderer.as_ref().unwrap().terrain_water_chunk_count() > 0,
        "terrain water must survive a full scene rebuild on the same document"
    );
    assert_water_height(&game);
}

/// A part whose redraw the frame's draw budget put off
/// (`DrawCache::put_off`) is drawn where its part is now: a walking
/// character's limbs, re-read as they moved, were drawn where they had
/// been while the rest of the body went on.
#[test]
fn a_part_waiting_for_its_redraw_is_drawn_where_it_is() {
    let Some((_device, rs, renderer)) = renderer() else {
        return;
    };
    let at = |x: f32| {
        Variant::CFrame(
            Xform {
                pos: glam::Vec3::new(x, 5.0, 0.0),
                rot: glam::Mat3::IDENTITY,
            }
            .to_cframe(),
        )
    };
    let mut doc = roblox_editor_core::doc::Document::new_place();
    let ws = doc.workspace().expect("Workspace");
    let limb = doc.dom.insert(
        ws,
        rbx_dom_weak::InstanceBuilder::new("Part")
            .with_name("LeftLowerLeg")
            .with_property("CFrame", at(0.0)),
    );
    let mut game = Game::new(Some(rs));
    game.doc = doc;
    game.renderer = Some(Box::new(renderer));
    let ctx = egui::Context::default();
    game.scene.sync(&mut game.doc);
    game.sync_view_draws(&ctx);
    let drawn_x = |game: &Game| {
        game.renderer
            .as_ref()
            .unwrap()
            .item_draws(limb)
            .and_then(|d| d.first())
            .map(|d| d.xf.pos.x)
            .expect("drawn")
    };
    assert!(drawn_x(&game).abs() < 1e-4);

    // A frame re-reads the limb (a property besides its CFrame changed)
    // as it moves 4 studs, and the budget puts its redraw off.
    game.doc.set_prop_live(
        limb,
        rbx_dom_weak::ustr("Size"),
        Variant::Vector3(rbx_dom_weak::types::Vector3::new(1.0, 2.0, 1.0)),
    );
    game.doc
        .set_prop_live(limb, rbx_dom_weak::ustr("CFrame"), at(4.0));
    game.scene.sync(&mut game.doc);
    assert!(game.scene.take_changes().changed.contains(&limb));
    let put_off = game
        .draw_cache
        .put_off(super::Turn { pos: glam::Vec3::new(4.0, 5.0, 0.0), r: limb, since: 0, unfinished: false });
    game.draw_cache
        .follow(&[put_off], &game.scene, game.renderer.as_mut().unwrap());
    assert!(
        (drawn_x(&game) - 4.0).abs() < 1e-4,
        "drawn at x {}",
        drawn_x(&game)
    );
}

/// Solid terrain and water chunks must stream only the chunks nearest to the
/// camera within the configured chunk/byte budget and evict distant chunks
/// when the camera moves across a multi-chunk world.
#[test]
fn terrain_solid_and_water_stream_nearest_chunks_within_budget() {
    let Some((_device, rs, renderer)) = renderer() else {
        return;
    };
    let mut renderer = renderer;
    let tiny_budget = roblox_editor_render::terrain_stream::StreamBudget {
        max_chunks: 4,
        max_bytes: 64 * 1024 * 1024,
        first_frame_batch: 4,
        per_frame_batch: 4,
        eager_small_limit: 2,
    };
    renderer.terrain_stream.solid.set_budget(tiny_budget);
    renderer.terrain_stream.water.set_budget(tiny_budget);

    let mut doc = roblox_editor_core::doc::Document::new_place();
    let ws = doc.workspace().expect("Workspace");
    let terrain = doc.find_child(ws, "Terrain").unwrap_or_else(|| {
        doc.dom
            .insert(ws, rbx_dom_weak::InstanceBuilder::new("Terrain"))
    });

    // 10 separated chunks along +X (each with both solid grass and water).
    let mut voxels = roblox_editor_core::terrain::Voxels::empty();
    for cx in 0..10i32 {
        let bx = cx * 32 + 4;
        for dx in 0..4 {
            for dz in 0..4 {
                voxels.set([bx + dx, 0, 4 + dz], 2, 1.0);
                voxels.set([bx + dx, 0, 12 + dz], roblox_editor_core::terrain::WATER, 1.0);
            }
        }
    }
    doc.dom.get_by_ref_mut(terrain).unwrap().properties.insert(
        rbx_dom_weak::ustr("SmoothGrid"),
        Variant::BinaryString(rbx_dom_weak::types::BinaryString::from(voxels.encode())),
    );

    let mut game = Game::new(Some(rs));
    game.doc = doc;
    game.renderer = Some(Box::new(renderer));
    game.fixed_dt = Some(1.0 / 60.0);
    game.cam.pos = Vec3::new(32.0, 20.0, 32.0);
    let ctx = egui::Context::default();

    game.scene.sync(&mut game.doc);
    game.sync_view_draws(&ctx);
    {
        let r = game.renderer.as_ref().unwrap();
        assert!(r.terrain_chunk_count() <= 4 && r.terrain_chunk_count() > 0);
        assert!(r.terrain_water_chunk_count() <= 4 && r.terrain_water_chunk_count() > 0);
        assert!(r.terrain_stream.solid.is_resident(&[0, 0, 0]));
        assert!(!r.terrain_stream.solid.is_resident(&[9, 0, 0]));
        assert!(r.terrain_stream.water.is_resident(&[0, 0, 0]));
        assert!(!r.terrain_stream.water.is_resident(&[9, 0, 0]));
        // Distant macro-tiles must cover out-of-budget far chunks (no circular cutoff).
        let far_tile = roblox_editor_render::terrain_stream::distant_tile_key([9, 0, 0]);
        assert!(r.terrain_distant_chunk_count() > 0);
        assert!(r.terrain_distant_water_chunk_count() > 0);
        assert!(r.terrain_stream.distant_solid.is_resident(&far_tile));
        assert!(r.terrain_stream.distant_water.is_resident(&far_tile));
        let (_, hi) = r.terrain_water_bounds().expect("water bounds near origin");
        assert!((hi.y - 4.0).abs() < 1e-4, "WATER_RAY_DROP parity: {hi:?}");
    }

    // Move camera to chunk [9, 0, 0]: origin chunks evict and far chunks stream in.
    game.cam.pos = Vec3::new(9.0 * 128.0 + 32.0, 20.0, 32.0);
    game.sync_view_draws(&ctx);
    {
        let r = game.renderer.as_ref().unwrap();
        assert!(r.terrain_chunk_count() <= 4 && r.terrain_chunk_count() > 0);
        assert!(r.terrain_water_chunk_count() <= 4 && r.terrain_water_chunk_count() > 0);
        assert!(r.terrain_stream.solid.is_resident(&[9, 0, 0]));
        assert!(!r.terrain_stream.solid.is_resident(&[0, 0, 0]));
        assert!(r.terrain_stream.water.is_resident(&[9, 0, 0]));
        assert!(!r.terrain_stream.water.is_resident(&[0, 0, 0]));
        // Evicted origin chunks seamlessly fall back to distant macro-tiles.
        let orig_tile = roblox_editor_render::terrain_stream::distant_tile_key([0, 0, 0]);
        assert!(r.terrain_stream.distant_solid.is_resident(&orig_tile));
        assert!(r.terrain_stream.distant_water.is_resident(&orig_tile));
    }
}

/// Run against a native packed place from the builder, with no scripts.
#[test]
#[ignore = "set ROBLOX_TEST_WET_PLACE to a packed place containing baked wet surfaces"]
fn opening_reflections_restore_resident_geometry_before_play() {
    use crate::preview::PreviewDocument;
    use roblox_editor_core::{doc::DocKind, embedded_assets, offline};

    let (_device, rs, renderer) = renderer().expect("viewport device");
    let file = std::env::var_os("ROBLOX_TEST_WET_PLACE").expect("packed place path");
    offline::enable();
    let mut game = Game::new(Some(rs));
    game.renderer = Some(Box::new(renderer));
    let preview = PreviewDocument::decode(
        DocKind::Place, "Wet surface fixture".into(), std::fs::read(file).unwrap(),
    ).expect("read place");
    preview.install(&mut game);
    let expected = embedded_assets::preview_wet_covers(&game.doc.dom);
    assert!(!expected.is_empty(), "no supported placements in this file");
    assert!(game.reflection_camera(false).is_some());
    let ctx = egui::Context::default();
    game.view_render_size = Some([1280, 800]);
    game.scene.sync(&mut game.doc);
    let covered = |game: &Game| {
        let renderer = game.renderer.as_ref().unwrap();
        expected.keys().filter(|&&part| {
            let Some(draw) = renderer.item_draws(part).and_then(|list| list.first()) else { return false; };
            let mut desired = *draw;
            desired.use_wet_coverage();
            draw.custom_mesh.is_some() && draw.alpha > 0.0 && draw.surface_finish == desired.surface_finish
        }).count()
    };
    for _ in 0..2 {
        let start = std::time::Instant::now();
        loop {
            game.poll_assets();
            game.sync_view_draws(&ctx);
            let visible = covered(&game);
            if visible == expected.len() { break; }
            assert!(start.elapsed().as_secs() < 15, "only {visible}/{} covers ready", expected.len());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let renderer = game.renderer.as_ref().unwrap();
        let water: Vec<_> = expected.keys().map(|&part| (part, renderer.item_draws(part).unwrap()[0])).collect();
        game.leave_opening(game.doc.id);
        assert_eq!(covered(&game), 0);
        for (part, wet) in water {
            let original = game.renderer.as_ref().unwrap().item_draws(part).unwrap()[0];
            assert!(original.custom_mesh.is_some());
            assert_ne!(original.custom_mesh, wet.custom_mesh);
            assert_eq!(original.xf.pos, wet.xf.pos);
            assert_eq!(original.xf.rot, wet.xf.rot);
            assert_eq!(original.texture, wet.texture);
            assert_eq!(original.alpha, wet.alpha);
        }
        println!("Restored {} original wet-surface draws", expected.len());
        game.resume_opening();
    }
}
