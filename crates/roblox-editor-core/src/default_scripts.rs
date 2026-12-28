//! Roblox's default player and character scripts, inserted at Play the way
//! Studio does it (checked in an offline Studio: the client's PlayerScripts and the
//! character after Play start, source lengths matched file by file).
//!
//! Nothing is copied into Roblox editor: the scripts are read at Play start from
//! the Studio install (read only), found as `ROBLOX_EDITOR_STUDIO_DIR`, else an
//! up-to-date Studio on this machine (Vinegar's newest version folder: it
//! updates itself, so its scripts are the ones Studio runs today), else the
//! folder the default content link (`~/.local/share/roblox-editor/content`) points
//! into, else the copy Roblox editor downloaded from Roblox's CDN
//! (`~/.local/share/roblox-editor/studio`, see studio_content.rs), else
//! `~/.local/share/roblox-editor/studio`.
//!
//! Which player scripts a place gets is `Workspace.PlayerScriptsUseInput-
//! ActionSystem` (Enum.RolloutState Default / Disabled / Enabled), read as
//! Roblox's client reads it today (`input_action_system_on`):
//!
//! - Enabled — the Input Action System layout (checked in Vinegar's Studio
//!   0.747 at Play): `StarterPlayer.PlayerModule` (ModuleScript tree with
//!   CameraModule, ControlModule, PlayerModuleInternal …, the Scripts
//!   PlayerScriptsLoader (RunContext Client) and InputSetup (RunContext
//!   Server), and the `InputContexts` folder of InputContext / InputAction /
//!   InputBinding objects the modules read their input from), and
//!   StarterPlayerScripts.`RbxCharacterSounds`. The tree is the install's
//!   own project file, `ExtraContent/scripts/PlayerScripts/PlayerScripts.rbxp`.
//!   Studio 0.748 and later reference an external `InputContexts.rbxp` subtree.
//!   `StarterPlayer.CreateDefaultPlayerModule` false (a forked module) leaves
//!   the PlayerModule out.
//! - Default and Disabled — the classic layout, the one every place without
//!   the opt-in gets in Roblox's client: the rollout's phase 1 (through
//!   2026; phase 2 — Default meaning Enabled — early 2027; devforum "Input
//!   Action System: PlayerScripts rollout", t/4678416) resolves Default to
//!   Disabled, so a live Baseplate's `Player.PlayerScripts` holds
//!   `PlayerScriptsLoader`, `PlayerModule` and `RbxCharacterSounds`, and
//!   games `require(PlayerScripts.PlayerModule):GetControls()`.
//!   StarterPlayerScripts gets `PlayerScriptsLoader` (LocalScript),
//!   `PlayerModule` (ModuleScript tree: CameraModule, ControlModule,
//!   CommonUtils — `OldPlayerScripts.rbxp`'s tree) and `RbxCharacterSounds`
//!   (LocalScript + AtomicBinding), from
//!   `ExtraContent/scripts/PlayerScripts/StarterPlayerScripts` and
//!   `StarterPlayerScriptsCommon`; the client copies them into
//!   `Player.PlayerScripts` at join (play.rs). The same layout serves an
//!   install without the project file. `mech::PLAYER_SCRIPTS_DEFAULT_IAS` is
//!   where Default flips when Roblox's phase 2 comes.
//! - Each new character gets `Health` (Script,
//!   `content/avatar/scripts/humanoidHealthRegenScript.rbxmx`) and `Animate`
//!   (LocalScript with its animation values: R15
//!   `content/avatar/scripts/humanoidAnimateR15_DEPRECATED_20260813.rbxm`,
//!   R6 `content/avatar/scripts/humanoidAnimatePlayEmote.rbxm`).
//!
//! A place's own script of the same name in the destination wins. In the
//! Input Action System layout a custom module in StarterPlayerScripts can
//! coexist with the default module under StarterPlayer. A place that forked
//! the old character `Sound` script (StarterCharacterScripts) keeps its
//! sounds and gets no RbxCharacterSounds (`own_character_sounds`).

use std::path::{Path, PathBuf};

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{InstanceBuilder, WeakDom};

use crate::doc::Document;
use crate::rig_type::RigType;

const VFS_STUDIO_ROOT: &str = "/__studio_vfs__";

/// All usable Studio install roots in priority order. Complete installs (those
/// with `ReflectionMetadata.xml`) are ordered ahead of incomplete ones so a
/// partial download (e.g. an interrupted Vinegar update) never shadows a
/// complete Studio directory.
pub fn studio_dirs() -> Vec<PathBuf> {
    if crate::studio_vfs::is_loaded() {
        return vec![PathBuf::from(VFS_STUDIO_ROOT)];
    }
    let has = |p: &Path| {
        let ps = p.join("ExtraContent/scripts/PlayerScripts");
        ps.join("PlayerScripts.rbxp").is_file()
            || ps.join("StarterPlayerScripts/PlayerModule.lua").is_file()
            || ps.join("StarterPlayerScripts/PlayerScriptsLoader.lua").is_file()
    };
    if let Ok(p) = std::env::var("ROBLOX_EDITOR_STUDIO_DIR") {
        let p = PathBuf::from(p);
        return has(&p).then_some(p).into_iter().collect();
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };
    // Vinegar's Studio (kept current by Vinegar): newest version folders first.
    let versions = crate::paths::home().join(".var/app/org.vinegarhq.Vinegar/data/vinegar/versions");
    if let Ok(rd) = std::fs::read_dir(&versions) {
        let mut dirs: Vec<(Option<std::time::SystemTime>, PathBuf)> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| has(p))
            .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).ok(), p))
            .collect();
        dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, p) in dirs {
            push(p);
        }
    }
    // The person's content link usually points at Studio's own content/.
    if let Ok(target) = std::fs::canonicalize(crate::paths::data().join("roblox-editor/content")) {
        if let Some(root) = target.parent() {
            if has(root) {
                push(root.to_path_buf());
            }
        }
    }
    // Roblox Studio installed on this Mac (RobloxStudio.app).
    if let Some(d) = crate::paths::installed_studio() {
        push(d);
    }
    // Studio's content downloaded by Roblox editor itself (studio_content.rs).
    if let Some(d) = crate::studio_content::installed() {
        if has(&d) {
            push(d);
        }
    }
    let bundled = crate::paths::data().join("roblox-editor/studio");
    if has(&bundled) {
        push(bundled);
    }
    prioritize_complete_studio_dirs(candidates)
}

