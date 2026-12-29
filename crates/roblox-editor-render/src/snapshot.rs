//! A Play publication carries the camera and the changes needed by the
//! viewport's private document. The viewport keeps its normal journal readers
//! and does not borrow either of the simulation worker's documents.

use rbx_dom_weak::{
    types::{Ref, Variant},
    AHashMap, Instance, PropMap, Ustr,
};
use rustc_hash::{FxHashMap, FxHashSet};
use roblox_editor_core::doc::{Document, Mark, Marks, Reader};

use crate::{camera::Camera, effects::SnapshotRequests};

#[cfg(any(test, target_arch = "wasm32"))]
#[path = "snapshot_terrain.rs"]
mod terrain;

#[derive(Default)]
struct CaptureScratch {
    tree_roots: FxHashSet<Ref>,
    prop_keys: FxHashSet<(Ref, Ustr)>,
    first_map_key: FxHashMap<Ref, Ustr>,
    dirty_parents: FxHashMap<Ref, Vec<Ref>>,
    pending: Vec<Ref>,
    visited: FxHashSet<Ref>,
}

impl CaptureScratch {
    fn reset(&mut self) {
        const MAX_CAP: usize = 32_768;
        self.tree_roots.clear();
        if self.tree_roots.capacity() > MAX_CAP {
            self.tree_roots.shrink_to(MAX_CAP);
        }
        self.prop_keys.clear();
        if self.prop_keys.capacity() > MAX_CAP {
            self.prop_keys.shrink_to(MAX_CAP);
        }
        self.first_map_key.clear();
        if self.first_map_key.capacity() > MAX_CAP {
            self.first_map_key.shrink_to(MAX_CAP);
        }
        self.dirty_parents.clear();
        if self.dirty_parents.capacity() > MAX_CAP {
            self.dirty_parents.shrink_to(MAX_CAP);
        }
        self.pending.clear();
        if self.pending.capacity() > MAX_CAP {
            self.pending.shrink_to(MAX_CAP);
        }
        self.visited.clear();
        if self.visited.capacity() > MAX_CAP {
            self.visited.shrink_to(MAX_CAP);
        }
    }
}

#[derive(Default)]
pub struct SnapshotSource {
    serial: u64,
    document_id: Option<u64>,
    scratch: CaptureScratch,
    #[cfg(any(test, target_arch = "wasm32"))]
    terrain: terrain::Source,
}

/// The main thread's cursor. Keep it alongside the displayed document.
#[derive(Default)]
pub struct SnapshotReceiver {
    // Source document, publication serial, and local presentation document.
    applied: Option<(u64, u64, u64)>,
    #[cfg(any(test, target_arch = "wasm32"))]
    terrain: terrain::Receiver,
}

/// A delta's predecessor was not applied. Request a replacement from the
/// source and keep drawing the last complete publication in the meantime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingSnapshot;

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct RenderSnapshot {
    serial: u64,
    source_document_id: u64,
    camera: Camera,
    body: Body,
    #[cfg(any(test, target_arch = "wasm32"))]
    terrain_patch: Option<terrain::Patch>,
    effects: SnapshotRequests,
}

/// When Play shows the client, map the server's scripted effects to it.
pub type ServerEffects<'a> = (u64, &'a dyn Fn(Ref) -> Option<Ref>);

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
enum Body {
    Replace {
        #[cfg_attr(target_arch = "wasm32", serde(with = "mirror"))]
        mirror: Box<Document>,
        /// Optional `old_displayed_ref -> new_displayed_ref` mapping for
        /// seamless scene/renderer rekeying across Edit ↔ Server ↔ Client.
        rekey: Option<rustc_hash::FxHashMap<Ref, Ref>>,
    },
    Delta(Delta),
}

#[derive(Default)]
struct Delta {
    marks: Vec<Mark>,
    tree: AHashMap<Ref, Instance>,
    // Parent, final length, affected slot, final child (none for truncation).
    slots: Vec<(Ref, usize, usize, Ref)>,
    deleted: Vec<Ref>,
    properties: Vec<PropertyEdit>,
}

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
enum PropertyEdit {
    Value(Ref, Ustr, Option<Variant>),
    Map(Ref, PropMap),
    Name(Ref, String),
}

impl SnapshotSource {
    /// True once this source has produced at least one snapshot for a document.
    pub fn has_captured(&self) -> bool {
        self.document_id.is_some()
    }

    /// Makes the next capture self-contained, for example after transport
    /// discards a delta.
    pub fn reset(&mut self) {
        self.document_id = None;
    }

    /// Call after gameplay and camera have finished publishing this tick.
    /// Move the snapshot across the channel; deltas require ordered delivery.
    pub fn capture(&mut self, displayed: &mut Document, camera: &Camera) -> RenderSnapshot {
        self.capture_frame(displayed, camera, None, false)
    }

    /// Play mirrors expose attributes to controls, inspectors and script
    /// readbacks. They also include scripted Emit, Clear and beam offsets
    /// from the server when the displayed document is the client.
    pub fn capture_with_server(
        &mut self,
        displayed: &mut Document,
        camera: &Camera,
        server: Option<ServerEffects<'_>>,
    ) -> RenderSnapshot {
        self.capture_frame(displayed, camera, server, true)
    }

