//! The temporary ID of a registered clip: a hash of what the clip holds, as
//! Studio's (creator docs, AnimationClipProvider:RegisterAnimationClip
//! "Generates a hash"; RegisterActiveAnimationClip an `active://` URL). Each
//! side of a game registers its clips by itself, and a track says the ID of
//! its clip to the others: only an ID that comes from the content names the
//! same clip there, in whatever order the scripts registered them.

use std::collections::VecDeque;

use mlua::{FromLua, Lua, Value};
use rbx_dom_weak::types::{CFrame, Ref, Variant};
use rbx_dom_weak::{ustr, Ustr, WeakDom};
use roblox_editor_core::doc::Document;
use rustc_hash::FxHashMap;

use crate::runtime::{instance_handle::clone_with_handles, LInst};

/// Properties that tell one instance from its copies, not what it holds.
const OWN: [&str; 5] = ["UniqueId", "HistoryId", "Guid", "GuidBinaryString", "SourceAssetId"];

type Hash = [u8; 32];

/// The length of an ID after its prefix: 128 bits.
pub(super) const LETTERS: usize = 32;

fn text(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s);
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
fn value(out: &mut Vec<u8>, v: &Variant, targets: Option<&FxHashMap<Ref, Hash>>, points: &mut bool) {
    fn numbers(out: &mut Vec<u8>, kind: u8, all: &[f32]) {
        out.push(kind);
        for n in all {
            // (0.0 and -0.0 are one number)
            out.extend_from_slice(&(n + 0.0).to_le_bytes());
        }
    }
    match v {
        Variant::CFrame(c) => {
            let c = settled(c);
            let (p, o) = (c.position, c.orientation);
            numbers(out, b'c', &[p.x, p.y, p.z, o.x.x, o.x.y, o.x.z, o.y.x, o.y.y, o.y.z, o.z.x, o.z.y, o.z.z]);
        }
        Variant::Vector3(p) => numbers(out, b'v', &[p.x, p.y, p.z]),
        Variant::Float32(n) => numbers(out, b'n', &[*n]),
        Variant::Bool(b) => out.extend_from_slice(&[b'b', u8::from(*b)]),
        Variant::Enum(e) => {
            out.push(b'e');
            out.extend_from_slice(&e.to_u32().to_le_bytes());
        }
        Variant::EnumItem(e) => {
            out.push(b'e');
            out.extend_from_slice(&e.value.to_le_bytes());
        }
        Variant::String(s) => {
            out.push(b's');
            text(out, s.as_bytes());
        }
        // (a script stores the text of an attribute as the one, a file as the other)
        Variant::BinaryString(s) => {
            out.push(b's');
            text(out, s.as_ref());
        }
        Variant::Attributes(all) => {
            out.push(b'a');
            for (name, v) in all.iter() {
                text(out, name.as_bytes());
                value(out, v, targets, points);
            }
        }
        // A state machine's EntryState points to a pin. Use that pin's
        // content, since its instance ID changes on every copy.
        Variant::Ref(to) => {
            out.push(b'r');
            *points |= to.is_some();
            if let Some(hash) = targets.and_then(|map| map.get(to)) {
                out.extend_from_slice(hash);
            }
        }
        other => {
            out.push(b'o');
            text(out, format!("{other:?}").as_bytes());
        }
    }
}

/// Hashes a clip. A clip has thousands of parts of a few classes, so what is
/// the same for all of a class is looked up once.
struct Hasher<'a> {
    dom: &'a WeakDom,
    defaults: FxHashMap<(Ustr, Ustr), Option<Variant>>,
    /// The hash of each instance without what it refers to.
    plain: FxHashMap<Ref, Hash>,
    bytes: Vec<u8>,
    /// Whether some part refers to another one of the clip.
    points: bool,
}

impl Hasher<'_> {
    /// The hash of an instance with all below it. In the second pass, when
    /// `plain` is whole, each reference counts as the hash of what it points to.
    fn hash(&mut self, r: Ref, second: bool) -> Option<Hash> {
        let i = self.dom.get_by_ref(r)?;
        // Children reach another side in any order.
        let mut below: Vec<Hash> = i.children().iter().filter_map(|child| self.hash(*child, second)).collect();
        below.sort_unstable();
        let mut properties: Vec<(Ustr, &Variant)> = i.properties.iter().map(|(name, v)| (*name, v)).collect();
        properties.sort_unstable_by_key(|(name, _)| name.as_str());
        let mut out = std::mem::take(&mut self.bytes);
        out.clear();
        text(&mut out, i.class.as_bytes());
        text(&mut out, i.name.as_bytes());
        for (name, v) in properties {
            if let Variant::Ref(to) = v {
                if to.is_some() && !second {
                    self.points = true;
                } else if let Some(there) = self.plain.get(to).filter(|_| second) {
                    text(&mut out, name.as_bytes());
                    out.extend_from_slice(there);
                }
                continue;
            }
            let default = self.defaults.entry((i.class, name)).or_insert_with(|| {
                roblox_editor_core::doc::class_default(&i.class, &name)
            });
            // A side may hold a default that another leaves out.
            if default.as_ref() == Some(v) || OWN.contains(&name.as_str()) {
                continue;
            }
            text(&mut out, name.as_bytes());
            value(&mut out, v, second.then_some(&self.plain), &mut self.points);
        }
        for child in &below {
            out.extend_from_slice(child);
        }
        let whole = *blake3::hash(&out).as_bytes();
        self.bytes = out;
        if !second {
            self.plain.insert(r, whole);
        }
        Some(whole)
    }
}

