//! EditableMesh / EditableImage and the Content datatype.
//!
//! The two Editable* objects are unparented DOM instances (as before) whose
//! data lives here, keyed by their Ref, so the renderer can reach it without
//! the Lua state:
//!
//! - an EditableImage is RGBA8 pixels plus a generation that every write
//!   bumps. A `Content` pointing at it resolves (doc.rs `prop`, scene.rs
//!   `content_string`) to `rbxtemp://roblox-editor/editable/img/<n>@<gen>`; the
//!   texture caches (assets.rs, gui.rs) read the pixels straight from here
//!   and re-upload in place when the generation moves on.
//! - an EditableMesh keeps vertices, normals, UVs, colours and faces under
//!   typed ids (`index * 8 + kind`, so the Batch API can tell them apart).
//!   AssetService:CreateMeshPartAsync snapshots it as a binary 2.00 mesh
//!   registered under `rbxtemp://roblox-editor/editable/mesh/<n>@<gen>`, so the
//!   MeshPart goes through the ordinary mesh path (drawing, ray tests,
//!   collision).
//!
//! The `Content` global and the `Content` userdata (Content.none, fromUri,
//! fromAssetId, fromObject; SourceType / Uri / Object) are here too.

use std::sync::{Arc, Mutex};

use glam::{Vec2, Vec3};
use rbx_dom_weak::types::ContentType;
use roblox_editor_core::editable_source::LiveVertices;

use super::*;

// ------------------------------------------------------------------ store

pub struct Image {
    pub n: u64,
    pub w: u32,
    pub h: u32,
    pub px: Arc<Vec<u8>>,
    pub gen: u64,
    /// Instances / properties that showed this image (doc.rs `prop`): marked
    /// changed when its pixels change so parts redraw.
    users: HashSet<(Ref, rbx_dom_weak::Ustr)>,
    /// The renderer writes the pixels into its surface textures by itself
    /// (live_surfaces.rs): the maps that show it are not marked.
    followed: bool,
}

impl Image {
    /// The properties that must be marked changed for the image's new pixels.
    fn marked(&self) -> impl Iterator<Item = (Ref, rbx_dom_weak::Ustr)> + '_ {
        self.users.iter().copied().filter(|(_, prop)| !self.followed || !surface_map(prop))
    }
}

/// Whether `prop` is a map of a part's surface (SurfaceAppearance, Decal, Texture).
fn surface_map(prop: &str) -> bool {
    matches!(
        prop.strip_suffix("Content").unwrap_or(prop),
        "ColorMap" | "NormalMap" | "RoughnessMap" | "MetalnessMap" | "EmissiveMask" | "OcclusionMap"
    )
}

/// The image that an editable image id names.
fn shown_image<'a>(s: &'a mut Store, id: &str) -> Option<&'a mut Image> {
    let n: u64 = id.strip_prefix(roblox_editor_core::editable_source::IMG_PREFIX)?.split('@').next()?.parse().ok()?;
    let r = *s.image_by_n.get(&n)?;
    s.images.get_mut(&r)
}

#[path = "editable_budget.rs"]
pub(crate) mod budget;
use budget::Budget;
#[path = "editable_mesh.rs"]
pub mod em;
#[path = "editable_snapshots.rs"]
mod snapshots;
pub(crate) use snapshots::forget_received;
#[path = "editable_stream.rs"]
mod stream;
pub(crate) use stream::{put_stream, reset_streams, MeshUpdate};
#[cfg(test)]
#[path = "editable_live_tests.rs"]
mod live_tests;
#[path = "editable_project.rs"]
mod project;
#[path = "editable_transfer.rs"]
mod transfer;
pub(crate) use transfer::prepare;
#[path = "editable_cage.rs"]
mod cage;
#[path = "editable_target.rs"]
mod target;
use target::{wrap_image, wrap_inputs, wrap_source};
pub(crate) use target::{wrap_cage, wrap_target};
#[path = "editable_wrap.rs"]
mod wrap;
pub(crate) use wrap::deform;
pub use em::Mesh;

type SharedMesh = Arc<Mutex<Mesh>>;

fn lock<T>(m: &Arc<Mutex<T>>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Store {
    images: HashMap<Ref, Image>,
    meshes: HashMap<Ref, SharedMesh>,
    next: u64,
    /// Image number → its object (renderer lookups by id).
    image_by_n: HashMap<u64, Ref>,
    /// A CaptureService capture → the id of its picture.
    captures: HashMap<Ref, String>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

/// The store as core (document, asset and texture caches) sees it.
struct Source;
static INSTALLED: Source = Source;

impl roblox_editor_core::editable_source::EditableSource for Source {
    fn content_uri(&self, obj: Ref, user: Option<(Ref, &str)>) -> Option<String> {
        content_uri(obj, user)
    }
    fn image_pixels(&self, id: &str) -> Option<(u64, roblox_editor_core::texture::Rgba)> {
        image_pixels(id)
    }
    fn image_generation(&self, id: &str) -> Option<u64> {
        with(|s| shown_image(s, id).map(|img| img.gen))
    }
    fn follow_image(&self, id: &str, followed: bool) {
        with(|s| {
            if let Some(img) = shown_image(s, id) {
                img.followed = followed;
            }
        });
    }
    fn is_live(&self, id: &str) -> bool {
        is_live(id)
    }
    fn live_build(&self, id: &str) -> Option<(Vec<roblox_editor_core::vertex::Vertex>, Vec3, Vec3)> {
        live_build(id)
    }
    fn live_snapshot(&self, id: &str) -> Option<(LiveVertices, Vec3, Vec3)> {
        live_snapshot(id)
    }
    fn live_bounds(&self, id: &str) -> Option<(Vec3, Vec3)> {
        live_bounds(id)
    }
}



fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Store::default))
}

const MESH_PREFIX: &str = "rbxtemp://roblox-editor/editable/";
/// Content ids of engine-made images Roblox shows as ContentSourceType.Opaque.
pub const OPAQUE_PREFIX: &str = "rbxtemp://roblox-editor/opaque/";

/// A Content pointing at the capture `obj` shows the picture `id`.
pub fn show_capture(obj: Ref, id: String) {
    with(|s| s.captures.insert(obj, id));
}

/// The id a Content pointing at `obj` shows as (an EditableImage's current
/// pixels, an EditableMesh's last MeshPart snapshot); `user` (instance,
/// property) is remembered so a later write redraws it.
pub fn content_uri(obj: Ref, user: Option<(Ref, &str)>) -> Option<String> {
    with(|s| {
        if let Some(img) = s.images.get_mut(&obj) {
            if let Some((r, p)) = user {
                img.users.insert((r, rbx_dom_weak::ustr(p)));
            }
            return Some(format!("{}{}@{}", roblox_editor_core::editable_source::IMG_PREFIX, img.n, img.gen));
        }
        if let Some(id) = s.captures.get(&obj) {
            return Some(id.clone());
        }
        let m = lock(s.meshes.get(&obj)?);
        (m.gen > 0).then(|| format!("{MESH_PREFIX}mesh/{}@{}", m.n, m.gen))
    })
}

/// The pixels of an editable image id (any generation: the current ones).
pub fn image_pixels(id: &str) -> Option<(u64, roblox_editor_core::texture::Rgba)> {
    let rest = id.strip_prefix(roblox_editor_core::editable_source::IMG_PREFIX)?;
    let n: u64 = rest.split('@').next()?.parse().ok()?;
    with(|s| {
        let r = *s.image_by_n.get(&n)?;
        let img = s.images.get(&r)?;
        Some((
            img.gen,
            roblox_editor_core::texture::Rgba { width: img.w.max(1), height: img.h.max(1), pixels: (*img.px).clone() },
        ))
    })
}

fn is_editable_image(r: Ref) -> bool {
    with(|s| s.images.contains_key(&r))
}

fn is_editable_mesh(r: Ref) -> bool {
    with(|s| s.meshes.contains_key(&r))
}

/// Serializes an `EditableMesh` to Roblox binary `.mesh` bytes without mutating
/// its snapshot generation or live rendering state.
pub fn serialize_mesh_bytes(r: Ref) -> Result<Vec<u8>, String> {
    let m = with(|s| s.meshes.get(&r).cloned())
        .ok_or_else(|| "EditableMesh expected".to_string())?;
    let m = lock(&m);
    if !m.has_triangles() {
        return Err("EditableMesh has no faces".to_string());
    }
    let (bytes, _, _) = m.to_mesh_bytes();
    Ok(bytes)
}

/// Returns the current RGBA8 pixels of an `EditableImage`.
pub fn image_rgba(r: Ref) -> Result<roblox_editor_core::texture::Rgba, String> {
    with(|s| {
        let img = s.images.get(&r).ok_or_else(|| "EditableImage expected".to_string())?;
        Ok(roblox_editor_core::texture::Rgba {
            width: img.w.max(1),
            height: img.h.max(1),
            pixels: (*img.px).clone(),
        })
    })
}

fn new_image(w: u32, h: u32, px: Vec<u8>) -> Image {
    Image { n: 0, w, h, px: Arc::new(px), gen: 1, users: HashSet::new(), followed: false }
}

// ------------------------------------------------------------------ Content

/// The Content datatype (typeof "Content").
#[derive(Clone, Debug, PartialEq)]
pub struct LContent(pub Content);

impl LContent {
    pub fn variant(&self) -> Variant {
        Variant::Content(self.0.clone())
    }
}

impl UserData for LContent {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "Content");
        f.add_field_method_get("SourceType", |_, this| {
            let v = match this.0.value() {
                ContentType::None => 0,
                // Engine-made images (VideoSampler frames) are Opaque in Roblox.
                ContentType::Uri(u) if u.starts_with(OPAQUE_PREFIX) => 3,
                ContentType::Uri(_) => 1,
                ContentType::Object(_) => 2,
                _ => 3,
            };
            Ok(LEnumItem::from_value("ContentSourceType", v).unwrap_or(LEnumItem {
                enum_type: "ContentSourceType".into(),
                name: ["None", "Uri", "Object", "Opaque"][v as usize].into(),
                value: v,
            }))
        });
        f.add_field_method_get("Uri", |lua, this| match this.0.as_uri() {
            Some(u) if u.starts_with(OPAQUE_PREFIX) => Ok(Value::Nil),
            Some(u) => Ok(Value::String(lua.create_string(u)?)),
            None => Ok(Value::Nil),
        });
        f.add_field_method_get("Object", |lua, this| match this.0.as_object() {
            Some(r) => inst_value(lua, r),
            None => Ok(Value::Nil),
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            // Studio: Content{SourceType=Uri, Uri=rbxassetid://123}.
            Ok(match this.0.value() {
                ContentType::Uri(u) => format!("Content{{SourceType=Uri, Uri={u}}}"),
                ContentType::Object(_) => "Content{SourceType=Object}".to_string(),
                _ => "Content{SourceType=None}".to_string(),
            })
        });
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            Ok(match (opt_ud::<LContent>(&a), opt_ud::<LContent>(&b)) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            })
        });
    }
}

/// A Lua value as a Content (a Content, or a URI string as older code passes).
pub fn content_of(v: &Value) -> Option<Content> {
    match v {
        Value::UserData(_) => opt_ud::<LContent>(v).map(|c| c.0),
        Value::String(s) => Some(Content::from(s.to_str().ok()?.to_string())),
        Value::Nil => Some(Content::none()),
        _ => None,
    }
}

pub fn content_value(lua: &Lua, c: &Content) -> mlua::Result<Value> {
    let ud = lua.create_userdata(LContent(c.clone()))?;
    if let Some(r) = c.as_object() {
        // As for InstanceHandle, keep the target alive while Lua holds the wrapper.
        ud.set_user_value(inst_value(lua, r)?)?;
    }
    Ok(Value::UserData(ud))
}

/// Tells core where the store is: the document and the caches read it
/// through `editable_source`.
pub fn serve() {
    roblox_editor_core::editable_source::install(&INSTALLED);
}

/// Puts the `Content` global in place (over library.luau's string version).
pub fn install(lua: &Lua) -> mlua::Result<()> {
    serve();
    let t = lua.create_table()?;
    t.set("none", LContent(Content::none()))?;
    t.set(
        "fromUri",
        lua.create_function(|_, uri: Value| match uri {
            Value::String(s) => Ok(LContent(Content::from(s.to_str()?.to_string()))),
            v => Err(rt_err(format!("Content.fromUri: string expected, got {}", v.type_name()))),
        })?,
    )?;
    t.set(
        "fromAssetId",
        lua.create_function(|lua, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(rt_err("Invalid number of arguments."));
            }
            let v = &args[0];
            let n = match v {
                Value::Number(n) => Some(*n),
                Value::Integer(n) => Some(*n as f64),
                Value::String(_) => lua.coerce_number(v.clone())?,
                _ => None,
            };
            let Some(n) = n else {
                return Err(crate::cmeta::located(format!(
                    "invalid argument #1 to 'fromAssetId' (number expected, got {})",
                    crate::cmeta::type_name(v)
                )));
            };
            if !n.is_finite() {
                return Err(rt_err("Invalid id. Expected a finite value."));
            }
            const LIMIT: f64 = 9_223_372_036_854_775_808.0;
            let rounded = n.round();
            let id = if rounded > LIMIT || rounded < -LIMIT {
                0
            } else if rounded == LIMIT {
                i64::MIN
            } else {
                rounded as i64
            };
            Ok(LContent(Content::from(format!("rbxassetid://{id}"))))
        })?,
    )?;
    t.set(
        "fromObject",
        lua.create_function(|lua, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(rt_err("Invalid number of arguments."));
            }
            let obj = &args[0];
            if obj.is_nil() {
                return Err(rt_err("Expected Object, got nil."));
            }
            let r = opt_inst(obj)
                .filter(|r| is_editable_image(*r) || is_editable_mesh(*r))
                .ok_or_else(|| {
                    crate::cmeta::located(format!(
                        "invalid argument #1 to 'fromObject' (Object expected, got {})",
                        crate::cmeta::type_name(obj)
                    ))
                })?;
            content_value(lua, &Content::from_referent(r))
        })?,
    )?;
    lua.globals().set("Content", t)?;
    Ok(())
}

// ------------------------------------------------------------------ methods

