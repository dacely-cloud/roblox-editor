//! The temporary ID of a registered clip: a hash of what the clip holds, as
//! Studio's (creator docs, AnimationClipProvider:RegisterAnimationClip
//! "Generates a hash"; RegisterActiveAnimationClip an `active://` URL). Each
//! side of a game registers its clips by itself, and a track says the ID of
//! its clip to the others: only an ID that comes from the content names the
//! same clip there, in whatever order the scripts registered them.

use std::collections::HashMap;
use std::fmt::Write;

use mlua::{FromLua, Lua, Value};
use rbx_dom_weak::types::{CFrame, Ref, Variant};
use rbx_dom_weak::{Ustr, WeakDom};

use crate::runtime::LInst;

/// Properties that tell one instance from its copies, not what it holds.
const OWN: [&str; 5] = ["UniqueId", "HistoryId", "Guid", "GuidBinaryString", "SourceAssetId"];

struct Text<'a>(&'a mut blake3::Hasher);

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

fn text(h: &mut blake3::Hasher, s: &str) {
    h.update(&(s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

/// A turn as the wire rounds it: the other side holds it so when the clip came
/// over the network. Rounding it again may move it once more, and where two
/// parts of the turn are equally large it swings between two values for ever.
/// Both sides then take the same one of the two.
fn settled(c: &CFrame) -> CFrame {
    let round = |c: &CFrame| crate::replicate::replicated_cframe(c, false);
    let parts = |c: &CFrame| {
        let o = &c.orientation;
        [o.x, o.y, o.z].map(|r| [r.x, r.y, r.z])
    };
    let mut c = round(c);
    for _ in 0..8 {
        let next = round(&c);
        if next == c {
            break;
        }
        if round(&next) == c {
            return if parts(&next) < parts(&c) { next } else { c };
        }
        c = next;
    }
    c
}

/// A value by its bytes. The same number has the same bytes, whichever type
/// it was stored in.
fn value(h: &mut blake3::Hasher, v: &Variant) {
    let mut numbers = |kind: &[u8], all: &[f32]| {
        h.update(kind);
        for n in all {
            // (0.0 and -0.0 are one number)
            h.update(&(n + 0.0).to_le_bytes());
        }
    };
    match v {
        Variant::CFrame(c) => {
            let c = settled(c);
            let (p, o) = (c.position, c.orientation);
            numbers(b"c", &[p.x, p.y, p.z, o.x.x, o.x.y, o.x.z, o.y.x, o.y.y, o.y.z, o.z.x, o.z.y, o.z.z]);
        }
        Variant::Vector3(p) => numbers(b"v", &[p.x, p.y, p.z]),
        Variant::Float32(n) => numbers(b"n", &[*n]),
        Variant::Bool(b) => {
            h.update(&[b'b', u8::from(*b)]);
        }
        Variant::Enum(e) => {
            h.update(b"e");
            h.update(&e.to_u32().to_le_bytes());
        }
        Variant::EnumItem(e) => {
            h.update(b"e");
            h.update(&e.value.to_le_bytes());
        }
        Variant::String(s) => {
            h.update(b"s");
            text(h, s);
        }
        Variant::BinaryString(s) => {
            h.update(b"y");
            let s: &[u8] = s.as_ref();
            h.update(&(s.len() as u64).to_le_bytes());
            h.update(s);
        }
        Variant::Attributes(all) => {
            h.update(b"a");
            for (name, v) in all.iter() {
                text(h, name);
                value(h, v);
            }
        }
        other => {
            h.update(b"o");
            write!(Text(h), "{other:?}").expect("a hash takes all text");
        }
    }
}

/// The hash of an instance with all below it. Without `known` its references
/// are left out; with it each counts as the hash of what it points to.
fn hash(dom: &WeakDom, r: Ref, known: Option<&HashMap<Ref, [u8; 32]>>, out: &mut HashMap<Ref, [u8; 32]>) -> Option<[u8; 32]> {
    let i = dom.get_by_ref(r)?;
    let mut h = blake3::Hasher::new();
    text(&mut h, &i.class);
    text(&mut h, &i.name);
    let mut properties: Vec<(Ustr, &Variant)> = i.properties.iter().map(|(name, v)| (*name, v)).collect();
    properties.sort_unstable_by_key(|(name, _)| name.as_str());
    for (name, v) in properties {
        // A side may hold a default that another leaves out.
        if OWN.contains(&name.as_str()) || roblox_editor_core::doc::class_default(&i.class, &name).as_ref() == Some(v) {
            continue;
        }
        if let Variant::Ref(to) = v {
            if let Some(there) = known.and_then(|known| known.get(to)) {
                text(&mut h, &name);
                h.update(there);
            }
            continue;
        }
        text(&mut h, &name);
        value(&mut h, v);
    }
    // Children reach another side in any order.
    let mut below: Vec<[u8; 32]> = i.children().iter().filter_map(|child| hash(dom, *child, known, out)).collect();
    below.sort_unstable();
    for child in &below {
        h.update(child);
    }
    let whole = *h.finalize().as_bytes();
    out.insert(r, whole);
    Some(whole)
}

/// What a clip holds as 32 letters. Digits at the end of an ID would read as
/// the number of an asset.
fn letters(dom: &WeakDom, clip: Ref) -> Option<String> {
    let mut plain = HashMap::new();
    let mut whole = hash(dom, clip, None, &mut plain)?;
    let points = |r: &Ref| {
        let to = |v: &Variant| matches!(v, Variant::Ref(to) if plain.contains_key(to));
        dom.get_by_ref(*r).is_some_and(|i| i.properties.iter().any(|(_, v)| to(v)))
    };
    // Only a graph has parts that name each other.
    if plain.keys().any(points) {
        whole = hash(dom, clip, Some(&plain), &mut HashMap::new())?;
    }
    Some(whole[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| char::from(b'a' + n)).collect())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "__rs_anim_content",
        lua.create_function(|lua, clip: Value| {
            let clip = LInst::from_lua(clip, lua)?.0;
            let w = crate::runtime::world(lua)?;
            letters(&w.d().dom, clip).ok_or_else(|| mlua::Error::runtime("the clip was destroyed"))
        })?,
    )
}

#[cfg(test)]
#[path = "anim_clip_id_tests.rs"]
mod tests;