    fn capture_frame(
        &mut self,
        displayed: &mut Document,
        camera: &Camera,
        server: Option<ServerEffects<'_>>,
        attributes: bool,
    ) -> RenderSnapshot {
        let _scope = roblox_editor_core::bench::scope("render_snapshot_capture");
        let marks = displayed.marks_for(Reader::RenderSnapshot);
        let prior_id = self.document_id.replace(displayed.id);
        let body = match (marks, displayed.dom.take_departures()) {
            (Marks::Some(marks), Some(departures)) if prior_id == Some(displayed.id) => {
                let mut delta = Delta::capture(displayed, marks, &mut self.scratch, attributes);
                for (r, at) in departures {
                    if let Some(parent) = displayed.dom.get_by_ref(r) {
                        delta.child_slot(parent, at);
                    }
                }
                Body::Delta(delta)
            }
            _ => {
                // Share immutable property payloads via COW before cloning so
                // the presentation mirror does not duplicate property vectors.
                displayed.dom.share_properties();
                // Skip the ~47k CorePackages ModuleScript children on all
                // platforms during the clone itself: CorePackages is never
                // shown in Explorer, has zero 3D geometry or ScreenGuis, and
                // cloning+dropping it adds ~60-100 ms + ~80 MB RAM per switch.
                let mut mirror = rbx_dom_weak::with_scratch_refs(|| {
                    Document::from_play_dom(
                        displayed.dom.clone_skipping_children_of(&["CorePackages"]),
                        displayed.title.clone(),
                    )
                });
                mirror.kind = displayed.kind;
                mirror.path.clone_from(&displayed.path);
                mirror.cloud.clone_from(&displayed.cloud);
                Body::Replace { mirror: Box::new(mirror), rekey: None }
            }
        };
        #[cfg(any(test, target_arch = "wasm32"))]
        let (body, terrain_patch) = self.terrain.prepare(body);
        self.serial += 1;
        RenderSnapshot {
            #[cfg(any(test, target_arch = "wasm32"))]
            terrain_patch,
            serial: self.serial,
            source_document_id: displayed.id,
            camera: camera.clone(),
            body,
            effects: SnapshotRequests::capture(displayed.id, server),
        }
    }
}

impl RenderSnapshot {
    /// Parts and animated joints with new transforms in this publication.
    pub fn pose_changes(&self) -> impl Iterator<Item = (Ref, Ustr)> + '_ {
        let marks: &[Mark] = match &self.body {
            Body::Replace { .. } => &[],
            Body::Delta(delta) => &delta.marks,
        };
        marks.iter().filter_map(|mark| match *mark {
            Mark::Prop(r, key) if matches!(key.as_str(), "CFrame" | "Transform") => Some((r, key)),
            _ => None,
        })
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn source_document_id(&self) -> u64 {
        self.source_document_id
    }

    pub fn replaces_document(&self) -> bool {
        matches!(self.body, Body::Replace { .. })
    }

    /// Attaches an `old_displayed_ref -> new_displayed_ref` mapping to a
    /// `Replace` snapshot so the main thread can rekey `Scene`/`Renderer` in
    /// place instead of clearing GPU batches.
    pub fn with_rekey(mut self, map: rustc_hash::FxHashMap<Ref, Ref>) -> Self {
        if let Body::Replace { rekey, .. } = &mut self.body {
            *rekey = Some(map);
        }
        self
    }

    /// Applies a publication to the main-thread mirror and camera together.
    /// When the snapshot replaces `doc`, returns `Some((old_doc, rekey_map))`
    /// so the caller can rekey `Scene`/`Renderer` in place and drop `old_doc`
    /// off the main thread.
    pub fn apply(
        self,
        receiver: &mut SnapshotReceiver,
        doc: &mut Document,
        camera: &mut Camera,
    ) -> Result<Option<(Document, Option<rustc_hash::FxHashMap<Ref, Ref>>)>, MissingSnapshot> {
        let _scope = roblox_editor_core::bench::scope("render_snapshot_apply");
        let replaced = match self.body {
            Body::Replace { mirror, rekey } => {
                // (the same DataModel published whole again keeps its referents)
                let same = receiver
                    .applied
                    .is_some_and(|(source, _, id)| source == self.source_document_id && id == doc.id);
                #[cfg(any(test, target_arch = "wasm32"))]
                { receiver.terrain = terrain::Receiver::default(); }
                let old = std::mem::replace(doc, *mirror);
                if same {
                    doc.selection = old.selection.iter().copied().filter(|&r| doc.exists(r)).collect();
                }
                Some((old, rekey))
            }
            Body::Delta(delta) => {
                if receiver.applied != Some((self.source_document_id, self.serial - 1, doc.id)) {
                    return Err(MissingSnapshot);
                }
                #[cfg(any(test, target_arch = "wasm32"))]
                let delta = receiver.terrain.prepare(doc, delta, self.terrain_patch)?;
                delta.apply(doc);
                None
            }
        };
        self.effects.publish(doc.id);
        *camera = self.camera;
        receiver.applied = Some((self.source_document_id, self.serial, doc.id));
        Ok(replaced)
    }
}