pub const METHODS: &[(&str, &str)] = &[
    ("CreateEditableMesh", "AssetService"),
    ("CreateEditableImage", "AssetService"),
    ("CreateEditableMeshAsync", "AssetService"),
    ("CreateEditableImageAsync", "AssetService"),
    ("CreateSurfaceAppearanceAsync", "AssetService"),
    // EditableImage
    ("Destroy", "EditableImage"),
    ("ReadPixelsBuffer", "EditableImage"),
    ("WritePixelsBuffer", "EditableImage"),
    ("DrawRectangle", "EditableImage"),
    ("DrawCircle", "EditableImage"),
    ("DrawLine", "EditableImage"),
    ("DrawTriangle", "EditableImage"),
    ("DrawImage", "EditableImage"),
    ("DrawImageTransformed", "EditableImage"),
    ("DrawImageProjected", "EditableImage"),
    ("SampleImageProjected", "EditableImage"),
    // EditableMesh (editable_mesh.rs, same list as em::METHODS)
    ("Destroy", "EditableMesh"),
    ("AddVertex", "EditableMesh"),
    ("AddNormal", "EditableMesh"),
    ("AddUV", "EditableMesh"),
    ("AddColor", "EditableMesh"),
    ("AddTriangle", "EditableMesh"),
    ("AddFace", "EditableMesh"),
    ("AddBone", "EditableMesh"),
    ("RemoveFace", "EditableMesh"),
    ("RemoveUnused", "EditableMesh"),
    ("RemoveBone", "EditableMesh"),
    ("Clear", "EditableMesh"),
    ("GetVertices", "EditableMesh"),
    ("GetFaces", "EditableMesh"),
    ("GetNormals", "EditableMesh"),
    ("GetUVs", "EditableMesh"),
    ("GetColors", "EditableMesh"),
    ("GetBones", "EditableMesh"),
    ("GetPosition", "EditableMesh"),
    ("SetPosition", "EditableMesh"),
    ("GetNormal", "EditableMesh"),
    ("SetNormal", "EditableMesh"),
    ("ResetNormal", "EditableMesh"),
    ("GetUV", "EditableMesh"),
    ("SetUV", "EditableMesh"),
    ("GetColor", "EditableMesh"),
    ("SetColor", "EditableMesh"),
    ("GetColorAlpha", "EditableMesh"),
    ("SetColorAlpha", "EditableMesh"),
    ("GetFaceVertices", "EditableMesh"),
    ("SetFaceVertices", "EditableMesh"),
    ("GetFaceNormals", "EditableMesh"),
    ("SetFaceNormals", "EditableMesh"),
    ("GetFaceUVs", "EditableMesh"),
    ("SetFaceUVs", "EditableMesh"),
    ("GetFaceColors", "EditableMesh"),
    ("SetFaceColors", "EditableMesh"),
    ("GetVertexFaces", "EditableMesh"),
    ("GetAdjacentVertices", "EditableMesh"),
    ("GetAdjacentFaces", "EditableMesh"),
    ("GetCenter", "EditableMesh"),
    ("GetSize", "EditableMesh"),
    ("RaycastLocal", "EditableMesh"),
    ("FindClosestVertex", "EditableMesh"),
    ("FindVerticesWithinSphere", "EditableMesh"),
    ("FindClosestPointOnSurface", "EditableMesh"),
    ("BatchAdd", "EditableMesh"),
    ("BatchSetValues", "EditableMesh"),
    ("BatchGetValues", "EditableMesh"),
    ("BatchRemove", "EditableMesh"),
    ("BatchGetFaceAttributes", "EditableMesh"),
    ("BatchGetVertexAttributes", "EditableMesh"),
    ("BatchGetVertexFaceAttributes", "EditableMesh"),
    ("BatchSetFaceAttributes", "EditableMesh"),
    ("BatchSetVertexFaceAttributes", "EditableMesh"),
    ("GetBoneByName", "EditableMesh"),
    ("GetBoneCFrame", "EditableMesh"),
    ("GetBoneIsVirtual", "EditableMesh"),
    ("GetBoneName", "EditableMesh"),
    ("GetBoneParent", "EditableMesh"),
    ("SetBoneCFrame", "EditableMesh"),
    ("SetBoneIsVirtual", "EditableMesh"),
    ("SetBoneName", "EditableMesh"),
    ("SetBoneParent", "EditableMesh"),
    ("GetVertexBones", "EditableMesh"),
    ("GetVertexBoneWeights", "EditableMesh"),
    ("SetVertexBones", "EditableMesh"),
    ("SetVertexBoneWeights", "EditableMesh"),
    ("GetFacesWithAttribute", "EditableMesh"),
    ("GetFacesWithColor", "EditableMesh"),
    ("GetFacesWithNormal", "EditableMesh"),
    ("GetFacesWithUV", "EditableMesh"),
    ("GetVerticesWithAttribute", "EditableMesh"),
    ("GetVerticesWithColor", "EditableMesh"),
    ("GetVerticesWithNormal", "EditableMesh"),
    ("GetVerticesWithUV", "EditableMesh"),
    ("GetVertexNormals", "EditableMesh"),
    ("GetVertexUVs", "EditableMesh"),
    ("GetVertexColors", "EditableMesh"),
    ("GetVertexFaceNormal", "EditableMesh"),
    ("GetVertexFaceUV", "EditableMesh"),
    ("GetVertexFaceColor", "EditableMesh"),
    ("SetVertexFaceNormal", "EditableMesh"),
    ("SetVertexFaceUV", "EditableMesh"),
    ("SetVertexFaceColor", "EditableMesh"),
    ("IdDebugString", "EditableMesh"),
    ("MergeVertices", "EditableMesh"),
    ("Triangulate", "EditableMesh"),
    ("GetFacsPose", "EditableMesh"),
    ("GetFacsPoses", "EditableMesh"),
    ("GetFacsCorrectivePose", "EditableMesh"),
    ("GetFacsCorrectivePoses", "EditableMesh"),
    ("SetFacsPose", "EditableMesh"),
    ("SetFacsBonePose", "EditableMesh"),
    ("SetFacsCorrectivePose", "EditableMesh"),
];

fn names() -> &'static HashSet<&'static str> {
    static N: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    N.get_or_init(|| METHODS.iter().map(|(m, _)| *m).collect())
}

/// EditableImage.Size / EditableMesh.FixedSize.
pub fn prop_get(lua: &Lua, r: Ref, class: &str, key: &str) -> mlua::Result<Option<Value>> {
    match (class, key) {
        ("EditableImage", "Size") => {
            let s = with(|s| s.images.get(&r).map(|i| (i.w, i.h)));
            Ok(s.map(|(w, h)| LVector2(Vec2::new(w as f32, h as f32))).map(|v| lua.create_userdata(v)).transpose()?.map(Value::UserData))
        }
        ("EditableMesh", "FixedSize") => {
            // Any EditableMesh (one not made through AssetService reads false).
            Ok(Some(Value::Boolean(with(|s| s.meshes.get(&r).map(|m| lock(m).fixed)).unwrap_or(false))))
        }
        _ => Ok(None),
    }
}

fn one(v: Value) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_iter([v]))
}

fn none() -> mlua::Result<MultiValue> {
    Ok(MultiValue::new())
}


fn v2(v: &Value) -> Option<Vec2> {
    opt_ud::<LVector2>(v).map(|v| v.0)
}

fn field(v: &Value, key: &str) -> Value {
    match v {
        Value::Table(t) => t.get::<Value>(key).unwrap_or(Value::Nil),
        _ => Value::Nil,
    }
}

fn enum_val(v: &Value) -> Option<u32> {
    opt_ud::<LEnumItem>(v).map(|e| e.value)
}





/// The image's users marked changed (they redraw with the new pixels).
fn touched(lua: &Lua, r: Ref) -> mlua::Result<()> {
    let users: Vec<(Ref, rbx_dom_weak::Ustr)> = with(|s| {
        s.images.get_mut(&r).map(|i| {
            i.gen += 1;
            i.marked().collect()
        })
    })
    .unwrap_or_default();
    if users.is_empty() {
        return Ok(());
    }
    let mut w = world(lua)?;
    let d = w.dm();
    for (u, p) in users {
        if d.exists(u) {
            d.mark_prop(u, p);
        }
    }
    Ok(())
}

/// The editable-object and AssetService calls; None when `name` isn't one.
pub fn call(lua: &Lua, name: &str, this: Ref, args: &MultiValue) -> Option<mlua::Result<MultiValue>> {
    if !names().contains(name) {
        return None;
    }
    // (an EditableMesh is known by its entry: no class lookup per call)
    if with(|s| s.meshes.contains_key(&this)) {
        return Some(mesh_call(lua, name, this, args));
    }
    let class = world(lua).ok()?.d().class_of(this)?;
    match class.as_str() {
        "AssetService" => Some(asset_call(lua, name, args)),
        "EditableImage" => Some(image_call(lua, name, this, args)),
        "EditableMesh" => Some(mesh_call(lua, name, this, args)),
        _ => None,
    }
}

fn new_object(lua: &Lua, class: &str) -> mlua::Result<Ref> {
    let r = ext::create_any(lua, class)?;
    if let Some(i) = world(lua)?.dm().dom.get_by_ref_mut(r) {
        i.name = class.to_string();
    }
    Ok(r)
}

fn add_image(lua: &Lua, img: Image, bytes: u64) -> mlua::Result<Value> {
    let r = new_object(lua, "EditableImage")?;
    world(lua)?.editable_budget.register(r, bytes);
    with(|s| {
        s.next += 1;
        let n = s.next;
        s.image_by_n.insert(n, r);
        s.images.insert(r, Image { n, ..img });
    });
    inst_value(lua, r)
}

/// Pixels shown by something other than an EditableImage (a playing
/// video's current frame, media domain), stored under `key` with a new
/// generation per call so the texture caches re-upload; returns its id.
pub fn external_image(key: Ref, w: u32, h: u32, px: Vec<u8>) -> String {
    with(|s| {
        if let Some(img) = s.images.get_mut(&key) {
            img.w = w;
            img.h = h;
            img.px = Arc::new(px);
            img.gen += 1;
        } else {
            s.next += 1;
            let n = s.next;
            s.image_by_n.insert(n, key);
            s.images.insert(key, Image { n, ..new_image(w, h, px) });
        }
        let img = &s.images[&key];
        format!("{}{}@{}", roblox_editor_core::editable_source::IMG_PREFIX, img.n, img.gen)
    })
}

/// Forgets an [`external_image`].
pub fn drop_external_image(key: Ref) {
    with(|s| {
        if let Some(img) = s.images.remove(&key) {
            s.image_by_n.remove(&img.n);
        }
    })
}

fn add_mesh(lua: &Lua, m: Mesh, bytes: u64) -> mlua::Result<Value> {
    let r = new_object(lua, "EditableMesh")?;
    world(lua)?.editable_budget.register(r, bytes);
    with(|s| {
        s.next += 1;
        let n = s.next;
        let mut m = m;
        m.n = n;
        m.gen = 0;
        s.meshes.insert(r, Arc::new(Mutex::new(m)));
    });
    inst_value(lua, r)
}

fn cast_type_name(v: &Value) -> &'static str {
    match v {
        Value::Nil => "nil",
        Value::Boolean(_) => "bool",
        Value::Integer(_) | Value::Number(_) => "double",
        Value::String(_) => "string",
        Value::Table(t) => {
            if t.raw_len() > 0 || t.clone().pairs::<Value, Value>().next().is_none() {
                "Array"
            } else {
                "Dictionary"
            }
        }
        Value::UserData(u) => {
            if u.borrow::<LInst>().is_ok() {
                "Instance"
            } else if u.borrow::<LContent>().is_ok() {
                "Content"
            } else if u.borrow::<LVector2>().is_ok() {
                "Vector2"
            } else if u.borrow::<LVector3>().is_ok() {
                "Vector3"
            } else {
                "value"
            }
        }
        _ => "value",
    }
}

fn content_arg(args: &MultiValue, i: usize, _what: &str) -> mlua::Result<Content> {
    let v = arg(args, i);
    if v.is_nil() {
        return Err(rt_err(format!("Argument {i} missing or nil")));
    }
    content_of(&v).ok_or_else(|| rt_err(format!("Unable to cast {} to Content", cast_type_name(&v))))
}

fn creation_option(args: &MultiValue, name: &str, key: &str) -> mlua::Result<Value> {
    let opt = arg(args, if name.ends_with("Async") { 2 } else { 1 });
    if opt.is_nil() {
        return Ok(Value::Nil);
    }
    let Value::Table(t) = opt else {
        return Err(rt_err(format!("Unable to cast {} to Dictionary", cast_type_name(&opt))));
    };
    let value = t.raw_get::<Value>(key)?;
    if !value.is_nil() {
        let expected = match key {
            "Size" if v2(&value).is_none() => "Vector2",
            "FixedSize" if !matches!(value, Value::Boolean(_)) => "bool",
            _ => return Ok(value),
        };
        return Err(rt_err(format!("AssetService:{name}: {key} Val should be a {expected}")));
    }
    Ok(value)
}

fn asset_call(lua: &Lua, name: &str, args: &MultiValue) -> mlua::Result<MultiValue> {
    match name {
        "CreateEditableMesh" => {
            // Studio validates FixedSize but empty meshes are always resizable.
            creation_option(args, name, "FixedSize")?;
            let Some(bytes) = Budget::admit(lua, name, false, |rates| rates.resizable)? else { return one(Value::Nil) };
            one(add_mesh(lua, Mesh::default(), bytes)?)
        }
        "CreateEditableImage" => {
            let size = v2(&creation_option(args, name, "Size")?).unwrap_or(Vec2::splat(512.0));
            let (w, h) = (size.x as u32, size.y as u32);
            if w == 0 || h == 0 {
                return Err(rt_err("AssetService:CreateEditableImage expects size.X and size.Y to be positive"));
            }
            let max = if world(lua)?.mode == RunMode::Edit { mech::EDITABLE_IMAGE_EDIT_MAX } else { mech::EDITABLE_IMAGE_MAX };
            if w > max || h > max {
                return Err(rt_err(format!("AssetService:CreateEditableImage expects size.X and size.Y to be less than {max}")));
            }
            let len = w * h * 4;
            let Some(bytes) = Budget::admit(lua, name, false, |_| len as u64)? else { return one(Value::Nil) };
            one(add_image(lua, new_image(w, h, vec![0; len as usize]), bytes)?)
        }
        "CreateEditableMeshAsync" => {
            let c = content_arg(args, 1, name)?;
            let fixed = creation_option(args, name, "FixedSize")? != Value::Boolean(false);
            let (m, bytes) = match c.value() {
                ContentType::Object(r) => {
                    let source = with(|s| s.meshes.get(r).cloned())
                        .ok_or_else(|| rt_err("CreateEditableMeshAsync: the object is not an EditableMesh"))?;
                    let source = lock(&source);
                    let Some(bytes) = Budget::admit(lua, name, true, |rates| rates.mesh_cost(&source, fixed))? else { return one(Value::Nil) };
                    (source.copy_asset(fixed), bytes)
                }
                ContentType::Uri(u) if !u.is_empty() => {
                    let mut m = mesh_from_uri(u).map_err(|_| rt_err(format!("Failed to load mesh {u}")))?;
                    let Some(bytes) = Budget::admit(lua, name, false, |rates| rates.mesh_cost(&m, fixed))? else { return one(Value::Nil) };
                    m.fixed = fixed;
                    m.fixed_in_edit = false;
                    (m, bytes)
                }
                _ => return Err(rt_err("Failed to load mesh ")),
            };
            one(add_mesh(lua, m, bytes)?)
        }
        "CreateEditableImageAsync" => {
            let c = content_arg(args, 1, name)?;
            creation_option(args, name, "Size")?;
            let img = match c.value() {
                ContentType::Object(r) => with(|s| s.images.get(r).map(|i| Image {
                    n: 0, w: i.w, h: i.h, px: Arc::clone(&i.px), gen: 1, users: HashSet::new(), followed: false,
                })).ok_or_else(|| rt_err("CreateEditableImageAsync: the object is not an EditableImage"))?,
                ContentType::Uri(u) => {
                    let bytes = roblox_editor_core::assets::script_content_blocking(u).map_err(|e| rt_err(format!("CreateEditableImageAsync: {e}")))?;
                    let d = roblox_editor_core::texture::decode(&bytes).map_err(|e| rt_err(format!("CreateEditableImageAsync: {e}")))?;
                    new_image(d.width, d.height, d.pixels)
                }
                _ => return Err(rt_err("CreateEditableImageAsync: empty Content")),
            };
            let Some(bytes) = Budget::admit(lua, name, c.as_object().is_some(), |_| img.px.len() as u64)? else { return one(Value::Nil) };
            one(add_image(lua, img, bytes)?)
        }
        "CreateSurfaceAppearanceAsync" => {
            let maps = arg(args, 1);
            let r = ext::create_any(lua, "SurfaceAppearance")?;
            for key in ["ColorMap", "NormalMap", "RoughnessMap", "MetalnessMap", "EmissiveMask"] {
                if let Some(c) = content_of(&field(&maps, key)).filter(|c| !matches!(c.value(), ContentType::None)) {
                    store_prop(lua, r, &format!("{key}Content"), Variant::Content(c))?;
                }
            }
            one(inst_value(lua, r)?)
        }
        _ => none(),
    }
}

