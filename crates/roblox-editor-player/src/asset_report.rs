//! The asset report (round 23): every image and mesh a place's properties
//! name, and whether Roblox editor shows it. `ROBLOX_EDITOR_ASSET_REPORT=FILE` writes
//! it as JSON at each harness screenshot; tools/fidelity puts it in the
//! place's report so a texture that stops loading shows up.
//!
//! Per id: `loaded`; `failed` with why (`not fetched: …` — the download's
//! error, e.g. Roblox asking for a signed-in session — or `not decoded: …`);
//! `downloading`; or `not requested` (the property is never read by the
//! renderer: a Roblox editor gap).

use std::collections::BTreeMap;

use rbx_dom_weak::types::Variant;
use serde_json::{json, Value};

use crate::game::Game;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Image,
    Mesh,
}

/// How many parts `Game::undrawn` names.
const UNDRAWN_ROWS: usize = 16;

/// The content properties the report follows: (property, kind).
fn kind_of(prop: &str) -> Option<Kind> {
    Some(match prop {
        "MeshId" | "MeshID" => Kind::Mesh,
        "TextureID" | "TextureId" | "Texture" | "Image" | "ColorMap" | "NormalMap" | "MetalnessMap"
        | "RoughnessMap" | "ShirtTemplate" | "PantsTemplate" | "Graphic" | "Face" | "SkyboxBk" | "SkyboxDn"
        | "SkyboxFt" | "SkyboxLf" | "SkyboxRt" | "SkyboxUp" | "SunTextureId" | "MoonTextureId"
        | "HoverImage" | "PressedImage" | "ColorMapContent" | "TextureContent" | "ImageContent"
        | "MeshContent" => {
            if prop == "MeshContent" {
                Kind::Mesh
            } else {
                Kind::Image
            }
        }
        _ => return None,
    })
}

/// Workspace.Model.Part, as GetFullName.
fn full_name(doc: &roblox_editor_core::doc::Document, r: rbx_dom_weak::types::Ref) -> String {
    let root = doc.dom.root_ref();
    let mut names = Vec::new();
    let mut at = r;
    while at != root {
        let Some(i) = doc.dom.get_by_ref(at) else { break };
        names.push(i.name.clone());
        at = i.parent();
    }
    names.reverse();
    names.join(".")
}