fn prioritize_complete_studio_dirs(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let (mut complete, incomplete): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|p| p.join("ReflectionMetadata.xml").is_file());
    complete.extend(incomplete);
    complete
}

/// The Studio install the default scripts are read from.
pub fn studio_dir() -> Option<PathBuf> {
    studio_dirs().into_iter().next()
}

const PLAYER_SCRIPTS: &str = "ExtraContent/scripts/PlayerScripts";

/// A child by name (Document::find_child matches the class).
pub fn child_named(doc: &Document, parent: Ref, name: &str) -> Option<Ref> {
    let p = doc.dom.get_by_ref(parent)?;
    p.children()
        .iter()
        .copied()
        .find(|c| doc.dom.get_by_ref(*c).is_some_and(|i| i.name == name))
}

/// Whether the place brought its own character sounds, so Roblox's
/// RbxCharacterSounds stays out: a `RbxCharacterSounds` of its own in
/// StarterPlayerScripts (Roblox's rule: a same-named object there replaces
/// the default) or in StarterCharacterScripts (a game that put it there
/// meant the same, and both would play every sound twice), or a fork of the
/// old character `Sound` script in StarterCharacterScripts or its
/// StarterCharacter — "you won't get the new system if you forked the old
/// one" (Roblox staff, devforum "Sound script changes", t/373132).
pub fn own_character_sounds(doc: &Document, sp: Ref, sps: Ref) -> bool {
    if child_named(doc, sps, "RbxCharacterSounds").is_some() {
        return true;
    }
    let scs = doc.find_child(sp, "StarterCharacterScripts");
    let starter = child_named(doc, sp, "StarterCharacter");
    scs.is_some_and(|scs| ["RbxCharacterSounds", "Sound"].iter().any(|n| child_named(doc, scs, n).is_some()))
        || starter.is_some_and(|m| child_named(doc, m, "Sound").is_some())
}

fn vfs_rel(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    s.strip_prefix(VFS_STUDIO_ROOT)
        .map(|r| r.trim_start_matches('/').to_string())
}

fn read(path: &Path) -> Option<String> {
    if let Some(rel) = vfs_rel(path) {
        return crate::studio_vfs::read_studio_text(&rel);
    }
    std::fs::read_to_string(path).ok()
}

fn script(class: &str, name: &str, source: String) -> InstanceBuilder {
    InstanceBuilder::new(class)
        .with_name(name)
        .with_property("Source", Variant::String(source))
}

