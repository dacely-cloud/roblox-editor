//! Exercise the opening view both when loading raw place files and after the
//! headless export path has serialized its initial camera.
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Ref, Variant},
    ustr, InstanceBuilder,
};
use roblox_editor_core::{
    doc::{DocKind, Document},
    math::{rv3, Xform},
};
use roblox_editor_player::{
    game::Game,
    preview::{frame_unposed_place, PreviewDocument},
};

const ORIGIN: &str = r#"<CoordinateFrame name="CFrame">
<X>0</X><Y>0</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02>
<R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22>
</CoordinateFrame>"#;

fn level(camera: &str) -> Document {
    let source = include_str!("../../../../../checks/nexa-preview/opening.rbxlx").replacen(
        "</float>",
        &format!("</float>{camera}"),
        1,
    );
    Document::from_place_bytes_owned(source.into_bytes(), "Arena".into()).unwrap()
}

fn open(doc: &Document, xml: bool) -> Game {
    roblox_editor_core::offline::enable();
    let bytes = doc.encode_all(xml).unwrap();
    let preview = PreviewDocument::decode(DocKind::Place, "Arena".into(), bytes).unwrap();
    let mut game = Game::new(None);
    preview.install(&mut game);
    game
}

#[test]
fn missing_pose_frames_the_visible_arena_before_and_after_export() {
    let center = Vec3::new(250., 32., 0.);
    for xml in [true, false] {
        let mut doc = level("");
        let mut initial = open(&doc, xml);
        let view = &initial.cam;
        assert!(view.focus.distance(center) < 0.01, "{:?}", view.focus);
        assert!(view.pos.y > center.y);
        assert!(view.forward().dot((center - view.pos).normalize()) > 0.999);
        assert_eq!(view.fov_deg, 55.);
        let slope = (0.5 * view.fov_deg.to_radians()).tan();
        for x in [-25., 25.] {
            for z in [-20., 20.] {
                let ray = center + Vec3::new(x, 1., z) - view.pos;
                let extent = ray.dot(view.forward()) * slope;
                assert!(ray.dot(view.right()).abs() <= extent + 0.001);
                assert!(ray.dot(view.up()).abs() <= extent + 0.001);
            }
        }
        let id = initial.doc.ensure_current_camera().unwrap();
        assert!(!initial
            .doc
            .dom
            .get_by_ref(id)
            .unwrap()
            .properties
            .contains_key(&ustr("CFrame")));
        frame_unposed_place(&mut doc);
        let id = doc.ensure_current_camera().unwrap();
        let props = &doc.dom.get_by_ref(id).unwrap().properties;
        assert!(matches!(
            props.get(&ustr("CFrame")),
            Some(Variant::CFrame(_))
        ));
        assert!(matches!(
            props.get(&ustr("Focus")),
            Some(Variant::CFrame(_))
        ));
        let saved = open(&doc, xml);
        assert!(saved.cam.pos.distance(view.pos) < 0.01);
        assert!(saved.cam.focus.distance(view.focus) < 0.01);
        assert!(saved.cam.forward().distance(view.forward()) < 0.001);
        assert_eq!(saved.cam.fov_deg, 55.);
    }
}

#[test]
fn authored_identity_is_a_real_view_even_if_the_build_is_off_screen() {
    for xml in [true, false] {
        let mut doc = level(ORIGIN);
        let camera = doc.ensure_current_camera().unwrap();
        let props = doc.dom.get_by_ref(camera).unwrap().properties.clone();
        frame_unposed_place(&mut doc);
        assert_eq!(doc.dom.get_by_ref(camera).unwrap().properties, props);
        let game = open(&doc, xml);
        assert_eq!(game.cam.pos, Vec3::ZERO);
        assert_eq!(game.cam.forward(), Vec3::NEG_Z);
        assert_eq!(game.cam.fov_deg, 55.);
    }
}

#[test]
fn framing_scales_with_the_subject_and_survives_the_first_gesture() {
    let mut distances = Vec::new();
    for scale in [0.25_f32, 1., 16.] {
        let mut doc = level("");
        let ws = doc.workspace().unwrap();
        let part = doc.dom.descendants_of(ws)
            .find(|item| item.class == "Part" && item.properties.contains_key(&ustr("CFrame")))
            .unwrap()
            .referent();
        let size = rbx_dom_weak::types::Vector3::new(scale * 0.25, scale, scale * 0.5);
        doc.set_prop_live(part, ustr("Size"), Variant::Vector3(size));
        let raw = open(&doc, false);
        frame_unposed_place(&mut doc);
        let mut saved = open(&doc, true);
        let camera = &mut saved.cam;
        assert!(camera.pos.distance(raw.cam.pos) < 1e-4);
        let distance = camera.focus_distance();
        assert!(distance > camera.near);
        distances.push(distance / scale);
        let focus = camera.focus;
        camera.orbit(1., 0., &Default::default());
        assert!((distance - camera.focus_distance()).abs() < 1e-4);
        camera.preview_pinch(1.05);
        let pinched = camera.focus_distance();
        assert!((pinched * 1.05 - distance).abs() < 1e-4);
        camera.preview_wheel(0.25);
        assert!(camera.focus_distance() < pinched);
        assert!(camera.focus.distance(focus) < 1e-4);
    }
    for pair in distances.windows(2) {
        assert!((pair[0] - pair[1]).abs() < 1e-4, "{distances:?}");
    }
}