// ------------------------------------------------------------------ images

/// Channel / opacity quantization matching Roblox's EditableImage draw methods
/// (adapted from `roblox-engine-emulator` `src/lua/services.luau`).
fn draw_channel(val: f64) -> f32 {
    let scaled = val * 256.0;
    let trunc = if scaled < 0.0 { scaled.ceil() } else { scaled.floor() } as i64;
    let clamped = trunc.min(255).rem_euclid(256) as u8;
    f32::from(clamped) / 255.0
}

fn rgba_of(color: &Value, transparency: &Value) -> [f32; 4] {
    let c = opt_ud::<LColor3>(color).map(|c| c.0).unwrap_or([1.0; 3]);
    let tr = num(transparency).unwrap_or(0.0);
    [
        draw_channel(f64::from(c[0])),
        draw_channel(f64::from(c[1])),
        draw_channel(f64::from(c[2])),
        draw_channel(1.0 - tr),
    ]
}

/// How a drawing call combines its pixels with the canvas: an
/// ImageCombineType and an ImageAlphaType (LockCanvasAlpha 2 keeps the
/// canvas alpha, LockCanvasColor 3 its colour).
#[derive(Clone, Copy)]
struct Paint {
    mode: u32,
    lock: u32,
}

impl Paint {
    fn of(combine: &Value, alpha: &Value) -> Self {
        Self { mode: enum_arg("ImageCombineType", combine), lock: enum_arg("ImageAlphaType", alpha) }
    }

    fn put(self, dst: &mut [u8], src: [f32; 4], solid: bool, coverage: f32) {
        let before = [dst[0], dst[1], dst[2], dst[3]];
        blend_ex(dst, src, self.mode, solid, coverage);
        match self.lock {
            2 => dst[3] = before[3],
            3 => dst[..3].copy_from_slice(&before[..3]),
            _ => {}
        }
    }
}

/// One channel of the modes from Darken (8) to Difference (14), as the
/// ImageCombineType reference words them. SoftLight's curve is the W3C
/// compositing one (an estimate: Roblox names no formula).
fn combine_channel(mode: u32, s: f32, d: f32) -> f32 {
    let screen = |a: f32, b: f32| 1.0 - (1.0 - a) * (1.0 - b);
    let hard = |by: f32, a: f32, b: f32| if by < 0.5 { 2.0 * a * b } else { screen(a, 2.0 * b - 1.0) };
    match mode {
        8 => s.min(d),
        9 => s.max(d),
        10 => screen(s, d),
        11 => hard(d, s, d),
        12 if s < 0.5 => d - (1.0 - 2.0 * s) * d * (1.0 - d),
        12 => {
            let curve = if d <= 0.25 { ((16.0 * d - 12.0) * d + 4.0) * d } else { d.sqrt() };
            d + (2.0 * s - 1.0) * (curve - d)
        }
        13 => hard(s, d, s),
        _ => (s - d).abs(),
    }
}

