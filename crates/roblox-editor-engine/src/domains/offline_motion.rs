//! Original motion for the default Animate slots in the isolated players.
//! The IDs identify slots in default_scripts::built_in_animate, not downloads.
//! These key poses and timings are authored estimates. We bake them once per
//! requested clip so the normal Animator owns fades, priority and replication.

use super::{Frame, Key, KeyframeJoints, ParsedKfs};
use glam::{Mat3, Quat, Vec3};
use rbx_dom_weak::ustr;
use roblox_editor_core::{math::Xform, rig_type::RigType};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Idle,
    Walk,
    Run,
    Jump,
    Fall,
    Sit,
    Climb,
    Swim,
    Float,
}

/// Called after a cache miss, only for the built-in slots. A custom clip
/// keeps its own normal load / failure semantics even if it ends in digits.
pub(super) fn clip(id: &str, number: u64) -> Option<ParsedKfs> {
    use Motion::*;
    use RigType::*;
    let suffix = id.strip_prefix("http://www.roblox.com/asset/?id=")?;
    if suffix.parse::<u64>().ok()? != number {
        return None;
    }
    let (rig, motion, length) = match number {
        180435571 | 180435792 => (R6, Idle, 3.6),
        180426354 => (R6, Run, 0.64),
        125750702 => (R6, Jump, 0.55),
        180436148 => (R6, Fall, 1.1),
        178130996 => (R6, Sit, 2.8),
        180436334 => (R6, Climb, 0.95),
        507766388 | 507766666 => (R15, Idle, 3.6),
        913402848 => (R15, Walk, 0.88),
        913376220 => (R15, Run, 0.58),
        507765000 => (R15, Jump, 0.55),
        507767968 => (R15, Fall, 1.1),
        2506281703 => (R15, Sit, 2.8),
        507765644 => (R15, Climb, 0.95),
        913384386 => (R15, Swim, 1.1),
        913389285 => (R15, Float, 2.2),
        _ => return None,
    };
    roblox_editor_core::studio_vfs::resolved_preview_asset(number);
    Some(bake(rig, motion, length))
}

const INTERVALS: usize = 16;

fn bake(rig: RigType, motion: Motion, length: f64) -> ParsedKfs {
    let mut keys = KeyframeJoints::default();
    let mut frames = Vec::with_capacity(INTERVALS + 1);
    let looped = motion != Motion::Jump;
    for i in 0..=INTERVALS {
        let t = length * i as f64 / INTERVALS as f64;
        let phase = if looped && i == INTERVALS {
            0.0
        } else {
            i as f32 / INTERVALS as f32
        };
        let mut pose = Pose {
            t,
            rig,
            keys: &mut keys,
        };
        pose.torso(motion, phase);
        for side in [-1.0, 1.0] {
            pose.limbs(motion, phase, side);
        }
        frames.push(Frame {
            t,
            lookup_t: t,
            fire: false,
            name: String::new(),
            markers: Vec::new(),
        });
    }
    ParsedKfs {
        keys: keys.into(),
        frames: frames.into(),
        length,
        looped,
        facs: Default::default(),
        rig: None,
        priority: Some(1000), // Enum.AnimationPriority.Core
        packed: false,
    }
}

struct Pose<'a> {
    t: f64,
    rig: RigType,
    keys: &'a mut KeyframeJoints,
}

