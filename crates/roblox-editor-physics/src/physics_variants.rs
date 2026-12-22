//! What each part's material physically resolves to through MaterialService, kept so an
//! edit there finds the parts it changes.
//!
//! A MaterialVariant's CustomPhysicalProperties (or its name, its BaseMaterial, or the
//! service's override for a material) reaches every part using it, which no mark on the
//! parts themselves says. The table is read again when such an instance is marked and
//! compared with the one before: an edit that changes no physical property (a variant's
//! textures) rebuilds nothing.

use super::*;

#[derive(Default, PartialEq)]
pub(super) struct Variants {
    /// (base material, variant name) → its own physical properties, if it has any.
    own: HashMap<(String, String), Option<PhysicalProperties>>,
    /// Base material → the variant MaterialService names for it.
    overrides: HashMap<String, String>,
}

fn material_of(doc: &Document, r: Ref, key: &str) -> String {
    enum_u32(doc.prop(r, key)).and_then(|v| doc::enum_item_name("Material", v)).unwrap_or_else(|| "Plastic".into())
}

fn text(v: Option<Variant>) -> Option<String> {
    match v {
        Some(Variant::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

impl Variants {
    pub(super) fn read(doc: &Document) -> Variants {
        let mut out = Variants::default();
        let Some(ms) = doc.find_child(doc.dom.root_ref(), "MaterialService").and_then(|r| doc.dom.get_by_ref(r)) else { return out };
        if ms.children().is_empty() {
            return out;
        }
        for i in doc.dom.descendants_of(ms.referent()).filter(|i| i.class == "MaterialVariant") {
            // (the first of a name wins, as in `variant_props`)
            let base = material_of(doc, i.referent(), "BaseMaterial");
            if let Some(name) = text(doc.prop(ms.referent(), &format!("{base}Name"))) {
                out.overrides.insert(base.clone(), name);
            }
            out.own.entry((base, i.name.clone())).or_insert_with(|| match doc.prop(i.referent(), "CustomPhysicalProperties") {
                Some(Variant::PhysicalProperties(rbx_dom_weak::types::PhysicalProperties::Custom(c))) => Some(custom_props(&c)),
                _ => None,
            });
        }
        out
    }

    fn of(&self, mat: &str, name: Option<&str>) -> Option<PhysicalProperties> {
        let own = |n: &str| self.own.get(&(mat.to_owned(), n.to_owned())).copied().flatten();
        name.and_then(own).or_else(|| self.overrides.get(mat).and_then(|n| own(n)))
    }

    /// Whether this mark may change the table: a MaterialVariant's physical side, its
    /// coming or going, or a MaterialService override.
    pub(super) fn touched_by(doc: &Document, m: &doc::Mark) -> bool {
        match m {
            // (the property first: most of a frame's marks are poses)
            doc::Mark::Prop(r, name) => (matches!(name.as_str(), "CustomPhysicalProperties" | "BaseMaterial") || name.as_str().ends_with("Name"))
                && doc.class_of(*r).is_some_and(|c| matches!(c.as_str(), "MaterialVariant" | "MaterialService")),
            // (a removed instance has no class any more)
            doc::Mark::Tree(r) => doc.class_of(*r).is_none_or(|c| matches!(c.as_str(), "MaterialVariant" | "MaterialService"))
                || doc.dom.get_by_ref(*r).is_some_and(|i| {
                    doc.dom.get_by_ref(i.parent()).is_some_and(|p| p.class == "MaterialService")
                }),
        }
    }
}

impl Physics {
    /// Reads the table again and lists the parts whose physical properties it changed.
    pub(super) fn variant_edits(&mut self, doc: &Document) -> Vec<Ref> {
        let new = Variants::read(doc);
        if new == self.variants {
            return Vec::new();
        }
        let old = std::mem::replace(&mut self.variants, new);
        self.parts
            .keys()
            .copied()
            .filter(|&r| {
                if matches!(doc.prop(r, "CustomPhysicalProperties"), Some(Variant::PhysicalProperties(rbx_dom_weak::types::PhysicalProperties::Custom(_)))) {
                    return false;
                }
                let mat = material_of(doc, r, "Material");
                let name = text(doc.prop(r, "MaterialVariant"));
                old.of(&mat, name.as_deref()) != self.variants.of(&mat, name.as_deref())
            })
            .collect()
    }
}