/// A Rojo-style folder of `.lua` files: `X.lua` next to a folder `X` is a
/// ModuleScript with the folder's contents as children; a folder alone is a
/// Folder. `*.spec.lua` test files are left out (Studio leaves them out too).
fn module_children(dir: &Path) -> Vec<InstanceBuilder> {
    if let Some(rel) = vfs_rel(dir) {
        let entries = crate::studio_vfs::list_dir(&rel);
        let mut out = Vec::new();
        for (file, is_dir) in &entries {
            if !is_dir {
                let Some(stem) = file.strip_suffix(".lua") else {
                    continue;
                };
                if stem.ends_with(".spec") {
                    continue;
                }
                let child_path = dir.join(file);
                let Some(src) = read(&child_path) else { continue };
                let mut b = script("ModuleScript", stem, src);
                let sub = dir.join(stem);
                if crate::studio_vfs::has_studio_dir(&vfs_rel(&sub).unwrap_or_default()) {
                    b = b.with_children(module_children(&sub));
                }
                out.push(b);
            } else if !entries.iter().any(|(f, d)| !d && f == &format!("{file}.lua")) {
                out.push(
                    InstanceBuilder::new("Folder")
                        .with_name(file)
                        .with_children(module_children(&dir.join(file))),
                );
            }
        }
        return out;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    let mut out = Vec::new();
    for p in &entries {
        let Some(file) = p.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if p.is_file() {
            let Some(stem) = file.strip_suffix(".lua") else {
                continue;
            };
            if stem.ends_with(".spec") {
                continue;
            }
            let Some(src) = read(p) else { continue };
            let mut b = script("ModuleScript", stem, src);
            let sub = dir.join(stem);
            if sub.is_dir() {
                b = b.with_children(module_children(&sub));
            }
            out.push(b);
        } else if p.is_dir() && !dir.join(format!("{file}.lua")).is_file() {
            out.push(
                InstanceBuilder::new("Folder")
                    .with_name(file)
                    .with_children(module_children(p)),
            );
        }
    }
    out
}

/// The PlayerModule tree (StarterPlayerScripts/PlayerModule.module*).
fn player_module(root: &Path) -> Option<InstanceBuilder> {
    let base = root.join(PLAYER_SCRIPTS).join("StarterPlayerScripts");
    let src = read(&base.join("PlayerModule.module.lua"))?;
    Some(
        script("ModuleScript", "PlayerModule", src)
            .with_children(module_children(&base.join("PlayerModule.module"))),
    )
}

/// An instance of the install's PlayerScripts project (PlayerScripts.rbxp).
struct Node {
    name: String,
    class: String,
    props: Vec<(String, Variant)>,
    children: Vec<Node>,
}

impl Node {
    fn new(name: &str, class: &str) -> Node {
        Node { name: name.to_string(), class: class.to_string(), props: Vec::new(), children: Vec::new() }
    }

    fn set(&mut self, k: &str, v: Variant) {
        self.props.retain(|(n, _)| n != k);
        self.props.push((k.to_string(), v));
    }

    fn builder(self) -> InstanceBuilder {
        let mut b = InstanceBuilder::new(self.class.as_str()).with_name(self.name.as_str());
        for (k, v) in self.props {
            b = b.with_property(k.as_str(), v);
        }
        b.with_children(self.children.into_iter().map(Node::builder))
    }
}

/// A script file as Studio's project makes it (the live tree, see the module
/// docs): `X.client.lua` a Script with RunContext Client, `X.server.lua` a
/// Script with RunContext Server, `X.lua` a ModuleScript. (stem, class, RunContext)
fn script_kind(file: &str) -> Option<(&str, &'static str, Option<u32>)> {
    let stem = file.strip_suffix(".lua").or_else(|| file.strip_suffix(".luau"))?;
    if stem.ends_with(".spec") {
        return None;
    }
    if let Some(s) = stem.strip_suffix(".client") {
        Some((s, "Script", Some(2)))
    } else if let Some(s) = stem.strip_suffix(".server") {
        Some((s, "Script", Some(1)))
    } else {
        Some((stem, "ModuleScript", None))
    }
}

fn script_node(name: &str, class: &str, run_context: Option<u32>, source: String) -> Node {
    let mut n = Node::new(name, class);
    n.set("Source", Variant::String(source));
    if let Some(rc) = run_context {
        n.set("RunContext", Variant::Enum(rbx_dom_weak::types::Enum::from_u32(rc)));
    }
    n
}

/// A file or folder of the project as an instance: a folder with an
/// `init*.lua` is that script with the rest as children, else a Folder.
fn path_node(p: &Path, name: &str) -> Option<Node> {
    if let Some(rel) = vfs_rel(p) {
        if crate::studio_vfs::read_studio(&rel).is_some() {
            let (_, class, rc) = script_kind(p.file_name()?.to_str()?)?;
            return Some(script_node(name, class, rc, read(p)?));
        }
        if !crate::studio_vfs::has_studio_dir(&rel) {
            return None;
        }
        let entries = crate::studio_vfs::list_dir(&rel);
        let init = entries.iter().find_map(|(f, is_dir)| {
            if *is_dir { return None; }
            let (stem, class, rc) = script_kind(f)?;
            (stem == "init").then(|| (p.join(f), class, rc))
        });
        let mut node = match &init {
            Some((file, class, rc)) => script_node(name, class, *rc, read(file)?),
            None => Node::new(name, "Folder"),
        };
        for (f, is_dir) in &entries {
            let child_path = p.join(f);
            if init.as_ref().is_some_and(|(fp, _, _)| fp == &child_path) {
                continue;
            }
            let child = if *is_dir {
                path_node(&child_path, f)
            } else {
                script_kind(f).and_then(|(stem, _, _)| path_node(&child_path, stem))
            };
            node.children.extend(child);
        }
        return Some(node);
    }
    if p.is_file() {
        let (_, class, rc) = script_kind(p.file_name()?.to_str()?)?;
        return Some(script_node(name, class, rc, read(p)?));
    }
    let rd = std::fs::read_dir(p).ok()?;
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    let init = entries.iter().find_map(|e| {
        let f = e.file_name()?.to_str()?;
        let (stem, class, rc) = script_kind(f)?;
        (e.is_file() && stem == "init").then(|| (e.clone(), class, rc))
    });
    let mut node = match &init {
        Some((file, class, rc)) => script_node(name, class, *rc, read(file)?),
        None => Node::new(name, "Folder"),
    };
    for e in &entries {
        if init.as_ref().is_some_and(|(f, _, _)| f == e) {
            continue;
        }
        let Some(f) = e.file_name().and_then(|f| f.to_str()) else { continue };
        let child = if e.is_dir() {
            path_node(e, f)
        } else {
            script_kind(f).and_then(|(stem, _, _)| path_node(e, stem))
        };
        node.children.extend(child);
    }
    Some(node)
}

/// Read the instance tree from a Studio project, including standalone subtrees.
fn project_tree(path: &Path) -> Result<serde_json::Value, String> {
    let source = if let Some(rel) = vfs_rel(path) {
        crate::studio_vfs::read_studio_text(&rel)
            .ok_or_else(|| format!("{}: not in studio bundle", path.display()))?
    } else {
        std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?
    };
    let mut json: serde_json::Value =
        serde_json::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))?;
    json.pointer_mut("/instanceHierarchy/tree")
        .filter(|tree| tree.is_object())
        .map(std::mem::take)
        .ok_or_else(|| format!("{}: missing instanceHierarchy.tree", path.display()))
}