/// Whether a write to `key` changes that one slot only, so that the slot alone can be
/// sent. A scene writes the widths and colours of hundreds of effects each frame, and a
/// whole map holds some twelve properties, all sent, read and stored again. Name lives
/// outside the map. A property whose write also changes another slot without a mark of
/// its own (Font/FontFace, Image/ImageContent, CornerRadius) takes the whole map; a
/// part's Color does not: whoever writes BrickColor with it marks that too.
fn travels_alone(key: &str, class: impl Fn() -> Option<Ustr>) -> bool {
    let is_a = |base: &str| class().is_some_and(|c| roblox_editor_core::doc::is_a(c.as_str(), base));
    let effect = || class().is_some_and(|c| matches!(c.as_str(), "Beam" | "Trail" | "ParticleEmitter"));
    match key {
        "Attributes"
        | "AttributesSerialize"
        | "CFrame"
        | "Transform"
        | "Brightness"
        | "Name"
        | "CanvasPosition"
        | "Visible"
        | "ZIndex"
        | "LayoutOrder"
        | "BackgroundTransparency"
        | "TextTransparency"
        | "ImageTransparency"
        | "GroupTransparency"
        | "ScrollBarImageTransparency"
        | "Transparency"
        | "Thickness"
        | "Scale"
        | "AnchorPoint"
        | "ClipsDescendants"
        | "Interactable"
        | "Active" => true,
        "Position" | "Size" | "Rotation" => is_a("GuiBase2d"),
        "BackgroundColor3" | "ImageColor3" | "TextColor3" => is_a("GuiObject"),
        "Color" => effect() || is_a("Light") || is_a("BasePart"),
        "Enabled" => effect() || is_a("Light"),
        "Range" => is_a("Light"),
        "Width0" | "Width1" | "CurveSize0" | "CurveSize1" | "LightEmission" | "LightInfluence" => effect(),
        _ => false,
    }
}

impl Delta {
    fn child_slot(&mut self, parent: &Instance, at: usize) {
        let r = parent.referent();
        let children = parent.children();
        if at == usize::MAX || children.len() <= 32 {
            self.tree.entry(r).or_insert_with(|| parent.clone());
        } else if !self.tree.contains_key(&r) {
            let child = children.get(at).copied().unwrap_or_else(Ref::none);
            self.slots.push((r, children.len(), at, child));
        }
    }

    fn capture(doc: &Document, marks: Vec<Mark>, scratch: &mut CaptureScratch, attributes: bool) -> Self {
        scratch.reset();
        let mut delta = Self {
            marks: Vec::with_capacity(marks.len().min(8192)),
            ..Self::default()
        };
        let CaptureScratch {
            tree_roots,
            prop_keys,
            first_map_key,
            dirty_parents,
            pending,
            visited,
        } = scratch;
        for mark in marks {
            match mark {
                Mark::Tree(r) if tree_roots.insert(r) => {
                    delta.marks.push(mark);
                    if let Some(node) = doc.dom.get_by_ref(r) {
                        pending.push(r);
                        let p = node.parent();
                        if p.is_some() {
                            dirty_parents.entry(p).or_default().push(r);
                        }
                    } else {
                        delta.deleted.push(r);
                    }
                }
                Mark::Prop(r, key) if prop_keys.insert((r, key)) => {
                    // A render-only frame does not inspect attributes. A Play
                    // mirror gets the changed slot, never a full map for it.
                    if !attributes && matches!(key.as_str(), "Attributes" | "AttributesSerialize") {
                        continue;
                    }
                    delta.marks.push(mark);
                    let class = || doc.dom.get_by_ref(r).map(|i| i.class);
                    if !travels_alone(key.as_str(), class) {
                        first_map_key.entry(r).or_insert(key);
                    }
                }
                _ => {}
            }
        }

        // Batch per-parent child slot capture in O(C) instead of calling
        // `node.index_in(parent)` per inserted child (which was O(N²) on bulk parenting).
        for (&p, kids) in dirty_parents.iter() {
            let Some(parent) = doc.dom.get_by_ref(p) else { continue };
            let children = parent.children();
            if children.len() <= 32 || kids.len() > 4 {
                delta.tree.entry(p).or_insert_with(|| parent.clone());
            } else if !delta.tree.contains_key(&p) {
                for &k in kids {
                    let at = children.iter().position(|&c| c == k).unwrap_or(usize::MAX);
                    delta.child_slot(parent, at);
                }
            }
        }

        while let Some(r) = pending.pop() {
            if visited.insert(r) {
                if let Some(node) = doc.dom.get_by_ref(r) {
                    delta.tree.entry(r).or_insert_with(|| node.clone());
                    pending.extend_from_slice(node.children());
                }
            }
        }

        delta.properties.reserve(prop_keys.len());
        for &mark in &delta.marks {
            let Mark::Prop(r, key) = mark else { continue };
            if delta.tree.contains_key(&r) {
                continue;
            }
            let Some(node) = doc.dom.get_by_ref(r) else {
                continue;
            };
            if key == "Name" {
                delta
                    .properties
                    .push(PropertyEdit::Name(r, node.name.clone()));
            } else if let Some(&first) = first_map_key.get(&r) {
                // The map covers all writes to this instance in either order.
                // Keep every journal mark, but never reapply a value to the
                // shared map and trigger a copy-on-write allocation.
                if first != key {
                    continue;
                }
                delta
                    .properties
                    .push(PropertyEdit::Map(r, node.properties.clone()));
            } else {
                delta.properties.push(PropertyEdit::Value(
                    r,
                    key,
                    node.properties.get(&key).cloned(),
                ));
            }
        }
        delta
    }

