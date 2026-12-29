//! What the viewport's side and the scripts' side of a playtest know only
//! through this process's memory (`share`, the editable images and meshes,
//! generated meshes), as messages for a host where the two sides have a
//! memory each: the browser player with its simulation in a worker of its
//! own. Every field of `GuiShare` that one side writes and the other reads
//! has to travel here, or it works only where both sides run together.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{mpsc::Receiver, Arc};

use rbx_dom_weak::types::Ref;
use rbx_dom_weak::Ustr;

use super::{published, share, CoreRequest, FocusEvent, FocusRequest, InspectView, Path2DPointData, StyledNode};
use crate::runtime::domains::anim::anim_images::Shown;
use crate::runtime::domains::assets_cloud::capture;
use crate::runtime::editable::{self, ImageUpdate};

#[path = "gui_mesh_files.rs"]
mod files;

/// Bytes that travel as one run, not one element at a time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blob(pub Arc<Vec<u8>>);

impl AsRef<[u8]> for Blob {
    fn as_ref(&self) -> &[u8] { &self.0 }
}

impl serde::Serialize for Blob {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for Blob {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl serde::de::Visitor<'_> for Bytes {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {
                Ok(v)
            }
        }
        d.deserialize_byte_buf(Bytes).map(|v| Self(Arc::new(v)))
    }
}

/// Entries of a map that are new, changed (`Some`) or gone (`None`).
type Changes<K, V> = Vec<(K, Option<V>)>;

fn changes<K: Copy + Eq + Hash, V: Clone + PartialEq>(sent: &mut HashMap<K, V>, now: &HashMap<K, V>) -> Changes<K, V> {
    let gone: Vec<K> = sent.keys().filter(|k| !now.contains_key(k)).copied().collect();
    let mut out: Changes<K, V> = Vec::new();
    for k in gone {
        sent.remove(&k);
        out.push((k, None));
    }
    for (k, v) in now {
        if sent.get(k) != Some(v) {
            sent.insert(*k, v.clone());
            out.push((*k, Some(v.clone())));
        }
    }
    out
}

fn merge<K: Eq + Hash, V>(map: &mut HashMap<K, V>, rev: &mut u64, changes: Changes<K, V>) {
    if changes.is_empty() {
        return;
    }
    for (k, v) in changes {
        merge_entry(map, k, v);
    }
    *rev = rev.wrapping_add(1);
}

fn merge_entry<K: Eq + Hash, V>(map: &mut HashMap<K, V>, key: K, value: Option<V>) {
    match value {
        Some(value) => map.insert(key, value),
        None => map.remove(&key),
    };
}

/// `now` when it differs from what the other side has.
fn news<T: Clone + PartialEq>(sent: &mut T, now: &T) -> Option<T> {
    (sent != now).then(|| {
        *sent = now.clone();
        now.clone()
    })
}

/// From the viewport to the scripts.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewNotes {
    focus: Vec<FocusEvent>,
    click: Option<(Ref, usize)>,
    hovered: Option<HashSet<Ref>>,
    pressed: Option<Option<Ref>>,
    loaded: Vec<String>,
    mouse_edges: Vec<(u8, bool, bool)>,
    buttons: [bool; 3],
    touch_dragging: bool,
    drags: Vec<(Ref, u8, f32, f32)>,
    page_scrolls: Vec<(Ref, i8, bool)>,
    selection_visible: Option<bool>,
    inspect_closed: bool,
    /// The picture a script's capture waits for, as PNG.
    picture: Option<Result<Blob, String>>,
}