fn content_str(v: &Variant) -> Option<String> {
    let s = match v {
        Variant::Content(c) => c.as_uri()?.to_string(),
        Variant::ContentId(c) => c.as_str().to_string(),
        Variant::String(s) => s.clone(),
        _ => return None,
    };
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

impl Game {
    /// The report as JSON (the open DataModel; in Play the server's, whose
    /// parts are what both sides draw).
    pub fn asset_report(&self) -> Value {
        // id -> (kind, users "Class.Prop" -> count, an example path)
        let mut ids: BTreeMap<String, (Kind, BTreeMap<String, u32>, String)> = BTreeMap::new();
        for inst in self.doc.dom.descendants() {
            for (name, v) in &inst.properties {
                let Some(kind) = kind_of(name.as_str()) else { continue };
                let Some(id) = content_str(v) else { continue };
                let e = ids.entry(id).or_insert_with(|| (kind, BTreeMap::new(), full_name(&self.doc, inst.referent())));
                *e.1.entry(format!("{}.{}", inst.class, name)).or_default() += 1;
            }
        }
        let mut rows = Vec::new();
        let mut summary: BTreeMap<&str, BTreeMap<String, u32>> = BTreeMap::new();
        for (id, (kind, users, example)) in &ids {
            // (images: the 3D view's textures, else the GUI's, which
            // ParticleEmitter / Beam / Trail textures load through: round 26)
            let state = match kind {
                Kind::Mesh => self.meshes.state(id),
                Kind::Image => self.textures.state(id).or_else(|| self.gui.image_state(id)),
            };
            let (status, why) = status_of(
                state,
                self.assets.why_not(id),
                roblox_editor_core::assets::content_fetch_status(id),
            );
            let k = if *kind == Kind::Mesh { "mesh" } else { "image" };
            *summary.entry(k).or_default().entry(status.to_string()).or_default() += 1;
            rows.push(json!({
                "id": id,
                "kind": k,
                "status": status,
                "why": why,
                "users": users,
                "example": example,
            }));
        }
        json!({ "summary": summary, "ids": rows })
    }

    /// The visible parts that the last frame drew without their mesh or their
    /// texture: a picture shows nothing (or a grey shape) where they stand,
    /// which nobody can tell from a part that isn't there. Empty when the
    /// picture is whole. Rows of part, what it lacks, id and why, then how
    /// many more there are.
    pub fn undrawn(&self) -> Vec<Value> {
        let mut rows = Vec::new();
        let mut more = 0;
        for part in &self.scene.parts {
            if part.draw.alpha <= 0.0 || roblox_editor_render::wrap::is_layered_handle(&self.doc, part.r) {
                continue;
            }
            let mesh = part.mesh_asset.as_ref().filter(|_| !self.draw_cache.has_mesh(part.r)).map(|mesh| {
                ("mesh", &mesh.id, self.meshes.state(&mesh.id))
            });
            let texture = || {
                let id = part.texture_id.as_ref()?;
                let state = self.textures.state(id);
                (!matches!(state, Some(Ok(())))).then_some(("texture", id, state))
            };
            let Some((lacks, id, state)) = mesh.or_else(texture) else { continue };
            if rows.len() == UNDRAWN_ROWS {
                more += 1;
                continue;
            }
            let why = match state {
                Some(Err(why)) => why,
                _ => self.assets.why_not(id).unwrap_or_else(|| "still loading".into()),
            };
            rows.push(json!({
                "part": full_name(&self.doc, part.r),
                "lacks": lacks,
                "id": id,
                "why": why.chars().take(160).collect::<String>(),
            }));
        }
        if more > 0 {
            rows.push(json!({ "more": more }));
        }
        rows
    }

    /// ROBLOX_EDITOR_ASSET_REPORT: write the report (called at each harness shot).
    pub fn write_asset_report(&self) {
        let Some(path) = std::env::var_os("ROBLOX_EDITOR_ASSET_REPORT") else { return };
        let r = self.asset_report();
        let _ = std::fs::write(path, serde_json::to_string_pretty(&r).unwrap_or_default());
    }
}

/// An id's report status from the view's own state, else the place asset
/// store's (`why_not`), else the shared fetch status
/// (`assets::content_fetch_status`: 1 fetching, 2 fetched, 3 failed). The
/// last covers what loads outside the view's caches: layered garments'
/// meshes and cages (wrap.rs) and SurfaceAppearance PBR maps (matpack.rs),
/// which read as "not requested" while drawn.
fn status_of(
    state: Option<Result<(), String>>,
    why_not: Option<String>,
    fetch: u8,
) -> (&'static str, Option<String>) {
    match state {
        Some(Ok(())) => ("loaded", None),
        Some(Err(w)) => ("failed", Some(w)),
        None => match why_not {
            Some(w) if w == "still downloading" => ("downloading", None),
            Some(w) => ("failed", Some(format!("not fetched: {w}"))),
            None => match fetch {
                1 => ("downloading", None),
                2 => ("loaded", None),
                3 => ("failed", Some("not fetched".to_string())),
                _ => ("not requested", None),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::status_of;

    #[test]
    fn an_id_loaded_outside_the_view_caches_reports_its_fetch() {
        assert_eq!(status_of(None, None, 2).0, "loaded");
        assert_eq!(status_of(None, None, 1).0, "downloading");
        assert_eq!(status_of(None, None, 3).0, "failed");
        assert_eq!(status_of(None, None, 0).0, "not requested");
        // The view's own state wins.
        assert_eq!(status_of(Some(Err("bad".into())), None, 2), ("failed", Some("bad".into())));
    }
}
