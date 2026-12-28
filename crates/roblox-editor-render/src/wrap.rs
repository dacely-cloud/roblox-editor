//! Layered clothing: Accessories whose Handle has a WrapLayer, fitted onto
//! the character's WrapTarget cages (Studio 0.747, checks/mesh-deform/AUDIT.md (d)).
//!
//! - Each body MeshPart's WrapTarget names its outer cage mesh, placed by
//!   CageOrigin in the part and stretched like the part's mesh (Size over the
//!   mesh's own extent).
//! - A WrapLayer names the garment's inner cage (ReferenceMeshContent, at
//!   ReferenceOrigin) and outer cage (CageMeshContent, at CageOrigin).
//!   Cages are cut from Roblox's one cage template, so a garment's inner cage
//!   vertex and a body cage vertex are the same point of the template when
//!   their UVs are equal: that pairs them.
//! - Layers go on in Order (lowest first): each layer fits its inner cage onto
//!   the current target surface via Studio's radial basis cage field
//!   (`cage_rbf.rs`). The same inner-cage field deforms the garment's render
//!   mesh and expands its covered outer-cage vertices (scaled by `Puffiness`,
//!   which controls how far the outer cage sits for subsequent layers while
//!   leaving the layer's own mesh unchanged). Uncovered regions carry the
//!   previous surface forward unchanged.
//! - The fit is made once, with the body at rest (`rest`); per frame the
//!   garment is skinned (skin_gpu.rs), not fitted again: Studio moves a
//!   garment point by the garment mesh's own weights, each mesh bone being
//!   the body part of the same name, times that part's motion since the fit
//!   (marker garments in Studio: 0.004 studs; with the sleeves weighted to
//!   the upper arm nothing moved when the elbow bent). AutoSkin
//!   EnabledOverride, or a garment without weights, takes the weights from
//!   the body cage points nearest to it instead.
//! - A garment is drawn with the body part its accessory is held to.
//!
//! Fitting (wrap_fit.rs) runs once per garment and what is under it, for all who
//! wear the same, off the frame (clothing.rs).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};

use roblox_editor_core::doc::Document;
use roblox_editor_core::math::Xform;
use crate::clothing::Work;
use crate::wrap_fit::{self, AutoSkin, BodyPart, Fitting, Layer, Under, Worn};
use crate::scene::{content_string, f32_of, vec3_of, xform_of};

/// The triangles of a garment that follow one body part most, in that part's space.
pub struct Piece {
    pub part: Ref,
    /// The garment's Handle.
    pub handle: Ref,
    pub positions: Vec<Vec3>,
}

/// A fitted garment as a skinned mesh whose bones are body parts.
pub struct Garment {
    /// The garment's Handle (its texture and colour).
    pub handle: Ref,
    /// The body part it is drawn with (the most weight) and its space.
    pub owner: Ref,
    /// The garment in `owner`'s fitting-time space (skin.rs Base: unit box
    /// positions, bones = `parts`).
    pub base: Arc<crate::skin::Base>,
    /// Per bone: the body part and its frame when fitted.
    pub parts: Vec<(Ref, Xform)>,
    /// A key for the GPU skinning source (the same for all who share the fitting).
    pub key: String,
}

impl Garment {
    /// The garment as fitted, cut by body part (for checks; drawing skins it whole).
    pub fn pieces(&self) -> Vec<Piece> {
        let Some(&(_, owner)) = self.parts.iter().find(|(part, _)| *part == self.owner) else { return Vec::new() };
        let mut cut: Vec<Vec<Vec3>> = vec![Vec::new(); self.parts.len()];
        for (tri, corners) in self.base.positions.chunks_exact(3).enumerate() {
            let mut follows = vec![0f32; self.parts.len()];
            for i in tri * 3..tri * 3 + 3 {
                for (bone, weight) in self.base.skin.corner_bones[i].iter().zip(self.base.skin.corner_weights[i]) {
                    follows[*bone as usize] += weight;
                }
            }
            let most = (0..follows.len()).max_by(|a, b| follows[*a].total_cmp(&follows[*b])).unwrap_or(0);
            let part = self.parts[most].1.inverse();
            cut[most].extend(corners.iter().map(|p| part.apply(owner.apply(*p * self.base.extent + self.base.center))));
        }
        let parts = self.parts.iter().zip(cut).filter(|(_, positions)| !positions.is_empty());
        parts.map(|(&(part, _), positions)| Piece { part, handle: self.handle, positions }).collect()
    }
}

/// Everything fitted on one character.
pub struct Fitted {
    pub garments: Vec<Garment>,
    /// Garment vertices that found their inner cage point on the target by
    /// UV, out of all inner-cage vertices (per layer, in Order).
    pub matched: Vec<(usize, usize)>,
    /// Why garments are missing. Unfitted they would float beside the body:
    /// only the fitting brings a garment to where it is worn.
    pub failed: Vec<String>,
}