/// Resolve a project node's source before applying its local overrides.
fn project_node(
    name: &str,
    j: &serde_json::Value,
    base: &Path,
    includes: usize,
) -> Result<Node, String> {
    let mut node = match j.get("$path") {
        Some(p) => {
            let path = base.join(p.as_str().ok_or_else(|| format!("{name}: invalid $path"))?);
            if path.extension().is_some_and(|ext| ext == "rbxp") {
                if includes >= 32 {
                    return Err(format!("{}: too many nested project references", path.display()));
                }
                let tree = project_tree(&path)?;
                project_node(name, &tree, path.parent().unwrap_or(base), includes + 1)?
            } else {
                path_node(&path, name)
                    .ok_or_else(|| format!("{}: cannot load project node {name}", path.display()))?
            }
        }
        None => Node::new(
            name,
            if name == "StarterPlayerScripts" { "StarterPlayerScripts" } else { "Folder" },
        ),
    };
    apply_project(&mut node, j, base, includes)?;
    Ok(node)
}

fn apply_project(
    node: &mut Node,
    j: &serde_json::Value,
    base: &Path,
    includes: usize,
) -> Result<(), String> {
    let o = j.as_object().ok_or_else(|| format!("{}: expected a project node", node.name))?;
    if let Some(c) = o.get("$className").and_then(|c| c.as_str()) {
        node.class = c.to_string();
    }
    if let Some(props) = o.get("$properties").and_then(|p| p.as_object()) {
        for (k, v) in props {
            if let Ok((name, val)) = crate::project_values::resolve(&node.class, k, v) {
                node.set(&name, val);
            }
        }
    }
    for (k, v) in o {
        if k.starts_with('$') {
            continue;
        }
        match node.children.iter_mut().find(|c| c.name == *k) {
            Some(child) if v.get("$path").is_some() => *child = project_node(k, v, base, includes)?,
            Some(child) => apply_project(child, v, base, includes)?,
            None => node.children.push(project_node(k, v, base, includes)?),
        }
    }
    Ok(())
}

/// Studio's current player scripts: what PlayerScripts.rbxp puts under
/// StarterPlayer (PlayerModule, StarterPlayerScripts' children).
fn project_starter_player(path: &Path, base: &Path) -> Result<Node, String> {
    let tree = project_tree(path)?;
    let starter = tree.get("StarterPlayer")
        .ok_or_else(|| format!("{}: missing StarterPlayer", path.display()))?;
    let sp = project_node("StarterPlayer", starter, base, 0)?;
    let has_loader = sp.children.iter().any(|module| {
        module.name == "PlayerModule" && module.class == "ModuleScript"
            && module.children.iter().any(|loader| {
                loader.name == "PlayerScriptsLoader" && loader.class == "Script"
            })
    });
    if !has_loader {
        return Err(format!("{}: missing PlayerModule or PlayerScriptsLoader", path.display()));
    }
    Ok(sp)
}

/// Workspace.PlayerScriptsUseInputActionSystem (Enum.RolloutState Default
/// 0, Disabled 1, Enabled 2) asks for the Input Action System player
/// scripts: Enabled, or Default once Roblox's rollout makes Default mean
/// that (`mech::PLAYER_SCRIPTS_DEFAULT_IAS`; see the module docs).
pub fn input_action_system_on(doc: &Document) -> bool {
    // AuthorityMode Server plays with them whatever the file says
    // (authority.rs).
    if crate::authority::mode(doc) == crate::authority::Mode::Server {
        return true;
    }
    let state = doc
        .workspace()
        .and_then(|ws| crate::doc::enum_u32(doc.prop(ws, "PlayerScriptsUseInputActionSystem")))
        .unwrap_or(0);
    match state {
        2 => true,
        1 => false,
        _ => crate::mech::PLAYER_SCRIPTS_DEFAULT_IAS,
    }
}

/// AuthorityMode Server: the PlayerModule's `ServerAuthority` scripts
/// (ServerAuthorityServer, ServerAuthorityClient), disabled in Roblox's
/// project file, run. Measured in Studio 0.749: both read
/// `Enabled = true` at Play on both sides.
fn enable_server_authority(doc: &mut Document, module: Ref) {
    let Some(sa) = child_named(doc, module, "ServerAuthority") else { return };
    let scripts: Vec<Ref> = doc.dom.get_by_ref(sa).map(|i| i.children().to_vec()).unwrap_or_default();
    for r in scripts {
        if let Some(i) = doc.dom.get_by_ref_mut(r) {
            if i.class == "Script" || i.class == "LocalScript" {
                i.properties.insert(rbx_dom_weak::ustr("Enabled"), Variant::Bool(true));
                i.properties.remove(&rbx_dom_weak::ustr("Disabled"));
            }
        }
    }
}

/// Installs the default player scripts into the StarterPlayer tree. Returns
/// the names inserted.
pub fn insert_player_scripts(doc: &mut Document) -> Result<Vec<&'static str>, String> {
    let fallback = |doc: &mut Document| -> Vec<&'static str> {
        if crate::authority::mode(doc) == crate::authority::Mode::Server {
            let mut added = insert_own_loader(doc);
            added.extend(insert_server_authority_fallback(doc));
            added
        } else {
            insert_fallback_player_scripts(doc)
        }
    };
    let Some(root_dir) = studio_dir() else {
        return Ok(fallback(doc));
    };
    let root = doc.dom.root_ref();
    let wants_default_pm = doc
        .find_child(root, "StarterPlayer")
        .is_none_or(|sp| doc.prop(sp, "CreateDefaultPlayerModule") != Some(Variant::Bool(false)));
    let has_player_module = |doc: &Document| -> bool {
        let Some(sp) = doc.find_child(doc.dom.root_ref(), "StarterPlayer") else {
            return false;
        };
        if child_named(doc, sp, "PlayerModule").is_some() {
            return true;
        }
        child_named(doc, sp, "StarterPlayerScripts")
            .is_some_and(|sps| child_named(doc, sps, "PlayerModule").is_some())
    };
    match insert_player_scripts_from(doc, &root_dir) {
        Ok(mut added) => {
            if wants_default_pm && !has_player_module(doc) {
                log::warn!(
                    "Studio PlayerScripts at {} did not provide PlayerModule; falling back to built-in PlayerModule",
                    root_dir.display()
                );
                added.extend(fallback(doc));
            }
            Ok(added)
        }
        Err(err) => {
            log::warn!(
                "Could not load Studio PlayerModule from {} ({err}); falling back to built-in PlayerModule",
                root_dir.display()
            );
            Ok(fallback(doc))
        }
    }
}