fn piece(doc: &mut Document, parent: Ref, center: Vec3, size: Vec3) {
    let pose = Xform {
        pos: center,
        rot: Mat3::IDENTITY,
    };
    doc.dom.insert(
        parent,
        InstanceBuilder::new("Part")
            .with_property("Size", rv3(size))
            .with_property("CFrame", pose.to_cframe()),
    );
}

fn assembly(center: Vec3) -> Document {
    let mut doc = Document::empty();
    doc.ensure_services();
    doc.ensure_current_camera().unwrap();
    let workspace = doc.workspace().unwrap();
    let folder = doc.dom.insert(workspace, InstanceBuilder::new("Folder"));
    let model = doc.dom.insert(folder, InstanceBuilder::new("Model"));
    // Only the outer shell spans both ends. Interior detail is concentrated
    // above the midpoint and must not move the focus or shorten the fit.
    piece(&mut doc, model, center, Vec3::new(0.5, 2., 0.5));
    piece(
        &mut doc,
        model,
        center + Vec3::Y * 0.27,
        Vec3::new(0.5, 0.81, 0.5),
    );
    for y in [0.06, 0.16, 0.28, 0.37, 0.46, 0.52] {
        piece(&mut doc, model, center + Vec3::Y * y, Vec3::splat(0.1));
    }
    doc
}

fn add_surround(doc: &mut Document, center: Vec3) {
    let workspace = doc.workspace().unwrap();
    piece(
        doc,
        workspace,
        center - Vec3::Y * 1.125,
        Vec3::new(12., 0.25, 12.),
    );
    piece(
        doc,
        workspace,
        center - Vec3::Z * 1.5,
        Vec3::new(12., 10., 0.25),
    );
}

fn check_box(game: &Game, center: Vec3, half: Vec3) {
    let view = &game.cam;
    assert!(view.focus.distance(center) < 1e-4, "{:?}", view.focus);
    let slope = (0.5 * view.fov_deg.to_radians()).tan();
    for x in [-half.x, half.x] {
        for y in [-half.y, half.y] {
            for z in [-half.z, half.z] {
                let ray = center + Vec3::new(x, y, z) - view.pos;
                let depth = ray.dot(view.forward());
                assert!(depth >= view.near);
                assert!(ray.dot(view.right()).abs() <= depth * slope);
                assert!(ray.dot(view.up()).abs() <= depth * slope);
            }
        }
    }
}

#[test]
fn complete_model_fits_before_and_after_the_surround_is_added() {
    let center = Vec3::new(15., 1., -4.);
    let half = Vec3::new(0.25, 1., 0.25);
    for xml in [false, true] {
        let mut staged = assembly(center);
        let raw = open(&staged, xml);
        check_box(&raw, center, half);
        frame_unposed_place(&mut staged);
        add_surround(&mut staged, center);
        frame_unposed_place(&mut staged);
        let saved = open(&staged, xml);
        check_box(&saved, center, half);
        let mut together = assembly(center);
        add_surround(&mut together, center);
        frame_unposed_place(&mut together);
        let single = open(&together, xml);
        check_box(&single, center, half);
        assert!(single.cam.pos.distance(saved.cam.pos) < 1e-4);
        assert!(raw.cam.pos.distance(saved.cam.pos) < 1e-4);
    }
}

#[test]
fn intersecting_loose_parts_and_spread_out_subjects_keep_their_extents() {
    let center = Vec3::Y;
    let mut doc = assembly(center);
    let ws = doc.workspace().unwrap();
    piece(&mut doc, ws, center + Vec3::X * 0.375, Vec3::splat(0.5));
    check_box(
        &open(&doc, false),
        center + Vec3::X * 0.1875,
        Vec3::new(0.4375, 1., 0.25),
    );
    let other = doc.dom.insert(ws, InstanceBuilder::new("Model"));
    piece(
        &mut doc,
        other,
        center - Vec3::X * 256.,
        Vec3::new(256., 1., 1.),
    );
    let low = -384.;
    let high = 0.625;
    check_box(
        &open(&doc, true),
        center + Vec3::X * ((low + high) * 0.5),
        Vec3::new((high - low) * 0.5, 1., 0.5),
    );
}

#[test]
fn focus_without_a_camera_pose_remains_the_orbit_pivot() {
    let mut doc = assembly(Vec3::Y);
    let camera = doc.ensure_current_camera().unwrap();
    let pivot = Xform {
        pos: Vec3::new(-1., 0., 0.25),
        rot: Mat3::from_rotation_y(0.5),
    };
    let focus = Variant::CFrame(pivot.to_cframe());
    doc.set_prop_live(camera, ustr("Focus"), focus.clone());
    let before = open(&doc, true);
    assert_eq!(before.cam.focus, pivot.pos);
    frame_unposed_place(&mut doc);
    assert_eq!(
        doc.dom
            .get_by_ref(camera)
            .unwrap()
            .properties
            .get(&ustr("Focus")),
        Some(&focus)
    );
    let saved = open(&doc, false);
    assert_eq!(saved.cam.focus, pivot.pos);
    assert!(before.cam.pos.distance(saved.cam.pos) < 1e-4);
}
