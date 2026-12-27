//! Exercise the opening view both when loading raw place files and after the
//! headless export path has serialized its initial camera.
use glam::Vec3;
use rbx_dom_weak::{types::Variant, ustr};
use roblox_editor_core::doc::{DocKind, Document};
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