impl Pose<'_> {
    fn key(&mut self, parent: &str, child: &str, lift: f32, angles: Vec3) {
        let mut cf = Xform::from_orientation_deg(Vec3::Y * lift, angles);
        if self.rig == RigType::R6 {
            // C0 of each classic motor is rotated (rig::R6_CLASSIC_JOINTS).
            // Author in character space and transform into that joint frame.
            let basis = match child {
                "Left Arm" | "Left Leg" => Mat3::from_cols(Vec3::Z, Vec3::Y, -Vec3::X),
                "Right Arm" | "Right Leg" => Mat3::from_cols(-Vec3::Z, Vec3::Y, Vec3::X),
                _ => Mat3::from_cols(-Vec3::X, Vec3::Z, Vec3::Y),
            };
            cf.rot = basis.transpose() * cf.rot * basis;
            cf.pos = basis.transpose() * cf.pos;
        }
        let keys = self
            .keys
            .entry((ustr(parent), ustr(child)))
            .or_insert_with(|| Vec::with_capacity(INTERVALS + 1));
        keys.push(Key {
            t: self.t,
            cf,
            rotation: Quat::from_mat3(&cf.rot),
            style: ustr("Linear"),
            dir: ustr("In"),
        });
    }

    fn torso(&mut self, motion: Motion, phase: f32) {
        use Motion::*;
        let (swing, weight) = (TAU * phase).sin_cos();
        let (lift, lean, twist, roll) = match motion {
            Idle | Sit => (0.02 * swing, 1.5 * weight, 3.0 * swing, 1.2 * weight),
            Walk => (
                0.05 - 0.11 * swing * swing,
                -4.0,
                -7.0 * swing,
                3.0 * weight,
            ),
            Run => (
                0.12 - 0.21 * swing * swing,
                -14.0,
                -12.0 * swing,
                5.0 * weight,
            ),
            Jump => (0.0, -14.0 * (PI * phase).sin(), 4.0, 2.0),
            Fall => (0.0, -8.0 + 3.0 * swing, 0.0, 3.0 * weight),
            Climb => (0.06 * swing, -6.0, 5.0 * swing, 3.0 * weight),
            Swim => (0.06 * swing, -4.0, 5.0 * swing, 14.0 * weight),
            Float => (0.09 * swing, 4.0, 4.0 * swing, 6.0 * weight),
        };
        let upper = if self.rig == RigType::R15 {
            self.key(
                "HumanoidRootPart",
                "LowerTorso",
                lift,
                Vec3::new(0.0, -0.4 * twist, roll),
            );
            self.key(
                "LowerTorso",
                "UpperTorso",
                0.0,
                Vec3::new(lean, 1.4 * twist, -0.4 * roll),
            );
            "UpperTorso"
        } else {
            self.key(
                "HumanoidRootPart",
                "Torso",
                lift,
                Vec3::new(lean, twist, roll),
            );
            "Torso"
        };
        self.key(
            upper,
            "Head",
            0.0,
            Vec3::new(-0.7 * lean, -0.8 * twist, -0.5 * roll),
        );
    }

    fn limbs(&mut self, motion: Motion, phase: f32, side: f32) {
        use Motion::*;
        let swing = (TAU * phase).sin() * side;
        let recovery = ((TAU * phase).cos() * side).max(0.0);
        let rise = (PI * phase).sin();
        // Arms swing opposite the thighs. A returning leg folds its knee
        // during toe-off, then extends again for heel strike.
        let (arm, spread, elbow, thigh, knee, toe) = match motion {
            Idle => (-4.0 + 3.5 * swing, 5.0 + 1.5 * swing, 9.0, 0.0, 0.0, 0.0),
            Walk => (
                -12.0 - 26.0 * swing,
                5.0,
                24.0 - 8.0 * swing,
                29.0 * swing + 20.0 * recovery,
                -43.0 * recovery,
                -12.0 * recovery,
            ),
            Run => (
                -31.0 - 44.0 * swing,
                9.0,
                54.0 - 22.0 * swing,
                43.0 * swing + 33.0 * recovery + 8.0,
                -8.0 - 80.0 * recovery,
                -29.0 * recovery,
            ),
            Jump => (
                28.0 + 80.0 * rise,
                24.0 + 27.0 * rise,
                30.0,
                (25.0 + 23.0 * side) * rise,
                -36.0 * rise,
                -19.0,
            ),
            Fall => (
                9.0 * swing,
                81.0 + 12.0 * swing,
                18.0,
                14.0 * swing,
                -21.0,
                -14.0,
            ),
            Sit => (24.0 + swing, 8.0, 36.0, 90.0, -90.0, 0.0),
            Climb => (
                116.0 - 39.0 * swing,
                14.0,
                14.0,
                33.0 + 30.0 * swing,
                -41.0 - 38.0 * swing,
                0.0,
            ),
            Swim => (
                81.0 - 82.0 * swing,
                23.0,
                17.0,
                21.0 * swing,
                -30.0 * recovery,
                -30.0,
            ),
            Float => (
                18.0 * swing,
                56.0 + 13.0 * swing,
                25.0,
                14.0 + 18.0 * swing,
                -22.0,
                -18.0,
            ),
        };
        let right = side > 0.0;
        if self.rig == RigType::R6 {
            let arm = if motion == Run { -46.0 * swing } else { arm };
            let leg = if motion == Run { 39.0 * swing } else { thigh };
            self.key(
                "Torso",
                if right { "Right Arm" } else { "Left Arm" },
                0.0,
                Vec3::new(arm, 0.0, side * spread),
            );
            self.key(
                "Torso",
                if right { "Right Leg" } else { "Left Leg" },
                0.0,
                Vec3::X * leg,
            );
            return;
        }
        let (upper, lower, hip, shin, foot) = if right {
            (
                "RightUpperArm",
                "RightLowerArm",
                "RightUpperLeg",
                "RightLowerLeg",
                "RightFoot",
            )
        } else {
            (
                "LeftUpperArm",
                "LeftLowerArm",
                "LeftUpperLeg",
                "LeftLowerLeg",
                "LeftFoot",
            )
        };
        self.key("UpperTorso", upper, 0.0, Vec3::new(arm, 0.0, side * spread));
        self.key(upper, lower, 0.0, Vec3::X * elbow);
        self.key("LowerTorso", hip, 0.0, Vec3::X * thigh);
        self.key(hip, shin, 0.0, Vec3::X * knee);
        self.key(shin, foot, 0.0, Vec3::X * (toe - thigh - knee));
    }
}

