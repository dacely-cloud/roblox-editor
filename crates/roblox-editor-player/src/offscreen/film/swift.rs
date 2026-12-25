//! How far things go in the picture while the shutter is open. A frame that
//! is the mean of a few pictures shows a fast hand as a few hands, so it
//! needs more of them the farther something goes, and a calm one does not.
use crate::game::Game;
use egui::{Pos2, Rect};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{is_a, xform_of, Document};
use roblox_editor_core::math::Xform;
use roblox_editor_core::{attachment, body};
use std::collections::HashMap;

/// The most pixels between two pictures of a frame that still read as one
/// smear, in a picture of 1080 on its smaller side.
const APART: f32 = 5.0;
const SIDE: f32 = 1080.0;
/// The fewest ticks a frame is drawn at.
const FEWEST: u32 = 4;
/// What goes farther in one tick, as a share of the picture's smaller side,
/// was put there and did not fly.
const PUT: f32 = 0.12;
/// How far a face may go while the shutter is open, as a share of its own
/// height. Beyond that nobody can read it, which a film avoids.
const READABLE: f32 = 0.12;
/// The smallest face that is there to be read, as a share of the picture's
/// smaller side, and how much of its front has to look this way.
const FACE: f32 = 0.08;
const FRONT: f32 = 0.2;
/// About how much of a figure's height its head is.
const SKULL: f32 = 0.25;
/// The corners and the middle of the front of a head.
const FRONTS: [Vec3; 5] = [
    Vec3::new(0.0, 0.0, -0.5),
    Vec3::new(0.4, 0.4, -0.5),
    Vec3::new(-0.4, 0.4, -0.5),
    Vec3::new(0.4, -0.4, -0.5),
    Vec3::new(-0.4, -0.4, -0.5),
];
/// The ends looked at on a part: its middle alone would miss a turn.
const ENDS: [Vec3; 5] = [
    Vec3::ZERO,
    Vec3::new(0.5, 0.5, 0.5),
    Vec3::new(-0.5, -0.5, 0.5),
    Vec3::new(-0.5, 0.5, -0.5),
    Vec3::new(0.5, -0.5, -0.5),
];

/// Where everything that can be seen stands in the picture at one tick.
#[derive(Default)]
pub(super) struct Places {
    ends: HashMap<(Ref, u8), Pos2>,
    /// The faces large enough to be read.
    faces: HashMap<Ref, [Pos2; 5]>,
}

impl Places {
    pub(super) fn of(game: &Game, size: [u32; 2]) -> Self {
        let doc = &game.doc;
        let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
        let (mut places, mut faces) = (HashMap::new(), HashMap::new());
        let Some(workspace) = doc.workspace() else { return Self::default() };
        for inst in doc.dom.descendants_of(workspace) {
            let r = inst.referent();
            let mut add = |n: u8, at: Vec3| {
                if let Some(p) = game.cam.project(picture, at).filter(|p| picture.contains(*p)) {
                    places.insert((r, n), p);
                }
            };
            if is_a(&inst.class, "BasePart") {
                if inst.name == "Head" {
                    faces.extend(face(game, picture, r).map(|face| (r, face)));
                }
                if let (true, Some(xf), Some(Variant::Vector3(s))) = (seen(doc, r), xform_of(doc, r), doc.prop(r, "Size")) {
                    let size = Vec3::new(s.x, s.y, s.z);
                    for (n, end) in ENDS.iter().enumerate() {
                        add(n as u8, xf.pos + xf.rot * (size * *end));
                    }
                }
            } else if is_a(&inst.class, "Attachment") && body::attachment_part(doc, r).is_some() {
                // (bones of a skin, ends of a beam or a trail)
                if let Some(xf) = attachment::world(doc, r, true) {
                    add(0, xf.pos);
                    if inst.class == "Bone" && inst.name.eq_ignore_ascii_case("head") {
                        faces.extend(skull(game, picture, r, &xf).map(|face| (r, face)));
                    }
                }
            }
        }
        Self { ends: places, faces }
    }

    /// The farthest anything flew in the picture from `before` to here.
    pub(super) fn farthest(&self, before: &Self, size: [u32; 2]) -> f32 {
        let put = PUT * size[0].min(size[1]) as f32;
        let ways = self.ends.iter().filter_map(|(end, at)| Some(before.ends.get(end)?.distance(*at)));
        ways.filter(|way| *way < put).fold(0.0, f32::max)
    }

    /// For how many of the shutter's `ticks` it may stay open so that every
    /// face can still be read, when they go on as from `before` to here.
    pub(super) fn open(&self, before: &Self, ticks: u32, size: [u32; 2]) -> u32 {
        let put = PUT * size[0].min(size[1]) as f32;
        let ways = self.faces.iter().filter_map(|(r, now)| {
            let way = before.faces.get(r)?.iter().zip(now).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
            (way < put).then(|| way / tall(now))
        });
        let way = ways.fold(0.0, f32::max);
        // (never so short that the rest of the picture stops flowing)
        ((READABLE / way.max(1e-6)) as u32).clamp(ticks.div_ceil(4), ticks)
    }
}

