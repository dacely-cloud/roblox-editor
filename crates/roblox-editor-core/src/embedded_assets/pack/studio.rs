//! The copy of a packed place for Roblox Studio: the same place with its
//! assets as plain files instead of module text.
//!
//! Every reference becomes [`address`], which Studio reads from
//! `content/nexa`. The store becomes a table, `ServerStorage.NexaAssets` with
//! the schema [`TABLE_SCHEMA`]: one Configuration per asset, named by its local
//! id, with the attributes `Kind`, `File` (the name in the folder), `Sha256`
//! (of the source file) and `UploadedId` (empty, or the Roblox id of an
//! upload, which a repack keeps for as long as the file is the same).
//!
//! Scripts that put a reference together (`"rbxassetid://" .. id`) get
//! `ReplicatedStorage.NexaFiles` in place of the text, a value that gives the
//! address when an id is joined to it.
//!
//! Studio shows no such file through a saved SurfaceAppearance, so the
//! [`materials`] leave their parts and are built again in Studio.

mod materials;
mod pieces;
mod previews;

pub(super) use materials::plugin_source;
pub use pieces::{Pieces, Surface};
pub use previews::{write_studio_files, write_studio_kit, StudioKit};
use super::super::{address, is_loader, stores, text, STORE};
use super::{attributes, file_mesh, fit, image_cap, loader_reads, service, sound_format, Source, SourceKind, LOCAL_ID};
use rbx_dom_weak::{
    types::{Attributes, Content, Ref, Variant},
    InstanceBuilder, WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;

/// Value of the table's `Schema` attribute.
pub const TABLE_SCHEMA: &str = "nexa.roblox.files.v1";

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// One asset as a file for Studio's content folder.
pub struct StudioFile {
    pub id: u64,
    pub kind: &'static str,
    /// `<id>-<hash>.<ending>`.
    pub name: String,
    pub bytes: Vec<u8>,
    /// Of the source file, as in the store.
    pub source_sha256: String,
}

impl StudioFile {
    /// The sha256 of the bytes as written.
    pub fn sha256(&self) -> String {
        hex(&self.bytes)
    }
}

/// A picture as Studio reads it: an 8-bit PNG or JPEG goes in as it is unless
/// it is larger than the place allows.
fn picture(source: &Source, bytes: Vec<u8>) -> Result<(Vec<u8>, &'static str), String> {
    use image::{ColorType, ImageDecoder, ImageFormat, ImageReader};
    let bad = |e: image::ImageError| format!("image {}: {e}", source.id);
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|e| format!("image {}: {e}", source.id))?;
    let ending = match reader.format() {
        Some(ImageFormat::Png) => Some("png"),
        Some(ImageFormat::Jpeg) => Some("jpg"),
        _ => None,
    };
    let decoder = reader.into_decoder().map_err(bad)?;
    let (w, h) = decoder.dimensions();
    let plain = matches!(decoder.color_type(), ColorType::L8 | ColorType::La8 | ColorType::Rgb8 | ColorType::Rgba8);
    drop(decoder);
    if let (Some(ending), true) = (ending, plain && w.max(h) <= image_cap(source)) {
        return Ok((bytes, ending));
    }
    let image = fit(image::load_from_memory(&bytes).map_err(bad)?.to_rgba8(), image_cap(source));
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).map_err(bad)?;
    Ok((out.into_inner(), "png"))
}

/// The file of a local asset, or `None` for one that Roblox has under its id.
pub fn studio_file(source: &Source) -> Result<Option<StudioFile>, String> {
    studio_file_from(source, None)
}

/// A retained module keeps its original source identity. As with a
/// converted mesh, StudioFile::sha256 separately hashes the delivered
/// file. A rebuilt module has a different referent and uses its new bytes.
fn studio_file_from(source: &Source, dom: Option<&WeakDom>) -> Result<Option<StudioFile>, String> {
    if source.id < LOCAL_ID {
        return Ok(None);
    }
    let bytes = source.input.read()?.into_owned();
    let source_sha256 = match source.retained() {
        Some(p) if dom.is_some_and(|d| d.get_by_ref(p.module).is_some()) => p.sha256.clone(),
        _ => hex(&bytes),
    };
    let (bytes, ending) = match source.kind {
        SourceKind::Mesh if loader_reads(&bytes) => (bytes, "mesh"),
        SourceKind::Mesh => {
            let mesh = crate::mesh::parse(&bytes).map_err(|e| format!("mesh {}: {e}", source.id))?;
            (if mesh.skin.is_none() { file_mesh(&mesh) } else { bytes }, "mesh")
        }
        SourceKind::Texture | SourceKind::Sprite => picture(source, bytes)?,
        SourceKind::Sound => {
            let ending = sound_format(&bytes).map_err(|e| format!("sound {}: {e}", source.id))?;
            (bytes, ending)
        }
    };
    let name = address::file_name(source.id, &source_sha256, ending).ok_or("an asset has no file name")?;
    Ok(Some(StudioFile { id: source.id, kind: source.kind.name(), name, bytes, source_sha256 }))
}

