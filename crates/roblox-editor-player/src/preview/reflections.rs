//! Script-free reflections for the preview host. Nothing in this module
//! changes a source part, inserts a camera flag, or starts the simulation.
use super::Game;
use glam::Vec3;
use rbx_dom_weak::types::Ref;
use roblox_editor_core::{doc::Document, embedded_assets, mech, time::Instant};
use roblox_editor_render::{
    render::{PartDraw, Renderer},
    skin,
};
use std::collections::HashMap;

pub(crate) struct Cover {
    pub(crate) id: String,
    pub(crate) initial: Vec3,
}

/// The actual opening document is retained while playing. World draws, on
/// the other hand, can survive a document change and be rekeyed in place.
#[derive(Default)]
pub(crate) struct OpeningSurfaces {
    document: Option<u64>,
    covers: HashMap<Ref, Cover>,
    originals: HashMap<Ref, Vec<PartDraw>>,
    repaint: Repaint,
}

impl OpeningSurfaces {
    pub(crate) fn place(doc: &Document, drawing: bool) -> Self {
        let mut opening = Self {
            document: Some(doc.id),
            ..Self::default()
        };
        if drawing {
            for (part, template) in embedded_assets::preview_wet_covers(&doc.dom) {
                // Validation binds this decimal name to the resident bytes.
                // Never ask the host for another URI supplied by a prototype.
                if let (Some(item), Some(initial)) = (
                    doc.dom.get_by_ref(template),
                    skin::initial_size_of(doc, template),
                ) {
                    let id = format!("rbxassetid://{}", item.name);
                    opening.covers.insert(part, Cover { id, initial });
                }
            }
        }
        opening
    }

    pub(crate) fn owns(&self, document: u64) -> bool {
        self.document == Some(document)
    }

    pub(crate) fn cover(&self, part: Ref) -> Option<&Cover> {
        self.covers.get(&part)
    }

    /// Save the original draw list before Renderer::set_item applies its
    /// own UV transforms. A later material upload replaces this value.
    pub(crate) fn remember(&mut self, part: Ref, base: PartDraw, extra: &[PartDraw]) {
        let original = self.originals.entry(part).or_default();
        original.clear();
        original.push(base);
        original.extend_from_slice(extra);
    }

    pub(crate) fn repaint(
        &mut self,
        assets: u64,
        size: [f32; 2],
        camera: [[f32; 4]; 4],
        eye: [f32; 3],
    ) -> bool {
        self.repaint.after(
            View {
                assets,
                size,
                camera,
                eye,
            },
            Instant::now(),
        )
    }

    fn restore(&mut self, renderer: Option<&mut Renderer>) {
        self.repaint = Repaint::default();
        if let Some(renderer) = renderer {
            for (part, original) in self.originals.drain() {
                renderer.set_item(part, original);
            }
        } else {
            self.originals.clear();
        }
    }
}

impl Game {
    /// Entering Play restores the original geometry before rekeying it.
    /// Returning from Play re-resolves only the opening view's water tiles.
    pub(crate) fn leave_opening(&mut self, old: u64) {
        let opening = &mut self.preview_assets.opening;
        if opening.owns(old) {
            opening.restore(self.renderer.as_deref_mut());
        }
    }

    pub(crate) fn resume_opening(&mut self) {
        let opening = &self.preview_assets.opening;
        if opening.owns(self.doc.id) && !opening.covers.is_empty() {
            for &part in opening.covers.keys() {
                self.draw_cache.refresh_material(part);
            }
            self.asset_gen = self.asset_gen.wrapping_add(1);
        }
    }
}

#[derive(PartialEq)]
struct View {
    assets: u64,
    size: [f32; 2],
    camera: [[f32; 4]; 4],
    eye: [f32; 3],
}

#[derive(Default)]
struct Repaint {
    last: Option<(View, Instant)>,
    requested: bool,
}

impl Repaint {
    // The first frame captures the source for the next reflection. An
    // unchanged view gets one follow-up even on a slow or suspended tab.
    fn after(&mut self, view: View, now: Instant) -> bool {
        if !view
            .eye
            .iter()
            .chain(&view.size)
            .chain(view.camera.iter().flatten())
            .all(|x| x.is_finite())
        {
            return false;
        }
        let request = self.last.as_ref().is_none_or(|(prior, time)| {
            prior != &view
                || (!self.requested
                    && now.saturating_duration_since(*time).as_secs_f32()
                        >= mech::REFLECTION_MAX_GAP)
        });
        self.last = Some((view, now));
        self.requested = request;
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{
        types::{Attributes, Variant},
        ustr,
    };
    use roblox_editor_core::time::Duration;
    use roblox_editor_engine::runtime::RunMode;

    #[test]
    fn opening_reflections_do_not_mark_the_camera_or_follow_a_play_session() {
        let mut game = Game::new(None);
        let ws = game.doc.workspace().unwrap();
        let camera = game.doc.ensure_current_camera().unwrap();
        let mut attrs = Attributes::new();
        attrs.insert("NexaSurfaceReflections".into(), Variant::Bool(true));
        game.doc
            .set_prop_live(ws, ustr("Attributes"), Variant::Attributes(attrs.clone()));
        game.set_worker_reflections(true, false);
        assert_eq!(game.reflection_camera(false), None, "ordinary editor");
        game.preview_assets.opening = OpeningSurfaces::place(&game.doc, false);
        let history = (game.doc.id, Ref::none());
        let before = game.doc.prop(camera, "Attributes");
        assert_eq!(game.reflection_camera(false), Some(history));
        assert_eq!(game.reflection_camera(true), None);
        assert_eq!(game.doc.prop(camera, "Attributes"), before);

        game.cam.ortho = Some((10.0, 0));
        assert_eq!(game.reflection_camera(false), None);
        game.cam.ortho = None;
        game.set_worker_reflections(false, false);
        assert_eq!(game.reflection_camera(false), None);
        game.set_worker_reflections(true, false);
        attrs.insert("Mirrors".into(), Variant::Bool(false));
        game.doc
            .set_prop_live(ws, ustr("Attributes"), Variant::Attributes(attrs.clone()));
        assert_eq!(game.reflection_camera(false), None);
        attrs.remove("Mirrors");
        game.doc
            .set_prop_live(ws, ustr("Attributes"), Variant::Attributes(attrs));
        for _ in 0..2 {
            game.start_play(RunMode::Play, &mut (), false, None);
            assert!(game.is_playing());
            assert_ne!(game.reflection_camera(false), Some(history));
            game.stop_play(&mut ());
            assert_eq!(game.reflection_camera(false), Some(history));
            assert_eq!(game.doc.prop(camera, "Attributes"), before);
        }
    }

    #[test]
    fn opening_reflections_settle_after_input_upload_and_resume() {
        let mut repaint = Repaint::default();
        let start = Instant::now();
        let view = |assets, width, x| View {
            assets,
            size: [width, 800.0],
            camera: [[0.0; 4]; 4],
            eye: [x, 0.0, 0.0],
        };
        for (assets, width, x) in [
            (1, 800.0, 0.0),
            (2, 800.0, 0.0),
            (2, 1200.0, 0.0),
            (2, 1200.0, 2.0),
        ] {
            assert!(repaint.after(view(assets, width, x), start));
            assert!(!repaint.after(view(assets, width, x), start));
            assert!(!repaint.after(view(assets, width, x), start));
        }
        assert!(repaint.after(view(2, 1200.0, 2.0), start + Duration::from_secs(5)));
        assert!(!repaint.after(view(2, 1200.0, 2.0), start + Duration::from_secs(6)));
    }
}