/// ImageCombineType: BlendSourceOver 1 (default), Overwrite 2, Add 3,
/// Multiply 4, AlphaBlend 5, NormalMapBlend 6, Subtract 7, Darken 8 to
/// Difference 14 (`combine_channel`).
/// Adapted from `roblox-engine-emulator` `src/images.rs::combine`.
fn blend_ex(dst: &mut [u8], src: [f32; 4], mode: u32, solid: bool, coverage: f32) {
    let byte = |x: f32| (x * 255.0).clamp(0.0, 255.0) as u8;
    let unit = |b: u8| f32::from(b) / 255.0;
    if coverage < 1.0 {
        if mode == 2 || mode >= 8 {
            // (A soft edge fades to the canvas, alpha too.)
            let mut full = [dst[0], dst[1], dst[2], dst[3]];
            blend_ex(&mut full, src, mode, solid, 1.0);
            let full = if mode == 2 { src } else { full.map(unit) };
            let out = [0, 1, 2, 3].map(|i| byte(unit(dst[i]) + (full[i] - unit(dst[i])) * coverage));
            dst[0..4].copy_from_slice(&out);
            return;
        }
        blend_ex(dst, [src[0], src[1], src[2], src[3] * coverage], mode, solid, 1.0);
        return;
    }
    let d = [unit(dst[0]), unit(dst[1]), unit(dst[2]), unit(dst[3])];
    let (sa, da) = (src[3], d[3]);
    let src_bytes = || [
        (src[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (src[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (src[2] * 255.0).round().clamp(0.0, 255.0) as u8,
        (src[3] * 255.0).round().clamp(0.0, 255.0) as u8,
    ];
    let out: [u8; 4] = match mode {
        2 => src_bytes(), // Overwrite
        5 => {
            let inv = 1.0 - sa;
            [0, 1, 2, 3].map(|i| byte(d[i].mul_add(inv, src[i] * sa)))
        }
        6 => {
            let inv = 1.0 - sa;
            let n = Vec3::from_array([0, 1, 2].map(|i| d[i].mul_add(inv, src[i] * sa) * 2.0 - 1.0)).normalize_or_zero();
            let c = |x: f32| ((x * 0.5 + 0.5) * 255.0).round() as u8;
            [c(n.x), c(n.y), c(n.z), byte(d[3].mul_add(inv, src[3] * sa))]
        }
        8..=14 => {
            let c = |i: usize| ((d[i] + (combine_channel(mode, src[i], d[i]) - d[i]) * sa) * 255.0).round() as u8;
            [c(0), c(1), c(2), (combine_channel(mode, sa, da) * 255.0).round() as u8]
        }
        3 | 7 => {
            let s = src_bytes();
            let sign: i32 = if mode == 3 { 1 } else { -1 };
            let c = |i: usize| (i32::from(dst[i]) + sign * (i32::from(s[i]) * i32::from(s[3]) / 255)).clamp(0, 255) as u8;
            [c(0), c(1), c(2), (i32::from(dst[3]) + sign * i32::from(s[3])).clamp(0, 255) as u8]
        }
        4 => {
            let s = src_bytes();
            [0, 1, 2, 3].map(|i| ((u32::from(s[i]) * u32::from(dst[i]) + 254) / 255) as u8)
        }
        _ => {
            let inv = 1.0 - sa;
            let oa = da.mul_add(inv, sa);
            if oa <= 0.0 {
                let kept = if solid { src_bytes() } else { [dst[0], dst[1], dst[2], dst[3]] };
                [kept[0], kept[1], kept[2], 0]
            } else {
                let c = |i: usize| byte((d[i] * da).mul_add(inv, src[i] * sa) / oa);
                [c(0), c(1), c(2), byte(oa)]
            }
        }
    };
    dst[0..4].copy_from_slice(&out);
}

fn edit_pixels<R>(r: Ref, f: impl FnOnce(u32, u32, &mut Vec<u8>) -> R) -> mlua::Result<R> {
    with(|s| {
        let img = s.images.get_mut(&r).ok_or_else(|| rt_err("the EditableImage was destroyed"))?;
        let (w, h) = (img.w, img.h);
        Ok(f(w, h, Arc::make_mut(&mut img.px)))
    })
}

/// An enum argument's value: an item, its name or its number; 1 (the
/// default of both enums) otherwise.
fn enum_arg(enum_type: &str, v: &Value) -> u32 {
    if let Some(val) = enum_val(v) {
        return val;
    }
    if let Value::String(s) = v {
        if let Some(e) = s.to_str().ok().and_then(|name| LEnumItem::from_name(enum_type, &name)) {
            return e.value;
        }
    }
    num(v).map_or(1, |n| n as u32)
}

fn enum_item_name(enum_type: &str, v: &Value) -> Option<String> {
    if let Some(e) = opt_ud::<LEnumItem>(v) {
        if e.enum_type == enum_type {
            return Some(e.name.clone());
        }
    } else if let Value::String(s) = v {
        if let Ok(st) = s.to_str() {
            return Some(st.to_string());
        }
    } else if let Some(n) = num(v) {
        if let Some(e) = LEnumItem::from_value(enum_type, n as u32) {
            return Some(e.name);
        }
    }
    None
}

fn is_aa_soft(v: &Value) -> bool {
    !matches!(enum_item_name("AntiAliasing", v).as_deref(), Some("Disabled"))
}
fn image_call(lua: &Lua, name: &str, this: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    match name {
        "Destroy" => {
            world(lua)?.editable_budget.release(this);
            // Destroyed EditableImage shrinks to 1x1 transparent pixel in Roblox.
            with(|s| {
                if let Some(i) = s.images.get_mut(&this) {
                    i.w = 1;
                    i.h = 1;
                    i.px = Arc::new(vec![0, 0, 0, 0]);
                    i.users.clear();
                    i.gen += 1;
                }
            });
            none()
        }
        "ReadPixelsBuffer" => {
            if args.len() != 3 {
                return Err(rt_err("EditableImage:ReadPixelsBuffer expects 2 arguments"));
            }
            let ty_of = |v: &Value| match v { Value::Integer(_) => "number", _ => v.type_name() };
            let a1 = arg(args, 1);
            let pos = v2(&a1).ok_or_else(|| {
                rt_err(format!("invalid argument #2 to 'ReadPixelsBuffer' (Vector2 expected, got {})", ty_of(&a1)))
            })?;
            let a2 = arg(args, 2);
            let size = v2(&a2).ok_or_else(|| {
                rt_err(format!("invalid argument #3 to 'ReadPixelsBuffer' (Vector2 expected, got {})", ty_of(&a2)))
            })?;
            let out = with(|s| {
                let img = s.images.get(&this).ok_or_else(|| rt_err("the EditableImage was destroyed"))?;
                let (x0, y0, w, h) = (pos.x.floor() as i64, pos.y.floor() as i64, size.x.floor() as i64, size.y.floor() as i64);
                if pos.x < 0.0 || pos.y < 0.0 || pos.x + size.x > img.w as f32 || pos.y + size.y > img.h as f32 || w < 0 || h < 0 {
                    return Err(rt_err("EditableImage:ReadPixelsBuffer expects position + size to be within EditableImage bounds"));
                }
                let mut out = Vec::with_capacity((w * h * 4) as usize);
                for y in y0..y0 + h {
                    let o = ((y * img.w as i64 + x0) * 4) as usize;
                    out.extend_from_slice(&img.px[o..o + (w * 4) as usize]);
                }
                Ok(out)
            })?;
            one(Value::Buffer(lua.create_buffer(out)?))
        }
        "WritePixelsBuffer" => {
            if args.len() != 4 {
                return Err(rt_err("EditableImage:WritePixelsBuffer expects 3 arguments"));
            }
            let ty_of = |v: &Value| match v { Value::Integer(_) => "number", _ => v.type_name() };
            let a1 = arg(args, 1);
            let pos = v2(&a1).ok_or_else(|| {
                rt_err(format!("invalid argument #2 to 'WritePixelsBuffer' (Vector2 expected, got {})", ty_of(&a1)))
            })?;
            let a2 = arg(args, 2);
            let size = v2(&a2).ok_or_else(|| {
                rt_err(format!("invalid argument #3 to 'WritePixelsBuffer' (Vector2 expected, got {})", ty_of(&a2)))
            })?;
            let a3 = arg(args, 3);
            let Value::Buffer(b) = a3 else {
                return Err(rt_err(format!(
                    "invalid argument #4 to 'WritePixelsBuffer' (buffer expected, got {})",
                    ty_of(&a3)
                )));
            };
            let data = b.to_vec();
            edit_pixels(this, |iw, ih, px| {
                let (x0, y0, w, h) = (pos.x.floor() as i64, pos.y.floor() as i64, size.x.floor() as i64, size.y.floor() as i64);
                if data.len() != (w.max(0) * h.max(0) * 4) as usize {
                    return Err(rt_err("EditableImage:WritePixelsBuffer expects buffer length to equal size.X * size.Y * 4 bytes"));
                }
                if pos.x < 0.0 || pos.y < 0.0 || pos.x + size.x > iw as f32 || pos.y + size.y > ih as f32 || w < 0 || h < 0 {
                    return Err(rt_err("EditableImage:WritePixelsBuffer expects position + size to be within EditableImage bounds"));
                }
                for y in 0..h {
                    let o = (((y0 + y) * iw as i64 + x0) * 4) as usize;
                    let s = (y * w * 4) as usize;
                    px[o..o + (w * 4) as usize].copy_from_slice(&data[s..s + (w * 4) as usize]);
                }
                Ok(())
            })??;
            touched(lua, this)?;
            none()
        }
        "DrawRectangle" => {
            let pos = v2(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let size = v2(&arg(args, 2)).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            let a5 = arg(args, 5);
            if a5.is_nil() {
                return Err(rt_err("Argument 5 missing or nil"));
            }
            let src = rgba_of(&arg(args, 3), &arg(args, 4));
            let paint = Paint::of(&a5, &arg(args, 6));
            edit_pixels(this, |w, h, px| {
                let rx = pos.x.floor() as i64;
                let ry = pos.y.floor() as i64;
                let rw = size.x.floor() as i64;
                let rh = size.y.floor() as i64;
                let x0 = rx.max(0);
                let y0 = ry.max(0);
                let x1 = (rx + rw).min(w as i64);
                let y1 = (ry + rh).min(h as i64);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let o = ((y * w as i64 + x) * 4) as usize;
                        paint.put(&mut px[o..o + 4], src, true, 1.0);
                    }
                }
            })?;
            touched(lua, this)?;
            none()
        }
        "DrawCircle" => {
            // Adapted from `roblox-engine-emulator` `src/lua/services.luau` DrawCircle.
            let c = v2(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let rad_f = num(&arg(args, 2)).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            let a5 = arg(args, 5);
            if a5.is_nil() {
                return Err(rt_err("Argument 5 missing or nil"));
            }
            let radius = (rad_f + 0.5).floor() as i64;
            if radius <= 0 {
                return Err(rt_err("EditableImage:DrawCircle expects radius must be > 0"));
            }
            let src = rgba_of(&arg(args, 3), &arg(args, 4));
            let paint = Paint::of(&a5, &arg(args, 7));
            let soft = is_aa_soft(&arg(args, 6));
            edit_pixels(this, |w, h, px| {
                let cx = c.x.floor() as i64;
                let cy = c.y.floor() as i64;
                let r2 = (radius * radius) as f64;
                let rf = radius as f64;
                for y in (cy - radius)..=(cy + radius) {
                    if y < 0 || y >= h as i64 {
                        continue;
                    }
                    for x in (cx - radius)..=(cx + radius) {
                        if x < 0 || x >= w as i64 {
                            continue;
                        }
                        let dx = (x - cx) as f64;
                        let dy = (y - cy) as f64;
                        let d2 = dx * dx + dy * dy;
                        let cov = if soft {
                            let t = (rf - d2.sqrt()).clamp(0.0, 1.0);
                            (t * t * (3.0 - 2.0 * t)) as f32
                        } else if d2 <= r2 {
                            1.0
                        } else {
                            0.0
                        };
                        if cov > 0.0 {
                            let o = ((y * w as i64 + x) * 4) as usize;
                            paint.put(&mut px[o..o + 4], src, true, cov);
                        }
                    }
                }
            })?;
            touched(lua, this)?;
            none()
        }
        "DrawLine" => {
            // Adapted from `roblox-engine-emulator` `src/lua/services.luau` DrawLine (Xiaolin Wu in f32).
            let p1 = v2(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let p2 = v2(&arg(args, 2)).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            let a5 = arg(args, 5);
            if a5.is_nil() {
                return Err(rt_err("Argument 5 missing or nil"));
            }
            if p1.x < 0.0 || p1.y < 0.0 {
                return Err(rt_err("EditableImage:DrawLine expects p1 to be greater than or equal to 0, 0"));
            }
            if p2.x < 0.0 || p2.y < 0.0 {
                return Err(rt_err("EditableImage:DrawLine expects p2 to be greater than or equal to 0, 0"));
            }
            let src = rgba_of(&arg(args, 3), &arg(args, 4));
            let paint = Paint::of(&a5, &arg(args, 7));
            let soft = is_aa_soft(&arg(args, 6));
            edit_pixels(this, |w, h, px| {
                let mut x0 = p1.x.floor() as i64;
                let mut y0 = p1.y.floor() as i64;
                let mut x1 = p2.x.floor() as i64;
                let mut y1 = p2.y.floor() as i64;
                let steep = (y1 - y0).abs() > (x1 - x0).abs();
                if steep {
                    std::mem::swap(&mut x0, &mut y0);
                    std::mem::swap(&mut x1, &mut y1);
                }
                if x0 > x1 {
                    std::mem::swap(&mut x0, &mut x1);
                    std::mem::swap(&mut y0, &mut y1);
                }
                let grad: f32 = if x1 == x0 {
                    1.0
                } else {
                    (y1 - y0) as f32 / (x1 - x0) as f32
                };
                let mut put = |x: i64, y: i64, cov: f32| {
                    let (px_x, px_y) = if steep { (y, x) } else { (x, y) };
                    if cov > 0.0 && px_x >= 0 && px_y >= 0 && px_x < w as i64 && px_y < h as i64 {
                        let o = ((px_y * w as i64 + px_x) * 4) as usize;
                        paint.put(&mut px[o..o + 4], src, true, cov);
                    }
                };
                if !soft {
                    for x in x0..=x1 {
                        let y = (y0 as f32 + grad * (x - x0) as f32 + 0.5).floor() as i64;
                        put(x, y, 1.0);
                    }
                } else {
                    put(x0, y0, 0.5);
                    put(x1, y1, 0.5);
                    let mut y: f32 = y0 as f32 + grad;
                    for x in (x0 + 1)..x1 {
                        let row = y.floor() as i64;
                        let frac = y - row as f32;
                        put(x, row, 1.0 - frac);
                        put(x, row + 1, frac);
                        y += grad;
                    }
                }
            })?;
            touched(lua, this)?;
            none()
        }
        "DrawTriangle" => {
            let a = v2(&arg(args, 1)).unwrap_or(Vec2::ZERO);
            let b = v2(&arg(args, 2)).unwrap_or(Vec2::ZERO);
            let c = v2(&arg(args, 3)).unwrap_or(Vec2::ZERO);
            let src = rgba_of(&arg(args, 4), &arg(args, 5));
            let paint = Paint::of(&arg(args, 6), &Value::Nil);
            edit_pixels(this, |w, h, px| {
                let lo = a.min(b).min(c).floor().max(Vec2::ZERO);
                let hi = a.max(b).max(c).ceil().min(Vec2::new(w as f32, h as f32));
                let edge = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
                let area = edge(a, b, c);
                if area.abs() < 1e-6 {
                    return;
                }
                for y in lo.y as i64..hi.y as i64 {
                    for x in lo.x as i64..hi.x as i64 {
                        let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                        let (e0, e1, e2) = (edge(a, b, p), edge(b, c, p), edge(c, a, p));
                        if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                            let o = ((y * w as i64 + x) * 4) as usize;
                            paint.put(&mut px[o..o + 4], src, false, 1.0);
                        }
                    }
                }
            })?;
            touched(lua, this)?;
            none()
        }
        "DrawImageProjected" => project::draw_projected(lua, this, args),
        "SampleImageProjected" => project::sample_projected(lua, this, args),
        "DrawImage" | "DrawImageTransformed" => {
            // DrawImage(position, image, combineType, alphaBlendType);
            // DrawImageTransformed(position, scale, rotation, image, options).
            let (pos, scale, rot, img_v, paint, pivot, pixelated) = if name == "DrawImage" {
                let a3 = arg(args, 3);
                if a3.is_nil() {
                    return Err(rt_err("Argument 3 missing or nil"));
                }
                let img_arg = arg(args, 2);
                if opt_inst(&img_arg).is_none() {
                    return Err(rt_err("EditableImage:DrawImage expects non nil srcImage"));
                }
                (
                    v2(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?,
                    Vec2::ONE,
                    0.0f32,
                    img_arg,
                    Paint::of(&a3, &arg(args, 4)),
                    None,
                    true,
                )
            } else {
                let opts = arg(args, 5);
                let combine_v = field(&opts, "CombineType");
                let alpha_v = field(&opts, "AlphaBlendType");
                let img_arg = arg(args, 4);
                if opt_inst(&img_arg).is_none() {
                    return Err(rt_err("EditableImage:DrawImageTransformed expects non-nil srcImage"));
                }
                let mut paint = Paint::of(&combine_v, &alpha_v);
                if combine_v.is_nil() {
                    paint.mode = 5; // Enum.ImageCombineType.AlphaBlend
                }
                let samp_v = field(&opts, "SamplingMode");
                let pixelated = opt_ud::<LEnumItem>(&samp_v)
                    .is_some_and(|e| e.enum_type == "ResamplerMode" && e.name == "Pixelated");
                (
                    v2(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?,
                    v2(&arg(args, 2)).ok_or_else(|| rt_err("Argument 2 missing or nil"))?,
                    num(&arg(args, 3)).unwrap_or(0.0) as f32,
                    img_arg,
                    paint,
                    Some(v2(&field(&opts, "PivotPoint"))),
                    pixelated,
                )
            };
            let src_r = opt_inst(&img_v).ok_or_else(|| {
                rt_err(if name == "DrawImageTransformed" {
                    "EditableImage:DrawImageTransformed expects non-nil srcImage"
                } else {
                    "EditableImage:DrawImage expects non nil srcImage"
                })
            })?;
            let (sw, sh, spx) = with(|s| s.images.get(&src_r).map(|i| (i.w, i.h, i.px.clone())))
                .ok_or_else(|| {
                    rt_err(if name == "DrawImageTransformed" {
                        "EditableImage:DrawImageTransformed expects non-nil srcImage"
                    } else {
                        "EditableImage:DrawImage expects non nil srcImage"
                    })
                })?;
            edit_pixels(this, |w, h, px| {
                let src_px = |x: i64, y: i64| -> [f32; 4] {
                    let cx = x.clamp(0, sw as i64 - 1);
                    let cy = y.clamp(0, sh as i64 - 1);
                    let o = ((cy * sw as i64 + cx) * 4) as usize;
                    [
                        spx[o] as f32 / 255.0,
                        spx[o + 1] as f32 / 255.0,
                        spx[o + 2] as f32 / 255.0,
                        spx[o + 3] as f32 / 255.0,
                    ]
                };
                match pivot {
                    None => {
                        let (px0, py0) = (pos.x.floor() as i64, pos.y.floor() as i64);
                        for y in 0..sh as i64 {
                            for x in 0..sw as i64 {
                                let (dx, dy) = (px0 + x, py0 + y);
                                if dx < 0 || dy < 0 || dx >= w as i64 || dy >= h as i64 {
                                    continue;
                                }
                                let o = ((dy * w as i64 + dx) * 4) as usize;
                                paint.put(&mut px[o..o + 4], src_px(x, y), false, 1.0);
                            }
                        }
                    }
                    Some(pv) => {
                        // `pos` is where the source's pivot lands (centre by default).
                        let pv = pv.unwrap_or(Vec2::new(sw as f32, sh as f32) * 0.5);
                        let (sn, cs) = (rot as f64).to_radians().sin_cos();
                        let (sx, sy) = (scale.x as f64, scale.y as f64);
                        if sx.abs() < 1e-12 || sy.abs() < 1e-12 {
                            return;
                        }
                        let fwd = |p: (f64, f64)| -> (f64, f64) {
                            let lx = (p.0 - pv.x as f64) * sx;
                            let ly = (p.1 - pv.y as f64) * sy;
                            (pos.x as f64 + lx * cs - ly * sn, pos.y as f64 + lx * sn + ly * cs)
                        };
                        let corners = [
                            fwd((0.0, 0.0)),
                            fwd((sw as f64, 0.0)),
                            fwd((0.0, sh as f64)),
                            fwd((sw as f64, sh as f64)),
                        ];
                        let min_x = corners.iter().fold(f64::INFINITY, |a, c| a.min(c.0)).floor().max(0.0) as i64;
                        let min_y = corners.iter().fold(f64::INFINITY, |a, c| a.min(c.1)).floor().max(0.0) as i64;
                        // (clamped before the cast: an infinite or huge
                        // position or scale overflowed `as i64 + 1`)
                        let max_x = (corners.iter().fold(f64::NEG_INFINITY, |a, c| a.max(c.0)).ceil() + 1.0).min(w as f64) as i64;
                        let max_y = (corners.iter().fold(f64::NEG_INFINITY, |a, c| a.max(c.1)).ceil() + 1.0).min(h as f64) as i64;
                        for y in min_y..max_y {
                            for x in min_x..max_x {
                                let dx = x as f64 + 0.5 - pos.x as f64;
                                let dy = y as f64 + 0.5 - pos.y as f64;
                                let u = (dx * cs + dy * sn) / sx + pv.x as f64;
                                let v = (-dx * sn + dy * cs) / sy + pv.y as f64;
                                if u < 0.0 || v < 0.0 || u >= sw as f64 || v >= sh as f64 {
                                    continue;
                                }
                                let sample = if pixelated {
                                    src_px(u.floor() as i64, v.floor() as i64)
                                } else {
                                    let fu = u - 0.5;
                                    let fv = v - 0.5;
                                    let iu = fu.floor() as i64;
                                    let iv = fv.floor() as i64;
                                    let tu = fu - iu as f64;
                                    let tv = fv - iv as f64;
                                    let c1 = src_px(iu, iv);
                                    let c2 = src_px(iu + 1, iv);
                                    let c3 = src_px(iu, iv + 1);
                                    let c4 = src_px(iu + 1, iv + 1);
                                    let mix = |i: usize| -> f32 {
                                        let top = c1[i] as f64 * (1.0 - tu) + c2[i] as f64 * tu;
                                        let bot = c3[i] as f64 * (1.0 - tu) + c4[i] as f64 * tu;
                                        ((top * (1.0 - tv) + bot * tv) * 255.0 + 0.5).floor() as f32 / 255.0
                                    };
                                    [mix(0), mix(1), mix(2), mix(3)]
                                };
                                let o = ((y * w as i64 + x) * 4) as usize;
                                paint.put(&mut px[o..o + 4], sample, false, 1.0);
                            }
                        }
                    }
                }
            })?;
            touched(lua, this)?;
            none()
        }
        _ => none(),
    }
}

// ------------------------------------------------------------------ meshes

fn mesh_from_uri(uri: &str) -> mlua::Result<Mesh> {
    let bytes = roblox_editor_core::assets::generated(uri)
        .map(Ok)
        .unwrap_or_else(|| roblox_editor_core::assets::script_content_blocking(uri))
        .map_err(|e| rt_err(format!("CreateEditableMeshAsync: {e}")))?;
    if let Some(st) = roblox_editor_core::mesh::stored(&bytes) {
        let skin = if st.major >= 4 { roblox_editor_core::mesh::parse(&bytes).ok().and_then(|d| d.skin) } else { None };
        let facs = if st.major >= 4 { roblox_editor_core::mesh::parse_mesh_facs(&bytes) } else { None };
        return Ok(Mesh::from_stored(&st, skin.as_ref(), facs.as_ref()));
    }
    let d = roblox_editor_core::mesh::parse(&bytes).map_err(|e| rt_err(format!("CreateEditableMeshAsync: {e}")))?;
    Ok(Mesh::from_mesh_data(&d))
}

/// The mesh registered as generated content: a new id when the mesh
/// changed since its last snapshot, else that snapshot's (parts made from
/// one unchanged mesh share one live copy).
fn snapshot(r: Ref) -> Option<(String, Vec3, Vec3)> {
    let (bytes, lo, hi, id) = with(|s| {
        let mut m = lock(s.meshes.get(&r)?);
        if let Some((id, lo, hi)) = live_reuse(r, &m) {
            return Some((None, lo, hi, id));
        }
        let (b, lo, hi) = m.published_bytes();
        if hi.cmplt(lo).any() || lo == Vec3::ZERO && hi == Vec3::ZERO {
            return Some((None, lo, hi, String::new()));
        }
        m.gen += 1;
        Some((Some(b), lo, hi, format!("{MESH_PREFIX}mesh/{}@{}", m.n, m.gen)))
    })?;
    if let Some(bytes) = bytes {
        roblox_editor_core::assets::register_generated(&id, bytes);
    }
    Some((id, lo, hi))
}

/// Snapshot data produced for `AssetService:CreateMeshPartAsync(Content.fromObject(em))`.
pub struct MeshPartSource {
    pub id: String,
    pub size: Vec3,
    pub bounds_lo: Vec3,
    pub bounds_hi: Vec3,
    pub all_verts: Vec<Vec3>,
}

/// AssetService:CreateMeshPartAsync(Content.fromObject(editableMesh)):
/// the generated mesh id, clamped bounds size, raw all-vertex AABB, and all
/// vertex positions (for part-space physics collision).
pub fn mesh_part_source(c: &Content) -> Option<mlua::Result<MeshPartSource>> {
    let r = c.as_object()?;
    if !is_editable_mesh(r) {
        return Some(Err(rt_err("CreateMeshPartAsync: the object is not an EditableMesh")));
    }
    // (the box over every vertex, a face's or not, may span 2048 studs on
    // an axis and no more: Studio 0.748, mesh_extents "2049x520x520 error",
    // "2112x520x520 loose error", "2048x520x2048 ok")
    let all_info = with(|s| {
        let m = lock(s.meshes.get(&r)?);
        let mut all_verts = Vec::with_capacity(m.verts.len());
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for (_, v) in m.verts.iter() {
            lo = lo.min(v.p);
            hi = hi.max(v.p);
            all_verts.push(v.p);
        }
        Some((lo, hi, all_verts))
    });
    let (all_lo, all_hi, all_verts) = match all_info {
        Some(v) => v,
        None => return None,
    };
    let extent = all_hi - all_lo;
    if extent.max_element() > 2048.0 {
        return Some(Err(rt_err("Mesh extents size too large. Maximum is (2048, 2048, 2048).")));
    }
    let (id, lo, hi) = snapshot(r)?;
    if hi.cmplt(lo).any() || lo == hi && lo == Vec3::ZERO && hi == Vec3::ZERO {
        return Some(Err(rt_err("CreateMeshPartAsync: the EditableMesh has no faces")));
    }
    let (bounds_lo, bounds_hi) = if all_lo.cmple(all_hi).all() { (all_lo, all_hi) } else { (lo, hi) };
    register_live(r, &id, lo, hi, bounds_lo, bounds_hi);
    // (MeshSize spans every vertex too, as GetSize does: REE
    // editable_mesh_quads "quad-part ok V3(2 2 2) V3(2 2 2)" for a quad
    // under a loose vertex at (2, 2, 2))
    let size = (bounds_hi - bounds_lo).max(Vec3::splat(0.001));
    Some(Ok(MeshPartSource { id, size, bounds_lo, bounds_hi, all_verts }))
}

/// A detached WrapDeformer immediately stops receiving edits to its cage.
pub(super) fn forget_deformers(parts: impl IntoIterator<Item = Ref>) {
    if CAGE_HAS_ANY.load(std::sync::atomic::Ordering::Acquire) {
        for p in parts {
            unbind_deformer_all_docs(p);
        }
    }
}

/// WrapDeformer → bound cage EditableMesh (for live cage vertex edits),
/// scoped by `(doc_id, deformer)` so Server/Client and parallel runtimes
/// never steal each other's dirty notifications.
#[derive(Default)]
struct CageDeformers {
    by_deformer: HashMap<(u64, Ref), Ref>,
    by_cage: HashMap<Ref, Vec<(u64, Ref)>>,
    dirty: HashSet<(u64, Ref)>,
}

static CAGE_DEFORMERS: Mutex<Option<CageDeformers>> = Mutex::new(None);
static CAGE_HAS_ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CAGE_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Binds (or unbinds when `cage` is None) a `WrapDeformer` to its cage
/// `EditableMesh` so subsequent edits to the cage redraw the deformed part.
pub fn bind_wrap_deformer(doc_id: u64, deformer: Ref, cage: Option<Ref>) {
    let mut g = CAGE_DEFORMERS.lock().unwrap_or_else(|e| e.into_inner());
    let state = g.get_or_insert_with(CageDeformers::default);
    let key = (doc_id, deformer);
    if let Some(old_cage) = state.by_deformer.remove(&key) {
        if let Some(list) = state.by_cage.get_mut(&old_cage) {
            list.retain(|&k| k != key);
            if list.is_empty() {
                state.by_cage.remove(&old_cage);
            }
        }
    }
    if let Some(cage_ref) = cage {
        state.by_deformer.insert(key, cage_ref);
        let list = state.by_cage.entry(cage_ref).or_default();
        if !list.contains(&key) {
            list.push(key);
        }
    }
    state.dirty.remove(&key);
    CAGE_HAS_ANY.store(!state.by_cage.is_empty(), std::sync::atomic::Ordering::Release);
    CAGE_DIRTY.store(!state.dirty.is_empty(), std::sync::atomic::Ordering::Release);
}

fn unbind_deformer_all_docs(deformer: Ref) {
    if !CAGE_HAS_ANY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut g = CAGE_DEFORMERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = g.as_mut() else { return };
    let keys: Vec<(u64, Ref)> = state
        .by_deformer
        .keys()
        .copied()
        .filter(|&(_, d)| d == deformer)
        .collect();
    for key in keys {
        if let Some(old_cage) = state.by_deformer.remove(&key) {
            if let Some(list) = state.by_cage.get_mut(&old_cage) {
                list.retain(|&k| k != key);
                if list.is_empty() {
                    state.by_cage.remove(&old_cage);
                }
            }
        }
        state.dirty.remove(&key);
    }
    CAGE_HAS_ANY.store(!state.by_cage.is_empty(), std::sync::atomic::Ordering::Release);
    CAGE_DIRTY.store(!state.dirty.is_empty(), std::sync::atomic::Ordering::Release);
}

// A cage can disappear when its World is dropped without calling
// Destroy on the WrapDeformer first. Use the reverse index for that
// one cage rather than walking the bindings of other worlds.
fn forget_cage(cage: Ref) {
    if !CAGE_HAS_ANY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut g = CAGE_DEFORMERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = g.as_mut() else { return };
    let Some(keys) = state.by_cage.remove(&cage) else { return };
    for key in keys {
        state.by_deformer.remove(&key);
        state.dirty.remove(&key);
    }
    CAGE_HAS_ANY.store(!state.by_cage.is_empty(), std::sync::atomic::Ordering::Release);
    CAGE_DIRTY.store(!state.dirty.is_empty(), std::sync::atomic::Ordering::Release);
}

fn note_cage_edit(cage: Ref) {
    if !CAGE_HAS_ANY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut g = CAGE_DEFORMERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = g.as_mut() else { return };
    if let Some(list) = state.by_cage.get(&cage) {
        if !list.is_empty() {
            state.dirty.extend(list.iter().copied());
            CAGE_DIRTY.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Drains `WrapDeformer`s in `doc_id` whose bound cage `EditableMesh` was
/// edited since the last frame (O(1) atomic check when none are dirty).
pub fn take_dirty_wrap_deformers(doc_id: u64) -> Vec<Ref> {
    if !CAGE_DIRTY.load(std::sync::atomic::Ordering::Acquire) {
        return Vec::new();
    }
    let mut g = CAGE_DEFORMERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = g.as_mut() else {
        CAGE_DIRTY.store(false, std::sync::atomic::Ordering::Release);
        return Vec::new();
    };
    let mut out = Vec::new();
    state.dirty.retain(|&(d, r)| {
        if d == doc_id {
            out.push(r);
            false
        } else {
            true
        }
    });
    if state.dirty.is_empty() {
        CAGE_DIRTY.store(false, std::sync::atomic::Ordering::Release);
    }
    out
}

/// Parts drawn with another mesh than their own (a WrapDeformer's result):
/// part → generated mesh id. Scripts still read the part's MeshId.
static SHOWN: Mutex<Option<HashMap<Ref, String>>> = Mutex::new(None);

/// The mesh a part is drawn with instead of its own, if any.
pub fn shown_mesh(part: Ref) -> Option<String> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&part).cloned()
}

fn forget_shown(part: Ref, id: &str) {
    let mut g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = g.as_mut().filter(|map| map.get(&part).is_some_and(|s| s == id)) {
        map.remove(&part);
    }
    drop(g);
    roblox_editor_core::assets::unregister_generated(id);
}

/// Draws `part` with a private snapshot (mesh space,
/// padded about `centre`, the part's own mesh's bounds centre, so it keeps
/// the part's frame), or with its own mesh again (`em` None).
fn show_mesh(lua: &Lua, part: Ref, em: Option<&Mesh>, centre: Vec3) -> mlua::Result<()> {
    let mut w = world(lua)?;
    if let Some(old) = w.editable_budget.shown.remove(&part) {
        forget_shown(part, &old);
    }
    if let Some(mesh) = em {
        let (bytes, _, _) = mesh.to_mesh_bytes_about(Some(centre));
        let n = with(|s| { s.next += 1; s.next });
        let id = format!("{MESH_PREFIX}shown/{n}@1");
        roblox_editor_core::assets::register_generated(&id, bytes);
        w.editable_budget.shown.insert(part, id.clone());
        let mut g = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new).insert(part, id);
    }
    w.dm().mark_prop(part, rbx_dom_weak::ustr("MeshId"));
    Ok(())
}

/// Whether the EditableMesh behind `c` has bones (its part is skinned).
pub fn content_skinned(c: &Content) -> bool {
    c.as_object().and_then(|r| with(|s| s.meshes.get(&r).map(|m| lock(m).skinned()))).unwrap_or(false)
}

fn mutates(name: &str) -> bool {
    ["Add", "Set", "Remove", "BatchAdd", "BatchSet", "BatchRemove", "Merge", "Triangulate", "Clear", "Reset"]
        .iter()
        .any(|p| name.starts_with(p))
}

// ------------------------------------------------------------------ live meshes
//
// Studio's MeshPart from CreateMeshPartAsync(Content.fromObject(em)) keeps
// drawing the EditableMesh: edits made after it (server or client, any
// Set* / Add* / Remove*) show from the next frame (AUDIT.md (f)). Here the
// snapshot's generated id stays the part's mesh and follows the mesh:
// - each mutating call records what it changed in the mesh's journal
//   (`em::note_edit`) and marks the mesh in CHANGED;
// - once a frame the renderer (`sync_live`, viewport.rs) takes the changed
//   meshes' journals: value edits (SetPosition, SetNormal, SetUV, SetColor,
//   BatchSetValues) rewrite only the corners that use those ids (and the
//   automatic normals of the triangles around moved vertices) in the GPU
//   buffer in place; layout edits (faces, ids per corner, bones) rebuild the
//   copy. Skinned meshes: colour / UV edits go into the renderer's copies
//   in place (`LivePatch::SkinAttrs`: the skin base, the shared rest mesh,
//   each posed part's slot, which the compute pass skins again); any other
//   edit re-snapshots their bytes under the same id and their parts are
//   redrawn (the skin path deforms from the bytes).
// The copy is normalised by the bounds at CreateMeshPartAsync, so a vertex
// moved past them draws there and the others don't shift (Studio).

/// One generated mesh id that follows an EditableMesh.
struct Live {
    em: Ref,
    /// The copy's current normalisation bounds in raw mesh space (updated
    /// when vertices move outside them so culling/shadow AABBs stay accurate).
    lo: Vec3,
    hi: Vec3,
    /// Set when a position edit escaped `[lo, hi]` so the next `live_build`
    /// adds small headroom on escaped axes to avoid rebuilding every frame.
    moved_rebuild: bool,
    /// Mesh edit count when the snapshot was made (`live_reuse`).
    edits_at: u64,
    skinned: bool,
    /// The renderer's copy (non-skinned), None until loaded / after a
    /// layout change.
    copy: Option<Arc<Mutex<Copy>>>,
    /// Dense bends between separate script and renderer memories.
    stream: stream::Stream,
    /// Separate draw caches can display the same part in more than one
    /// client. A rebuild needs each unique part once.
    users: HashMap<Ref, usize>,
    /// Skinned: colour / UV id → the corners (of `Mesh::corners`, which is
    /// the snapshot's vertex order) using it; None until the first
    /// value-only edit and after any rebuild.
    skin_ids: Option<SkinIds>,
    /// Skinned: the registered bytes are behind the mesh (colour / UV edits
    /// went straight to the renderer's copies, `LivePatch::SkinAttrs`).
    bytes_stale: bool,
}

impl Live {
    fn unlink(&mut self, part: Ref) {
        if let Some(n) = self.users.get_mut(&part) {
            *n -= 1;
            if *n == 0 {
                self.users.remove(&part);
            }
        }
    }

    fn parts(&self) -> Vec<Ref> {
        self.users.keys().copied().collect()
    }

    fn still_drawing(&self, copy: &Arc<Mutex<Copy>>) -> bool {
        !self.skinned && self.copy.as_ref().is_some_and(|c| Arc::ptr_eq(c, copy))
    }
}

struct SkinIds {
    by_uv: HashMap<u64, Vec<u32>>,
    by_color: HashMap<u64, Vec<u32>>,
    /// Each corner's colour id (a frame that rewrites most colours reads
    /// them all in corner order instead of id by id).
    corner_color: Vec<u64>,
    colors: usize,
}

fn build_skin_ids(m: &Mesh) -> SkinIds {
    let mut by_uv: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut by_color: HashMap<u64, Vec<u32>> = HashMap::new();
    let ids = m.corner_ids();
    for (i, id) in ids.iter().enumerate() {
        by_uv.entry(id[2]).or_default().push(i as u32);
        by_color.entry(id[3]).or_default().push(i as u32);
    }
    let colors = by_color.len();
    SkinIds { by_uv, by_color, corner_color: ids.iter().map(|id| id[3]).collect(), colors }
}

/// The renderer's copy of a live mesh: per corner the ids behind it, ids →
/// corners, and the vertices as uploaded.
struct Copy {
    ids: Vec<[u64; 4]>,
    by_vertex: HashMap<u64, Vec<u32>>,
    by_normal: HashMap<u64, Vec<u32>>,
    by_uv: HashMap<u64, Vec<u32>>,
    by_color: HashMap<u64, Vec<u32>>,
    /// Vertex colours drawn (not all white when built).
    tint: bool,
    /// Faces of more than 3 vertices: automatic normals by face.
    polys: bool,
    /// Every corner has a non-degenerate authored normal. A position-only
    /// edit then leaves the rest of the uploaded vertex exactly as it was.
    fixed_normals: bool,
    /// Allocated only for meshes that receive dense batches of positions.
    dense: Option<Box<DensePatch>>,
    verts: Vec<roblox_editor_render::render::Vertex>,
}

#[derive(Default)]
struct LiveSet {
    by_id: HashMap<String, Live>,
    of_em: HashMap<Ref, Vec<String>>,
    /// Meshes with journal entries since the last `sync_live`.
    changed: HashSet<Ref>,
    /// Edit counter per mesh (bumped by every drawn change).
    edits: HashMap<Ref, u64>,
    /// Destroyed meshes with edits the renderer hasn't taken yet: their
    /// parts keep drawing the last state (Studio).
    dying: HashMap<Ref, SharedMesh>,
    /// Ids no drawn part uses any more: their copies are dropped (the
    /// renderer forgets them too), so later edits don't patch them.
    released: Vec<String>,
    /// A destroyed EditableMesh leaves its last pose on surviving parts.
    /// Keep only a count until the last one stops drawing that snapshot.
    frozen: HashMap<String, usize>,
    /// Ids whose new bytes came from another memory (`put_mesh`).
    replaced: Vec<String>,
    /// Streamed edits accumulated since the last draw.
    moved: HashMap<String, stream::Pending>,
    /// Creation bounds and owners survive the death of the EditableMesh.
    snapshots: HashMap<String, snapshots::Snapshot>,
}

static LIVE: Mutex<Option<LiveSet>> = Mutex::new(None);

fn live<R>(f: impl FnOnce(&mut LiveSet) -> R) -> R {
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(LiveSet::default))
}

/// An earlier snapshot id of `em` still equal to the mesh (no drawn edit
/// since): (id, lo, hi).
fn live_reuse(em: Ref, m: &Mesh) -> Option<(String, Vec3, Vec3)> {
    if !m.live || !m.journal.is_empty() {
        return None;
    }
    live(|l| {
        let now = l.edits.get(&em).copied().unwrap_or(0);
        let id = l.of_em.get(&em)?.iter().rev().find(|id| l.by_id.get(*id).is_some_and(|x| x.edits_at == now))?;
        let x = &l.by_id[id];
        Some((id.clone(), x.lo, x.hi))
    })
}

/// Makes generated mesh `id` (just snapshotted from `em`, face bounds `lo..hi`,
/// all-vertex creation bounds `snap_lo..snap_hi`) follow the mesh.
fn register_live(em: Ref, id: &str, lo: Vec3, hi: Vec3, snap_lo: Vec3, snap_hi: Vec3) {
    let skinned = with(|s| {
        let m = s.meshes.get(&em)?;
        let mut m = lock(m);
        m.live = true;
        Some(m.skinned())
    });
    let Some(skinned) = skinned else { return };
    live(|l| {
        if l.by_id.contains_key(id) {
            return;
        }
        l.new_snapshot(em, id, (snap_lo, snap_hi));
        let edits_at = l.edits.get(&em).copied().unwrap_or(0);
        l.by_id.insert(id.to_string(), Live {
            em, lo, hi, moved_rebuild: false, edits_at, skinned, copy: None, stream: Default::default(),
            users: HashMap::new(), skin_ids: None, bytes_stale: false,
        });
    });
}

/// The current live normalization bounds `(lo, hi)` of `id`, if live.
pub fn live_bounds(id: &str) -> Option<(Vec3, Vec3)> {
    if !id.starts_with(MESH_PREFIX) {
        return None;
    }
    live(|l| l.by_id.get(id).filter(|x| x.em.is_some() || !x.skinned).map(|x| (x.lo, x.hi)))
}

/// The immutable all-vertex `(lo, hi)` bounds of snapshot `id` as captured at
/// `CreateMeshPartAsync` (persists across live edits and `EditableMesh:Destroy()`).
pub fn snapshot_bounds(id: &str) -> Option<(Vec3, Vec3)> {
    if !id.starts_with(MESH_PREFIX) {
        return None;
    }
    live(|l| l.snapshots.get(id).map(|s| s.bounds))
}

/// Whether `id` is a live EditableMesh copy the renderer builds itself
/// (`live_build`) rather than from its bytes.
pub fn is_live(id: &str) -> bool {
    id.starts_with(MESH_PREFIX) && live(|l| l.by_id.get(id).is_some_and(|x| !x.skinned))
}

/// Triangle corners in the renderer's fixed mesh space. Read once per id
/// after syncing the frame. `None` leaves file and skinned meshes to their
/// usual paths. A live copy is authoritative even when empty or missed by
/// a ray, since its original bytes can describe a different pose.
pub fn drawn_vertices(id: &str) -> Option<Arc<[roblox_editor_render::render::Vertex]>> {
    if !id.starts_with(MESH_PREFIX) {
        return None;
    }
    let copy = {
        let registry = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let mesh = registry.as_ref()?.by_id.get(id).filter(|x| !x.skinned)?;
        if let stream::Stream::Viewing(vertices, _) = &mesh.stream {
            return Some(Arc::clone(vertices));
        }
        mesh.copy.clone()
    };
    // Release the registry first. `sync_live` can take it while holding the copy.
    let Some(copy) = copy else { return Some(Arc::default()) };
    let copy = lock(&copy);
    Some(Arc::from(copy.verts.as_slice()))
}

impl LiveSet {
    fn detach(&mut self, part: Ref, id: String) {
        if let Some(x) = self.by_id.get_mut(&id) {
            x.unlink(part);
            if !x.users.is_empty() {
                return;
            }
            x.copy = None;
            // Full-file snapshots use the persistent mesh pool. Releasing
            // an unchanged entry would upload a second copy on every swap.
            if x.skinned {
                return;
            }
        } else if let Some(count) = self.frozen.get_mut(&id) {
            *count -= 1;
            if *count != 0 {
                return;
            }
            self.frozen.remove(&id);
        } else {
            return;
        }
        self.released.push(id);
    }
}

/// The snapshots drawn by one scene. Keeping this side of the lookup with
/// the draw cache means that ordinary parts don't take the mesh registry
/// lock, and closing a client also releases its last poses.
#[derive(Default)]
pub struct LiveUsers(rustc_hash::FxHashMap<Ref, String>);

impl LiveUsers {
    /// A part can switch to a different mesh or a primitive in place.
    pub fn set(&mut self, part: Ref, id: Option<&str>) {
        let next = id.filter(|id| id.starts_with(MESH_PREFIX));
        if self.0.get(&part).map(String::as_str) != next {
            live(|l| self.assign(l, part, next));
        }
    }

    fn assign(&mut self, l: &mut LiveSet, part: Ref, next: Option<&str>) {
        if let Some(old) = self.0.remove(&part) {
            l.detach(part, old);
        }
        let Some(id) = next else { return };
        if let Some(x) = l.by_id.get_mut(id) {
            *x.users.entry(part).or_default() += 1;
        } else if let Some(count) = l.frozen.get_mut(id) {
            *count += 1;
        } else {
            return;
        }
        self.0.insert(part, id.to_owned());
    }

    /// A full scene rebuild replaces its removal journal. Check only
    /// the previously live parts then, including deferred draws.
    pub fn sync(&mut self, scene: &roblox_editor_render::scene::Scene, changes: &roblox_editor_render::scene::SceneChanges) {
        if self.0.is_empty() {
            return;
        }
        if changes.full {
            live(|l| {
                for (part, id) in self.0.extract_if(|part, _| scene.get(*part).is_none()) {
                    l.detach(part, id);
                }
            });
        } else {
            for &part in &changes.removed {
                if let Some(id) = self.0.remove(&part) {
                    live(|l| l.detach(part, id));
                }
            }
        }
    }

    /// On Play or Stop, a surviving part has a new document reference.
    pub fn rekey(&mut self, surviving: &rustc_hash::FxHashMap<Ref, Ref>) {
        if !self.0.is_empty() {
            live(|l| self.remap(l, surviving));
        }
    }

    fn remap(&mut self, l: &mut LiveSet, surviving: &rustc_hash::FxHashMap<Ref, Ref>) {
        // Detach non-survivors first, while all old references are
        // still present. Old and new reference ranges may overlap.
        for (part, id) in self.0.extract_if(|part, _| !surviving.contains_key(part)) {
            l.detach(part, id);
        }
        let old = std::mem::take(&mut self.0);
        for (&part, id) in &old {
            if let Some(x) = l.by_id.get_mut(id) {
                x.unlink(part);
            }
        }
        for (part, id) in old {
            let next = surviving[&part];
            if let Some(x) = l.by_id.get_mut(&id) {
                *x.users.entry(next).or_default() += 1;
            }
            self.0.insert(next, id);
        }
    }
}

impl Drop for LiveUsers {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            live(|l| {
                for (part, id) in self.0.drain() {
                    l.detach(part, id);
                }
            });
        }
    }
}

/// (live ids, ids with users, total users, changed meshes): checks.
pub fn live_stats() -> (usize, usize, usize, usize) {
    live(|l| {
        let used = l.by_id.values().filter(|x| !x.users.is_empty()).count();
        let users = l.by_id.values().map(|x| x.users.len()).sum();
        (l.by_id.len(), used, users, l.changed.len())
    })
}

fn quant(x: f32) -> f32 {
    // (round half up of a value in 0..255: no libm call per vertex)
    ((x.clamp(0.0, 1.0) * 255.0 + 0.5) as u32) as f32 / 255.0
}

fn gpu_color(c: ([f32; 3], f32), tint: bool) -> [f32; 4] {
    if tint { [quant(c.0[0]), quant(c.0[1]), quant(c.0[2]), -1.0 - quant(c.1)] } else { [0.0; 4] }
}

/// One corner as the GPU holds a loaded 2.00 mesh (assets.rs
/// `load_mesh_projected` of `to_mesh_bytes`): position in the unit box,
/// unit normal (the triangle's when none) × extent, UV, colour bytes.
fn gpu_vertex(
    p: Vec3, n: Option<Vec3>, flat: Vec3, uv: Vec2, c: ([f32; 3], f32), tint: bool, centre: Vec3, extent: Vec3,
) -> roblox_editor_render::render::Vertex {
    let face = flat.try_normalize().unwrap_or(Vec3::Y);
    let n = n.filter(|n| n.length_squared() > 1e-12).and_then(Vec3::try_normalize).unwrap_or(face);
    roblox_editor_render::render::Vertex {
        pos: ((p - centre) / extent).to_array(),
        normal: (n * extent).to_array(),
        uv: uv.to_array(),
        projection: extent.extend(0.0).to_array(),
        color: gpu_color(c, tint),
        tangent: [0; 4],
    }
}

fn white(c: ([f32; 3], f32)) -> bool {
    c.0.iter().chain(std::iter::once(&c.1)).all(|x| quant(*x) >= 1.0)
}

fn norm_box(lo: Vec3, hi: Vec3) -> (Vec3, Vec3) {
    ((lo + hi) * 0.5, (hi - lo).max(Vec3::splat(1e-4)))
}

/// Share the complete vertex conversion with the streaming path. A
/// stream writes directly into its packet and needs no reverse maps.
fn draw_vertices(
    m: &Mesh, lo: Vec3, hi: Vec3, mut emit: impl FnMut(roblox_editor_render::render::Vertex),
) -> bool {
    let corners = m.corners();
    let (centre, extent) = norm_box(lo, hi);
    let tint = corners.iter().any(|k| k.3.iter().any(|x| quant(*x) < 1.0));
    for tri in corners.chunks_exact(3) {
        let flat = (tri[1].0 - tri[0].0).cross(tri[2].0 - tri[0].0);
        for k in tri {
            emit(gpu_vertex(k.0, Some(k.1), flat, k.2, ([k.3[0], k.3[1], k.3[2]], k.3[3]), tint, centre, extent));
        }
    }
    tint
}

fn build_copy(m: &Mesh, lo: Vec3, hi: Vec3) -> Copy {
    let ids = m.corner_ids();
    let mut verts = Vec::with_capacity(ids.len());
    let tint = draw_vertices(m, lo, hi, |v| verts.push(v));
    let mut by_vertex: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut by_normal: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut by_uv: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut by_color: HashMap<u64, Vec<u32>> = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        let c = i as u32;
        by_vertex.entry(id[0]).or_default().push(c);
        by_normal.entry(id[1]).or_default().push(c);
        by_uv.entry(id[2]).or_default().push(c);
        by_color.entry(id[3]).or_default().push(c);
    }
    let polys = m.faces.iter().any(|(_, f)| f.v.len() > 3);
    let fixed_normals = by_normal.keys().all(|&id| usable_normal(m, id));
    Copy { ids, by_vertex, by_normal, by_uv, by_color, tint, polys, fixed_normals, dense: None, verts }
}

fn face_bounds(m: &Mesh) -> (Vec3, Vec3) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (_, f) in m.faces.iter() {
        for &vid in &f.v {
            if let Some(p) = m.pos(vid) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
    }
    if lo.cmple(hi).all() { (lo, hi) } else { (Vec3::ZERO, Vec3::ZERO) }
}

fn draw_bounds(m: &Mesh, old_lo: Vec3, old_hi: Vec3, moved_rebuild: bool) -> (Vec3, Vec3) {
    let (mut lo, mut hi) = face_bounds(m);
    if moved_rebuild {
        // Add headroom only on axes that escaped the previous box so gently
        // animating meshes (cloth, waves) rebuild once and stay in-place.
        let ext = hi - lo;
        for k in 0..3 {
            if lo[k] < old_lo[k] || hi[k] > old_hi[k] {
                let pad = (ext[k] * 0.1).max(0.25);
                lo[k] -= pad;
                hi[k] += pad;
            } else {
                // An escape in one dimension must not remove the headroom
                // on another. Otherwise diagonal motion can rebuild the
                // entire mesh on every step, alternating axes.
                lo[k] = old_lo[k];
                hi[k] = old_hi[k];
            }
        }
    }
    (lo, hi)
}

fn outside(p: Vec3, lo: Vec3, hi: Vec3) -> bool {
    p.cmplt(lo).any() || p.cmpgt(hi).any()
}

/// The renderer's copy of live mesh `id`: (vertices, extent, center).
pub fn live_build(id: &str) -> Option<(Vec<roblox_editor_render::render::Vertex>, Vec3, Vec3)> {
    let (snapshot, extent, center) = live_snapshot(id)?;
    let vertices = match snapshot {
        LiveVertices::Built(vertices) => vertices,
        LiveVertices::Shared(vertices) => vertices.to_vec(),
    };
    Some((vertices, extent, center))
}

// Never hold the live registry during upload. Edits use copy-on-write if
// another pose arrives while the renderer still uses this snapshot.
fn live_snapshot(id: &str) -> Option<(LiveVertices, Vec3, Vec3)> {
    let (em, old_lo, old_hi, moved_rebuild, built) =
        live(|l| l.by_id.get(id).map(|x| (x.em, x.lo, x.hi, x.moved_rebuild, x.copy.is_some())))?;
    if em == Ref::none() {
        return live(|l| {
            let x = l.by_id.get(id)?;
            let stream::Stream::Viewing(vertices, extent) = &x.stream else { return None };
            Some((LiveVertices::Shared(Arc::clone(vertices)), *extent, (x.lo + x.hi) * 0.5))
        });
    }
    let m = with(|s| s.meshes.get(&em).cloned());
    let Some(m) = m else {
        // The mesh is gone: its last state is in the bytes (`drop_live`).
        return None;
    };
    // A journal must not be drained between taking the snapshot and
    // installing its copy. The live registry is only locked for the swap.
    let mesh = lock(&m);
    let (lo, hi) = if built { (old_lo, old_hi) } else { draw_bounds(&mesh, old_lo, old_hi, moved_rebuild) };
    let copy = build_copy(&mesh, lo, hi);
    let verts = copy.verts.clone();
    let copy = Arc::new(Mutex::new(copy));
    let old = live(|l| {
        let x = l.by_id.get_mut(id)?;
        x.lo = lo;
        x.hi = hi;
        x.moved_rebuild = false;
        x.copy.replace(copy)
    });
    drop(mesh);
    drop(old);
    let (centre, extent) = norm_box(lo, hi);
    Some((LiveVertices::Built(verts), extent, centre))
}

/// Parts that need a fresh draw after a rejected vertex update.
pub fn live_parts(id: &str) -> Vec<Ref> {
    live(|l| l.by_id.get(id).map(Live::parts).unwrap_or_default())
}

/// What the renderer does with a live id this frame.
pub enum LivePatch {
    /// Write these runs of vertices (first corner, vertices) in place.
    Ranges(Vec<(u32, Vec<roblox_editor_render::render::Vertex>)>),
    /// Keep the viewer snapshot alive through the upload without copying it
    /// under the live registry lock. A nonempty list identifies colour-only
    /// corners. The ordinary change is also valid on a CPU-only renderer.
    Shared(Arc<[roblox_editor_render::render::Vertex]>, roblox_editor_render::render::VertexChange, Vec<u32>),
    /// Build it again (`live_build`, or its re-registered bytes when
    /// skinned) and redraw these parts.
    Rebuild { users: Vec<Ref>, skinned: bool },
    /// A skinned mesh whose colours / UVs changed and nothing else: these
    /// corners' new values (corner of the snapshot, RGBA / UV), written
    /// into the renderer's copies in place (the shared rest mesh, the skin
    /// base and each posed part's slot); no bytes, no reparse, no redraw of
    /// the parts. The renderer answers with `live_resnap` when it has no
    /// copy to patch.
    SkinAttrs { users: Vec<Ref>, colors: Vec<(u32, [f32; 4])>, uvs: Vec<(u32, [f32; 2])> },
}

/// The fallback of `LivePatch::SkinAttrs`: the skinned mesh's bytes brought
/// up to date under `id` (then rebuilt from them as before); its parts.
pub fn live_resnap(id: &str) -> Vec<Ref> {
    let Some((em, users)) = live(|l| {
        let x = l.by_id.get_mut(id)?;
        x.skin_ids = None;
        x.bytes_stale = false;
        Some((x.em, x.parts()))
    }) else {
        return Vec::new();
    };
    if let Some(m) = with(|s| s.meshes.get(&em).cloned()) {
        let (b, lo, hi) = lock(&m).to_mesh_bytes();
        live(|l| {
            if let Some(x) = l.by_id.get_mut(id) {
                x.lo = lo;
                x.hi = hi;
            }
        });
        roblox_editor_core::assets::register_generated(id, b);
    }
    users
}

fn usable_normal(m: &Mesh, id: u64) -> bool {
    m.normal_set(id).is_some_and(|n| {
        let len = n.length_squared();
        len.is_finite() && len > 1e-12
    })
}

/// Join nearby edited corners into one queue write, in ascending order.
fn append_corner(runs: &mut Vec<(u32, u32)>, c: u32) {
    match runs.last_mut() {
        Some(r) if c <= r.1 + 8 => r.1 = c,
        _ => runs.push((c, c)),
    }
}

/// Imported meshes bent with BatchSetValues can move thousands of vertices
/// per frame. Write each new position to its own corners, including UV seams,
/// without visiting all three neighbours or rebuilding unchanged attributes.
fn patch_positions(m: &Mesh, copy: &mut Copy, edits: &[u64], centre: Vec3, extent: Vec3) -> Vec<(u32, u32)> {
    // A batch in GetVertices order covers every corner, including UV
    // seams. Length alone would mistake repeated ids for a complete edit.
    if !copy.verts.is_empty()
        && edits.len() >= copy.by_vertex.len()
        && edits.iter().copied().eq(m.verts.iter().map(|(id, _)| id))
    {
        for (ids, vertex) in copy.ids.iter().zip(&mut copy.verts) {
            vertex.pos = ((m.pos(ids[0]).unwrap_or(Vec3::ZERO) - centre) / extent).to_array();
        }
        return vec![(0, copy.verts.len() as u32 - 1)];
    }
    let mut changed = Vec::with_capacity(edits.len().min(copy.ids.len()));
    for id in edits {
        let Some(corners) = copy.by_vertex.get(id) else { continue };
        let pos = ((m.pos(*id).unwrap_or(Vec3::ZERO) - centre) / extent).to_array();
        for &c in corners {
            copy.verts[c as usize].pos = pos;
            changed.push(c);
        }
    }
    changed.sort_unstable();
    let mut runs = Vec::new();
    for c in changed {
        append_corner(&mut runs, c);
    }
    runs
}

#[test]
fn ordered_position_batches_cover_seams_without_widening_repeated_edits() {
    let mut mesh = live_tests::folded_sheet(Vec3::Z);
    let (lo, hi) = (-Vec3::ONE, Vec3::splat(2.0));
    let mut copy = build_copy(&mesh, lo, hi);
    let ids = mesh.verts.ids();
    let mut points = [Vec3::Z, Vec3::X * 3.0, Vec3::Y, Vec3::ONE];
    mesh.set_wrap_positions(&points, Vec3::ZERO);
    let all = em::Journal { verts: ids.clone(), ..Default::default() };
    assert_eq!(patch_copy(&mesh, &mut copy, &all, lo, hi), Some(vec![(0, 5)]));
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);

    points[1] = Vec3::Y * 2.0;
    mesh.set_wrap_positions(&points, Vec3::ZERO);
    let repeated = em::Journal { verts: vec![ids[1]; ids.len()], ..Default::default() };
    assert_eq!(patch_copy(&mesh, &mut copy, &repeated, lo, hi), Some(vec![(1, 4)]));
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);
}

