//! How far things go in the picture while the shutter is open. A frame that
//! is the mean of a few pictures shows a fast hand as a few hands, so it
//! needs more of them the farther something goes, and a calm one does not.
use crate::game::Game;
use egui::{Pos2, Rect};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{is_a, xform_of, Document};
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
pub(super) struct Places(HashMap<(Ref, u8), Pos2>);

impl Places {
    pub(super) fn of(game: &Game, size: [u32; 2]) -> Self {
        let doc = &game.doc;
        let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
        let mut places = HashMap::new();
        let Some(workspace) = doc.workspace() else { return Self(places) };
        for inst in doc.dom.descendants_of(workspace) {
            let r = inst.referent();
            let mut add = |n: u8, at: Vec3| {
                if let Some(p) = game.cam.project(picture, at).filter(|p| picture.contains(*p)) {
                    places.insert((r, n), p);
                }
            };
            if is_a(&inst.class, "BasePart") {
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
                }
            }
        }
        Self(places)
    }

    /// The farthest anything flew in the picture from `before` to here.
    pub(super) fn farthest(&self, before: &Self, size: [u32; 2]) -> f32 {
        let put = PUT * size[0].min(size[1]) as f32;
        let ways = self.0.iter().filter_map(|(end, at)| Some(before.0.get(end)?.distance(*at)));
        ways.filter(|way| *way < put).fold(0.0, f32::max)
    }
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
        let before = Places(HashMap::from([(end(0), Pos2::new(10.0, 10.0)), (end(1), Pos2::new(10.0, 10.0))]));
        let now = Places(HashMap::from([(end(0), Pos2::new(13.0, 14.0)), (end(1), Pos2::new(900.0, 10.0)), (end(2), Pos2::new(5.0, 5.0))]));
        assert_eq!(now.farthest(&before, [1080, 1920]), 5.0);
    }
}