/// From the scripts to the viewport.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct ScriptNotes<B = Blob> {
    focus: Vec<FocusRequest>,
    caret: Vec<(Ref, Option<i32>, Option<i32>)>,
    requests: Vec<CoreRequest>,
    emote_notice: Option<String>,
    inspect: Option<Option<InspectView>>,
    core_menu_open: Option<bool>,
    ui_nav_toggle_disabled: Option<bool>,
    selection_visible: Option<bool>,
    fullscreen: Option<bool>,
    microprofiler: Option<bool>,
    quality: Option<Option<u8>>,
    p2d: Vec<(Ref, u32)>,
    pages: Changes<Ref, (Ref, Ref, f32, i8)>,
    path2d: Changes<Ref, Vec<Path2DPointData>>,
    sorts: Changes<Ref, Vec<Ref>>,
    sprites: Changes<Ref, Shown>,
    styled: Vec<(u64, Ref, Option<StyledNode>)>,
    images: Vec<ImageUpdate>,
    /// Latest file by id, or None when its final owner is gone.
    meshes: files::Files<B>,
    bends: Vec<(String, editable::MeshUpdate<B>)>,
    /// A script's captures and the content id each one shows.
    captures: Vec<(Ref, String)>,
    /// A script's capture waits for a picture of the next frame.
    capture: bool,
}

#[cfg(target_arch = "wasm32")]
impl ScriptNotes {
    /// Immutable mesh payloads in wire order. The encoder checks slice
    /// identity and copies other writes normally, including every header.
    pub fn mesh_payloads(&self) -> impl Iterator<Item = &Blob> {
        use editable::MeshUpdate::*;
        let files = self.meshes.iter().filter_map(|(_, body)| body.as_ref().map(files::File::body));
        let bends = self.bends.iter().flat_map(|(_, update)| {
            let (first, second) = match update {
                Begin(_, _, b) | Positions(b) | Shaded(_, b) | Colors(_, b)
                | Texture(_, b) | Corners(_, _, b) | Mapped(_, _, b) | ColorDiff(_, b) => (b, None),
                Joined(_, _, layout, bytes) => (layout, Some(bytes)),
            };
            std::iter::once(first).chain(second)
        });
        files.chain(bends)
    }
}

/// The viewport's end.
#[derive(Default)]
pub struct ViewLink {
    received: files::Received,
    hovered: HashSet<Ref>,
    pressed: Option<Ref>,
    loaded: HashSet<String>,
    selection_visible: bool,
    picture: Option<Receiver<Result<Vec<u8>, String>>>,
}

/// The scripts' end.
#[derive(Default)]
pub struct ScriptLink {
    sent: files::Sent,
    inspect: Option<InspectView>,
    core_menu_open: bool,
    ui_nav_toggle_disabled: bool,
    selection_visible: bool,
    quality: Option<u8>,
    revs: [u64; 4],
    pages: HashMap<Ref, (Ref, Ref, f32, i8)>,
    path2d: HashMap<Ref, Vec<Path2DPointData>>,
    sorts: HashMap<Ref, Vec<Ref>>,
    sprites: HashMap<Ref, Shown>,
    images: HashMap<Ref, u64>,
    captures: HashSet<Ref>,
}

impl Drop for ViewLink {
    fn drop(&mut self) {
        for (id, _) in self.received.live.drain() {
            editable::forget_received(&id);
        }
    }
}

impl ViewLink {
    /// A new playtest: nothing of the last one is left on this side.
    pub fn start() -> Self {
        super::forget_published();
        // (no script runtime starts in this memory to do it)
        editable::serve();
        capture::forget();
        Self::default()
    }

