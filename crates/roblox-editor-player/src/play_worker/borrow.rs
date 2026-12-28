/// A bend is applied before this packet is dropped. Accept only borrowed
/// binary values, retaining the owned Blob decoder's rejection of strings
/// and sequences. Files and image updates still need their own storage.
pub(super) struct MeshBody<'a>(&'a [u8]);

impl AsRef<[u8]> for MeshBody<'_> {
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

impl<'de> serde::Deserialize<'de> for MeshBody<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl<'de> serde::de::Visitor<'de> for Bytes {
            type Value = MeshBody<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_borrowed_bytes<E>(self, bytes: &'de [u8]) -> Result<Self::Value, E> {
                Ok(MeshBody(bytes))
            }
        }
        d.deserialize_bytes(Bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::MeshBody;
    use roblox_editor_engine::gui::link::Blob;

    #[test]
    fn borrowed_mesh_body_checks_the_same_wire_values_as_owned_bytes() {
        let packet = [0xc4, 2, 7, 9];
        let body = rmp_serde::from_slice::<MeshBody<'_>>(&packet).unwrap();
        assert!(std::ptr::eq(body.as_ref(), &packet[2..]));
        for invalid in [&[0xc4, 2, 7][..], &[0x91, 7], &[0xa1, b'x'], &[0xc0]] {
            assert!(rmp_serde::from_slice::<Blob>(invalid).is_err());
            assert!(rmp_serde::from_slice::<MeshBody<'_>>(invalid).is_err());
        }
    }
}
