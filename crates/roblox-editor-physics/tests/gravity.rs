//! Character jump and fall timing must agree across native and web frame rates.
use glam::{Mat3, Vec3};
use rbx_dom_weak::{
    types::{Variant, Vector3},
    ustr, InstanceBuilder,
};
use roblox_editor_core::{body::State, doc::Document, math::Xform, mech};
use roblox_editor_physics::{
    humanoid::{Humanoid, StepIn},
    physics::{hum_body::HumCtl, Physics},
};

/// A single airborne root isolates takeoff and free fall from animation and
/// floor contacts. Leave fixed stepping off to exercise the real frame budget.
fn check_flight(fps: u32, jump: bool) {
    let mut doc = Document::new_place();
    let ws = doc.workspace().unwrap();
    if !jump {
        doc.set_prop_live(ws, ustr("Gravity"), Variant::Float32(80.0));
    }
    let model = doc.dom.insert(ws, InstanceBuilder::new("Model"));
    doc.dom.insert(model, InstanceBuilder::new("Humanoid"));
    let start = Xform {
        pos: Vec3::Y * 100.0,
        rot: Mat3::IDENTITY,
    };
    let root = doc.dom.insert(
        model,
        InstanceBuilder::new("Part")
            .with_name("HumanoidRootPart")
            .with_property("CFrame", start.to_cframe())
            .with_property("Size", Vector3::new(2.0, 2.0, 1.0)),
    );
    let mut physics = Physics::new_skipping(&mut doc, [root].into_iter().collect());
    physics.add_humanoid(&doc, model, root, &[(root, start)]);
    let ctl = HumCtl {
        hum: Humanoid {
            state: if jump {
                State::Jumping
            } else {
                State::Freefall
            },
            ..Default::default()
        },
        step: StepIn {
            floor: None,
            full_hip: 3.0,
            cos_max_slope: 0.0,
            ladder: false,
            jump_velocity: mech::JUMP_POWER,
            accel_scale: 1.0,
            ceiling: false,
        },
        floor_part: None,
        hrp: root,
        last: Default::default(),
        level: 1,
    };
    physics.set_humanoid_ctl(model, Some(ctl));
    let dt = 1.0 / fps as f32;
    let mut apex = 0.0f32;
    let mut airtime = None;
    for frame in 1..=fps {
        physics.step(&mut doc, dt);
        let (xf, _, _) = physics.humanoid_root(model).unwrap();
        let rise = xf.pos.y - start.pos.y;
        apex = apex.max(rise);
        if rise < 0.0 && airtime.is_none() {
            airtime = Some(frame as f32 * dt);
        }
    }
    let (xf, v, _) = physics.humanoid_root(model).unwrap();
    assert_eq!(physics.steps, 240, "world ticks at {fps} FPS");
    if jump {
        // Studio's JumpPower 50 reaches 53 studs/s. At low display rates
        // the highest sample may miss the peak by half a frame.
        let error = 196.2 * dt * dt / 8.0 + 0.005;
        assert!((apex - 7.269).abs() <= error, "peak {apex} at {fps} FPS");
        let air = airtime.expect("must descend past takeoff height");
        assert!(
            (0.54..=0.546 + dt).contains(&air),
            "airtime {air} at {fps} FPS"
        );
        // The takeoff tick cancels gravity. The next 239 apply 196.2.
        assert!((v.y - (53.0 - 196.2 * 239.0 / 240.0)).abs() < 0.01);
    } else {
        assert!((v.y + 80.0).abs() < 0.01, "custom gravity at {fps} FPS");
        assert!((xf.pos.y - 60.0).abs() < 0.2, "fall at {fps} FPS");
    }
}

#[test]
fn humanoid_jump_and_fall_follow_the_world_clock() {
    for fps in [20, 24, 30, 45, 60, 120, 240] {
        check_flight(fps, true);
        check_flight(fps, false);
    }
}
