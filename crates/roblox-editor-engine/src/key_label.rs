//! What an InputActionLabel shows where nothing has worked it out: while
//! editing, no Play session keeps ResolvedText and ResolvedImageContent
//! (domains/input_actions.luau `resolved`, which this follows for a keyboard
//! and mouse). It is read at each draw, and nothing of it goes into the file.

use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{enum_item_name, enum_u32, Document};

const KEYS: [&str; 7] = ["KeyCode", "Up", "Left", "Down", "Right", "Forward", "Backward"];

fn key(d: &Document, binding: Ref, name: &str) -> u32 {
    enum_u32(d.prop(binding, name)).unwrap_or(0)
}

/// Whether a binding is a keyboard's or mouse's (`binding_device`).
fn for_keyboard(d: &Document, binding: Ref) -> bool {
    let touch = |k: u32| enum_item_name("KeyCode", k).is_some_and(|n| n.starts_with("Touch"));
    ["KeyCode", "Up", "Down", "Left", "Right", "Forward", "Backward"]
        .into_iter()
        .map(|p| key(d, binding, p))
        .find(|k| *k != 0)
        .is_some_and(|k| !(1000..=1025).contains(&k) && !touch(k))
}

/// The binding the label of `label` shows: the first for a keyboard and
/// mouse, else the first.
fn binding(d: &Document, label: Ref) -> Option<Ref> {
    let Some(Variant::Ref(action)) = d.prop(label, "InputAction") else { return None };
    let of = |r: Ref, class: &str| d.class_of(r).is_some_and(|c| c == class);
    if !of(action, "InputAction") {
        return None;
    }
    let all: Vec<Ref> = d.dom.get_by_ref(action)?.children().iter().copied().filter(|&c| of(c, "InputBinding")).collect();
    all.iter().copied().find(|&b| for_keyboard(d, b)).or(all.first().copied())
}

/// The key's own letter, as UserInputService:GetStringForKeyCode gives it, or
/// its name.
fn key_name(k: u32) -> String {
    match char::from_u32(k) {
        Some(c) if ('!'..='~').contains(&c) => c.to_ascii_uppercase().to_string(),
        _ if (256..=265).contains(&k) => (k - 256).to_string(),
        _ if (266..=270).contains(&k) => [".", "/", "*", "-", "+"][(k - 266) as usize].to_string(),
        _ if k == 272 => "=".to_string(),
        _ => enum_item_name("KeyCode", k).unwrap_or_default(),
    }
}

/// The binding's DisplayImage, or "".
pub fn image(d: &Document, label: Ref) -> String {
    match binding(d, label).and_then(|b| d.prop(b, "DisplayImage")) {
        Some(Variant::Content(c)) => c.as_uri().unwrap_or("").to_string(),
        Some(Variant::ContentId(c)) => c.as_str().to_string(),
        _ => String::new(),
    }
}

/// Its text: DisplayName, or its keys' names. "" beside an image.
pub fn text(d: &Document, label: Ref) -> String {
    let Some(b) = binding(d, label) else { return String::new() };
    if !image(d, label).is_empty() {
        return String::new();
    }
    if let Some(Variant::String(name)) = d.prop(b, "DisplayName").filter(|v| !matches!(v, Variant::String(s) if s.is_empty())) {
        return name;
    }
    let held = |names: &[&str]| -> Vec<u32> { names.iter().map(|p| key(d, b, p)).filter(|k| *k != 0).collect() };
    let mut keys = held(&["PrimaryModifier", "SecondaryModifier"]);
    keys.extend(match key(d, b, "KeyCode") {
        0 => held(&KEYS[1..]),
        k => vec![k],
    });
    keys.into_iter().map(key_name).collect::<Vec<_>>().join(" + ")
}