mod fallback;
mod origin;
pub use origin::ScriptOrigin;
pub use fallback::{insert_fallback_player_scripts, insert_server_authority_fallback, PLAYER_SCRIPTS_LOADER};
use fallback::insert_own_loader;

fn insert_player_scripts_from(doc: &mut Document, root_dir: &Path) -> Result<Vec<&'static str>, String> {
    let root = doc.dom.root_ref();
    let sp = doc.find_child(root, "StarterPlayer").unwrap_or_else(|| {
        doc.dom.insert(
            root,
            InstanceBuilder::new("StarterPlayer").with_name("StarterPlayer"),
        )
    });
    let sps = doc
        .find_child(sp, "StarterPlayerScripts")
        .unwrap_or_else(|| {
            doc.dom.insert(
                sp,
                InstanceBuilder::new("StarterPlayerScripts").with_name("StarterPlayerScripts"),
            )
        });
    let base = root_dir.join(PLAYER_SCRIPTS);
    let mut added = Vec::new();
    // The Input Action System layout: StarterPlayer.PlayerModule (see the
    // module docs). CreateDefaultPlayerModule false: the place forked it.
    let create_default = doc.prop(sp, "CreateDefaultPlayerModule") != Some(Variant::Bool(false));
    if input_action_system_on(doc) {
        let project = base.join("PlayerScripts.rbxp");
        let present = if let Some(rel) = vfs_rel(&project) {
            crate::studio_vfs::read_studio(&rel).is_some()
        } else {
            project.try_exists().map_err(|e| format!("{}: {e}", project.display()))?
        };
        if present {
            let tree = project_starter_player(&project, &base)?;
            for child in tree.children {
                if child.name == "StarterPlayerScripts" {
                    for c in child.children {
                        if c.name == "RbxCharacterSounds" && own_character_sounds(doc, sp, sps) {
                            continue;
                        }
                        if child_named(doc, sps, &c.name).is_none() {
                            added.push(if c.name == "RbxCharacterSounds" { "RbxCharacterSounds" } else { "StarterPlayerScripts" });
                            let r = doc.dom.insert(sps, c.builder());
                            doc.mark_tree(r);
                        }
                    }
                } else if child_named(doc, sp, &child.name).is_none()
                    && (create_default || child.name != "PlayerModule")
                {
                    added.push(if child.name == "PlayerModule" { "PlayerModule" } else { "StarterPlayer" });
                    let is_module = child.name == "PlayerModule";
                    let r = doc.dom.insert(sp, child.builder());
                    if is_module && crate::authority::mode(doc) == crate::authority::Mode::Server {
                        enable_server_authority(doc, r);
                    }
                    doc.mark_tree(r);
                }
            }
            return Ok(added);
        }
    }
    let mut add = |doc: &mut Document, name: &'static str, b: Option<InstanceBuilder>| {
        if child_named(doc, sps, name).is_some() {
            return;
        }
        if let Some(b) = b {
            let r = doc.dom.insert(sps, b);
            doc.mark_tree(r);
            added.push(name);
        }
    };
    add(
        doc,
        "PlayerScriptsLoader",
        read(&base.join("StarterPlayerScripts/PlayerScriptsLoader.lua"))
            .map(|s| script("LocalScript", "PlayerScriptsLoader", s)),
    );
    add(doc, "PlayerModule", player_module(root_dir));
    // Studio's loader file missing (a partial content folder) with a
    // module to load: Roblox editor's own loader.
    if child_named(doc, sps, "PlayerModule").is_some() {
        add(doc, "PlayerScriptsLoader", Some(script("LocalScript", "PlayerScriptsLoader", PLAYER_SCRIPTS_LOADER.to_string())));
    }
    let sounds = read(&base.join("StarterPlayerScriptsCommon/RbxCharacterSounds.lua")).map(|s| {
        let mut b = script("LocalScript", "RbxCharacterSounds", s);
        if let Some(ab) =
            read(&base.join("StarterPlayerScriptsCommon/RbxCharacterSounds/AtomicBinding.lua"))
        {
            b = b.with_child(script("ModuleScript", "AtomicBinding", ab));
        }
        b
    });
    if !own_character_sounds(doc, sp, sps) {
        add(doc, "RbxCharacterSounds", sounds);
    }
    Ok(added)
}

/// Reads a model file (binary or XML) into its own DOM.
fn read_model(path: &Path) -> Option<WeakDom> {
    let bytes = if let Some(rel) = vfs_rel(path) {
        crate::studio_vfs::read_studio(&rel)?.as_ref().clone()
    } else {
        std::fs::read(path).ok()?
    };
    Document::decode(&bytes).ok()
}