/// A batch moving the entire mesh would visit each triangle three times
/// before sorting the same corners back into draw order. Instead, cache a
/// compact index per attribute and read each distinct value once per batch.
/// Positions, normals and colours may each be shared by different corners.
struct DensePatch<Color = [f32; 4]> {
    slots: Vec<[u32; 3]>,
    positions: Vec<(u64, Vec3)>,
    normals: Vec<(u64, DenseNormal)>,
    colors: Vec<(u64, Color)>,
}

#[derive(Default)]
struct DenseNormal {
    auto: bool,
    value: Vec3,
}

impl<Color: std::marker::Copy + Default> DensePatch<Color> {
    fn new(copy: &Copy) -> Self {
        let mut slots = vec![[0; 3]; copy.ids.len()];
        fn index<T: Default>(
            slots: &mut [[u32; 3]], field: usize, groups: &HashMap<u64, Vec<u32>>,
        ) -> Vec<(u64, T)> {
            let mut values = Vec::with_capacity(groups.len());
            for (&id, corners) in groups {
                for &c in corners {
                    slots[c as usize][field] = values.len() as u32;
                }
                values.push((id, T::default()));
            }
            values
        }
        let positions = index(&mut slots, 0, &copy.by_vertex);
        let normals = index(&mut slots, 1, &copy.by_normal);
        let colors = index(&mut slots, 2, &copy.by_color);
        Self { slots, positions, normals, colors }
    }