/// What a fitting needs of a character, and which of its parts that is.
struct Outfit {
    /// The body part of each of the body's cages.
    parts: Vec<Ref>,
    body: Vec<BodyPart>,
    /// The garments' Handles, lowest Order first.
    handles: Vec<Ref>,
    layers: Vec<Layer>,
    /// Set when the frames are those of the pose the character has just now:
    /// the fitting is then this character's own.
    posed: Option<String>,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The body part a layered accessory's Handle is held to (its
/// AccessoryWeld / AccessoryRigidConstraint / weld): the garment is drawn
/// with that part.
fn attached_part(doc: &Document, handle: Ref) -> Option<Ref> {
    attached(doc, handle).map(|(part, _)| part)
}

/// That part and the joint holding the Handle to it.
fn attached(doc: &Document, handle: Ref) -> Option<(Ref, Ref)> {
    let h = doc.dom.get_by_ref(handle)?;
    for c in h.children() {
        let Some(class) = doc.class_of(*c) else { continue };
        let other = |a: &str, b: &str| -> Option<Ref> {
            let pa = match doc.prop(*c, a) {
                Some(Variant::Ref(r)) => r,
                _ => Ref::none(),
            };
            let pb = match doc.prop(*c, b) {
                Some(Variant::Ref(r)) => r,
                _ => Ref::none(),
            };
            let (pa, pb) = if class == "RigidConstraint" {
                let up = |r: Ref| doc.dom.get_by_ref(r).map(|i| i.parent()).unwrap_or_else(Ref::none);
                (up(pa), up(pb))
            } else {
                (pa, pb)
            };
            if pa == handle && !pb.is_none() {
                Some(pb)
            } else if pb == handle && !pa.is_none() {
                Some(pa)
            } else {
                None
            }
        };
        let got = match class.as_str() {
            "RigidConstraint" => other("Attachment0", "Attachment1"),
            "Weld" | "ManualWeld" | "WeldConstraint" | "Motor6D" => other("Part0", "Part1"),
            _ => None,
        };
        if let Some(part) = got {
            return Some((part, *c));
        }
    }
    None
}

/// Whether `part` draws one of `model`'s layered garments (the part its
/// accessory is held to): it then redraws when the other body parts move,
/// the garment being skinned to them.
pub fn draws_garment(doc: &Document, model: Ref, part: Ref) -> bool {
    let Some(m) = doc.dom.get_by_ref(model) else { return false };
    // Characters are Models: a MeshPart straight under Workspace (or a
    // Folder) holds no garment, and scanning its thousands of siblings for
    // every such part made reading a place quadratic.
    if m.class != "Model" {
        return false;
    }
    let has_wrap_target = |p: Ref| {
        doc.dom.get_by_ref(p).is_some_and(|i| {
            i.children()
                .iter()
                .any(|c| doc.class_of(*c).is_some_and(|k| k == "WrapTarget"))
        })
    };
    if !has_wrap_target(part) {
        return false;
    }
    m.children().iter().any(|c| {
        doc.class_of(*c).is_some_and(|k| roblox_editor_core::doc::is_a(&k, "Accoutrement"))
            && roblox_editor_core::default_scripts::child_named(doc, *c, "Handle").is_some_and(|h| {
                if !is_layered_handle(doc, h) {
                    return false;
                }
                match attached_part(doc, h) {
                    Some(att) if has_wrap_target(att) => att == part,
                    // A garment attached to a non-WrapTarget part (e.g.
                    // HumanoidRootPart via RootAttachment) or unattached falls
                    // back in `fit()` to the highest-weight WrapTarget part.
                    _ => true,
                }
            })
    })
}

/// The accessories with layered clothing on the character of the body part
/// `part`, and their WrapLayers: what it draws under them (hsr.rs) changes
/// when one goes, is turned off or gets other data.
pub fn worn_over(doc: &Document, part: Ref) -> Vec<Ref> {
    let model = doc.dom.get_by_ref(part).and_then(|p| doc.dom.get_by_ref(p.parent()));
    let Some(model) = model.filter(|m| m.class == "Model" && child_of_class(doc, part, "WrapTarget").is_some()) else {
        return Vec::new();
    };
    model
        .children()
        .iter()
        .filter(|c| doc.class_of(**c).is_some_and(|k| roblox_editor_core::doc::is_a(&k, "Accoutrement")))
        .filter_map(|c| {
            let handle = roblox_editor_core::default_scripts::child_named(doc, *c, "Handle")?;
            Some([*c, child_of_class(doc, handle, "WrapLayer")?])
        })
        .flatten()
        .collect()
}

/// The body parts under the layered garment of `layer`, a WrapLayer.
pub fn worn_by(doc: &Document, layer: Ref) -> Vec<Ref> {
    let up = |r: Ref| doc.dom.get_by_ref(r).map(|i| i.parent());
    let model = up(layer).and_then(up).and_then(up).and_then(|m| doc.dom.get_by_ref(m));
    model
        .filter(|m| m.class == "Model")
        .map(|m| m.children().iter().copied().filter(|c| child_of_class(doc, *c, "WrapTarget").is_some()).collect())
        .unwrap_or_default()
}

/// Changes whenever a fitting finished.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Another thread's character work finished (hsr.rs): redraw.
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone)]
pub enum Lookup {
    /// No layered clothing on this character.
    None,
    Pending,
    Ready(Arc<Fitted>),
    /// Fitted for the size the body had: worn until the new fitting is in.
    Refitting(Arc<Fitted>),
}

fn child_of_class(doc: &Document, parent: Ref, class: &str) -> Option<Ref> {
    doc.dom
        .get_by_ref(parent)?
        .children()
        .iter()
        .copied()
        .find(|c| doc.class_of(*c).is_some_and(|k| k == class))
}

fn cf(doc: &Document, r: Ref, key: &str) -> Xform {
    match doc.prop(r, key) {
        Some(Variant::CFrame(c)) => Xform::from_cframe(&c),
        _ => Xform {
            pos: Vec3::ZERO,
            rot: glam::Mat3::IDENTITY,
        },
    }
}

fn content(doc: &Document, r: Ref, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| content_string(doc.prop(r, k)))
        .filter(|s| !s.is_empty())
}

/// Whether a part is a layered garment's Handle (drawn through its
/// character/mannequin's fitting, not on its own).
pub fn is_layered_handle(doc: &Document, part: Ref) -> bool {
    child_of_class(doc, part, "WrapLayer")
        .is_some_and(|w| !matches!(doc.prop(w, "Enabled"), Some(Variant::Bool(false))))
        && doc
            .dom
            .get_by_ref(part)
            .and_then(|p| doc.dom.get_by_ref(p.parent()))
            .and_then(|acc| doc.dom.get_by_ref(acc.parent()))
            .is_some_and(|m| {
                m.children().iter().any(|c| {
                    doc.class_of(*c).is_some_and(|k| {
                        k == "Humanoid"
                            || (k == "MeshPart" && child_of_class(doc, *c, "WrapTarget").is_some())
                    })
                })
            })
}