    fn apply(mut self, doc: &mut Document) {
        if !self.tree.is_empty() || !self.deleted.is_empty() {
            let removed = doc.dom.apply_snapshot_tree(self.tree, &self.deleted);
            if !removed.is_empty() {
                let roots: FxHashSet<_> = self.deleted.into_iter().collect();
                // A destroyed subtree is gone from the mirror by the time
                // its journal readers run. They need each removed referent.
                self.marks.extend(
                    removed
                        .into_iter()
                        .filter(|r| !roots.contains(r))
                        .map(Mark::Tree),
                );
            }
        }
        doc.dom.apply_child_slots(&self.slots);
        for edit in self.properties {
            match edit {
                PropertyEdit::Value(r, key, value) => {
                    if let Some(i) = doc.dom.get_by_ref_mut(r) {
                        if let Some(value) = value {
                            i.properties.insert(key, value);
                        } else {
                            i.properties.remove(&key);
                        }
                    }
                }
                PropertyEdit::Map(r, props) => {
                    if let Some(i) = doc.dom.get_by_ref_mut(r) {
                        i.properties = props;
                    }
                }
                PropertyEdit::Name(r, name) => {
                    if let Some(i) = doc.dom.get_by_ref_mut(r) {
                        i.name = name;
                    }
                }
            }
        }
        doc.mark_delta(self.marks);
    }
}

#[cfg(test)]
mod tests {
    use glam::{Mat3, Vec3};
    use rbx_dom_weak::{types::Content, ustr, InstanceBuilder};
    use roblox_editor_core::math::Xform;

    use super::*;
    use crate::scene::Scene;

    #[test]
    fn play_attributes_arrive_and_clear_without_copying_the_instance() {
        let mut doc = Document::empty();
        let r = doc.dom.root_ref();
        let key = ustr("Attributes");
        let mark = Mark::Prop(r, key);
        let mut scratch = CaptureScratch::default();
        let mut attrs = rbx_dom_weak::types::Attributes::new();
        attrs.insert("Count".into(), Variant::Float64(12.0));
        doc.set_prop_live(r, key, Variant::Attributes(attrs.clone()));
        let delta = Delta::capture(&doc, vec![mark, mark], &mut scratch, true);
        assert!(matches!(delta.properties.as_slice(),
            [PropertyEdit::Value(id, k, Some(Variant::Attributes(a)))] if *id == r && *k == key && a == &attrs
        ));
        let render = Delta::capture(&doc, vec![mark], &mut scratch, false);
        assert!(render.properties.is_empty());
        doc.dom.get_by_ref_mut(r).unwrap().properties.remove(&key);
        let delta = Delta::capture(&doc, vec![mark], &mut scratch, true);
        assert!(matches!(delta.properties.as_slice(), [PropertyEdit::Value(_, _, None)]));
    }

    #[test]
    fn brightness_only_sends_the_last_value_or_removal() {
        let mut live = Document::empty();
        let light = live.insert(live.dom.root_ref(), InstanceBuilder::new("PointLight"));
        let key = ustr("Brightness");
        let mark = Mark::Prop(light, key);
        let mut scratch = CaptureScratch::default();
        live.set_prop_live(light, key, Variant::Float32(2.0));
        live.set_prop_live(light, key, Variant::Float32(0.0));
        let delta = Delta::capture(&live, vec![mark, mark], &mut scratch, false);
        assert_eq!(delta.marks, [mark]);
        assert!(matches!(
            delta.properties.as_slice(),
            [PropertyEdit::Value(r, k, Some(Variant::Float32(0.0)))] if *r == light && *k == key
        ));

        live.dom
            .get_by_ref_mut(light)
            .unwrap()
            .properties
            .remove(&key);
        let delta = Delta::capture(&live, vec![mark], &mut scratch, false);
        assert!(matches!(
            delta.properties.as_slice(),
            [PropertyEdit::Value(r, k, None)] if *r == light && *k == key
        ));
    }

    #[test]
    fn a_packed_delta_is_the_same_delta() {
        use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
        let mut live = Document::empty();
        let root = live.dom.root_ref();
        let [a, b, c] = [0; 3].map(|_| live.insert(root, InstanceBuilder::new("Part")));
        let cf = |n: f32| {
            let v = |k: f32| Vector3::new(n + k, -n * k, f32::from_bits(0x3f80_0001) * k);
            Variant::CFrame(CFrame::new(v(0.1), Matrix3::new(v(0.2), v(0.3), v(-0.0))))
        };
        let [place, size, pose] = ["CFrame", "Brightness", "Transform"].map(ustr);
        for (r, key, value) in [
            (a, place, cf(1.0)), (b, size, Variant::Float32(2.0)), (b, place, cf(2.0)), (a, pose, cf(3.0)), (c, place, cf(4.0)),
        ] {
            live.set_prop_live(r, key, value);
        }
        let marks = vec![
            Mark::Prop(a, place), Mark::Prop(b, size), Mark::Tree(c), Mark::Prop(b, place), Mark::Prop(a, pose), Mark::Prop(c, place),
        ];
        let delta = Delta::capture(&live, marks, &mut CaptureScratch::default(), false);
        let ends = [Mark::Tree(Ref::none()), Mark::Prop(Ref::some(u128::MAX), place)];
        assert_eq!(packed::Marks::pack(&ends).unwrap().unpack().unwrap(), ends);
        let mut torn = packed::Marks::pack(&ends).unwrap();
        torn.records.pop();
        assert!(torn.unpack().is_none());
        let mut missing_name = packed::Marks::pack(&ends).unwrap();
        missing_name.names.clear();
        assert!(missing_name.unpack().is_none());

        let marks = packed::Marks::pack(&delta.marks).unwrap();
        assert_eq!(marks.names.len(), 3);
        let marks = marks.unpack().unwrap();
        assert_eq!(marks, delta.marks);
        let (poses, rest) = packed::poses(&delta.marks, &delta.properties);
        assert_eq!((poses.len(), rest.len()), (3 * 52, 1));
        let mut back = Vec::new();
        packed::unpack_poses(&marks, &poses, &mut back).unwrap();
        let wanted: Vec<_> = delta.properties.iter().filter(|e| matches!(e, PropertyEdit::Value(_, _, Some(Variant::CFrame(_))))).collect();
        assert_eq!(back.len(), wanted.len());
        for (got, want) in back.iter().zip(wanted) {
            let (PropertyEdit::Value(r, k, v), PropertyEdit::Value(r2, k2, v2)) = (got, want) else { panic!() };
            assert!(r == r2 && k == k2 && format!("{v:?}") == format!("{v2:?}"));
        }
        // (a cut message is refused)
        assert!(packed::unpack_poses(&marks, &poses[..51], &mut back).is_none());
        assert!(packed::unpack_poses(&marks[..1], &poses, &mut back).is_none());
    }