    /// Only the attribute values can change while the corner layout is live.
    /// Native upload keeps float colours until the mesh lock is released.
    /// The browser worker packs them directly into their wire representation.
    fn read_values(&mut self, m: &Mesh, mut color: impl FnMut([f32; 4]) -> Color) -> bool {
        for (id, p) in &mut self.positions {
            *p = m.pos(*id).unwrap_or(Vec3::ZERO);
        }
        let mut fixed_normals = true;
        for (id, n) in &mut self.normals {
            n.auto = m.normal_is_auto(*id);
            n.value = if n.auto { Vec3::ZERO } else { m.normal_set(*id).unwrap_or(Vec3::ZERO) };
            let len = n.value.length_squared();
            fixed_normals &= len.is_finite() && len > 1e-12;
        }
        for (id, c) in &mut self.colors {
            let ([r, g, b], a) = m.color(*id).unwrap_or(([1.0; 3], 1.0));
            *c = color([r, g, b, a]);
        }
        fixed_normals
    }

    /// Accumulate in the same face and corner order as Mesh::auto_normals.
    /// Quads and larger faces always use the face-based path.
    fn prepare_normals(&mut self, fixed_normals: bool) {
        self.prepare_matching_normals(fixed_normals, |_| true);
    }

    /// Every contributing triangle is visited in the same order for both
    /// complete uploads and updates to a subset of generated normals.
    fn prepare_matching_normals(&mut self, fixed_normals: bool, selected: impl Fn(usize) -> bool) {
        if !fixed_normals {
            for tri in self.slots.chunks_exact(3) {
                if !tri.iter().any(|ids| selected(ids[1] as usize)) {
                    continue;
                }
                let p = [0, 1, 2].map(|i| self.positions[tri[i][0] as usize].1);
                // A collapsed triangle contributes zero at every corner.
                if p[0] == p[1] && p[1] == p[2] && p[0].is_finite() {
                    continue;
                }
                let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                for i in 0..3 {
                    let n = &mut self.normals[tri[i][1] as usize].1;
                    if n.auto && selected(tri[i][1] as usize) {
                        n.value += face * em::corner_weight(p[i], p[(i + 1) % 3], p[(i + 2) % 3]);
                    }
                }
            }
        }
        for (index, (_, n)) in self.normals.iter_mut().enumerate() {
            if !selected(index) {
                continue;
            }
            let v = if n.auto { n.value.normalize_or_zero() } else { n.value };
            n.value = if v.length_squared() > 1e-12 { v.normalize_or_zero() } else { Vec3::ZERO };
        }
    }