/// Replaces every reference to an id `to` knows, whichever form it has, and
/// tells `loose` about the known ids that stand without one.
fn rewrite(value: &str, to: &dyn Fn(u64) -> Option<String>, loose: &mut dyn FnMut(u64)) -> Option<String> {
    const FORMS: [&str; 3] = ["rbxassetid://", "roblox.com/asset/?id=", "rbxasset://nexa/"];
    let bytes = value.as_bytes();
    let mut out = String::new();
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at - start < 16 {
            continue;
        }
        let Some((id, new)) = value[start..at].parse().ok().and_then(|id| Some((id, to(id)?))) else { continue };
        let before = &bytes[copied..start];
        let form = FORMS.iter().find(|f| before.len() >= f.len() && before[before.len() - f.len()..].eq_ignore_ascii_case(f.as_bytes()));
        let Some(form) = form else {
            loose(id);
            continue;
        };
        let mut from = start - form.len();
        if *form == FORMS[1] {
            let head = value[copied..from].to_ascii_lowercase();
            let Some(scheme) = ["https://www.", "http://www.", "https://", "http://"].iter().find(|s| head.ends_with(**s)) else { continue };
            from -= scheme.len();
        } else if *form == FORMS[2] {
            let end = bytes[at..].iter().position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))).map_or(bytes.len(), |n| at + n);
            if address::parse(&value[from..end]).is_none() {
                continue;
            }
            at = end;
        }
        out.push_str(&value[copied..from]);
        out.push_str(&new);
        copied = at;
    }
    (copied > 0).then(|| out + &value[copied..])
}

/// Name of the module that joins ids to addresses, under ReplicatedStorage.
const JOINER: &str = "NexaFiles";
/// What a script has in place of `"rbxassetid://"` before `..`.
const JOIN: &str = r#"require(game:GetService("ReplicatedStorage"):WaitForChild("NexaFiles"))"#;
const PLAIN: &str = r#""rbxassetid://""#;