/// What the character `model` wears and what is under it; None without
/// layered clothing.
fn outfit(doc: &Document, model: Ref) -> Option<Outfit> {
    let m = doc.dom.get_by_ref(model)?;
    let (mut parts, mut body) = (Vec::new(), Vec::new());
    let mut worn: Vec<(Ref, Option<(Ref, Ref)>, Layer)> = Vec::new();
    for c in m.children() {
        let Some(class) = doc.class_of(*c) else {
            continue;
        };
        if class == "MeshPart" {
            if let Some(w) = child_of_class(doc, *c, "WrapTarget") {
                let (Some(mesh), Some(cage), Some(xf)) = (
                    content(doc, *c, &["MeshContent", "MeshId"]),
                    content(doc, w, &["CageMeshContent", "CageMeshId"]),
                    xform_of(doc, *c),
                ) else {
                    continue;
                };
                parts.push(*c);
                body.push(BodyPart {
                    name: doc.dom.get_by_ref(*c).map(|i| i.name.clone()).unwrap_or_default(),
                    xf,
                    size: vec3_of(doc.prop(*c, "Size")).unwrap_or(Vec3::ONE),
                    initial_size: crate::skin::initial_size_of(doc, *c),
                    mesh,
                    cage,
                    origin: cf(doc, w, "CageOrigin"),
                });
            }
        } else if class == "Accessory" {
            let Some(h) = roblox_editor_core::default_scripts::child_named(doc, *c, "Handle") else {
                continue;
            };
            if !is_layered_handle(doc, h) {
                continue;
            }
            let Some(w) = child_of_class(doc, h, "WrapLayer") else {
                continue;
            };
            let (Some(mesh), Some(inner), Some(outer), Some(xf)) = (
                content(doc, h, &["MeshContent", "MeshId"]),
                content(doc, w, &["ReferenceMeshContent", "ReferenceMeshId"]),
                content(doc, w, &["CageMeshContent", "CageMeshId"]),
                xform_of(doc, h),
            ) else {
                continue;
            };
            let held = attached(doc, h);
            worn.push((h, held, Layer {
                xf,
                size: vec3_of(doc.prop(h, "Size")).unwrap_or(Vec3::ONE),
                initial_size: crate::skin::initial_size_of(doc, h),
                mesh,
                inner,
                inner_origin: cf(doc, w, "ReferenceOrigin"),
                outer,
                outer_origin: cf(doc, w, "CageOrigin"),
                order: match doc.prop(w, "Order") {
                    Some(Variant::Int32(o)) => o,
                    Some(Variant::Int64(o)) => o as i32,
                    _ => 1,
                },
                attached: None,
                auto_skin: match doc.prop(w, "AutoSkin") {
                    Some(Variant::Enum(e)) if e.to_u32() == 1 => AutoSkin::EnabledPreserve,
                    Some(Variant::Enum(e)) if e.to_u32() == 2 => AutoSkin::EnabledOverride,
                    _ => AutoSkin::Disabled,
                },
                // Studio clamps Puffiness to [-1, 1] in its setter (Studio:
                // maxss .rdata Studio = -1, minss Studio = 1); default 1
                // (FInt WrapPuffinessDefaultPercent = 100). The fit doesn't use it:
                // Studio 0.747's jacket draws pixel-identical at Puffiness 0.1,
                // 0.5 and 1 (set through the description, or on the WrapLayer
                // and refitted; checks/mesh-deform/AUDIT.md (d)).
                puffiness: f32_of(doc.prop(w, "Puffiness"))
                    .unwrap_or(roblox_editor_core::mech::WRAP_PUFFINESS_DEFAULT)
                    .clamp(
                        roblox_editor_core::mech::WRAP_PUFFINESS_MIN,
                        roblox_editor_core::mech::WRAP_PUFFINESS_MAX,
                    ),
            }));
        }
    }
    if worn.is_empty() || body.is_empty() {
        return None;
    }
    worn.sort_by_key(|(_, _, layer)| layer.order);
    for (_, held, layer) in &mut worn {
        layer.attached = held.and_then(|(part, _)| parts.iter().position(|p| *p == part));
    }
    let posed = match rest(doc, &parts, &body, &worn) {
        Some((frames, handles)) => {
            body.iter_mut().zip(frames).for_each(|(part, frame)| part.xf = frame);
            worn.iter_mut().zip(handles).for_each(|((_, _, layer), frame)| layer.xf = frame);
            None
        }
        None => Some(format!("{}:{model:?}:{parts:?}:{:?}", doc.id, worn.iter().map(|w| w.0).collect::<Vec<_>>())),
    };
    let (handles, layers) = worn.into_iter().map(|(handle, _, layer)| (handle, layer)).unzip();
    Some(Outfit { parts, body, handles, layers, posed })
}

/// Where the body parts and Handles are to one another at rest, whatever the
/// character is doing: a fitting made there is the same for all who wear the
/// same. The parts hang together by their rig attachments (scripts turn a
/// joint's C0; the attachments stay), a Handle by its weld. None when they
/// don't reach every part.
fn rest(doc: &Document, parts: &[Ref], body: &[BodyPart], worn: &[(Ref, Option<(Ref, Ref)>, Layer)]) -> Option<(Vec<Xform>, Vec<Xform>)> {
    let compose = |a: &Xform, b: &Xform| Xform { pos: a.apply(b.pos), rot: a.rot * b.rot };
    let near = |a: Vec3, b: Vec3| a.distance_squared(b) < 1e-4;
    let mut joints: Vec<(&str, Ref, Vec3, Ref, Vec3)> = Vec::new();
    let mut sockets: Vec<(&str, usize, Xform, Option<Vec3>)> = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        for c in doc.dom.get_by_ref(*part)?.children() {
            let Some(child) = doc.dom.get_by_ref(*c) else { continue };
            if child.class == "Attachment" {
                let Some(joint) = child.name.strip_suffix("RigAttachment") else { continue };
                sockets.push((joint, at, roblox_editor_core::attachment::in_part(doc, *c, false)?.1, made_at(doc, *part, *c)));
            } else if child.class == "Motor6D" {
                if let Some((first, second, c0, c1)) = roblox_editor_core::body::joint_frames(doc, *c) {
                    joints.push((&child.name, first, c0.pos, second, c1.pos));
                }
            }
        }
    }
    let mut frames: Vec<Option<Xform>> = vec![None; parts.len()];
    let root = body.iter().position(|part| part.name == "LowerTorso").unwrap_or(0);
    frames[root] = Some(Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY });
    let mut reached = vec![root];
    while let Some(from) = reached.pop() {
        let frame = frames[from]?;
        for (name, _, socket, socket_made) in sockets.iter().filter(|(_, at, ..)| *at == from) {
            for (_, to, plug, plug_made) in sockets.iter().filter(|(other, ..)| other == name) {
                if frames[*to].is_some() {
                    continue;
                }
                let (mut socket, mut plug) = (*socket, *plug);
                // An attachment moved without its joint moves no limb: that is
                // still held where it was made.
                if let (Some(a), Some(b)) = (socket_made, plug_made) {
                    let held = joints.iter().any(|(joint, first, c0, second, c1)| {
                        joint == name
                            && (*first == parts[from] && *second == parts[*to] && near(*c0 - *c1, *a - *b)
                                || *first == parts[*to] && *second == parts[from] && near(*c1 - *c0, *a - *b))
                    });
                    if held && !near(socket.pos - plug.pos, *a - *b) {
                        (socket.pos, plug.pos) = (*a, *b);
                    }
                }
                frames[*to] = Some(compose(&compose(&frame, &socket), &plug.inverse()));
                reached.push(*to);
            }
        }
    }
    let frames: Vec<Xform> = frames.into_iter().collect::<Option<_>>()?;
    let mut handles = Vec::with_capacity(worn.len());
    for (handle, held, layer) in worn {
        let (joint, part) = (held.as_ref()?.1, frames[layer.attached?]);
        // (a WeldConstraint keeps no frames)
        if doc.class_of(joint)? == "WeldConstraint" {
            return None;
        }
        let (first, _, c0, c1) = roblox_editor_core::body::joint_frames(doc, joint)?;
        let (near, far) = if first == *handle { (c1, c0) } else { (c0, c1) };
        handles.push(compose(&compose(&part, &near), &far.inverse()));
    }
    Some((frames, handles))
}