    pub fn take(&mut self) -> ViewNotes {
        let picture = self.picture.as_ref().and_then(|p| p.try_recv().ok());
        if picture.is_some() {
            self.picture = None;
        }
        let picture = picture.map(|p| p.map(|png| Blob(Arc::new(png))));
        let mut sh = share();
        let published = published();
        let loaded: Vec<String> = if published.loaded.len() == self.loaded.len() {
            Vec::new()
        } else {
            published.loaded.difference(&self.loaded).cloned().collect()
        };
        self.loaded.extend(loaded.iter().cloned());
        ViewNotes {
            focus: std::mem::take(&mut sh.focus_events),
            click: sh.tb_focus_click.take(),
            hovered: news(&mut self.hovered, &sh.hovered),
            pressed: news(&mut self.pressed, &sh.pressed),
            loaded,
            mouse_edges: std::mem::take(&mut sh.mouse_edges),
            buttons: sh.buttons,
            touch_dragging: sh.touch_dragging,
            drags: std::mem::take(&mut sh.drags),
            page_scrolls: std::mem::take(&mut sh.page_scrolls),
            selection_visible: news(&mut self.selection_visible, &sh.selection_visible),
            inspect_closed: std::mem::take(&mut sh.inspect_closed),
            picture,
        }
    }

    /// Returns the properties that show an image whose pixels changed: the
    /// caller marks them in the document it draws.
    /// Resolve file references before either side of the frame can change.
    pub fn apply(&mut self, mut notes: ScriptNotes<impl AsRef<[u8]>>) -> Result<Vec<(Ref, Ustr)>, &'static str> {
        use roblox_editor_core::{assets, editable_source::MESH_OBJ_PREFIX};
        self.received.resolve(&mut notes.meshes, MESH_OBJ_PREFIX, assets::generated)?;
        let mut guard = share();
        let sh = &mut *guard;
        if let Some(last) = notes.focus.last() {
            sh.focus = last.target;
        }
        sh.focus_req.extend(notes.focus);
        sh.tb_script_sel.extend(notes.caret);
        sh.core_requests.extend(notes.requests);
        sh.emote_notice = notes.emote_notice.or(sh.emote_notice.take());
        if let Some(inspect) = notes.inspect {
            // (how far the player scrolled is this side's)
            let scroll = sh.inspect.as_ref().map_or(0.0, |i| i.scroll);
            sh.inspect = inspect.map(|i| InspectView { scroll, ..i });
        }
        if let Some(open) = notes.core_menu_open {
            sh.core_menu_open = open;
        }
        if let Some(on) = notes.selection_visible {
            (sh.selection_visible, self.selection_visible) = (on, on);
        }
        sh.p2d.extend(notes.p2d);
        drop(guard);
        {
            let mut published = published();
            let published = &mut *published;
            if let Some(off) = notes.ui_nav_toggle_disabled {
                published.ui_nav_toggle_disabled = off;
            }
            published.fullscreen_req = notes.fullscreen.or(published.fullscreen_req);
            published.microprofiler_req = notes.microprofiler.or(published.microprofiler_req);
            if let Some(level) = notes.quality {
                published.saved_quality = level;
            }
            merge(&mut published.pages, &mut published.pages_rev, notes.pages);
            for (r, points) in notes.path2d {
                merge_entry(&mut published.path2d, r, points);
                super::push_path2d_dirty(published, r);
            }
            for (r, order) in notes.sorts {
                merge_entry(&mut published.custom_sorts, r, order);
                super::push_custom_sort_dirty(published, r);
            }
            merge(&mut published.sprites, &mut published.sprites_rev, notes.sprites);
        }
        super::put_styled(notes.styled);
        if notes.capture {
            self.picture = Some(capture::picture());
        }
        for (id, file) in notes.meshes {
            match file {
                Some(files::File::Full(bytes)) => {
                    editable::put_mesh(&id, Arc::clone(&bytes.0));
                    if id.starts_with(MESH_OBJ_PREFIX) {
                        self.received.install(id, &bytes.0);
                    }
                }
                Some(files::File::Delta(..) | files::File::Pairs(..)) => return Err("Unresolved generated mesh"),
                None => {
                    if self.received.live.remove(&id).is_some() {
                        editable::forget_received(&id);
                    }
                }
            }
        }
        for (id, update) in notes.bends {
            editable::put_stream(&id, update);
        }
        for (object, id) in notes.captures {
            editable::show_capture(object, id);
        }
        Ok(editable::put_images(notes.images))
    }
}