    #[test]
    fn mixed_light_writes_send_one_map_and_keep_all_marks_in_either_order() {
        let mut live = Document::empty();
        let light = live.insert(live.dom.root_ref(), InstanceBuilder::new("PointLight"));
        let brightness = ustr("Brightness");
        let shadows = ustr("Shadows");
        live.set_prop_live(light, brightness, Variant::Float32(2.5));
        live.set_prop_live(light, shadows, Variant::Bool(true));
        live.rename(light, "Lamp");
        let mut scratch = CaptureScratch::default();
        for keys in [[brightness, shadows], [shadows, brightness]] {
            let [a, b] = keys.map(|key| Mark::Prop(light, key));
            let name = Mark::Prop(light, ustr("Name"));
            let delta = Delta::capture(&live, vec![a, b, name], &mut scratch, false);
            assert_eq!(delta.marks, [a, b, name]);
            let [PropertyEdit::Map(r, props), PropertyEdit::Name(n, label)] =
                delta.properties.as_slice()
            else {
                panic!("expected one property map and a separate name edit");
            };
            assert_eq!((*r, *n, label.as_str()), (light, light, "Lamp"));
            assert_eq!(props.get(&brightness), Some(&Variant::Float32(2.5)));
            assert_eq!(props.get(&shadows), Some(&Variant::Bool(true)));
        }
    }

    #[test]
    fn writes_to_effects_and_part_colours_send_only_their_slots() {
        let mut live = Document::empty();
        let root = live.dom.root_ref();
        let beam = live.insert(root, InstanceBuilder::new("Beam").with_property("Segments", 40));
        let part = live.insert(root, InstanceBuilder::new("Part"));
        let (width, color, brick) = (ustr("Width0"), ustr("Color"), ustr("BrickColor"));
        live.set_prop_live(beam, width, Variant::Float32(2.0));
        let grey = Variant::Color3uint8(rbx_dom_weak::types::Color3uint8::new(1, 2, 3));
        live.dom.get_by_ref_mut(part).unwrap().properties.insert(color, grey.clone());
        let mut scratch = CaptureScratch::default();
        let marks = vec![Mark::Prop(beam, width), Mark::Prop(part, color)];
        let delta = Delta::capture(&live, marks, &mut scratch, false);
        let [PropertyEdit::Value(b, w, Some(Variant::Float32(2.0))), PropertyEdit::Value(p, c, Some(sent))] =
            delta.properties.as_slice()
        else {
            panic!("expected the two written slots");
        };
        assert_eq!((*b, *w, *p, *c, sent), (beam, width, part, color, &grey));
        // An edit that keeps BrickColor in step marks it, and the map brings both.
        let delta = Delta::capture(&live, vec![Mark::Prop(part, color), Mark::Prop(part, brick)], &mut scratch, false);
        assert!(matches!(delta.properties.as_slice(), [PropertyEdit::Map(r, _)] if *r == part));
    }