/// Moves the model file's top-level instance named `name` into `parent`.
fn insert_model(doc: &mut Document, path: &Path, name: &str, parent: Ref) -> Option<Ref> {
    let mut tmp = read_model(path)?;
    let top = tmp
        .root()
        .children()
        .iter()
        .copied()
        .find(|r| tmp.get_by_ref(*r).is_some_and(|i| i.name == name))?;
    tmp.transfer(top, &mut doc.dom, parent);
    doc.mark_tree(top);
    Some(top)
}

/// Default AvatarAbilities v1.1.0 library asset (DFStringRbxAvatarAbilitiesStudioBeta2ContentUri
/// from Roblox's live client flags, matching Studio's Character Controller Library).
const AVATAR_ABILITIES_FALLBACK_URI: &str = "rbxassetid://90046778086349";

const AVATAR_ABILITIES_SERVER_FALLBACK: &str = "require(\"@rbx/AvatarAbilities\").initializeServer()\n";

const ABILITY_MANAGER_SERVER_INIT_FALLBACK: &str = "\
local AvatarAbilities = require(\"@rbx/AvatarAbilities\")\n\
local actor = script.Parent\n\
local character = actor.Parent\n\
AvatarAbilities.initializeCharacter(character)\n";

const ABILITY_MANAGER_CLIENT_INIT_FALLBACK: &str = "\
local Players = game:GetService(\"Players\")\n\
local AvatarAbilities = require(\"@rbx/AvatarAbilities\")\n\
local actor = script.Parent\n\
local character = actor.Parent\n\
while not (character and character:IsA(\"Model\")) do\n\
\tlocal _, newParent = actor.AncestryChanged:Wait()\n\
\tcharacter = newParent\n\
end\n\
local player = Players:GetPlayerFromCharacter(character)\n\
while not player do\n\
\ttask.wait()\n\
\tplayer = Players:GetPlayerFromCharacter(character)\n\
end\n\
AvatarAbilities.initializeCharacter(character)\n";

/// Whether the place opted into Roblox's Luau Character Controller Library
/// (`AvatarAbilityRules.CharacterControllerMode == LuaCharacterController` (1)
/// or `StarterPlayer.LuaCharacterController == LuaCharacterController` (3)).
pub fn lua_character_controller_on(doc: &Document) -> bool {
    let root = doc.dom.root_ref();
    if let Some(avs) = doc.find_child(root, "AvatarSettings") {
        for r in doc.dom.descendants_of(avs) {
            if r.class == "AvatarAbilityRules" {
                if crate::doc::enum_u32(doc.prop(r.referent(), "CharacterControllerMode")) == Some(1) {
                    return true;
                }
            }
        }
    }
    if let Some(sp) = doc.find_child(root, "StarterPlayer") {
        if crate::doc::enum_u32(doc.prop(sp, "LuaCharacterController")) == Some(3) {
            return true;
        }
    }
    false
}

/// Whether any script in the place requires `@rbx/AvatarAbilities` or the place
/// enables the Luau Character Controller Library.
pub fn uses_rbx_avatar_abilities(doc: &Document) -> bool {
    if lua_character_controller_on(doc) {
        return true;
    }
    let names_them = |inst: &rbx_dom_weak::Instance| {
        matches!(inst.class.as_str(), "Script" | "LocalScript" | "ModuleScript")
            && matches!(
                inst.properties.get(&crate::ukey!("Source")),
                Some(Variant::String(s)) if s.contains("@rbx/AvatarAbilities")
            )
    };
    !doc.dom.find(doc.dom.root_ref(), rbx_dom_weak::TreeOrder::ByLevel, &[], names_them).is_empty()
}

/// Mounts `PlatformLibraries.rbx.AvatarAbilities` (and `AvatarAbilitiesServerScript`
/// in `ServerScriptService` when LuaCharacterController is enabled) before Play
/// replicates the DataModel to clients.
pub fn insert_platform_libraries(doc: &mut Document) -> Result<Vec<&'static str>, String> {
    let lcc = lua_character_controller_on(doc);
    if !lcc && !uses_rbx_avatar_abilities(doc) {
        return Ok(Vec::new());
    }
    let root = doc.dom.root_ref();
    let pl = doc.find_child(root, "PlatformLibraries").unwrap_or_else(|| {
        let r = doc.dom.insert(
            root,
            InstanceBuilder::new("PlatformLibraries").with_name("PlatformLibraries"),
        );
        doc.mark_tree(r);
        r
    });
    let rbx_folder = child_named(doc, pl, "rbx").unwrap_or_else(|| {
        let r = doc.dom.insert(pl, InstanceBuilder::new("Folder").with_name("rbx"));
        doc.mark_tree(r);
        r
    });
    let mut added = Vec::new();
    if child_named(doc, rbx_folder, "AvatarAbilities").is_none() {
        let place_id = match doc.prop(root, "PlaceId") {
            Some(Variant::Int64(n)) => n,
            _ => 0,
        };
        let uri = crate::client_flags::current()
            .and_then(|f| f.string("RbxAvatarAbilitiesStudioBeta2ContentUri", place_id))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| AVATAR_ABILITIES_FALLBACK_URI.to_string());
        let bytes = crate::assets::content_blocking(&uri)
            .map_err(|e| format!("AvatarAbilities ({uri}): {e}"))?;
        let mut tmp = Document::decode(&bytes)
            .map_err(|e| format!("AvatarAbilities ({uri}): decode failed: {e}"))?;
        let top = tmp
            .root()
            .children()
            .iter()
            .copied()
            .find(|r| tmp.get_by_ref(*r).is_some_and(|i| i.name == "AvatarAbilities"))
            .or_else(|| tmp.root().children().first().copied())
            .ok_or_else(|| format!("AvatarAbilities ({uri}): empty model"))?;
        if let Some(i) = tmp.get_by_ref_mut(top) {
            i.name = "AvatarAbilities".to_string();
        }
        tmp.transfer(top, &mut doc.dom, rbx_folder);
        doc.mark_tree(top);
        added.push("PlatformLibraries.rbx.AvatarAbilities");
    }
    if lcc {
        let sss = doc.find_child(root, "ServerScriptService").unwrap_or_else(|| {
            let r = doc.dom.insert(
                root,
                InstanceBuilder::new("ServerScriptService").with_name("ServerScriptService"),
            );
            doc.mark_tree(r);
            r
        });
        if child_named(doc, sss, "AvatarAbilitiesServerScript").is_none() {
            let from_studio = studio_dir().and_then(|dir| {
                insert_model(
                    doc,
                    &dir.join("content/avatar/abilities/AvatarAbilitiesServerScript.rbxm"),
                    "AvatarAbilitiesServerScript",
                    sss,
                )
            });
            if from_studio.is_none() {
                let r = doc.dom.insert(
                    sss,
                    script(
                        "Script",
                        "AvatarAbilitiesServerScript",
                        AVATAR_ABILITIES_SERVER_FALLBACK.to_string(),
                    ),
                );
                doc.mark_tree(r);
            }
            added.push("AvatarAbilitiesServerScript");
        }
    }
    Ok(added)
}