impl ScriptLink {
    /// Before the playtest's scripts start: this side publishes from now on.
    pub fn start() -> Self {
        super::forget_published();
        published().styled_changes = Some(Default::default());
        capture::forget();
        roblox_editor_core::assets::publish_generated();
        Self::default()
    }

    /// Another viewport takes the place of the last one, whose memory is gone.
    /// The next `take` tells it all the scripts have published, as a first one
    /// would. What the player held or typed in with the last one is let go of.
    pub fn rejoin(&mut self) {
        self.sent = files::Sent::default();
        capture::ask_again();
        editable::reset_streams();
        roblox_editor_core::assets::publish_generated_again();
        let mut sh = share();
        let sh = &mut *sh;
        let mut published = published();
        published.styled_changes = Some(published.styled_by_doc.iter().flat_map(|(doc, nodes)| nodes.keys().map(|r| (*doc, *r))).collect());
        if let Some(focused) = sh.focus.take() {
            sh.focus_events.push((focused, false, false, None));
        }
        sh.hovered.clear();
        sh.pressed = None;
        for (button, held) in (1..).zip(std::mem::take(&mut sh.buttons)) {
            if held {
                sh.mouse_edges.push((button, false, false));
            }
        }
        sh.touch_dragging = false;
        // (`loaded` stays: the new one's own list only adds to it)
        let unlike = |rev: u64| rev.wrapping_sub(1);
        *self = Self {
            revs: [unlike(published.pages_rev), unlike(published.path2d_rev), unlike(published.custom_sorts_rev), unlike(published.sprites_rev)],
            ..Self::default()
        };
    }

    pub fn apply(&mut self, notes: ViewNotes) {
        if let Some(picture) = notes.picture {
            capture::answer(picture.map(|png| Arc::unwrap_or_clone(png.0)));
        }
        let mut sh = share();
        for event in &notes.focus {
            sh.focus = event.1.then_some(event.0);
        }
        sh.focus_events.extend(notes.focus);
        if notes.click.is_some() {
            sh.tb_focus_click = notes.click;
        }
        if let Some(hovered) = notes.hovered {
            sh.hovered = hovered;
        }
        if let Some(pressed) = notes.pressed {
            sh.pressed = pressed;
        }
        published().loaded.extend(notes.loaded);
        sh.mouse_edges.extend(notes.mouse_edges);
        sh.buttons = notes.buttons;
        sh.touch_dragging = notes.touch_dragging;
        sh.drags.extend(notes.drags);
        sh.page_scrolls.extend(notes.page_scrolls);
        if let Some(on) = notes.selection_visible {
            (sh.selection_visible, self.selection_visible) = (on, on);
        }
        if notes.inspect_closed {
            (sh.inspect, self.inspect) = (None, None);
            sh.inspect_closed = true;
        }
    }

