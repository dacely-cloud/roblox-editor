//! KeyframeSequence clips decoded on the page's decode workers.
//!
//! In the browser an asset job runs on the simulation's own thread, and one clip
//! took 42 to 67 ms there: two to four steps late at once. A decode worker reads the
//! file and sends back only the keys, which take a small part of that to rebuild.

use super::{DecodedClip, FloatKey, Frame, Key, KeyframeJoints, ParsedKfs};
use glam::{Mat3, Quat, Vec3};
use rbx_dom_weak::{ustr, Ustr};
use roblox_editor_core::math::Xform;
use roblox_editor_core::offload::{Reader, Writer};

/// What a clip job brought.
pub(super) enum Arrived {
    Decoded(Option<DecodedClip>),
    /// Not a KeyframeSequence: its instances are read here.
    ReadHere,
}

const KEYFRAMES: u32 = 1;
const OTHER: u32 = 2;
/// Marks an absent index.
const NONE: u32 = u32::MAX;
/// A key as [`write`] lays it out.
const KEY_BYTES: usize = 8 + 16 * 4 + 2 * 4;

/// Decodes a clip on a decode worker, for [`arrived`].
pub fn work(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut w = Writer::default();
    match super::decode_and_parse_clip(bytes) {
        Some(DecodedClip::Kfs(clip)) => {
            w.u32(KEYFRAMES);
            write(&mut w, &clip);
        }
        Some(DecodedClip::Other(_)) => w.u32(OTHER),
        None => return Err("animation: not a Roblox file".into()),
    }
    Ok(w.0)
}

/// What [`work`] sent, or the error it reported.
pub(super) fn arrived(result: Result<Vec<u8>, String>) -> Arrived {
    let Ok(bytes) = result else { return Arrived::Decoded(None) };
    let mut r = Reader::new(&bytes);
    match r.u32() {
        Ok(KEYFRAMES) => match read(&mut r) {
            Ok(clip) if r.done() => Arrived::Decoded(Some(DecodedClip::Kfs(clip))),
            _ => Arrived::ReadHere,
        },
        _ => Arrived::ReadHere,
    }
}

/// Every name once, in the order of first use.
#[derive(Default)]
struct Names {
    list: Vec<Ustr>,
    at: rustc_hash::FxHashMap<Ustr, u32>,
}

impl Names {
    fn of(&mut self, name: Ustr) -> u32 {
        *self.at.entry(name).or_insert_with(|| {
            self.list.push(name);
            self.list.len() as u32 - 1
        })
    }
}

fn write(out: &mut Writer, clip: &ParsedKfs) {
    let mut names = Names::default();
    let mut w = Writer::default();
    w.u32(clip.keys.len() as u32);
    for ((parent, child), list) in clip.keys.iter() {
        w.u32(names.of(*parent));
        w.u32(names.of(*child));
        w.u32(list.len() as u32);
        for k in list {
            w.f64(k.t);
            w.f32s(&k.cf.pos.to_array());
            w.f32s(&k.cf.rot.to_cols_array());
            w.f32s(&k.rotation.to_array());
            w.u32(names.of(k.style));
            w.u32(names.of(k.dir));
        }
    }
    w.u32(clip.facs.len() as u32);
    for (control, list) in clip.facs.iter() {
        w.u32(names.of(*control));
        w.u32(list.len() as u32);
        for k in list {
            for v in [k.t, k.v, k.left, k.right] {
                w.f64(v);
            }
            w.u32(u32::from(k.mode) | u32::from(k.packed) << 8);
            let (style, dir) = k.pose_ease.map_or((NONE, NONE), |(s, d)| (names.of(s), names.of(d)));
            w.u32(style);
            w.u32(dir);
        }
    }
    w.u32(clip.frames.len() as u32);
    for f in clip.frames.iter() {
        w.f64(f.t);
        w.f64(f.lookup_t);
        w.u32(u32::from(f.fire));
        w.bytes(f.name.as_bytes());
        w.u32(f.markers.len() as u32);
        for (name, value) in &f.markers {
            w.bytes(name.as_bytes());
            w.bytes(value.as_bytes());
        }
    }
    w.f64(clip.length);
    w.u32(u32::from(clip.packed) | u32::from(clip.looped) << 1);
    w.u32(clip.priority.unwrap_or(NONE));
    w.u32(u32::from(clip.rig.is_some()));
    if let Some(rig) = &clip.rig {
        rig.write(&mut w);
    }
    out.u32(names.list.len() as u32);
    for name in &names.list {
        out.bytes(name.as_bytes());
    }
    out.0.append(&mut w.0);
}