/// Inserts `AbilityManagerActor` into a newly spawned character when the place
/// uses Roblox's Luau Character Controller Library (`AvatarAbilities`).
fn insert_ability_manager_actor(doc: &mut Document, character: Ref) -> bool {
    if child_named(doc, character, "AbilityManagerActor").is_some() {
        return false;
    }
    if let Some(root_dir) = studio_dir() {
        if insert_model(
            doc,
            &root_dir.join("content/avatar/abilities/AbilityManagerActor.rbxm"),
            "AbilityManagerActor",
            character,
        )
        .is_some()
        {
            return true;
        }
    }
    let actor = doc.dom.insert(
        character,
        InstanceBuilder::new("Actor")
            .with_name("AbilityManagerActor")
            .with_child(script(
                "Script",
                "ServerInitialize",
                ABILITY_MANAGER_SERVER_INIT_FALLBACK.to_string(),
            ))
            .with_child(script(
                "LocalScript",
                "ClientInitialize",
                ABILITY_MANAGER_CLIENT_INIT_FALLBACK.to_string(),
            )),
    );
    doc.mark_tree(actor);
    true
}

/// Adds Health and Animate to a new character (after StarterCharacterScripts
/// were copied in, so a place's own Health / Animate stays). Returns the names added.
pub fn insert_character_scripts(
    doc: &mut Document,
    character: Ref,
    rig: RigType,
) -> Vec<&'static str> {
    let mut added = Vec::new();
    if lua_character_controller_on(doc) && insert_ability_manager_actor(doc, character) {
        added.push("AbilityManagerActor");
    }
    let root_dir = studio_dir();
    if let Some(root) = &root_dir {
        let avatar = root.join("content/avatar/scripts");
        if child_named(doc, character, "Health").is_none()
            && insert_model(
                doc,
                &avatar.join("humanoidHealthRegenScript.rbxmx"),
                "Health",
                character,
            )
            .is_some()
        {
            added.push("Health");
        }
    }
    let animate = match (crate::authority::mode(doc), root_dir.as_deref()) {
        (crate::authority::Mode::Server, Some(root)) => insert_server_authority_animate(doc, root, character, rig),
        // The isolated browser and desktop players have no Studio script pack.
        // Give the predicted character its local Animate controller in that case.
        (crate::authority::Mode::Server, None) if !crate::offline::enabled() => false,
        (_, root) => insert_classic_animate(doc, character, rig, root),
    };
    if animate {
        added.push("Animate");
    }
    added
}

/// AuthorityMode Server: the character's Animate is Roblox's
/// server-authority one (measured in Studio 0.749): a ModuleScript
/// `Animate` (`content/avatar/scripts/humanoidAnimateSAuth/
/// humanoidAnimateSAuth.lua`) started by two Scripts under it,
/// `RunAnimate.Server` (RunContext Server) and `RunAnimate.Client`
/// (RunContext Client), with the classic Animate's configuration children
/// (cheer … wave, mood with their Animations, PlayEmote,
/// ScaleDampeningPercent) and a `MoodsEnabled` StringValue (its value is an
/// estimate: the script never reads it).
fn insert_server_authority_animate(doc: &mut Document, root_dir: &Path, character: Ref, rig: RigType) -> bool {
    if child_named(doc, character, "Animate").is_some() {
        return false;
    }
    let dir = root_dir.join("content/avatar/scripts/humanoidAnimateSAuth");
    let (Some(main), Some(server), Some(client)) = (
        read(&dir.join("humanoidAnimateSAuth.lua")),
        read(&dir.join("RunAnimate.Server.lua")),
        read(&dir.join("RunAnimate.Client.lua")),
    ) else {
        // (An install without it: the classic Animate.)
        return insert_classic_animate(doc, character, rig, Some(root_dir));
    };
    if !insert_classic_animate(doc, character, rig, Some(root_dir)) {
        return false;
    }
    let Some(animate) = child_named(doc, character, "Animate") else { return false };
    if let Some(i) = doc.dom.get_by_ref_mut(animate) {
        i.class = rbx_dom_weak::ustr("ModuleScript");
        let source = rbx_dom_weak::ustr("Source");
        i.properties.retain(|k, _| *k == source || k.as_str() == "Name");
        i.properties.insert(source, Variant::String(main));
    }
    let run_context = |v: u32| Variant::Enum(rbx_dom_weak::types::Enum::from_u32(v));
    for (name, source, ctx) in [("RunAnimate.Server", server, 1), ("RunAnimate.Client", client, 2)] {
        let r = doc.dom.insert(animate, script("Script", name, source).with_property("RunContext", run_context(ctx)));
        doc.mark_tree(r);
    }
    if child_named(doc, animate, "MoodsEnabled").is_none() {
        let r = doc.dom.insert(
            animate,
            InstanceBuilder::new("StringValue")
                .with_name("MoodsEnabled")
                .with_property("Value", Variant::String("Moods are currently disabled for server authority".into())),
        );
        doc.mark_tree(r);
    }
    doc.mark_tree(animate);
    true
}