    pub fn take(&mut self) -> ScriptNotes {
        let bends = editable::publish_meshes();
        let meshes = self.sent.publish(
            roblox_editor_core::assets::take_publications(),
            roblox_editor_core::editable_source::MESH_OBJ_PREFIX,
        );
        let images = editable::take_images(&mut self.images);
        let captures = editable::take_captures(&mut self.captures);
        let styled = super::take_styled();
        let mut sh = share();
        let mut published = published();
        let revs = [published.pages_rev, published.path2d_rev, published.custom_sorts_rev, published.sprites_rev];
        let old = std::mem::replace(&mut self.revs, revs);
        ScriptNotes {
            focus: std::mem::take(&mut sh.focus_req),
            caret: std::mem::take(&mut sh.tb_script_sel),
            requests: std::mem::take(&mut sh.core_requests),
            emote_notice: sh.emote_notice.take(),
            inspect: news(&mut self.inspect, &sh.inspect),
            core_menu_open: news(&mut self.core_menu_open, &sh.core_menu_open),
            ui_nav_toggle_disabled: news(&mut self.ui_nav_toggle_disabled, &published.ui_nav_toggle_disabled),
            selection_visible: news(&mut self.selection_visible, &sh.selection_visible),
            fullscreen: published.fullscreen_req.take(),
            microprofiler: published.microprofiler_req.take(),
            quality: news(&mut self.quality, &published.saved_quality),
            p2d: std::mem::take(&mut sh.p2d),
            pages: if old[0] == revs[0] { Vec::new() } else { changes(&mut self.pages, &published.pages) },
            path2d: if old[1] == revs[1] { Vec::new() } else { changes(&mut self.path2d, &published.path2d) },
            sorts: if old[2] == revs[2] { Vec::new() } else { changes(&mut self.sorts, &published.custom_sorts) },
            sprites: if old[3] == revs[3] { Vec::new() } else { changes(&mut self.sprites, &published.sprites) },
            styled,
            images,
            meshes,
            bends,
            captures,
            capture: capture::ask(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::share_channel;
    use rbx_dom_weak::{types::Variant, ustr};

    #[test]
    fn generated_mesh_retirement_cancels_unseen_files_and_clears_rejoin() {
        use roblox_editor_core::{assets, editable_source::MESH_OBJ_PREFIX};
        let _turn = capture::TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _alone = crate::gui::alone_on_channels();
        let id = format!("{MESH_OBJ_PREFIX}{}", Ref::new());
        let mut view = { let _c = share_channel(1); ViewLink::start() };
        let mut scripts = { let _c = share_channel(2); ScriptLink::start() };
        let send = |scripts: &mut ScriptLink| {
            let _c = share_channel(2);
            scripts.take()
        };
        assets::register_generated(&id, vec![1u8]);
        assets::retire_generated(&id);
        assert!(!send(&mut scripts).meshes.iter().any(|(key, _)| key == &id));
        assets::register_generated(&id, vec![2u8]);
        let first = send(&mut scripts);
        assert!(first.meshes.iter().any(|(key, data)| key == &id && data.is_some()));
        { let _c = share_channel(1); view.apply(first).unwrap(); }
        assert!(view.received.live.contains_key(&id));
        assets::register_generated(&id, vec![3u8]);
        assets::retire_generated(&id);
        let last = send(&mut scripts);
        assert!(last.meshes.iter().any(|(key, data)| key == &id && data.is_none()));
        { let _c = share_channel(1); view.apply(last).unwrap(); }
        assert!(!view.received.live.contains_key(&id));
        assert!(assets::generated(&id).is_none());
        { let _c = share_channel(2); scripts.rejoin(); }
        assert!(!send(&mut scripts).meshes.iter().any(|(key, _)| key == &id));
        assets::register_generated(&id, vec![4u8]);
        { let _c = share_channel(1); view.apply(send(&mut scripts)).unwrap(); }
        drop(view);
        assert!(assets::generated(&id).is_none());
    }

    /// The two sides have a share each, as two workers do.
    #[test]
    fn notes_cross_between_two_memories_once() {
        let _turn = capture::TESTS.lock().unwrap_or_else(|e| e.into_inner());
        const VIEW: u8 = 1;
        const SCRIPTS: u8 = 2;
        let (a, b) = (Ref::new(), Ref::new());
        let _alone = crate::gui::alone_on_channels();
        let mut view = { let _c = share_channel(VIEW); ViewLink::start() };
        let mut scripts = { let _c = share_channel(SCRIPTS); ScriptLink::start() };
        {
            let _c = share_channel(VIEW);
            let mut sh = share();
            let mut published = published();
            sh.hovered.insert(a);
            sh.drags.push((a, 1, 3.0, 4.0));
            published.loaded.insert("rbxassetid://1".into());
            sh.selection_visible = true;
        }
        let notes = { let _c = share_channel(VIEW); view.take() };
        {
            let _c = share_channel(SCRIPTS);
            scripts.apply(notes);
            let mut sh = share();
            let mut published = published();
            assert!(sh.hovered.contains(&a) && published.loaded.contains("rbxassetid://1") && sh.selection_visible);
            assert_eq!(std::mem::take(&mut sh.drags), [(a, 1, 3.0, 4.0)]);
            sh.core_requests.push(CoreRequest::Menu);
            published.pages.insert(a, (a, b, 0.5, 1));
            published.pages_rev += 1;
            published.path2d.insert(b, vec![Path2DPointData::default()]);
            published.path2d_rev += 1;
            published.sprites.insert(b, Shown { uri: "s".into(), offset: [8.0, 0.0], size: [4.0, 4.0] });
            published.sprites_rev += 1;
            sh.core_menu_open = true;
            drop((sh, published));
            super::super::update_styled_props(7, &[(a, ustr("Visible"), Variant::Bool(false))], &[], Vec::new());
        }
        let notes = { let _c = share_channel(SCRIPTS); scripts.take() };
        assert_eq!(notes.selection_visible, None, "the view's own change is no news to it");
        {
            let _c = share_channel(VIEW);
            view.apply(notes).unwrap();
            let mut sh = share();
            let mut published = published();
            assert_eq!(std::mem::take(&mut sh.core_requests), [CoreRequest::Menu]);
            assert_eq!(published.pages.get(&a), Some(&(a, b, 0.5, 1)));
            assert!(published.path2d.contains_key(&b) && sh.core_menu_open);
            assert_eq!(published.sprites[&b].offset, [8.0, 0.0]);
            assert_eq!(published.styled_by_doc[&7][&a].get_val(ustr("Visible")), Some(&Variant::Bool(false)));
        }
        // Nothing changed since: nothing travels. Then an entry goes.
        {
            let _c = share_channel(SCRIPTS);
            let quiet = scripts.take();
            assert!(quiet.sprites.is_empty() && quiet.pages.is_empty() && quiet.path2d.is_empty() && quiet.styled.is_empty() && quiet.requests.is_empty());
            assert_eq!(quiet.core_menu_open, None);
            let mut sh = share();
            let mut published = published();
            published.pages.remove(&a);
            published.pages_rev += 1;
            drop((sh, published));
            super::super::update_styled_props(7, &[], &[(a, None)], Vec::new());
        }
        let notes = { let _c = share_channel(SCRIPTS); scripts.take() };
        // A capture asks for one picture and gets it with the next notes.
        let script = capture::picture();
        let (asks, again) = { let _c = share_channel(SCRIPTS); (scripts.take(), scripts.take()) };
        assert!(asks.capture && !again.capture && !notes.capture);
        {
            let _c = share_channel(VIEW);
            view.apply(asks).unwrap();
            assert!(view.take().picture.is_none(), "no frame is drawn yet");
            capture::answer(Ok(vec![1, 2]));
            assert_eq!(view.take().picture, Some(Ok(Blob(Arc::new(vec![1, 2])))));
            assert!(view.take().picture.is_none());
        }
        assert_eq!(script.try_recv(), Ok(Ok(vec![1, 2])));
        // The capture a script got is known where it is drawn.
        editable::show_capture(a, "rbxtemp://roblox-editor/capture/test.png".into());
        let (made, again) = { let _c = share_channel(SCRIPTS); (scripts.take(), scripts.take()) };
        assert!(made.captures.iter().any(|(r, id)| *r == a && id.ends_with("capture/test.png")) && again.captures.is_empty());
        let _c = share_channel(VIEW);
        let quiet = view.take();
        assert!(quiet.hovered.is_none() && quiet.loaded.is_empty() && quiet.selection_visible.is_none());
        view.apply(notes).unwrap();
        assert!(published().pages.is_empty() && !published().styled_by_doc.contains_key(&7));
    }
}