/// Where a rig attachment of `part` was made, at the part's size now: a rig
/// keeps both in the values Roblox scales it by.
fn made_at(doc: &Document, part: Ref, attachment: Ref) -> Option<Vec3> {
    let kept = |of: Ref, name: &str| {
        vec3_of(doc.prop(roblox_editor_core::default_scripts::child_named(doc, of, name)?, "Value"))
    };
    let made = kept(part, "OriginalSize").filter(|size| size.min_element() > 0.0)?;
    Some(kept(attachment, "OriginalPosition")? * vec3_of(doc.prop(part, "Size"))? / made)
}

/// The fitted layered clothing of the character `model` (queued on first ask).
/// Layers are fitted one by one and kept by all that goes into them, so who
/// puts one more on, or wears what another wears, gets the rest at once.
pub fn fitted(doc: &Document, model: Ref) -> Lookup {
    let Some(Outfit { parts, body, handles, layers, posed }) = outfit(doc, model) else {
        return Lookup::None;
    };
    let who = format!("{}:{model:?}", doc.id);
    let files = wrap_fit::files(&body, &layers);
    let clothes = format!("{parts:?}{handles:?}{files:?}");
    let mut key = wrap_fit::body_key(&body, posed.as_deref());
    let mut under: Option<Arc<Worn>> = None;
    let mut fit = Fitted { garments: Vec::new(), matched: Vec::new(), failed: Vec::new() };
    for (handle, mut layer) in handles.into_iter().zip(layers) {
        let over = layer.key(&key, posed.is_some());
        // (a body in a pose has moved on since its first layer was fitted)
        let on = layer.attached.unwrap_or(0);
        if let Some(then) = under.as_ref().map(|worn| worn.body.frames[on]).filter(|then| *then != body[on].xf) {
            let place = body[on].xf.to_local(&layer.xf);
            layer.xf = Xform { pos: then.apply(place.pos), rot: then.rot * place.rot };
        }
        let job = || Fitting {
            under: under.clone().map_or_else(|| Under::Body(body.clone()), Under::Worn),
            layer,
            files: files.clone(),
        };
        let worn = match Fitting::desk().ask(&over, Some(&who), job) {
            Some(Ok(worn)) => worn,
            // (the next goes over what this one would have gone over)
            Some(Err(why)) => {
                fit.failed.push(why);
                continue;
            }
            None => return worn_before(&who, &clothes).map_or(Lookup::Pending, Lookup::Refitting),
        };
        fit.matched.push(worn.matched);
        if let Some(garment) = &worn.garment {
            fit.garments.push(Garment {
                handle,
                owner: parts[garment.owner],
                base: garment.base.clone(),
                parts: garment.bones.iter().map(|&i| (parts[i as usize], worn.body.frames[i as usize])).collect(),
                key: format!("wrap:{over}"),
            });
        }
        (key, under) = (over, Some(worn));
    }
    let fit = Arc::new(fit);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    // (the fittings themselves are held by what is drawn with them)
    last.retain(|_, (_, fit)| fit.strong_count() > 0);
    last.insert(who, (clothes, Arc::downgrade(&fit)));
    Lookup::Ready(fit)
}

/// Each character's last fitting and the clothes in it.
static LAST: LazyLock<Mutex<HashMap<String, (String, Weak<Fitted>)>>> = LazyLock::new(Default::default);

/// The fitting `who` still wears of the same `clothes`.
fn worn_before(who: &str, clothes: &str) -> Option<Arc<Fitted>> {
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    last.get(who).filter(|(worn, _)| worn == clothes).and_then(|(_, fit)| fit.upgrade())
}

/// Forgets the clothing of the place that was open.
pub(crate) fn release() {
    Fitting::desk().clear();
    if let Some(cache) = CONNECTED_CACHE.get() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clear();
    wrap_fit::release();
}

static CONNECTED_CACHE: OnceLock<Mutex<HashMap<Ref, (u64, u64, Arc<HashSet<Ref>>)>>> = OnceLock::new();

fn is_connecting_joint_class(class: &str) -> bool {
    roblox_editor_core::body::is_rigid_joint(class)
        || matches!(
            class,
            "BallSocketConstraint"
                | "HingeConstraint"
                | "UniversalConstraint"
                | "CylindricalConstraint"
                | "PrismaticConstraint"
                | "RodConstraint"
        )
}