#[cfg(test)]
mod tests {
    use super::super::sample_keys;
    use super::*;

    fn built_in(number: u64) -> ParsedKfs {
        clip(&format!("http://www.roblox.com/asset/?id={number}"), number).unwrap()
    }

    #[test]
    fn only_known_default_slots_have_local_poses() {
        assert!(clip("rbxtemp://913402848", 913402848).is_none());
        assert!(clip("rbxassetid://913402848", 913402848).is_none());
        assert!(clip("http://www.roblox.com/asset/?id=11111", 11111).is_none());
        for number in [
            180435571, 180435792, 180426354, 125750702, 180436148, 178130996, 180436334, 507766388,
            507766666, 913402848, 913376220, 507765000, 507767968, 2506281703, 507765644,
            913384386, 913389285,
        ] {
            let seq = built_in(number);
            assert!(seq.length > 0.0);
            assert_eq!(seq.looped, !matches!(number, 125750702 | 507765000));
            assert!(seq.keys.values().any(|keys| {
                let a = sample_keys(keys, 0.0).unwrap();
                let b = sample_keys(keys, seq.length * 0.23).unwrap();
                a != b
            }));
            for keys in seq.keys.values() {
                assert_eq!(keys.first().unwrap().t, 0.0);
                assert_eq!(keys.last().unwrap().t, seq.length);
                assert!(keys.windows(2).all(|pair| pair[0].t < pair[1].t));
                if seq.looped {
                    assert_eq!(keys.first().unwrap().cf, keys.last().unwrap().cf);
                }
            }
        }
    }

    #[test]
    fn opposing_arms_and_legs_swing_in_the_correct_motor_basis() {
        for number in [180426354, 913402848, 913376220] {
            let seq = built_in(number);
            let r6 = number == 180426354;
            let right_forward = |child: &str, basis: Mat3| {
                let keys = seq
                    .keys
                    .iter()
                    .find(|((_, name), _)| name.as_str() == child)
                    .unwrap()
                    .1;
                let pose = sample_keys(keys, seq.length / 4.0).unwrap();
                (basis * pose.rot * basis.transpose() * -Vec3::Y).dot(-Vec3::Z)
            };
            if r6 {
                let right = Mat3::from_rotation_y(std::f32::consts::FRAC_PI_2);
                assert!(right_forward("Right Leg", right) > 0.3);
                assert!(right_forward("Right Arm", right) < -0.3);
                assert!(right_forward("Left Leg", right.transpose()) < -0.3);
            } else {
                assert!(right_forward("RightUpperLeg", Mat3::IDENTITY) > 0.3);
                assert!(right_forward("RightUpperArm", Mat3::IDENTITY) < -0.3);
                assert!(right_forward("LeftUpperLeg", Mat3::IDENTITY) < -0.3);
            }
        }
    }
}