/// Where the front of a figure's head stands in the picture, if it looks this
/// way and is large enough to be read.
fn face(game: &Game, picture: Rect, head: Ref) -> Option<[Pos2; 5]> {
    let doc = &game.doc;
    if !moves(doc, doc.dom.get_by_ref(head)?.parent()) {
        return None;
    }
    let (xf, Some(Variant::Vector3(s))) = (xform_of(doc, head)?, doc.prop(head, "Size")) else { return None };
    if -(xf.rot.z_axis).dot((game.cam.pos - xf.pos).normalize_or_zero()) < FRONT {
        return None;
    }
    let size = Vec3::new(s.x, s.y, s.z);
    read(game, picture, FRONTS.map(|end| xf.pos + xf.rot * (size * end)))
}

/// The same of a figure that is one skin, whose head is a bone at the neck.
/// Which side of a bone is the front is not known, so every side counts.
fn skull(game: &Game, picture: Rect, bone: Ref, xf: &Xform) -> Option<[Pos2; 5]> {
    let high = skull_height(&game.doc, bone)?;
    read(game, picture, FRONTS.map(|end| xf.pos + xf.rot * (high * Vec3::new(end.x, end.y + 0.5, 0.0))))
}

/// How high the head is that hangs on this bone, by the height of its figure's skin.
pub(super) fn skull_height(doc: &Document, bone: Ref) -> Option<f32> {
    let mut figure = doc.dom.get_by_ref(bone)?.parent();
    while !moves(doc, figure) {
        figure = doc.dom.get_by_ref(figure)?.parent();
    }
    let heights = doc.dom.descendants_of(figure).filter(|i| i.class == "MeshPart").filter_map(|i| match doc.prop(i.referent(), "Size") {
        Some(Variant::Vector3(size)) => Some(size.y),
        _ => None,
    });
    Some(SKULL * heights.fold(0.0, f32::max))
}

/// Whether something is a figure: what animates it lies in it.
fn moves(doc: &Document, r: Ref) -> bool {
    doc.dom.get_by_ref(r).is_some_and(|figure| {
        let class = |&child: &Ref| doc.class_of(child).is_some_and(|class| class == "Humanoid" || class == "AnimationController");
        figure.children().iter().any(class)
    })
}

/// Where these places of a face stand in the picture, if it is large enough.
fn read(game: &Game, picture: Rect, places: [Vec3; 5]) -> Option<[Pos2; 5]> {
    let mut at = [Pos2::ZERO; 5];
    for (at, place) in at.iter_mut().zip(places) {
        *at = game.cam.project(picture, place)?;
    }
    (picture.contains(at[0]) && tall(&at) >= FACE * picture.width().min(picture.height())).then_some(at)
}

/// How high a face is in the picture.
fn tall(face: &[Pos2; 5]) -> f32 {
    (face[1].distance(face[3]).max(face[2].distance(face[4])) / 0.8).max(1.0)
}

fn seen(doc: &Document, r: Ref) -> bool {
    !matches!(doc.prop(r, "Transparency"), Some(Variant::Float32(t)) if t >= 0.9)
}

/// At how many of the shutter's `ticks` a frame is drawn, evenly spread, when
/// something goes `way` pixels from one tick to the next.
pub(super) fn pictures(ticks: u32, way: f32, size: [u32; 2]) -> u32 {
    let apart = APART * size[0].min(size[1]) as f32 / SIDE;
    let wanted = (way * ticks as f32 / apart).ceil() as u32;
    let mut stride = 1;
    while ticks % (stride * 2) == 0 && ticks / (stride * 2) >= wanted.max(FEWEST) {
        stride *= 2;
    }
    ticks / stride
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_has_more_pictures_the_farther_something_goes_in_it() {
        let size = [1080, 1920];
        assert_eq!([0.0, 1.2, 1.3, 2.6, 90.0].map(|way| pictures(16, way, size)), [4, 4, 8, 16, 16]);
        // Half the picture has half the pixels.
        assert_eq!(pictures(16, 1.2, [540, 960]), 8);
        // Fewer ticks than that are all drawn, and what cannot be halved stays whole.
        assert_eq!([1, 2, 3, 4, 6, 12].map(|ticks| pictures(ticks, 0.0, size)), [1, 2, 3, 4, 6, 6]);
    }

    #[test]
    fn what_was_put_somewhere_or_came_into_the_picture_did_not_fly() {
        let end = |n| (Ref::none(), n);
        let places = |ends| Places { ends: HashMap::from(ends), ..Places::default() };
        let before = places([(end(0), Pos2::new(10.0, 10.0)), (end(1), Pos2::new(10.0, 10.0)), (end(3), Pos2::new(5.0, 5.0))]);
        let now = places([(end(0), Pos2::new(13.0, 14.0)), (end(1), Pos2::new(900.0, 10.0)), (end(2), Pos2::new(5.0, 5.0))]);
        assert_eq!(now.farthest(&before, [1080, 1920]), 5.0);
    }

    #[test]
    fn a_face_that_flies_shortens_the_shutter() {
        // A face 200 pixels high that goes `way` pixels in a tick.
        let at = |x: f32| [(80.0, 100.0), (160.0, 20.0), (0.0, 20.0), (160.0, 180.0), (0.0, 180.0)].map(|(a, b)| Pos2::new(a + x, b));
        let places = |x: f32| Places { faces: HashMap::from([(Ref::none(), at(x))]), ..Places::default() };
        let open = |way: f32| places(way).open(&places(0.0), 16, [1080, 1920]);
        // Calm, a little, more, very fast, and put somewhere else.
        assert_eq!([0.0, 1.0, 3.0, 40.0, 500.0].map(open), [16, 16, 8, 4, 16]);
        assert_eq!(Places::default().open(&places(0.0), 16, [1080, 1920]), 16);
    }
}
