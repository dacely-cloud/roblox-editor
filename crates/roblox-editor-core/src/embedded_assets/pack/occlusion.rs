//! Interior boxes for conservative, view-dependent light visibility.
//! The reader travels with Air. Keeping the mesh URI as a normal Value
//! lets the Studio exporter translate it alongside the visible MeshPart.

mod cells;

use super::super::{MAX_PAYLOAD, text};
use super::{Part, attributes, base64_encode, remove};
use rbx_dom_weak::{
    InstanceBuilder, WeakDom,
    types::{Ref, Variant, Vector3},
};

const READER: &str = "NexaSolidReader";
const VERSION: &str = "interior-v1";
const ROW: &str = "NexaInterior";

/// Rebuild only our own records before collecting the place's references.
/// A saved hint must never keep a removed mesh in the next store.
pub(super) fn readers(dom: &mut WeakDom) -> Vec<Ref> {
    let mut readers = Vec::new();
    let mut old = Vec::new();
    for module in dom
        .descendants()
        .filter(|i| matches!(i.class.as_str(), "ModuleScript" | "LocalScript") && text(i, READER) == Some(VERSION))
    {
        readers.push(module.referent());
        for &child in module.children() {
            if dom
                .get_by_ref(child)
                .is_some_and(|row| row.class == "StringValue" && text(row, ROW) == Some(VERSION))
            {
                old.push(child);
            }
        }
    }
    remove(dom, old);
    readers
}

pub(super) struct Record(cells::Interior);

impl Record {
    /// Measure the exact delivered bytes, including any file format conversion.
    pub(super) fn packed(part: &Part) -> Option<Self> {
        if part.bytes > MAX_PAYLOAD {
            return None;
        }
        let bytes = zstd::bulk::decompress(&part.compressed, part.bytes).ok()?;
        Self::read(&bytes)
    }

    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        cells::boxes(bytes).map(Self)
    }

    pub(super) fn attach(self, dom: &mut WeakDom, readers: &[Ref], id: u64) {
        let [x, y, z] = self.0.extent;
        let mut fields = attributes(&[
            (ROW, Variant::String(VERSION.into())),
            ("Bounds", Variant::String(base64_encode(&self.0.bounds))),
            ("Extent", Variant::Vector3(Vector3::new(x, y, z))),
        ]);
        if !self.0.cuboids.is_empty() {
            fields.insert("Cuboids".to_owned(), Variant::String(base64_encode(&self.0.cuboids)));
        }
        let meta = Variant::Attributes(fields);
        for &reader in readers {
            dom.insert(
                reader,
                InstanceBuilder::new("StringValue")
                    .with_name(id.to_string())
                    .with_property("Value", format!("rbxassetid://{id}"))
                    .with_property("Attributes", meta.clone()),
            );
        }
    }
}
