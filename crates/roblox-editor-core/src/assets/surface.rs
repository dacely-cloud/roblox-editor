//! A complete set of surface mip chains. On the web these remain in the
//! transferable reply. Only rows uploaded this frame enter Wasm memory.
use super::{texture, Composite};
use std::{borrow::Cow, ops::Range, sync::Arc};

/// One chain in a queued surface.
pub enum Chain {
    Local(Vec<u8>),
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    Page(js_sys::Uint8Array),
}

impl Chain {
    #[cfg(target_arch = "wasm32")]
    pub fn page(bytes: js_sys::Uint8Array) -> Self {
        // The Actor build cannot hold JS references across threads.
        #[cfg(target_feature = "atomics")]
        return Self::Local(bytes.to_vec());
        #[cfg(not(target_feature = "atomics"))]
        Self::Page(bytes)
    }

    pub fn view(&self) -> Bytes<'_> {
        match self {
            Self::Local(bytes) => Bytes::Local(bytes),
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            Self::Page(bytes) => Bytes::Page(bytes),
        }
    }
}

/// Borrowed bytes of a source file or an upload. Neither requires a copy to make a view.
#[derive(Clone, Copy)]
pub enum Bytes<'a> {
    Local(&'a [u8]),
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    Page(&'a js_sys::Uint8Array),
}

impl<'a> Bytes<'a> {
    pub fn byte_len(self) -> usize {
        match self {
            Self::Local(data) => data.len(),
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            Self::Page(data) => data.length() as usize,
        }
    }

    /// The upload cursor has checked the range against the chain length.
    pub fn rows(self, range: Range<usize>) -> Cow<'a, [u8]> {
        match self {
            Self::Local(data) => Cow::Borrowed(&data[range]),
            #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
            Self::Page(data) => Cow::Owned(data.subarray(range.start as u32, range.end as u32).to_vec()),
        }
    }
}

/// Dimensions and all mip levels of one file-backed map.
pub type Map = (u32, u32, Chain);
pub type View<'a> = (u32, u32, Bytes<'a>);

pub fn view((width, height, chain): &Map) -> View<'_> {
    (*width, *height, chain.view())
}

/// Owns its memory reservation until the last row is uploaded or the
/// request is cancelled.
pub struct FileSurface {
    pub colour: Map,
    pub packed: Option<Map>,
    pub mask: Option<Map>,
    pub waiting: Option<texture::Waiting>,
    pub transferred: usize,
}

impl From<Composite> for FileSurface {
    fn from(c: Composite) -> Self {
        let image = |rgba: texture::Rgba| (rgba.width, rgba.height, Chain::Local(rgba.pixels));
        Self {
            colour: image(c.image),
            mask: c.mask.map(|m| image(Arc::unwrap_or_clone(m))),
            packed: c.packed.map(|(w, h, chain)| (w, h, Chain::Local(chain))),
            waiting: None,
            transferred: 0,
        }
    }
}