/// Adds the Animate LocalScript for `rig` to a character that has none
/// (Studio's CreateHumanoidModelFromDescription models carry it, without
/// Health). True when it was added.
pub fn insert_animate(doc: &mut Document, character: Ref, rig: RigType) -> bool {
    insert_classic_animate(doc, character, rig, studio_dir().as_deref())
}

fn insert_classic_animate(doc: &mut Document, character: Ref, rig: RigType, root: Option<&Path>) -> bool {
    if child_named(doc, character, "Animate").is_some() {
        return false;
    }
    let animate = match rig {
        RigType::R15 => "humanoidAnimateR15_DEPRECATED_20260813.rbxm",
        RigType::R6 => "humanoidAnimatePlayEmote.rbxm",
    };
    if let Some(root) = root {
        let path = root.join("content/avatar/scripts").join(animate);
        if insert_model(doc, &path, "Animate", character).is_some() {
            return true;
        }
    }
    let r = doc.dom.insert(character, built_in_animate(rig));
    doc.mark_tree(r);
    true
}

/// Even unparented description models have an editable Animate tree before
/// their first frame. Order, weights and public animation ids: Studio 0.747
/// server and client captures (roblox-engine-emulator, description_rigs).
pub fn built_in_animate(rig: RigType) -> InstanceBuilder {
    fn clip(name: &str, id: u64) -> InstanceBuilder {
        let uri = rbx_dom_weak::types::ContentId::from(format!("http://www.roblox.com/asset/?id={id}"));
        InstanceBuilder::new("Animation").with_name(name).with_property("AnimationId", uri)
    }
    fn slot(name: &str, anim: &str, id: u64) -> InstanceBuilder {
        InstanceBuilder::new("StringValue").with_name(name).with_child(clip(anim, id))
    }
    fn weighted(name: &str, clips: &[(u64, f64)]) -> InstanceBuilder {
        let mut group = InstanceBuilder::new("StringValue").with_name(name);
        for (index, &(id, weight)) in clips.iter().enumerate() {
            let value = InstanceBuilder::new("NumberValue").with_name("Weight").with_property("Value", weight);
            group = group.with_child(clip(&format!("Animation{}", index + 1), id).with_child(value));
        }
        group
    }
    let play = InstanceBuilder::new("BindableFunction").with_name("PlayEmote");
    let damp = InstanceBuilder::new("NumberValue").with_name("ScaleDampeningPercent").with_property("Value", 1.0f64);
    let animate = script("LocalScript", "Animate", include_str!("default_animate.luau").to_string());
    match rig {
        RigType::R6 => animate
            .with_child(weighted("idle", &[(180435571, 9.0), (180435792, 1.0)]))
            .with_child(slot("walk", "WalkAnim", 180426354))
            .with_child(slot("run", "RunAnim", 180426354))
            .with_child(slot("jump", "JumpAnim", 125750702))
            .with_child(slot("climb", "ClimbAnim", 180436334))
            .with_child(slot("toolnone", "ToolNoneAnim", 182393478))
            .with_child(slot("fall", "FallAnim", 180436148))
            .with_child(slot("sit", "SitAnim", 178130996))
            .with_child(play)
            .with_child(damp),
        RigType::R15 => animate
            .with_child(slot("cheer", "CheerAnim", 507770677))
            .with_child(slot("climb", "ClimbAnim", 507765644))
            .with_child(weighted("dance", &[(507771019, 10.0), (507771955, 10.0), (507772104, 10.0)]))
            .with_child(weighted("dance2", &[(507776043, 10.0), (507776720, 10.0), (507776879, 10.0)]))
            .with_child(weighted("dance3", &[(507777268, 10.0), (507777451, 10.0), (507777623, 10.0)]))
            .with_child(slot("fall", "FallAnim", 507767968))
            .with_child(weighted("idle", &[(507766388, 9.0), (507766666, 1.0)]))
            .with_child(slot("jump", "JumpAnim", 507765000))
            .with_child(slot("laugh", "LaughAnim", 507770818))
            .with_child(slot("point", "PointAnim", 507770453))
            .with_child(slot("sit", "SitAnim", 2506281703))
            .with_child(slot("toollunge", "ToolLungeAnim", 522638767))
            .with_child(slot("toolnone", "ToolNoneAnim", 507768375))
            .with_child(slot("toolslash", "ToolSlashAnim", 522635514))
            .with_child(slot("wave", "WaveAnim", 507770239))
            .with_child(damp)
            .with_child(slot("run", "RunAnim", 913376220))
            .with_child(slot("swim", "Swim", 913384386))
            .with_child(slot("swimidle", "SwimIdle", 913389285))
            .with_child(slot("walk", "WalkAnim", 913402848))
            .with_child(play)
            .with_child(slot("mood", "Animation1", 14366558676)),
    }
}

#[cfg(test)]
mod tests;
