//! Properties under the names that old models and scripts use for them. Each
//! one's deprecation note names the property it stands for
//! (create.roblox.com/docs/reference/engine).

use rbx_dom_weak::types::{BrickColor, Color3, Variant, Vector2};
use rbx_dom_weak::{Ustr, WeakDom};
use rustc_hash::FxHashMap;

use crate::doc::{enum_item_name, is_a};

/// Class, old name and new name.
const RENAMED: &[(&str, &str, &str)] = &[
    ("AvatarCollisionRules", "HitAndTouchDetectionMode", "TouchAndQueryDetectionMode"),
    ("GuiBase3d", "Color", "Color3"),
    ("GuiObject", "BackgroundColor", "BackgroundColor3"),
    ("GuiObject", "BorderColor", "BorderColor3"),
    ("ParticleEmitter", "VelocitySpread", "SpreadAngle"),
    ("SelectionBox", "SurfaceColor", "SurfaceColor3"),
    ("SelectionSphere", "SurfaceColor", "SurfaceColor3"),
    ("Sound", "MinDistance", "RollOffMinDistance"),
    ("TextBox", "FontSize", "TextSize"),
    ("TextBox", "TextColor", "TextColor3"),
    ("TextBox", "TextWrap", "TextWrapped"),
    ("TextButton", "FontSize", "TextSize"),
    ("TextButton", "TextColor", "TextColor3"),
    ("TextButton", "TextWrap", "TextWrapped"),
    ("TextLabel", "FontSize", "TextSize"),
    ("TextLabel", "TextColor", "TextColor3"),
    ("TextLabel", "TextWrap", "TextWrapped"),
    ("TorsionSpringConstraint", "LimitEnabled", "LimitsEnabled"),
];

/// The property that `old` of a `class` stands for.
pub fn renamed(class: &str, old: &str) -> Option<&'static str> {
    RENAMED.iter().find(|(c, name, _)| *name == old && is_a(class, c)).map(|(_, _, new)| *new)
}

/// Gives what a file holds under old names to the properties that have
/// replaced them. A new name in the file wins.
pub(crate) fn take_new_names(dom: &mut WeakDom) {
    let mut of_class: FxHashMap<Ustr, Vec<(Ustr, Ustr)>> = FxHashMap::default();
    let mut found = Vec::new();
    for inst in dom.descendants() {
        let names = of_class.entry(inst.class).or_insert_with(|| {
            RENAMED.iter().filter(|(c, _, _)| is_a(&inst.class, c)).map(|(_, old, new)| (Ustr::from(old), Ustr::from(new))).collect()
        });
        found.extend(names.iter().filter(|(old, _)| inst.properties.contains_key(old)).map(|names| (inst.referent(), *names)));
    }
    for (r, (old, new)) in found {
        let Some(inst) = dom.get_by_ref_mut(r) else { continue };
        let Some(value) = inst.properties.remove(&old) else { continue };
        if let (false, Some(value)) = (inst.properties.contains_key(&new), converted(&old, value)) {
            inst.properties.insert(new, value);
        }
    }
}

/// `value` of the property `old` in the type of its new one.
fn converted(old: &str, value: Variant) -> Option<Variant> {
    let brick = |number: i32| u16::try_from(number).ok().and_then(BrickColor::from_number);
    match (old, value) {
        ("FontSize", v) => {
            let item = match v {
                Variant::Enum(e) => e.to_u32(),
                Variant::Int32(i) => u32::try_from(i).ok()?,
                _ => return None,
            };
            enum_item_name("FontSize", item)?.strip_prefix("Size")?.parse().ok().map(Variant::Float32)
        }
        ("VelocitySpread", Variant::Float32(v)) => Some(Variant::Vector2(Vector2::new(v, v))),
        ("Color" | "SurfaceColor" | "BackgroundColor" | "BorderColor" | "TextColor", v) => {
            let c = match v {
                Variant::BrickColor(b) => b,
                Variant::Int32(i) => brick(i)?,
                Variant::Int64(i) => brick(i32::try_from(i).ok()?)?,
                _ => return None,
            }
            .to_color3uint8();
            Some(Variant::Color3(Color3::new(c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0)))
        }
        (_, v) => Some(v),
    }
}

#[cfg(test)]
mod tests {
    use crate::doc::Document;
    use rbx_dom_weak::types::Variant;
    use rbx_dom_weak::ustr;

    #[test]
    fn a_file_with_old_names_reaches_the_new_ones() {
        let file = r#"<roblox version="4">
<Item class="TextLabel" referent="a"><Properties><bool name="TextWrap">true</bool><int name="TextColor">21</int><token name="FontSize">7</token></Properties></Item>
<Item class="TextLabel" referent="n"><Properties><bool name="TextWrap">true</bool><bool name="TextWrapped">false</bool></Properties></Item>
<Item class="Sound" referent="b"><Properties><float name="MinDistance">33</float></Properties></Item>
<Item class="ParticleEmitter" referent="c"><Properties><float name="VelocitySpread">30</float></Properties></Item>
<Item class="TorsionSpringConstraint" referent="d"><Properties><bool name="LimitEnabled">true</bool></Properties></Item>
<Item class="SelectionBox" referent="e"><Properties><int name="SurfaceColor">21</int></Properties></Item>
<Item class="AvatarCollisionRules" referent="f"><Properties><token name="HitAndTouchDetectionMode">2</token></Properties></Item>
</roblox>"#;
        let dom = Document::decode(file.as_bytes()).unwrap();
        let at = |i: usize, name: &str| {
            let r = dom.root().children()[i];
            dom.get_by_ref(r).unwrap().properties.get(&ustr(name)).cloned()
        };
        assert_eq!(at(0, "TextWrapped"), Some(Variant::Bool(true)));
        assert_eq!(at(0, "TextWrap"), None);
        assert_eq!(at(0, "TextSize"), Some(Variant::Float32(24.0)));
        let red = |v: Option<Variant>| matches!(v, Some(Variant::Color3(c)) if (c.r - 196.0 / 255.0).abs() < 1e-3 && (c.g - 40.0 / 255.0).abs() < 1e-3);
        assert!(red(at(0, "TextColor3")), "{:?}", at(0, "TextColor3"));
        assert_eq!(at(1, "TextWrapped"), Some(Variant::Bool(false)), "the new name wins");
        let least = at(2, "RollOffMinDistance").or(at(2, "EmitterSize"));
        assert_eq!(least, Some(Variant::Float32(33.0)));
        assert!(matches!(at(3, "SpreadAngle"), Some(Variant::Vector2(v)) if v.x == 30.0 && v.y == 30.0));
        assert_eq!(at(4, "LimitsEnabled"), Some(Variant::Bool(true)));
        assert!(red(at(5, "SurfaceColor3")));
        assert!(matches!(at(6, "TouchAndQueryDetectionMode"), Some(Variant::Enum(e)) if e.to_u32() == 2));
    }
}