/// What a clip holds as 32 letters, and the instances it is made of. Digits
/// at the end of an ID would read as the number of an asset.
fn letters(dom: &WeakDom, clip: Ref) -> Option<(String, Vec<Ref>)> {
    let mut hasher =
        Hasher { dom, defaults: FxHashMap::default(), plain: FxHashMap::default(), bytes: Vec::new(), points: false };
    let mut whole = hasher.hash(clip, false)?;
    // Only a graph has parts that name each other.
    if hasher.points {
        whole = hasher.hash(clip, true)?;
    }
    let id = whole[..LETTERS / 2].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| char::from(b'a' + n)).collect();
    Some((id, hasher.plain.into_keys().collect()))
}

/// Whether instances of a class are clips.
pub(crate) fn is_clip(class: &str) -> bool {
    matches!(class, "KeyframeSequence" | "CurveAnimation" | "AnimationGraphDefinition")
}

/// The ID of a clip, kept with it.
fn id_of(d: &mut Document, clip: Ref) -> Option<String> {
    if let Some(id) = d.clip_ids.get(clip) {
        debug_assert_eq!(letters(&d.dom, clip).map(|(now, _)| now).as_deref(), Some(id), "a change nobody marked");
        return Some(id.to_owned());
    }
    let (id, parts) = letters(&d.dom, clip)?;
    d.clip_ids.keep(&d.dom, clip, &id, parts);
    Some(id)
}

/// Whether a script of the game registers clips, as `AnimationClipProvider`
/// and `KeyframeSequenceProvider` do it.
fn registers(dom: &WeakDom) -> bool {
    let source = ustr("Source");
    dom.descendants().any(|i| match i.properties.get(&source) {
        Some(Variant::String(text)) => {
            text.contains("RegisterAnimationClip") || text.contains("RegisterKeyframeSequence")
        }
        _ => false,
    })
}

fn clips(dom: &WeakDom) -> VecDeque<Ref> {
    dom.descendants().filter(|i| is_clip(&i.class)).map(|i| i.referent()).collect()
}

/// A game registers its clips often the first time in the middle of a fight.
/// The hash and the copy of a large clip take milliseconds, so each step of
/// the Animators does some of them ahead, in a game whose scripts register
/// clips or that has registered one.
pub(super) fn ahead(lua: &Lua) -> mlua::Result<()> {
    const BUDGET_MS: f64 = 1.0;
    let mut w = crate::runtime::world(lua)?;
    if !w.d().clip_ids.busy() {
        return Ok(());
    }
    let d = w.dm();
    if d.clip_ids.read_scripts() && registers(&d.dom) {
        d.clip_ids.expect(|| clips(&d.dom));
    }
    for copy in d.clip_ids.take_stale() {
        if d.dom.get_by_ref(copy).is_some() {
            d.dom.destroy(copy);
        }
    }
    let from = roblox_editor_core::time::Instant::now();
    while from.elapsed().as_secs_f64() * 1000.0 < BUDGET_MS {
        let Some(clip) = d.clip_ids.next() else { break };
        if id_of(d, clip).is_some() && d.clip_ids.wants_copy(clip) {
            let copy = clone_with_handles(&mut d.dom, clip);
            d.clip_ids.keep_copy(clip, copy);
        }
    }
    Ok(())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "__rs_anim_content",
        lua.create_function(|lua, clip: Value| {
            let clip = LInst::from_lua(clip, lua)?.0;
            let mut w = crate::runtime::world(lua)?;
            let d = w.dm();
            let dom = &d.dom;
            d.clip_ids.expect(|| clips(dom));
            id_of(d, clip).ok_or_else(|| mlua::Error::runtime("the clip was destroyed"))
        })?,
    )?;
    // The clip as it is now, for the ID alone: no script sees this copy, so it
    // needs none of what Instance:Clone() does for each part.
    lua.globals().set(
        "__rs_anim_copy",
        lua.create_function(|lua, clip: Value| {
            let clip = LInst::from_lua(clip, lua)?.0;
            let copy = {
                let mut w = crate::runtime::world(lua)?;
                let d = w.dm();
                match d.clip_ids.take_copy(clip).filter(|copy| d.dom.get_by_ref(*copy).is_some()) {
                    Some(copy) => copy,
                    None => clone_with_handles(&mut d.dom, clip),
                }
            };
            crate::runtime::stubs::copy_written(lua, clip, copy)?;
            crate::runtime::inst_value(lua, copy)
        })?,
    )
}

#[cfg(test)]
#[path = "anim_clip_id_tests.rs"]
mod tests;
