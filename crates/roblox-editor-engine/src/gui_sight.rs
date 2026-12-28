//! Humanoid.NameOcclusion: whether a character's overhead name and health
//! bar is hidden because something stands between the camera and its head.
//!
//! As the Roblox docs describe it: the LocalPlayer's Humanoid decides
//! (NoOcclusion, EnemyOcclusion or OccludeAll, the default), or without one
//! the shown Humanoid itself; a ray goes to the head; parts more than 0.99
//! transparent and characters (Models holding a Humanoid) never hide a name.
use glam::Vec3;
use rbx_dom_weak::types::Ref;
use roblox_editor_core::doc::Document;
use roblox_editor_core::terrain::Voxels;
use crate::gui::names;
use roblox_editor_render::scene::Scene;

/// The world as last drawn.
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub scene: &'a Scene,
    pub terrain: Option<&'a Voxels>,
}

/// Enum.NameOcclusion.
pub const ENEMY_OCCLUSION: u32 = 1;
pub const OCCLUDE_ALL: u32 = 2;

impl Sight<'_> {
    /// Whether something solid lies on the way from `eye` to `head`.
    pub fn blocked(&self, d: &Document, eye: Vec3, head: Vec3) -> bool {
        names::part_between(d, self.scene, eye, head)
            || self.terrain.is_some_and(|v| names::terrain_between(v, eye, head))
    }
}

/// The occlusion that applies to `shown`'s name as `viewer` sees it.
pub fn rule(d: &Document, viewer: Option<Ref>, shown: Ref) -> u32 {
    names::occlusion(d, viewer.unwrap_or(shown))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{types::Variant, InstanceBuilder};
    use roblox_editor_core::math::Xform;

    fn part(d: &mut Document, under: Ref, at: Vec3, size: Vec3, transparency: f32) -> Ref {
        d.insert(
            under,
            InstanceBuilder::new("Part")
                .with_property("CFrame", Variant::CFrame(Xform { pos: at, rot: glam::Mat3::IDENTITY }.to_cframe()))
                .with_property("Size", Variant::Vector3(rbx_dom_weak::types::Vector3::new(size.x, size.y, size.z)))
                .with_property("Transparency", Variant::Float32(transparency)),
        )
    }

    fn blocked(d: &mut Document, terrain: Option<&Voxels>) -> bool {
        let mut scene = Scene::default();
        scene.sync(d);
        Sight { scene: &scene, terrain }.blocked(d, Vec3::new(0.0, 5.0, 40.0), Vec3::new(0.0, 5.0, 0.0))
    }

    #[test]
    fn a_wall_hides_a_name_but_a_clear_one_or_a_character_does_not() {
        let wall = Vec3::new(20.0, 20.0, 1.0);
        let at = Vec3::new(0.0, 5.0, 20.0);
        let mut d = Document::new_place();
        let ws = d.workspace().expect("workspace");
        assert!(!blocked(&mut d, None), "nothing in between");
        let clear = part(&mut d, ws, at, wall, 0.995);
        assert!(!blocked(&mut d, None), "more than 0.99 transparent");
        d.set_prop_live(clear, "Transparency".into(), Variant::Float32(0.9));
        assert!(blocked(&mut d, None), "0.9 transparent still hides");
        d.remove(&[clear]);
        let model = d.insert(ws, InstanceBuilder::new("Model"));
        d.insert(model, InstanceBuilder::new("Humanoid"));
        let hat = d.insert(model, InstanceBuilder::new("Accessory"));
        part(&mut d, hat, at, wall, 0.0);
        assert!(!blocked(&mut d, None), "a character never hides another's name");
    }

    #[test]
    fn terrain_hides_a_name_and_water_does_not() {
        let mut d = Document::new_place();
        for (material, hides) in [("Grass", true), ("Water", false)] {
            let mut v = Voxels::empty();
            let m = roblox_editor_core::terrain::material_index(material).expect("material");
            for (x, y) in [(-1, 0), (0, 0), (-1, 1), (0, 1), (-1, 2), (0, 2)] {
                v.set([x, y, 5], m, 1.0);
            }
            assert_eq!(blocked(&mut d, Some(&v)), hides, "{material}");
        }
    }
}