    fn corners(&self, centre: Vec3, extent: Vec3, mut emit: impl FnMut([f32; 3], [f32; 3], Color)) {
        self.matching_corners(centre, extent, |_| true, |_, p, n, c| emit(p, n, c));
    }

    fn matching_corners(
        &self, centre: Vec3, extent: Vec3, selected: impl Fn(usize) -> bool,
        emit: impl FnMut(usize, [f32; 3], [f32; 3], Color),
    ) {
        self.packed_corners(centre, extent, |i| selected(i).then_some(0), emit, |_, _| {});
    }

    /// Each pair of bits can identify one corner of the preceding triangle.
    /// Zero normals need the current face, even on a shared normal binding.
    fn packed_corners(
        &self, centre: Vec3, extent: Vec3, mut selected: impl FnMut(usize) -> Option<u8>,
        mut emit: impl FnMut(usize, [f32; 3], [f32; 3], Color),
        mut finish: impl FnMut(usize, u8),
    ) {
        for (face, tri) in self.slots.chunks_exact(3).enumerate() {
            let Some(mut tag) = selected(face) else { continue };
            let position = |i: usize| self.positions[tri[i][0] as usize].1;
            let mut fallback = None;
            for i in 0..3 {
                let [_, n, c] = tri[i];
                let mut normal = self.normals[n as usize].1.value;
                let source = 3 << (2 * i);
                if normal != Vec3::ZERO {
                    if tag & source != 0 { continue; }
                } else {
                    tag &= !source;
                    // Zero normals use the face, then +Y for a collapsed face.
                    normal = *fallback.get_or_insert_with(|| {
                        let p = [0, 1, 2].map(position);
                        let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                        face.try_normalize().unwrap_or(Vec3::Y)
                    });
                }
                emit(face * 3 + i, ((position(i) - centre) / extent).to_array(), (normal * extent).to_array(), self.colors[c as usize].1);
            }
            finish(face, tag);
        }
    }
}

impl DensePatch {
    fn applies(copy: &Copy, j: &em::Journal) -> bool {
        // Batches of visible sprites can leave an inert tail. Visiting the
        // three corners of each moving triangle and their shared normals
        // costs more than a linear pass well before all vertices move.
        !j.layout && !copy.polys && !copy.ids.is_empty() && j.verts.len() >= copy.by_vertex.len().div_ceil(3)
            && (!copy.fixed_normals || !j.normals.is_empty() || !j.colors.is_empty() || !j.uvs.is_empty())
    }

    /// Snapshot the journal's final values while the mesh is locked. UVs
    /// survive in the uploaded vertices, including across sparse edits.
    fn read(copy: &mut Copy, m: &Mesh, j: &em::Journal) {
        if copy.dense.is_none() {
            copy.dense = Some(Box::new(Self::new(copy)));
        }
        let patch = copy.dense.as_mut().expect("initialised above");
        copy.fixed_normals = patch.read_values(m, |rgba| rgba);
        for u in &j.uvs {
            let uv = m.uv(*u).unwrap_or(Vec2::ZERO).to_array();
            for &c in copy.by_uv.get(u).into_iter().flatten() {
                copy.verts[c as usize].uv = uv;
            }
        }
    }

    /// Outside the registry and mesh locks, update the native vertices.
    fn write(copy: &mut Copy, lo: Vec3, hi: Vec3) {
        let (centre, extent) = norm_box(lo, hi);
        let patch = copy.dense.as_mut().expect("read before write");
        patch.prepare_normals(copy.fixed_normals);
        // Quantise each colour once, even if thousands of corners share
        // it. A full write can change the tint encoding without a rebuild.
        copy.tint = false;
        for (_, c) in &mut patch.colors {
            let [r, g, b, a] = *c;
            *c = gpu_color(([r, g, b], a), true);
            copy.tint |= *c != [1.0, 1.0, 1.0, -2.0];
        }
        let mut verts = copy.verts.iter_mut();
        patch.corners(centre, extent, |position, normal, color| {
            let v = verts.next().expect("one vertex per corner");
            v.pos = position;
            v.normal = normal;
            v.color = if copy.tint { color } else { [0.0; 4] };
        });
    }
}

/// Fixed normals, dense shading and sparse patches all share the same
/// normalisation box. An unused vertex cannot change visible bounds.
fn escaped(m: &Mesh, copy: &Copy, j: &em::Journal, lo: Vec3, hi: Vec3) -> bool {
    j.verts.iter().any(|&v| {
        m.pos(v).is_some_and(|p| outside(p, lo, hi)) && copy.by_vertex.contains_key(&v)
    })
}

/// The corners of `copy` to rewrite for journal `j`, with the automatic
/// normals they need recomputed. None: rebuild.
fn patch_copy(m: &Mesh, copy: &mut Copy, j: &em::Journal, lo: Vec3, hi: Vec3) -> Option<Vec<(u32, u32)>> {
    let (centre, extent) = norm_box(lo, hi);
    if copy.fixed_normals {
        if j.normals.is_empty() && j.uvs.is_empty() && j.colors.is_empty() {
            return Some(patch_positions(m, copy, &j.verts, centre, extent));
        }
        // ResetNormal or a zero normal makes future positions affect shading.
        copy.fixed_normals = j.normals.iter().all(|&id| usable_normal(m, id));
    }
    let mut corners: Vec<u32> = Vec::new();
    let mut autos: HashSet<u64> = HashSet::new();
    let tri_of = |c: u32| c / 3 * 3;
    for v in &j.verts {
        let Some(cs) = copy.by_vertex.get(v) else { continue };
        for &c in cs {
            let t = tri_of(c);
            for k in t..t + 3 {
                corners.push(k);
                let n = copy.ids[k as usize][1];
                if m.normal_is_auto(n) {
                    autos.insert(n);
                }
            }
        }
    }
    for n in &j.normals {
        if let Some(cs) = copy.by_normal.get(n) {
            corners.extend(cs);
            if m.normal_is_auto(*n) {
                autos.insert(*n);
            }
        }
    }
    // Automatic normals around what moved, from the triangles that use them.
    let mut normal: HashMap<u64, Vec3> = HashMap::with_capacity(autos.len());
    for n in autos {
        // The same smooth normal can be on a face with no moved vertex.
        corners.extend(copy.by_normal.get(&n).into_iter().flatten());
        let v = if copy.polys {
            m.normal_value(n).unwrap_or(Vec3::ZERO)
        } else {
            let mut s = Vec3::ZERO;
            for &c in copy.by_normal.get(&n).into_iter().flatten() {
                let t = tri_of(c) as usize;
                let p = [0, 1, 2].map(|k| m.pos(copy.ids[t + k][0]).unwrap_or(Vec3::ZERO));
                let i = c as usize - t;
                let fnm = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                s += fnm * em::corner_weight(p[i], p[(i + 1) % 3], p[(i + 2) % 3]);
            }
            s.normalize_or_zero()
        };
        normal.insert(n, v);
    }
    corners.sort_unstable();
    corners.dedup();
    for &c in &corners {
        let id = copy.ids[c as usize];
        let t = tri_of(c) as usize;
        let p = [0, 1, 2].map(|k| m.pos(copy.ids[t + k][0]).unwrap_or(Vec3::ZERO));
        let flat = (p[1] - p[0]).cross(p[2] - p[0]);
        let n = normal.get(&id[1]).copied().or_else(|| m.normal_set(id[1]));
        let uv = m.uv(id[2]).unwrap_or(Vec2::ZERO);
        let col = m.color(id[3]).unwrap_or(([1.0; 3], 1.0));
        let pos = p[c as usize - t];
        let flat_n = if n.is_some_and(|n| n.length_squared() > 1e-12) { flat } else { flat.normalize_or_zero() };
        copy.verts[c as usize] = gpu_vertex(pos, n, flat_n, uv, col, copy.tint, centre, extent);
    }
    // Attribute-only edits do not affect the corner's smooth normal.
    let geometry = corners.len();
    for u in &j.uvs {
        let Some(cs) = copy.by_uv.get(u) else { continue };
        let uv = m.uv(*u).unwrap_or(Vec2::ZERO).to_array();
        for &c in cs {
            copy.verts[c as usize].uv = uv;
        }
        corners.extend(cs);
    }
    for id in &j.colors {
        let Some(cs) = copy.by_color.get(id) else { continue };
        let col = m.color(*id).unwrap_or(([1.0; 3], 1.0));
        if !copy.tint && !white(col) {
            return None; // colours appear: every corner's encoding changes
        }
        let color = gpu_color(col, copy.tint);
        for &c in cs {
            copy.verts[c as usize].color = color;
        }
        corners.extend(cs);
    }
    if corners.len() != geometry {
        corners.sort_unstable();
    }
    let mut runs = Vec::new();
    for c in corners {
        append_corner(&mut runs, c);
    }
    Some(runs)
}