    #[test]
    fn publishes_camera_and_coalesced_draw_changes_without_live_access() {
        fn assert_send<T: Send>() {}
        assert_send::<RenderSnapshot>();

        let mut live = Document::new_place();
        let workspace = live.find_child(live.dom.root_ref(), "Workspace").unwrap();
        let host = live.dom.insert(workspace, InstanceBuilder::new("Part"));
        let light = live.dom.insert(host, InstanceBuilder::new("PointLight"));
        let mesh = live.dom.insert(
            workspace,
            InstanceBuilder::new("MeshPart").with_property("TextureID", "old"),
        );
        let mut source = SnapshotSource::default();
        let mut receiver = SnapshotReceiver::default();
        let mut mirror = Document::empty();
        let mut camera = Camera::default();
        let mut scene = Scene::default();
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        assert_ne!(mirror.id, live.id);
        scene.sync(&mut mirror);
        scene.take_changes();

        let cframe = ustr("CFrame");
        let at = Vec3::new(3.0, 4.0, 5.0);
        for pos in [Vec3::Z, at] {
            live.set_prop_live(
                host,
                cframe,
                Variant::CFrame(
                    Xform {
                        pos,
                        rot: Mat3::IDENTITY,
                    }
                    .to_cframe(),
                ),
            );
        }
        live.set_prop_live(light, ustr("Brightness"), Variant::Float32(3.0));
        let props = &mut live.dom.get_by_ref_mut(mesh).unwrap().properties;
        props.remove(&ustr("TextureID"));
        props.insert(
            ustr("TextureContent"),
            Variant::Content(Content::from_uri("new")),
        );
        live.mark_prop(mesh, ustr("TextureContent"));
        let next_cam = Camera {
            pos: at,
            ..Camera::default()
        };
        let delta = source.capture(&mut live, &next_cam);
        assert!(!delta.replaces_document());
        assert_eq!(delta.source_document_id(), live.id);
        assert_eq!(delta.serial(), 2);

        // The worker can already begin modifying the next simulation frame.
        live.set_prop_live(
            host,
            cframe,
            Variant::CFrame(
                Xform {
                    pos: Vec3::ZERO,
                    rot: Mat3::IDENTITY,
                }
                .to_cframe(),
            ),
        );
        delta
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        scene.sync(&mut mirror);
        assert_eq!(scene.take_changes().moved, vec![host]);
        assert_eq!(scene.get(host).unwrap().xf.pos, at);
        assert_eq!(camera.pos, at);
        assert_eq!(
            mirror.prop(light, "Brightness"),
            Some(Variant::Float32(3.0))
        );
        assert!(mirror
            .dom
            .get_by_ref(mesh)
            .unwrap()
            .properties
            .get(&ustr("TextureID"))
            .is_none());
        assert_eq!(
            mirror.prop(mesh, "TextureContent"),
            Some(Variant::Content(Content::from_uri("new")))
        );
    }

    #[test]
    fn preserves_tree_order_and_survivors_across_removal_and_reparenting() {
        let mut live = Document::new_place();
        let workspace = live.find_child(live.dom.root_ref(), "Workspace").unwrap();
        let a = live.dom.insert(workspace, InstanceBuilder::new("Folder"));
        let b = live.dom.insert(workspace, InstanceBuilder::new("Folder"));
        let c = live.dom.insert(workspace, InstanceBuilder::new("Folder"));
        let survivor = live.dom.insert(a, InstanceBuilder::new("Part"));
        let dead_child = live.dom.insert(a, InstanceBuilder::new("Part"));

        let mut source = SnapshotSource::default();
        let mut receiver = SnapshotReceiver::default();
        let mut mirror = Document::empty();
        let mut camera = Camera::default();
        let mut scene = Scene::default();
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        scene.sync(&mut mirror);
        scene.take_changes();

        live.dom.transfer_within(survivor, b);
        live.mark_tree(survivor);
        live.dom.destroy(a);
        live.mark_tree(a);
        // Moving a sibling out and back changes its order even if its final
        // parent matches the state in the last publication.
        live.dom.transfer_within(b, Ref::none());
        live.dom.transfer_within(b, workspace);
        live.mark_tree(b);
        let new = live.dom.insert(
            c,
            InstanceBuilder::new("Model").with_child(InstanceBuilder::new("Part")),
        );
        live.mark_tree(new);
        let detached = live.dom.insert(Ref::none(), InstanceBuilder::new("Camera"));
        live.mark_tree(detached);
        live.rename(c, "Preview");
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();

        assert_eq!(
            mirror.dom.get_by_ref(workspace).unwrap().children(),
            live.dom.get_by_ref(workspace).unwrap().children()
        );
        assert_eq!(mirror.dom.get_by_ref(b).unwrap().children(), &[survivor]);
        assert_eq!(mirror.dom.get_by_ref(survivor).unwrap().parent(), b);
        assert_eq!(
            mirror.dom.get_by_ref(new).unwrap().children(),
            live.dom.get_by_ref(new).unwrap().children()
        );
        assert!(mirror.dom.get_by_ref(detached).unwrap().parent().is_none());
        assert_eq!(mirror.dom.get_by_ref(c).unwrap().name, "Preview");
        assert!(mirror.dom.get_by_ref(a).is_none());
        assert!(mirror.dom.get_by_ref(dead_child).is_none());
        scene.sync(&mut mirror);
        assert_eq!(scene.take_changes().removed, vec![dead_child]);
        assert!(scene.get(survivor).is_some());
    }

    #[test]
    fn rejects_missing_deltas_and_recovers_from_a_keyframe() {
        let mut live = Document::new_place();
        let mut source = SnapshotSource::default();
        let mut receiver = SnapshotReceiver::default();
        let mut mirror = Document::empty();
        let mut camera = Camera::default();
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        let first_mirror_id = mirror.id;
        let view = Camera {
            pos: Vec3::ONE,
            ..Camera::default()
        };
        let _dropped = source.capture(&mut live, &view);
        assert!(matches!(
            source
                .capture(&mut live, &view)
                .apply(&mut receiver, &mut mirror, &mut camera),
            Err(MissingSnapshot)
        ));
        assert_ne!(camera.pos, view.pos);
        assert_eq!(mirror.id, first_mirror_id);
        source.reset();
        let full = source.capture(&mut live, &view);
        assert!(full.replaces_document());
        full.apply(&mut receiver, &mut mirror, &mut camera).unwrap();
        assert_ne!(mirror.id, first_mirror_id);
        assert_eq!(camera.pos, view.pos);
        live.mark_all();
        assert!(source.capture(&mut live, &view).replaces_document());
        assert!(source
            .capture(&mut Document::new_place(), &view)
            .replaces_document());
    }

