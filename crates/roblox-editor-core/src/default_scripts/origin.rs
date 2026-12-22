//! Where a play session's player and character scripts came from: Play put
//! its own in, or the place brought one of the same name (which wins).

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::ustr;

use crate::doc::Document;

/// The scripts Play added in one session (`--result`'s `default_scripts`).
#[derive(Debug, Default, Clone)]
pub struct ScriptOrigin {
    /// Read from Roblox's Studio files; false: Roblox editor's own stand-ins.
    pub studio: bool,
    /// The names `insert_player_scripts` added.
    pub player: Vec<&'static str>,
    /// Each spawned character's name with what `insert_character_scripts` added.
    pub characters: Vec<(String, Vec<&'static str>)>,
    /// Every added script with the scripts under it, as added.
    trees: HashSet<u64>,
}

impl ScriptOrigin {
    /// Starts a session's record with the player scripts just added.
    pub fn new(doc: &Document, added: &[&'static str]) -> Self {
        let mut origin = Self { studio: super::studio_dir().is_some(), player: added.to_vec(), ..Self::default() };
        let starter = doc.find_child(doc.dom.root_ref(), "StarterPlayer");
        let scripts = starter.and_then(|s| doc.find_child(s, "StarterPlayerScripts"));
        for parent in [starter, scripts].into_iter().flatten() {
            origin.remember(doc, parent, added);
        }
        origin
    }

    /// Adds a spawned character and the scripts just put in it.
    pub fn spawned(&mut self, doc: &Document, character: Ref, added: Vec<&'static str>) {
        self.remember(doc, character, &added);
        let name = doc.dom.get_by_ref(character).map(|i| i.name.clone()).unwrap_or_default();
        self.characters.push((name, added));
    }

    fn remember(&mut self, doc: &Document, parent: Ref, added: &[&'static str]) {
        for name in added {
            let Some(top) = super::child_named(doc, parent, name) else { continue };
            self.trees.extend(
                std::iter::once(top)
                    .chain(doc.dom.descendants_of(top).map(|i| i.referent()))
                    .filter_map(|r| fingerprint(doc, r)),
            );
        }
    }

    /// Whether `script` (in either side's DataModel) is still a script Play
    /// added, with every script under it as added. False for the place's own
    /// script, an exact copy of Roblox's included: Play adds none beside it.
    pub fn is_default(&self, doc: &Document, script: Ref) -> bool {
        fingerprint(doc, script).is_some_and(|f| self.trees.contains(&f))
    }

    pub fn to_json(&self) -> serde_json::Value {
        let characters: Vec<_> = self
            .characters
            .iter()
            .map(|(name, scripts)| serde_json::json!({"character": name, "scripts": scripts}))
            .collect();
        serde_json::json!({"studio": self.studio, "player": self.player, "characters": characters})
    }
}

/// A script and the scripts under it by path, class and source, whatever the
/// children's order. A client gets no source of a server Script, so those
/// are left out. None: not a script.
fn fingerprint(doc: &Document, script: Ref) -> Option<u64> {
    fn add(doc: &Document, r: Ref, path: u64, sum: &mut u64) -> bool {
        let Some(i) = doc.dom.get_by_ref(r) else { return false };
        let mut h = DefaultHasher::new();
        (path, i.name.as_str()).hash(&mut h);
        let here = h.finish();
        let client = match i.class.as_str() {
            "LocalScript" | "ModuleScript" => true,
            "Script" => matches!(i.properties.get(&ustr("RunContext")), Some(Variant::Enum(e)) if e.to_u32() == 2),
            _ => false,
        };
        if client {
            i.class.as_str().hash(&mut h);
            if let Some(Variant::String(source)) = i.properties.get(&ustr("Source")) {
                source.hash(&mut h);
            }
            *sum = sum.wrapping_add(h.finish());
        }
        for c in i.children() {
            add(doc, *c, here, sum);
        }
        client
    }
    let mut sum = 0;
    add(doc, script, 0, &mut sum).then_some(sum)
}