/// The joiner's source up to its rows. An id that is not local, or is an
/// address already, keeps its meaning; digits taken out of an address start
/// with the id.
const JOINER_CODE: &str = r#"-- Joins an asset ID to the address of its file in Roblox Studio's content folder.
local files = {}
local function address(_, id)
	id = tostring(id)
	if string.find(id, "^rbxasset") then
		return id
	end
	for length = 16, math.min(#id, 19) do
		local name = files[string.sub(id, 1, length)]
		if name then
			return "rbxasset://nexa/" .. name
		end
	end
	return "rbxassetid://" .. id
end
"#;

fn joiner(files: &[StudioFile]) -> String {
    let mut code = JOINER_CODE.to_string();
    for file in files {
        code.push_str(&format!("files[\"{}\"] = \"{}\"\n", file.id, file.name));
    }
    code + "return setmetatable({}, { __concat = address })\n"
}

/// Whether an expression may start after `before`: a name or a closing
/// bracket there would make the text an argument.
fn starts_expression(before: &str) -> bool {
    const WORDS: [&str; 8] = ["and", "do", "else", "in", "not", "or", "return", "then"];
    let before = before.trim_end();
    let word = before.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(before, |at| &before[at + 1..]);
    match before.chars().last() {
        Some(')' | ']' | '}' | '"' | '\'' | '`' | '\\') => false,
        _ => word.is_empty() || WORDS.contains(&word),
    }
}

/// Puts [`JOIN`] where a script joins an id to the text of a reference.
fn join_ids(source: &str) -> Option<String> {
    const TEXT: &str = "rbxassetid://";
    let mut out = String::new();
    let mut copied = 0;
    for (at, _) in source.match_indices(TEXT) {
        if at == 0 || at <= copied {
            continue;
        }
        let (quote, rest) = (source.as_bytes()[at - 1], &source[at + TEXT.len()..]);
        let end = source.len() - rest.len();
        let found = match quote {
            b'"' | b'\'' if rest.as_bytes().first() == Some(&quote) => {
                let after = rest[1..].trim_start();
                (after.starts_with("..") && !after.starts_with("...")).then(|| (JOIN.to_string(), end + 1))
            }
            b'`' => rest.strip_prefix('{').and_then(|r| r.split_once("}`")).and_then(|(id, _)| {
                let simple = !id.contains(['{', '}', '`', '\n']);
                simple.then(|| (format!("{JOIN} .. ({id})"), end + 1 + id.len() + 2))
            }),
            _ => None,
        };
        if let Some((new, to)) = found.filter(|_| starts_expression(&source[..at - 1])) {
            out.push_str(&source[copied..at - 1]);
            out.push_str(&new);
            copied = to;
        }
    }
    (copied > 0).then(|| out + &source[copied..])
}

/// Changes the text of every script, and returns whether any was changed.
fn edit_scripts(dom: &mut WeakDom, edit: &dyn Fn(&str) -> Option<String>) -> bool {
    let all: Vec<Ref> = dom.descendants().map(|i| i.referent()).collect();
    let mut changed = false;
    for r in all {
        let source = dom.get_by_ref_mut(r).and_then(|i| i.properties.get_mut(&"Source".into()));
        if let Some(Variant::String(source)) = source {
            if let Some(new) = edit(source) {
                *source = new;
                changed = true;
            }
        }
    }
    changed
}

/// Rewrites every reference in properties, attributes and scripts. Returns the
/// ids that stand in a script without a reference.
fn rewrite_all(dom: &mut WeakDom, to: &dyn Fn(u64) -> Option<String>) -> Vec<String> {
    let mut loose = BTreeSet::new();
    let all: Vec<Ref> = dom.descendants().map(|i| i.referent()).collect();
    for r in all {
        let Some(inst) = dom.get_by_ref_mut(r) else { continue };
        for (key, value) in inst.properties.iter_mut() {
            let script = key.as_str() == "Source";
            let mut note = |id| {
                if script {
                    loose.insert(id);
                }
            };
            match value {
                Variant::Content(c) => {
                    if let Some(new) = c.as_uri().and_then(|s| rewrite(s, to, &mut note)) {
                        *c = Content::from_uri(new);
                    }
                }
                Variant::ContentId(c) => {
                    if let Some(new) = rewrite(c.as_str(), to, &mut note) {
                        *c = new.into();
                    }
                }
                Variant::String(s) => {
                    if let Some(new) = rewrite(s, to, &mut note) {
                        *s = new;
                    }
                }
                Variant::Attributes(a) => {
                    let mut changed = Vec::new();
                    for (name, value) in a.iter() {
                        let text = match value {
                            Variant::String(s) => Some(s.as_str()),
                            Variant::BinaryString(b) => std::str::from_utf8(b.as_ref()).ok(),
                            _ => None,
                        };
                        if let Some(new) = text.and_then(|s| rewrite(s, to, &mut note)) {
                            changed.push((name.clone(), new));
                        }
                    }
                    for (name, new) in changed {
                        a.insert(name, Variant::String(new));
                    }
                }
                _ => {}
            }
        }
    }
    loose.into_iter().map(|id: u64| id.to_string()).collect()
}

/// The uploaded ids a place already knows, by local id and source hash, from
/// its store or its table.
pub(super) fn uploads(dom: &WeakDom) -> HashMap<(u64, String), String> {
    let mut found = HashMap::new();
    for folder in stores(dom).into_iter().chain(tables(dom)) {
        for row in dom.get_by_ref(folder).into_iter().flat_map(|f| f.children()).filter_map(|&r| dom.get_by_ref(r)) {
            if let (Ok(id), Some(sha), Some(uploaded)) = (row.name.parse(), text(row, "Sha256"), text(row, "UploadedId")) {
                if !uploaded.is_empty() {
                    found.insert((id, sha.to_string()), uploaded.to_string());
                }
            }
        }
    }
    found
}

/// The sha256 of the source file of every stored asset.
pub fn source_hashes(dom: &WeakDom) -> HashMap<u64, String> {
    let rows = stores(dom).into_iter().filter_map(|r| dom.get_by_ref(r)).flat_map(|f| f.children());
    rows.filter_map(|&r| dom.get_by_ref(r))
        .filter_map(|row| Some((row.name.parse().ok()?, text(row, "Sha256")?.to_string())))
        .collect()
}

/// The table and the joiner of a Studio copy.
fn tables(dom: &WeakDom) -> Vec<Ref> {
    let tops = dom.root().children().iter().filter_map(|&r| dom.get_by_ref(r));
    tops.flat_map(|top| top.children().iter().copied())
        .filter(|&r| dom.get_by_ref(r).is_some_and(|i| text(i, "Schema") == Some(TABLE_SCHEMA)))
        .collect()
}

/// Gives a place that uses Studio addresses its local ids back, so a packed
/// place always has one form.
pub(super) fn from_studio(dom: &mut WeakDom, sources: &mut Vec<Source>) {
    materials::give_back(dom);
    previews::remove_mirrors(dom, sources);
    pieces::forget(dom, sources);
    let old = tables(dom);
    super::remove(dom, old);
    edit_scripts(dom, &|source| source.contains(JOIN).then(|| source.replace(JOIN, PLAIN)));
    rewrite_all(dom, &|id| (id >= LOCAL_ID).then(|| format!("rbxassetid://{id}")));
}

/// Turns a packed place into the copy for Studio. `files` are the written
/// files; their bytes are not read. Returns the ids that stand in a script of a
/// place where nothing joins them to a reference in a form known here; Studio
/// may not find those.
pub fn studio_copy(dom: &mut WeakDom, files: &[StudioFile]) -> Vec<String> {
    let materials = materials::take(dom, |_, _| {});
    complete(dom, files, materials)
}

fn complete(dom: &mut WeakDom, files: &[StudioFile], materials: Option<InstanceBuilder>) -> Vec<String> {
    let uploads = uploads(dom);
    let old = stores(dom)
        .into_iter()
        .chain(dom.descendants().filter(|i| is_loader(i)).map(|i| i.referent()))
        .collect();
    super::remove(dom, old);
    let names: HashMap<u64, &str> = files.iter().map(|f| (f.id, f.name.as_str())).collect();
    let joined = edit_scripts(dom, &join_ids);
    if let Some(folder) = materials {
        materials::put(dom, folder);
    }
    super::modules_first(dom);
    let mut loose = rewrite_all(dom, &|id| Some(format!("rbxasset://{}/{}", address::FOLDER, names.get(&id)?)));
    let row = |file: &StudioFile| -> Attributes {
        let uploaded = uploads.get(&(file.id, file.source_sha256.clone())).cloned().unwrap_or_default();
        attributes(&[
            ("Kind", Variant::String(file.kind.into())),
            ("File", Variant::String(file.name.clone())),
            ("Sha256", Variant::String(file.source_sha256.clone())),
            ("UploadedId", Variant::String(uploaded)),
        ])
    };
    let mut table = InstanceBuilder::new("Folder")
        .with_name(STORE)
        .with_property("Attributes", attributes(&[("Schema", Variant::String(TABLE_SCHEMA.into()))]));
    for file in files {
        table = table.with_child(InstanceBuilder::new("Configuration").with_name(file.id.to_string()).with_property("Attributes", row(file)));
    }
    let parent = service(dom, "ServerStorage");
    dom.insert(parent, table);
    if joined {
        loose.clear();
        let parent = service(dom, "ReplicatedStorage");
        let module = InstanceBuilder::new("ModuleScript")
            .with_name(JOINER)
            .with_property("Source", Variant::String(joiner(files)))
            .with_property("Attributes", attributes(&[("Schema", Variant::String(TABLE_SCHEMA.into()))]));
        dom.insert(parent, module);
    }
    loose
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: u64 = 8812345678901234;

    fn to(id: u64) -> Option<String> {
        (id == ID).then(|| "NEW".into())
    }

    #[test]
    fn every_form_of_a_reference_is_rewritten() {
        let mut loose = Vec::new();
        let mut run = |s: &str| rewrite(s, &to, &mut |id| loose.push(id));
        assert_eq!(run("rbxassetid://8812345678901234").as_deref(), Some("NEW"));
        assert_eq!(run("http://www.roblox.com/asset/?id=8812345678901234").as_deref(), Some("NEW"));
        assert_eq!(run("rbxasset://nexa/8812345678901234-0123456789abcdef.png").as_deref(), Some("NEW"));
        assert_eq!(
            run("a = \"rbxassetid://8812345678901234\" b = 'rbxassetid://8812345678901234' -- é").as_deref(),
            Some("a = \"NEW\" b = 'NEW' -- é")
        );
        assert_eq!(run("rbxassetid://88123456789012345"), None);
        assert_eq!(run("rbxassetid://913402848"), None);
        assert_eq!(run("rbxasset://nexa/8812345678901234-x/../y"), None);
        assert_eq!(run("local id = 8812345678901234"), None);
        assert_eq!(loose, vec![ID]);
    }

    #[test]
    fn scripts_that_join_ids_ask_the_joiner() {
        let same = |s: &str| assert_eq!(join_ids(s), None, "{s}");
        let joins = |s: &str, want: &str| assert_eq!(join_ids(s).unwrap().replace(JOIN, "J"), want);
        joins("s.SoundId = \"rbxassetid://\" .. id", "s.SoundId = J .. id");
        joins("return 'rbxassetid://'..id", "return J..id");
        joins("x = if a then \"rbxassetid://\" .. a else \"rbxassetid://\" .. b", "x = if a then J .. a else J .. b");
        joins("f(a, `rbxassetid://{t.id}`, 1)", "f(a, J .. (t.id), 1)");
        same("s.SoundId = \"rbxassetid://123\"");
        same("id = string.gsub(id, \"rbxassetid://\", \"\")");
        same("f\"rbxassetid://\" .. id");
        same("code = \"a = \\\"rbxassetid://\\\" .. id\"");
        same("`rbxassetid://{a}{b}`");
    }
}