    #[test]
    fn incremental_attach_detach_for_large_folder_and_skips_attributes_map() {
        let mut live = Document::new_place();
        let workspace = live.find_child(live.dom.root_ref(), "Workspace").unwrap();
        let folder = live.dom.insert(workspace, InstanceBuilder::new("Folder"));
        let mut parts = Vec::new();
        for _ in 0..40 {
            parts.push(live.dom.insert(folder, InstanceBuilder::new("Part")));
        }

        let mut source = SnapshotSource::default();
        let mut receiver = SnapshotReceiver::default();
        let mut mirror = Document::empty();
        let mut camera = Camera::default();
        let mut scene = Scene::default();
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        scene.sync(&mut mirror);
        scene.take_changes();

        // Add a new part, detach an early part, and write Attributes on another.
        let added = live.dom.insert(folder, InstanceBuilder::new("Part"));
        live.mark_tree(added);
        let removed = parts[2];
        live.dom.transfer_within(removed, Ref::none());
        live.mark_tree(removed);
        let attr_key = ustr("Attributes");
        live.mark_prop(parts[5], attr_key);

        let snap = source.capture(&mut live, &camera);
        if let Body::Delta(d) = &snap.body {
            assert!(
                !d.tree.contains_key(&folder),
                "large non-GUI folder should not be cloned into delta.tree"
            );
            assert!(
                d.properties.is_empty(),
                "Attributes mark should not emit PropertyEdit::Map"
            );
        } else {
            panic!("expected Delta snapshot");
        }
        snap.apply(&mut receiver, &mut mirror, &mut camera).unwrap();

        assert_eq!(mirror.dom.get_by_ref(folder).unwrap().children().len(), 40);
        assert_eq!(mirror.dom.get_by_ref(folder).unwrap().children(), live.dom.get_by_ref(folder).unwrap().children());
        assert!(mirror.dom.get_by_ref(folder).unwrap().children().contains(&added));
        assert!(!mirror.dom.get_by_ref(folder).unwrap().children().contains(&removed));
        assert_eq!(mirror.dom.get_by_ref(added).unwrap().parent(), folder);
        assert!(mirror.dom.get_by_ref(removed).unwrap().parent().is_none());
        scene.sync(&mut mirror);
        let changes = scene.take_changes();
        assert!(changes.removed.contains(&removed));
        assert!(scene.get(added).is_some());
        assert!(scene.get(removed).is_none());

        // GUI LayerCollector containers with > 32 children still preserve exact order.
        let sg = live.dom.insert(workspace, InstanceBuilder::new("ScreenGui"));
        let mut frames = Vec::new();
        for _ in 0..35 {
            frames.push(live.dom.insert(sg, InstanceBuilder::new("Frame")));
        }
        live.mark_tree(sg);
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        for i in [4, 30, 14, 5] {
            live.dom.transfer_within(frames[i], Ref::none());
            live.mark_tree(frames[i]);
        }
        live.dom.transfer_within(frames[0], Ref::none());
        live.dom.transfer_within(frames[0], sg);
        live.mark_tree(frames[0]);
        source
            .capture(&mut live, &camera)
            .apply(&mut receiver, &mut mirror, &mut camera)
            .unwrap();
        assert_eq!(
            mirror.dom.get_by_ref(sg).unwrap().children(),
            live.dom.get_by_ref(sg).unwrap().children()
        );
    }
}