fn connecting_joint_parts(doc: &Document, j: Ref, class: &str) -> Option<(Ref, Ref)> {
    if roblox_editor_core::body::is_rigid_joint(class) {
        return roblox_editor_core::body::joint_parts(doc, j);
    }
    let att_part = |k: rbx_dom_weak::Ustr| -> Option<Ref> {
        let Variant::Ref(a) = doc.prop_key(j, k)? else {
            return None;
        };
        let mut cur = doc.dom.get_by_ref(a)?.parent();
        while let Some(i) = doc.dom.get_by_ref(cur) {
            if roblox_editor_core::doc::is_a(&i.class, "BasePart") {
                return Some(cur);
            }
            let p = i.parent();
            if p.is_none() {
                break;
            }
            cur = p;
        }
        None
    };
    Some((
        att_part(roblox_editor_core::ukey!("Attachment0"))?,
        att_part(roblox_editor_core::ukey!("Attachment1"))?,
    ))
}

/// Returns the set of `BasePart`s currently connected to `owner` through active
/// rigid or articulated joints (including `BallSocketConstraint`s during a
/// ragdoll), cached by `(owner, doc.id, skin::rig_gen())`.
fn connected_body_parts(doc: &Document, owner: Ref) -> Arc<HashSet<Ref>> {
    let gen = crate::skin::rig_gen();
    let cache = CONNECTED_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(m) = cache.lock() {
        if let Some((d, g, set)) = m.get(&owner) {
            if *d == doc.id && *g == gen {
                return set.clone();
            }
        }
    }
    let mut connected = HashSet::new();
    connected.insert(owner);
    // Find the enclosing character Model (parent of owner).
    let scope = doc
        .dom
        .get_by_ref(owner)
        .map(|i| i.parent())
        .filter(|p| doc.dom.get_by_ref(*p).is_some_and(|i| roblox_editor_core::doc::is_a(&i.class, "Model")));
    if let Some(model) = scope {
        let mut edges: Vec<(Ref, Ref)> = Vec::new();
        for inst in doc.dom.descendants_of(model) {
            if is_connecting_joint_class(&inst.class)
                && roblox_editor_core::body::joint_enabled(doc, inst.referent())
            {
                if let Some((a, b)) = connecting_joint_parts(doc, inst.referent(), &inst.class) {
                    if a != b {
                        edges.push((a, b));
                    }
                }
            }
        }
        let mut queue = vec![owner];
        let mut head = 0usize;
        while head < queue.len() {
            let cur = queue[head];
            head += 1;
            for &(a, b) in &edges {
                if a == cur && connected.insert(b) {
                    queue.push(b);
                } else if b == cur && connected.insert(a) {
                    queue.push(a);
                }
            }
        }
    }
    let set = Arc::new(connected);
    if let Ok(mut m) = cache.lock() {
        if m.len() > 256 {
            m.clear();
        }
        m.insert(owner, (doc.id, gen, set.clone()));
    }
    set
}