/// Once a frame, from the renderer: the live ids whose meshes changed and
/// what to do with each (only ids of meshes edited since the last call are
/// looked at).
pub fn sync_live() -> Vec<(String, LivePatch)> {
    let (changed, dying, released): (Vec<Ref>, HashMap<Ref, SharedMesh>, Vec<String>) =
        live(|l| (l.changed.drain().collect(), std::mem::take(&mut l.dying), std::mem::take(&mut l.released)));
    let mut out = Vec::new();
    live(|l| {
        // Retargeting can release the last user and attach another in the
        // same draw pass. The CPU copy is already gone, so rebuild for it.
        for id in released {
            let users = l.by_id.get(&id).map(Live::parts).unwrap_or_default();
            out.push((id, LivePatch::Rebuild { users, skinned: false }));
        }
        for id in std::mem::take(&mut l.replaced) {
            l.moved.remove(&id);
            let users = l.by_id.get(&id).map(Live::parts).unwrap_or_default();
            out.push((id, LivePatch::Rebuild { users, skinned: true }));
        }
        for (id, changed) in l.moved.drain() {
            let Some(x) = l.by_id.get(&id) else { continue };
            if !x.users.is_empty() {
                if let stream::Stream::Viewing(vertices, _) = &x.stream {
                    out.push((id, LivePatch::Shared(Arc::clone(vertices), changed.change, changed.colors)));
                }
            }
        }
    });
    for em in changed {
        let Some(m) = with(|s| s.meshes.get(&em).cloned()).or_else(|| dying.get(&em).cloned()) else { continue };
        let mut g = lock(&m);
        let j = std::mem::take(&mut g.journal);
        if j.is_empty() {
            continue;
        }
        let m: &Mesh = &g;
        let mut resnap: Vec<String> = Vec::new();
        let mut copies = Vec::new();
        live(|l| {
            *l.edits.entry(em).or_default() += 1;
            let ids = l.of_em.get(&em).cloned().unwrap_or_default();
            for id in ids {
                let Some(x) = l.by_id.get_mut(&id) else { continue };
                if x.skinned && m.skinned() && !j.layout && j.verts.is_empty() && j.normals.is_empty() {
                    // Colours / UVs only: straight into the renderer's copies.
                    let ids = x.skin_ids.get_or_insert_with(|| build_skin_ids(m));
                    // (an id set several times since the last frame counts once)
                    let once = |l: &Vec<u64>| {
                        let mut l = l.clone();
                        l.sort_unstable();
                        l.dedup();
                        l
                    };
                    let mut colors = Vec::new();
                    let q = |v: ([f32; 3], f32)| [quant(v.0[0]), quant(v.0[1]), quant(v.0[2]), quant(v.1)];
                    if j.colors.len() * 2 >= ids.colors {
                        // Most of them: every corner, in order.
                        colors.reserve(ids.corner_color.len());
                        for (k, c) in ids.corner_color.iter().enumerate() {
                            if let Some(v) = m.color(*c) {
                                colors.push((k as u32, q(v)));
                            }
                        }
                    } else {
                        for c in &once(&j.colors) {
                            let Some(v) = m.color(*c) else { continue };
                            colors.extend(ids.by_color.get(c).into_iter().flatten().map(|k| (*k, q(v))));
                        }
                    }
                    let mut uvs = Vec::new();
                    for u in &once(&j.uvs) {
                        let Some(v) = m.uv(*u) else { continue };
                        uvs.extend(ids.by_uv.get(u).into_iter().flatten().map(|k| (*k, v.to_array())));
                    }
                    x.bytes_stale = true;
                    out.push((id, LivePatch::SkinAttrs { users: x.parts(), colors, uvs }));
                    continue;
                }
                if x.skinned != m.skinned() || x.skinned {
                    // Skinned (or became / stopped being): bytes again.
                    x.skinned = m.skinned();
                    x.copy = None;
                    x.skin_ids = None;
                    x.bytes_stale = false;
                    resnap.push(id.clone());
                    out.push((id, LivePatch::Rebuild { users: x.parts(), skinned: true }));
                    continue;
                }
                let Some(copy) = &x.copy else { continue }; // not loaded: built when it is
                if j.layout {
                    x.copy = None;
                    out.push((id, LivePatch::Rebuild { users: x.parts(), skinned: false }));
                } else {
                    copies.push((id, copy.clone(), x.lo, x.hi));
                }
            }
        });
        for id in resnap {
            let (b, lo, hi) = m.to_mesh_bytes();
            live(|l| {
                if let Some(x) = l.by_id.get_mut(&id) {
                    x.lo = lo;
                    x.hi = hi;
                }
            });
            roblox_editor_core::assets::register_generated(&id, b);
        }
        // Never wait for a copy while holding LIVE. Another consumer can
        // find this same copy while it is being shaded and patch it next.
        let mut dense = Vec::new();
        for (id, handle, lo, hi) in &copies {
            let mut copy = lock(handle);
            let moved = escaped(m, &copy, &j, *lo, *hi);
            if !moved && DensePatch::applies(&copy, &j) {
                DensePatch::read(&mut copy, m, &j);
                dense.push((id, handle, copy, *lo, *hi));
                continue;
            }
            let ranges = if moved { None } else { patch_copy(m, &mut copy, &j, *lo, *hi) };
            match ranges {
                Some(runs) if runs.is_empty() => {}
                Some(runs) => {
                    let ranges = runs.into_iter()
                        .map(|(a, b)| (a, copy.verts[a as usize..=b as usize].to_vec()))
                        .collect();
                    if live(|l| l.by_id.get(id).is_some_and(|x| x.still_drawing(handle))) {
                        out.push((id.clone(), LivePatch::Ranges(ranges)));
                    }
                }
                None => live(|l| {
                    let Some(x) = l.by_id.get_mut(id) else { return };
                    if x.still_drawing(handle) {
                        x.copy = None;
                        x.moved_rebuild = moved;
                        let users = x.parts();
                        out.push((id.clone(), LivePatch::Rebuild { users, skinned: false }));
                    }
                }),
            }
        }
        drop(g);
        for (id, handle, mut copy, lo, hi) in dense {
            DensePatch::write(&mut copy, lo, hi);
            let vertices = copy.verts.clone();
            // A release or new build wins. A destroyed mesh still draws
            // its last state even after leaving the live registry.
            if live(|l| l.by_id.get(id).is_none_or(|x| x.still_drawing(handle))) {
                out.push((id.clone(), LivePatch::Ranges(vec![(0, vertices)])));
            }
        }
    }
    for (em, m) in dying {
        drop_live(em, &lock(&m));
    }
    out
}

/// `sync_live` for a renderer in another memory. Triangles keep their original
/// corner layout across bends and UV edits. Topology changes start a new
/// triangle stream. Skinned or variable-size polygon meshes still publish files.
pub(crate) fn publish_meshes() -> Vec<(String, MeshUpdate)> {
    let mut updates = Vec::new();
    let (changed, dying): (Vec<Ref>, HashMap<Ref, SharedMesh>) =
        live(|l| (l.changed.drain().collect(), std::mem::take(&mut l.dying)));
    for em in changed {
        let Some(m) = with(|s| s.meshes.get(&em).cloned()) else { continue };
        let mut m = lock(&m);
        let edits = std::mem::take(&mut m.journal);
        let ids: Vec<String> = live(|l| {
            if !edits.is_empty() {
                *l.edits.entry(em).or_default() += 1;
            }
            let ids = l.of_em.get(&em).cloned().unwrap_or_default();
            ids.into_iter()
                .filter_map(|id| {
                    let x = l.by_id.get_mut(&id)?;
                    if edits.is_empty() && !x.stream.restarting() {
                        return None;
                    }
                    x.skinned = m.skinned();
                    match x.stream.update(&m, &edits, &mut x.lo, &mut x.hi) {
                        stream::Delivery::Packet(update) => updates.push((id, update)),
                        stream::Delivery::Unchanged => {}
                        stream::Delivery::File => return Some(id),
                    }
                    None
                })
                .collect()
        });
        for id in ids {
            let (b, _, _) = m.to_mesh_bytes();
            roblox_editor_core::assets::register_generated(&id, b);
        }
    }
    for (em, m) in dying {
        freeze(em, &lock(&m), Mesh::wire_snapshot);
    }
    updates
}

/// A generated mesh from the scripts' memory, new or edited. Parts already
/// drawn with it are redone (`sync_live`).
pub fn put_mesh(id: &str, bytes: Arc<Vec<u8>>) {
    roblox_editor_core::assets::register_generated(id, bytes);
    if !id.starts_with(MESH_PREFIX) {
        return;
    }
    live(|l| {
        if let Some(x) = l.by_id.get_mut(id) {
            x.skinned = true;
            x.stream = Default::default();
            l.replaced.push(id.to_string());
        } else {
            // (drawn from its bytes, as a skinned one is: the mesh itself is not here)
            l.by_id.insert(id.to_string(), Live {
                em: Ref::none(), lo: Vec3::ZERO, hi: Vec3::ZERO, moved_rebuild: false, edits_at: 0, skinned: true,
                copy: None, stream: Default::default(), users: HashMap::new(), skin_ids: None, bytes_stale: false,
            });
        }
    });
}

/// An EditableImage as another memory needs it; no pixels: it is gone.
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct ImageUpdate {
    object: Ref,
    n: u64,
    gen: u64,
    size: [u32; 2],
    pixels: Option<crate::gui::link::Blob>,
}

/// The images written since `sent` (object → generation) last saw them.
pub fn take_images(sent: &mut HashMap<Ref, u64>) -> Vec<ImageUpdate> {
    with(|s| {
        let mut out = Vec::new();
        sent.retain(|&object, _| {
            let kept = s.images.contains_key(&object);
            if !kept {
                out.push(ImageUpdate { object, n: 0, gen: 0, size: [0; 2], pixels: None });
            }
            kept
        });
        for (&object, img) in &s.images {
            if sent.insert(object, img.gen) != Some(img.gen) {
                let pixels = Some(crate::gui::link::Blob(img.px.clone()));
                out.push(ImageUpdate { object, n: img.n, gen: img.gen, size: [img.w, img.h], pixels });
            }
        }
        out
    })
}

/// The captures `sent` does not name yet, for another memory. Their pictures
/// are generated content, which travels on its own.
pub fn take_captures(sent: &mut HashSet<Ref>) -> Vec<(Ref, String)> {
    with(|s| {
        if s.captures.len() == sent.len() {
            return Vec::new();
        }
        s.captures.iter().filter(|(r, _)| sent.insert(**r)).map(|(r, id)| (*r, id.clone())).collect()
    })
}

/// Another memory's `take_images`. Returns the properties that show one that
/// was here before: they draw again once marked.
pub fn put_images(updates: Vec<ImageUpdate>) -> Vec<(Ref, rbx_dom_weak::Ustr)> {
    if updates.is_empty() {
        return Vec::new();
    }
    with(|s| {
        let mut shown = Vec::new();
        for ImageUpdate { object, n, gen, size: [w, h], pixels } in updates {
            let old = s.images.remove(&object);
            if let Some(old) = &old {
                s.image_by_n.remove(&old.n);
                // (one that is gone is drawn anew everywhere)
                if pixels.is_some() {
                    shown.extend(old.marked());
                } else {
                    shown.extend(old.users.iter().copied());
                }
            }
            let followed = old.as_ref().is_some_and(|o| o.followed);
            let Some(px) = pixels else { continue };
            s.image_by_n.insert(n, object);
            s.images.insert(object, Image { n, w, h, px: px.0, gen, users: old.map(|o| o.users).unwrap_or_default(), followed });
        }
        shown
    })
}

/// A destroyed EditableMesh: its parts keep drawing its last state
/// (Studio), so each live id's bytes are brought up to date and the live
/// bookkeeping goes.
fn drop_live(em: Ref, m: &Mesh) {
    freeze(em, m, |m| roblox_editor_core::assets::paired::Generated::file(Arc::new(m.frozen_bytes())));
}

fn freeze(em: Ref, m: &Mesh, snapshot: fn(&Mesh) -> roblox_editor_core::assets::paired::Generated) {
    let ids = live(|l| {
        let now = l.edits.remove(&em).unwrap_or(0);
        let ids = l.of_em.remove(&em).unwrap_or_default();
        let mut out = Vec::new();
        for id in ids {
            if l.retire_if_unused(&id) {
                continue;
            }
            if let Some(x) = l.by_id.remove(&id) {
                if !x.skinned && !x.users.is_empty() {
                    l.frozen.insert(id.clone(), x.users.values().sum());
                }
                if x.edits_at != now || !m.journal.is_empty() || x.bytes_stale {
                    out.push(id);
                }
            }
        }
        out
    });
    if !ids.is_empty() {
        // All still-owned generations freeze at the same final pose.
        let bytes = snapshot(m);
        live(|l| {
            for id in ids {
                if l.snapshots.contains_key(&id) {
                    roblox_editor_core::assets::register_publication(&id, bytes.clone());
                }
            }
        });
    }
}

/// `em:SetColor(id, Color3)` straight from the namecall fast path
/// (runtime_routes.rs): a per-frame vertex painter calls it thousands of
/// times a frame. False: not an EditableMesh or not its colour id (the
/// normal path answers, with its errors).
pub fn set_color_fast(this: Ref, id: f64, rgb: [f32; 3]) -> bool {
    let Some(m) = with(|s| s.meshes.get(&this).cloned()) else { return false };
    let mut g = lock(&m);
    let was_empty = g.journal.is_empty();
    if !g.set_color_rgb(id, rgb) {
        return false;
    }
    if was_empty && !g.journal.is_empty() {
        drop(g);
        live(|l| l.changed.insert(this));
    }
    true
}

fn forget_asset(r: Ref) {
    let mesh = with(|s| {
        if let Some(img) = s.images.remove(&r) {
            s.image_by_n.remove(&img.n);
        }
        s.meshes.remove(&r)
    });
    if let Some(m) = mesh {
        forget_cage(r);
        let g = lock(&m);
        if g.live {
            if g.journal.is_empty() || !live(|l| l.has_snapshot_owners(r)) {
                drop_live(r, &g);
            } else {
                // The renderer takes the last edits first (sync_live).
                drop(g);
                live(|l| l.dying.insert(r, m));
            }
        }
    }
}

fn mesh_call(lua: &Lua, name: &str, this: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    if name == "Destroy" {
        world(lua)?.editable_budget.release(this);
        forget_asset(this);
        return none();
    }
    let m = with(|s| s.meshes.get(&this).cloned()).ok_or_else(|| rt_err("the EditableMesh was destroyed"))?;
    let mut g = lock(&m);
    // Writers of several elements can fail after changing the first ones.
    // Publish those edits even when the caller catches the error and never
    // writes another value.
    let was_empty = g.journal.is_empty();
    let corners = g.corner_clock;
    let result = em::call(lua, &mut g, name, args);
    let mutated = mutates(name) && (result.is_ok() || name == "BatchSetValues" || g.corner_clock != corners);
    if g.live && mutated {
        // (a journal with entries is already in `changed`: every taker of
        // the journal drains `changed` first, `sync_live`)
        em::note_edit(&mut g, name, args);
        if was_empty && !g.journal.is_empty() {
            drop(g);
            live(|l| l.changed.insert(this));
            note_cage_edit(this);
            return result.map(Option::unwrap_or_default);
        }
    }
    drop(g);
    if mutated {
        note_cage_edit(this);
    }
    result.map(Option::unwrap_or_default)
}