/// A delta as the page's threads send it to each other. Nearly every change
/// of a frame is a part's or joint's CFrame: those travel as plain numbers and
/// property names once each, not as a tagged value and two names per change.
#[cfg(any(target_arch = "wasm32", test))]
mod packed {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};

    /// A pose: the index of its mark and twelve numbers.
    const POSE: usize = 4 + 12 * 4;
    // The paired browser workers send the marks as one byte run. A record
    // is the full 128-bit referent followed by a property name index or TREE.
    const MARK: usize = size_of::<u128>() + size_of::<u32>();
    const TREE: u32 = u32::MAX;

    pub(super) struct Marks<B = Vec<u8>> {
        pub names: Vec<Ustr>,
        pub records: B,
    }

    impl Marks {
        pub fn pack(marks: &[Mark]) -> Option<Self> {
            let mut names = Vec::new();
            let mut index: FxHashMap<Ustr, u32> = FxHashMap::default();
            let mut records = Vec::with_capacity(marks.len().checked_mul(MARK)?);
            for mark in marks {
                let (r, kind) = match *mark {
                    Mark::Tree(r) => (r, TREE),
                    Mark::Prop(r, key) => {
                        let next = u32::try_from(names.len()).ok().filter(|&n| n != TREE)?;
                        let kind = *index.entry(key).or_insert_with(|| {
                            names.push(key);
                            next
                        });
                        (r, kind)
                    }
                };
                records.extend_from_slice(&rbx_dom_weak::ref_order(r).to_le_bytes());
                records.extend_from_slice(&kind.to_le_bytes());
            }
            Some(Self { names, records })
        }
    }

    impl<B: AsRef<[u8]>> Marks<B> {
        pub fn unpack(self) -> Option<Vec<Mark>> {
            let records = self.records.as_ref();
            if records.len() % MARK != 0 {
                return None;
            }
            let mut marks = Vec::with_capacity(records.len() / MARK);
            for record in records.chunks_exact(MARK) {
                let (id, tag) = record.split_at(size_of::<u128>());
                let id = u128::from_le_bytes(id.try_into().ok()?);
                let r = if id == 0 { Ref::none() } else { Ref::some(id) };
                marks.push(match u32::from_le_bytes(tag.try_into().ok()?) {
                    TREE => Mark::Tree(r),
                    kind => Mark::Prop(r, *self.names.get(kind as usize)?),
                });
            }
            Some(marks)
        }
    }

    /// The CFrames among `edits`, and the other edits. A change is made at the
    /// place of its mark, so both lists are in one order.
    pub(super) fn poses<'a>(marks: &[Mark], edits: &'a [PropertyEdit]) -> (Vec<u8>, Vec<&'a PropertyEdit>) {
        let (mut poses, mut rest) = (Vec::with_capacity(edits.len() * POSE), Vec::new());
        let mut at = 0;
        for edit in edits {
            if let PropertyEdit::Value(r, key, Some(Variant::CFrame(cf))) = edit {
                let mark = Mark::Prop(*r, *key);
                if let Some(ahead) = marks[at..].iter().position(|m| *m == mark) {
                    at += ahead;
                    poses.extend((at as u32).to_le_bytes());
                    let (p, m) = (cf.position, cf.orientation);
                    let rows = [p, m.x, m.y, m.z].map(|v| [v.x, v.y, v.z].map(|n| n.to_bits().to_le()));
                    poses.extend_from_slice(bytemuck::cast_slice(&rows));
                    continue;
                }
            }
            rest.push(edit);
        }
        (poses, rest)
    }

    /// Puts the CFrames back among the edits: no two are of one property, so
    /// their order does not matter.
    pub(super) fn unpack_poses(marks: &[Mark], poses: &[u8], edits: &mut Vec<PropertyEdit>) -> Option<()> {
        if poses.len() % POSE != 0 {
            return None;
        }
        edits.reserve(poses.len() / POSE);
        for pose in poses.chunks_exact(POSE) {
            let word = |i: usize| [pose[i * 4], pose[i * 4 + 1], pose[i * 4 + 2], pose[i * 4 + 3]];
            let Mark::Prop(r, key) = *marks.get(u32::from_le_bytes(word(0)) as usize)? else {
                return None;
            };
            let vec = |i: usize| {
                let n = |k: usize| f32::from_le_bytes(word(i + k));
                Vector3::new(n(0), n(1), n(2))
            };
            let cf = CFrame::new(vec(1), Matrix3::new(vec(4), vec(7), vec(10)));
            edits.push(PropertyEdit::Value(r, key, Some(Variant::CFrame(cf))));
        }
        Some(())
    }

    #[cfg(target_arch = "wasm32")]
    mod wire {
        use super::*;
        use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

        struct Bytes<'a>(&'a [u8]);

        impl Serialize for Bytes<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_bytes(self.0)
            }
        }

        impl Serialize for Delta {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let marks = Marks::pack(&self.marks)
                    .ok_or_else(|| serde::ser::Error::custom("too many property names in one frame"))?;
                let (poses, rest) = poses(&self.marks, &self.properties);
                (
                    (&marks.names, Bytes(&marks.records)),
                    &self.tree,
                    &self.deleted,
                    &self.slots,
                    Bytes(poses.as_slice()),
                    rest,
                )
                    .serialize(s)
            }
        }

        // The input packet lives through this decode. Both byte runs are
        // consumed before returning the owned marks and property edits.
        type Sent<'a> = (
            (Vec<Ustr>, &'a [u8]),
            AHashMap<Ref, Instance>,
            Vec<Ref>,
            Vec<(Ref, usize, usize, Ref)>,
            &'a [u8],
            Vec<PropertyEdit>,
        );

        impl<'de> Deserialize<'de> for Delta {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let ((names, records), tree, deleted, slots, poses, mut properties) = Sent::deserialize(d)?;
                let wrong = || de::Error::custom("a change without its mark");
                let marks = Marks { names, records }.unpack().ok_or_else(wrong)?;
                unpack_poses(&marks, poses, &mut properties).ok_or_else(wrong)?;
                Ok(Delta { marks, tree, deleted, slots, properties })
            }
        }
    }
}

// Only a replacement carries the tree. Later publications send journal deltas.
#[cfg(target_arch = "wasm32")]
mod mirror {
    use super::*;
    use serde::{Deserialize, Serialize};

    pub fn serialize<S: serde::Serializer>(doc: &Document, s: S) -> Result<S::Ok, S::Error> {
        let nodes: Vec<_> = doc.dom.descendants().collect();
        (doc.dom.root_ref(), &doc.title, nodes).serialize(s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Box<Document>, D::Error> {
        let (root, title, nodes): (Ref, String, Vec<Instance>) = Deserialize::deserialize(d)?;
        let map = nodes.into_iter().map(|node| (node.referent(), node)).collect();
        let dom = rbx_dom_weak::WeakDom::from_raw(root, map);
        Ok(Box::new(Document::from_play_dom(dom, title)))
    }
}