fn text(r: &mut Reader) -> Result<String, String> {
    String::from_utf8(r.bytes()?.to_vec()).map_err(|e| e.to_string())
}

fn read(r: &mut Reader) -> Result<ParsedKfs, String> {
    let mut names = Vec::new();
    for _ in 0..r.u32()? {
        names.push(ustr(std::str::from_utf8(r.bytes()?).map_err(|e| e.to_string())?));
    }
    let name = |i: u32| names.get(i as usize).copied().ok_or_else(|| "animation: unknown name".to_string());
    let mut keys = KeyframeJoints::default();
    for _ in 0..r.u32()? {
        let joint = (name(r.u32()?)?, name(r.u32()?)?);
        let count = r.u32()? as usize;
        let mut list = Vec::with_capacity(count.min(r.left() / KEY_BYTES));
        for _ in 0..count {
            list.push(Key {
                t: r.f64()?,
                cf: Xform { pos: Vec3::from_array(r.f32s()?), rot: Mat3::from_cols_array(&r.f32s()?) },
                rotation: Quat::from_array(r.f32s()?),
                style: name(r.u32()?)?,
                dir: name(r.u32()?)?,
            });
        }
        keys.insert(joint, list);
    }
    let mut facs: rustc_hash::FxHashMap<Ustr, Vec<FloatKey>> = Default::default();
    for _ in 0..r.u32()? {
        let control = name(r.u32()?)?;
        let mut list = Vec::new();
        for _ in 0..r.u32()? {
            let (t, v, left, right) = (r.f64()?, r.f64()?, r.f64()?, r.f64()?);
            let flags = r.u32()?;
            let (style, dir) = (r.u32()?, r.u32()?);
            let pose_ease = if style == NONE { None } else { Some((name(style)?, name(dir)?)) };
            list.push(FloatKey { t, mode: flags as u8, v, left, right, pose_ease, packed: flags >> 8 != 0 });
        }
        facs.insert(control, list);
    }
    let mut frames = Vec::new();
    for _ in 0..r.u32()? {
        let (t, lookup_t, fire, name) = (r.f64()?, r.f64()?, r.u32()? != 0, text(r)?);
        let mut markers = Vec::new();
        for _ in 0..r.u32()? {
            markers.push((text(r)?, text(r)?));
        }
        frames.push(Frame { t, lookup_t, fire, name, markers });
    }
    let length = r.f64()?;
    let flags = r.u32()?;
    let priority = Some(r.u32()?).filter(|p| *p != NONE);
    let rig = match r.u32()? {
        0 => None,
        _ => Some(super::super::anim_retarget::Rig::read(r)?),
    };
    Ok(ParsedKfs {
        keys: keys.into(), facs: facs.into(), frames: frames.into(),
        packed: flags & 1 != 0, length, looped: flags & 2 != 0, priority, rig: rig.map(Into::into),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{BinaryString, CFrame, Enum, Matrix3, Variant, Vector3};
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    fn file(root: InstanceBuilder) -> Vec<u8> {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let top = dom.root_ref();
        dom.insert(top, root);
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        bytes
    }

    /// `count` keyframes at the times `at` gives, two joints and a face control, a
    /// marker on the second.
    fn sequence(count: usize, style: u32, at: impl Fn(usize) -> f32) -> InstanceBuilder {
        let pose = |name: &str, i: usize| {
            let rot = Mat3::from_rotation_y(0.3 * i as f32 + 0.1);
            let row = |v: Vec3| Vector3::new(v.x, v.y, v.z);
            let t = rot.transpose();
            let frame = CFrame::new(Vector3::new(0.1 * i as f32, 1.0, -0.7), Matrix3::new(row(t.x_axis), row(t.y_axis), row(t.z_axis)));
            InstanceBuilder::new("Pose")
                .with_name(name)
                .with_property("Weight", Variant::Float32(1.0))
                .with_property("EasingStyle", Variant::Enum(Enum::from_u32(style)))
                .with_property("CFrame", Variant::CFrame(frame))
        };
        let mut out = InstanceBuilder::new("KeyframeSequence")
            .with_property("Loop", Variant::Bool(true))
            .with_property("Priority", Variant::Enum(Enum::from_u32(2)));
        for i in 0..count {
            let mut key = InstanceBuilder::new("Keyframe")
                .with_name(format!("Schlüssel {i}"))
                .with_property("Time", Variant::Float32(at(i)))
                .with_child(pose("LowerTorso", i).with_child(pose("UpperTorso", i)))
                .with_child(
                    InstanceBuilder::new("NumberPose").with_name("JawDrop").with_property("Value", Variant::Float64(0.1 * i as f64)),
                );
            if i == 1 {
                key = key.with_child(
                    InstanceBuilder::new("KeyframeMarker").with_name("Footstep").with_property("Value", Variant::String("Left".into())),
                );
            }
            out = out.with_child(key);
        }
        out
    }

    /// Everything a clip holds; its maps have no order.
    fn all_of(clip: &ParsedKfs) -> String {
        let mut keys: Vec<String> = clip
            .keys
            .iter()
            .map(|(joint, list)| {
                let list: Vec<_> = list.iter().map(|k| (k.t, k.cf.pos, k.cf.rot, k.rotation, k.style, k.dir)).collect();
                format!("{joint:?} {list:?}")
            })
            .collect();
        keys.sort();
        let mut facs: Vec<String> = clip
            .facs
            .iter()
            .map(|(control, list)| {
                let list: Vec<_> = list.iter().map(|k| (k.t, k.mode, k.v, k.left, k.right, k.pose_ease, k.packed)).collect();
                format!("{control:?} {list:?}")
            })
            .collect();
        facs.sort();
        let frames: Vec<_> = clip.frames.iter().map(|f| (f.t, f.lookup_t, f.fire, &f.name, &f.markers)).collect();
        format!(
            "{keys:#?} {facs:#?} {frames:?} {} {} {} {:?} {:?}",
            clip.packed, clip.length, clip.looped, clip.priority, clip.rig
        )
    }

    fn here(bytes: &[u8]) -> ParsedKfs {
        match super::super::decode_and_parse_clip(bytes) {
            Some(DecodedClip::Kfs(clip)) => clip,
            _ => panic!("no clip"),
        }
    }

    fn sent(bytes: &[u8]) -> ParsedKfs {
        match arrived(work(bytes)) {
            Arrived::Decoded(Some(DecodedClip::Kfs(clip))) => clip,
            _ => panic!("the clip did not arrive"),
        }
    }

    #[test]
    fn a_clip_from_a_decode_worker_is_the_one_read_here() {
        let clips = [
            // evenly keyed and linear (packed), eased with uneven times, a single key
            file(sequence(9, 0, |i| i as f32 / 30.0)),
            file(sequence(7, 2, |i| (i * i) as f32 / 17.0)),
            file(sequence(1, 0, |_| 0.0)),
        ];
        let packed = clips.each_ref().map(|bytes| here(bytes).packed);
        assert!(packed[0] && !packed[1], "{packed:?}");
        for bytes in &clips {
            let clip = here(bytes);
            assert!(clip.keys.len() == 2 && clip.facs.len() == 1, "{}", all_of(&clip));
            assert_eq!(all_of(&sent(bytes)), all_of(&clip));
        }
    }

    #[test]
    fn a_clips_own_rig_arrives_too() {
        let block = |per: usize, one: &dyn Fn(usize) -> Vec<u8>| {
            let mut b = [1u32.to_le_bytes(), 3u32.to_le_bytes()].concat();
            (0..3).for_each(|i| b.extend(one(i)));
            assert_eq!(b.len(), 8 + 3 * per);
            BinaryString::from(b)
        };
        let frame = |x: f32| {
            let of = move |i: usize| {
                let v = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x, i as f32, 0.5];
                v.iter().flat_map(|f: &f32| f.to_le_bytes()).collect::<Vec<u8>>()
            };
            block(48, &of)
        };
        let rig = InstanceBuilder::new("AnimationRigData")
            .with_property("label", block(4, &|i| (i as u32 + 1).to_le_bytes().to_vec()))
            .with_property("parent", block(2, &|i| (i as u16).to_le_bytes().to_vec()))
            .with_property("preTransform", frame(0.25))
            .with_property("postTransform", frame(-1.5))
            .with_property("transform", frame(3.0));
        let bytes = file(sequence(3, 0, |i| i as f32).with_child(rig));
        let clip = here(&bytes);
        assert_eq!(clip.rig.as_ref().map(|r| r.nodes.len()), Some(3));
        assert_eq!(all_of(&sent(&bytes)), all_of(&clip));
    }

    #[test]
    fn what_no_worker_can_send_is_read_here() {
        assert!(matches!(arrived(work(&file(InstanceBuilder::new("CurveAnimation")))), Arrived::ReadHere));
        assert!(matches!(arrived(work(b"no file")), Arrived::Decoded(None)));
        let whole = work(&file(sequence(4, 0, |i| i as f32))).unwrap();
        for damaged in [whole[..whole.len() - 1].to_vec(), [&whole[..], &[0]].concat(), Vec::new()] {
            assert!(matches!(arrived(Ok(damaged)), Arrived::ReadHere));
        }
    }
}