/// This frame's palette for a garment (bone i: its body part's motion since
/// the fitting, in the garment's centre frame).
pub fn garment_palette(doc: &Document, g: &Garment) -> Option<Vec<Xform>> {
    let owner_now = xform_of(doc, g.owner)?;
    let owner_fit = g.parts.iter().find(|p| p.0 == g.owner).map(|p| p.1)?;
    let connected = connected_body_parts(doc, g.owner);
    let (oi, fi) = (owner_now.inverse(), owner_fit.inverse());
    let c = g.base.center;
    let mut out = Vec::with_capacity(g.parts.len());
    for (part, fit) in &g.parts {
        // Studio falls back any bone outside the part's connected joint island
        // to the owner part's transform (identity in owner space) so broken
        // limbs on death never stretch layered clothing across the map.
        if *part != g.owner && !connected.contains(part) {
            out.push(Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY });
            continue;
        }
        let now = xform_of(doc, *part).unwrap_or(*fit);
        let a = Xform { pos: oi.apply(now.pos), rot: oi.rot * now.rot };
        let b = Xform { pos: fi.apply(fit.pos), rot: fi.rot * fit.rot };
        let bi = b.inverse();
        let m = Xform { pos: a.apply(bi.pos), rot: a.rot * bi.rot };
        out.push(Xform { pos: m.rot * c + m.pos - c, rot: m.rot });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    #[test]
    fn is_layered_handle_accepts_mannequin_with_wrap_target() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let ws = dom.insert(root, InstanceBuilder::new("Workspace"));
        let mannequin = dom.insert(ws, InstanceBuilder::new("Model").with_name("Mannequin"));
        let torso = dom.insert(mannequin, InstanceBuilder::new("MeshPart").with_name("Torso"));
        let _target = dom.insert(torso, InstanceBuilder::new("WrapTarget").with_name("WrapTarget"));
        let acc = dom.insert(mannequin, InstanceBuilder::new("Accessory").with_name("Jacket"));
        let handle = dom.insert(acc, InstanceBuilder::new("MeshPart").with_name("Handle"));
        let _layer = dom.insert(handle, InstanceBuilder::new("WrapLayer").with_name("WrapLayer"));
        let doc = Document::from_play_dom(dom, "wrap_test".into());
        assert!(is_layered_handle(&doc, handle), "WrapLayer on non-Humanoid Model with WrapTarget must fit");
    }

    #[test]
    fn inner_cage_rbf_scales_garment_flare_with_body_proportions() {
        // An inner mannequin cube scaled 2x onto a larger body must scale an
        // exterior garment point (e.g. flared skirt / garter) by 2x rather than
        // pinning it to an unscaled mannequin offset.
        let inner: Vec<Vec3> = [-1.0f32, 1.0]
            .into_iter()
            .flat_map(|x| {
                [-1.0f32, 1.0]
                    .into_iter()
                    .flat_map(move |y| [-1.0f32, 1.0].into_iter().map(move |z| Vec3::new(x, y, z)))
            })
            .collect();
        let body: Vec<Vec3> = inner.iter().map(|&p| p * Vec3::new(2.0, 1.5, 2.0)).collect();
        let flare = Vec3::new(1.5, 0.0, -1.5);
        let fitted = roblox_editor_core::cage_rbf::fit_points(&inner, &body, &[flare]).unwrap();
        assert!(
            (fitted[0] - Vec3::new(3.0, 0.0, -3.0)).length() < 1e-4,
            "expected 2x scaled flare (3, 0, -3), got {:?}",
            fitted[0]
        );
    }

    /// A ball as a text mesh; `u` is where its half of the template begins.
    fn ball(center: Vec3, radius: Vec3, u: f32) -> String {
        const N: usize = 8;
        let corner = |i: usize, j: usize| {
            let (a, b) = (i as f32 / N as f32, j as f32 / N as f32);
            let (turn, rise) = (a * std::f32::consts::TAU, (b - 0.5) * 3.0);
            let out = Vec3::new(turn.cos() * rise.cos(), rise.sin(), turn.sin() * rise.cos());
            let at = center + out * radius;
            format!("[{},{},{}][{},{},{}][{},{},0]", at.x, at.y, at.z, out.x, out.y, out.z, u + a * 0.4, b)
        };
        let quad = |i, j| [(i, j), (i + 1, j), (i + 1, j + 1), (i, j), (i + 1, j + 1), (i, j + 1)].map(|(i, j)| corner(i, j)).concat();
        (0..N).flat_map(|i| (0..N).map(move |j| (i, j))).map(|(i, j)| quad(i, j)).collect()
    }

    fn mesh(id: &str, balls: &[(Vec3, Vec3, f32)]) -> String {
        let id = format!("rbxtemp://wrap-test/{id}");
        let text = balls.iter().map(|(center, radius, u)| ball(*center, *radius, *u)).collect::<String>();
        let bytes = format!("version 1.01\n{}\n{text}", balls.len() * 128).into_bytes();
        roblox_editor_core::assets::register_generated(&id, bytes);
        id
    }

    fn cframe(xf: Xform) -> Variant {
        Variant::CFrame(xf.to_cframe())
    }

    fn at(x: f32, y: f32, z: f32) -> Xform {
        Xform { pos: Vec3::new(x, y, z), rot: glam::Mat3::IDENTITY }
    }

    fn times(a: Xform, b: Xform) -> Xform {
        Xform { pos: a.apply(b.pos), rot: a.rot * b.rot }
    }

    const UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);

    /// A character of two parts in a two-layer outfit, at `place` with its
    /// upper half turned by `bend`. `test` keeps the fittings of tests apart.
    fn character(dom: &mut WeakDom, test: &str, place: Xform, bend: f32, size: f32, rigged: bool) -> Ref {
        let vec3 = |v: Vec3| Variant::Vector3(rbx_dom_weak::types::Vector3::new(v.x, v.y, v.z));
        let url = |id: String| Variant::ContentId(id.as_str().into());
        let id = |name: &str| format!("{test}-{name}");
        let (half, grown) = (Vec3::splat(0.5), Vec3::new(size, 1.0, size));
        let root = dom.root_ref();
        let model = dom.insert(root, InstanceBuilder::new("Model"));
        dom.insert(model, InstanceBuilder::new("Humanoid"));
        let hinge = times(at(0.0, 0.5, 0.0), Xform { pos: Vec3::ZERO, rot: glam::Mat3::from_rotation_x(bend) });
        let upper = times(times(place, hinge), at(0.0, 0.5, 0.0));
        let mut part = |name: &str, xf: Xform, socket: f32, u: f32| {
            let shape = mesh(&id("body"), &[(Vec3::ZERO, half, 0.0)]);
            let cage = mesh(&id(name), &[(Vec3::ZERO, half * 1.02, u)]);
            let builder = InstanceBuilder::new("MeshPart").with_name(name).with_property("CFrame", cframe(xf));
            let part = dom.insert(model, builder.with_property("Size", vec3(grown)).with_property("MeshId", url(shape)));
            dom.insert(part, InstanceBuilder::new("WrapTarget").with_property("CageMeshId", url(cage)));
            if rigged {
                let waist = InstanceBuilder::new("Attachment").with_name("WaistRigAttachment");
                dom.insert(part, waist.with_property("CFrame", cframe(at(0.0, socket, 0.0))));
            }
            part
        };
        part("LowerTorso", place, 0.5, 0.0);
        let torso = part("UpperTorso", upper, -0.5, 0.5);
        for (order, width) in [(1, 1.2), (2, 1.3)] {
            let both = |scale: f32| [(-UP * 0.5, half * scale, 0.0), (UP * 0.5, half * scale, 0.5)];
            let accessory = dom.insert(model, InstanceBuilder::new("Accessory"));
            let name = format!("cloth{order}");
            let builder = InstanceBuilder::new("MeshPart").with_name("Handle").with_property("MeshId", url(mesh(&id(&name), &both(width))));
            let bounds = Vec3::new(width, 1.0 + width, width);
            let builder = builder.with_property("Size", vec3(bounds)).with_property("CFrame", cframe(times(upper, at(0.0, -0.5, 0.0))));
            let handle = dom.insert(accessory, builder);
            let layer = InstanceBuilder::new("WrapLayer").with_property("Order", Variant::Int32(order));
            let layer = layer.with_property("ReferenceMeshId", url(mesh(&id("inner"), &both(1.05))));
            dom.insert(handle, layer.with_property("CageMeshId", url(mesh(&id(&format!("outer{order}")), &both(width + 0.05)))));
            let weld = InstanceBuilder::new("Weld").with_property("Part0", Variant::Ref(handle)).with_property("Part1", Variant::Ref(torso));
            dom.insert(handle, weld.with_property("C0", cframe(at(0.0, 0.5, 0.0))));
        }
        model
    }

    fn wait(doc: &Document, model: Ref) -> Arc<Fitted> {
        for _ in 0..20_000 {
            match fitted(doc, model) {
                Lookup::Ready(fit) => return fit,
                Lookup::Pending | Lookup::Refitting(_) => std::thread::sleep(std::time::Duration::from_millis(1)),
                Lookup::None => panic!("no clothing"),
            }
        }
        panic!("not fitted");
    }

    fn scene(build: impl FnOnce(&mut WeakDom) -> Vec<Ref>) -> (Document, Vec<Ref>) {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let models = build(&mut dom);
        (Document::from_play_dom(dom, "wrap_test".into()), models)
    }

    #[test]
    fn who_wears_the_same_shares_the_fitting() {
        let (mut doc, models) = scene(|dom| {
            let turned = Xform { pos: Vec3::new(500.0, 3.0, -70.0), rot: glam::Mat3::from_rotation_y(1.0) };
            vec![
                character(dom, "same", at(0.0, 0.0, 0.0), 0.0, 1.0, true),
                character(dom, "same", turned, 0.7, 1.0, true),
                character(dom, "same", at(9.0, 0.0, 0.0), 0.0, 1.5, true),
            ]
        });
        let [one, other, big] = [0, 1, 2].map(|i| wait(&doc, models[i]));
        assert_eq!(one.garments.len(), 2);
        assert!(one.matched.iter().all(|(found, all)| found == all && *all > 0));
        for (a, b) in one.garments.iter().zip(&other.garments) {
            assert!(Arc::ptr_eq(&a.base, &b.base) && a.key == b.key);
            // Each is bound to its own character.
            assert_ne!(a.handle, b.handle);
            assert!(b.parts.iter().all(|(part, _)| doc.dom.get_by_ref(*part).unwrap().parent() == models[1]));
            // At rest the garment is where it was fitted.
            for bone in garment_palette(&doc, a).unwrap() {
                assert!(bone.pos.length() < 1e-4, "{bone:?}");
            }
        }
        // Each keeps the old fitting on until the one for its new size is in.
        doc.set_prop_live(one.garments[0].parts[0].0, rbx_dom_weak::ustr("Size"), Variant::Vector3(rbx_dom_weak::types::Vector3::new(1.7, 1.0, 1.7)));
        assert!(matches!(fitted(&doc, models[0]), Lookup::Refitting(old) if Arc::ptr_eq(&old, &one)));
        assert!(!Arc::ptr_eq(&wait(&doc, models[0]).garments[0].base, &one.garments[0].base));
        // Another size is another fitting.
        assert!(!Arc::ptr_eq(&one.garments[0].base, &big.garments[0].base));
        assert!(big.garments[0].base.extent.x > one.garments[0].base.extent.x * 1.4);
    }

    #[test]
    fn a_rig_attachment_moved_without_its_joint_moves_no_clothing() {
        let (mut doc, models) = scene(|dom| vec![character(dom, "moved", at(0.0, 0.0, 0.0), 0.0, 1.0, true)]);
        let before = wait(&doc, models[0]);
        let named = |doc: &Document, name: &str| doc.dom.descendants().find(|i| i.name == name).unwrap().referent();
        let torso = named(&doc, "UpperTorso");
        let socket = child_of_class(&doc, torso, "Attachment").unwrap();
        let vec3 = |x: f32, y: f32, z: f32| Variant::Vector3(rbx_dom_weak::types::Vector3::new(x, y, z));
        let value = |name: &str, v| InstanceBuilder::new("Vector3Value").with_name(name).with_property("Value", v);
        let lower = named(&doc, "LowerTorso");
        let plug = child_of_class(&doc, lower, "Attachment").unwrap();
        for (part, attachment, y) in [(torso, socket, -1.0), (lower, plug, 1.0)] {
            doc.dom.insert(part, value("OriginalSize", vec3(1.0, 2.0, 1.0)));
            doc.dom.insert(attachment, value("OriginalPosition", vec3(0.0, y, 0.0)));
        }
        let joint = InstanceBuilder::new("Motor6D").with_name("Waist");
        let joint = joint.with_property("Part0", Variant::Ref(lower)).with_property("Part1", Variant::Ref(torso));
        let joint = joint.with_property("C0", cframe(at(0.0, 0.7, 0.0))).with_property("C1", cframe(at(0.0, -0.3, 0.0)));
        let joint = doc.dom.insert(torso, joint);
        doc.set_prop_live(socket, rbx_dom_weak::ustr("CFrame"), cframe(at(0.0, -0.9, 0.0)));
        assert!(Arc::ptr_eq(&wait(&doc, models[0]).garments[0].base, &before.garments[0].base));
        // With its joint it moves the limb, and the clothing is made for that.
        doc.set_prop_live(joint, rbx_dom_weak::ustr("C1"), cframe(at(0.0, -0.7, 0.0)));
        assert!(!Arc::ptr_eq(&wait(&doc, models[0]).garments[0].base, &before.garments[0].base));
    }

    #[test]
    fn a_body_without_rig_attachments_is_fitted_as_it_stands() {
        let (doc, models) = scene(|dom| {
            vec![
                character(dom, "posed", at(0.0, 0.0, 0.0), 0.4, 1.0, false),
                character(dom, "posed", at(0.0, 0.0, 0.0), 0.4, 1.0, false),
            ]
        });
        let [one, other] = [0, 1].map(|i| wait(&doc, models[i]));
        assert!(!Arc::ptr_eq(&one.garments[0].base, &other.garments[0].base));
        assert_eq!(one.garments[1].base.positions, other.garments[1].base.positions);
    }

    #[test]
    fn a_garment_that_cannot_be_fitted_is_left_out_and_the_others_stay_on() {
        let place = Xform { pos: Vec3::new(3.0, 4.0, 5.0), rot: glam::Mat3::from_rotation_y(1.0) };
        let (mut doc, models) = scene(|dom| vec![character(dom, "unfit", place, 0.0, 1.0, true)]);
        let whole = wait(&doc, models[0]);
        let layer = |doc: &Document, order: i32| {
            let found = |i: &&rbx_dom_weak::Instance| i.class == "WrapLayer" && matches!(doc.prop(i.referent(), "Order"), Some(Variant::Int32(n)) if n == order);
            doc.dom.descendants().find(found).unwrap().referent()
        };
        // Its inner cage is no mesh.
        let bad = "rbxtemp://wrap-test/unfit-nothing";
        roblox_editor_core::assets::register_generated(bad, b"nothing".to_vec());
        doc.set_prop_live(layer(&doc, 1), rbx_dom_weak::ustr("ReferenceMeshId"), Variant::ContentId(bad.into()));
        let fit = wait(&doc, models[0]);
        assert_eq!((fit.garments.len(), fit.failed.len()), (1, 1));
        assert_eq!((whole.garments.len(), whole.failed.len()), (2, 0));
        // The other goes over the body as if this one were not there.
        assert_eq!(fit.garments[0].handle, whole.garments[1].handle);
        assert!(fit.garments[0].base.extent.x > 1.0 && fit.garments[0].parts.len() == 2);
    }

    /// The decode workers' way and work in slices give what a thread gives.
    #[test]
    fn a_fitting_is_the_same_wherever_it_is_made() {
        use roblox_editor_core::asset_work::{finish, Pace};
        let (doc, models) = scene(|dom| vec![character(dom, "where", at(3.0, 4.0, 5.0), 0.3, 1.2, true)]);
        let Outfit { body, layers, .. } = outfit(&doc, models[0]).unwrap();
        let files = wrap_fit::files(&body, &layers);
        let (mut under, mut away) = (Under::Body(body.clone()), Under::Body(body));
        for layer in layers {
            let here = Fitting { under, layer: layer.clone(), files: files.clone() };
            let there = Fitting { under: away, layer, files: files.clone() };
            let made = finish(here.run(&Pace::unbroken())).unwrap();
            let slices = finish(here.run(&Pace::in_slices(std::time::Duration::ZERO))).unwrap();
            let sent = there.answer(crate::offloaded(roblox_editor_core::offload::kind::CLOTHING, &there.pack().unwrap(), 0)).unwrap();
            let bits = made.bytes();
            assert!(bits.len() > 10_000);
            assert!(bits == slices.bytes() && bits == sent.bytes());
            (under, away) = (Under::Worn(made), Under::Worn(sent));
        }
    }

    #[test]
    fn a_cage_beyond_the_limits_ends_quickly() {
        use roblox_editor_core::asset_work::{finish, Pace};
        let (doc, models) = scene(|dom| vec![character(dom, "vast", at(0.0, 0.0, 0.0), 0.0, 1.0, true)]);
        let Outfit { body, layers, .. } = outfit(&doc, models[0]).unwrap();
        // Balls side by side on the template, `n` times 72 vertices.
        let vast = |id: &str, n: usize| mesh(id, &(0..n).map(|i| (Vec3::new(i as f32, 0.0, 0.0), Vec3::splat(0.5), i as f32)).collect::<Vec<_>>());
        for (n, fits) in [(80, true), (400, false)] {
            let cage = vast(&format!("cage{n}"), n);
            let mut body = body.clone();
            body[0].cage = cage.clone();
            let layer = Layer { mesh: vast(&format!("cloth{n}"), n), inner: cage.clone(), outer: cage, ..layers[0].clone() };
            let files = wrap_fit::files(&body, std::slice::from_ref(&layer));
            let began = std::time::Instant::now();
            let made = finish(Fitting { under: Under::Body(body), layer, files }.run(&Pace::unbroken()));
            assert_eq!(made.is_ok(), fits, "{n}: {:?}", made.err());
            assert!(began.elapsed().as_secs() < 20, "{n}: {:?}", began.elapsed());
        }
    }

    #[test]
    fn garment_palette_falls_back_detached_limbs_to_identity_while_keeping_ragdoll_limbs_skinned() {
        use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
        let cf = |x: f32, y: f32, z: f32| {
            Variant::CFrame(CFrame::new(Vector3::new(x, y, z), Matrix3::identity()))
        };
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let ws = dom.insert(root, InstanceBuilder::new("Workspace"));
        let ch = dom.insert(ws, InstanceBuilder::new("Model").with_name("Rig"));
        let torso = dom.insert(
            ch,
            InstanceBuilder::new("MeshPart").with_name("UpperTorso").with_property("CFrame", cf(0.0, 4.0, 0.0)),
        );
        let arm = dom.insert(
            ch,
            InstanceBuilder::new("MeshPart").with_name("LeftUpperArm").with_property("CFrame", cf(10.0, 0.5, 0.0)),
        );
        let leg = dom.insert(
            ch,
            InstanceBuilder::new("MeshPart").with_name("LeftUpperLeg").with_property("CFrame", cf(-8.0, 0.5, 0.0)),
        );
        let a0 = dom.insert(torso, InstanceBuilder::new("Attachment").with_name("Shoulder0"));
        let a1 = dom.insert(arm, InstanceBuilder::new("Attachment").with_name("Shoulder1"));
        // Active BallSocketConstraint connects arm (ragdoll), while leg is detached (broken joint).
        let bs = dom.insert(
            arm,
            InstanceBuilder::new("BallSocketConstraint")
                .with_property("Attachment0", Variant::Ref(a0))
                .with_property("Attachment1", Variant::Ref(a1))
                .with_property("Enabled", Variant::Bool(true)),
        );
        let mut doc = Document::from_play_dom(dom, "garment_death".into());
        crate::skin::rig_changed();

        let fit_torso = Xform { pos: Vec3::new(0.0, 4.0, 0.0), rot: glam::Mat3::IDENTITY };
        let fit_arm = Xform { pos: Vec3::new(-1.5, 4.0, 0.0), rot: glam::Mat3::IDENTITY };
        let fit_leg = Xform { pos: Vec3::new(-0.5, 2.0, 0.0), rot: glam::Mat3::IDENTITY };
        let garment = Garment {
            handle: torso,
            owner: torso,
            base: Arc::new(crate::skin::Base {
                positions: Vec::new(),
                normals: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                skin: roblox_editor_core::mesh::Skin {
                    bones: Vec::new(),
                    corner_bones: Vec::new(),
                    corner_weights: Vec::new(),
                    corner_vertex: Vec::new(),
                    vertex_bones: Vec::new(),
                    vertex_weights: Vec::new(),
                },
                center: Vec3::ZERO,
                extent: Vec3::ONE,
                firsts: Vec::new(),
                corner_unique: Vec::new(),
                facs: None,
                whole: true,
            }),
            key: "test".into(),
            parts: vec![(torso, fit_torso), (arm, fit_arm), (leg, fit_leg)],
        };

        let pal = garment_palette(&doc, &garment).expect("palette");
        // Connected ragdoll arm still deforms to its live offset (+11.5, -3.5, 0).
        assert!((pal[1].pos - Vec3::new(11.5, -3.5, 0.0)).length() < 1e-4, "arm={:?}", pal[1].pos);
        // Detached leg falls back to identity so it never stretches the clothing mesh.
        assert_eq!(pal[2].pos, Vec3::ZERO);

        // Once the BallSocketConstraint is disabled (BreakJointsOnDeath = true), arm also falls back to identity.
        doc.dom.get_by_ref_mut(bs).unwrap().properties.insert(rbx_dom_weak::ustr("Enabled"), Variant::Bool(false));
        crate::skin::rig_changed();
        let pal2 = garment_palette(&doc, &garment).expect("palette2");
        assert_eq!(pal2[1].pos, Vec3::ZERO);
        assert_eq!(pal2[2].pos, Vec3::ZERO);
    }
}
