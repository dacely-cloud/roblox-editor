//! Shared drawing and input for the player and Studio's 3D view.

use egui::{Color32, PointerButton, Pos2, Rect, Vec2};
use glam::{Mat3, Vec3};
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::{math::Xform, mech};
use roblox_editor_engine::theme;
use roblox_editor_render::{render::{Frame, LineVertex, PartDraw, vf::Request}, scene};

use crate::{light_follow, surface_need, 
    game::{Game, Loading},
    sky_work, surface_work,
};

/// A detached client is always live. Movie and still scheduling belongs to
/// the viewport that requested it.
enum RoomView {
    Main { rasterize: bool },
    Client,
}

// Glass has a dedicated render kind, but GlassTransparentFS still needs
// its built-in colour alpha, normal and roughness maps. ForceField shares
// kind 3 until instance upload and must keep its separate pulse texture.
fn uses_part_pack(kind: f32, material_id: u32) -> bool {
    kind < 0.5 || (kind == 3.0 && material_id == 1568)
}

impl Game {
    /// This frame's Highlight instances (highlight.rs): enabled, adorning
    /// (Adornee, else the parent) something in the Workspace; the parts
    /// they cover are the adornee and its descendant parts. The list of
    /// Highlights is kept by a class index fed from the change journal (a
    /// full walk only when the document is new), not by walking the place.
    fn highlight_draws(&mut self) -> Vec<roblox_editor_render::highlight::HighlightDraw> {
        use rbx_dom_weak::types::Variant as V;
        let refs = {
            let index = self
                .highlight_index
                .get_or_insert_with(|| roblox_editor_core::doc::ClassIndex::new(roblox_editor_core::doc::Reader::Highlights));
            index.update(&mut self.doc, |c| c == "Highlight");
            if index.list().is_empty() {
                return Vec::new();
            }
            index.list().to_vec()
        };
        let d = &self.doc;
        let Some(ws) = d.workspace() else { return Vec::new() };
        let color = |r: Ref, k: &str, dflt: [f32; 3]| match d.prop(r, k) {
            Some(V::Color3(c)) => [c.r, c.g, c.b],
            Some(V::Color3uint8(c)) => [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0],
            _ => dflt,
        };
        let num = |r: Ref, k: &str, dflt: f32| match d.prop(r, k) {
            Some(V::Float32(v)) => v,
            Some(V::Float64(v)) => v as f32,
            _ => dflt,
        };
        let mut out = Vec::new();
        let mut places = roblox_editor_render::highlight::MAX;
        for h in refs {
            if !d.exists(h) {
                continue;
            }
            let adornee = match d.prop(h, "Adornee") {
                Some(V::Ref(a)) if d.exists(a) => a,
                _ => match d.dom.get_by_ref(h) {
                    Some(i) => i.parent(),
                    None => continue,
                },
            };
            if adornee.is_none() || !d.is_ancestor(ws, adornee) {
                continue;
            }
            // (a disabled Highlight takes one of the places)
            if places == 0 {
                break;
            }
            places -= 1;
            if matches!(d.prop(h, "Enabled"), Some(V::Bool(false))) {
                continue;
            }
            let items: Vec<Ref> = std::iter::once(adornee)
                .chain(d.dom.descendants_of(adornee).map(|i| i.referent()))
                .filter(|r| self.scene.get(*r).is_some())
                .collect();
            if items.is_empty() {
                continue;
            }
            let fill = color(h, "FillColor", [1.0, 0.0, 0.0]);
            let outline = color(h, "OutlineColor", [1.0, 1.0, 1.0]);
            let fa = (1.0 - num(h, "FillTransparency", 0.5)).clamp(0.0, 1.0);
            let oa = (1.0 - num(h, "OutlineTransparency", 0.0)).clamp(0.0, 1.0);
            let on_top = !matches!(d.prop(h, "DepthMode"), Some(V::Enum(e)) if e.to_u32() == 1);
            out.push(roblox_editor_render::highlight::HighlightDraw {
                items,
                fill: [fill[0], fill[1], fill[2], fa],
                outline: [outline[0], outline[1], outline[2], oa],
                on_top,
                outline_px: 0.0,
                include_invisible: false,
            });
        }
        out
    }

    /// This frame's visible `ForceField` instances under Workspace, maintained
    /// incrementally from the document change journal so adding, removing, or
    /// toggling `ForceField.Visible` updates live in both Edit and Play modes.
    ///
    /// Only collects draws when [`roblox_editor_render::forcefield::ForceFieldStyle::Enhanced`]
    /// is active; the default [`ForceFieldStyle::Studio`] renders solely through
    /// the particle pipeline in `effects.rs`.
    fn forcefield_draws(&mut self) -> Vec<roblox_editor_render::forcefield::ForceFieldDraw> {
        if roblox_editor_render::forcefield::style() != roblox_editor_render::forcefield::ForceFieldStyle::Enhanced {
            return Vec::new();
        }
        let refs = {
            let index = self
                .forcefield_index
                .get_or_insert_with(|| roblox_editor_core::doc::ClassIndex::new(roblox_editor_core::doc::Reader::ForceFields));
            index.update(&mut self.doc, |c| c == "ForceField");
            if index.list().is_empty() {
                return Vec::new();
            }
            index.list().to_vec()
        };
        roblox_editor_render::forcefield::collect_forcefields(&self.doc, &refs)
    }
}

/// The corners of a box face's Decal / Texture quad in the part's unit box,
/// for the face (Enum.NormalId) and its outward normal `n`: the face's own
/// corners (±0.5 on every axis) in the image's order, top-left, top-right,
/// bottom-right, bottom-left.
fn decal_face_corners(face: u32, n: Vec3) -> [Vec3; 4] {
    // (as decal_face_uv: the directions u and v grow in)
    let (u, v) = match face {
        0 => (-Vec3::Z, -Vec3::Y),
        1 => (-Vec3::X, -Vec3::Z),
        2 => (Vec3::X, -Vec3::Y),
        3 => (Vec3::Z, -Vec3::Y),
        4 => (Vec3::X, -Vec3::Z),
        _ => (-Vec3::X, -Vec3::Y),
    };
    [(-u - v) * 0.5, (u - v) * 0.5, (u + v) * 0.5, (-u + v) * 0.5].map(|c| c + n * 0.5)
}

/// The decal quad's two triangles over `decal_face_corners`, wound
/// counter-clockwise seen from outside the face. The image's u × v points
/// into the part, so the corner order 0-1-2 faced inward: every Decal /
/// Texture plane drew as a back face, fs_part turned its normal into the part
/// (no sun, and the light grid read inside the part's own voxels: dark in the
/// middle, lighter toward the edges).
const DECAL_QUAD: [usize; 6] = [0, 2, 1, 0, 3, 2];

/// A Texture's tiling on a MeshPart (uv scale and offset over the face's
/// 0..1 image coordinates): Studio 0.747 anchors the tiles at the face's
/// centre, u = (x from the centre + OffsetStudsU) / StudsPerTileU (v the
/// same, downward), where a plain Part anchors them at the face's top-left
/// corner (tools/decalprobe.py, two tilings: 1.5 / 0.25, 0.5 and
/// 1.2, 0.9 / 0.4, 0.3, on a MeshPart and a Part side by side).
fn mesh_texture_uvt(tiling: Option<[f32; 4]>, w: f32, h: f32) -> [f32; 4] {
    match tiling {
        Some([su, sv, ou, ov]) => {
            let (su, sv) = (su.max(0.01), sv.max(0.01));
            [w / su, h / sv, ((ou - w * 0.5) / su).rem_euclid(1.0), ((ov - h * 0.5) / sv).rem_euclid(1.0)]
        }
        None => roblox_editor_render::render::PartDraw::NO_UVT,
    }
}

/// The longest side that the surface `key` is made with for `part`; one that is there
/// with less is made again.
fn surface_side(
    draw_cache: &mut DrawCache,
    textures: &mut roblox_editor_core::assets::TextureCache,
    renderer: &roblox_editor_render::render::Renderer,
    eye: Option<&surface_need::Eye>,
    (part, at): (Ref, &Xform),
    key: &str,
    shown: surface_need::Shown,
) -> u32 {
    let wanted = draw_cache.needs.show(eye, part, at, key, shown);
    if let Some(slot) = textures.composite_index(key) {
        textures.sharpen(key, wanted.min(renderer.screen_texture_side(Some(slot))));
    }
    wanted.min(renderer.screen_texture_side(None))
}

/// A SurfaceAppearance's composite, made on an asset worker
/// (TextureCache::composite): its colour map `base`; NormalMap xy,
/// RoughnessMap and MetalnessMap (`maps` 0..3, absent ones flat) packed
/// into one `w` × `h` map (`pack_surface_maps`) with its data mip chain;
/// the emissive mask (`maps` 3), with the occlusion map (`maps` 4, when
/// asked for) in its green.
pub(crate) fn surface_composite(
    base: roblox_editor_core::texture::Rgba,
    maps: &[Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>],
    w: u32,
    h: u32,
) -> roblox_editor_core::assets::Composite {
    let pack = || roblox_editor_core::assets::Composite::packed_chain(w, h, pack_surface_maps(w, h, maps));
    let mask = || {
        let mask = maps.get(3).cloned().flatten();
        if maps.len() > 4 {
            return Some(std::sync::Arc::new(mask_with_occlusion(mask.as_deref(), maps[4].as_deref())));
        }
        mask
    };
    let (mut c, packed, mask) = if roblox_editor_core::texture::frame_threads() > 1 {
        std::thread::scope(|scope| {
            let (packed, mask) = (scope.spawn(pack), scope.spawn(mask));
            let c = roblox_editor_core::assets::Composite::new(base);
            match (packed.join(), mask.join()) {
                (Ok(packed), Ok(mask)) => (c, packed, mask),
                (Err(e), _) | (_, Err(e)) => std::panic::resume_unwind(e),
            }
        })
    } else {
        (roblox_editor_core::assets::Composite::new(base), pack(), mask())
    };
    c.mask = mask;
    c.packed = Some((w, h, packed));
    c
}

/// Pack both scalar fields in the smallest common grid. Swapping the
/// occlusion axes keeps a wide mask and a tall map from multiplying their
/// long sides. The shader uses the same swap for UVs and both derivatives.
pub(crate) fn mask_layout(
    mask: Option<(u32, u32)>,
    occlusion: Option<(u32, u32)>,
) -> ((u32, u32), bool) {
    let extent = |size: Option<(u32, u32)>| size.map_or((1, 1), |(w, h)| (w.max(1), h.max(1)));
    let (mw, mh) = extent(mask);
    let (ow, oh) = extent(occlusion);
    let grid = |w, h| (mw.max(w), mh.max(h));
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let (direct, swapped) = (grid(ow, oh), grid(oh, ow));
    let transpose = area(swapped) < area(direct);
    let size = if transpose { swapped } else { direct };
    if size == (1, 1) {
        // The shared 1×1 black placeholder means AO is still loading.
        return ((2, 2), false);
    }
    // A native grid already fits its decoded image. Only a new rectangle
    // combining axes from different images needs the packed surface budget.
    let size = if area(size) > area((mw, mh)).max(area((ow, oh))) {
        let (w, h) = pack_size(std::iter::once(size), u32::MAX);
        // Raw sources can exceed the packed-map budget. Keep at least
        // the occlusion resolution that the original texture would hold.
        let (aw, ah) = if transpose { (oh, ow) } else { (ow, oh) };
        if aw > w || ah > h { (aw, ah) } else { (w, h) }
    } else {
        size
    };
    (size, transpose)
}

/// Red is emission (default off), green is occlusion (default open).
/// Blue stores the occlusion axis order, constant across the mip chain.
pub(crate) fn mask_with_occlusion(
    mask: Option<&roblox_editor_core::texture::Rgba>,
    occlusion: Option<&roblox_editor_core::texture::Rgba>,
) -> roblox_editor_core::texture::Rgba {
    let size = |i: &roblox_editor_core::texture::Rgba| (i.width, i.height);
    let ((w, h), transpose) = mask_layout(mask.map(size), occlusion.map(size));
    let marker = if transpose { 255 } else { 0 };
    let mut pixels = [0, 255, marker, 255].repeat(w as usize * h as usize);
    for (field, channel, swapped) in [(mask, 0, false), (occlusion, 1, transpose)] {
        let Some(image) = field else { continue };
        if !swapped && size(image) == (w, h) {
            for (dst, src) in pixels.chunks_exact_mut(4).zip(image.pixels.chunks(4)) {
                dst[channel] = src[0];
            }
            continue;
        }
        let (iw, ih) = if swapped { (image.height, image.width) } else { size(image) };
        let (dx, dy) = if swapped { (image.width as usize, 1) } else { (1, image.width as usize) };
        // Advance by floor(x * iw / w), carrying the fractional step.
        let step = (iw / w) as usize * dx;
        let remainder = u64::from(iw % w);
        for (y, row) in pixels.chunks_exact_mut(w as usize * 4).enumerate() {
            let mut idx = (y as u64 * u64::from(ih) / u64::from(h)) as usize * dy;
            let mut carry = 0;
            for dst in row.chunks_exact_mut(4) {
                if let Some(&value) = image.pixels.get(idx * 4) {
                    dst[channel] = value;
                }
                idx += step;
                carry += remainder;
                if carry >= u64::from(w) {
                    idx += dx;
                    carry -= u64::from(w);
                }
            }
        }
    }
    roblox_editor_core::texture::Rgba { width: w, height: h, pixels }
}

/// A SurfaceAppearance's composite inputs: NormalMap, RoughnessMap and
/// MetalnessMap (`maps`, 0..3), the emissive mask (3) and, when set,
/// OcclusionMapContent (4).
fn surface_inputs(
    maps: Option<[Option<String>; 3]>,
    mask: Option<&String>,
    occlusion: Option<String>,
) -> Vec<Option<String>> {
    let mut ids = maps.map(|m| m.to_vec()).unwrap_or_else(|| vec![None, None, None]);
    ids.push(mask.cloned());
    if occlusion.is_some() {
        ids.push(occlusion);
    }
    ids
}

/// The right button of a camera look that it began.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LookButton {
    Down,
    /// It came up; the scripts hear of that with this input.
    Up(u64),
    /// They have run with it, last with this input. The camera's script of that
    /// very frame may have run before it, so the next answer counts.
    Heard(u64),
}

/// A right-drag camera look in progress: the cursor is hidden and grabbed.
#[derive(Debug, Clone)]
pub struct LookGrab {
    /// Where the cursor was when the drag began; it is put back on release.
    pub start: Pos2,
    pub confined: bool,
    pub(crate) frames: u32,
    /// Consecutive frames the pointer still moved while supposedly locked.
    pub(crate) moving: u32,
}

/// The lock the page was last asked for: none, one that lasts, or one held by
/// the right button.
#[cfg(target_arch = "wasm32")]
static WEB_POINTER_LOCK_WANT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Which viewport owns HTML5 Pointer Lock on web: `0` for the main viewport
/// (or unlocked), or `win.client_id` for a `PlayClient` tab/window. Prevents
/// an unfocused client tab from cancelling the focused client's active lock.
#[cfg(target_arch = "wasm32")]
static WEB_POINTER_LOCK_OWNER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(target_arch = "wasm32")]
fn web_set_pointer_lock(owner: u64, on: bool, held: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if on {
        WEB_POINTER_LOCK_OWNER.store(owner, Relaxed);
        let want = 1 + u8::from(held);
        if WEB_POINTER_LOCK_WANT.swap(want, Relaxed) != want {
            roblox_editor_core::studio_vfs::set_pointer_lock(true, held);
        }
    } else {
        let cur = WEB_POINTER_LOCK_OWNER.load(Relaxed);
        if cur == owner || cur == 0 {
            WEB_POINTER_LOCK_OWNER.store(0, Relaxed);
            if WEB_POINTER_LOCK_WANT.swap(0, Relaxed) != 0 {
                roblox_editor_core::studio_vfs::set_pointer_lock(false, false);
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn web_release_any_pointer_lock() {
    use std::sync::atomic::Ordering::Relaxed;
    WEB_POINTER_LOCK_OWNER.store(0, Relaxed);
    WEB_POINTER_LOCK_WANT.store(0, Relaxed);
    roblox_editor_core::studio_vfs::set_pointer_lock(false, false);
    roblox_editor_core::studio_vfs::set_cursor_visible(true);
}

// Touch generates a synthetic pointer jump to the new finger. Touch look
// already receives that finger's motion, so never feed it to mouse look.
fn locked_mouse_motion(events: &[egui::Event], pointer_delta: Vec2) -> Vec2 {
    let mut raw = None;
    let mut moved = false;
    let mut touch = false;
    for event in events {
        match event {
            egui::Event::MouseMoved(delta) => *raw.get_or_insert(Vec2::ZERO) += *delta,
            egui::Event::PointerMoved(_) => moved = true,
            egui::Event::Touch { .. } => touch = true,
            _ => {}
        }
    }
    raw.unwrap_or(if moved && !touch { pointer_delta } else { Vec2::ZERO })
}

#[test]
fn first_person_tap_cannot_rotate_the_mouse_camera() {
    use egui::Event;
    let jump = Vec2::new(500., 300.);
    let mut events = vec![Event::PointerMoved(jump.to_pos2())];
    assert_eq!(locked_mouse_motion(&events, jump), jump);
    events.push(Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1),
        phase: egui::TouchPhase::Start, pos: jump.to_pos2(), force: None });
    assert_eq!(locked_mouse_motion(&events, jump), Vec2::ZERO);
    events.push(Event::MouseMoved(Vec2::X));
    assert_eq!(locked_mouse_motion(&events, jump), Vec2::X);
}

/// Sum of raw (unaccelerated, unclamped) mouse motion this frame.
fn raw_mouse_delta(ctx: &egui::Context) -> Option<Vec2> {
    ctx.input(|i| {
        let mut sum = Vec2::ZERO;
        let mut any = false;
        for e in &i.raw.events {
            if let egui::Event::MouseMoved(d) = e {
                sum += *d;
                any = true;
            }
        }
        any.then_some(sum)
    })
}

impl Game {
    fn cursor_cmd(&mut self, ctx: &egui::Context, cmd: egui::ViewportCommand, label: &str) {
        self.cursor_log.push(label.to_string());
        if self.cursor_log.len() > 64 {
            self.cursor_log.remove(0);
        }
        if std::env::var_os("ROBLOX_EDITOR_CURSOR_LOG").is_some() {
            eprintln!("[cursor] {label} {cmd:?}");
        }
        #[cfg(target_os = "android")]
        {
            let _ = ctx;
            match cmd {
                egui::ViewportCommand::CursorGrab(mode) => {
                    let want = !matches!(mode, egui::viewport::CursorGrab::None);
                    roblox_editor_engine::mouse_lock::set_captured(want);
                }
                egui::ViewportCommand::CursorVisible(visible) => {
                    roblox_editor_engine::mouse_lock::set_cursor_visible(visible);
                }
                _ => {}
            }
            return;
        }
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
        {
            if let egui::ViewportCommand::CursorVisible(visible) = cmd {
                roblox_editor_engine::mouse_lock::set_cursor_visible(visible);
            }
            ctx.send_viewport_cmd(cmd);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            match cmd {
                egui::ViewportCommand::CursorGrab(egui::viewport::CursorGrab::None) => {
                    web_set_pointer_lock(0, false, false);
                }
                // (`update_game_mouse` asks for the game's own, and says for how long)
                egui::ViewportCommand::CursorGrab(_) if label == "game-grab" => {}
                egui::ViewportCommand::CursorGrab(_) => {
                    let want = roblox_editor_core::roblox_editor_settings::pointer_lock();
                    web_set_pointer_lock(0, want, false);
                }
                egui::ViewportCommand::CursorVisible(vis) => {
                    roblox_editor_engine::mouse_lock::set_cursor_visible(vis);
                    if vis || roblox_editor_core::roblox_editor_settings::pointer_lock() || label.starts_with("game-cursor:") {
                        roblox_editor_core::studio_vfs::set_cursor_visible(vis);
                    }
                }
                _ => {}
            }
        }
    }

    /// Lets a game grab go (mouse_lock::release): the cursor stays where it
    /// is held, never jumping to the middle of the view.
    fn release_game_grab(&mut self, ctx: &egui::Context, g: &LookGrab, label: &str) {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;
        for c in roblox_editor_engine::mouse_lock::release(g.start, g.confined) {
            match c {
                roblox_editor_engine::mouse_lock::Cmd::Release => self.cursor_cmd(ctx, V::CursorGrab(CursorGrab::None), label),
                roblox_editor_engine::mouse_lock::Cmd::MoveTo(p) => {
                    self.cursor_cmd(ctx, V::CursorPosition(p), &format!("game-grab:restore {:.0},{:.0}", p.x, p.y))
                }
            }
        }
    }

    /// Right-drag look: grabs and hides the cursor while the button is held
    /// (Locked, falling back to Confined when the platform can't lock), reads
    /// raw mouse motion, and puts the cursor back where it was on release.
    /// Returns the look delta in pixels for this frame.
    pub fn update_look_grab(
        &mut self,
        ctx: &egui::Context,
        resp: &egui::Response,
        pointer_delta: Vec2,
    ) -> Option<Vec2> {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;
        self.look_grab_ended = false;
        let modal_open = ctx.memory(|m| m.top_modal_layer()).is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.data(|d| d.get_temp::<bool>(egui::Id::new("roblox_editor_modal_open")).unwrap_or(false));
        let (secondary_down, secondary_pressed, primary_down, interact_pos, press_origin) = ctx.input(|i| {
            (
                i.pointer.secondary_down(),
                i.pointer.secondary_pressed(),
                i.pointer.primary_down(),
                i.pointer.interact_pos(),
                i.pointer.press_origin(),
            )
        });
        let origin_on_overlay = press_origin.is_some_and(|p| {
            !resp.rect.contains(p)
                || ctx
                    .layer_id_at(p)
                    .is_some_and(|l| l != resp.layer_id && l.order != egui::Order::Background)
        });
        let raw_delta = raw_mouse_delta(ctx);
        // When the virtual cursor locks RMB position over the viewport and emits only
        // Event::MouseMoved(delta), egui would otherwise wait for `max_click_duration`
        // before firing `drag_started_by`. Start look_grab immediately on first motion.
        let raw_drag_started = !modal_open
            && !origin_on_overlay
            && secondary_down
            && raw_delta.is_some_and(|d| d.length_sq() > 0.0)
            && press_origin.is_some_and(|p| resp.rect.contains(p));
        // Start look-grab on a normal secondary drag, OR immediately when RMB is
        // pressed while LMB is already dragging a gizmo/part (egui only tracks one
        // dragged pointer button per widget, so `drag_started_by(Secondary)` never
        // fires while LMB owns the widget drag).
        let chord_start = !modal_open
            && !origin_on_overlay
            && secondary_pressed
            && primary_down
            && (resp.hovered()
                || resp.is_pointer_button_down_on()
                || interact_pos.is_some_and(|p| resp.rect.contains(p)));
        if !modal_open
            && !origin_on_overlay
            && (resp.drag_started_by(PointerButton::Secondary) || chord_start || raw_drag_started)
            && self.look_grab.is_none()
        {
            let start = if chord_start {
                interact_pos
                    .or(resp.hover_pos())
                    .unwrap_or(resp.rect.center())
            } else {
                press_origin
                    .or(resp.hover_pos())
                    .unwrap_or(resp.rect.center())
            };
            let confined = self.grab_use_confined;
            self.look_grab = Some(LookGrab {
                start,
                confined,
                frames: 0,
                moving: 0,
            });
            let mode = if confined {
                CursorGrab::Confined
            } else {
                CursorGrab::Locked
            };
            self.cursor_cmd(
                ctx,
                V::CursorGrab(mode),
                if confined {
                    "grab:confined"
                } else {
                    "grab:locked"
                },
            );
            self.cursor_cmd(ctx, V::CursorVisible(false), "hide");
        }
        let Some(grab) = self.look_grab.as_mut() else {
            return None;
        };
        if !secondary_down || modal_open {
            self.release_look_grab(ctx);
            return None;
        }
        grab.frames += 1;
        // A locked cursor never moves. If it still does after a couple of
        // frames, locking isn't supported here: confine it instead.
        if !grab.confined && grab.frames > 3 && roblox_editor_engine::mouse_lock::may_fall_back(roblox_editor_engine::mouse_lock::platform_locks()) {
            let moved = ctx
                .input(|i| i.pointer.latest_pos())
                .is_some_and(|p| (p - grab.start).length() > 24.0);
            if moved {
                grab.confined = true;
                self.grab_use_confined = true;
                self.cursor_cmd(
                    ctx,
                    V::CursorGrab(CursorGrab::Confined),
                    "grab:confined-fallback",
                );
            }
        }
        Some(raw_delta.unwrap_or(pointer_delta))
    }

    /// Mouse over the game view while playing: motion and wheel go to the
    /// game (InputChanged / PointerAction); the cursor is grabbed while the
    /// game's UserInputService.MouseBehavior isn't Default (LockCurrentPosition
    /// during a right-drag orbit, LockCenter for shift-lock and first person),
    /// as Roblox does, and comes back where it was.
    /// True while either the legacy fallback menu or Roblox CoreScripts' menu
    /// (`GuiService:SetMenuIsOpen` / inspect menu / kick ErrorPrompt) is open.
    pub fn any_menu_open(&self) -> bool {
        self.play.as_ref().is_some_and(|s| s.game.kicked.is_some())
            || (self.show_core_gui
                && (self.play.as_ref().is_some_and(|s| s.game.menu_open)
                    || roblox_editor_engine::gui::share().core_menu_open))
    }

    /// Whether the right button holds the camera's lock (LockCurrentPosition).
    /// It does from the press that began the lock until the scripts have heard
    /// that the button came up: what they ask for in between is only late. A
    /// lock that they still want after that lasts, as one that was there before.
    pub(crate) fn look_held_by_button(&mut self, behavior: u32, down: bool) -> bool {
        // (scripts of the view's own thread run before the view of each frame)
        let (sent, heard) = self.inputs.unwrap_or((self.frame_no, self.frame_no));
        self.look_button = match self.look_button {
            _ if behavior != 2 => None,
            None => (down && self.game_grab.is_none()).then_some(LookButton::Down),
            Some(_) if down => Some(LookButton::Down),
            Some(LookButton::Down) => Some(LookButton::Up(sent + 1)),
            Some(LookButton::Up(told)) if heard >= told => Some(LookButton::Heard(heard)),
            Some(LookButton::Heard(before)) if heard > before => None,
            waiting => waiting,
        };
        self.look_button.is_some()
    }

    pub fn update_game_mouse(
        &mut self,
        ctx: &egui::Context,
        resp: &egui::Response,
        pointer_delta: Vec2,
        wheel: &[f32],
    ) {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;
        if let Some(on) = roblox_editor_engine::gui::published().fullscreen_req.take() {
            if on != self.fullscreen {
                self.fullscreen = on;
                ctx.send_viewport_cmd(V::Fullscreen(on));
            }
        }
        // Roblox's buttons fire on release however long the press was. egui
        // drops a press over 0.8 s, which one slow frame already makes of a tap.
        let hold = if self.any_menu_open() { f64::INFINITY } else { egui::InputOptions::default().max_click_duration };
        if ctx.options(|o| o.input_options.max_click_duration) != hold {
            ctx.options_mut(|o| o.input_options.max_click_duration = hold);
        }
        let Some((behavior, icon, menu, kicked)) = self
            .play
            .as_ref()
            .map(|s| (s.mouse_behavior, s.mouse_icon, s.game.menu_open, s.game.kicked.is_some()))
        else {
            return;
        };
        // The in-game menu frees the cursor (SettingsHub's Modal button and
        // ForceShow icon override): no grab, the arrow shows, no mouse-look.
        // MouseBehavior itself keeps the game's value and applies again on
        // Resume.
        // An editor dialog (egui Modal: "Discard unsaved changes?", …) or
        // ErrorPrompt (Player:Kick, MouseIconOverrideService ForceShow) frees
        // it the same way, so its buttons can be clicked during first person
        // or shift lock; the game's grab comes back when the dialog closes.
        let core_menu = self.show_core_gui && roblox_editor_engine::gui::share().core_menu_open;
        let menu = (self.show_core_gui && menu) || core_menu || kicked || ctx.memory(|m| m.top_modal_layer()).is_some();
        let (behavior, icon) = if menu { (0, true) } else { (behavior, icon) };
        // The engine's right-mouse pan: a right press over the game view
        // that no GUI took holds the mouse (its motion reported as Delta)
        // until the button comes up, whatever MouseBehavior says, unless the
        // camera is Scriptable. Cameras that keep MouseBehavior at Default
        // while they turn (older PlayerModule copies) rely on it [verified:
        // matches Roblox; the right-button lock is read ahead of
        // MouseBehavior and of a shown Modal button].
        let (rmb_pressed, rmb_down) =
            ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Secondary), i.pointer.secondary_down()));
        let scriptable = self.play.as_ref().is_some_and(|s| s.camera_scriptable);
        if !rmb_down || menu {
            self.right_pan = false;
        }
        if rmb_pressed && rmb_down && !menu && !scriptable && resp.hovered() && !self.gui.pointer_over_sink() {
            self.right_pan = true;
        }
        let behavior = if behavior == 0 && self.right_pan { 2 } else { behavior };
        // A simulated touch device never takes the cursor (the bar and the
        // frame stay reachable): touch has no mouse lock.
        let touch = self.touch_mode();
        let vm_active = roblox_editor_engine::mouse_lock::virtual_mouse_active();
        let allow_mouse = !touch || vm_active;
        let behavior = if !allow_mouse { 0 } else { behavior };
        // A shown GuiButton.Modal lets go of the cursor too, unless the
        // right button is down (gui_modal.rs; asked only while the game
        // wants a lock).
        let behavior = if behavior != 0
            && !ctx.input(|i| i.pointer.secondary_down())
            && self.play.as_ref().is_some_and(|s| s.showing == roblox_editor_engine::runtime::Side::Client)
            && roblox_editor_engine::gui_modal::modal_shown(&self.doc, &self.gui.layout)
        {
            0
        } else {
            behavior
        };
        if menu {
            self.free_cursor_for_menu(ctx);
        } else if let Some(s) = self.play.as_mut() {
            s.game.menu.cursor_freed = false;
        }
        // LockCenter holds whatever the pointer is over, as Roblox does; it
        // only needs the pointer inside the game view to begin. A window that
        // lost focus has lost its grab too, so take it again on return.
        let (focused, inside) = ctx.input(|i| {
            (
                i.focused,
                i.pointer.latest_pos().is_some_and(|p| resp.rect.contains(p)),
            )
        });
        if !focused {
            // Ask for a real lock again on return; a confine fallback found
            // earlier is re-detected if the platform still can't lock.
            self.grab_use_confined = !roblox_editor_engine::mouse_lock::platform_locks();
            if let Some(g) = self.game_grab.take() {
                self.release_game_grab(ctx, &g, "game-grab:unfocused");
            }
        }
        let begin = if behavior == 1 { inside } else { resp.hovered() };
        let want = focused && behavior != 0 && (begin || self.game_grab.is_some());
        let by_button = self.look_held_by_button(behavior, rmb_down);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = by_button;
        if want && self.game_grab.is_none() {
            let start = ctx
                .input(|i| i.pointer.latest_pos())
                .or(resp.hover_pos())
                .unwrap_or(resp.rect.center());
            let confined = self.grab_use_confined;
            self.game_grab = Some(LookGrab {
                start,
                confined,
                frames: 0,
                moving: 0,
            });
            self.cursor_cmd(
                ctx,
                V::CursorGrab(if confined {
                    CursorGrab::Confined
                } else {
                    CursorGrab::Locked
                }),
                "game-grab",
            );
        }
        if !want {
            // (an open menu already let go: free_cursor_for_menu)
            if let Some(g) = self.game_grab.take() {
                self.release_game_grab(ctx, &g, "game-grab:none");
            }
        }
        let grabbed = self.game_grab.is_some();
        #[cfg(target_arch = "wasm32")]
        {
            let want_lock = grabbed && roblox_editor_core::roblox_editor_settings::pointer_lock();
            web_set_pointer_lock(0, want_lock, by_button);
        }
        let mut fallback = false;
        if let Some(g) = self.game_grab.as_mut() {
            g.frames += 1;
            // A locked cursor never moves. If it keeps moving for several
            // frames in a row, locking isn't supported here: confine it
            // instead. One jump isn't enough: coming back to the window
            // (alt-tab) reports the pointer's travel as a single big delta,
            // and taking that for "can't lock" left the cursor free.
            // (Never on Wayland: see mouse_lock::may_fall_back.)
            if !g.confined && g.frames > 3 && roblox_editor_engine::mouse_lock::may_fall_back(roblox_editor_engine::mouse_lock::platform_locks()) {
                g.moving = if pointer_delta.length() > 24.0 { g.moving + 1 } else { 0 };
                if g.moving >= 3 {
                    g.confined = true;
                    fallback = true;
                }
            }
            // The OS cursor stays where it was when the lock began (Roblox's
            // LockCenter mouse is the middle of the view, but that is the
            // game's mouse: mouse_lock::game_pointer, and the icon drawn
            // there). Nothing moves a Locked cursor: a position sent then is a
            // Wayland hint that Hyprland jumps the cursor to on release.
            if let Some(at) = roblox_editor_engine::mouse_lock::hold_at(g.start, g.confined) {
                ctx.send_viewport_cmd(V::CursorPosition(at));
            }
        }
        if fallback {
            self.grab_use_confined = true;
            self.cursor_cmd(
                ctx,
                V::CursorGrab(CursorGrab::Confined),
                "game-grab:confined-fallback",
            );
        }
        // While LockCenter holds the mouse the system cursor hides: Roblox
        // draws the game's icon in the middle of the view instead (viewport
        // draw, mouse_lock::locked_icon).
        let hidden = !icon || (grabbed && behavior == 1);
        if hidden != self.game_cursor_hidden {
            self.game_cursor_hidden = hidden;
            self.cursor_cmd(
                ctx,
                V::CursorVisible(!hidden),
                if hidden {
                    "game-cursor:hide"
                } else {
                    "game-cursor:show"
                },
            );
        }
        // Roblox reports mouse motion deltas only while the cursor is locked;
        // otherwise InputChanged carries the new position with a zero Delta.
        // (Without raw motion, egui's pointer delta stands in, but only for
        // frames where the pointer really moved: a button press alone can
        // carry the first known position, which would read as one huge
        // flick and throw a first-person camera at the floor.)
        // The frame the grab begins carries the pointer's travel into the
        // view (or, with no position known before, its whole position): no
        // look motion from that either.
        let first = self.game_grab.as_ref().is_some_and(|g| g.frames <= 1);
        // A mobile tap can move the compatibility pointer a frame before
        // TouchStarted. Only the virtual/captured mouse supplies relative
        // motion here. Never turn the distance between taps into mouse look.
        let raw_only = touch && grabbed && behavior == 1;
        let d = if !grabbed || first {
            Vec2::ZERO
        } else if raw_only {
            raw_mouse_delta(ctx).unwrap_or(Vec2::ZERO)
        } else {
            ctx.input(|i| locked_mouse_motion(&i.raw.events, pointer_delta))
        };
        // With the virtual mouse enabled a finger also moves egui's
        // compatibility pointer. Sending MouseMovement after Touch would
        // flip LastInputType back to mouse on every drag sample.
        let moved = !raw_only && resp.hovered() && pointer_delta != Vec2::ZERO
            && (!touch || !vm_active || ctx.input(|i| {
                !i.raw.events.iter().any(|e| matches!(e, egui::Event::Touch { .. }))
                    || i.raw.events.iter().any(|e| matches!(e, egui::Event::MouseMoved(_)))
            }));
        let hover_pos = resp.hover_pos();
        let wheel_sunk = menu || hover_pos.is_some_and(|p| self.gui.sinks_wheel_at(p));
        let move_sunk = menu || self.gui.pointer_over_sink();
        if let Some(s) = self.play.as_mut().filter(|_| allow_mouse) {
            if !menu {
                let scale = roblox_editor_core::roblox_editor_settings::play_mouse_sensitivity();
                s.mouse_delta += glam::Vec2::new(d.x * scale, d.y * scale);
            }
            if moved || (!menu && d != Vec2::ZERO) {
                s.mouse_moved = true;
                s.mouse_move_processed |= move_sunk;
            }
            if (resp.hovered() || grabbed) && !wheel.is_empty() {
                s.wheel.extend_from_slice(wheel);
                s.wheel_processed |= wheel_sunk;
            }
        }
    }

    /// While the in-game menu is open nothing holds the cursor: SettingsHub
    /// frees it (Modal + ForceShow) whatever the game's MouseBehavior. On the
    /// frame it opens the window's grab is let go and the arrow shown even
    /// if no grab is on record (a right-drag look, or a grab the platform
    /// kept), so hovering any page can't find the cursor held; after that a
    /// grab of either kind is dropped the moment one appears.
    fn free_cursor_for_menu(&mut self, ctx: &egui::Context) {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;
        let opened = self.play.as_mut().is_some_and(|s| !std::mem::replace(&mut s.game.menu.cursor_freed, true));
        let held = self.game_grab.take().is_some() | self.look_grab.take().is_some();
        if opened || held {
            // (the cursor stays where the lock held it, as Roblox's does)
            self.cursor_cmd(ctx, V::CursorGrab(CursorGrab::None), "game-grab:menu");
        }
        if opened {
            self.game_cursor_hidden = false;
            self.cursor_cmd(ctx, V::CursorVisible(true), "game-cursor:show");
        }
    }

    /// LockCenter holds the mouse now (shift lock, first person): the
    /// game's mouse is the middle of the view (mouse_lock::game_pointer).
    pub fn lock_center_held(&self) -> bool {
        self.game_grab.is_some()
            && !self.any_menu_open()
            && self
                .play
                .as_ref()
                .is_some_and(|s| s.mouse_behavior == 1)
    }

    /// Lets go of an editor right-drag look grab if one is active (e.g. when a
    /// popup opens, UI intercepts the pointer, or Play starts mid-drag) so
    /// cursor grab and visibility (`CursorVisible(true)`) never leak stuck.
    pub fn release_look_grab(&mut self, ctx: &egui::Context) {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;
        if let Some(grab) = self.look_grab.take() {
            self.look_grab_ended = true;
            // (a Locked cursor never moved; a Confined one goes back after
            // the release: mouse_lock::release)
            self.cursor_cmd(ctx, V::CursorGrab(CursorGrab::None), "grab:none");
            if grab.confined {
                self.cursor_cmd(ctx, V::CursorPosition(grab.start), "restore-position");
            }
            self.cursor_cmd(ctx, V::CursorVisible(true), "show");
        }
    }

    /// Lets go of a game cursor grab (after Stop).
    pub fn release_game_mouse(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand as V;
        if let Some(g) = self.game_grab.take() {
            self.release_game_grab(ctx, &g, "game-grab:none");
        }
        if std::mem::take(&mut self.game_cursor_hidden) {
            self.cursor_cmd(ctx, V::CursorVisible(true), "game-cursor:show");
        }
    }

    /// Swaps placeholders for loaded mesh geometry where the mesh is local.
    /// Swaps placeholders for loaded meshes, adds mesh textures, classic
    /// clothing on character body parts, and Decal / Texture quads.
    fn write_live_vertices(
        &mut self,
        id: &str,
        queue: Option<&egui_wgpu::wgpu::Queue>,
        runs: &[(u32, impl AsRef<[roblox_editor_render::render::Vertex]>)],
        redo: &mut Vec<Ref>,
    ) -> bool {
        let ok = match (self.meshes.loaded(id), self.renderer.as_mut(), queue) {
            (Some(m), Some(r), Some(q)) => r.write_mesh_vertices(q, m.index, runs),
            _ => false,
        };
        if !ok {
            // Keep the old draw until every affected view has requested the
            // current mesh again. A placeholder is not a writable buffer.
            self.forget_live_mesh(id);
            redo.extend(roblox_editor_engine::runtime::editable::live_parts(id));
        }
        ok
    }

    fn forget_live_mesh(&mut self, id: &str) {
        if let (Some(mesh), Some(renderer)) = (self.meshes.loaded(id), self.renderer.as_mut()) {
            renderer.retire_live_mesh(mesh.index);
        }
        self.meshes.forget(id);
    }

    /// Hands the renderer the parts that changed since last frame, with
    /// loaded meshes, textures, classic clothing and Decal / Texture quads
    /// resolved. Parts whose assets are still loading are redone when an
    /// asset arrives.
    /// EditableMesh edits since the last frame (runtime/editable.rs
    /// `sync_live`): value edits go into the loaded copy's vertex buffer in
    /// place; rebuilt ones are dropped from the mesh cache and their parts
    /// returned to be redone.
    fn sync_live_meshes(&mut self) -> (Vec<Ref>, bool) {
        use roblox_editor_engine::runtime::editable::{self, LivePatch};
        let _s = roblox_editor_core::bench::scope("sd_live_mesh");
        let patches = editable::sync_live();
        if patches.is_empty() {
            return (Vec::new(), false);
        }
        let mut redo = Vec::new();
        let mut patched = false;
        let queue = self.render_state.as_ref().map(|rs| rs.queue.clone());
        for (id, p) in patches {
            match p {
                LivePatch::Ranges(runs) => {
                    patched |= self.write_live_vertices(&id, queue.as_ref(), &runs, &mut redo);
                }
                LivePatch::Shared(vertices) => {
                    patched |= self.write_live_vertices(&id, queue.as_ref(), &[(0, vertices)], &mut redo);
                }
                LivePatch::Rebuild { users, skinned } => {
                    self.forget_live_mesh(&id);
                    if skinned {
                        roblox_editor_render::skin::forget_base(&id);
                    }
                    redo.extend(users);
                }
                LivePatch::SkinAttrs { users, colors, uvs } => {
                    // In place: the skin base, the shared rest mesh and
                    // each posed part's slot (its compute pass runs again).
                    // (a part without Bone instances never asked for the
                    // base: parse it now, the bytes are still current)
                    if roblox_editor_render::skin::cached_base(&id).is_none() {
                        if let Some(bytes) = roblox_editor_core::assets::generated(&id) {
                            roblox_editor_render::skin::base(&id, &bytes);
                        }
                    }
                    let done = match (roblox_editor_render::skin::patch_base(&id, &colors, &uvs), self.renderer.as_mut(), &queue) {
                        (Some(b), Some(r), Some(q)) if !roblox_editor_render::skin::cpu_skinning() => {
                            let plane = b.extent.extend(0.0).to_array();
                            let shared = self.meshes.loaded(&id).is_none_or(|m| {
                                r.rewrite_mesh(q, m.index, &b.positions, &b.normals, &b.uvs, &b.colors, plane)
                            });
                            shared
                                && users.iter().all(|u| {
                                    roblox_editor_render::skin::slot_of(*u, b.positions.len()).is_none_or(|slot| {
                                        r.rewrite_mesh(q, slot, &b.positions, &b.normals, &b.uvs, &b.colors, plane)
                                    })
                                })
                        }
                        _ => false,
                    };
                    if done {
                        patched = true;
                    } else {
                        let users = editable::live_resnap(&id);
                        self.forget_live_mesh(&id);
                        roblox_editor_render::skin::forget_base(&id);
                        redo.extend(users);
                    }
                }
            }
        }
        (redo, patched)
    }

    /// An idle preview can otherwise sleep between the first frame and the
    /// first upload. Stop polling when no job or queued draw can progress.
    pub(crate) fn request_preview_assets(&self, ctx: &egui::Context) {
        if !self.is_playing() && self.scene_loading() {
            ctx.request_repaint();
        }
    }

    /// A mesh, texture or material of the scene is still on its way to the
    /// renderer, so a later frame shows more than this one.
    pub fn scene_loading(&self) -> bool {
        self.renderer.as_ref().is_some_and(|r| r.material_deferred()) || self.loading_elsewhere()
    }

    /// What is still on its way into the picture, None when nothing is.
    pub fn loading_left(&self) -> Option<Loading> {
        if !self.scene_loading() && !self.sky_pending() && !self.gui.decoding() {
            return None;
        }
        let ((textures, textures_done), (meshes, meshes_done)) = (self.textures.counts(), self.meshes.counts());
        let materials = roblox_editor_render::matpack::generation();
        Some(Loading {
            parts: self.draw_cache.deferred_set.len() + self.vf_draw_cache.deferred_set.len(),
            coming: [
                self.assets.pending_count(),
                roblox_editor_render::matpack::pending_count(),
                self.lighting.sky_failed as usize,
            ],
            here: [
                textures,
                meshes,
                roblox_editor_render::matpack::decoding_count(),
                // (one that arrived since this frame began is not drawn yet)
                (materials != self.material_gen) as usize,
                self.renderer.as_ref().is_some_and(|r| r.material_deferred()) as usize,
                self.sky_loading() as usize,
                self.gui.decoding() as usize,
            ],
            arrived: [
                self.assets.landed(),
                textures_done,
                meshes_done,
                roblox_editor_render::matpack::finished_count(),
                self.renderer.as_ref().map_or(0, |r| r.material_layers()),
            ],
        })
    }

    /// The same in words, for the result of a picture that was taken without it.
    pub fn loading_names(&self) -> Vec<String> {
        /// Our choice: enough to find the fault, short enough to read.
        const NAMED: usize = 8;
        let ids = self.assets.pending_ids();
        let mut names: Vec<String> = ids.iter().take(NAMED).map(|id| format!("rbxassetid://{id}")).collect();
        if ids.len() > NAMED {
            names.push(format!("{} more files", ids.len() - NAMED));
        }
        let deferred = self.draw_cache.deferred_set.len() + self.vf_draw_cache.deferred_set.len();
        for (count, what) in [
            (self.textures.counts().0, "textures being decoded"),
            (self.meshes.counts().0, "meshes being prepared"),
            (deferred, "parts being prepared"),
        ] {
            if count > 0 {
                names.push(format!("{count} {what}"));
            }
        }
        if self.renderer.as_ref().is_some_and(|r| r.material_deferred())
            || roblox_editor_render::matpack::loading_since(self.material_gen)
        {
            names.push("materials".into());
        }
        if self.sky_pending() {
            names.push("the sky".into());
        }
        if self.gui.decoding() {
            names.push("pictures of the interface".into());
        }
        names
    }

    /// `scene_loading` for more than the next material's turn to be uploaded
    /// (one a frame): other threads or the network are still at work on it.
    pub fn loading_elsewhere(&self) -> bool {
        !self.draw_cache.deferred_set.is_empty()
            || !self.vf_draw_cache.deferred_set.is_empty()
            || roblox_editor_render::matpack::loading_since(self.material_gen)
            || self.sky_loading()
            || self.assets.pending_count() > 0
            || self.textures.working()
            || self.meshes.counts().0 > 0
    }

    /// The sky's files are here, but it or its first reflections are still being
    /// prepared.
    pub fn sky_loading(&self) -> bool {
        self.lighting.sky_job.is_some()
            || self.lighting.ground.as_ref().is_some_and(|g| g.job.is_some())
            || self.renderer.as_ref().is_some_and(|r| r.sky_reflections_pending())
    }

    /// Until the scene's own sky is in the picture: its files are still on their
    /// way, or `sky_loading`.
    pub fn sky_pending(&self) -> bool {
        self.lighting.sky_failed || self.lighting.ground.as_ref().is_some_and(|g| g.waiting) || self.sky_loading()
    }

    /// The pixels that scripts drew into the maps of surfaces since the last
    /// frame. Return the slots actually written, including masks and packed maps.
    fn write_live_maps(&mut self) -> rustc_hash::FxHashSet<usize> {
        let _s = roblox_editor_core::bench::scope("sd_live_maps");
        let mut written = rustc_hash::FxHashSet::default();
        let (Some(renderer), Some(rs)) = (self.renderer.as_ref(), self.render_state.as_ref()) else { return written };
        let side = renderer.texture_max_dim();
        let pack = |maps: &[Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>]| {
            let (w, h) = surface_pack_size(maps, side);
            (w, h, roblox_editor_core::texture::data_mip_chain(w, h, &pack_surface_maps(w, h, maps)))
        };
        self.textures.refresh_live(
            &roblox_editor_core::assets::LiveMaking { pack: &pack, mask: &mask_with_occlusion },
            &mut |slot, map| {
                let ok = renderer.write_texture_map(&rs.queue, slot, &map);
                if ok {
                    written.insert(slot as usize);
                }
                ok
            },
        );
        written
    }

    pub fn sync_draws(&mut self) {
        // EditableMeshes edited since the last frame: their parts' copies
        // patched in place (or rebuilt and the parts redone), in the world
        // and in ViewportFrames.
        let world = self.scene.take_changes();
        let frames = self.vf_scene.take_changes();
        self.draw_cache.live.sync(&self.scene, &world);
        self.vf_draw_cache.live.sync(&self.vf_scene, &frames);
        let (live_redo, patched) = self.sync_live_meshes();
        // The first view to render drains the shared EditableMesh updates.
        // Retain rebuilds for every other client until its next sync_draws.
        // While a client draws, its slot contains the main scene instead.
        if !live_redo.is_empty() {
            if let Some(play) = &mut self.play {
                for window in &mut play.client_windows {
                    window.scene.refresh_meshes(&live_redo);
                }
            }
        }
        let written = self.write_live_maps();
        if patched || !written.is_empty() {
            if let Some(r) = self.renderer.as_mut() {
                r.touch_patched_layers(&written);
            }
        }
        // Read the upload budget flag once before either scene runs. Taking it
        // inside each pass let an empty ViewportFrame pass consume deferrals
        // just raised by the world, stranding those parts on the flat colour.
        let retry_maps = self.renderer.as_mut().is_some_and(|r| r.take_material_deferred());
        let cam = self.film_view.as_ref().unwrap_or(&self.cam);
        let eye = surface_need::Eye::new(cam, self.view_pixels);
        let views = surface_need::Views::new(eye, self.gui.vf_requests(&self.doc));
        let (sharper, vf_sharper) = self.surfaces_to_sharpen(&views, !world.moved.is_empty(), !frames.moved.is_empty());
        self.sync_draws_of(false, &live_redo, retry_maps, world, &views, sharper);
        // ViewportFrames' parts: the same resolution, their own scene,
        // cache and renderer layer.
        std::mem::swap(&mut self.scene, &mut self.vf_scene);
        std::mem::swap(&mut self.draw_cache, &mut self.vf_draw_cache);
        std::mem::swap(&mut self.draws_asset_gen, &mut self.vf_draws_asset_gen);
        let stats = self.draw_stats;
        self.sync_draws_of(true, &live_redo, retry_maps, frames, &views, vf_sharper);
        self.draw_stats = stats;
        std::mem::swap(&mut self.scene, &mut self.vf_scene);
        std::mem::swap(&mut self.draw_cache, &mut self.vf_draw_cache);
        std::mem::swap(&mut self.draws_asset_gen, &mut self.vf_draws_asset_gen);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.collect_live_meshes();
        }
    }

    /// Size a shared texture once, using its largest footprint across every
    /// camera. A small mirror must not repeatedly restore levels just released
    /// by the street, and a close-up in a ViewportFrame must stay sharp.
    fn surfaces_to_sharpen(
        &mut self, views: &surface_need::Views, world_moved: bool, frames_moved: bool,
    ) -> (Vec<Ref>, Vec<Ref>) {
        let Game { textures, scene, vf_scene, draw_cache, vf_draw_cache, renderer, .. } = self;
        let world = draw_cache.needs.changed(views, world_moved);
        let frames = vf_draw_cache.needs.changed(views, frames_moved);
        if !world && !frames {
            return Default::default();
        }
        let Some(renderer) = renderer.as_ref() else { return Default::default() };
        let mut sides = rustc_hash::FxHashMap::default();
        draw_cache.needs.include(&mut sides, views, |part| scene.get(part).map(|sp| (sp.xf, sp.layer)));
        vf_draw_cache.needs.include(&mut sides, views, |part| vf_scene.get(part).map(|sp| (sp.xf, sp.layer)));
        let mut again = Vec::new();
        let maximum = renderer.screen_texture_side(None);
        let mut limited = false;
        for (&key, &(wanted, part)) in &sides {
            let Some(slot) = textures.composite_index(key) else { continue };
            let available = renderer.screen_texture_side(Some(slot));
            limited |= available < wanted.min(maximum);
            if textures.sharpen(key, wanted.min(available)) {
                again.push(part);
            }
        }
        // A turn can bring a reflected sign back into view immediately.
        let over = renderer.texture_trim_bytes(limited);
        let needed = |key: &str| sides.get(key).map_or(u32::MAX, |(side, _)| *side);
        let blunted = textures.blunt(needed, over);
        again.extend(blunted.iter().filter_map(|key| sides.get(key.as_str())).map(|(_, part)| *part));
        again.into_iter().partition(|&part| scene.get(part).is_some())
    }

    /// `sync_draws` for one scene: the world's, or (`layered`) the parts
    /// in ViewportFrames, each in its frame's renderer layer.
    fn sync_draws_of(
        &mut self, layered: bool, live_redo: &[Ref], retry_maps: bool,
        mut changes: scene::SceneChanges, views: &surface_need::Views, sharper: Vec<Ref>,
    ) {
        use roblox_editor_core::assets::{clothing_role, composite_over, fill_template_gutters, template_box, ClothingLayer, Composed, Composite};
        use roblox_editor_render::render::{PartDraw, TexMode};
        changes.changed.extend(live_redo.iter().copied().filter(|r| self.scene.get(*r).is_some()));
        if layered {
            // (the world's light grid doesn't see these)
        } else if changes.full || !changes.changed.is_empty() || !changes.removed.is_empty() || !changes.restyled.is_empty() {
            self.lighting.lightgrid_dirty = true;
            self.lighting.lightocc_dirty = true;
            let meshes = &mut self.lighting.lightgrid_meshes;
            if changes.full {
                meshes.clear();
            } else {
                for r in changes.changed.iter().chain(&changes.removed) {
                    meshes.remove(r);
                }
            }
        } else if !changes.moved.is_empty() {
            // In Edit mode, the user is actively moving/rotating parts: mark
            // dirty for immediate incremental lightgrid refresh so big parts
            // don't leave a 1.5 s trailing skylight shadow behind them.
            // In Play mode the light follows what went further than its voxels
            // hide, in the part of the world they cover.
            if self.is_playing() {
                let moved = changes.moved.iter().filter_map(|&part| self.scene.get(part));
                self.lighting.parts_moved(moved);
            } else {
                self.lighting.lightgrid_dirty = true;
                self.lighting.lightocc_dirty = true;
            }
        }
        let regen = self.asset_gen != self.draws_asset_gen;
        if regen && !layered && !cfg!(target_arch = "wasm32") {
            self.lighting.lightgrid_dirty = true;
        }
        // (a material layer put off by the renderer's per-frame budget: the
        // parts waiting on it try again)
        let regen = regen || retry_maps;
        if !changes.full
            && sharper.is_empty()
            && changes.changed.is_empty()
            && changes.removed.is_empty()
            && changes.moved.is_empty()
            && changes.restyled.is_empty()
            && changes.reposed.is_empty()
            && !regen
            && self.draw_cache.deferred_set.is_empty()
        {
            return;
        }
        self.draws_asset_gen = self.asset_gen;
        let cam_pos = self.cam.pos;
        let playing = self.is_playing();
        let preview_water = !playing && !layered && self.preview_assets.opening.owns(self.doc.id)
            && self.reflection_camera(false).is_some() && self.surface_wetness() > 0.0;
        let own = self.play.as_ref().and_then(|play| match self.doc.prop(play.player, "Character") {
            Some(Variant::Ref(model)) if model.is_some() => Some(model),
            _ => None,
        });
        let doc_dir = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf());
        let Game {
            scene,
            assets,
            render_state,
            renderer,
            meshes,
            textures,
            clothing_meshes,
            draw_cache,
            terrain_water_look,
            ..
        } = self;
        let (Some(renderer), Some(rs)) = (renderer.as_mut(), render_state.as_ref()) else {
            return;
        };
        let (device, queue) = (rs.device.clone(), rs.queue.clone());
        let skin_on_cpu = skins_on_cpu(renderer);
        let dir = doc_dir.as_deref();
        let use2022 = scene::use_2022_materials(&self.doc);
        if changes.full {
            if layered {
                renderer.clear_layered_items();
            } else {
                renderer.clear_items();
                // Re-sync Terrain properties (water look, materials) after a full rebuild;
                // streamed solid & water terrain chunks live outside `renderer.items` and stay resident.
                *terrain_water_look = None;
                scene.terrain_dirty = true;
            }
            *draw_cache = DrawCache { live: std::mem::take(&mut draw_cache.live), ..Default::default() };
        }
        for r in &changes.removed {
            if layered {
                renderer.remove_layered_item(*r);
            } else {
                renderer.remove_item(*r);
            }
            draw_cache.forget(*r);
            for slot in roblox_editor_render::skin::forget_part(*r) {
                renderer.free_skin_slot(slot);
            }
        }
        // Moved parts: carry their resolved draws along rigidly.
        for r in &changes.moved {
            let (Some(sp), Some(old)) = (scene.get(*r), draw_cache.xf.get(r).copied()) else {
                continue;
            };
            // A CFrame written with the value it already had.
            if sp.xf.pos.abs_diff_eq(old.pos, 1e-5) && sp.xf.rot.abs_diff_eq(old.rot, 1e-6) {
                continue;
            }
            if renderer.move_item(*r, old, sp.xf) {
                draw_cache.xf.insert(*r, sp.xf);
            }
        }
        // Restyled parts (Transparency, Color, Reflectance, CastShadow):
        // their one draw is patched in place, as Studio updates a part's
        // instance data; anything more involved is resolved again below.
        let mut restyle_full = Vec::new();
        if !changes.full {
            let _s = roblox_editor_core::bench::scope("sd_restyle");
            for r in &changes.restyled {
                let patched = match (scene.get(*r), draw_cache.style.get(r), renderer.item_draws(*r)) {
                    (Some(sp), Some(&(mul, alpha_forced)), Some([old])) => {
                        let mut d = *old;
                        d.color = [0, 1, 2].map(|c| sp.draw.color[c] * mul[c]);
                        if !alpha_forced {
                            d.alpha = sp.draw.alpha;
                        }
                        d.reflectance = sp.draw.reflectance;
                        d.surface_finish = sp.draw.surface_finish;
                        d.cast_shadow = sp.draw.cast_shadow;
                        if let Some((_, strength)) = &sp.emissive {
                            d.emissive = *strength;
                        }
                        if d.surface_tint.is_some() {
                            // A surface with only PBR or emission maps has a
                            // neutral tint in the resolved draw, no ColorMap.
                            d.surface_tint = sp.draw.surface_tint.or(d.surface_tint);
                            d.surface_look = sp.draw.surface_look;
                        }
                        Some(d)
                    }
                    _ => None,
                };
                match patched {
                    Some(d) => renderer.set_item(*r, vec![d]),
                    None => restyle_full.push(*r),
                }
            }
        }
        // Parts skinned to something that moved: their skinned copies are
        // posed again in the slots their draws already use, as nothing
        // else about the part changed. A part with no record of its
        // skinned copies, or whose copies can't stay where they are, is
        // resolved again below.
        let mut repose_full = Vec::new();
        if !changes.full {
            let _s = roblox_editor_core::bench::scope("sd_repose");
            for r in &changes.reposed {
                if !repose(&self.doc, *r, draw_cache.skin.get(r), renderer, &device, &queue) {
                    repose_full.push(*r);
                }
            }
            roblox_editor_core::bench::add("count: sd_reposed", changes.reposed.len() as f64, 1);
        }
        // (Per cause, for --bench: why parts are resolved again.)
        let redo = |name: &'static str, n: usize| {
            if n > 0 {
                roblox_editor_core::bench::add(name, n as f64, 1);
            }
        };
        let queue_scope = roblox_editor_core::bench::scope("sd_queue");
        let mut fresh: Vec<Ref> = Vec::new();
        redo("count: sd_redo_repose", repose_full.len());
        fresh.extend(repose_full);
        if changes.full {
            fresh.extend(scene.parts.iter().map(|p| p.r));
        } else {
            redo("count: sd_redo_changed", changes.changed.len());
            fresh.extend(changes.changed);
        }
        redo("count: sd_redo_restyle", restyle_full.len());
        fresh.extend(restyle_full);
        redo("count: sd_redo_sharper", sharper.len());
        fresh.extend(sharper);
        if regen {
            // A part waiting only on its mesh or textures is redone when one
            // of them can get further (downloaded, parsed, decoded or
            // failed), not each time any asset arrives: Place B's first
            // minute re-resolved ~150 parts a frame that way while its
            // textures streamed in, and a streamed map's parts waiting on
            // their meshes were redone every frame, using up the budget.
            let ready: Vec<Ref> = draw_cache
                .waiting
                .iter()
                .copied()
                .filter(|r| match draw_cache.wait_ids.get(r) {
                    Some(w) => {
                        w.mesh.as_deref().is_some_and(|id| meshes.can_progress(id, assets))
                            || w.textures.iter().any(|id| textures.can_progress(id, assets))
                    }
                    None => true,
                })
                .collect();
            for r in &ready {
                draw_cache.waiting.remove(r);
            }
            redo("count: sd_redo_ready", ready.len());
            fresh.extend(ready);
        }
        // Each character's fitted clothing, looked up once here: every one of
        // its body parts asks, and reading its outfit took 6 ms of a frame.
        let mut fits: std::collections::HashMap<Ref, roblox_editor_render::wrap::Lookup> = Default::default();
        let mut fitted = |model: Ref| {
            fits.entry(model).or_insert_with(|| roblox_editor_render::wrap::fitted(&self.doc, model)).clone()
        };
        // A layered garment is drawn by a body part: what redraws the
        // garment (its SurfaceAppearance's Color, say) redraws that part.
        let drawers: Vec<Ref> = fresh
            .iter()
            .filter(|r| roblox_editor_render::wrap::is_layered_handle(&self.doc, **r))
            .filter_map(|r| {
                let model = self.doc.dom.get_by_ref(*r).and_then(|h| self.doc.dom.get_by_ref(h.parent())).map(|a| a.parent())?;
                match fitted(model) {
                    roblox_editor_render::wrap::Lookup::Ready(fit) | roblox_editor_render::wrap::Lookup::Refitting(fit) => fit.garments.iter().find(|g| g.handle == *r).map(|g| g.owner),
                    _ => None,
                }
            })
            .collect();
        redo("count: sd_redo_drawers", drawers.len());
        fresh.extend(drawers);
        // At most a budget's worth a frame (characters and their meshes,
        // textures and clothing arriving together took tens of ms of one
        // frame; a whole streamed scene, seconds), the rest on later
        // frames, nearest the camera first, as Roblox streams parts in
        // [verified: matches Roblox, its FIntGfxPartInvalidationBudgetMs =
        // 4]. The
        // editor still resolves a whole new scene at once (its shots wait
        // on `waiting` only); runs on the simulated clock (--fixed-dt
        // captures) resolve all.
        let budget = (!roblox_editor_core::sim_clock::on() && (!changes.full || playing))
            .then(|| draw_cache.budget(roblox_editor_core::time::Instant::now()));
        let (mut queued, waiting_turn) = draw_cache.queue(fresh, scene, cam_pos, budget.is_some(), textures.frame());
        draw_cache.follow(&waiting_turn, scene, renderer);
        redo("count: sd_queued", queued.len());
        drop(queue_scope);
        let mut refresh_skin_deps: Vec<Ref> = Vec::new();
        let started = roblox_editor_core::time::Instant::now();
        if roblox_editor_core::texture::frame_threads() > 1 {
            let doc = &self.doc;
            textures.expect(queued.iter().filter_map(|t| scene.get(t.r)).flat_map(|sp| {
                let maps = roblox_editor_render::scene::surface_maps(doc, sp.r).into_iter().flatten().flatten();
                sp.texture_id
                    .clone()
                    .into_iter()
                    .chain(maps)
                    .chain(sp.emissive.as_ref().map(|(id, _)| id.clone()))
                    .chain(roblox_editor_render::scene::surface_occlusion_map(doc, sp.r))
            }));
        }
        textures.look_from(cam_pos);
        while let Some(Turn { r, .. }) = queued.next(started.elapsed(), budget) {
            draw_cache.deferred_set.remove(&r);
            let Some(sp) = scene.get(r) else { continue };
            textures.show(sp.xf.pos, sp.size.length() * 0.5, own.is_some_and(|own| self.doc.is_ancestor(own, r)));
            renderer.set_layer(r, sp.layer);
            let eye = views.eye(sp.layer);
            draw_cache.needs.forget(r);
            // Layered garments are drawn with the body parts they fit.
            if roblox_editor_render::wrap::is_layered_handle(&self.doc, r) {
                draw_cache.live.set(r, None);
                renderer.set_item(r, Vec::new());
                continue;
            }
            let mut d = sp.draw;
            let mut extra = Vec::new();
            let mut waiting = false;
            // How the drawn colour relates to the part's (material packs
            // divide out their fallback albedo) and whether its opacity is
            // the part's own: what a restyle patches with.
            let mut color_mul = [1.0f32; 3];
            let mut alpha_forced = false;
            // Textures and the mesh still on their way (the part is redone
            // when one can get further); `waiting` is for everything else.
            let mut tex_wait: Vec<String> = Vec::new();
            // The layered garments (their Handles) drawn with this part.
            let mut garments_drawn: Vec<Ref> = Vec::new();
            let mut mesh_wait: Option<String> = None;
            // How large its surface looks (`surface_need`).
            let mut looks = surface_need::Shown::WHOLE;
            // A file mesh with no mesh id (an empty SpecialMesh FileMesh):
            // nothing to draw, as in Studio (Place B's striped ground cover, round 23).
            // An empty MeshPart draws Studio's 4×4-stud checkerboard box.
            if d.placeholder
                && sp.mesh_asset.is_none()
                && !self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart")
            {
                d.alpha = 0.0;
                d.placeholder = false;
                alpha_forced = true;
            }
            // A body part under layered clothing drops the faces its
            // garments hide (hsr.rs), drawn from a trimmed copy of its mesh.
            let mut hsr_wait = false;
            let hsr_id = match &sp.mesh_asset {
                Some(asset) if asset.fit_to_part && self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart") => {
                    match roblox_editor_render::hsr::body_mesh(&self.doc, sp.r, &asset.id) {
                        roblox_editor_render::hsr::Look::Ready(id) => Some(id),
                        roblox_editor_render::hsr::Look::Pending => {
                            hsr_wait = true;
                            None
                        }
                        roblox_editor_render::hsr::Look::None => None,
                    }
                }
                _ => None,
            };
            // A skinned mesh (its id and base) and this frame's pose (None
            // inside: at rest), for its decals.
            let mut skin_base: Option<(String, std::sync::Arc<roblox_editor_render::skin::Base>)> = None;
            let mut skin_pose: Option<Option<(Vec<Xform>, Vec3, Vec3)>> = None;
            // What a re-pose of this part redoes (DrawCache::skin).
            let mut recipe = SkinRecipe::default();
            // The drawn mesh has UVs of its own (MeshCache::authored_uvs).
            let mut mesh_uvs = true;
            // Files that the preview's host can still deliver or refuse, which
            // this part waits for before it shows what they belong to.
            let mut held_files: Vec<String> = Vec::new();
            // An R6 character's package goes on all its limbs at once: until
            // its files are here they stay the blocks that they are without it.
            if let Some(package) = &sp.package {
                use roblox_editor_core::assets::preview_delivery;
                for id in &package.meshes {
                    if meshes.get_colored(id, true, dir, assets, &mut |p| renderer.add_mesh_prepared(&device, p)).is_some() {
                        continue;
                    }
                    if meshes.state(id).is_none() {
                        mesh_wait = Some(id.clone());
                    } else if preview_delivery::waiting(id, false) {
                        held_files.push(id.clone());
                    } else if self.preview_quality.is_some() {
                        meshes.tell_missing(id);
                    }
                }
                for id in &package.pictures {
                    let got = textures.image(id, dir, assets, &mut |im, slot| {
                        roblox_editor_render::render::reuse_texture_slot(slot);
                        renderer.add_texture(&device, &queue, im.width, im.height, &im.pixels)
                    });
                    if got.is_some() {
                        continue;
                    }
                    if !textures.failed(id) {
                        tex_wait.push(id.clone());
                    } else if assets.picture_coming(id) {
                        held_files.push(id.clone());
                    }
                }
            }
            let package_waits = mesh_wait.is_some() || !tex_wait.is_empty() || !held_files.is_empty();
            // (a limb whose own mesh can't be had stays a block too)
            let limb_block = sp.package.is_some()
                && sp.mesh_asset.as_ref().is_some_and(|a| a.origin && (package_waits || matches!(meshes.state(&a.id), Some(Err(_)))));
            if limb_block || sp.mesh_asset.is_none() {
                draw_cache.live.set(sp.r, None);
            }
            if limb_block {
                d.mesh = roblox_editor_render::render::MeshKind::Block;
                d.placeholder = false;
            } else if let Some(asset) = &sp.mesh_asset {
                waiting = true;
                let sd = roblox_editor_core::bench::scope("sd_mesh_get");
                // (a WrapDeformer's result shown in place of the part's mesh)
                let shown = roblox_editor_engine::runtime::editable::shown_mesh(sp.r);
                let mesh_id = shown.as_deref().or(hsr_id.as_deref()).unwrap_or(&asset.id);
                draw_cache.live.set(sp.r, Some(mesh_id));
                let got = meshes.live(mesh_id, &mut |v| renderer.add_mesh_vertices(&device, v)).or_else(|| {
                    meshes.get_colored(mesh_id, asset.vertex_colors, dir, assets, &mut |p| renderer.add_mesh_prepared(&device, p))
                });
                drop(sd);
                if let Some(m) = got {
                    waiting = false;
                    mesh_uvs = meshes.authored_uvs(mesh_id);
                    d.custom_mesh = Some(m.index);
                    d.placeholder = false;
                    if { static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *TRACE.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_MESH_DENSITY_TRACE").is_some()) } && self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart") {
                        static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
                        if SEEN.get_or_init(Default::default).lock().unwrap().insert(format!("{:?}", sp.r)) {
                            eprintln!("MESHPART_SOURCE {:?} Size={:?} MeshSize={:?} InitialSize={:?} bounds_extent={:?} uv={}", sp.r, d.size, self.doc.prop(sp.r,"MeshSize"), self.doc.prop(sp.r,"InitialSize"), m.extent, if sp.texture_id.is_some() { "authored" } else { "built-in stud projection" });
                        }
                    }
                    // Studio: source mesh units
                    // scale by current Size / stored InitialSize (MeshSize).
                    // The upload normalized by extent, so restore that factor.
                    if asset.fit_to_part
                        && self.doc.class_of(sp.r).is_some_and(|c| {
                            c == "MeshPart" || roblox_editor_core::doc::is_a(c.as_str(), "PartOperation")
                        })
                    {
                        if let Some(initial) = roblox_editor_render::skin::initial_size_of(&self.doc, sp.r) {
                            d.size *= m.extent / initial;
                        }
                    }
                    if !asset.fit_to_part {
                        d.size = m.extent * asset.scale;
                        d.xf.pos += d.xf.rot * asset.offset;
                        if asset.origin {
                            d.xf.pos += d.xf.rot * (m.center * asset.scale);
                        }
                    }
                    looks = surface_need::Shown {
                        half: d.size.abs() * 0.5,
                        offset: sp.xf.rot.transpose() * (d.xf.pos - sp.xf.pos),
                        reach: m.reach * (d.size / m.extent).abs().max_element(),
                    };
                    // A MeshPart with Bones, FaceControls, or S15 jointed
                    // BaseParts: its skinned mesh, deformed by current frames
                    // (skin.rs). Uses `mesh_id` so HSR-trimmed skinned bodies
                    // deform and draw with hidden faces already removed.
                    let _skin_scope = roblox_editor_core::bench::scope("sd_skin");
                    let try_skin = asset.fit_to_part
                        && (roblox_editor_render::skin::part_has_bones(&self.doc, sp.r, mesh_id)
                            || (meshes.has_skin(mesh_id)
                                && roblox_editor_render::skin::part_in_jointed_model(&self.doc, sp.r)));
                    if try_skin {
                        // (the parsed base once there is one: no fetch of the
                        // bytes per redo; parsed on the asset workers, the
                        // part drawn at rest until then)
                        let base = roblox_editor_render::skin::cached_base(mesh_id).or_else(|| match assets.content(mesh_id, dir) {
                            roblox_editor_core::assets::Fetch::Ready(bytes) => roblox_editor_render::skin::base_async(mesh_id, bytes).unwrap_or_else(|| {
                                waiting = true;
                                None
                            }),
                            _ => None,
                        });
                        {
                            if let Some(base) = base {
                                if !sp.skinned && roblox_editor_render::skin::lookup(&self.doc, sp.r, &base).any {
                                    refresh_skin_deps.push(sp.r);
                                }
                                skin_base = Some((mesh_id.to_string(), base.clone()));
                                recipe.base = Some(base.clone());
                                if let Some((palette, scale, origin)) = roblox_editor_render::skin::pose(&self.doc, sp.r, &base) {
                                    skin_pose = Some(Some((palette.clone(), scale, origin)));
                                    // (skin_gpu.rs: only the palette goes up, where the
                                    // device can skin)
                                    let corners = base.positions.len();
                                    let have = roblox_editor_render::skin::slot_of(sp.r, corners);
                                    // Redone with the pose its slot already holds
                                    // (another reason, or a Bone it doesn't use):
                                    // no skinning pass, no upload.
                                    let idx = match have {
                                        Some(i) if roblox_editor_render::skin::same_pose(sp.r, 0, &base, &palette, scale, origin) => i,
                                        _ => {
                                            if have.is_none() {
                                                roblox_editor_render::skin::same_pose(sp.r, 0, &base, &palette, scale, origin);
                                            }
                                            if skin_on_cpu {
                                                renderer.pose_mesh(&device, &queue, have, &base, &palette, scale, origin, true)
                                            } else {
                                                let req = roblox_editor_render::skin_gpu::Request { key: mesh_id, base: &base, palette: &palette, scale, origin };
                                                renderer.skin_mesh(&device, have, &req)
                                            }
                                        }
                                    };
                                    roblox_editor_render::skin::set_slot(sp.r, idx, corners);
                                    recipe.job((sp.r, 0), &base, mesh_id, true, idx);
                                    d.custom_mesh = Some(idx);
                                }
                            }
                        }
                    }
                } else {
                    // No mesh yet (downloading) or none to have (Roblox refused
                    // the download, or it doesn't parse): Studio draws such a
                    // part as nothing until its mesh is in (tools/fidelity
                    // Place B), not a striped box. A pending one is redone when
                    // its mesh can get further (`wait_ids`).
                    waiting = false;
                    if !matches!(meshes.state(&asset.id), Some(Err(_))) {
                        mesh_wait = Some(mesh_id.to_string());
                    }
                    if let Some(shape) = crate::preview::pending_avatar_mesh(&asset.id) {
                        d.mesh = shape;
                    } else {
                        d.alpha = 0.0;
                        alpha_forced = true;
                    }
                    d.placeholder = false;
                }
            }
            let sd_tex = roblox_editor_core::bench::scope("sd_texture");
            let sa_maps = roblox_editor_render::scene::surface_maps(&self.doc, r);
            let sa_occlusion = roblox_editor_render::scene::surface_occlusion_map(&self.doc, r);
            // (the pack's composite being made: not made again from the loose maps)
            let mut pack_composing = false;
            let mut pack_pending = false;
            if let Some(pack) = (d.surface_tint.is_some() && sp.emissive.is_none())
                .then(|| roblox_editor_render::scene::surface_appearance_pack(&self.doc, r))
                .flatten()
            {
                let color = sp.texture_id.as_deref();
                let [normal, roughness, metalness] = sa_maps.as_ref()
                    .map(|maps| maps.each_ref().map(Option::as_deref)).unwrap_or_default();
                let sources = [color, normal, roughness, metalness];
                let key = format!("surface-pack|{pack}|{sources:?}");
                if let Some(index) = textures.composite_index(&key) {
                    d.texture = Some(index);
                    d.tex_mode = sp.tex_kind;
                } else {
                    use roblox_editor_render::matpack::{surface_appearance_maps, Lookup};
                    match surface_appearance_maps(pack) {
                        Lookup::Ready(maps) if color.is_some() && !maps.matches_surface_maps(sources) => {
                            maps.release_pixels();
                        }
                        Lookup::Ready(maps) => {
                            let (base, color_pending) = match color {
                                // (a turn only once the pack is here)
                                Some(color) if maps.pixels().is_none() || !textures.gather(&key, &[color], 0, dir, assets, &mut tex_wait) => (None, true),
                                Some(color) => {
                                    textures.want_pixels(color);
                                    let base = textures.fetch_pixels(color, dir, assets);
                                    let pending = base.is_none() && !textures.failed(color);
                                    (base, pending)
                                }
                                None => (None, false),
                            };
                            if color_pending {
                                if maps.pixels().is_none() {
                                    roblox_editor_render::matpack::request_pixels(&maps);
                                }
                                waiting = true;
                                pack_pending = true;
                            } else if let Some(pixels) = maps.pixels() {
                                let (pw, ph) = (pixels.size, pixels.size_y);
                                let inputs: Vec<&str> = color.into_iter().filter(|_| base.is_some()).collect();
                                let base_for_build = base.clone();
                                // (made on an asset worker, uploaded within the
                                // frame's texture budget: TextureCache::composite)
                                let composed = textures.composite(
                                    &key,
                                    &inputs,
                                    move || {
                                        // The loose color keeps the original coverage and
                                        // tint mask when the pack uses opaque RGB (the
                                        // pack's albedo comes with its mip chain). When
                                        // there is no loose ColorMap (or its download
                                        // failed), use the pack's own albedo directly.
                                        let mut c = match base_for_build {
                                            Some(base) if !base.pixels.chunks_exact(4).all(|p| p[3] == 255) => {
                                                Composite::new(std::sync::Arc::unwrap_or_clone(base))
                                            }
                                            _ => Composite {
                                                image: roblox_editor_core::texture::Rgba {
                                                    width: pw,
                                                    height: ph,
                                                    pixels: pixels.albedo.clone(),
                                                },
                                                mips: None,
                                                mask: None,
                                                packed: None,
                                                waiting: None,
                                                transferred: 0,
                                            },
                                        };
                                        c.packed = Some((pw, ph, pixels.surface.clone()));
                                        Some(c)
                                    },
                                    &mut |c, slot| {
                                        roblox_editor_render::render::reuse_texture_slot(slot);
                                        renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height, &c.image.pixels,
                                            None, c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())))
                                    },
                                );
                                waiting |= composed.pending();
                                pack_composing = composed.pending();
                                if let Some(index) = composed.index() {
                                    d.texture = Some(index);
                                    d.tex_mode = sp.tex_kind;
                                }
                                // (held until it is made: a redo meanwhile finds it composing)
                                if !composed.pending() {
                                    maps.release_pixels();
                                    if let Some(color) = color {
                                        textures.release_pixels(std::iter::once(color));
                                    }
                                }
                            } else {
                                roblox_editor_render::matpack::request_pixels(&maps);
                                waiting = true;
                                pack_pending = true;
                            }
                        }
                        Lookup::Pending => {
                            waiting = true;
                            pack_pending = true;
                        }
                        Lookup::Unavailable(_) => {}
                    }
                }
            }
            // Until the mesh arrives its UV footprint is unknown. A hidden
            // placeholder must not reserve the entire picture in the meantime.
            let hidden_mesh = mesh_wait.is_some() && alpha_forced;
            if let Some(tid) = sp.texture_id.as_ref().filter(|_| d.texture.is_none() && !pack_composing && !hidden_mesh) {
                let surface = if sa_maps.is_some() || sa_occlusion.is_some() {
                    let ids = surface_inputs(sa_maps.clone(), sp.emissive.as_ref().map(|(id, _)| id), sa_occlusion.clone());
                    let key = format!("surface|{tid}|{ids:?}");
                    Some((ids, key))
                } else if looks.reach.is_finite() && sp.emissive.is_none() {
                    // Plain mesh colour maps have the same UV footprint. Keep
                    // editable images on their live update path.
                    let key = format!("mesh|{tid}");
                    textures.is_made_there(&key, &[tid]).then(|| (Vec::new(), key))
                } else {
                    None
                };
                let emissive_key = match (&surface, &sp.emissive) {
                    (None, Some((mask_id, _))) => Some(format!("emissive|{tid}|{mask_id}")),
                    _ => None,
                };
                if let Some((ids, key)) = surface {
                    let side = surface_side(draw_cache, textures, renderer, eye.as_ref(), (r, &sp.xf), &key, looks);
                    if let Some(index) = textures.composite_index(&key) {
                        d.texture = Some(index);
                        d.tex_mode = sp.tex_kind;
                        if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                    } else if surface_work::is_there(textures, &key, Some(tid), &ids) {
                        if let Some(composed) = surface_work::there(textures, &key, Some(tid), &ids, side, dir, assets, &mut tex_wait, &mut |c, slot, room| {
                            renderer.add_screen_surface(&device, &queue, c, slot, room)
                        }) {
                            waiting |= composed.pending();
                            textures.note_lowered(&key, renderer.take_lowered());
                            if let Some(index) = composed.index() {
                                // Change CastShadow when the final alpha mip
                                // arrives so cached shadows see its silhouette.
                                if composed.pending() && sp.tex_kind == TexMode::Cutout && renderer.pending_cutout(index) {
                                    d.cast_shadow = false;
                                }
                                d.texture = Some(index);
                                d.tex_mode = sp.tex_kind;
                            }
                            if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                        }
                    } else if textures.gather(&key, &std::iter::once(tid.as_str()).chain(ids.iter().flatten().map(String::as_str)).collect::<Vec<_>>(), 1, dir, assets, &mut tex_wait) {
                        textures.want_pixels(tid);
                        for id in ids.iter().flatten() {
                            textures.want_pixels(id);
                        }
                        let base = textures.fetch_pixels(tid, dir, assets);
                        if base.is_none() && !textures.failed(tid) {
                            tex_wait.push(tid.clone());
                        }
                        let mut px: Vec<Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>> = Vec::with_capacity(ids.len());
                        let mut maps_waiting = false;
                        for id in &ids {
                            if let Some(id) = id {
                                let p = textures.fetch_pixels(id, dir, assets);
                                if p.is_none() && !textures.failed(id) {
                                    tex_wait.push(id.clone());
                                    maps_waiting = true;
                                }
                                px.push(p);
                            } else {
                                px.push(None);
                            }
                        }
                        if let Some(base) = base {
                            if !maps_waiting {
                                let (w, h) = surface_pack_size(&px, renderer.texture_max_dim());
                                // The colour map with its packed normal /
                                // roughness / metalness map and emissive mask,
                                // made on an asset worker (`surface_composite`)
                                // and uploaded within the frame's texture budget.
                                let inputs: Vec<&str> = std::iter::once(tid.as_str()).chain(ids.iter().flatten().map(|i| i.as_str())).collect();
                                textures.follow_surface(&key, Some(tid.as_str()), &ids);
                                let composed = textures.composite(
                                    &key,
                                    &inputs,
                                    move || Some(surface_composite(std::sync::Arc::unwrap_or_clone(base), &px, w, h)),
                                    &mut |c, slot| {
                                        roblox_editor_render::render::reuse_texture_slot(slot);
                                        renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height, &c.image.pixels,
                                            c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                            c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())))
                                    },
                                );
                                waiting |= composed.pending();
                                // (held until it is made: a redo meanwhile finds it composing)
                                if !composed.pending() {
                                    textures.release_pixels(inputs);
                                }
                                if let Some(index) = composed.index() {
                                    d.texture = Some(index);
                                    d.tex_mode = sp.tex_kind;
                                }
                                if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                            }
                        }
                    }
                } else if let (Some(key), Some((mask_id, strength))) = (emissive_key, &sp.emissive) {
                    if let Some(index) = textures.composite_index(&key) {
                        d.texture = Some(index);
                        d.tex_mode = sp.tex_kind;
                        d.emissive = *strength;
                    } else if textures.gather(&key, &[tid.as_str(), mask_id.as_str()], 2, dir, assets, &mut tex_wait) {
                        textures.want_pixels(tid);
                        textures.want_pixels(mask_id);
                        let base = textures.fetch_pixels(tid, dir, assets);
                        let mask = textures.fetch_pixels(mask_id, dir, assets);
                        if base.is_none() && !textures.failed(tid) {
                            tex_wait.push(tid.clone());
                        }
                        if mask.is_none() && !textures.failed(mask_id) {
                            tex_wait.push(mask_id.clone());
                        }
                        if let (Some(base), Some(mask)) = (base, mask) {
                            textures.follow_surface(&key, Some(tid.as_str()), &surface_inputs(None, Some(mask_id), None));
                            let composed = textures.composite(
                                &key,
                                &[tid.as_str(), mask_id.as_str()],
                                move || {
                                    let mut c = Composite::new(std::sync::Arc::unwrap_or_clone(base));
                                    c.mask = Some(mask);
                                    Some(c)
                                },
                                &mut |c, slot| {
                                    roblox_editor_render::render::reuse_texture_slot(slot);
                                    renderer.add_texture_emissive(
                                        &device,
                                        &queue,
                                        c.image.width,
                                        c.image.height,
                                        &c.image.pixels,
                                        c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                    )
                                },
                            );
                            waiting |= composed.pending();
                            if !composed.pending() {
                                textures.release_pixels([tid.as_str(), mask_id.as_str()]);
                            }
                            if let Some(i) = composed.index() {
                                d.texture = Some(i);
                                d.tex_mode = sp.tex_kind;
                                d.emissive = *strength;
                            }
                        }
                    }
                } else {
                    match textures.image(tid, dir, assets, &mut |img, slot| {
                        roblox_editor_render::render::reuse_texture_slot(slot);
                        renderer.add_texture(&device, &queue, img.width, img.height, &img.pixels)
                    }) {
                        Some(t) => {
                            d.texture = Some(t.index);
                            d.tex_mode = sp.tex_kind;
                        }
                        None => {
                            if !textures.failed(tid) {
                                tex_wait.push(tid.clone());
                            }
                        }
                    }
                }
            } else if d.texture.is_none()
                && !pack_composing
                && !pack_pending
                && sp.texture_id.is_none()
                && !hidden_mesh
                && (sa_maps.is_some() || sp.emissive.is_some() || sa_occlusion.is_some())
            {
                // SurfaceAppearance with empty ColorMap but NormalMap / RoughnessMap /
                // MetalnessMap / EmissiveMask: Studio's SurfaceAppearanceFS binds a
                // transparent diffuse texel (Overlay -> keeps part Color) while still
                // sampling the PBR surface and emissive maps.
                let ids = surface_inputs(sa_maps, sp.emissive.as_ref().map(|(id, _)| id), sa_occlusion);
                let key = format!("surface-only|{ids:?}");
                let side = surface_side(draw_cache, textures, renderer, eye.as_ref(), (r, &sp.xf), &key, looks);
                if let Some(index) = textures.composite_index(&key) {
                    d.texture = Some(index);
                    d.tex_mode = TexMode::Over;
                    d.surface_tint = Some([1.0, 1.0, 1.0]);
                    if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                } else if surface_work::is_there(textures, &key, None, &ids) {
                    if let Some(composed) = surface_work::there(textures, &key, None, &ids, side, dir, assets, &mut tex_wait, &mut |c, slot, room| {
                        renderer.add_screen_surface(&device, &queue, c, slot, room)
                    }) {
                        waiting |= composed.pending();
                        textures.note_lowered(&key, renderer.take_lowered());
                        if let Some(index) = composed.index() {
                            d.texture = Some(index);
                            d.tex_mode = TexMode::Over;
                            d.surface_tint = Some([1.0, 1.0, 1.0]);
                        }
                        if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                    }
                } else if textures.gather(&key, &ids.iter().flatten().map(String::as_str).collect::<Vec<_>>(), 0, dir, assets, &mut tex_wait) {
                    for id in ids.iter().flatten() {
                        textures.want_pixels(id);
                    }
                    let mut px: Vec<Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>> = Vec::with_capacity(ids.len());
                    let mut maps_waiting = false;
                    for id in &ids {
                        if let Some(id) = id {
                            let p = textures.fetch_pixels(id, dir, assets);
                            if p.is_none() && !textures.failed(id) {
                                tex_wait.push(id.clone());
                                maps_waiting = true;
                            }
                            px.push(p);
                        } else {
                            px.push(None);
                        }
                    }
                    if !maps_waiting && px.iter().any(Option::is_some) {
                        let (w, h) = surface_pack_size(&px, renderer.texture_max_dim());
                        let blank = roblox_editor_core::texture::Rgba { width: 1, height: 1, pixels: vec![0, 0, 0, 0] };
                        let inputs: Vec<&str> = ids.iter().flatten().map(|i| i.as_str()).collect();
                        // (made on an asset worker, uploaded within the
                        // frame's texture budget: TextureCache::composite)
                        textures.follow_surface(&key, None, &ids);
                        let composed = textures.composite(
                            &key,
                            &inputs,
                            move || Some(surface_composite(blank, &px, w, h)),
                            &mut |c, slot| {
                                roblox_editor_render::render::reuse_texture_slot(slot);
                                renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height, &c.image.pixels,
                                    c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                    c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())))
                            },
                        );
                        waiting |= composed.pending();
                        if !composed.pending() {
                            textures.release_pixels(inputs);
                        }
                        if let Some(index) = composed.index() {
                            d.texture = Some(index);
                            d.tex_mode = TexMode::Over;
                            d.surface_tint = Some([1.0, 1.0, 1.0]);
                        }
                        if let Some((_, strength)) = &sp.emissive { d.emissive = *strength; }
                    }
                }
            }
            drop(sd_tex);
            let _sd_rest = roblox_editor_core::bench::scope("sd_rest");
            // A mesh body part keeps its mesh under clothing, its UVs
            // re-projected onto the template (assets::body_template_uvs):
            // its own UVs are for Roblox's composited clothing atlas.
            let has_mesh = sp.mesh_asset.is_some() && d.custom_mesh.is_some();
            let own_mesh = d.custom_mesh;
            // A hat comes with its picture, not plain white before it. One
            // whose picture can't be had shows without it.
            if let Some(picture) = sp.texture_id.as_ref().filter(|_| d.texture.is_none()) {
                let worn = self.doc.dom.get_by_ref(r).and_then(|part| self.doc.class_of(part.parent())).is_some_and(|class| roblox_editor_core::doc::is_a(class.as_str(), "Accoutrement"));
                let coming = worn && assets.picture_coming(picture);
                if coming {
                    held_files.push(picture.clone());
                }
                if coming || worn && (pack_composing || pack_pending || !tex_wait.is_empty()) {
                    d.alpha = 0.0;
                    alpha_forced = true;
                }
            }
            if let Some((name, shirt, pants)) = &sp.clothing {
                if let Some(role) = clothing_role(name) {
                    let _sc = roblox_editor_core::bench::scope("sd_clothing");
                    let box_mesh = *clothing_meshes.entry(name.clone()).or_insert_with(|| {
                        let (p, n, u) = template_box(&role);
                        renderer.add_mesh(&device, &p, &n, &u)
                    });
                    let mut mesh = (!has_mesh).then_some(box_mesh);
                    // R15 body MeshParts: their own UVs into their cell of
                    // the composited atlas (assets::r15_composite) when
                    // Studio's composit meshes are available; otherwise fall
                    // back to box-projected classic template UVs so R15
                    // clothing still renders without a Studio install.
                    let r15 = sp.r15_look.filter(|_| has_mesh && roblox_editor_core::assets::has_r15_composit_meshes());
                    // (made on the asset workers: `waiting` until uploaded,
                    // the part drawn without its clothing meanwhile)
                    if let (Some(_), Some(asset)) = (r15, &sp.mesh_asset) {
                        // (without the faces layered clothing hides, as the body)
                        let source = hsr_id.as_deref().unwrap_or(&asset.id);
                        let key = format!("r15-clothing|{name}|{source}");
                        let part = name.clone();
                        let made = meshes.derived(&key, source, dir, assets, move |bytes| {
                            let (p, n, uv) = roblox_editor_core::assets::mesh_for_upload(bytes)?;
                            let uv = roblox_editor_core::assets::r15_atlas_uvs(&part, &uv)?;
                            Some((p, n, uv))
                        }, &mut |p, n, uv| renderer.add_mesh(&device, p, n, uv));
                        mesh = made.map(|m| m.unwrap_or(box_mesh));
                    } else if let (true, Some(asset)) = (has_mesh, &sp.mesh_asset) {
                        // (without the faces layered clothing hides, as the body)
                        let source = hsr_id.as_deref().unwrap_or(&asset.id);
                        let key = format!("body-clothing|{name}|{source}");
                        let part = name.clone();
                        let made = meshes.derived(&key, source, dir, assets, move |bytes| {
                            let (p, n, _) = roblox_editor_core::assets::mesh_for_upload(bytes)?;
                            let uv = roblox_editor_core::assets::body_template_uvs(&part, &p)?;
                            Some((p, n, uv))
                        }, &mut |p, n, uv| renderer.add_mesh(&device, p, n, uv));
                        // Unreadable mesh: the template box.
                        mesh = made.map(|m| m.unwrap_or(box_mesh));
                    }
                    let mut img = |id: &Option<String>| {
                        id.as_ref().and_then(|id| {
                            textures.image(id, dir, assets, &mut |im, slot| {
                                roblox_editor_render::render::reuse_texture_slot(slot);
                                renderer
                                    .add_texture(&device, &queue, im.width, im.height, &im.pixels)
                            })
                        })
                    };
                    let (s, p) = (img(shirt), img(pants));
                    let inputs: Vec<&str> = shirt.iter().chain(pants.iter()).map(|i| i.as_str()).collect();
                    let mut upload = |c: &roblox_editor_core::assets::Composite, slot: Option<u32>| {
                        roblox_editor_render::render::reuse_texture_slot(slot);
                        renderer.add_texture(&device, &queue, c.image.width, c.image.height, &c.image.pixels)
                    };
                    // Composites start once both images settled (loaded, or
                    // absent/failed): one started before has no inputs, fails,
                    // and stays failed (an R6 Torso drew grey under its shirt).
                    let is_settled = |id: &Option<String>, got: Option<roblox_editor_core::assets::LoadedTexture>| {
                        id.as_ref().is_none_or(|id| got.is_some() || textures.failed(id))
                    };
                    let (shirt_in, pants_in) = (is_settled(shirt, s), is_settled(pants, p));
                    let settled = shirt_in && pants_in;
                    let r15_tex = r15.filter(|_| settled).and_then(|look| {
                        let key = format!("r15|{shirt:?}|{pants:?}|{}", look.key());
                        if let Some(i) = textures.composite_index(&key) {
                            return Some(Composed::Ready(i));
                        }
                        let spx = s.and(shirt.as_ref()).and_then(|id| textures.pixel_source(id, dir, assets));
                        let ppx = p.and(pants.as_ref()).and_then(|id| textures.pixel_source(id, dir, assets));
                        Some(textures.composite(
                            &key,
                            &inputs,
                            move || {
                                let (s, p) = (spx.and_then(|x| x.get()), ppx.and_then(|x| x.get()));
                                roblox_editor_core::assets::r15_composite(&look, s.as_deref(), p.as_deref()).map(Composite::new)
                            },
                            &mut upload,
                        ))
                    });
                    let tex = if r15.is_some() { r15_tex } else {
                        let (under, u, over, o, ready) = match role.layer {
                            ClothingLayer::Shirt => (&None, None, shirt, s, shirt_in),
                            ClothingLayer::Pants => (&None, None, pants, p, pants_in),
                            ClothingLayer::Torso => (pants, p, shirt, s, settled),
                        };
                        let key = format!("template|{under:?}|{over:?}");
                        if !ready || (u.is_none() && o.is_none()) {
                            None
                        } else if let Some(i) = textures.composite_index(&key) {
                            Some(Composed::Ready(i))
                        } else {
                            let upx = u.and(under.as_ref()).and_then(|id| textures.pixel_source(id, dir, assets));
                            let opx = o.and(over.as_ref()).and_then(|id| textures.pixel_source(id, dir, assets));
                            Some(textures.composite(
                                &key,
                                &inputs,
                                move || {
                                    let (u, o) = (upx.and_then(|x| x.get()), opx.and_then(|x| x.get()));
                                    composite_over(u.as_deref(), o.as_deref()).map(fill_template_gutters).map(Composite::new)
                                },
                                &mut upload,
                            ))
                        }
                    };
                    let tex = tex.and_then(|t| {
                        waiting |= t.pending();
                        t.index()
                    });
                    // (a mesh body part's clothing UVs come with its clothing mesh;
                    // once all inputs are settled, a limb with no clothing layer or
                    // a permanently failed image must not keep waiting every frame)
                    if (!settled && tex.is_none()) || (mesh.is_none() && has_mesh) {
                        waiting = true;
                    }
                    if let (Some(tex), true) = (tex, mesh.is_some() || !has_mesh) {
                        // A deformed skinned R15 body part (S15) wearing classic
                        // Shirt/Pants keeps its skinning deformation with the
                        // R15 clothing atlas UVs instead of reverting to the
                        // rigid clothing mesh copy.
                        let skinned_cloth = r15
                            .and_then(|_| skin_base.as_ref())
                            .and_then(|(sid, sbase)| {
                                let (palette, scale, origin) = skin_pose.as_ref()?.as_ref()?;
                                let cb = roblox_editor_render::skin::r15_clothing_base(sbase, sid, name)?;
                                let tag = roblox_editor_render::skin::R15_CLOTHING_TAG;
                                let corners = cb.positions.len();
                                let have = roblox_editor_render::skin::slot_of_tag(sp.r, tag, corners);
                                let idx = match have {
                                    Some(i) if roblox_editor_render::skin::same_pose(sp.r, tag, &cb, palette, *scale, *origin) => i,
                                    _ => {
                                        if have.is_none() {
                                            roblox_editor_render::skin::same_pose(sp.r, tag, &cb, palette, *scale, *origin);
                                        }
                                        if skin_on_cpu {
                                            renderer.pose_mesh(&device, &queue, have, &cb, palette, *scale, *origin, true)
                                        } else {
                                            let ckey = format!("r15cloth|{name}|{sid}");
                                            let req = roblox_editor_render::skin_gpu::Request { key: &ckey, base: &cb, palette, scale: *scale, origin: *origin };
                                            renderer.skin_mesh(&device, have, &req)
                                        }
                                    }
                                };
                                roblox_editor_render::skin::set_slot_tag(sp.r, tag, idx, corners);
                                recipe.job((sp.r, tag), &cb, &format!("r15cloth|{name}|{sid}"), true, idx);
                                Some(idx)
                            });
                        if let Some(mesh) = skinned_cloth.or(mesh) {
                            d.custom_mesh = Some(mesh);
                        }
                        d.texture = Some(tex);
                        d.tex_mode = TexMode::Over;
                        d.surface_tint = None;
                        d.placeholder = false;
                    }
                }
            }
            // A MeshPart draws single-sided unless DoubleSided, as Studio:
            // the Moon Phases Waist Display's inverted-hull outline shells
            // show in Studio only as dark rims around their spheres.
            // File meshes (MeshPart, SpecialMesh FileMesh) draw single-sided,
            // as Studio, unless a MeshPart is DoubleSided: the Moon Phases
            // Waist Display's inverted-hull outline shells show in Studio only
            // as dark rims around their spheres. CSG keeps two-sided.
            if let (Some(i), Some(_)) = (d.custom_mesh, &sp.mesh_asset) {
                let class = self.doc.class_of(sp.r);
                let csg = class.as_ref().is_some_and(|c| matches!(c.as_str(), "UnionOperation" | "NegateOperation" | "IntersectOperation"));
                if !csg {
                    use roblox_editor_render::render::MeshFidelity;
                    let mesh_part = class.as_ref().is_some_and(|c| c == "MeshPart");
                    let double = mesh_part
                        && matches!(self.doc.prop(sp.r, "DoubleSided"), Some(rbx_dom_weak::types::Variant::Bool(true)));
                    let fidelity = if mesh_part {
                        match self.doc.prop(sp.r, "RenderFidelity") {
                            Some(rbx_dom_weak::types::Variant::Enum(value)) => MeshFidelity::from_enum(value.to_u32()),
                            _ => MeshFidelity::Automatic,
                        }
                    } else {
                        MeshFidelity::Precise
                    };
                    d.custom_mesh = Some(renderer.mesh_cull_slot(i, !double, fidelity));
                }
            }
            // An R6 package's own pictures, by the mesh's own UVs: the base one
            // under the clothing, the overlay (below, after the T-shirt) over it.
            let layer = |mesh: u32, texture: u32, d: &PartDraw| PartDraw {
                custom_mesh: Some(mesh),
                texture: Some(texture),
                tex_mode: TexMode::Decal,
                color: [1.0; 3],
                material: 0.0,
                material_id: 256,
                mat_layer: -1,
                surfaces: 0,
                cast_shadow: false,
                surface_tint: None,
                surface_look: 0, surface_finish: 0,
                uvt: PartDraw::NO_UVT,
                emissive: [0.0; 3],
                reflectance: 0.0,
                ..*d
            };
            let mut overlay = None;
            if let (Some(package), Some(own), false) = (&sp.package, own_mesh, limb_block || package_waits) {
                let own = if sp.mesh_asset.is_some() {
                    renderer.mesh_cull_slot(own, true, roblox_editor_render::render::MeshFidelity::Precise)
                } else {
                    own
                };
                let mut picture = |id: &Option<String>| {
                    let id = id.as_ref()?;
                    textures.image(id, dir, assets, &mut |im, slot| {
                        roblox_editor_render::render::reuse_texture_slot(slot);
                        renderer.add_texture(&device, &queue, im.width, im.height, &im.pixels)
                    })
                };
                let base = picture(&package.base).map(|t| t.index);
                let over = picture(&package.overlay).map(|t| t.index);
                // (the first one of them takes the place of a plain surface)
                let (first, rest) = if d.texture.is_none() && base.is_none() { (over, None) } else { (base, over) };
                if let Some(first) = first {
                    if let (Some(cloth), Some(mesh)) = (d.texture, d.custom_mesh) {
                        extra.push(layer(mesh, cloth, &d));
                    }
                    d.custom_mesh = Some(own);
                    d.texture = Some(first);
                    d.tex_mode = TexMode::Over;
                    d.surface_tint = None;
                }
                overlay = rest.map(|texture| (own, texture));
            }
            // A MaterialVariant draws through the part material shader, like
            // Studio (per-face UVs, slopes included; normal / roughness /
            // metalness maps). Its six ColorMap decals stay only as the
            // fallback when the pack can't be built.
            let sd_variant = roblox_editor_core::bench::scope("sd_variant");
            let variant_maps = match sp.variant_pack {
                Some(variant) if d.texture.is_none() && !d.placeholder && uses_part_pack(d.material, d.material_id) => {
                    match roblox_editor_render::matpack::pack_maps(variant.pack, 0xffff_ffff) {
                        roblox_editor_render::matpack::Lookup::Ready(m) if renderer.material_layer(&device, &queue, &m) >= 0 => Some(Some(m)),
                        // (loading, or its released maps on their way back)
                        roblox_editor_render::matpack::Lookup::Ready(_) | roblox_editor_render::matpack::Lookup::Pending => {
                            waiting = true;
                            Some(None)
                        }
                        roblox_editor_render::matpack::Lookup::Unavailable(_) => None,
                    }
                }
                _ => None,
            };
            drop(sd_variant);
            // LocalTransparencyModifier fades a part's Decals and Textures too
            // (Studio: the first-person camera hides the head's face this way),
            // while the part's own Transparency leaves them showing.
            let ltm_keep = 1.0
                - scene::f32_of(self.doc.prop(sp.r, "LocalTransparencyModifier"))
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
            let sd_decals = roblox_editor_core::bench::scope("sd_decals");
            for dec in &sp.decals {
                if dec.base_surface && (variant_maps.is_some() || d.texture.is_some()) {
                    continue;
                }
                let emission = dec.emission.as_ref().map_or([0.0; 3], |(_, e)| *e);
                let decal_texture = if dec.maps.is_some() || dec.emission.is_some() {
                    let ids = surface_inputs(dec.maps.clone(), dec.emission.as_ref().map(|(id, _)| id), None);
                    let key = format!("decal|{}|{ids:?}", dec.id);
                    if let Some(index) = textures.composite_index(&key) {
                        index
                    } else {
                        let inputs: Vec<&str> = std::iter::once(dec.id.as_str())
                            .chain(ids.iter().flatten().map(String::as_str)).collect();
                        if !textures.gather(&key, &inputs, 1, dir, assets, &mut tex_wait) {
                            continue;
                        }
                        for id in &inputs { textures.want_pixels(id); }
                        let base = textures.fetch_pixels(&dec.id, dir, assets);
                        let mut pending = false;
                        let maps: Vec<_> = ids.iter().map(|id| {
                            let id = id.as_ref()?;
                            let pixels = textures.fetch_pixels(id, dir, assets);
                            if pixels.is_none() && !textures.failed(id) {
                                tex_wait.push(id.clone());
                                pending = true;
                            }
                            pixels
                        }).collect();
                        let Some(base) = base else {
                            if !textures.failed(&dec.id) { tex_wait.push(dec.id.clone()); }
                            else { textures.release_pixels(inputs); }
                            continue;
                        };
                        if pending { continue; }
                        let (w, h) = surface_pack_size(&maps, renderer.texture_max_dim());
                        textures.follow_surface(&key, Some(dec.id.as_str()), &ids);
                        let result = textures.composite(
                            &key, &inputs,
                            move || Some(surface_composite(std::sync::Arc::unwrap_or_clone(base), &maps, w, h)),
                            &mut |c, slot| {
                                roblox_editor_render::render::reuse_texture_slot(slot);
                                renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height,
                                    &c.image.pixels, c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                    c.packed.as_ref().map(|(w,h,p)| (*w, *h, p.as_slice())))
                            },
                        );
                        waiting |= result.pending();
                        if !result.pending() { textures.release_pixels(inputs); }
                        let Some(index) = result.index() else { continue; };
                        index
                    }
                } else if let Some(t) = textures.image(&dec.id, dir, assets, &mut |img, slot| {
                    roblox_editor_render::render::reuse_texture_slot(slot);
                    renderer.add_texture(&device, &queue, img.width, img.height, &img.pixels)
                }) {
                    t.index
                } else {
                    if !textures.failed(&dec.id) { tex_wait.push(dec.id.clone()); }
                    continue;
                };
                let (axis, sign) = match dec.face {
                    0 => (0, 1.0),
                    1 => (1, 1.0),
                    2 => (2, 1.0),
                    3 => (0, -1.0),
                    4 => (1, -1.0),
                    _ => (2, -1.0),
                };
                // Project onto the actual front-facing mesh triangles rather than
                // drawing a closed slab in front of the head. Built-in wedges
                // too: Studio clips a wedge's Front / Top Texture to its slope
                // and a Right / Left one to the triangle (Pirate Island's bow).
                let shape = (sp.mesh_asset.is_none() && d.custom_mesh.is_none())
                    .then(|| roblox_editor_render::render::shape_triangles(sp.draw.mesh).map(|t| (format!("{:?}", sp.draw.mesh), std::sync::Arc::new(t))))
                    .flatten();
                let is_shape = shape.is_some();
                // Textures too: Studio projects a tiled Texture on a
                // MeshPart onto the same triangles as a Decal.
                let tris = shape.or_else(|| {
                    sp.mesh_asset.as_ref().filter(|_| !limb_block).and_then(|a| roblox_editor_core::assets::mesh_triangles(&a.id).map(|t| (a.id.clone(), t)))
                });
                let ext = sp
                    .mesh_asset
                    .as_ref()
                    .and_then(|a| roblox_editor_core::assets::mesh_extent(&a.id))
                    .unwrap_or(Vec3::ONE);
                // A dynamic head (a MeshPart with FaceControls): Studio 0.747
                // draws its Front Decal through the mesh's own UVs over the
                // whole head, like a TextureID (tools/facsprobe.py: the grid
                // as a Front Decal and as TextureID give the same picture),
                // on the skinned (FACS-posed) mesh.
                let face_head = dec.face == 5
                    && dec.tiling.is_none()
                    && sp.mesh_asset.is_some()
                    && mesh_uvs
                    && self.doc.dom.get_by_ref(sp.r).is_some_and(|i| {
                        i.children().iter().any(|c| self.doc.class_of(*c).is_some_and(|k| k == "FaceControls"))
                    });
                if face_head {
                    extra.push(PartDraw {
                        texture: Some(decal_texture),
                        tex_mode: TexMode::Decal, color: dec.color,
                        alpha: ((1.0 - dec.transparency) * ltm_keep).clamp(0.0, 1.0),
                        material: 0.0, material_id: 256, mat_layer: -1,
                        surfaces: dec.edge_and_turn(), cast_shadow: false, surface_tint: None, surface_look: 0, surface_finish: 0, uvt: dec.uvt(PartDraw::NO_UVT),
                        emissive: emission, reflectance: 0.0,
                        ..d
                    });
                    continue;
                }
                // A skinned MeshPart: the projected copy is skinned with it.
                let skinned = (!is_shape)
                    .then(|| skin_base.as_ref())
                    .flatten()
                    .and_then(|(id, b)| roblox_editor_render::skin::decal_base(b, id, dec.face).map(|db| (b.clone(), db)));
                if let Some((mesh_base, db)) = skinned {
                    let corners = db.positions.len();
                    let tag = roblox_editor_render::skin::DECAL_TAG + dec.face;
                    let pose = skin_pose.get_or_insert_with(|| roblox_editor_render::skin::pose(&self.doc, sp.r, &mesh_base));
                    let index = match pose {
                        Some((palette, scale, origin)) => {
                            let have = roblox_editor_render::skin::slot_of_tag(sp.r, tag, corners);
                            let idx = if skin_on_cpu {
                                renderer.pose_mesh(&device, &queue, have, &db, palette, *scale, *origin, false)
                            } else {
                                let dkey = format!("{}|decal{}", skin_base.as_ref().map(|s| s.0.as_str()).unwrap_or(""), dec.face);
                                let req = roblox_editor_render::skin_gpu::Request { key: &dkey, base: &db, palette, scale: *scale, origin: *origin };
                                renderer.skin_mesh(&device, have, &req)
                            };
                            roblox_editor_render::skin::set_slot_tag(sp.r, tag, idx, corners);
                            let dkey = format!("{}|decal{}", skin_base.as_ref().map(|s| s.0.as_str()).unwrap_or(""), dec.face);
                            recipe.job((sp.r, tag), &db, &dkey, false, idx);
                            idx
                        }
                        None => *clothing_meshes
                            .entry(format!("decal-skinned|{}|{}", skin_base.as_ref().map(|s| s.0.as_str()).unwrap_or(""), dec.face))
                            .or_insert_with(|| renderer.add_mesh(&device, &db.positions, &db.normals.iter().map(|n| *n / db.extent).collect::<Vec<_>>(), &db.uvs)),
                    };
                    let s = sp.decal_size;
                    let (w, h) = match axis {
                        0 => (s.z, s.y),
                        1 => (s.x, s.z),
                        _ => (s.x, s.y),
                    };
                    let uvt = mesh_texture_uvt(dec.tiling, w, h);
                    extra.push(PartDraw {
                        custom_mesh: Some(index), texture: Some(decal_texture),
                        tex_mode: TexMode::Decal, color: dec.color,
                        alpha: ((1.0 - dec.transparency) * if dec.base_surface { d.alpha } else { ltm_keep }).clamp(0.0, 1.0),
                        material: 0.0, material_id: 256, mat_layer: -1,
                        surfaces: dec.edge_and_turn(), cast_shadow: false, surface_tint: None, surface_look: 0, surface_finish: 0, uvt: dec.uvt(uvt),
                        emissive: emission, reflectance: 0.0,
                        ..d
                    });
                    continue;
                }
                if let Some((source, tris)) = tris {
                    let is_ball = is_shape && sp.draw.mesh == roblox_editor_render::render::MeshKind::Ball;
                    let is_cyl = is_shape && sp.draw.mesh == roblox_editor_render::render::MeshKind::Cylinder;
                    // A cylinder that stands is the lying one turned (draw_rot): its side
                    // of the shape, with the picture still upright on the part.
                    let stands = is_cyl && sp.draw_rot != glam::Mat3::IDENTITY;
                    let face = if stands { turned_face(sp.draw_rot, axis, sign) } else { dec.face };
                    let key = format!("decal-projection3|{}|{}{}", source, dec.face, if stands { "|stands" } else { "" });
                    let index = *clothing_meshes.entry(key).or_insert_with(|| {
                        let mut positions = Vec::new();
                        let mut normals = Vec::new();
                        let mut uvs = Vec::new();
                        if is_ball {
                            // Cube-projected spherical patch covering the face's full [0, 1]^2 UV domain.
                            const N: usize = 12;
                            let cube_pt = |u: f32, v: f32| face_point(dec.face, u, v);
                            let sample = |iu: usize, iv: usize| {
                                let u = iu as f32 / N as f32;
                                let v = iv as f32 / N as f32;
                                let n = cube_pt(u, v).normalize();
                                (n * 0.502, n, glam::Vec2::new(u, v))
                            };
                            for iv in 0..N {
                                for iu in 0..N {
                                    let p00 = sample(iu, iv);
                                    let p10 = sample(iu + 1, iv);
                                    let p01 = sample(iu, iv + 1);
                                    let p11 = sample(iu + 1, iv + 1);
                                    for (p, n, uv) in [p00, p01, p11, p00, p11, p10] {
                                        positions.push(p);
                                        normals.push(n);
                                        uvs.push(uv);
                                    }
                                }
                            }
                        } else if is_cyl {
                            if face == 0 || face == 3 {
                                // Circular end cap at x = ±0.501.
                                const SEGS: usize = 32;
                                let sx = if face == 0 { 1.0_f32 } else { -1.0_f32 };
                                let n = Vec3::new(sx, 0.0, 0.0);
                                let center = Vec3::new(sx * 0.501, 0.0, 0.0);
                                let c_uv = roblox_editor_render::scene::decal_face_uv(face, center);
                                for i in 0..SEGS {
                                    let a0 = (i as f32 / SEGS as f32) * std::f32::consts::TAU;
                                    let a1 = ((i + 1) as f32 / SEGS as f32) * std::f32::consts::TAU;
                                    let p0 = Vec3::new(sx * 0.501, 0.5 * a0.cos(), 0.5 * a0.sin());
                                    let p1 = Vec3::new(sx * 0.501, 0.5 * a1.cos(), 0.5 * a1.sin());
                                    // Outward CCW winding: +X cap uses (center, p0, p1), -X cap reverses.
                                    let tri = if sx > 0.0 { [center, p0, p1] } else { [center, p1, p0] };
                                    for p in tri {
                                        positions.push(p);
                                        normals.push(n);
                                        uvs.push(if p == center { c_uv } else { roblox_editor_render::scene::decal_face_uv(face, p) });
                                    }
                                }
                            } else {
                                // 90-degree curved cylindrical barrel quadrant covering full [0, 1]^2 UVs.
                                const N: usize = 12;
                                let cube_pt = |u: f32, v: f32| face_point(face, u, v);
                                let sample = |iu: usize, iv: usize| {
                                    let u = iu as f32 / N as f32;
                                    let v = iv as f32 / N as f32;
                                    let c = cube_pt(u, v);
                                    let radial = glam::Vec2::new(c.y, c.z).normalize();
                                    let p = Vec3::new(c.x, radial.x * 0.502, radial.y * 0.502);
                                    let n = Vec3::new(0.0, radial.x, radial.y);
                                    (p, n, glam::Vec2::new(u, v))
                                };
                                for iv in 0..N {
                                    for iu in 0..N {
                                        let p00 = sample(iu, iv);
                                        let p10 = sample(iu + 1, iv);
                                        let p01 = sample(iu, iv + 1);
                                        let p11 = sample(iu + 1, iv + 1);
                                        for (p, n, uv) in [p00, p01, p11, p00, p11, p10] {
                                            positions.push(p);
                                            normals.push(n);
                                            uvs.push(uv);
                                        }
                                    }
                                }
                            }
                            if stands {
                                for uv in &mut uvs {
                                    let at = sp.draw_rot * face_point(face, uv.x, uv.y);
                                    *uv = roblox_editor_render::scene::decal_face_uv(dec.face, at);
                                }
                            }
                        } else {
                            for tri in tris.iter() {
                                let normal = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
                                if is_shape {
                                    if normal[axis] * sign <= 0.01 { continue; }
                                } else {
                                    // A mesh: the face its normal (mesh space)
                                    // points most along (decal_face_of).
                                    let geo = (tri[1] - tri[0]).cross(tri[2] - tri[0])
                                        * Vec3::new(ext.y * ext.z, ext.x * ext.z, ext.x * ext.y);
                                    if roblox_editor_render::scene::decal_face_of(geo) != Some(dec.face) { continue; }
                                }
                                for v in tri {
                                    positions.push(*v + normal * 0.0005);
                                    normals.push(normal);
                                    // A wedge's slope takes its Front or Top image in
                                    // its own frame, the same for both (measured against
                                    // Studio with a Texture on each face of a WedgePart).
                                    let slope = is_shape && normal.y > 0.01 && normal.z < -0.01;
                                    let uv = if slope {
                                        glam::Vec2::new(0.5 - v.x, 0.5 - v.z)
                                    } else {
                                        roblox_editor_render::scene::decal_face_uv(dec.face, *v)
                                    };
                                    uvs.push(uv);
                                }
                            }
                        }
                        renderer.add_mesh(&device, &positions, &normals, &uvs)
                    });
                    let s = sp.decal_size;
                    let (w, h) = match axis {
                        0 => (s.z, s.y),
                        1 => (s.x, s.z),
                        _ => (s.x, s.y),
                    };
                    let uvt = if is_shape {
                        match dec.tiling {
                            // Offsets wrapped into one tile: a negative uvt.w means
                            // mesh-projected UVs to the shader (part_out).
                            Some([su, sv, ou, ov]) => [w / su.max(0.01), h / sv.max(0.01), (ou / su.max(0.01)).rem_euclid(1.0), (ov / sv.max(0.01)).rem_euclid(1.0)],
                            None => PartDraw::NO_UVT,
                        }
                    } else {
                        mesh_texture_uvt(dec.tiling, w, h)
                    };
                    extra.push(PartDraw {
                        custom_mesh: Some(index), texture: Some(decal_texture),
                        tex_mode: TexMode::Decal, color: dec.color,
                        alpha: ((1.0 - dec.transparency) * if dec.base_surface { d.alpha } else { ltm_keep }).clamp(0.0, 1.0),
                        material: 0.0, material_id: 256, mat_layer: -1,
                        surfaces: dec.edge_and_turn(), cast_shadow: false, surface_tint: None, surface_look: 0, surface_finish: 0, uvt: dec.uvt(uvt),
                        emissive: emission, reflectance: 0.0,
                        ..d
                    });
                    continue;
                }
                // Studio builds a Decal / Texture on the face itself
                // (GeometryGenerator::addBlock takes the Decal and places
                // its quad at ±0.5 of the size: no offset) and wins the
                // face's depth test with its decal depth bias (render.rs
                // decal_bias). The plane here is the face of the part's own
                // unit box, drawn with the part's transform and size, so its
                // corners are the face's very vertices at any distance from
                // the origin, and the bias alone keeps it in front.
                let s = sp.decal_size;
                let mut n = Vec3::ZERO;
                n[axis] = sign;
                let (w, h) = match axis {
                    0 => (s.z, s.y),
                    1 => (s.x, s.z),
                    _ => (s.x, s.y),
                };
                let uvt = match dec.tiling {
                    Some([su, sv, ou, ov]) => [
                        w / su.max(0.01),
                        h / sv.max(0.01),
                        // Wrapped into one tile (the image repeats): a negative
                        // uvt.w tells the shader to project mesh UVs instead
                        // (part_out), which squeezed the bow rail's planks.
                        (ou / su.max(0.01)).rem_euclid(1.0),
                        (ov / sv.max(0.01)).rem_euclid(1.0),
                    ],
                    None => PartDraw::NO_UVT,
                };
                // A decal has one surface. A thin closed Block draws the
                // same image on both sides, visibly doubling it at oblique
                // angles because the decal pass does not write depth.
                let key = format!("decal-face|{}", dec.face);
                let index = *clothing_meshes.entry(key).or_insert_with(|| {
                    let points = decal_face_corners(dec.face, n);
                    let ids = DECAL_QUAD;
                    let uv = [glam::Vec2::ZERO, glam::Vec2::X, glam::Vec2::ONE, glam::Vec2::Y];
                    renderer.add_mesh(&device, &ids.map(|i| points[i]), &[n; 6], &ids.map(|i| uv[i]))
                });
                let xf = sp.xf;
                extra.push(PartDraw {
                    xf: Xform {
                        pos: xf.pos + xf.rot * sp.decal_offset,
                        rot: xf.rot,
                    },
                    size: s,
                    color: dec.color,
                    alpha: ((1.0 - dec.transparency) * if dec.base_surface { sp.draw.alpha } else { ltm_keep }).clamp(0.0, 1.0),
                    mesh: roblox_editor_render::render::MeshKind::Block,
                    // Lit as the face under it: SmoothPlastic's smoother
                    // highlight and sky reflection reach the decal too (the
                    // matched-colour disc read 131 against the face's 161
                    // without them, 161 with). Studio builds the decal
                    // material from the part's own flags (InstancedCluster2::
                    // computeFlags takes the part's render material); that
                    // it shades SmoothPlastic's highlight is an estimate.
                    material: if sp.draw.material == 2.0 { 2.0 } else { 0.0 },
                    placeholder: false,
                    reflectance: 0.0,
                    custom_mesh: Some(index),
                    texture: Some(decal_texture),
                    tex_mode: TexMode::Decal,
                    uvt: dec.uvt(uvt),
                    emissive: emission,
                    tex_albedo: 1.0,
                    surfaces: dec.edge_and_turn(),
                    material_id: if sp.draw.material == 2.0 { sp.draw.material_id } else { 256 },
                    mat_layer: -1,
                    surface_tint: None,
                    surface_look: 0, surface_finish: 0,
                    cast_shadow: false,
                    ground: 0,
                });
            }
            drop(sd_decals);
            if let Some((mesh, texture)) = overlay {
                extra.push(layer(mesh, texture, &d));
            }
            // Layered clothing fitted onto this body part (wrap.rs).
            let is_target = self.doc.dom.get_by_ref(r).is_some_and(|i| {
                i.children()
                    .iter()
                    .any(|c| self.doc.class_of(*c).is_some_and(|k| k == "WrapTarget"))
            });
            if is_target {
                let _sw = roblox_editor_core::bench::scope("sd_wrap");
                let model = self
                    .doc
                    .dom
                    .get_by_ref(r)
                    .map(|i| i.parent())
                    .unwrap_or_else(Ref::none);
                let look = fitted(model);
                waiting |= matches!(look, roblox_editor_render::wrap::Lookup::Refitting(_));
                match look {
                    roblox_editor_render::wrap::Lookup::Ready(fit) | roblox_editor_render::wrap::Lookup::Refitting(fit) => {
                        for why in &fit.failed {
                            if self.wrap_warned.insert(why.clone()) {
                                textures.messages.push(format!("Layered clothing couldn't be fitted: {why}"));
                            }
                        }
                        // Each garment skinned to the body parts (wrap.rs), drawn with its main part.
                        for (gi, gm) in fit.garments.iter().enumerate().filter(|(_, g)| g.owner == r) {
                            let Some(palette) = roblox_editor_render::wrap::garment_palette(&self.doc, gm) else { continue };
                            garments_drawn.push(gm.handle);
                            let corners = gm.base.positions.len();
                            let slot_key = gm.handle;
                            let have = roblox_editor_render::skin::slot_of(slot_key, corners);
                            let mesh = if skin_on_cpu {
                                renderer.pose_mesh(&device, &queue, have, &gm.base, &palette, Vec3::ONE, Vec3::ZERO, false)
                            } else {
                                let req = roblox_editor_render::skin_gpu::Request { key: &gm.key, base: &gm.base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO };
                                renderer.skin_mesh(&device, have, &req)
                            };
                            roblox_editor_render::skin::set_slot(slot_key, mesh, corners);
                            recipe.jobs.push(SkinJob {
                                slot: (slot_key, 0),
                                base: gm.base.clone(),
                                key: gm.key.clone(),
                                colors: false,
                                garment: Some((fit.clone(), gi)),
                                mesh,
                            });
                            let (centre, extent) = (gm.base.center, gm.base.extent);
                            let Some(hsp) = scene.get(gm.handle) else {
                                continue;
                            };
                            let mut g = hsp.draw;
                            g.xf = Xform {
                                pos: sp.xf.pos + sp.xf.rot * centre,
                                rot: sp.xf.rot,
                            };
                            g.size = extent;
                            g.custom_mesh = Some(mesh);
                            g.placeholder = false;
                            g.surfaces = 0;
                            g.mat_layer = -1;
                            let g_sa_maps = roblox_editor_render::scene::surface_maps(&self.doc, gm.handle);
                            let g_occlusion = roblox_editor_render::scene::surface_occlusion_map(&self.doc, gm.handle);
                            if let Some(tid) = &hsp.texture_id {
                                let surface = (g_sa_maps.is_some() || g_occlusion.is_some()).then(|| {
                                    let ids = surface_inputs(g_sa_maps.clone(), hsp.emissive.as_ref().map(|(id, _)| id), g_occlusion.clone());
                                    let key = format!("surface|{tid}|{ids:?}");
                                    (ids, key)
                                });
                                let emissive_key = match (&surface, &hsp.emissive) {
                                    (None, Some((mask_id, _))) => Some(format!("emissive|{tid}|{mask_id}")),
                                    _ => None,
                                };
                                if let Some((ids, key)) = surface {
                                    let side = surface_side(draw_cache, textures, renderer, eye.as_ref(), (r, &sp.xf), &key, surface_need::Shown::WHOLE);
                                    if let Some(index) = textures.composite_index(&key) {
                                        g.texture = Some(index);
                                        g.tex_mode = hsp.tex_kind;
                                        if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                    } else if surface_work::is_there(textures, &key, Some(tid), &ids) {
                                        if let Some(composed) = surface_work::there(textures, &key, Some(tid), &ids, side, dir, assets, &mut tex_wait, &mut |c, slot, room| {
                                            renderer.add_screen_surface(&device, &queue, c, slot, room)
                                        }) {
                                            waiting |= composed.pending();
                                            textures.note_lowered(&key, renderer.take_lowered());
                                            if let Some(index) = composed.index() {
                                                g.texture = Some(index);
                                                g.tex_mode = hsp.tex_kind;
                                            }
                                            if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                        }
                                    } else if textures.gather(&key, &std::iter::once(tid.as_str()).chain(ids.iter().flatten().map(String::as_str)).collect::<Vec<_>>(), 1, dir, assets, &mut tex_wait) {
                                        textures.want_pixels(tid);
                                        for id in ids.iter().flatten() { textures.want_pixels(id); }
                                        let base = textures.fetch_pixels(tid, dir, assets);
                                        if base.is_none() && !textures.failed(tid) { tex_wait.push(tid.clone()); }
                                        let mut px: Vec<Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>> = Vec::with_capacity(ids.len());
                                        let mut maps_waiting = false;
                                        for id in &ids {
                                            if let Some(id) = id {
                                                let p = textures.fetch_pixels(id, dir, assets);
                                                if p.is_none() && !textures.failed(id) {
                                                    tex_wait.push(id.clone());
                                                    maps_waiting = true;
                                                }
                                                px.push(p);
                                            } else {
                                                px.push(None);
                                            }
                                        }
                                        if let Some(base) = base {
                                            if !maps_waiting {
                                                let (w, h) = surface_pack_size(&px, renderer.texture_max_dim());
                                                let inputs: Vec<&str> = std::iter::once(tid.as_str()).chain(ids.iter().flatten().map(|i| i.as_str())).collect();
                                                textures.follow_surface(&key, Some(tid.as_str()), &ids);
                                                let composed = textures.composite(
                                                    &key,
                                                    &inputs,
                                                    move || Some(surface_composite(std::sync::Arc::unwrap_or_clone(base), &px, w, h)),
                                                    &mut |c, slot| {
                                                        roblox_editor_render::render::reuse_texture_slot(slot);
                                                        renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height, &c.image.pixels,
                                                            c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                                            c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())))
                                                    },
                                                );
                                                waiting |= composed.pending();
                                                if !composed.pending() { textures.release_pixels(inputs); }
                                                if let Some(index) = composed.index() {
                                                    g.texture = Some(index);
                                                    g.tex_mode = hsp.tex_kind;
                                                }
                                                if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                            }
                                        }
                                    }
                                } else if let (Some(key), Some((mask_id, strength))) = (emissive_key, &hsp.emissive) {
                                    if let Some(index) = textures.composite_index(&key) {
                                        g.texture = Some(index);
                                        g.tex_mode = hsp.tex_kind;
                                        g.emissive = *strength;
                                    } else if textures.gather(&key, &[tid.as_str(), mask_id.as_str()], 2, dir, assets, &mut tex_wait) {
                                        textures.want_pixels(tid);
                                        textures.want_pixels(mask_id);
                                        let base = textures.fetch_pixels(tid, dir, assets);
                                        let mask = textures.fetch_pixels(mask_id, dir, assets);
                                        if base.is_none() && !textures.failed(tid) { tex_wait.push(tid.clone()); }
                                        if mask.is_none() && !textures.failed(mask_id) { tex_wait.push(mask_id.clone()); }
                                        if let (Some(base), Some(mask)) = (base, mask) {
                                            textures.follow_surface(&key, Some(tid.as_str()), &surface_inputs(None, Some(mask_id), None));
                                            let composed = textures.composite(
                                                &key,
                                                &[tid.as_str(), mask_id.as_str()],
                                                move || {
                                                    let mut c = Composite::new(std::sync::Arc::unwrap_or_clone(base));
                                                    c.mask = Some(mask);
                                                    Some(c)
                                                },
                                                &mut |c, slot| {
                                                    roblox_editor_render::render::reuse_texture_slot(slot);
                                                    renderer.add_texture_emissive(
                                                        &device,
                                                        &queue,
                                                        c.image.width,
                                                        c.image.height,
                                                        &c.image.pixels,
                                                        c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                                    )
                                                },
                                            );
                                            waiting |= composed.pending();
                                            if !composed.pending() { textures.release_pixels([tid.as_str(), mask_id.as_str()]); }
                                            if let Some(index) = composed.index() {
                                                g.texture = Some(index);
                                                g.tex_mode = hsp.tex_kind;
                                                g.emissive = *strength;
                                            }
                                        }
                                    }
                                } else {
                                    match textures.image(tid, dir, assets, &mut |img, slot| {
                                        roblox_editor_render::render::reuse_texture_slot(slot);
                                        renderer.add_texture(
                                            &device,
                                            &queue,
                                            img.width,
                                            img.height,
                                            &img.pixels,
                                        )
                                    }) {
                                        Some(t) => {
                                            g.texture = Some(t.index);
                                            g.tex_mode = hsp.tex_kind;
                                        }
                                        None => waiting |= !textures.failed(tid),
                                    }
                                }
                            } else if g_sa_maps.is_some() || hsp.emissive.is_some() || g_occlusion.is_some() {
                                let ids = surface_inputs(g_sa_maps, hsp.emissive.as_ref().map(|(id, _)| id), g_occlusion);
                                let key = format!("surface-only|{ids:?}");
                                let side = surface_side(draw_cache, textures, renderer, eye.as_ref(), (r, &sp.xf), &key, surface_need::Shown::WHOLE);
                                if let Some(index) = textures.composite_index(&key) {
                                    g.texture = Some(index);
                                    g.tex_mode = TexMode::Over;
                                    g.surface_tint = Some([1.0, 1.0, 1.0]);
                                    if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                } else if surface_work::is_there(textures, &key, None, &ids) {
                                    if let Some(composed) = surface_work::there(textures, &key, None, &ids, side, dir, assets, &mut tex_wait, &mut |c, slot, room| {
                                        renderer.add_screen_surface(&device, &queue, c, slot, room)
                                    }) {
                                        waiting |= composed.pending();
                                        textures.note_lowered(&key, renderer.take_lowered());
                                        if let Some(index) = composed.index() {
                                            g.texture = Some(index);
                                            g.tex_mode = TexMode::Over;
                                            g.surface_tint = Some([1.0, 1.0, 1.0]);
                                        }
                                        if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                    }
                                } else if textures.gather(&key, &ids.iter().flatten().map(String::as_str).collect::<Vec<_>>(), 0, dir, assets, &mut tex_wait) {
                                    for id in ids.iter().flatten() { textures.want_pixels(id); }
                                    let mut px: Vec<Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>> = Vec::with_capacity(ids.len());
                                    let mut maps_waiting = false;
                                    for id in &ids {
                                        if let Some(id) = id {
                                            let p = textures.fetch_pixels(id, dir, assets);
                                            if p.is_none() && !textures.failed(id) {
                                                tex_wait.push(id.clone());
                                                maps_waiting = true;
                                            }
                                            px.push(p);
                                        } else {
                                            px.push(None);
                                        }
                                    }
                                    if !maps_waiting && px.iter().any(Option::is_some) {
                                        let (w, h) = surface_pack_size(&px, renderer.texture_max_dim());
                                        let blank = roblox_editor_core::texture::Rgba { width: 1, height: 1, pixels: vec![0, 0, 0, 0] };
                                        let inputs: Vec<&str> = ids.iter().flatten().map(|i| i.as_str()).collect();
                                        textures.follow_surface(&key, None, &ids);
                                        let composed = textures.composite(
                                            &key,
                                            &inputs,
                                            move || Some(surface_composite(blank, &px, w, h)),
                                            &mut |c, slot| {
                                                roblox_editor_render::render::reuse_texture_slot(slot);
                                                renderer.add_texture_surface(&device, &queue, c.image.width, c.image.height, &c.image.pixels,
                                                    c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice())),
                                                    c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice())))
                                            },
                                        );
                                        waiting |= composed.pending();
                                        if !composed.pending() { textures.release_pixels(inputs); }
                                        if let Some(index) = composed.index() {
                                            g.texture = Some(index);
                                            g.tex_mode = TexMode::Over;
                                            g.surface_tint = Some([1.0, 1.0, 1.0]);
                                        }
                                        if let Some((_, strength)) = &hsp.emissive { g.emissive = *strength; }
                                    }
                                }
                            }
                            extra.push(g);
                        }
                    }
                    roblox_editor_render::wrap::Lookup::Pending => waiting = true,
                    roblox_editor_render::wrap::Lookup::None => {}
                }
            }
            if let (Some(Some(m)), Some(variant)) = (&variant_maps, sp.variant_pack) {
                d.mat_layer = renderer.material_layer(&device, &queue, m);
                // The variant's ColorMap × Color (the table albedo is not applied).
                let fb = roblox_editor_render::matpack::fallback_albedo(d.material_id, use2022);
                for c in 0..3 {
                    if fb[c] > 0.0 {
                        d.color[c] /= fb[c];
                        color_mul[c] /= fb[c];
                    }
                }
                d.tex_albedo = 1.0;
                // Studio: a variant's uv scale is 1 / StudsPerTile on
                // every shape; render.rs leaves its uvOffset at zero.
                let k = 1.0 / variant.studs.max(0.01);
                let union_projection = self.doc.class_of(sp.r).is_some_and(|c|
                    matches!(c.as_str(), "UnionOperation" | "IntersectOperation" | "NegateOperation" | "PartOperation"));
                let meshpart_projection = d.custom_mesh.is_some() && self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart");
                let union_authored = union_projection && mesh_uvs && match self.doc.prop(sp.r, "InitialSize") {
                    Some(rbx_dom_weak::types::Variant::Vector3(v)) =>
                        d.size == glam::Vec3::new(v.x, v.y, v.z),
                    _ => false,
                };
                d.uvt = [k, k, 0.0, if union_authored { -3.0 } else if meshpart_projection { -2.0 } else if union_projection { -1.0 } else { 0.0 }];
                d.emissive = variant.emission;
                let pattern = if variant.organic { [0.025, 1.0, 0.0, 0.0] } else { [0.0; 4] };
                renderer.set_material_params(&queue, d.mat_layer, [[-1.0, 0.0, 0.0, 1.0], pattern]);
            }
            // Material texture packs (matpack.rs) on untextured parts.
            let sd_matpack = roblox_editor_core::bench::scope("sd_matpack");
            if d.texture.is_none() && !d.placeholder && !sp.variant && uses_part_pack(d.material, d.material_id) {
                if let Some(e) = roblox_editor_render::matpack::entry(d.material_id, use2022) {
                    if e.pack == 0 && e.detail != 0 {
                        // Detail-only materials (e.g. Plastic's micro-grain normal map):
                        // load the detail normal pack directly as a shader_type=0 layer,
                        // falling back to local plastic/normaldetail.dds when offline.
                        let (lookup, c_use2022) = match roblox_editor_render::matpack::pack_maps(e.detail, e.color) {
                            roblox_editor_render::matpack::Lookup::Unavailable(_)
                                if e.detail != roblox_editor_render::matpack::PLASTIC_LOCAL_DETAIL_PACK =>
                            {
                                (
                                    roblox_editor_render::matpack::pack_maps(
                                        roblox_editor_render::matpack::PLASTIC_LOCAL_DETAIL_PACK,
                                        e.color,
                                    ),
                                    false,
                                )
                            }
                            other => (other, use2022),
                        };
                        match lookup {
                            roblox_editor_render::matpack::Lookup::Ready(m)
                                if renderer.material_layer(&device, &queue, &m) < 0 =>
                            {
                                waiting = true;
                            }
                            roblox_editor_render::matpack::Lookup::Ready(m) => {
                                d.mat_layer = renderer.material_layer(&device, &queue, &m);
                                let c = roblox_editor_render::matpack::consts(d.material_id, c_use2022);
                                let union_projection = self.doc.class_of(sp.r).is_some_and(|c| {
                                    matches!(
                                        c.as_str(),
                                        "UnionOperation" | "IntersectOperation" | "NegateOperation" | "PartOperation"
                                    )
                                });
                                let meshpart_projection =
                                    d.custom_mesh.is_some() && self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart");
                                let union_authored = union_projection
                                    && mesh_uvs
                                    && match self.doc.prop(sp.r, "InitialSize") {
                                        Some(rbx_dom_weak::types::Variant::Vector3(v)) => {
                                            d.size == glam::Vec3::new(v.x, v.y, v.z)
                                        }
                                        _ => false,
                                    };
                                let stud_projection = union_projection || meshpart_projection;
                                let k = if d.custom_mesh.is_some() && !stud_projection {
                                    m.tiling
                                } else {
                                    m.tiling / c[5]
                                };
                                d.uvt = [
                                    k,
                                    k,
                                    0.0,
                                    if union_authored {
                                        -3.0
                                    } else if meshpart_projection {
                                        -2.0
                                    } else if union_projection {
                                        -1.0
                                    } else {
                                        0.0
                                    },
                                ];
                                renderer.set_material_params(
                                    &queue,
                                    d.mat_layer,
                                    [[-1.0, c[1], c[2], c[0]], [c[3], c[4], 0.0, 0.0]],
                                );
                            }
                            roblox_editor_render::matpack::Lookup::Pending => waiting = true,
                            roblox_editor_render::matpack::Lookup::Unavailable(_) => {}
                        }
                    } else {
                    match roblox_editor_render::matpack::maps(e) {
                        // (a pack whose maps were released comes back like a loading one)
                        roblox_editor_render::matpack::Lookup::Ready(m) if renderer.material_layer(&device, &queue, &m) < 0 => waiting = true,
                        roblox_editor_render::matpack::Lookup::Ready(m) => {
                            d.mat_layer = renderer.material_layer(&device, &queue, &m);
                            // The maps carry the material's colour now.
                            let fb = roblox_editor_render::matpack::fallback_albedo(d.material_id, use2022);
                            for c in 0..3 {
                                if fb[c] > 0.0 {
                                    d.color[c] /= fb[c];
                                    color_mul[c] /= fb[c];
                                }
                            }
                            d.tex_albedo = 1.0;
                            // Box faces: one repeat per the material's studs
                            // per tile (Studio's uvScale). Untextured MeshParts use studs too.
                            let c = roblox_editor_render::matpack::consts(d.material_id, use2022);
                            let union_projection = self.doc.class_of(sp.r).is_some_and(|c|
                                matches!(c.as_str(), "UnionOperation" | "IntersectOperation" | "NegateOperation" | "PartOperation"));
                            let meshpart_projection = d.custom_mesh.is_some() && self.doc.class_of(sp.r).is_some_and(|c| c == "MeshPart");
                            // Studio only regenerates CSG UVs when Size
                            // differs from InitialSize; unchanged unions retain authored UVs.
                            // A union with no UVs (every SolidMesh: its UV array is
                            // empty) has none to keep and takes the plane projection
                            // at any Size, as Studio draws it: a test place's Graveyard Slate
                            // rock and Ground cliff unions show their material maps in
                            // Studio 0.747 (agent Vinegar, 2026-11-15) and drew one
                            // flat texel here.
                            let union_authored = union_projection && mesh_uvs && match self.doc.prop(sp.r, "InitialSize") {
                                Some(rbx_dom_weak::types::Variant::Vector3(v)) =>
                                    d.size == glam::Vec3::new(v.x, v.y, v.z),
                                _ => false,
                            };
                            let stud_projection = union_projection || meshpart_projection;
                            let k = if d.custom_mesh.is_some() && !stud_projection {
                                m.tiling
                            } else {
                                m.tiling / c[5]
                            };
                            // Negative w selects shared mesh stud-space projection in the vertex shader.
                            d.uvt = [k, k, 0.0, if union_authored { -3.0 } else if meshpart_projection { -2.0 } else if union_projection { -1.0 } else { 0.0 }];
                            if meshpart_projection && std::env::var_os("ROBLOX_EDITOR_MESH_DENSITY_TRACE").is_some() {
                                static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
                                if SEEN.get_or_init(Default::default).lock().unwrap().insert(format!("{:?}", sp.r)) {
                                    eprintln!("MESHPART_DENSITY {:?} drawn_extent={:?} MeshSize={:?} InitialSize={:?} uv=stud-projection repeats_per_stud={} map_width={} texels_per_stud={}", sp.r, d.size, self.doc.prop(sp.r,"MeshSize"), self.doc.prop(sp.r,"InitialSize"), k, roblox_editor_render::matpack::layer_size(), k * roblox_editor_render::matpack::layer_size() as f32);
                                }
                            }
                            if union_projection && std::env::var_os("ROBLOX_EDITOR_UNION_DENSITY_TRACE").is_some() {
                                static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
                                let key = format!("{:?}:{:?}", sp.r, d.size);
                                if SEEN.get_or_init(Default::default).lock().unwrap().insert(key) {
                                    eprintln!("UNION_UV {:?} Size={:?} actual_uvt={:?} pack_tiling={} studs_per_tile={}", sp.r, d.size, d.uvt, m.tiling, c[5]);
                                }
                            }
                            // The detail normal pack, drawn once it's loaded.
                            let mut detail = -1.0;
                            if e.detail != 0 && c[1] * c[2] != 0.0 {
                                match roblox_editor_render::matpack::pack_maps(e.detail, 0xffff_ffff) {
                                    roblox_editor_render::matpack::Lookup::Ready(dm) => {
                                        detail = renderer.material_layer(&device, &queue, &dm) as f32;
                                        waiting |= detail < 0.0;
                                    }
                                    roblox_editor_render::matpack::Lookup::Pending => waiting = true,
                                    roblox_editor_render::matpack::Lookup::Unavailable(_) => {}
                                }
                            }
                            renderer.set_material_params(
                                &queue,
                                d.mat_layer,
                                [[detail, c[1], c[2], c[0]], [c[3], c[4], 0.0, 0.0]],
                            );
                        }
                        roblox_editor_render::matpack::Lookup::Pending => waiting = true,
                        roblox_editor_render::matpack::Lookup::Unavailable(_) => {}
                    }
                    }
                }
            }
            drop(sd_matpack);
            let flags = [
                (sp.mesh_asset.is_some() && d.custom_mesh.is_some()) as u32,
                matches!(
                    d.tex_mode,
                    TexMode::Over | TexMode::Opaque | TexMode::OpaqueTinted | TexMode::Cutout | TexMode::TintMask | TexMode::Solid
                ) as u32,
                extra.len() as u32,
                (sp.clothing.is_some() && d.texture.is_some()) as u32,
            ];
            waiting |= hsr_wait;
            // (kept empty too: a part whose drawing follows a mover but has
            // no skinned copy of its own, such as a body part a garment is
            // fitted over and drawn by another, has nothing to pose again;
            // without a record it was resolved again in full every frame its
            // body moved: ~8 such parts a frame with a few dozen layered
            // avatars about, 0.2–0.35 ms)
            // The isolated renderer can receive bytes after a local miss was
            // marked final. Subscribe only failed parts to the matching host
            // delivery, independently of ordinary in-flight GPU work.
            if self.preview_quality.is_some() {
                let mesh = sp.mesh_asset.as_ref()
                    .filter(|_| d.custom_mesh.is_none() && mesh_wait.is_none())
                    .map(|m| m.id.as_str());
                // Every image this part shows, its layered garments' too: the
                // body part that draws a garment is redone for its maps.
                let mut maps: Vec<String> = Vec::new();
                if let Some((_, shirt, pants)) = &sp.clothing {
                    maps.extend(shirt.iter().chain(pants).cloned());
                }
                for part in std::iter::once(r).chain(garments_drawn) {
                    let Some(shown) = scene.get(part) else { continue };
                    maps.extend(shown.texture_id.iter().cloned());
                    maps.extend(shown.decals.iter().map(|decal| decal.id.clone()));
                    let surface = roblox_editor_render::scene::surface_maps(&self.doc, part);
                    let occlusion = roblox_editor_render::scene::surface_occlusion_map(&self.doc, part);
                    maps.extend(surface_inputs(surface, shown.emissive.as_ref().map(|(id, _)| id), occlusion).into_iter().flatten());
                }
                maps.retain(|id| textures.failed(id));
                maps.extend(held_files.iter().cloned());
                let named: Vec<String> = maps.iter().filter_map(|id| assets.picture_of(id)).collect();
                maps.extend(named);
                draw_cache.track_preview_misses(r, mesh.into_iter().chain(maps.iter().map(String::as_str)));
                if held_files.is_empty() {
                    draw_cache.held_parts.remove(&r);
                } else {
                    draw_cache.held_parts.insert(r);
                }
            }
            // The opening view has no scripts. Keep the regular material
            // and source geometry until a complete wet mesh is resident.
            if preview_water && d.custom_mesh.is_some() && d.alpha > 0.0 && !sp.skinned
                && sp.clothing.is_none() && sp.package.is_none() && mesh_wait.is_none()
            {
                let opening = &mut self.preview_assets.opening;
                if let Some(cover) = opening.cover(r) {
                    if let Some(mesh) = meshes.get_colored(&cover.id, true, dir, assets,
                        &mut |p| renderer.add_mesh_prepared(&device, p))
                    {
                        let size = sp.size * (mesh.extent / cover.initial);
                        if size.is_finite() {
                            opening.remember(r, d, &extra);
                            d.size = size;
                            d.custom_mesh = Some(mesh.index);
                            d.use_wet_coverage();
                        }
                    } else if meshes.state(&cover.id).is_none() {
                        mesh_wait = Some(cover.id.clone());
                    }
                }
            }
            draw_cache.skin.insert(r, recipe);
            draw_cache.set(r, sp.xf, flags, waiting || !tex_wait.is_empty() || mesh_wait.is_some());
            let ids_only = !waiting && (!tex_wait.is_empty() || mesh_wait.is_some());
            if ids_only {
                draw_cache.wait_ids.insert(r, WaitIds { textures: tex_wait, mesh: mesh_wait });
            } else {
                draw_cache.wait_ids.remove(&r);
            }
            if extra.is_empty() && !waiting && !ids_only && sp.clothing.is_none() {
                draw_cache.style.insert(r, (color_mul, alpha_forced));
            } else {
                draw_cache.style.remove(&r);
            }
            let _si = roblox_editor_core::bench::scope("sd_set_item");
            let mut all = Vec::with_capacity(1 + extra.len());
            all.push(d);
            all.extend(extra);
            renderer.set_item(r, all);
        }
        let put_off: Vec<Ref> = queued.rest().map(|turn| draw_cache.put_off(turn)).collect();
        draw_cache.follow(&put_off, scene, renderer);
        for r in refresh_skin_deps {
            scene.refresh_skin_deps(&self.doc, r);
        }
        redo("count: sd_deferred", draw_cache.deferred_set.len());
        self.draw_stats = self.draw_cache.totals();
        let msgs: Vec<String> = std::mem::take(&mut self.meshes.messages)
            .into_iter()
            .chain(std::mem::take(&mut self.textures.messages))
            .collect();
        for msg in msgs {
            self.warn(msg);
        }
    }

    /// Updates Workspace.Terrain's voxels (SmoothGrid) and queues solid & water
    /// chunks for camera-nearest, memory-bounded streaming in `sync_terrain_stream`.
    fn sync_terrain(&mut self) {
        let terrain = self
            .doc
            .workspace()
            .and_then(|ws| self.doc.find_child(ws, "Terrain"));
        let grid_sig = roblox_editor_core::terrain::Voxels::smooth_grid_bytes(&self.doc.dom)
            .and_then(Result::ok)
            .map(|bytes| {
                let mut h: u64 = 0xcbf29ce484222325;
                for &byte in bytes {
                    h ^= byte as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                (bytes.len(), h)
            });
        // A Terrain Editor stroke hands its voxels and touched chunks over
        // (no decode, no full compare).
        let brushed = self.terrain_brushed.take();
        // Fast path across Edit ↔ Play document switches (and full scene rebuilds)
        // when Terrain.SmoothGrid is byte-for-byte identical to what is already
        // decoded & streamed on GPU: skip decoding voxels and skip re-meshing!
        let reused_same_grid = brushed.is_none()
            && terrain.is_some()
            && self.terrain_drawn.is_some()
            && grid_sig.is_some()
            && self.terrain_grid_sig == grid_sig;
        if reused_same_grid {
            let prev = self.terrain_drawn.take().unwrap();
            let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) else {
                self.terrain_drawn = Some(prev);
                return;
            };
            let terrain_ref = terrain.unwrap();
            let voxels = prev.2;
            let num = |name: &str, d: f32| match self.doc.prop(terrain_ref, name) {
                Some(Variant::Float32(f)) => f,
                Some(Variant::Float64(f)) => f as f32,
                _ => d,
            };
            let water_rgb = match self.doc.prop(terrain_ref, "WaterColor") {
                Some(Variant::Color3(c)) => [c.r, c.g, c.b].map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8),
                Some(Variant::Color3uint8(c)) => [c.r, c.g, c.b],
                _ => mech::WATER_COLOR_DEFAULT,
            };
            let transparency = num("WaterTransparency", mech::WATER_TRANSPARENCY_DEFAULT).clamp(0.0, 1.0);
            let reflectance = num("WaterReflectance", mech::WATER_REFLECTANCE_DEFAULT).clamp(0.0, 1.0);
            self.water_waves.wave_size = num("WaterWaveSize", mech::WATER_WAVE_SIZE_DEFAULT).max(0.0);
            self.water_waves.wave_speed = num("WaterWaveSpeed", mech::WATER_WAVE_SPEED_DEFAULT).max(0.0);
            self.water_waves.transparency = transparency;
            if self.terrain_water_look != Some((water_rgb, transparency, reflectance)) {
                renderer.set_terrain_water_look(&rs.queue, water_rgb, transparency, reflectance);
                self.terrain_water_look = Some((water_rgb, transparency, reflectance));
            }
            self.terrain_drawn = Some((self.doc.id, terrain_ref, voxels));
            return;
        }
        if self.renderer.is_none() || self.render_state.is_none() {
            if let Some(brushed) = brushed {
                self.terrain_brushed = Some(brushed);
            }
            return;
        }
        // A shared grid's stand-in (roblox_editor_core::terrain_store): the drawn
        // copy takes only the chunks that changed since it last looked, and
        // only their meshes are built again.
        let shared = brushed
            .is_none()
            .then(|| roblox_editor_core::terrain::Voxels::smooth_grid_bytes(&self.doc.dom))
            .flatten()
            .and_then(Result::ok)
            .and_then(roblox_editor_core::terrain_store::resolve)
            .and_then(Result::ok);
        let mut followed = None;
        if let (Some(shared), Some((id, r, drawn)), Some((held, synced))) =
            (&shared, self.terrain_drawn.as_mut(), self.terrain_shared.as_mut())
        {
            if *id == self.doc.id && Some(*r) == terrain && held.id() == shared.id() {
                let _p = roblox_editor_core::bench::scope("terrain_chunks");
                let update = shared.update(drawn, synced);
                followed = Some((std::mem::replace(drawn, roblox_editor_core::terrain::Voxels::empty()), update));
            }
        }
        let (voxels, brushed, followed) = match (followed, brushed) {
            (Some((v, update)), _) => (Some(v), None, Some(update)),
            (None, Some((v, dirty, water))) => {
                self.terrain_shared = None;
                (Some(v), Some((dirty, water)), None)
            }
            (None, None) => match &shared {
                Some(shared) => {
                    let (v, rev) = shared.snapshot();
                    self.terrain_shared = Some((shared.clone(), rev));
                    (Some(v), None, None)
                }
                None => {
                    self.terrain_shared = None;
                    match roblox_editor_core::terrain::Voxels::from_dom(&self.doc.dom) {
                        Some(Ok(v)) => (Some(v), None, None),
                        Some(Err(e)) => {
                            self.warn(format!("Terrain couldn't be read: {e}"));
                            return;
                        }
                        // A Terrain that was never drawn on has no SmoothGrid yet
                        // (every new place): it is empty terrain, which the Terrain
                        // Editor's brushes draw into. Without it they did nothing.
                        None if terrain.is_some() => (Some(roblox_editor_core::terrain::Voxels::empty()), None, None),
                        None => (None, None, None),
                    }
                }
            },
        };
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref())
        else {
            return;
        };
        let device = rs.device.clone();
        let queue = rs.queue.clone();
        let (Some(terrain), Some(voxels)) = (terrain, voxels) else {
            renderer.clear_terrain();
            // (no terrain, no distant terrain: its levels go with the rest)
            self.terrain_lod = Default::default();
            self.terrain_lod_meshes.clear();
            if let Some((_, old, _)) = self.terrain_drawn.take() {
                renderer.remove_item(old);
            }
            self.terrain_grass_chunks.clear();
            self.terrain_grass_built.clear();
            self.terrain_grid_sig = None;
            self.terrain_water_look = None;
            self.terrain_tris = 0;
            return;
        };
        self.terrain_grid_sig = grid_sig;
        let _p = roblox_editor_core::bench::scope("terrain_remesh");
        let use2022 = scene::use_2022_materials(&self.doc);
        roblox_editor_core::terrain::set_use2022(use2022);
        let prev = self.terrain_drawn.take();
        let same = prev
            .as_ref()
            .is_some_and(|(id, r, _)| *id == self.doc.id && *r == terrain);
        let old = prev.map(|(_, _, v)| v);

        // Water appearance (WaterColor, WaterTransparency, WaterReflectance) updates
        // a single shared 144-byte instance buffer without remeshing any water chunk.
        let num = |name: &str, d: f32| match self.doc.prop(terrain, name) {
            Some(Variant::Float32(f)) => f,
            Some(Variant::Float64(f)) => f as f32,
            _ => d,
        };
        let water_rgb = match self.doc.prop(terrain, "WaterColor") {
            Some(Variant::Color3(c)) => [c.r, c.g, c.b].map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8),
            Some(Variant::Color3uint8(c)) => [c.r, c.g, c.b],
            _ => mech::WATER_COLOR_DEFAULT,
        };
        let transparency = num("WaterTransparency", mech::WATER_TRANSPARENCY_DEFAULT).clamp(0.0, 1.0);
        let reflectance = num("WaterReflectance", mech::WATER_REFLECTANCE_DEFAULT).clamp(0.0, 1.0);
        self.water_waves.wave_size = num("WaterWaveSize", mech::WATER_WAVE_SIZE_DEFAULT).max(0.0);
        self.water_waves.wave_speed = num("WaterWaveSpeed", mech::WATER_WAVE_SPEED_DEFAULT).max(0.0);
        self.water_waves.transparency = transparency;
        renderer.set_terrain_water_look(&queue, water_rgb, transparency, reflectance);
        self.terrain_water_look = Some((water_rgb, transparency, reflectance));

        // The chunks whose solid and water surfaces to mesh again: those a
        // shared grid listed, a brush stroke's, or a comparison with what was
        // drawn; None to mesh it all.
        use roblox_editor_core::terrain_store::Update;
        // (a shared grid's chunks changed with no one waiting on them: those
        // still drawn are meshed again at the streaming rate, nearest first)
        let streamed = matches!(followed, Some(Update::Chunks(_)));
        let dirty = match (followed, &brushed, old.as_ref()) {
            (Some(Update::Same), ..) => Some((Vec::new(), Vec::new())),
            (Some(Update::Chunks(c)), ..) => Some((c.solid, c.water)),
            (Some(Update::Whole), ..) => None,
            (None, Some((dirty, _water)), _) => Some((dirty.clone(), dirty.clone())),
            (None, None, Some(old_v)) if same => Some((
                roblox_editor_core::terrain::dirty_solid_chunks(old_v, &voxels),
                roblox_editor_core::terrain::dirty_water_chunks(old_v, &voxels),
            )),
            _ => None,
        };
        let any_dirty = match dirty {
            Some((dirty_s, dirty_w)) => {
                let solid = &mut renderer.terrain_stream.solid;
                let has_solid = |k| voxels.has_solid_near(k);
                let cleared = if streamed { solid.apply_stale(&dirty_s, has_solid) } else { solid.apply_dirty(&dirty_s, has_solid) };
                for k in cleared {
                    renderer.set_terrain_chunk(&device, k, &[]);
                    self.terrain_grass_chunks.remove(&k);
                    if self.terrain_grass_built.remove(&k) {
                        renderer.set_terrain_grass(&device, k, &[]);
                    }
                }
                let water = &mut renderer.terrain_stream.water;
                let has_water = |k| voxels.has_water_near(k);
                let cleared = if streamed { water.apply_stale(&dirty_w, has_water) } else { water.apply_dirty(&dirty_w, has_water) };
                for k in cleared {
                    renderer.set_terrain_water_chunk(&device, k, None);
                }
                !dirty_s.is_empty() || !dirty_w.is_empty()
            }
            None => {
                let solid_cands = voxels.solid_surface_chunks();
                let water_cands = voxels.water_surface_chunks();
                for k in renderer.terrain_stream.solid.reset_all(solid_cands) {
                    renderer.set_terrain_chunk(&device, k, &[]);
                    self.terrain_grass_chunks.remove(&k);
                    if self.terrain_grass_built.remove(&k) {
                        renderer.set_terrain_grass(&device, k, &[]);
                    }
                }
                for k in renderer.terrain_stream.water.reset_all(water_cands) {
                    renderer.set_terrain_water_chunk(&device, k, None);
                }
                true
            }
        };
        self.terrain_present = roblox_editor_core::terrain::materials_present(&voxels);
        self.terrain_params_dirty = true;
        if !same && voxels.count() > 0 {
            self.info(format!(
                "Terrain: {} voxels, {} chunks",
                voxels.count(),
                voxels.chunk_count(),
            ));
        }
        if !same || any_dirty {
            self.lighting.lightgrid_dirty = true;
            self.lighting.lightgrid_terrain = None;
            // Streamed terrain belongs to the shared world. Drop each
            // camera's cached voxel plane when that world changes.
            if let Some(play) = &mut self.play {
                for win in &mut play.client_windows {
                    win.lighting.lightgrid_dirty = true;
                    win.lighting.lightgrid_terrain = None;
                }
            }
        }
        self.terrain_drawn = Some((self.doc.id, terrain, voxels));
    }

    /// Streams solid terrain and water chunks nearest to the camera within
    /// bounded chunk & GPU memory budgets, evicting distant chunks as the camera
    /// moves. Returns `true` while more budgeted chunks remain for future frames.
    fn sync_terrain_stream(&mut self) -> bool {
        let Some((_, _, voxels)) = self.terrain_drawn.as_ref() else {
            return false;
        };
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref())
        else {
            return false;
        };
        let device = rs.device.clone();
        let cam = self.cam.pos;
        let sync_all = self.fixed_dt.is_some();
        let use2022 = scene::use_2022_materials(&self.doc);
        roblox_editor_core::terrain::set_use2022(use2022);
        let cube = |m: u8| roblox_editor_core::terrain_mat::material(m, use2022).is_some_and(|t| t.cube);

        let mut solid_more = false;
        for _ in 0..if sync_all { 64 } else { 1 } {
            let plan = renderer.terrain_stream.solid.plan_step(cam, sync_all);
            for k in plan.evict {
                renderer.set_terrain_chunk(&device, k, &[]);
                self.terrain_grass_chunks.remove(&k);
                if self.terrain_grass_built.remove(&k) {
                    renderer.set_terrain_grass(&device, k, &[]);
                }
            }
            if !plan.build.is_empty() {
                let _p = roblox_editor_core::bench::scope("terrain_stream_solid");
                let batch_size = if cfg!(target_arch = "wasm32") { 1 } else { 64 };
                for batch in plan.build.chunks(batch_size) {
                    let made = roblox_editor_core::terrain::chunk_triangles_many(voxels, batch, &cube);
                    for (key, verts) in batch.iter().zip(made) {
                        if roblox_editor_core::terrain::chunk_has_grass_top(&verts) {
                            self.terrain_grass_chunks.insert(*key);
                        } else {
                            self.terrain_grass_chunks.remove(key);
                        }
                        if self.terrain_grass_built.remove(key) {
                            renderer.set_terrain_grass(&device, *key, &[]);
                        }
                        let bytes = renderer.set_terrain_chunk_counted(&device, *key, &verts);
                        for ev in renderer.terrain_stream.solid.record_upload(cam, *key, bytes) {
                            renderer.set_terrain_chunk(&device, ev, &[]);
                            self.terrain_grass_chunks.remove(&ev);
                            if self.terrain_grass_built.remove(&ev) {
                                renderer.set_terrain_grass(&device, ev, &[]);
                            }
                        }
                    }
                }
            }
            solid_more = plan.has_more || renderer.terrain_stream.solid.has_pending();
            if !sync_all || !solid_more {
                break;
            }
        }

        let mut water_more = false;
        for _ in 0..if sync_all { 64 } else { 1 } {
            let plan = renderer.terrain_stream.water.plan_step(cam, sync_all);
            for k in plan.evict {
                renderer.set_terrain_water_chunk(&device, k, None);
            }
            if !plan.build.is_empty() {
                let _p = roblox_editor_core::bench::scope("terrain_stream_water");
                let batch_size = if cfg!(target_arch = "wasm32") { 1 } else { 32 };
                for batch in plan.build.chunks(batch_size) {
                    let made = roblox_editor_core::terrain::chunk_water_meshes_many(voxels, batch);
                    for (key, mesh) in batch.iter().zip(made) {
                        let bytes = renderer.set_terrain_water_chunk(&device, *key, mesh.as_ref());
                        for ev in renderer.terrain_stream.water.record_upload(cam, *key, bytes) {
                            renderer.set_terrain_water_chunk(&device, ev, None);
                        }
                    }
                }
            }
            water_more = plan.has_more || renderer.terrain_stream.water.has_pending();
            if !sync_all || !water_more {
                break;
            }
        }

        self.terrain_tris = renderer.terrain_triangles();
        solid_more || water_more
    }

    /// Terrain.Decoration grass on the Grass-topped chunks near the camera:
    /// nearest chunks built with a per-frame budget interactively (all chunks
    /// synchronously in deterministic fixed-dt / capture mode), far ones dropped.
    /// Returns `true` if more pending chunks remain for the next frame.
    fn sync_terrain_grass(&mut self) -> bool {
        let Some((_, terrain, voxels)) = self.terrain_drawn.as_ref() else {
            return false;
        };
        let terrain = *terrain;
        let detail = self.quality_profile().map_or_else(
            || roblox_editor_core::roblox_editor_settings::performance_choice("grass"),
            |profile| profile.grass(),
        );
        let radius_scale = if detail == 1 { 0.5 } else { 1.0 };
        let on = detail != 2 && matches!(self.doc.prop(terrain, "Decoration"), Some(Variant::Bool(true)));
        let length = match self.doc.prop(terrain, "GrassLength") {
            Some(Variant::Float32(f)) => f,
            _ => mech::GRASS_LENGTH_DEFAULT,
        };
        // Explicit generation-job diagnostics, matching the native injected
        // job boundary. These do not imply a public Terrain property route.
        let length = std::env::var("ROBLOX_EDITOR_GRASS_JOB_LENGTH").ok()
            .and_then(|s| s.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(length);
        let density = std::env::var("ROBLOX_EDITOR_GRASS_JOB_DENSITY").ok()
            .and_then(|s| s.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0);
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref())
        else {
            return false;
        };
        let device = rs.device.clone();
        let density = density * radius_scale;
        if !on || density != self.terrain_grass_density || length.to_bits() != self.terrain_grass_length.to_bits() {
            for k in self.terrain_grass_built.drain() {
                renderer.set_terrain_grass(&device, k, &[]);
            }
            self.terrain_grass_density = density;
            self.terrain_grass_length = length;
            if !on {
                return false;
            }
        }
        let chunk = roblox_editor_core::terrain::VOXEL * 32.0;
        let dist_to = |k: &[i32; 3]| {
            let lo = Vec3::new(k[0] as f32, k[1] as f32, k[2] as f32) * chunk;
            (self.cam.pos - self.cam.pos.clamp(lo, lo + Vec3::splat(chunk))).length()
        };
        let far: Vec<[i32; 3]> = self
            .terrain_grass_built
            .iter()
            .filter(|k| dist_to(k) > mech::GRASS_EVICTION_RADIUS * radius_scale)
            .copied()
            .collect();
        for k in far {
            self.terrain_grass_built.remove(&k);
            renderer.set_terrain_grass(&device, k, &[]);
        }
        let max_r = mech::GRASS_RADIUS * radius_scale;
        let mut pending: Vec<(f32, [i32; 3])> = self
            .terrain_grass_chunks
            .iter()
            .filter_map(|k| {
                if self.terrain_grass_built.contains(k) {
                    return None;
                }
                let d = dist_to(k);
                (d <= max_r).then_some((d, *k))
            })
            .collect();
        if pending.is_empty() {
            return false;
        }
        // Build nearest chunks first so foreground grass appears immediately.
        pending.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let sync_all = self.fixed_dt.is_some() || std::env::var_os("ROBLOX_EDITOR_GRASS_SYNC").is_some();
        let budget = if sync_all { pending.len() } else { 2 };
        let remaining = pending.len() > budget;
        // (made on several threads: one chunk takes ~18 ms on one core)
        let keys: Vec<[i32; 3]> = pending.into_iter().take(budget).map(|(_, k)| k).collect();
        let made = roblox_editor_core::terrain::grass_geometry_many(voxels, &keys, length, density);
        for (k, blades) in keys.into_iter().zip(made) {
            renderer.set_terrain_grass_geometry(&device, k, blades);
            self.terrain_grass_built.insert(k);
        }
        remaining
    }

    /// The terrain shader's per-material parameters (textures, tiling,
    /// blending, MaterialColors recolour): rebuilt after a terrain change and
    /// while texture packs are still arriving.
    fn sync_terrain_params(&mut self) {
        let from = (self.doc.id, self.doc.materials_revision, roblox_editor_render::matpack::generation());
        let generation = match self.terrain_palette {
            Some((of, generation)) if of == from => generation,
            _ => roblox_editor_core::terrain_mat::palette_generation(&self.doc, from.2),
        };
        debug_assert_eq!(generation, roblox_editor_core::terrain_mat::palette_generation(&self.doc, from.2));
        self.terrain_palette = Some((from, generation));
        if !self.terrain_params_dirty && generation == self.terrain_params_gen {
            return;
        }
        let Some((_, terrain, _)) = self.terrain_drawn.as_ref() else {
            return;
        };
        let terrain = *terrain;
        let colors = self
            .doc
            .prop(terrain, "MaterialColors")
            .as_ref()
            .and_then(roblox_editor_core::terrain_mat::material_colors_bytes);
        let use2022 = scene::use_2022_materials(&self.doc);
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref())
        else {
            return;
        };
        let (device, queue) = (rs.device.clone(), rs.queue.clone());
        let mut params = vec![[0.0f32; 4]; roblox_editor_render::render::TERRAIN_PALETTE * 4];
        let mut waiting = false;
        for m in 0..roblox_editor_core::terrain::MATERIAL_SLOTS as u8 {
            let Some(t) = roblox_editor_core::terrain_mat::material(m, use2022) else {
                continue;
            };
            let rgb = match &colors {
                Some(c) if m >= 2 && (m as usize) * 3 + 3 <= c.len() => {
                    let i = m as usize * 3;
                    [c[i], c[i + 1], c[i + 2]]
                }
                _ if m >= 2 => t.default_color,
                _ => roblox_editor_core::terrain::material_color(m),
            };
            let unit = |c: [u8; 3]| c.map(|x| x as f32 / 255.0);
            // At the default MaterialColor the texture shows as it is (Studio's
            // grey Concrete and Slate pads); another colour turns its luma and
            // chroma from the default's to it.
            let [k, cs, sn] = roblox_editor_core::terrain_mat::recolor(unit(t.default_color), unit(rgb));
            let overrides = roblox_editor_core::terrain_mat::terrain_overrides(&self.doc, m, use2022);
            for (face, ovr) in (0..3u8).zip(overrides) {
                let i = roblox_editor_core::terrain::palette(m, face) as usize * 4;
                let mut layer = -1.0f32;
                // A MaterialService override's loaded ColorMap: its mean is
                // the decoration grass blade base (matpack::mean_albedo).
                let mut blade_base = None;
                let is_override = ovr.is_some();
                let glow = ovr.as_ref().map(|t| t.glow);
                let tex = ovr.or_else(|| t.faces[face as usize].clone()).unwrap_or_default();
                if self.terrain_present[m as usize] && tex.pack != 0 {
                    match roblox_editor_render::matpack::terrain_pack_maps(tex.pack, 0xff80_8080) {
                        roblox_editor_render::matpack::Lookup::Ready(maps) => {
                            layer = renderer.material_layer(&device, &queue, &maps) as f32;
                            waiting |= layer < 0.0;
                            if is_override {
                                blade_base = Some(roblox_editor_render::matpack::mean_albedo(&maps));
                            }
                        }
                        roblox_editor_render::matpack::Lookup::Pending => waiting = true,
                        roblox_editor_render::matpack::Lookup::Unavailable(_) => {}
                    }
                }
                let range = (tex.blend_max - tex.blend_min).abs().max(1e-3);
                params[i] = [tex.tiling, tex.detiling, tex.rotation, layer];
                params[i + 1] = [1.0 / range, -tex.blend_min / range, tex.blend_scale.max(1e-3), 0.0];
                params[i + 2] = [k, cs, sn, 0.0];
                // The average albedo (sRGB) a material shows without its pack.
                // (Measured at the default MaterialColors only: a place's own
                // colour recolours avgAlbedo, as nova-terrain's custom colours
                // match Studio better that way.)
                let fallback = (!use2022 && rgb == t.default_color)
                    .then(|| roblox_editor_core::mech::TERRAIN_FALLBACK_ALBEDO.iter().find(|f| f.0 == m).map(|f| f.1))
                    .flatten();
                let avg = if m >= 2 { unit(fallback.unwrap_or(t.avg_albedo)) } else { unit(rgb) };
                params[i + 3] = [avg[0], avg[1], avg[2], 0.0];
                if let Some(b) = blade_base {
                    // Row 3 .w = 1: the shader's tint-form blades use .rgb as
                    // their base instead of the built-in 2022 Grass base.
                    params[i + 3] = [b[0], b[1], b[2], 1.0];
                }
                roblox_editor_core::terrain_mat::set_emissive(&mut params, i, m, glow);
                roblox_editor_core::terrain_mat::set_override_tint(&mut params, i, m, use2022, is_override, rgb);
            }
        }
        if std::env::var_os("ROBLOX_EDITOR_PALETTE_DEBUG").is_some() {
            eprintln!("GRASS_PALETTE| modern={use2022} rows={:?}", &params[24..28]);
        }
        renderer.set_terrain_params(&queue, &params);
        self.terrain_params_dirty = waiting;
        self.terrain_params_gen = generation;
    }

    /// The coarse terrain levels' changed chunks, meshed (`Game::terrain_lod`).
    pub(crate) fn mesh_terrain_lod(&mut self) -> Vec<roblox_editor_core::terrain::LodMesh> {
        if self.terrain_lod.dirty.is_empty() {
            return Vec::new();
        }
        let _p = roblox_editor_core::bench::scope("terrain_lod_mesh");
        let use2022 = scene::use_2022_materials(&self.doc);
        roblox_editor_core::terrain::set_use2022(use2022);
        let cube = |m: u8| roblox_editor_core::terrain_mat::material(m, use2022).is_some_and(|t| t.cube);
        self.terrain_lod.take_meshes(&cube)
    }

    /// Hands the coarse terrain levels' changed chunks to the renderer: this
    /// Game's, and those the gameplay worker meshed.
    fn sync_terrain_lod(&mut self) {
        let mut meshes = std::mem::take(&mut self.terrain_lod_meshes);
        meshes.extend(self.mesh_terrain_lod());
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) else {
            self.terrain_lod_meshes = meshes;
            return;
        };
        for m in meshes {
            renderer.set_terrain_lod_chunk(&rs.device, m.level, m.key, &m.solid);
            renderer.set_terrain_lod_water_chunk(&rs.device, m.level, m.key, m.water.as_ref());
        }
    }

    /// The part (resolved to its top-level Model unless Alt is held) under a point.

    pub fn sync_view_draws(&mut self, ctx: &egui::Context) {
        self.last_view_draws_frame = self.frame_no;
        let size = self.viewport_rect.size() * ctx.pixels_per_point();
        let ratio = ctx.native_pixels_per_point().unwrap_or_else(|| ctx.pixels_per_point());
        let share = self.picture_share(ratio, self.quality_profile());
        self.view_pixels = self.film.and_then(|pass| pass.size).or(self.view_render_size)
            .map_or([size.x * share, size.y * share], |size| size.map(|n| n as f32));
        // (the last frame's commands are submitted before this one writes
        // the buffers they read: egui's paint joined it already, unless
        // nothing was painted)
        roblox_editor_render::render_thread::wait();
        {
            let _s = roblox_editor_core::bench::scope("vp_sync_draws");
            self.sync_draws();
        }
        if std::mem::take(&mut self.scene.terrain_dirty) {
            self.sync_terrain();
        }
        let terrain_more = self.sync_terrain_stream();
        self.sync_terrain_lod();
        self.sync_terrain_params();
        let grass_more = self.sync_terrain_grass();
        if terrain_more || grass_more {
            ctx.request_repaint();
        }
        // Decoration sways in Edit mode too, even when input is idle.
        if !self.terrain_grass_built.is_empty() && (roblox_editor_core::roblox_editor_settings::performance_choice("idle") == 0 || self.is_playing()) {
            #[cfg(target_arch = "wasm32")]
            ctx.request_repaint();
            #[cfg(not(target_arch = "wasm32"))]
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    /// Ensures `self.scene` and GPU scene draws/terrain are synced for the
    /// current frame even when `Tab::Viewport` is hidden behind a docked
    /// `Tab::PlayClient` tab or skipped in Mobile UI.
    pub fn ensure_view_draws_synced(&mut self, ctx: &egui::Context) {
        if self.last_view_draws_frame != self.frame_no {
            self.scene.sync(&mut self.doc);
            self.sync_view_draws(ctx);
        }
    }

    pub fn quality_profile(&self) -> Option<roblox_editor_render::quality::Profile> {
        if self.held_quality.is_some() {
            return self.held_quality;
        }
        // A level the run or the preview host chose (`--quality`,
        // graphics_quality.rs) wins over the player's own setting.
        let chosen = roblox_editor_core::graphics_quality::get().map(roblox_editor_render::quality::Profile::at);
        // Only an interactive Nexa preview has a manual selection. Workers
        // keep full quality, independent of Studio's automatic settings.
        if roblox_editor_core::offline::enabled() {
            return Some(self.preview_quality.or(chosen).unwrap_or_else(roblox_editor_render::quality::Profile::highest));
        }
        if chosen.is_some() {
            return chosen;
        }
        let mut prof = if self.is_playing() {
            if let Some(level) = roblox_editor_engine::gui::published().saved_quality {
                Some(match level {
                    0 => self.automatic_quality.profile(),
                    1..=9 => roblox_editor_render::quality::Profile::at(level * 2),
                    _ => roblox_editor_render::quality::Profile::at(21),
                })
            } else {
                (roblox_editor_core::roblox_editor_settings::performance_value("quality") == "automatic")
                    .then(|| self.automatic_quality.profile())
            }
        } else {
            (roblox_editor_core::roblox_editor_settings::performance_value("quality") == "automatic")
                .then(|| self.automatic_quality.profile())
        };
        // On WASM:
        // - Mobile caps automatic quality at level 3 to stay under iOS Safari's
        //   per-tab Jetsam memory limit.
        // - Desktop web caps automatic quality at level 13 so Automatic never
        //   oscillates across the MSAA (L17/18) or SSAO (L20) tiers, which
        //   trigger full-screen target reallocations and shader recompiles on
        //   WebGL2/WebGPU every ~10 seconds.
        #[cfg(target_arch = "wasm32")]
        {
            let cap = if roblox_editor_core::roblox_editor_settings::mobile_ui() { 3 } else { 13 };
            let lvl = prof.map_or(cap, |p| p.level().min(cap));
            prof = Some(roblox_editor_render::quality::Profile::at(lvl));
        }
        // On native iOS/Android, unconditionally cap quality at level 10 (keeps
        // full PBR materials, per-pixel local lights, sun shadows, and bloom
        // while preventing volumetric clouds [L11+], 6-face CPU-raycast env
        // probes [L15+], DoF/SunRays [L16+], MSAA [L17+], and 5-pass SSAO [L20+]).
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            const CAP: u8 = 10;
            let lvl = prof.map_or(CAP, |p| p.level().min(CAP));
            prof = Some(roblox_editor_render::quality::Profile::at(lvl));
        }
        prof
    }

    /// Whether a video skips this tick. Once it skips any, fewer frames are
    /// drawn than ticks pass, so each must bring all of its shadows up to date.
    pub fn between_video_frames(&mut self, skipped: bool) {
        self.between_frames = skipped;
        self.still |= skipped;
    }

    fn voxel_lights(quality: Option<roblox_editor_render::quality::Profile>) -> bool {
        quality.is_some_and(|profile| profile.detail() < 2.0)
    }

    /// The browser's capture pace and reach. Wait for the pipelines before
    /// spending a queued face, including the first one after a room change.
    fn page_probe(&mut self, ctx: &egui::Context, quality: Option<roblox_editor_render::quality::Profile>) -> bool {
        let phone = roblox_editor_core::roblox_editor_settings::mobile_ui();
        let page = self.env_probe.page();
        page.pace = if phone { 4 } else { 1 };
        page.beyond = if phone { 16.0 } else { 128.0 };
        if self.viewport_waits {
            return false;
        }
        if !self.env_probe.draws() {
            return true;
        }
        let ready = self.renderer.as_ref().zip(self.render_state.as_ref()).is_some_and(|(r, rs)| r.faces_ready(rs, quality));
        if !ready {
            ctx.request_repaint();
        }
        ready
    }

    fn room_frame(
        &mut self, ctx: &egui::Context, started: roblox_editor_core::time::Instant,
        quality: Option<roblox_editor_render::quality::Profile>,
        globals: &roblox_editor_render::render::Globals, view: RoomView,
    ) -> Option<roblox_editor_render::render::env_probe_gpu::ProbeFrame> {
        // Studio's scene environment probe (env_probe.rs): the PBR
        // technologies' 128 px indoor reflection cube. Skipped on phones' own
        // players, where 6-face probe rendering + CPU raycasts stall frame
        // times. A browser spreads them out and draws them only after a change
        // (env_probe.rs `Page`).
        (!self.show_wireframe
            && globals.env_spec[2] > 0.5
            && self.renderer.as_ref().is_some_and(|r| r.shows_rooms())
            && std::env::var_os("ROBLOX_EDITOR_NO_ENV_PROBE").is_none())
        .then(|| {
            let _p = roblox_editor_core::bench::scope("env_probe");
            let drawable = !cfg!(target_arch = "wasm32") || self.page_probe(ctx, quality);
            let revision = self.renderer.as_ref().map_or(0, |r| r.static_gen());
            let now = roblox_editor_core::sim_clock::scenery_since(started).as_secs_f64();
            let dt = self.fixed_dt.unwrap_or_else(|| ctx.input(|i| i.unstable_dt));
            let (renderer, scene) = (self.renderer.as_deref(), &self.scene);
            let ray = |o: Vec3, d: Vec3, len: f32| renderer.and_then(|r| r.room_ray(scene, o, d, len));
            let (film, pictures, draw) = match view {
                RoomView::Main { rasterize } => (self.film, self.pictures,
                    rasterize && !self.between_frames && !(self.pictures && self.only_waits)),
                RoomView::Client => (None, false, true),
            };
            if film.is_some_and(|pass| pass.size.is_some()) {
                self.env_probe.cut();
            }
            if !pictures && film.is_some_and(|pass| !pass.clock) {
                return self.env_probe.hold();
            }
            // (a capture started in a pass that draws nothing would lose its faces)
            let gpu = drawable && match film {
                Some(pass) if !pictures => pass.probe,
                _ => draw,
            };
            self.env_probe.hurried = pictures;
            let (lights, renderer, assets) = (&self.lighting.lights, self.renderer.as_ref(), self.asset_gen);
            self.env_probe.observe_lighting(|room| {
                let lamps = lights.sign(&|centre, radius| room.lit_from(centre, radius));
                let environment = renderer.map_or(0, |r| r.probe_lighting(globals, assets, Self::voxel_lights(quality)));
                [lamps, environment]
            });
            self.env_probe.update(self.cam.pos, self.cam.forward(), dt, now, revision, gpu, &ray)
        })
    }

    /// Returns whether the world was drawn into its texture this frame.
    pub fn draw_world(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: Rect,
        mut lines: Vec<LineVertex>,
        started: roblox_editor_core::time::Instant,
        dt: f32,
        rasterize: bool,
    ) -> bool {
        // Cached and disabled views cannot consume queued faces. Keep them
        // for the next eligible pass without keeping a held picture waiting.
        self.env_probe.hurried = false;
        self.film_probe = false;
        self.drawn_from = self.cam.clone();
        // Accumulate even across cached server frames. Effects must be ready
        // before the scene transparency pass, including its water snapshot.
        let fx_step = if self.film.is_some_and(|pass| !pass.clock) { 0.0 } else { self.fixed_dt.unwrap_or(dt) };
        self.effects_accum_dt = (self.effects_accum_dt + fx_step).min(mech::FX_DT_MAX);
        let playing = self.is_playing();
        // In multi-window Server & Clients mode, while a Client window has OS
        // focus the Main Server viewport renders at lightweight preview quality
        // on a time-based ~24 Hz cadence (at most one background 3D viewport per
        // frame) and reuses its cached GPU texture in between so the focused
        // Client runs at full quality & frame rate without shadow/lightgrid
        // thrashing.
        const BG_VIEWPORT_INTERVAL_S: f32 = 1.0 / 24.0;
        let server_hq = self.play.as_ref().is_some_and(|s| s.server_full_quality);
        let bg_server = self.is_multi_window() && self.focused_play_client().is_some() && !server_hq;
        if bg_server {
            if let Some(id) = self.renderer.as_ref().and_then(|r| r.texture_id) {
                let dt_wall = ctx.input(|i| i.unstable_dt).clamp(0.0, 0.25);
                let frame_no = self.frame_no;
                let refresh = self.renderer.as_ref().is_some_and(|r| r.main_needs_shadow_refresh());
                let render_now = self.play.as_mut().map_or(true, |s| {
                    s.bg_server_accum_s = (s.bg_server_accum_s + dt_wall).min(0.25);
                    if refresh || (s.bg_server_accum_s >= BG_VIEWPORT_INTERVAL_S && s.bg_3d_rendered_frame != frame_no) {
                        s.bg_server_accum_s = 0.0;
                        s.bg_3d_rendered_frame = frame_no;
                        true
                    } else {
                        false
                    }
                });
                if !render_now {
                    painter.image(
                        id,
                        rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    self.viewport_drawn = true;
                    return false;
                }
            }
        } else if let Some(s) = self.play.as_mut() {
            s.bg_server_accum_s = 0.0;
        }
        let quality_start = (!bg_server && (self.page_quality.is_some() || !roblox_editor_core::offline::enabled()))
            .then(|| self.quality_profile().map(|_| roblox_editor_core::time::Instant::now()))
            .flatten();
        if let Some(now) = quality_start {
            let gpu_ms = roblox_editor_render::gpu_timing::last_scene_ms();
            if let Some((last, was_playing)) = self.quality_frame_at.replace((now, playing)) {
                if playing == was_playing {
                    let ms = now.duration_since(last).as_secs_f32() * 1_000.0;
                    if self.page_quality.is_some() {
                        self.observe_page(ms);
                    } else {
                        let ms = if playing { ms.min(500.0) } else { ms };
                        let render_ms = gpu_ms.map(|gpu| gpu.max(self.quality_cpu_ms).into());
                        self.automatic_quality.observe(ms, render_ms);
                    }
                }
            }
        } else if !bg_server {
            self.quality_frame_at = None;
        }
        let quality = if bg_server {
            Some(roblox_editor_render::quality::Profile::at(3))
        } else {
            self.quality_profile()
        };
        // WireframeHandleAdornments (domains/world_misc.rs).
        let (wire_lines, wire_texts) = roblox_editor_engine::runtime::domains::world::misc::wire_geometry(&self.doc);
        lines.extend(wire_lines.into_iter().map(|(pos, color)| LineVertex { pos, color }));
        let ppp = capped_render_ppp(
            ctx.pixels_per_point(),
            ctx.native_pixels_per_point().unwrap_or_else(|| ctx.pixels_per_point()),
            mobile_render_dpr_cap(),
        );
        let mut size = [
            (rect.width() * ppp).round().max(1.0) as u32,
            (rect.height() * ppp).round().max(1.0) as u32,
        ];
        // (a fixed render size: the camera takes its aspect)
        let rrect = match self.film.and_then(|pass| pass.size).or(self.view_render_size) {
            Some(s) => {
                size = s;
                Rect::from_min_size(rect.min, egui::vec2(s[0] as f32, s[1] as f32) / ppp)
            }
            None => rect,
        };
        let scale = roblox_editor_core::roblox_editor_settings::performance_value("resolution")
            .parse::<f32>()
            .unwrap_or(100.0)
            / 100.0;
        let ratio = ctx.native_pixels_per_point().unwrap_or_else(|| ctx.pixels_per_point());
        let res_scale = if bg_server { (scale * 0.75).clamp(0.5, 0.75) } else { scale * self.picture_share(ratio, quality) };
        size = size.map(|n| (n as f32 * res_scale).round().max(1.0) as u32);
        let (mut globals, postfx, lights, shadows, sun_cascades) = {
            let _l = roblox_editor_core::bench::scope("lighting");
            self.frame_lighting_opts(rrect, true, quality, !bg_server && self.env_probe.draws(), self.effects.has_lit_beams())
        };
        let probe = if bg_server { None } else {
            self.room_frame(ctx, started, quality, &globals, RoomView::Main { rasterize })
        };
        self.film_probe = probe.is_some();
        self.film_drawn = false;
        if !bg_server {
            self.maybe_begin_pixel_inspect(rect, rrect, size, &lights, &[]);
        }
        // (ROBLOX_EDITOR_NO_FX leaves them out, to measure their cost.)
        if self.renderer.is_some() && std::env::var_os("ROBLOX_EDITOR_NO_FX").is_none() {
            let fx_dt = std::mem::take(&mut self.effects_accum_dt);
            let doc_dir = self.doc.path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
            let Game { doc, cam, assets, play, gui, effects, preview_sprites, lighting, .. } = self;
            let server = play.as_ref().filter(|s| s.showing == roblox_editor_engine::runtime::Side::Client).and_then(|s| {
                let id = s.other_doc_id()?;
                Some((id, &s.map.s2c))
            });
            let s2c = server.map(|(_, m)| move |r: Ref| m.get(&r).copied());
            let live = effects.frame(
                roblox_editor_render::effects::FrameIn {
                    doc,
                    cam,
                    rect: rrect,
                    dt: fx_dt,
                    quality,
                    texture: &mut |id| {
                        gui.fx_texture(ctx, assets, doc_dir.as_deref(), id)
                            .or_else(|| preview_sprites.as_mut()?.missing(ctx, id))
                    },
                    light: &lighting.fx,
                    glass: &[],
                    server: server.zip(s2c.as_ref()).map(|((id, _), f)| (id, f as &dyn Fn(Ref) -> Option<Ref>)),
                },
            );
            if live {
                ctx.request_repaint();
            }
        }
        let shadows = shadows && (surfaces_read_sun_maps(&globals) || self.effects.has_lit_beams() || self.gui.lit_signs(&mut self.doc));
        // A timed still needs every simulation, lighting, asset and effect
        // update, but no color target until its warm-up window. A video needs
        // none between two of its frames.
        let only_waits = (self.only_waits || self.film.is_some_and(|pass| !pass.draw)) && probe.as_ref().is_none_or(|p| p.tasks.is_empty() && !p.swap);
        if !rasterize || self.between_frames || only_waits || self.viewport_waits {
            roblox_editor_engine::gui::share().blur_detail = quality.map(|p| p.detail() as u8);
            if let Some(r) = self.renderer.as_mut() {
                // No target was drawn. Loading and video subsampling can
                // resume from it. A new requested view cuts its own history.
                r.pass_frame();
            }
            return false;
        }
        let vp_render = roblox_editor_core::bench::scope("vp_render");
        let reflection_camera = if bg_server { None } else { self.reflection_camera(false) };
        if reflection_camera.is_some() {
            globals.reflection[2] = self.surface_wetness();
        }
        let tex = match (self.renderer.as_mut(), self.render_state.as_ref()) {
            (Some(r), Some(rs)) => {
                if bg_server {
                    r.set_preserve_shadow_cache(true);
                }
                // A manually selected quality still has a profile. Only the
                // controller reading last_scene_ms needs automatic timings.
                roblox_editor_render::gpu_timing::set_automatic(quality_start.is_some());
                r.render_with_effects(
                    rs,
                    size,
                    &Frame {
                        globals,
                        postfx,
                        quality,
                        cull_view_proj: self.cam.view_proj(rrect),
                        fov_y: self.cam.fov_deg.to_radians(),
                        lights: if self.show_wireframe { &[] } else { &lights },
                        shadows: shadows && !self.show_wireframe,
                        reflection_camera,
                        immediate_shadows: self.play.is_none() || self.still || self.film.is_some(),
                        sun_cascades,
                        lines: &lines,
                        sky: self.cam.ortho.is_none(),
                        water: roblox_editor_render::water::WaterLook {
                            time: std::env::var("ROBLOX_EDITOR_CAPTURE_WATER_TIME").ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| roblox_editor_core::sim_clock::scenery_since(started).as_secs_f32()),
                            ..self.water_waves
                        },
                        clouds: quality.is_none_or(|p| p.clouds())
                            .then(|| roblox_editor_render::clouds::look(&self.doc)).flatten(),
                        probe,
                        wireframe: self.show_wireframe,
                    },
                    self.effects.drawn(),
                )
            }
            _ => None,
        };
        drop(vp_render);
        if !playing && tex.is_some() && reflection_camera.is_some() {
            let [x, y, z, _] = globals.cam_pos;
            if self.preview_assets.opening.repaint(self.asset_gen, self.view_pixels, globals.view_proj, [x, y, z])
                || self.renderer.as_ref().is_some_and(|r| r.reflection_confidence() == Some(0.0))
            {
                ctx.request_repaint();
            }
        }
        if let Some(start) = quality_start {
            self.quality_cpu_ms = start.elapsed().as_secs_f32() * 1_000.0;
        }
        roblox_editor_engine::gui::share().blur_detail = quality.map(|p| p.detail() as u8);
        match tex {
            Some(id) => {
                painter.image(
                    id,
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                self.viewport_drawn = true;
            }
            None => {
                painter.rect_filled(rect, 0.0, theme::bg());
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "3D viewport unavailable (no wgpu device)",
                    egui::FontId::proportional(16.0),
                    theme::text_dim(),
                );
            }
        }

        // Wireframe text: monospace, baseline-left on the point (Studio).
        for (p, text, size, c) in wire_texts {
            if let Some(at) = self.cam.project(rect, p) {
                let col = Color32::from_rgba_unmultiplied(
                    (c[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[2].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[3] * 255.0) as u8,
                );
                painter.text(at, egui::Align2::LEFT_BOTTOM, text, egui::FontId::monospace(size), col);
            }
        }
        self.film_drawn = tex.is_some();
        true
    }

    /// Looks from where a recording wants this held pass to, and returns the view
    /// it replaced.
    pub fn take_film_view(&mut self) -> Option<roblox_editor_render::camera::Camera> {
        let view = self.film_view.take()?;
        Some(std::mem::replace(&mut self.cam, view))
    }

    /// Turns the camera by the film pass's fraction of a pixel and returns
    /// the game's own view, for the GUIs and the next tick.
    pub fn turn_film_camera(&mut self, rect: Rect) -> Option<roblox_editor_render::camera::Camera> {
        let [x, y] = self.film.map(|pass| pass.jitter).filter(|j| *j != [0.0; 2])?;
        let own = self.cam.clone();
        let pixel = 2.0 * (self.cam.fov_deg.to_radians() * 0.5).tan() / rect.height().max(1.0);
        let (right, up) = (self.cam.right(), self.cam.up());
        let look = (self.cam.forward() + right * x * pixel + up * y * pixel).normalize();
        let across = look.cross(up).normalize();
        self.cam.set_rotation(glam::Mat3::from_cols(across, across.cross(look), -look));
        Some(own)
    }

    pub fn draw_view_gui(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: Rect,
        resp: &egui::Response,
        show_gui: bool,
    ) -> bool {
        // GUIs over the 3D view: ScreenGuis (the player's while playing,
        // StarterGui's while editing), SurfaceGuis and BillboardGuis.
        // Effects share these batches with world GUIs. Clear every frame,
        // including when Show UI / ROBLOX_EDITOR_NO_GUI skips Gui::draw; otherwise
        // live particles and beams accumulate all previous frames' geometry.
        self.gui.world_batches.clear();
        self.gui.begin_vram_frame();
        let playing = self.play.is_some();
        // A locked virtual mouse may coexist with direct touch. Don't draw
        // a second, centred cursor while PlayerMouse follows a finger.
        let direct_touch = self.play.as_ref().is_some_and(|s| s.game.world_touch.is_some());
        self.aim_view_gui(ctx, rect);
        // A simulated device: its GUI is laid out in its own points over its
        // safe area and the shapes are moved into place on screen after.
        // On a real mobile device (iOS/Android) during Play, lay out GUIs over
        // the device's hardware safe area while keeping the full screen for
        // `ScreenInsets.None` and `FullscreenExtension` scrims.
        let device = self.device.clone();
        let native_safe = if device.is_none() && playing {
            let s = self.active_native_safe_insets(rect);
            (s[0] > 0.5 || s[1] > 0.5 || s[2] > 0.5 || s[3] > 0.5).then_some(s)
        } else {
            None
        };
        self.gui.device = match (&device, native_safe) {
            (Some(v), _) => Some(roblox_editor_engine::gui::DeviceFrame { screen: v.screen_rect_dev(), scale: v.k }),
            (None, Some(_)) => Some(roblox_editor_engine::gui::DeviceFrame { screen: rect, scale: 1.0 }),
            (None, None) => None,
        };
        self.gui.pointer_map = device.as_ref().map(|v| v.pointer_transform());
        let vm_active = roblox_editor_engine::mouse_lock::virtual_mouse_active();
        let alt = ctx.input(|i| i.modifiers.alt);
        let fingers = if self.touch.two_fingers() && alt { self.touch.fingers() } else { Vec::new() };
        let (gui_rect, gui_painter) = match (&device, native_safe) {
            (Some(v), _) => {
                // (device coordinates: the clip is moved with the shapes)
                let mut p = painter.clone();
                p.set_clip_rect(v.screen_rect_dev());
                (v.safe_rect_dev(), p)
            }
            (None, Some(_)) => (self.native_safe_rect(rect), painter.clone()),
            (None, None) => (rect, painter.clone()),
        };
        let layer = painter.layer_id();
        let shapes_from = ctx.graphics_mut(|g| g.entry(layer).next_idx());
        {
            let doc_dir = self
                .doc
                .path
                .as_ref()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf());
            let (topbar_chat, topbar_inset) = self.play_topbar();
            let hide_touch_cursor =
                direct_touch || (self.touch_mode() && !vm_active && self.input_flip != crate::game::InputFlip::Mouse);
            let pad_cursor = self.pad_cursor();
            let Game { doc, cam, assets, play, gui, game_grab, fixed_dt, show_core_gui, scene, terrain_drawn, film, .. } = self;
            let show_core_gui = *show_core_gui;
            gui.hide_core_gui = !show_core_gui;
            // (ROBLOX_EDITOR_NO_GUI hides every GUI, to tell GUI from 3D in tests.)
            // Always run `gui.draw` even when an unfocused multi-window Server
            // viewport reuses its cached 3D frame (`!has_pending`): Humanoid
            // overhead nameplates and AlwaysOnTop BillboardGuis paint as 2D
            // egui overlays on top of the 3D image every frame, so skipping
            // `gui.draw` on reused frames causes them to flicker at 24 Hz.
            if std::env::var_os("ROBLOX_EDITOR_NO_GUI").is_none() && show_gui {
                let _g = roblox_editor_core::bench::scope("gui_draw");
                gui.topbar_chat = Some(topbar_chat);
                gui.topbar_inset = topbar_inset;
                gui.sync_roots(doc);
                gui.draw(
                    &ctx,
                    &gui_painter,
                    roblox_editor_engine::gui::DrawIn {
                        render_state: self.render_state.as_ref(),
                        doc,
                        cam,
                        rect: gui_rect,
                        store: assets,
                        doc_dir: doc_dir.as_deref(),
                        sight: Some(roblox_editor_engine::gui_sight::Sight {
                            scene,
                            terrain: terrain_drawn.as_ref().map(|(_, _, voxels)| voxels),
                        }),
                        playing,
                        fixed_step: fixed_dt.is_some(),
                        roots: roblox_editor_engine::gui::Roots::View,
                    },
                );
                if let Some(v) = &device {
                    // A disc per finger while LeftAlt is held (Roblox editor's own
                    // look for Studio's markers: about 46 points across).
                    let o = egui::vec2(v.safe.left, v.safe.top + mech::GUI_TOP_INSET);
                    let r = mech::TOUCH_MARKER_SIZE / 2.0;
                    for f in &fingers {
                        let c = *f + o;
                        gui_painter.circle_filled(c, r, egui::Color32::from_rgba_unmultiplied(20, 20, 24, 140));
                        gui_painter.circle_stroke(c, r - 1.5, egui::Stroke::new(3.0, egui::Color32::from_rgba_unmultiplied(220, 220, 225, 170)));
                    }
                    let to = ctx.graphics_mut(|g| g.entry(layer).next_idx());
                    ctx.graphics_mut(|g| g.entry(layer).transform_range(shapes_from, to, v.gui_transform()));
                }
                // The game's cursor image over the view. While LockCenter
                // holds the mouse (shift lock, first person) Roblox draws it
                // in the middle of the view, where its mouse is, at the
                // image's own size (MouseLockedCursor for shift lock, its
                // arrow when the game set none); the system cursor is hidden
                // then (update_game_mouse). Other grabs (a right-drag look)
                // keep the system's, or where a lock hides that, one drawn at
                // the spot.
                let menu = show_core_gui
                    && (play.as_ref().is_some_and(|s| s.game.menu_open)
                        || roblox_editor_engine::gui::share().core_menu_open);
                let locked_center = gui.pointer_override.is_some() && film.is_none();
                if let Some((c, at)) = pad_cursor.filter(|_| film.is_none() && !menu) {
                    c.draw(painter, at);
                }
                // A gamepad's dot stays in the middle too.
                let cursor = play.as_ref().filter(|_| film.is_none() && (locked_center || !menu)).and_then(|s| {
                    // Touch-only devices have no mouse pointer; don't paint a PC
                    // `Mouse.Icon` (e.g. classic Dragger gear) at the last tap.
                    let mouse = ctx
                        .input(|i| i.pointer.latest_pos())
                        .filter(|p| rect.contains(*p) && game_grab.is_none() && !hide_touch_cursor);
                    let held = game_grab.as_ref().filter(|_| !hide_touch_cursor)
                        .and_then(|g| roblox_editor_engine::mouse_lock::hidden_at(g.start));
                    roblox_editor_engine::mouse_lock::drawn_cursor(
                        s.mouse_icon, s.cursor_image.as_ref(), locked_center, rect, mouse, held,
                    )
                });
                if let Some((id, at)) = cursor {
                    if gui.draw_cursor(&ctx, &painter, assets, doc_dir.as_deref(), &id, at)
                        && !locked_center && game_grab.is_none()
                    {
                        ctx.set_cursor_icon(egui::CursorIcon::None);
                    }
                }
            }
        }
        self.hear_view_gui(ctx, rect, gui_rect, resp)
    }

    /// Where the pointer is for the GUIs, and whether it is a finger.
    fn aim_view_gui(&mut self, ctx: &egui::Context, rect: Rect) {
        let direct_touch = self.play.as_ref().is_some_and(|s| s.game.world_touch.is_some());
        self.gui.pointer_override = (self.lock_center_held() && !direct_touch).then(|| rect.center());
        // (mouse-as-touch: the GUI hears the pointer's finger unless the
        // unified virtual mouse cursor is active, which delivers real mouse
        // hover/buttons/wheel to game GUIs alongside direct touch.)
        let vm_active = roblox_editor_engine::mouse_lock::virtual_mouse_active();
        let alt = ctx.input(|i| i.modifiers.alt);
        self.gui.touch_id = (self.touch_mode() && !vm_active).then(|| self.touch.pointer_id(alt));
    }

    /// Gives this pass's input to the GUIs as they were last drawn. True when one took the pointer.
    fn hear_view_gui(&mut self, ctx: &egui::Context, rect: Rect, gui_rect: Rect, resp: &egui::Response) -> bool {
        let playing = self.play.is_some();
        let vm_active = roblox_editor_engine::mouse_lock::virtual_mouse_active();
        let touch_mode = self.touch_mode();
        let mut real_touches: Vec<(egui::TouchId, egui::TouchPhase, Pos2)> = if touch_mode {
            coalesce_touch_moves(ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Touch { id, phase, pos, .. } => Some((*id, *phase, *pos)),
                        _ => None,
                    })
                    .collect()
            }))
        } else {
            Vec::new()
        };
        // Safety net: if a browser dropped `touchend` (e.g. system gesture /
        // off-canvas lift) and egui reports zero active touches and no pointer
        // held, cleanly end any orphaned fingers so inputs can never stick.
        if touch_mode
            && real_touches.is_empty()
            && self.multi_touch.has_active()
            && ctx.input(|i| !i.any_touches() && !i.pointer.any_down())
        {
            for (tid, _, gpos) in self.multi_touch.active_fingers() {
                let win_pos = self.gui_pos_to_window(gpos);
                real_touches.push((tid, egui::TouchPhase::Cancel, win_pos));
            }
        }
        let menu_open = self.play.as_ref().is_some_and(|s| s.game.menu_open);
        // On a real touchscreen (mobile web / Android), always stay on the
        // real multi-touch path so synthetic `pointerdown` / `pointerup` events
        // that browsers (and eframe) fire synchronously before `touchstart`
        // never trigger mouse-emulated `TouchEmu` ghost fingers or double-fire
        // GUI buttons.
        let use_multi_touch = touch_mode
            && !menu_open
            && ((self.native_touch_mode() && !vm_active)
                || !real_touches.is_empty()
                || self.multi_touch.has_active());
        self.multi_touch_active_frame = use_multi_touch;
        self.multi_touch_frame_events.clear();
        // (The open legacy egui menu covers the game's GUIs: they get no input.
        // CoreScripts' SettingsHub is drawn by `gui` itself, so `gui.input` must run.)
        if playing && !menu_open && !roblox_editor_core::profiler::pixel_inspect::armed() {
            let vp_layer = resp.layer_id;
            let modal_open = ctx.memory(|m| m.top_modal_layer()).is_some()
                || egui::Popup::is_any_open(ctx)
                || ctx.data(|d| {
                    d.get_temp::<bool>(egui::Id::new("roblox_editor_modal_open"))
                        .unwrap_or(false)
                });
            let is_game_layer = |pos: Pos2| -> bool {
                touch_targets_game_viewport(rect, vp_layer, modal_open, ctx.layer_id_at(pos), pos)
            };
            let took = if use_multi_touch {
                if !vm_active {
                    self.gui.clear_hover();
                }
                let t = ctx.input(|i| i.time);
                let mut gui_touches = Vec::with_capacity(real_touches.len());
                let mut resolved = Vec::with_capacity(real_touches.len());
                for (tid, phase, pos) in &real_touches {
                    if matches!(phase, egui::TouchPhase::Start) && !is_game_layer(*pos) {
                        continue;
                    }
                    if let Some(id) = self.multi_touch.resolve_id(*tid, *phase) {
                        let phase_u8 = match phase {
                            egui::TouchPhase::Start => 0u8,
                            egui::TouchPhase::Move => 1u8,
                            egui::TouchPhase::End => 2u8,
                            egui::TouchPhase::Cancel => 3u8,
                        };
                        gui_touches.push((id, phase_u8, *pos));
                        resolved.push((*tid, *phase, *pos, id));
                    }
                }
                let gui_hits = self.gui.input_touches(&ctx, gui_rect, &gui_touches);
                let mut hit_by_id: std::collections::HashMap<u32, bool> =
                    std::collections::HashMap::with_capacity(gui_hits.len());
                let mut any_took = false;
                for (id, hit) in gui_hits {
                    hit_by_id.insert(id, hit);
                    any_took |= hit;
                }
                for (tid, phase, win_pos, id) in resolved {
                    let xy = self.view_xy(win_pos);
                    let gpos = egui::pos2(xy[0], xy[1] - mech::GUI_TOP_INSET);
                    let events = self.multi_touch.feed(tid, phase, gpos, t);
                    let mut ended_gpe: Option<bool> = None;
                    for e in events {
                        use crate::touch::TouchEvent as T;
                        let gpe = match &e {
                            T::Began { id: eid, .. } => {
                                let hit = hit_by_id.get(eid).copied().unwrap_or(false);
                                self.touch_gpe.insert(*eid, hit);
                                self.input_flip = crate::game::InputFlip::None;
                                hit
                            }
                            T::Moved { id: eid, .. } => {
                                self.touch_gpe.get(eid).copied().unwrap_or(false)
                            }
                            T::Ended { id: eid, .. } => {
                                let was = self.touch_gpe.remove(eid).unwrap_or(false);
                                ended_gpe = Some(was);
                                was
                            }
                            _ => ended_gpe
                                .or_else(|| self.touch_gpe.get(&id).copied())
                                .unwrap_or_else(|| hit_by_id.get(&id).copied().unwrap_or(false)),
                        };
                        self.multi_touch_frame_events.push((e, gpe));
                    }
                }
                for (id, e) in self.multi_touch.tick(t) {
                    let gpe = self.touch_gpe.get(&id).copied().unwrap_or(false);
                    self.multi_touch_frame_events.push((e, gpe));
                }
                let has_touch_edge = real_touches.iter().any(|(_, ph, _)| {
                    matches!(
                        ph,
                        egui::TouchPhase::Start | egui::TouchPhase::End | egui::TouchPhase::Cancel
                    )
                });
                if vm_active
                    && !has_touch_edge
                    && !roblox_editor_engine::mouse_lock::virtual_mouse_frame_buttons().is_empty()
                {
                    any_took |= self.gui.input(&ctx, &resp, gui_rect);
                }
                any_took
            } else {
                self.gui.input(&ctx, &resp, gui_rect)
            };
            if self.gui.wheel_sunk() {
                if let Some(s) = self.play.as_mut() {
                    s.wheel_processed = true;
                }
            }
            self.gui.keyboard(&ctx, &self.doc);
            self.gui.navigate(&ctx, &self.doc);
            took
        } else {
            if menu_open {
                self.gui.clear_hover();
                self.multi_touch.clear();
            }
            false
        }
    }

    /// Render reflected surfaces with the scene that composites them. Explicit
    /// snapshots and plugin requests are consumers in their own right.
    pub fn render_viewport_frames(&mut self, extra: &std::collections::HashMap<Ref, Request>, draw_surfaces: bool) {
        // ViewportFrames the GUI drew: their parts through this renderer
        // (vf_render.rs), before the world GUI pass and egui composite them.
        if let (Some(r), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
            let _g = roblox_editor_core::bench::scope("vf_render");
            let mut reqs = self.gui.vf_requests(&self.doc);
            // Between stills, Play and the GUI continue to advance. Planar
            // views live only in world batches consumed by finish_view_gui.
            if !draw_surfaces && !r.has_pending_frame() {
                reqs.retain(|_, req| req.planar.is_none());
            }
            reqs.extend(extra.iter().map(|(k, v)| (*k, *v)));
            r.render_viewport_frames(rs, &reqs);
            self.gui.set_vf_textures(|vf| r.vf_texture(vf));
        }
    }

    pub fn finish_view_gui(&mut self, ctx: &egui::Context, _rect: Rect, dt: f32) {
        let has_pending = self.renderer.as_ref().is_some_and(|r| r.has_pending_frame());
        let step_dt = self.fixed_dt.unwrap_or(dt);
        // SurfaceGuis / BillboardGuis behind the world stay behind it (round 23).
        if has_pending {
            let ff = self.forcefield_draws();
            if !ff.is_empty() {
                self.forcefield_clock += step_dt.clamp(0.0, 0.1);
                ctx.request_repaint();
            }
            let mut hl = self.highlight_draws();
            if !self.extra_highlights.is_empty() {
                let room = roblox_editor_render::highlight::MAX.saturating_sub(hl.len());
                hl.extend(self.extra_highlights.iter().take(room).cloned());
            }
            if let (Some(r), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                let _g = roblox_editor_core::bench::scope("gui_world_pass");
                // The same tone curve rule as the 3D view (lighting::tone_curve_on).
                let curve = roblox_editor_render::lighting::tone_curve_on(&self.doc).then_some(mech::TONE_CURVE_DEFAULT);
                r.draw_world_gui(rs, ctx.font_texture_update(), &self.gui.world_batches, curve);
                // ForceField energy bubbles in linear HDR before post-processing (forcefield.rs).
                r.draw_forcefields(
                    rs,
                    &ff,
                    mech::NEAR,
                    self.forcefield_clock,
                );
                // The post chain over the scene and its effects, on to the
                // render thread with the rest of the frame's commands.
                r.finish_frame(rs);
                // 3D viewport adornments (Team Create collaborator camera gizmos + depth-tested
                // HandleAdornments/SelectionBox, adorn.rs).
                if self.play.is_some() {
                    let mut adorn_list = self.extra_adorn.clone();
                    adorn_list.extend(self.gui.collect_depth_tested_adornments(&self.doc));
                    r.draw_adorn(rs, &adorn_list);
                } else {
                    r.draw_adorn(rs, &self.extra_adorn);
                }
                // Highlights last, over the finished image (highlight.rs).
                r.draw_highlights(rs, &hl);
            }
        } else if self.only_waits && !self.forcefield_draws().is_empty() {
            // (they move on in a frame that isn't drawn, as everything does)
            self.forcefield_clock += step_dt.clamp(0.0, 0.1);
        }
        self.hand_over_gui_events();
    }

    /// What the GUIs made of the player's input, for the scripts.
    fn hand_over_gui_events(&mut self) {
        if let Some(s) = self
            .play
            .as_mut()
            .filter(|s| s.showing == roblox_editor_engine::runtime::Side::Client)
        {
            s.game.gui_events.append(&mut self.gui.events);
            // (handed over only when it changed: the game keeps the last one)
            if self.gui.take_layout_change() {
                s.game.gui_layout = self.gui.layout.clone();
                s.game.gui_layout_changed = true;
            }
        } else {
            self.gui.events.clear();
        }
    }
}

impl LightingState {
    /// Rebuild the light grid next frame, whatever the time since the last.
    pub fn refresh_lightgrid_now(&mut self) {
        self.lightgrid_dirty = true;
        self.lightgrid_at = None;
    }

    /// Parts or terrain changed since the light grid on the GPU was built.
    pub fn lightgrid_pending(&self) -> bool {
        self.lightgrid_dirty
            || self.lightgrid_moves
            || self.lightgrid_job.is_some()
            || self.lightgrid_local_dirty
            || self.lightgrid_local_job.is_some()
    }

    /// Seconds between two builds of the light grid while parts change. An
    /// update of the grid shown (`same`: it has not moved) costs a few
    /// milliseconds for the chunks touched, so it follows as soon as its
    /// measured cost allows (LIGHTGRID_DUTY), and a creature's soft shadow
    /// goes with it; before one was measured, and for builds from scratch,
    /// the fixed intervals hold. Under --fixed-dt every run takes the same.
    fn lightgrid_pause(&self, same: bool, is_playing: bool, moves: bool) -> f32 {
        // (a browser's thread draws the frames too, and its workers read the
        // place's files: after each update it rests as that one cost)
        if cfg!(target_arch = "wasm32") {
            return self.lightgrid_rest;
        }
        let most = if same && !is_playing {
            0.016
        } else if moves {
            mech::LIGHTGRID_MOVES_REFRESH_S
        } else {
            mech::LIGHTGRID_REFRESH_S
        };
        if !same {
            most
        } else if roblox_editor_core::sim_clock::on() {
            most.min(0.05)
        } else {
            self.lightgrid_cost.map_or(most, |cost| (cost / mech::LIGHTGRID_DUTY).max(0.016).min(most))
        }
    }

    /// How long until the next light grid update or worker completion needs a
    /// frame (so releasing a dragged part never leaves a stale voxel shadow
    /// frozen on screen until the next mouse move).
    pub fn lightgrid_repaint_delay(&self, is_playing: bool) -> Option<std::time::Duration> {
        if self.lightgrid_job.is_some()
            || self.lightgrid_local_job.is_some()
            || self.lightocc_job.is_some()
        {
            return Some(std::time::Duration::ZERO);
        }
        let since = self
            .lightgrid_at
            .map(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32())
            .unwrap_or(f32::INFINITY);
        let mut wait_s: Option<f32> = None;
        let mut want = |rem: f32| {
            let r = rem.max(0.0);
            wait_s = Some(match wait_s {
                Some(cur) => cur.min(r),
                None => r,
            });
        };
        if self.lightgrid_dirty {
            want(self.lightgrid_pause(self.lightgrid_shown.is_some(), is_playing, false) - since);
        }
        if self.lightgrid_moves {
            want(self.lightgrid_pause(self.lightgrid_shown.is_some(), is_playing, true) - since);
        }
        if self.lightgrid_local_dirty {
            let local_since = self
                .lightgrid_local_at
                .map(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32())
                .unwrap_or(f32::INFINITY);
            want(self.lightgrid_local_rest - local_since);
        }
        if self.lightocc_requested && self.lightocc_dirty {
            let occ_since = self
                .lightocc_at
                .map(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32())
                .unwrap_or(f32::INFINITY);
            want(self.lightocc_pause() - occ_since);
        }
        wait_s.map(std::time::Duration::from_secs_f32)
    }

    /// Seconds between two updates of what blocks the lamps, by what the last one cost.
    fn lightocc_pause(&self) -> f32 {
        if roblox_editor_core::sim_clock::on() { 0.05 } else { self.lightocc_rest }
    }

    /// Parts of the running game moved: the light follows those that went further
    /// than its voxels hide.
    fn parts_moved<'a>(&mut self, parts: impl Iterator<Item = &'a scene::ScenePart>) {
        use roblox_editor_render::{lightgrid, lightocc};
        let (soft, lamps) = (self.lightgrid_shown, self.lightocc_origin);
        for part in parts {
            if self.lightgrid_moves && self.lightocc_dirty {
                break;
            }
            let reach = Vec3::splat(part.size.length() * 0.5);
            let meets = |(lo, hi): (Vec3, Vec3)| (part.xf.pos + reach).cmpge(lo).all() && (part.xf.pos - reach).cmple(hi).all();
            let inside = |stood: &light_follow::Stood, bounds, voxel| (stood.has(part.r) || meets(bounds)) && stood.left(part.r, &part.xf, part.size, voxel);
            if let (Some(origin), Some(_), false) = (soft, part.light, self.lightgrid_moves) {
                let lo = Vec3::from_array(origin.map(|v| v as f32)) * 4.0;
                let hi = lo + Vec3::from_array(lightgrid::dims().map(|n| n as f32)) * 4.0;
                self.lightgrid_moves = inside(&self.lightgrid_stood, (lo, hi), 4.0);
            }
            if let (Some((origin, voxel, _)), false) = (lamps, self.lightocc_dirty) {
                self.lightocc_dirty = inside(&self.lightocc_stood, lightocc::Gathered::bounds(origin, voxel), voxel);
            }
        }
    }

}

/// Effective native DPR cap for the 3D scene target on mobile platforms.
/// Keeps all egui UI, HUD, and text crisp at native DPR while capping the
/// 3D HDR/depth/postfx framebuffer size so high-DPI 3x displays don't spend
/// 3x fillrate and ~130–240 MiB of unified VRAM.
pub(crate) fn mobile_render_dpr_cap() -> Option<f32> {
    #[cfg(target_arch = "wasm32")]
    if roblox_editor_core::roblox_editor_settings::mobile_ui() {
        return Some(1.25);
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        return Some(1.75);
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    None
}

/// Scales egui's `pixels_per_point` (= `native_ppp * zoom_factor`) so that the
/// 3D scene framebuffer is capped against `native_ppp` rather than zoomed UI
/// points. Because `rect` is in zoomed points (`phys_size / ppp`), capping
/// `ppp` directly would inflate the 3D resolution by `1 / zoom_factor` when
/// UI zoom is < 1.0 (e.g. `zoom = 0.8` inflated a 3x iPhone from 1621×749 to
/// 2026×936, +57% pixels).
pub(crate) fn capped_render_ppp(ppp: f32, native_ppp: f32, max_native_dpr: Option<f32>) -> f32 {
    match max_native_dpr {
        Some(cap) if native_ppp > cap && native_ppp > 0.0 => ppp * (cap / native_ppp),
        _ => ppp,
    }
}

/// The world-aligned ground has its own lifetime. Changing the visible
/// sky's orientation, lighting or haze does not require decoding it again.
struct GroundState {
    faces: [String; 6],
    legacy: bool,
    running: bool,
    waiting: bool,
    job: Option<std::sync::Arc<sky_work::GroundJob>>,
}

/// Lighting the viewport keeps between frames.
#[derive(Default)]
pub struct LightingState {
    pub lights: roblox_editor_render::lighting::LightCache,
    /// Skybox face ids in use ("" = none yet) and whether one failed to load.
    sky_key: String,
    sky_failed: bool,
    ground: Option<GroundState>,
    /// The sky being prepared on a worker (for that face key).
    sky_job: Option<(String, std::sync::Arc<sky_work::Job>)>,
    /// The current key's faces before SkyboxOrientation turns them, and the
    /// orientation of the sky on the GPU: a script turning the Sky a little
    /// every frame (a day-cycle script) re-turns these on a worker, one job
    /// at a time and at most every SKY_TURN_EVERY_S, instead of reading,
    /// decoding and prefiltering the whole sky again per frame (that started
    /// a ~0.3 s worker thread per frame and starved the whole process).
    sky_base: Option<std::sync::Arc<SkyFaces>>,
    sky_orient: Vec3,
    /// The six files of the sky on the GPU, turned by `sky_orient` (None: the gradient sky).
    sky_shown: Option<Vec<std::sync::Arc<Vec<u8>>>>,
    /// The files of the sky being prepared, shown once its job is done.
    sky_files: Vec<std::sync::Arc<Vec<u8>>>,
    sky_turned_at: Option<roblox_editor_core::time::Instant>,
    /// Studio's studs.dds was looked for (loaded when found).
    studs_tried: bool,
    /// Light grid (lightgrid.rs): where it is (chunks, Studio's camera
    /// follow), the grid last asked for (first voxel, document) and the one
    /// on the GPU, last rebuild, parts or terrain changed since, the
    /// terrain's occupancy for the current place of the grid, and the
    /// worker filling the next.
    lightgrid_place: Option<[i32; 3]>,
    lightgrid_key: Option<([i32; 3], u64)>,
    lightgrid_sun: [i32; 3],
    /// Where the sun's nearest shadow map was last (`Cascade::stabilize_xy`).
    near_map_at: Option<glam::DVec3>,
    lightgrid_shown: Option<[i32; 3]>,
    lightgrid_at: Option<roblox_editor_core::time::Instant>,
    lightgrid_dirty: bool,
    /// Only parts moved since.
    lightgrid_moves: bool,
    /// Seconds the last update of the grid took (this thread's share and the
    /// job's), and this thread's share of the build under way.
    lightgrid_cost: Option<f32>,
    /// In a browser: how long the grid rests after its last update, the same for
    /// its lamps alone (`light_follow::rest`), and what an update of this grid
    /// between two frames took.
    lightgrid_rest: f32,
    lightgrid_local_rest: f32,
    lightgrid_step_s: Option<f32>,
    /// The sun of the last build.
    lightgrid_built_sun: [i32; 3],
    /// Where the parts stood that the shown grid, or the one under way, was built from.
    lightgrid_stood: light_follow::Stood,
    lightgrid_gathered_s: f32,
    /// Hull bounds per (mesh id, CollisionFidelity) at unit size.
    lightgrid_hull_boxes: std::collections::HashMap<(String, u32), Vec<(Vec3, Vec3)>>,
    /// Each mesh part's collider as the gather last read it: a
    /// property read by name for every mesh part took most of a gather
    /// (~3 ms of a frame every few hundred ms in a 7k-part lobby).
    /// Dropped for a part the scene re-reads (any change of CollisionFidelity
    /// does that: `scene::non_visual_part_prop` leaves it out) or removes.
    lightgrid_meshes: rustc_hash::FxHashMap<Ref, crate::grid_mesh::GridMesh>,
    lightgrid_terrain: Option<([i32; 3], Option<std::sync::Arc<Vec<u8>>>)>,
    /// The last full build's inputs (its key and terrain plane), to skip a
    /// rebuild that would come out the same.
    lightgrid_inputs: Option<((u64, u64, usize), Option<std::sync::Arc<Vec<u8>>>)>,
    /// Reusable scratch buffer for BVH-gathered part indices in `sync_lightgrid`.
    lightgrid_gather_scratch: Vec<usize>,
    /// The words of `lightgrid_inputs`' hash (reused).
    lightgrid_words: Vec<u32>,
    lightgrid_lights: Vec<roblox_editor_render::render::LightRaw>,
    #[allow(clippy::type_complexity)]
    lightgrid_job: Option<std::sync::mpsc::Receiver<(roblox_editor_render::lightgrid::GridBuild, Option<roblox_editor_render::lightgrid_gpu::GridUpload>, f64, Vec<((String, u32), Vec<(Vec3, Vec3)>)>, bool, Option<f32>)>>,
    /// The last full build's state (lightgrid::GridState): the next build
    /// redoes only what changed parts touch.
    lightgrid_state: Option<roblox_editor_render::lightgrid::GridState>,
    /// The shown grid's voxels and its local channel as kept
    /// (lightgrid::LocalLights): a change of lights alone (a muzzle flash's
    /// PointLight flicked on for 35 ms, moving with the camera) re-lights
    /// just the boxes of the lights that changed, in the same frame, as
    /// Studio's grid shows it within a frame or two; a rebuild of the whole
    /// channel (throttled full builds, then ~30 ms re-lights on a worker)
    /// showed a flash late, kept it lit after it was off and skipped shots.
    /// `lightgrid_local_dirty`: the lights changed since `lightgrid_locals`
    /// last caught up; `lightgrid_local_job`: a whole re-light on a worker
    /// (when the lights that changed reach more than
    /// LIGHTGRID_LOCAL_PATCH_MAX voxels).
    lightgrid_occ: Option<std::sync::Arc<roblox_editor_render::lightgrid::Occupancy>>,
    lightgrid_locals: Option<roblox_editor_render::lightgrid::LocalLights>,
    lightgrid_local_dirty: bool,
    lightgrid_local_at: Option<roblox_editor_core::time::Instant>,
    #[allow(clippy::type_complexity)]
    lightgrid_local_job: Option<std::sync::mpsc::Receiver<(roblox_editor_render::lightgrid::LocalLights, Option<roblox_editor_render::lightgrid_gpu::GridUpload>, f64, Option<f32>)>>,
    /// Parts blocking local lights (lightocc.rs): the grid last asked for
    /// (first voxel, studs per voxel, document) and the one on the GPU,
    /// last rebuild, parts changed since, and the worker filling the next.
    lightocc_origin: Option<([i32; 3], f32, u64)>,
    lightocc_shown: Option<([i32; 3], f32)>,
    lightocc_at: Option<roblox_editor_core::time::Instant>,
    lightocc_dirty: bool,
    /// Preserve edits while the current view has no use for the grid.
    /// Pending workers are always collected regardless of current demand.
    lightocc_requested: bool,
    #[allow(clippy::type_complexity)]
    lightocc_job: Option<std::sync::mpsc::Receiver<(roblox_editor_render::lightocc::OccGrid, roblox_editor_render::lightocc::Kept, f32)>>,
    lightocc_kept: Option<roblox_editor_render::lightocc::Kept>,
    lightocc_stood: light_follow::Stood,
    lightocc_gathered_s: f32,
    lightocc_rest: f32,
    /// Lights drawn last frame (for the self-test and bench).
    pub drawn_lights: usize,
    /// Skybox irradiance per axis (+X, −X, +Y, −Y, +Z, −Z).
    pub sky_irr: [Vec3; 6],
    /// Studio's indoor environment (textures/sky/indoor512): its irradiance
    /// per axis, and whether its faces were looked for.
    pub indoor_irr: [Vec3; 6],
    indoor_tried: bool,
    /// The light particles, beams and trails take (round 26, effects.rs):
    /// this frame's terms, local lights, roof map and light grid.
    pub fx: roblox_editor_render::effects::SceneLight,
}

impl LightingState {
    /// Clears per-place skybox, lightgrid, and light caches when switching
    /// places while keeping one-time studio asset probes (`studs.dds` and
    /// `indoor512` irradiance) that stay resident on `Renderer`.
    pub(crate) fn reset_for_new_place(&mut self) {
        let studs_tried = self.studs_tried;
        let indoor_tried = self.indoor_tried;
        let indoor_irr = self.indoor_irr;
        *self = Self::default();
        self.studs_tried = studs_tried;
        self.indoor_tried = indoor_tried;
        self.indoor_irr = indoor_irr;
    }

    /// Updates document-id keys and remaps per-part lightgrid fidelity entries
    /// across a seamless Edit ↔ Server ↔ Client rekey without triggering a full
    /// from-scratch lightgrid/lightocc rebuild.
    pub(crate) fn rekey_doc(
        &mut self,
        new_doc_id: u64,
        surviving: &rustc_hash::FxHashMap<Ref, Ref>,
        scene_dirty: bool,
        scene_moved: bool,
    ) {
        if let Some((_, doc_id)) = self.lightgrid_key.as_mut() {
            *doc_id = new_doc_id;
        }
        if let Some((_, _, doc_id)) = self.lightocc_origin.as_mut() {
            *doc_id = new_doc_id;
        }
        if !self.lightgrid_meshes.is_empty() {
            let old = std::mem::take(&mut self.lightgrid_meshes);
            self.lightgrid_meshes.reserve(old.len());
            for (k, v) in old {
                if let Some(&nk) = surviving.get(&k) {
                    self.lightgrid_meshes.insert(nk, v);
                }
            }
        }
        if scene_dirty {
            self.lightgrid_dirty = true;
            self.lightocc_dirty = true;
        } else if scene_moved {
            self.lightgrid_moves = true;
            self.lightocc_dirty = true;
        }
    }
}

impl Game {
    /// Seamlessly transitions the viewport's `Scene`, `Renderer`, `DrawCache`,
    /// `LightCache`, `Effects`, lightgrid, and terrain from `old_doc` to the
    /// already-installed `self.doc` using `rekey_map` (`old_ref -> new_ref`).
    ///
    /// When `keep_old` is false, `old_doc` is dropped asynchronously off the
    /// main thread via `egui_wgpu::prewarm::drop_later`. When `keep_old` is
    /// true, `old_doc` is returned so the caller can retain it (e.g. as
    /// `PlaySession::saved_doc`).
    pub(crate) fn apply_rekeyed_document(
        &mut self,
        mut old_doc: roblox_editor_core::doc::Document,
        rekey_map: Option<rustc_hash::FxHashMap<Ref, Ref>>,
        keep_old: bool,
        host: &mut dyn crate::game::GameHost,
    ) -> Option<roblox_editor_core::doc::Document> {
        let _p = roblox_editor_core::bench::scope("scene_rekey");
        self.leave_opening(old_doc.id);
        let rekeyed = if let Some(map) = rekey_map.as_ref() {
            if let Some(res) = self.scene.rekey_and_diff(&mut old_doc, &mut self.doc, map) {
                self.draw_cache.rekey(&res.surviving, map, self.renderer.as_deref_mut());
                roblox_editor_render::skin::rekey_parts(map);
                if let Some(rend) = self.renderer.as_mut() {
                    rend.rekey_items(&res.surviving);
                }
                self.lighting.lights.rekey(&mut self.doc, map, res.lights);
                self.effects.rekey(&mut self.doc, map, res.effects);
                let scene_dirty = res.removed_any || res.changed_any;
                let scene_moved = res.moved_any;
                self.lighting.rekey_doc(self.doc.id, &res.surviving, scene_dirty, scene_moved);
                // Keep resident GPU terrain chunks when Terrain survived unchanged.
                if let Some((doc_id, terrain_ref, _)) = self.terrain_drawn.as_mut() {
                    if *doc_id == old_doc.id {
                        if let Some(&new_t) = map.get(terrain_ref) {
                            let same_grid = old_doc
                                .dom
                                .get_by_ref(*terrain_ref)
                                .zip(self.doc.dom.get_by_ref(new_t))
                                .is_some_and(|(a, b)| a.properties.ptr_eq(&b.properties));
                            *doc_id = self.doc.id;
                            *terrain_ref = new_t;
                            if !same_grid {
                                self.scene.terrain_dirty = true;
                            }
                        } else {
                            self.scene.terrain_dirty = true;
                        }
                    }
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if rekeyed {
            self.resume_opening();
        } else {
            self.scene = Default::default();
        }
        host.document_changed(&self.doc);
        if keep_old {
            Some(old_doc)
        } else {
            egui_wgpu::prewarm::drop_later(old_doc);
            None
        }
    }
}

impl Game {
    /// Studio's indoor environment cube (PrefilteredEnvIndoorTexture) and its
    /// irradiance (AmbientCube[6..11] before EnvironmentDiffuseScale), from
    /// PlatformContent textures/sky/indoor512_*.tex, once. Same face order and
    /// mirroring as the skybox (sync_sky).
    fn sync_indoor(&mut self) {
        if self.lighting.indoor_tried {
            return;
        }
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) else {
            return;
        };
        self.lighting.indoor_tried = true;
        let mut imgs = Vec::new();
        for f in ["bk", "dn", "ft", "lf", "rt", "up"] {
            let id = format!("{}{f}.tex", mech::ENV_INDOOR_FACES);
            let Some(img) = roblox_editor_core::assets::read_local_bytes(&id, None)
                .and_then(|b| roblox_editor_core::texture::decode(&b).ok())
            else {
                return;
            };
            imgs.push(img);
        }
        let max_indoor = if cfg!(target_arch = "wasm32") { (max_sky() / 2).min(512) } else { 2048 };
        let size = imgs.iter().map(|i| i.width.min(i.height)).min().unwrap_or(1).clamp(1, max_indoor);
        let fit = |img: &roblox_editor_core::texture::Rgba| -> Vec<u8> {
            if img.width == size && img.height == size {
                return img.pixels.clone();
            }
            let Some(src) = image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone()) else {
                return vec![0; (size * size * 4) as usize];
            };
            image::imageops::resize(&src, size, size, image::imageops::FilterType::Triangle).into_raw()
        };
        let flip = |mut px: Vec<u8>| -> Vec<u8> {
            let s = size as usize;
            for row in px.chunks_mut(s * 4) {
                for x in 0..s / 2 {
                    for c in 0..4 {
                        row.swap(x * 4 + c, (s - 1 - x) * 4 + c);
                    }
                }
            }
            px
        };
        let cube = [
            flip(fit(&imgs[3])),
            flip(fit(&imgs[4])),
            flip(fit(&imgs[5])),
            flip(fit(&imgs[1])),
            flip(fit(&imgs[0])),
            flip(fit(&imgs[2])),
        ];
        renderer.set_indoor(&rs.device, &rs.queue, size, &cube);
        self.lighting.indoor_irr = roblox_editor_render::lighting::sky_irradiance(&cube, size);
    }

    /// Each document resolves its own assets first. Only identical resolved
    /// bytes can join work that another document already requested.
    fn start_sky(&mut self, key: String, orient: Vec3) {
        let st = &mut self.lighting;
        let peers = self.play.iter().flat_map(|s| &s.client_windows)
            .map(|w| &*w.lighting)
            .filter_map(|other| {
                let (_, job) = other.sky_job.as_ref()?;
                (other.sky_files == st.sky_files).then_some(job)
            });
        let job = sky_work::Job::start(&st.sky_files, st.sky_base.clone(), orient, peers);
        st.sky_job = Some((key, job));
    }

    /// Resolve through the document and the same delivery/authorization
    /// path for both the visible sky and the place's ground.
    fn sky_files(&mut self, faces: &[String]) -> Option<Vec<std::sync::Arc<Vec<u8>>>> {
        let doc_dir = self
            .doc
            .path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf());
        // Every face's bytes first: queue all 6 downloads in parallel and wait
        // until none are pending before decoding.
        let mut bytes = Vec::new();
        let mut pending = false;
        for id in faces {
            match self.assets.content(id, doc_dir.as_deref()) {
                roblox_editor_core::assets::Fetch::Ready(b) => bytes.push(b),
                roblox_editor_core::assets::Fetch::Pending => pending = true,
                // (a preview's host may still bring a file that is missing now)
                roblox_editor_core::assets::Fetch::Unavailable(_) => {
                    pending |= roblox_editor_core::assets::preview_delivery::waiting(id, true);
                }
            }
        }
        (!pending).then_some(bytes)
    }

    fn sync_ground(&mut self) {
        use roblox_editor_core::embedded_assets::surround::ground;
        let running = roblox_editor_core::assets::scripts_running();
        let light = self.doc.find_child(self.doc.dom.root_ref(), "Lighting");
        let active = light.map(|l| roblox_editor_render::lighting::sky_child(&self.doc, l).unwrap_or(l))
            .and_then(|id| self.doc.dom.get_by_ref(id))
            .and_then(ground)
            .filter(|g| g.enabled);
        let Some(renderer) = self.renderer.as_mut() else { return };
        let Some(active) = active else {
            self.lighting.ground = None;
            renderer.set_ground_reflections(None, false);
            return;
        };
        let same = self.lighting.ground.as_ref().is_some_and(|g|
            g.running == running && g.legacy == active.legacy && g.faces.each_ref().map(String::as_str) == active.faces);
        if same && self.lighting.ground.as_ref().is_some_and(|g| !g.waiting && g.job.is_none()) {
            return;
        }
        if !same {
            renderer.set_ground_reflections(None, false);
            self.lighting.ground = Some(GroundState {
                faces: active.faces.map(str::to_owned), legacy: active.legacy, running, waiting: true, job: None,
            });
        }
        let Some(mut state) = self.lighting.ground.take() else { return };
        if state.waiting {
            if let Some(files) = self.sky_files(&state.faces) {
                state.waiting = false;
                if files.len() == state.faces.len() {
                    let peers = self.play.iter().flat_map(|s| &s.client_windows)
                        .filter_map(|w| w.lighting.ground.as_ref()?.job.as_ref());
                    state.job = Some(sky_work::GroundJob::start(files, state.legacy, peers));
                }
            }
        } else if let Some(job) = &state.job {
            match job.result() {
                Ok(levels) => {
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.set_ground_reflections(levels, state.legacy);
                    }
                    state.job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => state.job = None,
            }
        }
        self.lighting.ground = Some(state);
    }

    /// The skybox: the Sky's six faces (or Studio's default sky), uploaded
    /// when they change.
    fn sync_sky(&mut self) {
        self.sync_ground();
        // A prepared sky from the worker (decode, resize, flips and the
        // irradiance took ~145 ms on the main thread when Place A swapped skies).
        if let Some((key, job)) = &self.lighting.sky_job {
            match job.result() {
                Ok(done) => {
                    let key = key.clone();
                    self.lighting.sky_job = None;
                    if key == self.lighting.sky_key {
                        let done = done.map(|(base, orient, sky)| {
                            self.lighting.sky_base = Some(base);
                            self.lighting.sky_orient = orient;
                            sky
                        });
                        self.apply_sky(done);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.lighting.sky_job = None,
            }
        }
        let faces = roblox_editor_render::lighting::sky_faces(&self.doc);
        let orient = roblox_editor_render::lighting::sky_orientation(&self.doc);
        // Whether scripts run is part of the key: a local sky loaded in Edit
        // isn't place content in Play (assets::place_content_allowed).
        let key = format!("{}|{}", faces.join("|"), roblox_editor_core::assets::scripts_running());
        if key == self.lighting.sky_key && !self.lighting.sky_failed {
            // The same faces turned: turn the prepared ones again.
            let st = &mut self.lighting;
            if st.sky_base.is_some()
                && sky_turn_due(st.sky_orient, orient, st.sky_job.is_some(), st.sky_turned_at.map(roblox_editor_core::sim_clock::scenery_since))
            {
                st.sky_turned_at = Some(roblox_editor_core::sim_clock::scenery_now());
                self.start_sky(key, orient);
            }
            return;
        }
        let Some(bytes) = self.sky_files(&faces) else {
            self.lighting.sky_failed = true;
            // Until the first sky is here the gradient one stands in.
            if self.lighting.sky_key.is_empty() {
                self.lighting.sky_key = key;
                self.apply_sky(None);
            }
            return;
        };
        self.lighting.sky_key = key.clone();
        self.lighting.sky_failed = false;
        // Without a renderer nothing shows a sky (`--no-render`).
        if self.renderer.is_none() {
            self.lighting.sky_job = None;
            return;
        }
        // Play asks for Edit's faces again under a key of its own: the same
        // files turned the same way are on the GPU already.
        if self.lighting.sky_job.is_none()
            && self.lighting.sky_base.is_some()
            && self.lighting.sky_orient == orient
            && self.lighting.sky_shown.as_ref() == Some(&bytes)
        {
            return;
        }
        self.lighting.sky_base = None;
        self.lighting.sky_turned_at = Some(roblox_editor_core::sim_clock::scenery_now());
        if bytes.len() != 6 {
            self.lighting.sky_job = None;
            self.apply_sky(None);
            return;
        }
        self.lighting.sky_files = bytes;
        self.start_sky(key, orient);
    }

    /// A preview's host delivered `ids`. A sky that had stopped waiting for its
    /// files is asked for again once the last of them is here.
    pub(crate) fn retry_sky(&mut self, ids: &[u64]) {
        let here = |id| roblox_editor_core::studio_vfs::cached_rbx_asset(id).is_some();
        if let Some(state) = &mut self.lighting.ground {
            if sky_completed_by(&state.faces, ids, here) {
                state.waiting = true;
            }
        }
        if sky_completed_by(&roblox_editor_render::lighting::sky_faces(&self.doc), ids, here) {
            self.lighting.sky_failed = true;
        }
    }

    /// Puts a prepared sky (or, with None, the gradient sky) on the GPU.
    fn apply_sky(&mut self, sky: Option<sky_work::SharedCube>) {
        let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref())
        else {
            return;
        };
        let Some((size, cube, irr)) = sky else {
            renderer.set_sky(&rs.device, &rs.queue, 0, None);
            self.lighting.sky_shown = None;
            // The gradient sky: its colours, squared.
            let top = roblox_editor_render::lighting::sq(mech::SKY_GRADIENT_TOP);
            let hor = roblox_editor_render::lighting::sq(mech::SKY_GRADIENT_HORIZON);
            let side = (top + hor) * 0.5;
            self.lighting.sky_irr = [side, side, top, hor * 0.5, side, side];
            return;
        };
        renderer.set_view_sky(
            &rs.device, &rs.queue, size, cube, &self.lighting.sky_files, self.lighting.sky_orient,
        );
        self.lighting.sky_shown = Some(self.lighting.sky_files.clone());
        self.lighting.sky_irr = irr;
        let up = self.lighting.sky_irr[2];
        self.info(format!(
            "Sky: {size}px faces, light from above {:.3} {:.3} {:.3}",
            up.x, up.y, up.z
        ));
    }

    /// Keeps Studio's light grid (lightgrid.rs) around the camera: it moves
    /// as Studio's does (a chunk of hysteresis), and is rebuilt when it
    /// moved or parts / terrain changed (at most every LIGHTGRID_REFRESH_S):
    /// the parts in it and the terrain are gathered here, voxelized and lit
    /// on a worker, and uploaded when done; the GPU keeps the last one (with
    /// its own origin) meanwhile. Returns its globals entry (w 0 = none yet).
    fn sync_lightgrid(&mut self, lights: &[roblox_editor_render::render::LightRaw], sun: Vec3, shadows: bool, voxel_lights: bool, lit_beams: bool) -> [f32; 4] {
        // Without a renderer nothing samples the grid (`--no-render`).
        if self.renderer.is_none() {
            return [0.0; 4];
        }
        // Realistic parts use tiled lights, but lit beams sample the voxel
        // volume. Effects are submitted after lighting, so a newly visible
        // beam requests local patches on the next frame.
        let lights = if voxel_lights || lit_beams || roblox_editor_render::lighting::soft_style(&self.doc) { lights } else { &[] };
        let st = &mut self.lighting;
        if bytemuck::cast_slice::<_, u8>(&st.lightgrid_lights) != bytemuck::cast_slice::<_, u8>(lights) {
            st.lightgrid_lights = lights.to_vec();
            // With the voxels at hand only the local channel needs redoing
            // (a full build running brings its own lights; the ones after
            // are caught up when it lands).
            if st.lightgrid_occ.is_some() || st.lightgrid_job.is_some() {
                st.lightgrid_local_dirty = true;
            } else {
                st.lightgrid_dirty = true;
            }
        }
        if let Some(rx) = &st.lightgrid_local_job {
            match roblox_editor_core::sim_clock::job_recv(rx) {
                Ok((locals, upload, ms, here)) => {
                    if let Some(here) = here {
                        st.lightgrid_local_rest = light_follow::rest(here, ms as f32 / 1e3);
                    }
                    // (the worker's own time, in the bench as a call per job)
                    roblox_editor_core::bench::add("lightgrid_local_job", ms, 1);
                    // (no full build starts while this runs, so the grid it
                    // re-lit is still the one shown; if not, rebuild)
                    if st.lightgrid_shown == Some(locals.origin) {
                        if let (Some(renderer), Some(up)) = (self.renderer.as_mut(), upload) {
                            renderer.upload_lightgrid(up);
                        }
                        st.lightgrid_local_dirty = !locals.matches_lights(&st.lightgrid_lights);
                        st.lightgrid_locals = Some(locals);
                    } else {
                        st.lightgrid_dirty = true;
                    }
                    st.lightgrid_local_job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    st.lightgrid_local_job = None;
                    st.lightgrid_dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &st.lightgrid_job {
            match roblox_editor_core::sim_clock::job_recv(rx) {
                Ok((build, upload, ms, learnt, pending, here)) => {
                    if let Some(here) = here {
                        // (built on a worker: this thread asked and took the answer)
                        st.lightgrid_rest = light_follow::rest(st.lightgrid_gathered_s + here, ms as f32 / 1e3);
                    } else if cfg!(target_arch = "wasm32") {
                        let step = st.lightgrid_gathered_s + ms as f32 / 1e3;
                        st.lightgrid_step_s = Some(step);
                        st.lightgrid_rest = light_follow::rest(step, 0.0);
                    }
                    // (the upload was made ready on the job's thread: taking
                    // it here only queues copies for the next frame)
                    let _apply = roblox_editor_core::bench::scope("lt_grid_apply");
                    roblox_editor_core::bench::add("lightgrid_job", ms, 1);
                    // (hulls the job worked out; one still computing on the
                    // physics workers asks for another build later)
                    st.lightgrid_hull_boxes.extend(learnt);
                    if pending {
                        st.lightgrid_dirty = true;
                    }
                    if build.incremental {
                        st.lightgrid_cost = Some(st.lightgrid_gathered_s + ms as f32 / 1e3);
                    }
                    roblox_editor_core::bench::add(if build.incremental { "lightgrid_job_incremental" } else { "lightgrid_job_full" }, 0.0, 1);
                    let roblox_editor_render::lightgrid::GridBuild { grid, occ, locals, state, incremental, .. } = build;
                    st.lightgrid_state = Some(state);
                    if let Ok(points) = std::env::var("ROBLOX_EDITOR_LIGHTGRID_DEBUG") {
                        for point in points.split(';') {
                            let p: Vec<f32> = point.split(',').filter_map(|x| x.parse().ok()).collect();
                            if p.len() != 3 { continue; }
                            let pos = Vec3::new(p[0], p[1], p[2]);
                            let v = (pos * 0.25).floor().as_ivec3().to_array();
                            eprintln!("LIGHTGRID camera={:?} origin={:?} pos={:?} sky={:?}", self.cam.pos, grid.origin, pos, grid.sky_at(v));
                        }
                    }
                    if let (Some(renderer), Some(rs), Some(up)) = (self.renderer.as_mut(), self.render_state.as_ref(), upload) {
                        let grid = std::sync::Arc::new(grid);
                        renderer.upload_view_grid(&rs.device, up, &grid, &occ, &locals, incremental);
                        st.lightgrid_shown = Some(grid.origin);
                        // (the last grid's bytes are let go on the drop thread)
                        if let Some(old) = st.fx.grid.replace(grid) {
                            egui_wgpu::prewarm::drop_later(old);
                        }
                        st.lightgrid_local_dirty = !locals.matches_lights(&st.lightgrid_lights);
                        st.lightgrid_locals = Some(locals);
                    }
                    st.lightgrid_occ = Some(occ);
                    st.lightgrid_job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    st.lightgrid_job = None;
                    st.lightgrid_state = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        // Anchor the 3D lightgrid over scene geometry instead of flying it into
        // empty sky when the camera zooms high above (or below) the world: keep
        // `cam.pos` unchanged when inside the world's vertical span, and clamp
        // `y` to `[world_min_y, world_max_y]` (projecting XZ along the view ray
        // toward the looked-at surface) when outside so Soft local lights stay
        // lit at Studio-comparable zoom distances.
        let mut anchor = self.cam.pos;
        let (mut wy_min, mut wy_max) = self
            .scene
            .world_y_bounds()
            .unwrap_or((f32::INFINITY, f32::NEG_INFINITY));
        for l in &st.lightgrid_lights {
            let r = l.pos_range[3].max(0.0);
            wy_min = wy_min.min(l.pos_range[1] - r);
            wy_max = wy_max.max(l.pos_range[1] + r);
        }
        if wy_min <= wy_max {
            let clamped_y = anchor.y.clamp(wy_min, wy_max);
            if (clamped_y - anchor.y).abs() > 1e-3 {
                let fwd = self.cam.forward();
                let dy = clamped_y - anchor.y;
                if dy * fwd.y > 1e-4 {
                    let [nx, _, nz] = roblox_editor_render::lightgrid::dims();
                    let half_xz = (nx.min(nz) as f32 * 4.0) * 0.5;
                    let max_horiz = (half_xz * 0.65).max(dy.abs() * 1.5).min(1200.0);
                    let t = dy / fwd.y;
                    let dx = fwd.x * t;
                    let dz = fwd.z * t;
                    let hlen = (dx * dx + dz * dz).sqrt();
                    let scale = if hlen > max_horiz && hlen > 1e-3 { max_horiz / hlen } else { 1.0 };
                    anchor.x += dx * scale;
                    anchor.z += dz * scale;
                }
                anchor.y = clamped_y;
            }
        }
        let place = roblox_editor_render::lightgrid::follow(st.lightgrid_place, anchor);
        st.lightgrid_place = Some(place);
        let ch = roblox_editor_render::lightgrid::CHUNK;
        let origin = [place[0] * ch[0] as i32, place[1] * ch[1] as i32, place[2] * ch[2] as i32];
        // The sun channel follows the sun: rebuilt when it turns (as Studio
        // re-dirties its chunks' sun flag), quantised so a moving clock
        // doesn't rebuild every frame. No sun (GlobalShadows off, or no
        // light): the channel stays 255.
        let sun_key = if shadows { (sun * 512.0).round().as_ivec3().to_array() } else { [0; 3] };
        if st.lightgrid_sun != sun_key {
            st.lightgrid_sun = sun_key;
            st.lightgrid_dirty = true;
        }
        // (the build takes the sun as the key holds it: a rebuild for parts
        // alone then keeps the last build's sun channel instead of sweeping
        // it again for a sun a hair away)
        let sun = if shadows { (Vec3::from_array(sun_key.map(|v| v as f32)) / 512.0).normalize_or(sun) } else { sun };
        let key = (origin, self.doc.id);
        let moved = st.lightgrid_key != Some(key);
        let since = st.lightgrid_at.map(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32());
        let is_playing = self.play.is_some();
        let same = !moved && st.lightgrid_shown == Some(origin);
        let due = |pause: f32| since.is_none_or(|t| t >= pause);
        let stale = (st.lightgrid_dirty && due(st.lightgrid_pause(same, is_playing, false)))
            || (st.lightgrid_moves && due(st.lightgrid_pause(same, is_playing, true)));
        let run_grid = stale || (moved && (!cfg!(target_arch = "wasm32") || due(st.lightgrid_rest)));
        if run_grid && st.lightgrid_job.is_none() && st.lightgrid_local_job.is_none() {
            let _b = roblox_editor_core::bench::scope("lightgrid");
            let began = roblox_editor_core::time::Instant::now();
            // The terrain's share, read again only when the grid moved or
            // the terrain changed.
            let scope = roblox_editor_core::bench::scope("lg_terrain");
            if st.lightgrid_terrain.as_ref().is_none_or(|(o, _)| *o != origin) {
                let plane = self
                    .terrain_drawn
                    .as_ref()
                    .and_then(|(_, _, v)| roblox_editor_render::lightgrid::terrain_plane(v, origin))
                    .map(std::sync::Arc::new);
                st.lightgrid_terrain = Some((origin, plane));
            }
            let terrain = st.lightgrid_terrain.as_ref().and_then(|(_, p)| p.clone());
            drop(scope);
            let scope = roblox_editor_core::bench::scope("lg_gather");
            let [nx, ny, nz] = roblox_editor_render::lightgrid::dims();
            let lo = Vec3::new(origin[0] as f32, origin[1] as f32, origin[2] as f32) * 4.0;
            let hi = lo + Vec3::new(nx as f32, ny as f32, nz as f32) * 4.0;
            let pending_meshes = false;
            let hull_boxes = &st.lightgrid_hull_boxes;
            let geometries = &mut st.lightgrid_meshes;
            // Meshes whose hull boxes aren't known yet: (prim index, mesh,
            // fidelity, size). The worker works them out (a hull is computed
            // on the spot, which held the frame when the grid moved on to
            // many new meshes) before it builds, so the grid is the same.
            let mut unresolved: Vec<(usize, String, u32, Vec3)> = Vec::new();
            let mut index = 0usize;
            let mut gather = std::mem::take(&mut st.lightgrid_gather_scratch);
            gather.clear();
            self.scene.query_aabb(lo, hi, |idx, _| {
                gather.push(idx);
                true
            });
            gather.sort_unstable();
            let mut prims = Vec::with_capacity(gather.len());
            for &idx in &gather {
                let sp = &self.scene.parts[idx];
                let Some(p) = self.scene.grid_primitive(&self.doc, sp) else { continue };
                let mut boxes = None;
                if p.kind == roblox_editor_render::lightgrid::Kind::Mesh {
                    use crate::grid_mesh::GridMesh;
                    let geometry = geometries.entry(sp.r).or_insert_with(|| GridMesh::read(&self.doc, sp.r));
                    boxes = geometry.bounds(sp.size);
                    if let (GridMesh::Asset(fid), Some(mesh)) = (&*geometry, &sp.mesh_asset) {
                        if !cfg!(target_arch = "wasm32") {
                            let fid = *fid;
                            let scale = |unit: &Vec<(Vec3, Vec3)>| {
                                // Hull points scale per axis by Size, so their
                                // unit-size bounds do too (Size is positive).
                                unit.iter().map(|(lo, hi)| (*lo * sp.size, *hi * sp.size)).collect::<Vec<_>>()
                            };
                            if let Some(unit) = hull_boxes.get(&(mesh.id.clone(), fid)) {
                                boxes = Some(scale(unit));
                            // Don't poison the physics cache with a missing download.
                            } else if self.meshes.state(&mesh.id).is_some_and(|s| s.is_ok()) {
                                unresolved.push((index, mesh.id.clone(), fid, sp.size));
                            }
                        }
                    }
                }
                index += 1;
                prims.push((p, boxes));
            }
            let stands = gather.iter().map(|&at| &self.scene.parts[at]).filter(|part| part.light.is_some());
            st.lightgrid_stood.all_of(stands.map(|part| (part.r, part.xf)));
            gather.clear();
            st.lightgrid_gather_scratch = gather;
            // Everything the build below reads, bit for bit: the same inputs
            // give the same grid, so a part change that left them alone (a
            // recolour, a script touching a lamp) rebuilds nothing. The
            // local lights are kept up by their own path either way.
            drop(scope);
            let scope = roblox_editor_core::bench::scope("lg_inputs");
            let inputs_sig = {
                use std::hash::Hasher;
                let mut words = std::mem::take(&mut st.lightgrid_words);
                words.clear();
                let mut feed = |v: u32| words.push(v);
                for v in origin {
                    feed(v as u32);
                }
                feed(u32::from(shadows));
                for v in sun_key {
                    feed(v as u32);
                }
                for (i, (p, boxes)) in prims.iter().enumerate() {
                    if unresolved.binary_search_by_key(&i, |u| u.0).is_ok() {
                        // (not known yet: never the same as a build that knew it)
                        feed(u32::MAX - 1);
                    }
                    feed(p.kind as u32);
                    for v in p.size.to_array() {
                        feed(v.to_bits());
                    }
                    for v in p.rot {
                        feed(v.to_bits());
                    }
                    for v in p.pos.to_array() {
                        feed(v.to_bits());
                    }
                    feed(p.transparency.to_bits());
                    match boxes {
                        None => feed(u32::MAX),
                        Some(b) => {
                            feed(b.len() as u32);
                            for (lo, hi) in b {
                                for v in lo.to_array() {
                                    feed(v.to_bits());
                                }
                                for v in hi.to_array() {
                                    feed(v.to_bits());
                                }
                            }
                        }
                    }
                }
                let bytes: &[u8] = bytemuck::cast_slice(&words);
                let mut h1 = std::collections::hash_map::DefaultHasher::new();
                h1.write(bytes);
                let mut h2 = rustc_hash::FxHasher::default();
                h2.write(bytes);
                st.lightgrid_words = words;
                (h1.finish(), h2.finish(), prims.len())
            };
            let same_terrain = match (&terrain, &st.lightgrid_inputs) {
                (None, Some((_, None))) => true,
                (Some(a), Some((_, Some(b)))) => std::sync::Arc::ptr_eq(a, b),
                _ => false,
            };
            drop(scope);
            'build: {
            if unresolved.is_empty() && same_terrain && st.lightgrid_inputs.as_ref().is_some_and(|(k, _)| *k == inputs_sig) && st.lightgrid_shown == Some(origin) {
                roblox_editor_core::bench::add("lightgrid_unchanged", 0.0, 1);
                st.lightgrid_key = Some(key);
                st.lightgrid_at = Some(roblox_editor_core::sim_clock::scenery_now());
                st.lightgrid_dirty = pending_meshes;
                st.lightgrid_moves = false;
                break 'build;
            }
            st.lightgrid_inputs = Some((inputs_sig, terrain.clone()));
            let local_lights = lights.to_vec();
            // The last build's state, occupancy and local lights go to the
            // job (no local job runs alongside one, so nothing else needs
            // them meanwhile); it builds on them when only parts changed.
            // When the grid moved on, drop the old multi-MB voxel state on
            // the drop thread: dropping it here stalled a teleport frame
            // for 10–12 ms.
            let kept = match (st.lightgrid_state.take(), st.lightgrid_occ.take(), st.lightgrid_locals.take()) {
                (Some(s), Some(o), Some(l)) if st.lightgrid_shown == Some(origin) => Some((s, o, l)),
                old => {
                    egui_wgpu::prewarm::drop_later(old);
                    None
                }
            };
            if kept.is_none() {
                // (why a build starts from scratch: the grid moved on, or
                // there is no last build; the job's own full builds less
                // these changed terrain or GlobalShadows)
                roblox_editor_core::bench::add(if st.lightgrid_shown.is_some_and(|o| o != origin) { "lightgrid_full_moved" } else { "lightgrid_full_first" }, 0.0, 1);
            }
            let (tx, rx) = std::sync::mpsc::channel();
            // In a browser a few changed parts are worked out here between two
            // frames; all else, or parts that take longer, on a worker.
            #[cfg(target_arch = "wasm32")]
            let kept = {
                let small = same_terrain && st.lightgrid_built_sun == sun_key;
                let small = small && st.lightgrid_step_s.is_none_or(|took| took <= mech::LIGHTGRID_STEP_S);
                if kept.is_none() || small {
                    kept
                } else {
                    egui_wgpu::prewarm::drop_later(kept);
                    None
                }
            };
            st.lightgrid_built_sun = sun_key;
            #[cfg(target_arch = "wasm32")]
            if kept.is_none() {
                if st.lightgrid_shown != Some(origin) {
                    st.lightgrid_step_s = None;
                }
                let scenery = roblox_editor_render::lightgrid::apart::Scenery { origin, prims, terrain, shadows, sun, lights: local_lights };
                roblox_editor_core::task::spawn_local(async move {
                    let t0 = roblox_editor_core::time::Instant::now();
                    let (mut build, here) = roblox_editor_render::lightgrid::apart::build(scenery).await;
                    let upload = roblox_editor_render::lightgrid_gpu::GridUpload::of_build_for(None, &mut build);
                    let _ = tx.send((build, Some(upload), t0.elapsed().as_secs_f64() * 1e3, Vec::new(), false, Some(here)));
                });
                st.lightgrid_job = Some(rx);
                st.lightgrid_key = Some(key);
                st.lightgrid_at = Some(roblox_editor_core::sim_clock::scenery_now());
                st.lightgrid_dirty = pending_meshes;
                st.lightgrid_moves = false;
                st.lightgrid_gathered_s = began.elapsed().as_secs_f32();
                break 'build;
            }
            let mut prims = prims;
            // (the GPU-ready bytes are written on the job's thread too; on
            // OpenGL, pack CPU bytes instead of touching wgpu::Device off-thread
            // so the worker never contends on wgpu-hal's 1 s WGL context lock)
            let staging = self.render_state.as_ref().map(|rs| {
                (!roblox_editor_render::gpu_caps::single_context_backend(&rs.device)).then(|| rs.device.clone())
            });
            let _ = roblox_editor_core::task::spawn_named("lightgrid-build", move || {
                // (no new GPU work once the process exits; render_thread::quiesce)
                let Some(_gpu) = roblox_editor_render::render_thread::gpu_work() else { return };
                let staging = staging;
                let t0 = roblox_editor_core::time::Instant::now();
                // The hull boxes the gather didn't know, as it worked them out.
                let mut pending = false;
                let mut learnt: Vec<((String, u32), Vec<(Vec3, Vec3)>)> = Vec::new();
                for (i, id, fid, size) in unresolved {
                    let unit = match learnt.iter().find(|l| l.0 .0 == id && l.0 .1 == fid) {
                        Some(l) => Some(l.1.clone()),
                        None => match roblox_editor_physics::collision::hulls(&id, fid) {
                            roblox_editor_physics::collision::Lookup::Ready(hulls) => {
                                let unit: Vec<(Vec3, Vec3)> = hulls.iter().filter_map(|h| {
                                    let first = *h.first()?;
                                    Some(h.iter().fold((first, first), |(lo, hi), v| (lo.min(*v), hi.max(*v))))
                                }).collect();
                                learnt.push(((id.clone(), fid), unit.clone()));
                                Some(unit)
                            }
                            roblox_editor_physics::collision::Lookup::Pending => {
                                pending = true;
                                None
                            }
                            roblox_editor_physics::collision::Lookup::Unavailable => None,
                        },
                    };
                    if let Some(unit) = unit {
                        // Hull points scale per axis by Size, so their
                        // unit-size bounds do too (Size is positive).
                        prims[i].1 = Some(unit.iter().map(|(lo, hi)| (*lo * size, *hi * size)).collect());
                    }
                }
                let mut build = roblox_editor_render::lightgrid::build_grid(origin, &prims, terrain, shadows, sun, &local_lights, kept);
                let upload = staging.map(|d| roblox_editor_render::lightgrid_gpu::GridUpload::of_build_for(d.as_ref(), &mut build));
                let _ = tx.send((build, upload, t0.elapsed().as_secs_f64() * 1e3, learnt, pending, None));
            });
            st.lightgrid_job = Some(rx);
            st.lightgrid_key = Some(key);
            st.lightgrid_at = Some(roblox_editor_core::sim_clock::scenery_now());
            st.lightgrid_dirty = pending_meshes;
            st.lightgrid_moves = false;
            st.lightgrid_gathered_s = began.elapsed().as_secs_f32();
            }
        }
        // Lights changed, voxels didn't: re-light the boxes of the lights
        // that changed now, or the whole channel on a worker when they're big.
        // Only one job can publish a grid at a time, including a full rebuild.
        // (a browser rests between two updates as the last one cost)
        let local_ready = st.lightgrid_local_at.is_none_or(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32() >= st.lightgrid_local_rest);
        if st.lightgrid_local_dirty && local_ready && st.lightgrid_local_job.is_none() && st.lightgrid_job.is_none() {
            if let (Some(occ), Some(locals)) = (st.lightgrid_occ.clone(), st.lightgrid_locals.as_mut()) {
                if Some(locals.origin) == st.lightgrid_shown {
                    let _b = roblox_editor_core::bench::scope("lightgrid_local");
                    st.lightgrid_local_at = Some(roblox_editor_core::sim_clock::scenery_now());
                    let began = roblox_editor_core::time::Instant::now();
                    match locals.update(&occ, &st.lightgrid_lights, mech::LIGHTGRID_LOCAL_PATCH_MAX) {
                        Ok(patches) => {
                            if let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                                renderer.upload_lightgrid(roblox_editor_render::lightgrid_gpu::GridUpload::of_patches(&rs.device, &patches));
                            }
                            st.lightgrid_local_dirty = false;
                            if cfg!(target_arch = "wasm32") {
                                st.lightgrid_local_rest = light_follow::rest(began.elapsed().as_secs_f32(), 0.0);
                            }
                        }
                        #[cfg(target_arch = "wasm32")]
                        Err(()) => {
                            let lights = st.lightgrid_lights.clone();
                            let (tx, rx) = std::sync::mpsc::channel();
                            roblox_editor_core::task::spawn_local(async move {
                                use roblox_editor_render::lightgrid_gpu::{GridRegion, GridUpload};
                                let ((locals, channel), here) = roblox_editor_render::lightgrid::apart::lamps(occ, lights).await;
                                let upload = GridUpload::new_bytes(&[GridRegion::local_channel(&locals, &channel)]);
                                let _ = tx.send((locals, Some(upload), began.elapsed().as_secs_f64() * 1e3, Some(here)));
                            });
                            st.lightgrid_local_job = Some(rx);
                            st.lightgrid_local_dirty = false;
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        Err(()) => {
                            // The same update on a worker (it keeps the
                            // lights' fields), handed back with its patches.
                            let lights = st.lightgrid_lights.clone();
                            let mut locals = st.lightgrid_locals.take().expect("locals");
                            let staging = self.render_state.as_ref().map(|rs| {
                                (!roblox_editor_render::gpu_caps::single_context_backend(&rs.device)).then(|| rs.device.clone())
                            });
                            let (tx, rx) = std::sync::mpsc::channel();
                            let _ = roblox_editor_core::task::spawn_named("lightgrid-build", move || {
                                let Some(_gpu) = roblox_editor_render::render_thread::gpu_work() else { return };
                                let staging = staging;
                                let t0 = roblox_editor_core::time::Instant::now();
                                let patches = locals.update(&occ, &lights, usize::MAX).unwrap_or_default();
                                let upload = staging.map(|d| roblox_editor_render::lightgrid_gpu::GridUpload::of_patches_for(d.as_ref(), &patches));
                                let _ = tx.send((locals, upload, t0.elapsed().as_secs_f64() * 1e3, None));
                            });
                            st.lightgrid_local_job = Some(rx);
                            st.lightgrid_local_dirty = false;
                        }
                    }
                }
            }
        }
        match st.lightgrid_shown {
            Some(o) => [o[0] as f32, o[1] as f32, o[2] as f32, mech::LIGHTGRID_NORMAL_OFFSET],
            None => [0.0; 4],
        }
    }

    /// Rebuilds the grid of what blocks local lights (lightocc.rs) when the
    /// camera moved it on, the LightingStyle changed its voxels, or parts
    /// changed (as soon as the last update's cost allows): the parts in it are
    /// gathered here and the grid follows on a worker; the GPU keeps the
    /// last one (with its own origin) until the new one arrives. Returns its
    /// globals entry (w 0 = no grid yet, or no shadowed light to block).
    fn sync_lightocc(&mut self, lights: &[roblox_editor_render::render::LightRaw]) -> [f32; 4] {
        if self.renderer.is_none() {
            return [0.0; 4];
        }
        let st = &mut self.lighting;
        // A room can draw all its faces in one frame. Finish any occupancy
        // update it requested even if its lamps are outside the next view.
        if let Some(rx) = &st.lightocc_job {
            match roblox_editor_core::sim_clock::job_recv(rx) {
                Ok((grid, kept, worked)) => {
                    st.lightocc_kept = Some(kept);
                    let web = cfg!(target_arch = "wasm32");
                    let gathered = st.lightocc_gathered_s;
                    st.lightocc_rest = if web { light_follow::rest(gathered + worked, 0.0) } else { light_follow::rest(gathered, worked) };
                    let _apply = roblox_editor_core::bench::scope("lt_occ_apply");
                    if let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                        renderer.set_view_lightocc(&rs.device, &rs.queue, grid.data);
                        st.lightocc_shown = Some((grid.origin, grid.voxel));
                    }
                    st.lightocc_job = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => st.lightocc_job = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let soft = roblox_editor_render::lighting::soft_style(&self.doc);
        st.lightocc_requested = !soft && lights.iter().any(|l| l.extra[2] > 0.5);
        if !st.lightocc_requested {
            return [0.0; 4];
        }
        let voxel = roblox_editor_render::lightocc::voxel_size(soft);
        let prev_origin = st
            .lightocc_origin
            .filter(|&(_, v, id)| v == voxel && id == self.doc.id)
            .map(|(o, _, _)| o);
        let origin = roblox_editor_render::lightocc::origin_for_with_prev(prev_origin, self.cam.pos, self.cam.forward(), voxel);
        let key = (origin, voxel, self.doc.id);
        let moved = st.lightocc_origin != Some(key);
        let rested = st.lightocc_at.is_none_or(|t| roblox_editor_core::sim_clock::scenery_since(t).as_secs_f32() >= st.lightocc_pause());
        let run_occ = (moved || st.lightocc_dirty) && (rested || (moved && !cfg!(target_arch = "wasm32")));
        if run_occ && st.lightocc_job.is_none() {
            let _b = roblox_editor_core::bench::scope("lightocc");
            let began = roblox_editor_core::time::Instant::now();
            let hosts = st.lights.hosts(&mut self.doc);
            let (lo, hi) = roblox_editor_render::lightocc::Gathered::bounds(origin, voxel);
            use roblox_editor_render::lightocc::{Shape, Solid, SolidMesh};
            let mut shapes = Vec::new();
            let mut stands = Vec::new();
            self.scene.query_aabb(lo, hi, |_, sp| {
                if sp.draw.alpha < mech::LIGHTOCC_MIN_ALPHA || hosts.contains(&sp.r) {
                    return true;
                }
                stands.push((sp.r, sp.xf));
                if let Some(a) = sp.mesh_asset.as_ref() {
                    if let Some(tris) = roblox_editor_core::assets::mesh_triangles(&a.id) {
                        shapes.push(((sp.r, 0), Shape::Mesh(SolidMesh {
                            pos: sp.draw.xf.pos,
                            rot: sp.draw.xf.rot,
                            scale: sp.draw.size,
                            tris,
                        })));
                    }
                } else if sp.draw.custom_mesh.is_some() {
                    // CSG Unions: voxelize each PhysicalConfigData convex hull individually
                    // so hollow arches/doorways stay open while solid walls block local lights.
                    if let Some(geom) = roblox_editor_physics::physics_mesh::of_part(&self.doc, sp.r) {
                        match geom {
                            roblox_editor_physics::physics_mesh::Geometry::Block => {
                                shapes.push(((sp.r, 0), Shape::Solid(Solid {
                                    pos: sp.draw.xf.pos,
                                    rot: sp.draw.xf.rot,
                                    half: sp.draw.size * 0.5,
                                    fill: 1.0,
                                })));
                            }
                            roblox_editor_physics::physics_mesh::Geometry::Pieces(p) => {
                                let init = roblox_editor_render::scene::vec3_of(self.doc.prop(sp.r, "InitialSize"))
                                    .unwrap_or(sp.draw.size);
                                let sc = roblox_editor_physics::physics_mesh::scale(init, sp.draw.size);
                                for (at, h) in p.hulls.iter().enumerate() {
                                    let h_lo = h.lo * sc;
                                    let h_hi = h.hi * sc;
                                    let half = ((h_hi - h_lo) * 0.5).max(Vec3::splat(0.05));
                                    let center = (h_lo + h_hi) * 0.5;
                                    shapes.push(((sp.r, at as u32), Shape::Solid(Solid {
                                        pos: sp.draw.xf.pos + sp.draw.xf.rot * center,
                                        rot: sp.draw.xf.rot,
                                        half,
                                        fill: if h.flat { 0.75 } else { 0.85 },
                                    })));
                                }
                            }
                        }
                    }
                } else {
                    shapes.push(((sp.r, 0), Shape::Solid(Solid {
                        pos: sp.draw.xf.pos,
                        rot: sp.draw.xf.rot,
                        half: sp.draw.size * 0.5,
                        fill: roblox_editor_render::lightocc::fill_of(sp.draw.mesh),
                    })));
                }
                true
            });
            st.lightocc_stood.all_of(stands.into_iter());
            let gathered = roblox_editor_render::lightocc::Gathered { origin, voxel, shapes };
            let kept = st.lightocc_kept.take();
            let (tx, rx) = std::sync::mpsc::channel();
            let follow = move |pace: roblox_editor_core::asset_work::Pace| async move {
                let (grid, kept) = roblox_editor_render::lightocc::Kept::follow(kept, gathered, &pace).await;
                let _ = tx.send((grid, kept, pace.worked().as_secs_f32()));
            };
            // (a browser has no thread for it: a slice between two frames at a time)
            #[cfg(target_arch = "wasm32")]
            roblox_editor_core::task::spawn_local(async move {
                follow(roblox_editor_core::asset_work::Pace::in_slices(roblox_editor_core::asset_work::SLICE)).await
            });
            #[cfg(not(target_arch = "wasm32"))]
            let _ = roblox_editor_core::task::spawn_named("lightgrid-build", move || {
                roblox_editor_core::asset_work::finish(follow(roblox_editor_core::asset_work::Pace::unbroken()));
            });
            st.lightocc_gathered_s = began.elapsed().as_secs_f32();
            st.lightocc_job = Some(rx);
            st.lightocc_origin = Some(key);
            st.lightocc_at = Some(roblox_editor_core::sim_clock::scenery_now());
            st.lightocc_dirty = false;
        }
        match st.lightocc_shown {
            Some((o, v)) => [o[0] as f32, o[1] as f32, o[2] as f32, v],
            None => [0.0; 4],
        }
    }

    /// Legacy surface atlas (studs, weld, inlet, universal), packed with its
    /// pre-authored DDS mipmaps: R = plastic/diffuse AO, G/B = plastic/normal
    /// bevel xy (DXT5nm A/G), A = legacy studs.dds baked diffuse (also used as
    /// fallback when plastic/*.dds are absent). Isolated players can generate
    /// a surface atlas when the host has no Studio installation.
    fn sync_studs(&mut self) {
        if std::mem::replace(&mut self.lighting.studs_tried, true) {
            return;
        }
        let decode_opt = |rel: &str| {
            roblox_editor_core::assets::read_studio_file(rel).and_then(|bytes| {
                roblox_editor_core::texture::decode_dds_mips(&bytes)
                    .ok()
                    .filter(|m| !m.is_empty())
            })
        };
        let plastic_diff = decode_opt("PlatformContent/pc/textures/plastic/diffuse.dds");
        let plastic_norm = decode_opt("PlatformContent/pc/textures/plastic/normal.dds");
        let legacy_studs = decode_opt("PlatformContent/pc/textures/studs.dds");
        let Some(base_mips) = plastic_diff.as_ref().or(legacy_studs.as_ref()) else {
            if roblox_editor_core::offline::enabled() {
                if let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                    let atlas = crate::preview::surfaces::atlas();
                    renderer.set_studs(&rs.device, &rs.queue, atlas.width, atlas.height, &atlas.pixels);
                }
            }
            return;
        };
        let mut packed = Vec::with_capacity(base_mips.len());
        for (lvl, base) in base_mips.iter().enumerate() {
            let n = (base.width * base.height) as usize;
            let norm = plastic_norm
                .as_ref()
                .and_then(|m| m.get(lvl))
                .filter(|m| m.width == base.width && m.height == base.height);
            let leg = legacy_studs
                .as_ref()
                .and_then(|m| m.get(lvl))
                .filter(|m| m.width == base.width && m.height == base.height);
            let mut pixels = vec![128u8; n * 4];
            for i in 0..n {
                let o = i * 4;
                let r = base.pixels[o];
                let (nx, ny) = match norm {
                    Some(nm) => (nm.pixels[o + 3], nm.pixels[o + 1]),
                    None => (128, 128),
                };
                let a = leg.map_or(r, |lg| lg.pixels[o]);
                pixels[o] = r;
                pixels[o + 1] = nx;
                pixels[o + 2] = ny;
                pixels[o + 3] = a;
            }
            packed.push(roblox_editor_core::texture::Rgba {
                width: base.width,
                height: base.height,
                pixels,
            });
        }
        if let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
            renderer.set_studs_mips(&rs.device, &rs.queue, &packed);
        }
    }

    /// This frame's lighting: shader constants, local lights, and whether
    /// to draw the sun's shadow map.
    pub fn frame_lighting(
        &mut self,
        rect: Rect,
    ) -> (
        roblox_editor_render::render::Globals,
        roblox_editor_render::postfx::PostFxParams,
        Vec<roblox_editor_render::render::LightRaw>,
        bool,
        [roblox_editor_render::sun_shadow::Cascade; roblox_editor_render::sun_shadow::CASCADES],
    ) {
        let quality = self.quality_profile();
        // Scripts read the preview's level (the host's or the in-game
        // menu's) as UserGameSettings.SavedQualityLevel.
        // Automatic while neither of them chose one.
        if let Some(profile) = self.preview_quality.filter(|_| self.page_quality.is_none()) {
            roblox_editor_core::graphics_quality::set(Some(profile.level()));
        }
        self.frame_lighting_opts(rect, true, quality, self.env_probe.draws(), self.effects.has_lit_beams())
    }

    /// A small live edit-mode monitor. Does not advance simulation, effects or terrain.
    pub fn camera_monitor(&mut self, camera: roblox_editor_render::camera::Camera, slot: u64) -> Option<egui::TextureId> {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(480.0, 270.0));
        let original = std::mem::replace(&mut self.cam, camera);
        let quality = Some(roblox_editor_render::quality::Profile::at(3));
        let (globals, postfx, lights, _, sun_cascades) = self.frame_lighting_opts(rect, false, quality, false, false);
        let camera = std::mem::replace(&mut self.cam, original);
        self.renderer.as_mut()?.render_monitor(self.render_state.as_ref()?, slot, [480, 270], &Frame {
            globals, postfx, quality, cull_view_proj: camera.view_proj(rect),
            fov_y: camera.fov_deg.to_radians(), lights: &lights, shadows: false,
            reflection_camera: None,
            immediate_shadows: false, sun_cascades, lines: &[], sky: true,
            water: self.water_waves, clouds: None, probe: None, wireframe: false,
        })
    }

    fn frame_lighting_opts(
        &mut self,
        rect: Rect,
        sync_grids: bool,
        quality: Option<roblox_editor_render::quality::Profile>,
        draws_room: bool,
        lit_beams: bool,
    ) -> (
        roblox_editor_render::render::Globals,
        roblox_editor_render::postfx::PostFxParams,
        Vec<roblox_editor_render::render::LightRaw>,
        bool,
        [roblox_editor_render::sun_shadow::Cascade; roblox_editor_render::sun_shadow::CASCADES],
    ) {
        if sync_grids {
            {
                let _s = roblox_editor_core::bench::scope("lt_sky");
                self.sync_sky();
            }
            {
                let _s = roblox_editor_core::bench::scope("lt_indoor");
                self.sync_indoor();
            }
            self.sync_studs();
        }
        let planes = roblox_editor_render::render::frustum(self.cam.view_proj(rect));
        let lt_gather = roblox_editor_core::bench::scope("lt_gather");
        let voxel_lights = Self::voxel_lights(quality);
        // Only the camera submitting this room may gather its off-camera
        // lamps. Other views need their full set of visible lights.
        let mut lights = self.lighting.lights.gather(&mut self.doc, &self.cam, &|c, r| {
            roblox_editor_render::render::sphere_visible(&planes, c, r) || draws_room && self.env_probe.lit_from(c, r)
        }, voxel_lights);
        drop(lt_gather);
        if sync_grids {
            self.lighting.drawn_lights = lights.len();
        }
        let skybox = self.renderer.as_ref().is_some_and(|r| r.sky_size > 0);
        let mut fl = roblox_editor_render::lighting::globals(
            &self.doc,
            &self.cam,
            rect,
            lights.len(),
            skybox,
            &self.lighting.sky_irr,
            &self.lighting.indoor_irr,
        );
        // Blur the viewport behind the disconnect modal while kicked.
        if self.play.as_ref().is_some_and(|s| s.game.kicked.is_some()) {
            fl.postfx.blur_size = fl.postfx.blur_size.max(20.0);
        }
        if let Some(profile) = quality {
            fl.globals.perf[0] = profile.detail();
            fl.globals.perf[3] = 1.0;
            fl.postfx.post_fx_tier = profile.post_fx_tier();
            if !profile.depth_of_field() {
                fl.globals.dof = [0.0; 4];
                fl.postfx.dof = [0.0; 4];
            }
            if !profile.sun_rays() {
                fl.postfx.sun_rays_enabled = false;
            }
        }
        let shadow_divisor = quality.map_or_else(
            || [1, 2, 0][roblox_editor_core::roblox_editor_settings::performance_choice("shadows")],
            |profile| profile.shadow_tile_divisor(),
        );
        let grid_sun = fl.shadows && (shadow_divisor != 0 || quality.is_some());
        if shadow_divisor == 0 {
            fl.shadows = false;
            fl.globals.bloom[2] = 0.0;
        }
        if shadow_divisor == 0 {
            for light in &mut lights { light.extra[3] = light.extra[3].min(-1.0); }
        }
        if quality.map_or_else(
            || roblox_editor_core::roblox_editor_settings::performance_choice("bloom") == 1,
            |profile| !profile.bloom(),
        ) {
            fl.globals.cc_tint[3] = 0.0;
            fl.globals.bloom[1] = -1.0;
            fl.postfx.bloom_allowed = false;
        }
        if sync_grids {
            fl.globals.lightgrid = self.sync_lightgrid(&lights, fl.sun_true, grid_sun, voxel_lights, lit_beams);
            // A quality change can stop using the occupancy grid while a
            // worker from the preceding frame is still returning its data.
            fl.globals.lightocc = {
                let _s = roblox_editor_core::bench::scope("lt_occ");
                self.sync_lightocc(if voxel_lights { &[] } else { &lights })
            };
        } else {
            fl.globals.lightgrid = match self.lighting.lightgrid_shown {
                Some(o) => [o[0] as f32, o[1] as f32, o[2] as f32, mech::LIGHTGRID_NORMAL_OFFSET],
                None => [0.0; 4],
            };
            fl.globals.lightocc = if voxel_lights {
                [0.0; 4]
            } else {
                match self.lighting.lightocc_shown {
                    Some((o, v)) => [o[0] as f32, o[1] as f32, o[2] as f32, v],
                    None => [0.0; 4],
                }
            };
        }

        // Terrain.Clouds' sun cover (clouds.rs): it softens and dims the sun
        // (shader.wgsl reads it from outdoor.w) and scales particle/beam
        // sunlight before effects::SceneLight is populated.
        let cover = roblox_editor_render::clouds::sun_cover(quality.is_none_or(|p| p.clouds())
            && roblox_editor_render::clouds::look(&self.doc).is_some());
        fl.globals.outdoor[3] = cover;
        fl.shadow_softness = roblox_editor_render::clouds::shadow_softness(fl.shadow_softness, cover);

        {
            // The effects' light (effects::SceneLight): the same terms.
            let g = &fl.globals;
            let v3 = |a: [f32; 4]| Vec3::new(a[0], a[1], a[2]);
            let fx = &mut self.lighting.fx;
            fx.ambient = v3(g.ambient);
            fx.outdoor = v3(g.outdoor);
            // (at night the light is the moon, which lights particles
            // brighter than parts: effects::SceneLight::sun)
            let moon = g.fog[3] < 0.5;
            fx.sun = v3(g.sun_color)
                * g.sun_dir[3]
                * cover
                * if moon { mech::FX_MOON_PER_BRIGHTNESS / mech::MOON_IRRADIANCE_PER_BRIGHTNESS } else { 1.0 };
            fx.soft = g.sun_color[3] > 0.5;
            fx.env = g.env.iter().map(|e| v3(*e)).sum::<Vec3>() / 6.0;
            fx.lights.clone_from(&lights);
        }
        // The camera in the Terrain's water: Studio fogs the view toward the
        // lit WaterColor (fog.z 2 = the underwater curve, docs/MECHANICS.md
        // "Underwater"); the shader lights the colour.
        if let Some((_, _, v)) = self.terrain_drawn.as_ref() {
            if v.under_drawn_water(self.cam.pos.to_array()) {
                let rgb = self.terrain_water_look.map(|l| l.0).unwrap_or(mech::WATER_COLOR_DEFAULT);
                fl.globals.fog[0] = mech::UNDERWATER_FOG[0];
                fl.globals.fog[1] = mech::UNDERWATER_FOG[1];
                fl.globals.fog[2] = 2.0;
                fl.globals.fog_color = roblox_editor_render::lighting::sq(rgb).extend(1.0).to_array();
            }
        }
        // The sun's shadow cascades (sun_shadow.rs), around this camera.
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let tan_y = (self.cam.fov_deg.to_radians() * 0.5).tan();
        let mut cascades = roblox_editor_render::sun_shadow::cascades(
            self.cam.pos,
            self.cam.forward(),
            [tan_y * aspect, tan_y],
            fl.sun,
            fl.shadow_softness,
        );
        let atlas_scale = self.renderer.as_ref().map_or(1, |r| r.sun_shadow_scale());
        if atlas_scale > 1 {
            cascades[0] = cascades[0].on_larger_tile();
        }
        if shadow_divisor > 1 {
            cascades = cascades.map(|cascade| cascade.on_smaller_tile(shadow_divisor));
        }
        // Snap the near map of a lower quality level, or of the smaller atlas
        // of the web and of mobile, before deriving both caster and receiver
        // matrices.
        if shadow_divisor.max(atlas_scale) > 1 {
            self.lighting.near_map_at = cascades[0].stabilize_xy(atlas_scale, self.lighting.near_map_at);
        }
        if let Some(renderer) = &self.renderer {
            cascades[0] = renderer.near_shadow_map(cascades[0]);
        }
        (fl.globals.sun_casc, fl.globals.sun_sphere, fl.globals.sun_rect) = roblox_editor_render::sun_shadow::uniforms(&cascades, atlas_scale);
        (fl.globals, fl.postfx, lights, fl.shadows, cascades)
    }
}

/// Whether the parts and the Terrain read the sun's shadow maps. In Soft
/// without PrioritizeLightingQuality they take the sun from the light grid
/// (`sun_visibility_with_voxel` in shader.wgsl), but for the simple shader of
/// the lower levels. Lit signs and Beams read the maps in every style
/// (`gui_lit_color` and `beam_light` in world.wgsl), so a frame leaves the
/// maps out only without any of them.
fn surfaces_read_sun_maps(globals: &roblox_editor_render::render::Globals) -> bool {
    globals.env_spec[2] > 0.5 || globals.perf[0] < 1.5
}

/// A part waiting to be resolved: where it was, since which frame
/// (`TextureCache::frame`), and whether it is not drawn yet, or not with
/// all its mesh and textures.
#[derive(Clone, Copy)]
struct Turn {
    pos: Vec3,
    r: Ref,
    since: u64,
    unfinished: bool,
}

/// The order a frame's parts are resolved in: a third of the time each goes
/// to the nearest, to the nearest unfinished ones, and to those that wait
/// longest. The three take turns at beginning a frame, and what begins it gets
/// one part however long that takes. By distance alone, parts near the camera that change every frame (an
/// animated creature) took the whole budget every frame, and what was still
/// loading behind them never got its turn.
struct Turns {
    /// Nearest first.
    list: Vec<Option<Turn>>,
    /// Indices into `list`: all of it, the unfinished, and the longest
    /// waiting first; each then nearest first.
    orders: [Vec<u32>; 3],
    /// How far each order has got.
    at: [usize; 3],
    spent: [std::time::Duration; 3],
    /// The order whose part is being resolved, and since when.
    now: Option<(usize, std::time::Duration)>,
    /// The order that begins this frame, until it has.
    first: Option<usize>,
}

impl Turns {
    /// `round` counts the frames that resolve parts.
    fn new(list: Vec<Turn>, round: usize) -> Self {
        let nearest: Vec<u32> = (0..list.len() as u32).collect();
        let unfinished = nearest.iter().copied().filter(|&i| list[i as usize].unfinished).collect();
        let mut oldest = nearest.clone();
        oldest.sort_by_key(|&i| list[i as usize].since);
        Self {
            list: list.into_iter().map(Some).collect(),
            orders: [nearest, unfinished, oldest],
            at: [0; 3],
            spent: Default::default(),
            now: None,
            first: Some(round % 3),
        }
    }

    fn len(&self) -> usize {
        self.list.len()
    }

    fn iter(&self) -> impl Iterator<Item = &Turn> {
        self.list.iter().flatten()
    }

    /// The next part to resolve, `elapsed` into this frame's `budget`. None:
    /// the budget is used up, or nothing is left.
    fn next(&mut self, elapsed: std::time::Duration, budget: Option<std::time::Duration>) -> Option<Turn> {
        if let Some((order, from)) = self.now.take() {
            self.spent[order] += elapsed.saturating_sub(from);
        }
        let first = self.first.take();
        if first.is_none() && budget.is_some_and(|b| elapsed >= b) {
            return None;
        }
        let mut turn_of = [0, 1, 2];
        turn_of.sort_by_key(|&o| (first.is_some_and(|f| f != o), self.spent[o]));
        for order in turn_of {
            while let Some(&i) = self.orders[order].get(self.at[order]) {
                self.at[order] += 1;
                if let Some(turn) = self.list[i as usize].take() {
                    self.now = Some((order, elapsed));
                    return Some(turn);
                }
            }
        }
        None
    }

    /// What this frame did not get to.
    fn rest(self) -> impl Iterator<Item = Turn> {
        self.list.into_iter().flatten()
    }
}

/// What the viewport last handed the renderer for each part.
#[derive(Default)]
pub struct DrawCache {
    live: roblox_editor_engine::runtime::editable::LiveUsers,
    /// The part's CFrame when its draws were made (moves are applied relative to it).
    pub xf: rustc_hash::FxHashMap<Ref, Xform>,
    /// Parts with a mesh or texture still loading.
    pub waiting: rustc_hash::FxHashSet<Ref>,
    /// Parts to resolve that earlier frames' budgets (`DRAW_SYNC_BUDGET_MS`)
    /// left, each with where it was when put off (what orders them nearest
    /// the camera first) and since when it waits. Entries not in
    /// `deferred_set` are stale (resolved or removed since) and dropped as
    /// they come up.
    deferred: Vec<Turn>,
    deferred_set: rustc_hash::FxHashSet<Ref>,
    /// How many frames have resolved parts (`Turns::new`).
    round: usize,
    /// When the last frame with a budget began to resolve parts.
    budgeted_at: Option<roblox_editor_core::time::Instant>,
    /// Per part: (loaded mesh, textured, decals, clothed) for the self-test.
    flags: rustc_hash::FxHashMap<Ref, [u32; 4]>,
    /// Parts drawn as one instance a restyle can patch: the factor from the
    /// part's colour to the drawn one, and whether the drawn opacity is
    /// forced (0 while a mesh is missing) rather than the part's.
    style: rustc_hash::FxHashMap<Ref, ([f32; 3], bool)>,
    /// Waiting parts held up only by these assets.
    wait_ids: rustc_hash::FxHashMap<Ref, WaitIds>,
    /// Host misses do not consume the regular draw budget while offline.
    preview_misses: rustc_hash::FxHashMap<Ref, Vec<roblox_editor_core::studio_vfs::PreviewWait>>,
    /// R6 limbs and hats that wait for files which the host can still deliver
    /// or refuse.
    held_parts: rustc_hash::FxHashSet<Ref>,
    /// How each skinned part's skinned copies were made: what a re-pose
    /// (`SceneChanges::reposed`) does again.
    skin: rustc_hash::FxHashMap<Ref, SkinRecipe>,
    totals: [usize; 4],
    /// The surfaces the parts show, and how large (`surfaces_to_sharpen`).
    needs: surface_need::Needs,
}

impl DrawCache {
    fn track_preview_misses<'a>(&mut self, part: Ref, ids: impl Iterator<Item = &'a str>) {
        let waits: Vec<_> = ids
            .filter_map(roblox_editor_core::assets::asset_ref)
            .filter_map(|asset| roblox_editor_core::studio_vfs::preview_wait(asset.id))
            .collect();
        if waits.is_empty() {
            self.preview_misses.remove(&part);
        } else {
            self.preview_misses.insert(part, waits);
        }
    }

    /// Called only on delivery. Requeue the affected parts in the next draw
    /// budget without scanning the map or repeatedly retrying failed IDs.
    pub(crate) fn refresh_preview_assets(&mut self) {
        self.preview_misses.retain(|part, waits| {
            if waits.iter().any(|wait| wait.ready()) {
                self.wait_ids.remove(part);
                self.waiting.insert(*part);
                return false;
            }
            true
        });
    }

    /// A file will not come: the parts that waited for it go on without it.
    pub(crate) fn refresh_held_parts(&mut self) {
        for part in self.held_parts.drain() {
            self.wait_ids.remove(&part);
            self.waiting.insert(part);
        }
    }

    /// A streamed pack can progress independently of any pending mesh.
    pub(crate) fn refresh_material(&mut self, part: Ref) {
        self.wait_ids.remove(&part);
        self.waiting.insert(part);
    }

    /// Releases all GPU skinned-mesh slots owned by parts tracked in this cache.
    pub fn forget_skin_slots(&mut self, renderer: &mut roblox_editor_render::render::Renderer) {
        for r in self.skin.keys().copied() {
            for slot in roblox_editor_render::skin::forget_part(r) {
                renderer.free_skin_slot(slot);
            }
        }
        self.skin.clear();
    }

    /// How long this frame may resolve parts: `DRAW_SYNC_BUDGET_MS`, more
    /// where frames take long anyway.
    fn budget(&mut self, now: roblox_editor_core::time::Instant) -> std::time::Duration {
        use roblox_editor_core::mech::{DRAW_SYNC_BUDGET_MAX_MS, DRAW_SYNC_BUDGET_MS, DRAW_SYNC_BUDGET_SHARE};
        let frame_ms = self.budgeted_at.replace(now).map_or(0.0, |last| now.duration_since(last).as_secs_f32() * 1000.0);
        std::time::Duration::from_secs_f32((frame_ms * DRAW_SYNC_BUDGET_SHARE).clamp(DRAW_SYNC_BUDGET_MS, DRAW_SYNC_BUDGET_MAX_MS) / 1000.0)
    }

    /// Whether a part is not drawn yet, or waits for its mesh or textures.
    fn unfinished(&self, r: Ref) -> bool {
        !self.xf.contains_key(&r) || self.wait_ids.contains_key(&r)
    }

    /// Since which frame the part that waits longest for its turn waits.
    pub(crate) fn waits_since(&self) -> Option<u64> {
        self.deferred.iter().filter(|t| self.deferred_set.contains(&t.r)).map(|t| t.since).min()
    }

    /// The parts to resolve in `frame`: `fresh` (changed, ready …) with, when
    /// `budgeted`, of those put off by earlier frames the nearest
    /// `DRAW_SYNC_WINDOW`, and the `DRAW_SYNC_OLDEST` nearest unfinished and
    /// longest waiting of the others (all of them otherwise). Choosing those
    /// is linear in what is put off, so a streamed map's ten thousand far
    /// parts waiting their turn no longer cost a sort, a dedup and a
    /// layered-garment check each every frame. Also the fresh parts that keep
    /// their place among those put off (to `follow`).
    fn queue(&mut self, fresh: Vec<Ref>, scene: &roblox_editor_render::scene::Scene, cam: Vec3, budgeted: bool, frame: u64) -> (Turns, Vec<Ref>) {
        use roblox_editor_core::mech::{DRAW_SYNC_OLDEST, DRAW_SYNC_WINDOW};
        // (stale entries go as they come up; all at once only when they
        // outnumber the live ones)
        if self.deferred.len() > 2 * self.deferred_set.len() + 1024 {
            let deferred_set = &self.deferred_set;
            self.deferred.retain(|t| deferred_set.contains(&t.r));
        }
        let d2 = |p: &Vec3| if cam.is_finite() { p.distance_squared(cam) } else { 0.0 };
        let taken = DRAW_SYNC_WINDOW + 2 * DRAW_SYNC_OLDEST;
        let mut list = if budgeted && self.deferred.len() > taken {
            self.deferred.select_nth_unstable_by(DRAW_SYNC_WINDOW, |a, b| d2(&a.pos).total_cmp(&d2(&b.pos)));
            let others = &mut self.deferred[DRAW_SYNC_WINDOW..];
            others.select_nth_unstable_by(DRAW_SYNC_OLDEST, |a, b| b.unfinished.cmp(&a.unfinished).then(d2(&a.pos).total_cmp(&d2(&b.pos))));
            others[DRAW_SYNC_OLDEST..].select_nth_unstable_by_key(DRAW_SYNC_OLDEST, |t| t.since);
            self.deferred.drain(..taken).collect()
        } else {
            std::mem::take(&mut self.deferred)
        };
        list.retain(|t| self.deferred_set.contains(&t.r));
        let mut seen = rustc_hash::FxHashSet::with_capacity_and_hasher(fresh.len(), Default::default());
        let mut waiting_turn = Vec::new();
        for r in fresh {
            if !seen.insert(r) {
                continue;
            }
            // (one put off already keeps its place)
            if self.deferred_set.contains(&r) {
                waiting_turn.push(r);
                continue;
            }
            let pos = scene.get(r).map_or(Vec3::splat(f32::INFINITY), |sp| sp.xf.pos);
            list.push(Turn { pos, r, since: frame, unfinished: self.unfinished(r) });
        }
        list.sort_by(|a, b| d2(&a.pos).total_cmp(&d2(&b.pos)));
        self.round = self.round.wrapping_add(1);
        (Turns::new(list, self.round), waiting_turn)
    }

    /// Puts a part off to a later frame.
    fn put_off(&mut self, turn: Turn) -> Ref {
        self.deferred_set.insert(turn.r);
        self.deferred.push(turn);
        turn.r
    }

    /// Remaps all cached part entries from `old_ref` to `new_ref` using
    /// `surviving`, dropping non-surviving entries and freeing any GPU skin
    /// slots owned by removed parts.
    pub fn rekey(
        &mut self,
        surviving: &rustc_hash::FxHashMap<Ref, Ref>,
        old_to_new: &rustc_hash::FxHashMap<Ref, Ref>,
        mut renderer: Option<&mut roblox_editor_render::render::Renderer>,
    ) {
        fn remap_map<V>(
            m: &mut rustc_hash::FxHashMap<Ref, V>,
            surviving: &rustc_hash::FxHashMap<Ref, Ref>,
        ) {
            let old = std::mem::take(m);
            m.reserve(old.len());
            for (k, v) in old {
                if let Some(&nk) = surviving.get(&k) {
                    m.insert(nk, v);
                }
            }
        }
        self.live.rekey(surviving);
        remap_map(&mut self.xf, surviving);
        remap_map(&mut self.style, surviving);
        remap_map(&mut self.wait_ids, surviving);
        remap_map(&mut self.preview_misses, surviving);

        let old_waiting = std::mem::take(&mut self.waiting);
        self.waiting.reserve(old_waiting.len());
        for k in old_waiting {
            if let Some(&nk) = surviving.get(&k) {
                self.waiting.insert(nk);
            }
        }

        self.held_parts = self.held_parts.iter().filter_map(|k| surviving.get(k).copied()).collect();

        let old_def_set = std::mem::take(&mut self.deferred_set);
        self.deferred_set.reserve(old_def_set.len());
        for k in old_def_set {
            if let Some(&nk) = surviving.get(&k) {
                self.deferred_set.insert(nk);
            }
        }
        let old_def = std::mem::take(&mut self.deferred);
        self.deferred.reserve(old_def.len());
        for turn in old_def {
            if let Some(&r) = surviving.get(&turn.r) {
                self.deferred.push(Turn { r, ..turn });
            }
        }

        let old_flags = std::mem::take(&mut self.flags);
        self.flags.reserve(old_flags.len());
        self.totals = [0; 4];
        for (k, f) in old_flags {
            if let Some(&nk) = surviving.get(&k) {
                for j in 0..4 {
                    self.totals[j] += f[j] as usize;
                }
                self.flags.insert(nk, f);
            }
        }

        let old_skin = std::mem::take(&mut self.skin);
        for (old_r, mut recipe) in old_skin {
            let survived = surviving.get(&old_r).copied().filter(|_| {
                recipe.jobs.iter().all(|j| old_to_new.contains_key(&j.slot.0))
            });
            if let Some(new_r) = survived {
                for job in &mut recipe.jobs {
                    if let Some(&ns) = old_to_new.get(&job.slot.0) {
                        job.slot.0 = ns;
                    }
                }
                self.skin.insert(new_r, recipe);
            } else if let Some(rend) = renderer.as_deref_mut() {
                for slot in roblox_editor_render::skin::forget_part(old_r) {
                    rend.free_skin_slot(slot);
                }
                for job in &recipe.jobs {
                    if job.slot.0 != old_r {
                        for slot in roblox_editor_render::skin::forget_part(job.slot.0) {
                            rend.free_skin_slot(slot);
                        }
                    }
                }
            }
        }
    }
}

/// What a waiting part waits on when nothing else holds it up (`wait_ids`):
/// it is redone when one of these can get further.
struct WaitIds {
    textures: Vec<String>,
    /// Its mesh's id (as `MeshCache::get_colored` was asked for it).
    mesh: Option<String>,
}

/// A part's skinned copies (its mesh, its R15 clothing mesh, its skinned
/// decals, the garments fitted over it) as last drawn.
#[derive(Default)]
struct SkinRecipe {
    /// The part's skinned mesh base: its pose skins every job but the garments.
    base: Option<std::sync::Arc<roblox_editor_render::skin::Base>>,
    jobs: Vec<SkinJob>,
}

struct SkinJob {
    /// The skin slot (skin.rs `slot_of_tag`): the part (a garment: its
    /// Handle) and the tag.
    slot: (Ref, u32),
    base: std::sync::Arc<roblox_editor_render::skin::Base>,
    /// The GPU skinning source's key.
    key: String,
    /// The base's vertex colours go up with it (CPU skinning).
    colors: bool,
    /// A fitted garment, posed by the body parts it is skinned to (wrap.rs);
    /// else the part's pose.
    garment: Option<(std::sync::Arc<roblox_editor_render::wrap::Fitted>, usize)>,
    /// The mesh the part's draws use.
    mesh: u32,
}

impl SkinRecipe {
    fn job(&mut self, slot: (Ref, u32), base: &std::sync::Arc<roblox_editor_render::skin::Base>, key: &str, colors: bool, mesh: u32) {
        self.jobs.push(SkinJob { slot, base: base.clone(), key: key.to_string(), colors, garment: None, mesh });
    }
}

/// Whether skinned meshes are deformed here rather than by the GPU: asked
/// for, or a device without compute shaders (WebGL2).
fn skins_on_cpu(renderer: &roblox_editor_render::render::Renderer) -> bool {
    roblox_editor_render::skin::cpu_skinning() || !renderer.can_skin_gpu()
}

/// Poses a part's skinned copies again (`recipe`, as its last resolve made
/// them) in the mesh slots its draws use. False when the part has to be
/// resolved again instead: no record, its pose appeared or went, a garment
/// lost its fitting, or a copy had to move to another slot.
fn repose(
    doc: &roblox_editor_core::doc::Document,
    r: Ref,
    recipe: Option<&SkinRecipe>,
    renderer: &mut roblox_editor_render::render::Renderer,
    device: &egui_wgpu::wgpu::Device,
    queue: &egui_wgpu::wgpu::Queue,
) -> bool {
    use roblox_editor_render::skin;
    let Some(recipe) = recipe else { return false };
    let on_cpu = skins_on_cpu(renderer);
    let pose = recipe.base.as_ref().and_then(|b| skin::pose(doc, r, b));
    // (drawn at rest, or skinned, last time: the other now is a new draw)
    let skinned_main = recipe.jobs.iter().any(|j| j.slot == (r, 0) && j.garment.is_none());
    if recipe.base.is_some() && pose.is_some() != skinned_main {
        return false;
    }
    for job in &recipe.jobs {
        let garment;
        let (palette, scale, origin) = match &job.garment {
            Some((fit, i)) => {
                let Some(p) = fit.garments.get(*i).and_then(|g| roblox_editor_render::wrap::garment_palette(doc, g)) else {
                    return false;
                };
                garment = p;
                (garment.as_slice(), Vec3::ONE, Vec3::ZERO)
            }
            None => match &pose {
                Some((p, s, o)) => (p.as_slice(), *s, *o),
                None => return false,
            },
        };
        let (part, tag) = job.slot;
        let corners = job.base.positions.len();
        let have = skin::slot_of_tag(part, tag, corners);
        if have != Some(job.mesh) {
            return false;
        }
        // (the slots whose resolve records the pose it skinned with: the
        // mesh and its R15 clothing)
        let recorded = job.garment.is_none() && (tag == 0 || tag == skin::R15_CLOTHING_TAG);
        if recorded && skin::same_pose(part, tag, &job.base, palette, scale, origin) {
            continue;
        }
        let idx = if on_cpu {
            renderer.pose_mesh(device, queue, have, &job.base, palette, scale, origin, job.colors)
        } else {
            let req = roblox_editor_render::skin_gpu::Request { key: &job.key, base: &job.base, palette, scale, origin };
            renderer.skin_mesh(device, have, &req)
        };
        skin::set_slot_tag(part, tag, idx, corners);
        if idx != job.mesh {
            return false;
        }
    }
    true
}

impl DrawCache {
    /// What waits for a later frame's budget keeps its last draws until
    /// then, but where its part is now: a part re-read as it moved (an
    /// animated limb) was otherwise drawn where it last was, apart from the
    /// parts moved beside it, for as long as the budget kept it waiting.
    fn follow(&mut self, put_off: &[Ref], scene: &roblox_editor_render::scene::Scene, renderer: &mut roblox_editor_render::render::Renderer) {
        for &r in put_off {
            let (Some(sp), Some(old)) = (scene.get(r), self.xf.get(&r).copied()) else { continue };
            if (sp.xf.pos.abs_diff_eq(old.pos, 1e-5) && sp.xf.rot.abs_diff_eq(old.rot, 1e-6)) || !renderer.move_item(r, old, sp.xf) {
                continue;
            }
            self.xf.insert(r, sp.xf);
        }
    }

    /// Whether the part's draws were made with its mesh.
    pub(crate) fn has_mesh(&self, r: Ref) -> bool {
        self.flags.get(&r).is_some_and(|flags| flags[0] > 0)
    }

    fn set(&mut self, r: Ref, xf: Xform, flags: [u32; 4], waiting: bool) {
        if let Some(old) = self.flags.insert(r, flags) {
            for i in 0..4 {
                self.totals[i] -= old[i] as usize;
            }
        }
        for i in 0..4 {
            self.totals[i] += flags[i] as usize;
        }
        self.xf.insert(r, xf);
        if waiting {
            self.waiting.insert(r);
        } else {
            self.waiting.remove(&r);
        }
    }

    fn forget(&mut self, r: Ref) {
        if let Some(old) = self.flags.remove(&r) {
            for i in 0..4 {
                self.totals[i] -= old[i] as usize;
            }
        }
        self.xf.remove(&r);
        self.waiting.remove(&r);
        self.style.remove(&r);
        self.wait_ids.remove(&r);
        self.preview_misses.remove(&r);
        self.held_parts.remove(&r);
        self.deferred_set.remove(&r);
        self.skin.remove(&r);
        self.needs.forget(r);
    }

    pub fn totals(&self) -> [usize; 4] {
        self.totals
    }
}

/// A sky ready for the GPU: face size, the mipped cube, its irradiance.
pub(crate) type SkyCube = (u32, Vec<u8>, [Vec3; 6]);
/// What a sky job sends back: the unturned faces (kept for re-turning),
/// the orientation it was turned by, and the sky.
pub(crate) type PreparedSky = (std::sync::Arc<SkyFaces>, Vec3, SkyCube);

/// A skybox's faces before Sky.SkyboxOrientation turns them: square at one
/// size, in the cube layout Roblox editor draws (+X, −X, +Y, −Y, +Z, −Z).
#[derive(Debug, PartialEq)]
pub(crate) struct SkyFaces {
    pub(crate) size: u32,
    pub(crate) cube: [Vec<u8>; 6],
}

/// The shortest time between two re-turns of an unchanged sky whose
/// SkyboxOrientation keeps changing (seconds of the sim clock). A turn
/// redoes the cube's mips, GGX prefilter and irradiance (~0.1–0.3 s of one
/// worker) and uploads ~30 MB at 1024 px faces; a day-cycle script turning
/// the Sky by 0.3°/s moves it 0.15° (under two texels) between turns.
const SKY_TURN_EVERY_S: f32 = 0.5;

/// Whether to start turning the prepared faces to `want`: the orientation
/// differs from the one drawn, no sky job is running (one at a time, the
/// newest orientation when it starts), and the last turn started at least
/// SKY_TURN_EVERY_S ago.
fn sky_turn_due(shown: Vec3, want: Vec3, job_running: bool, since_last: Option<std::time::Duration>) -> bool {
    want != shown
        && !job_running
        && since_last.is_none_or(|t| t.as_secs_f32() >= SKY_TURN_EVERY_S)
}

/// Whether the files `ids` were the last that a sky of these faces lacked.
fn sky_completed_by(faces: &[String], ids: &[u64], here: impl Fn(u64) -> bool) -> bool {
    let files = || faces.iter().filter_map(|f| roblox_editor_core::assets::asset_ref(f)).map(|a| a.id);
    files().any(|id| ids.contains(&id)) && files().all(here)
}

/// The prepared faces turned by `orient`, mipped, with their irradiance.
pub(crate) fn turn_sky(base: &SkyFaces, orient: Vec3) -> SkyCube {
    let cube = orient_sky(base.cube.clone(), base.size, orient);
    let irr = roblox_editor_render::lighting::sky_irradiance(&cube, base.size);
    (base.size, roblox_editor_render::render::cube_mips(base.size, &cube), irr)
}

/// Decodes the six skybox faces (Bk, Dn, Ft, Lf, Rt, Up) into the cube
/// Roblox editor draws, with its irradiance; None if any face doesn't decode.
pub(crate) fn prepare_sky(bytes: &[std::sync::Arc<Vec<u8>>], orient: Vec3, max_sky: u32) -> Option<PreparedSky> {
    let base = std::sync::Arc::new(sky_faces_of(bytes, max_sky)?);
    let sky = turn_sky(&base, orient);
    Some((base, orient, sky))
}

impl Game {
    /// The cube (+X, −X, +Y, −Y, +Z, −Z) of the Sky on screen, turned as it is, and its side.
    pub fn shown_sky(&self) -> Option<(u32, [Vec<u8>; 6])> {
        let base = self.lighting.sky_base.as_ref()?;
        Some((base.size, orient_sky(base.cube.clone(), base.size, self.lighting.sky_orient)))
    }
}

/// The largest side of a sky's faces: capped on phones and the web, to keep the
/// cube's memory bounded where the GPU shares it.
pub(crate) fn max_sky() -> u32 {
    if cfg!(target_arch = "wasm32") {
        if roblox_editor_core::roblox_editor_settings::mobile_ui() {
            256
        } else if roblox_editor_render::gpu_caps::web_has_room() {
            1024
        } else {
            512
        }
    } else if cfg!(target_os = "android") {
        if roblox_editor_render::gpu_caps::android_is_low_ram() { 256 } else { 512 }
    } else if cfg!(target_os = "ios") {
        if roblox_editor_render::gpu_caps::ios_is_low_ram() { 256 } else { 512 }
    } else {
        2048
    }
}

/// The six faces decoded, squared and laid out as a cube (unturned), no larger
/// than `max_sky`.
fn sky_faces_of(bytes: &[std::sync::Arc<Vec<u8>>], max_sky: u32) -> Option<SkyFaces> {
    sized_faces(bytes, |size| size.clamp(1, max_sky))
}

/// Use the same orientation as the visible sky, but at the reflection
/// base size. No display chain, irradiance calculation or rotation.
pub(crate) fn ground_faces(bytes: &[std::sync::Arc<Vec<u8>>]) -> Option<Vec<u8>> {
    Some(sized_faces(bytes, |_| mech::ENV_PREFILTER_SIZE)?.cube.concat())
}

fn sized_faces(bytes: &[std::sync::Arc<Vec<u8>>], side: impl FnOnce(u32) -> u32) -> Option<SkyFaces> {
    let mut imgs = Vec::new();
    for b in bytes {
        imgs.push(roblox_editor_core::texture::decode(b).ok()?);
    }
        let size = side(imgs.iter().map(|i| i.width.min(i.height)).min()?);
        let [bk, dn, ft, lf, rt, up]: [_; 6] = imgs.try_into().ok()?;
        let fit = |img: roblox_editor_core::texture::Rgba| -> Vec<u8> {
            if img.width == size && img.height == size {
                return img.pixels;
            }
            let Some(src) = image::RgbaImage::from_raw(img.width, img.height, img.pixels)
            else {
                return vec![255; (size * size * 4) as usize];
            };
            image::imageops::resize(&src, size, size, image::imageops::FilterType::Triangle)
                .into_raw()
        };
        // Sky order Bk, Dn, Ft, Lf, Rt, Up → cube +X Lf, −X Rt, +Y Up, −Y Dn, +Z Bk, −Z Ft.
        // Round 26: Studio's sky is this cube mirrored left to right (x → −x):
        // looking down its SkyboxDn shows flipped side to side, looking at
        // SkyboxFt too (tools/fidelity skydown), and at 45° between faces it
        // matches with Lf and Rt swapped as well. Unmirrored, the Dn face's
        // brighter edge met the side faces at 45° down as a lighter band
        // (terrain T9). So each face is flipped horizontally, Rt goes to −X
        // and Lf to +X.
        let flip = |mut px: Vec<u8>| -> Vec<u8> {
            let s = size as usize;
            for row in px.chunks_mut(s * 4) {
                for x in 0..s / 2 {
                    for c in 0..4 {
                        row.swap(x * 4 + c, (s - 1 - x) * 4 + c);
                    }
                }
            }
            px
        };
        // The top face turned 90° clockwise and the bottom 90° counter-clockwise
        // (2026-11-05, user: both were a quarter turn off Studio's).
        let rot_cw = |px: Vec<u8>| -> Vec<u8> {
            let s = size as usize;
            let mut out = vec![0u8; px.len()];
            for y in 0..s {
                for x in 0..s {
                    let (nx, ny) = (s - 1 - y, x);
                    out[(ny * s + nx) * 4..(ny * s + nx) * 4 + 4].copy_from_slice(&px[(y * s + x) * 4..(y * s + x) * 4 + 4]);
                }
            }
            out
        };
        let rot_ccw = |px: Vec<u8>| -> Vec<u8> {
            let s = size as usize;
            let mut out = vec![0u8; px.len()];
            for y in 0..s {
                for x in 0..s {
                    let (nx, ny) = (y, s - 1 - x);
                    out[(ny * s + nx) * 4..(ny * s + nx) * 4 + 4].copy_from_slice(&px[(y * s + x) * 4..(y * s + x) * 4 + 4]);
                }
            }
            out
        };
        let cube = [
            flip(fit(lf)),
            flip(fit(rt)),
            rot_cw(flip(fit(up))),
            rot_ccw(flip(fit(dn))),
            flip(fit(bk)),
            flip(fit(ft)),
        ];
    Some(SkyFaces { size, cube })
}

/// Turns a sky cube (+X, −X, +Y, −Y, +Z, −Z faces, wgpu's layout) by
/// Sky.SkyboxOrientation (degrees), as Studio does: each texel toward d takes
/// the unturned sky toward R⁻¹·d, R = Rz·Rx·Ry (Roblox's axis rotations),
/// bilinear within a face. Quarter turns land on texel centres, so they are
/// an exact reshuffle. Done here once, so the drawn sky, its reflections and
/// its irradiance all turn together.
fn orient_sky(cube: [Vec<u8>; 6], size: u32, orient: Vec3) -> [Vec<u8>; 6] {
    if orient == Vec3::ZERO {
        return cube;
    }
    // Measured (docs/MECHANICS.md "Skybox orientation"): one axis at a time
    // turns the sky by that axis's Roblox rotation; (30, 60, 20) matches only
    // with Z·X·Y (Y·X·Z, CFrame.fromOrientation's order, is 50 levels off).
    let r = glam::Mat3::from_rotation_z(orient.z.to_radians())
        * glam::Mat3::from_rotation_x(orient.x.to_radians())
        * glam::Mat3::from_rotation_y(orient.y.to_radians());
    let inv = r.transpose();
    let s = size as usize;
    let fetch = |f: usize, x: usize, y: usize| -> [f32; 4] {
        let o = (y * s + x) * 4;
        let p = &cube[f][o..o + 4];
        [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]
    };
    let sample = |d: Vec3| -> [u8; 4] {
        let a = d.abs();
        // Direction → face and (u, v) in −1..1: the inverse of
        // lighting::sky_irradiance's texel → direction table.
        let (f, u, v) = if a.x >= a.y && a.x >= a.z {
            if d.x > 0.0 { (0, -d.z / a.x, -d.y / a.x) } else { (1, d.z / a.x, -d.y / a.x) }
        } else if a.y >= a.z {
            if d.y > 0.0 { (2, d.x / a.y, d.z / a.y) } else { (3, d.x / a.y, -d.z / a.y) }
        } else if d.z > 0.0 {
            (4, d.x / a.z, -d.y / a.z)
        } else {
            (5, -d.x / a.z, -d.y / a.z)
        };
        let fx = ((u + 1.0) * 0.5 * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
        let fy = ((v + 1.0) * 0.5 * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(s - 1), (y0 + 1).min(s - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let (p00, p10, p01, p11) = (fetch(f, x0, y0), fetch(f, x1, y0), fetch(f, x0, y1), fetch(f, x1, y1));
        let mut out = [0u8; 4];
        for c in 0..4 {
            let top = p00[c] + (p10[c] - p00[c]) * tx;
            let bot = p01[c] + (p11[c] - p01[c]) * tx;
            out[c] = (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8;
        }
        out
    };
    std::array::from_fn(|f| {
        let mut px = vec![0u8; s * s * 4];
        for y in 0..s {
            for x in 0..s {
                let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let v = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let d = match f {
                    0 => Vec3::new(1.0, -v, -u),
                    1 => Vec3::new(-1.0, -v, u),
                    2 => Vec3::new(u, 1.0, v),
                    3 => Vec3::new(u, -1.0, -v),
                    4 => Vec3::new(u, -v, 1.0),
                    _ => Vec3::new(-u, -v, -1.0),
                };
                let o = (y * s + x) * 4;
                px[o..o + 4].copy_from_slice(&sample(inv * d));
            }
        }
        px
    })
}


/// The frame's wheel events, in notches each (raw, not egui's smoothed
/// scroll, so each click moves at once); vertical only.
pub fn wheel_events(ctx: &egui::Context) -> Vec<f32> {
    ctx.input(|i| {
        i.raw
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Point => delta.y / mech::WHEEL_POINTS_PER_NOTCH,
                    egui::MouseWheelUnit::Page => delta.y * 3.0,
                }),
                _ => None,
            })
            .filter(|n| *n != 0.0)
            .collect()
    })
}

impl Game {
    pub fn player_viewport(&mut self, ui: &mut egui::Ui, started: roblox_editor_core::time::Instant) {
        self.draw_player_viewport(ui, started, false);
    }

    /// Reads what the player did since the last picture, without drawing one:
    /// the scripts' next frame then has it, and answers it in the next picture.
    /// The pointer meets what that last picture showed.
    pub fn read_player_viewport(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        self.viewport_rect = rect;
        let ctx = ui.ctx().clone();
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let delta = ctx.input(|i| i.pointer.delta());
        self.update_game_mouse(&ctx, &resp, delta, &wheel_events(&ctx));
        self.aim_view_gui(&ctx, rect);
        let gui_rect = match (self.device.as_ref().map(|v| v.safe_rect_dev()), self.gui.device) {
            (Some(safe), _) => safe,
            (None, Some(_)) => self.native_safe_rect(rect),
            (None, None) => rect,
        };
        let gui_took = self.hear_view_gui(&ctx, rect, gui_rect, &resp);
        self.hand_over_gui_events();
        self.game_viewport(ui, rect, &resp, gui_took);
    }

    /// Takes from `events` what one pass may hear: up to a mouse button or a
    /// finger going down or up. So each press meets what lies where it was
    /// made, and several in one long frame all count, for egui's widgets too.
    pub fn next_press(events: &mut Vec<egui::Event>) -> Vec<egui::Event> {
        use egui::Event::{PointerButton, PointerGone, Touch};
        let press = events.iter().position(|event| matches!(event, PointerButton { .. }));
        let end = press.map_or(events.len(), |at| {
            // (a finger's own report follows the button it stands for)
            at + 1 + events[at + 1..].iter().take_while(|event| matches!(event, PointerGone | Touch { .. })).count()
        });
        events.drain(..end).collect()
    }

    /// Whether `read_player_viewport` can hear the player now. While a TextBox
    /// has the keys, or the view is not the game's, the drawn frame does.
    pub fn reads_ahead(&self) -> bool {
        self.play_game_input()
            && self.gui.focus.is_none()
            && !roblox_editor_core::profiler::pixel_inspect::armed()
            && !roblox_editor_engine::mouse_lock::virtual_mouse_active()
    }

    pub(crate) fn draw_player_viewport(&mut self, ui: &mut egui::Ui, started: roblox_editor_core::time::Instant, orbit: bool) {
        let rect = ui.available_rect_before_wrap();
        self.viewport_rect = rect;
        let ctx = ui.ctx().clone();
        roblox_editor_render::grass_temporal::tick(&mut self.cam, &ctx);
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let inspecting_pixel = roblox_editor_core::profiler::pixel_inspect::armed();
        if inspecting_pixel && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            roblox_editor_core::profiler::pixel_inspect::set_armed(false);
            ctx.request_repaint();
        }
        let inspecting_pixel = roblox_editor_core::profiler::pixel_inspect::armed();
        if orbit && !inspecting_pixel {
            self.release_game_mouse(&ctx);
            crate::preview::camera::update(self, &resp);
        } else if self.play_game_input() && !inspecting_pixel {
            let delta = ctx.input(|i| i.pointer.delta());
            self.update_game_mouse(&ctx, &resp, delta, &wheel_events(&ctx));
        } else {
            self.release_game_mouse(&ctx);
        }
        if inspecting_pixel && resp.clicked_by(egui::PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) {
                if rect.contains(p) && rect.width() > 0.0 && rect.height() > 0.0 {
                    let u = ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
                    let v = ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
                    roblox_editor_core::profiler::pixel_inspect::request_pick(
                        roblox_editor_core::profiler::pixel_inspect::PixelPickRequest {
                            uv: [u, v],
                            include_shader_probe: roblox_editor_core::profiler::pixel_inspect::include_shader_probe(),
                        },
                    );
                    ctx.request_repaint();
                }
            }
        }
        {
            let _scope = roblox_editor_core::bench::scope("vp_scene_sync");
            self.scene.sync(&mut self.doc);
            self.vf_scene.set_viewport_frames(&self.doc, self.gui.viewport_frames());
            self.vf_scene.sync(&mut self.doc);
        }
        let painter = ui.painter_at(rect);
        self.sync_view_draws(&ctx);
        let dt = self.fixed_dt.unwrap_or_else(|| ctx.input(|i| i.stable_dt).min(0.1));
        self.draw_world(&ctx, &painter, rect, Vec::new(), started, dt, true);
        let gui_took = self.draw_view_gui(&ctx, &painter, rect, &resp, true);
        self.render_viewport_frames(&Default::default(), true);
        self.finish_view_gui(&ctx, rect, dt);
        self.finish_pixel_inspect();
        self.poll_pixel_inspect(&ctx);
        self.game_viewport(ui, rect, &resp, gui_took);
        self.draw_pixel_inspect_overlay(&ctx, &painter, rect, resp.hover_pos());
    }

    /// Renders one Client window (native OS viewport or in-app floating window)
    /// in multi-window "Server & Clients" mode: its own 3D perspective (from
    /// `win.cam`), its own `PlayerGui` / `CoreGui` (from `win.doc`), and its
    /// own focus-gated mouse/keyboard input routed to the gameplay worker.
    /// Swaps `Game`'s active 3D scene fields (`doc`, `scene`, `draw_cache`,
    /// `draws_asset_gen`, `lighting.lights`, `highlight_index`, `forcefield_index`)
    /// with `play.client_windows[idx]` so `sync_draws`, lighting, clouds,
    /// highlights, and forcefields operate on that Client's own replicated +
    /// local-script DataModel (`win.doc`) rather than the Server DataModel.
    fn swap_client_window_scene(&mut self, idx: usize) -> bool {
        let Game {
            doc,
            scene,
            draw_cache,
            draws_asset_gen,
            lighting,
            env_probe,
            highlight_index,
            forcefield_index,
            play,
            ..
        } = self;
        let Some(win) = play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) else {
            return false;
        };
        if win.doc.path.is_none() && doc.path.is_some() {
            win.doc.path = doc.path.clone();
        }
        std::mem::swap(doc, &mut win.doc);
        std::mem::swap(scene, &mut win.scene);
        std::mem::swap(draw_cache, &mut win.draw_cache);
        std::mem::swap(draws_asset_gen, &mut win.draws_asset_gen);
        // Jobs, accepted origins, cached irradiance and the CPU effects
        // grid must follow their document. Studio's built-ins stay resident
        // once on the renderer, even if the first draw is a client.
        std::mem::swap(lighting, &mut *win.lighting);
        std::mem::swap(&mut lighting.studs_tried, &mut win.lighting.studs_tried);
        std::mem::swap(&mut lighting.indoor_tried, &mut win.lighting.indoor_tried);
        std::mem::swap(&mut lighting.indoor_irr, &mut win.lighting.indoor_irr);
        std::mem::swap(env_probe, &mut win.env_probe);
        std::mem::swap(highlight_index, &mut win.highlight_index);
        std::mem::swap(forcefield_index, &mut win.forcefield_index);
        true
    }

    pub fn render_client_window(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        started: roblox_editor_core::time::Instant,
        dt: f32,
    ) {
        self.render_client_window_opts(ui, idx, started, dt, true, false);
    }

    /// The keys pressed in Client window `idx` since its last picture that its
    /// menu leaves to the game, and the emotes picked with them.
    fn client_window_keys(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        focused: bool,
        in_app: bool,
    ) -> (Vec<crate::play::game::KeyTap>, Vec<usize>) {
        if !focused {
            return Default::default();
        }
        // Read egui_wants_keyboard_input() BEFORE ctx.input() —
        // ctx.input() holds the Context write lock and calling another
        // Context reader inside its closure deadlocks on parking_lot::RwLock!
        let egui_wants_kb = ctx.egui_wants_keyboard_input();
        let pass = ctx.cumulative_pass_nr();
        let mut taps = Vec::new();
        let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) else { return Default::default() };
        ctx.input(|i| {
            win.phys.ingest_events(&i.raw.events);
            if !i.events.is_empty() || i.pointer.delta() != egui::Vec2::ZERO {
                win.pending_active = true;
            }
            if !egui_wants_kb && win.gui.focus.is_none() {
                for e in &i.raw.events {
                    if let egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } = e {
                        if !modifiers.ctrl && !modifiers.command && !modifiers.alt {
                            taps.push(crate::play::game::KeyTap { key: *key, processed: modifiers.shift, pass });
                        }
                    }
                }
            }
            win.phys.reported();
        });
        if taps.is_empty() {
            return Default::default();
        }
        self.with_window_menu(idx, in_app, |game| game.window_keys(taps)).unwrap_or_default()
    }

    /// Renders one Client window with explicit `window_focused` and `in_app`
    /// flags. In `in_app` mode, focus is tracked per `egui::Window` inside the
    /// main app and root viewport presents are never skipped.
    pub fn render_client_window_opts(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        started: roblox_editor_core::time::Instant,
        dt: f32,
        window_focused: bool,
        in_app: bool,
    ) {
        use egui::viewport::CursorGrab;
        use egui::ViewportCommand as V;

        let own = self.play.as_ref().and_then(|s| s.client_guis.get(idx).cloned().flatten());
        let own = own.map(roblox_editor_engine::gui::client_share);
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let focused = window_focused && ctx.input(|i| i.focused);
        let pointer_delta = ctx.input(|i| i.pointer.delta());
        let wheel = wheel_events(&ctx);

        // 1. Capture window keyboard, mouse lock, and scroll wheel for this Client.
        let (taps, picks) = self.client_window_keys(&ctx, idx, focused, in_app);
        let core_menu = self.show_core_gui && roblox_editor_engine::gui::share().core_menu_open;
        let menu_open = self.show_core_gui
            && self.play.as_ref().and_then(|s| s.client_windows.get(idx)).is_some_and(|win| win.menu.open);
        let (slot, client_cam, lock_center_held, now, core_scripts, flashes, kicked, full_quality, menu_shown) = {
            let Some(s) = self.play.as_mut() else { return };
            let now = s.time;
            let Some(win) = s.client_windows.get_mut(idx) else { return };
            win.viewport_rect = rect;

            win.pending_key_taps.extend(taps);
            if focused {
                let egui_wants_kb = ctx.egui_wants_keyboard_input();
                let textbox = win.gui.focus.is_some();
                win.pending_keyboard = Some(crate::play::PlayKeyboard::read(&ctx, textbox, false, false));
                // Keep Tab for the game (leaderboard) unless a TextBox or egui widget owns keyboard.
                if !textbox && !egui_wants_kb {
                    ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                    });
                }
            } else {
                win.phys.clear();
                win.pending_keyboard = None;
            }

            // Mouse grab & cursor visibility scoped to THIS Client window.
            // (as in `update_game_mouse`: a menu, a notice or a dialog frees the cursor)
            let freed = menu_open || core_menu || win.kicked.is_some() || ctx.memory(|m| m.top_modal_layer()).is_some();
            let (mut behavior, icon) = if freed { (0, true) } else { (win.mouse_behavior, win.mouse_icon) };
            if behavior != 0
                && !ctx.input(|i| i.pointer.secondary_down())
                && roblox_editor_engine::gui_modal::modal_shown(&win.doc, &win.gui.layout)
            {
                behavior = 0;
            }
            let inside = ctx.input(|i| i.pointer.latest_pos().is_some_and(|p| rect.contains(p)));
            if !focused {
                win.grab_use_confined = !roblox_editor_engine::mouse_lock::platform_locks();
                if let Some(g) = win.game_grab.take() {
                    #[cfg(not(target_arch = "wasm32"))]
                    for c in roblox_editor_engine::mouse_lock::release(g.start, g.confined) {
                        match c {
                            roblox_editor_engine::mouse_lock::Cmd::Release => ctx.send_viewport_cmd(V::CursorGrab(CursorGrab::None)),
                            roblox_editor_engine::mouse_lock::Cmd::MoveTo(p) => ctx.send_viewport_cmd(V::CursorPosition(p)),
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let _ = g;
                        web_set_pointer_lock(win.client_id, false, false);
                    }
                }
                if std::mem::take(&mut win.cursor_hidden) {
                    roblox_editor_engine::mouse_lock::set_cursor_visible(true);
                    #[cfg(not(target_arch = "wasm32"))]
                    ctx.send_viewport_cmd(V::CursorVisible(true));
                    #[cfg(target_arch = "wasm32")]
                    roblox_editor_core::studio_vfs::set_cursor_visible(true);
                }
            } else {
                // In-app windows only initiate cursor grab while the pointer is
                // hovering this window's 3D viewport (never over title bars,
                // other windows, or the Studio top bar). Allow an active RMB
                // drag on this viewport so fast drags don't miss the 1-frame
                // MouseBehavior round-trip.
                let begin = if !in_app && behavior == 1 {
                    inside
                } else {
                    resp.hovered() || (behavior == 2 && resp.dragged_by(PointerButton::Secondary))
                };
                let want = behavior != 0 && (begin || win.game_grab.is_some());
                if want && win.game_grab.is_none() {
                    let start = ctx
                        .input(|i| i.pointer.latest_pos())
                        .or(resp.hover_pos())
                        .unwrap_or(rect.center());
                    let confined = win.grab_use_confined;
                    win.game_grab = Some(LookGrab { start, confined, frames: 0, moving: 0 });
                    #[cfg(not(target_arch = "wasm32"))]
                    ctx.send_viewport_cmd(V::CursorGrab(if confined {
                        CursorGrab::Confined
                    } else {
                        CursorGrab::Locked
                    }));
                } else if !want {
                    if let Some(g) = win.game_grab.take() {
                        #[cfg(not(target_arch = "wasm32"))]
                        for c in roblox_editor_engine::mouse_lock::release(g.start, g.confined) {
                            match c {
                                roblox_editor_engine::mouse_lock::Cmd::Release => ctx.send_viewport_cmd(V::CursorGrab(CursorGrab::None)),
                                roblox_editor_engine::mouse_lock::Cmd::MoveTo(p) => ctx.send_viewport_cmd(V::CursorPosition(p)),
                            }
                        }
                        #[cfg(target_arch = "wasm32")]
                        {
                            let _ = g;
                            web_set_pointer_lock(win.client_id, false, false);
                        }
                    }
                }
                let grabbed = win.game_grab.is_some();
                #[cfg(target_arch = "wasm32")]
                {
                    let want_lock = grabbed && roblox_editor_core::roblox_editor_settings::pointer_lock();
                    web_set_pointer_lock(win.client_id, want_lock, false);
                }
                let mut fallback = false;
                if let Some(g) = win.game_grab.as_mut() {
                    g.frames += 1;
                    if !g.confined
                        && g.frames > 3
                        && roblox_editor_engine::mouse_lock::may_fall_back(roblox_editor_engine::mouse_lock::platform_locks())
                    {
                        g.moving = if pointer_delta.length() > 24.0 { g.moving + 1 } else { 0 };
                        if g.moving >= 3 {
                            g.confined = true;
                            fallback = true;
                        }
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(at) = roblox_editor_engine::mouse_lock::hold_at(g.start, g.confined) {
                        ctx.send_viewport_cmd(V::CursorPosition(at));
                    }
                }
                if fallback {
                    win.grab_use_confined = true;
                    #[cfg(not(target_arch = "wasm32"))]
                    ctx.send_viewport_cmd(V::CursorGrab(CursorGrab::Confined));
                }
                let hidden = !icon || (grabbed && behavior == 1);
                if hidden != win.cursor_hidden {
                    win.cursor_hidden = hidden;
                    roblox_editor_engine::mouse_lock::set_cursor_visible(!hidden);
                    #[cfg(not(target_arch = "wasm32"))]
                    ctx.send_viewport_cmd(V::CursorVisible(!hidden));
                    #[cfg(target_arch = "wasm32")]
                    if !hidden || roblox_editor_core::roblox_editor_settings::pointer_lock() || !icon {
                        roblox_editor_core::studio_vfs::set_cursor_visible(!hidden);
                    }
                }
                let first = win.game_grab.as_ref().is_some_and(|g| g.frames <= 1);
                let d = if grabbed && first {
                    Vec2::ZERO
                } else if grabbed {
                    ctx.input(|i| locked_mouse_motion(&i.raw.events, pointer_delta))
                } else {
                    Vec2::ZERO
                };
                let moved = resp.hovered() && pointer_delta != Vec2::ZERO;
                let hover_pos = resp.hover_pos();
                let wheel_sunk = hover_pos.is_some_and(|p| win.gui.sinks_wheel_at(p));
                let move_sunk = win.gui.pointer_over_sink();
                let scale = roblox_editor_core::roblox_editor_settings::play_mouse_sensitivity();
                win.pending_mouse_delta += glam::Vec2::new(d.x * scale, d.y * scale);
                if moved || d != Vec2::ZERO {
                    win.pending_mouse_moved = true;
                    win.pending_mouse_move_processed |= move_sunk;
                }
                if (resp.hovered() || grabbed) && !wheel.is_empty() {
                    win.pending_wheel.extend_from_slice(&wheel);
                    win.pending_wheel_processed |= wheel_sunk;
                }
            }

            let lock_center_held = win.game_grab.is_some() && win.mouse_behavior == 1;
            let menu_shown = win.menu.shown();
            (
                win.client_id,
                win.cam.clone(),
                lock_center_held,
                now,
                win.core_scripts_active,
                win.flashes.clone(),
                win.kicked.clone(),
                win.full_quality,
                menu_shown,
            )
        };

        // 2. Render 3D scene from this Client's camera into its own display slot.
        // The focused Client window (or any Client pinned to Full Quality) renders
        // every frame at full quality; unfocused Client windows render at lightweight
        // 1x quality on a time-based ~24 Hz cadence (at most one background 3D
        // viewport per frame) and skip both GUI rebuild and swapchain present on
        // unchanged in-between frames (in dedicated single-tab OS windows) so
        // multi-client sessions stay smooth at 60–144+ FPS.
        const BG_VIEWPORT_INTERVAL_S: f32 = 1.0 / 24.0;
        let hi_q = focused || full_quality;
        let saved_cam = std::mem::replace(&mut self.cam, client_cam);
        let cached_tex = self.renderer.as_ref().and_then(|r| r.extra_viewport_texture(slot));
        let frame_no = self.frame_no;
        let render_3d = if hi_q || cached_tex.is_none() {
            if let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
                win.bg_render_accum_s = 0.0;
            }
            true
        } else {
            self.play.as_mut().map_or(false, |s| {
                let Some(win) = s.client_windows.get_mut(idx) else { return false };
                win.bg_render_accum_s = (win.bg_render_accum_s + dt.clamp(0.0, 0.25)).min(0.25);
                if win.bg_render_accum_s >= BG_VIEWPORT_INTERVAL_S && s.bg_3d_rendered_frame != frame_no {
                    win.bg_render_accum_s = 0.0;
                    s.bg_3d_rendered_frame = frame_no;
                    true
                } else {
                    false
                }
            })
        };
        let ppp = ctx.pixels_per_point();
        let px_size = [
            (rect.width() * ppp).round().max(1.0) as u32,
            (rect.height() * ppp).round().max(1.0) as u32,
        ];
        let has_pointer_or_events = resp.hovered()
            || ctx.input(|i| !i.raw.events.is_empty());
        let inspect_open = self.show_core_gui && roblox_editor_engine::gui::share().inspect.is_some();
        let can_skip_present = !in_app
            && !hi_q
            && !render_3d
            && cached_tex.is_some()
            && flashes.is_empty()
            && kicked.is_none()
            && !inspect_open
            && !menu_shown
            && !has_pointer_or_events
            && self
                .play
                .as_ref()
                .and_then(|s| s.client_windows.get(idx))
                .is_some_and(|w| {
                    w.painted_frames >= 3
                        && w.last_paint_size == px_size
                        && (w.last_paint_ppp - ppp).abs() < 1e-4
                        && w.game_grab.is_none()
                });
        if can_skip_present {
            if let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
                win.effects_accum_dt = (win.effects_accum_dt + self.fixed_dt.unwrap_or(dt))
                    .min(roblox_editor_core::mech::FX_DT_MAX);
            }
            self.cam = saved_cam;
            #[cfg(not(target_arch = "wasm32"))]
            egui_wgpu::prewarm::skip_viewport_present(ctx.viewport_id());
            return;
        }
        if let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
            if win.last_paint_size != px_size || (win.last_paint_ppp - ppp).abs() >= 1e-4 {
                win.last_paint_size = px_size;
                win.last_paint_ppp = ppp;
                win.painted_frames = 1;
            } else {
                win.painted_frames = win.painted_frames.saturating_add(1);
            }
        }
        let quality = if hi_q {
            self.quality_profile()
        } else {
            Some(roblox_editor_render::quality::Profile::at(3))
        };
        let mut extra_active = false;
        let fx_step_dt = self.fixed_dt.unwrap_or(dt);
        if let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
            win.effects_accum_dt = (win.effects_accum_dt + fx_step_dt).min(roblox_editor_core::mech::FX_DT_MAX);
        }
        let (tex, wire_texts) = if render_3d {
            let _s3d = roblox_editor_core::bench::scope("client_win_3d");
            // Keep shared Terrain chunks streaming around this Client's camera
            // even when Server's Tab::Viewport is hidden behind a docked Client tab.
            if self.terrain_drawn.is_none() || self.scene.terrain_dirty {
                self.scene.sync(&mut self.doc);
                if std::mem::take(&mut self.scene.terrain_dirty) {
                    self.sync_terrain();
                }
            }
            let terrain_more = self.sync_terrain_stream();
            self.sync_terrain_params();
            let grass_more = self.sync_terrain_grass();
            if terrain_more || grass_more {
                ctx.request_repaint();
            }
            // Flush any in-flight render-thread submit from the previous window
            // before swapping scene buffers or updating GPU uniforms.
            roblox_editor_render::render_thread::wait();
            // The first visible client may render before the server.
            self.sync_indoor();
            if let (Some(r), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                // Swap in this Client window's persistent Target/TextureId/PostFxTargets
                // AND its own per-Client 3D scene items/StaticLayout.
                r.begin_extra_viewport(rs, slot);
                extra_active = true;
            }
            let swapped = self.swap_client_window_scene(idx);
            if swapped {
                // Sync this Client's own Document (`win.doc`) so client-only parts,
                // LocalScript visibility/movement (`Transparency = 1`, `LocalTransparencyModifier`,
                // `ClientParts`, moving client objects), and per-client Lighting/Clouds render
                // accurately instead of showing the Server DataModel's 3D scene.
                self.scene.sync(&mut self.doc);
                self.sync_draws();
                self.scene.terrain_dirty = false;
            }
            let (wire_lines, wire_texts) = roblox_editor_engine::runtime::domains::world::misc::wire_geometry(&self.doc);
            let lines: Vec<LineVertex> = wire_lines.into_iter().map(|(pos, color)| LineVertex { pos, color }).collect();
            let ppp = capped_render_ppp(
                ctx.pixels_per_point(),
                ctx.native_pixels_per_point().unwrap_or_else(|| ctx.pixels_per_point()),
                mobile_render_dpr_cap(),
            );
            let scale = roblox_editor_core::roblox_editor_settings::performance_value("resolution")
                .parse::<f32>()
                .unwrap_or(100.0)
                / 100.0;
            let res_scale = if hi_q { scale } else { (scale * 0.75).clamp(0.5, 0.75) };
            let size = [
                (rect.width() * ppp * res_scale).round().max(1.0) as u32,
                (rect.height() * ppp * res_scale).round().max(1.0) as u32,
            ];
            let draws_room = swapped && extra_active;
            let lit_beams = self.play.as_ref().and_then(|s| s.client_windows.get(idx)).is_some_and(|w| w.effects.has_lit_beams());
            let (mut globals, postfx, lights, shadows, sun_cascades) =
                self.frame_lighting_opts(rect, true, quality, draws_room && self.env_probe.draws(), lit_beams);
            let probe = if draws_room {
                self.room_frame(&ctx, started, quality, &globals, RoomView::Client)
            } else { None };
            let reflection_camera = if swapped { self.reflection_camera(true) } else { None };
            if reflection_camera.is_some() {
                globals.reflection[2] = self.surface_wetness();
            }
            let clouds = quality
                .is_none_or(|p| p.clouds())
                .then(|| roblox_editor_render::clouds::look(&self.doc))
                .flatten();
            let _sfx = roblox_editor_core::bench::scope("client_win_fx");
            if self.renderer.is_some() && std::env::var_os("ROBLOX_EDITOR_NO_FX").is_none() {
                let Game { doc, cam, assets, play, gui, lighting, .. } = self;
                if let Some(win) = play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
                    let fx_dt = std::mem::take(&mut win.effects_accum_dt);
                    let doc_dir = doc.path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
                    let _ = win.effects.frame(roblox_editor_render::effects::FrameIn {
                        doc,
                        cam,
                        rect,
                        dt: fx_dt,
                        quality,
                        texture: &mut |id| gui.fx_texture(&ctx, assets, doc_dir.as_deref(), id),
                        light: &lighting.fx,
                        glass: &[],
                        server: None,
                    });
                }
            }
            drop(_sfx);
            let shadows = shadows && (surfaces_read_sun_maps(&globals) || self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx))
                .is_none_or(|w| w.effects.has_lit_beams() || w.gui.lit_signs(&mut self.doc)));
            let fx = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx))
                .and_then(|w| w.effects.drawn());
            let tex = match (self.renderer.as_mut(), self.render_state.as_ref()) {
                (Some(r), Some(rs)) => {
                    if !hi_q {
                        r.set_preserve_shadow_cache(true);
                    }
                    r.render_with_effects(
                        rs,
                        size,
                        &Frame {
                            globals,
                            postfx,
                            quality,
                            cull_view_proj: self.cam.view_proj(rect),
                            fov_y: self.cam.fov_deg.to_radians(),
                            lights: &lights,
                            shadows,
                            reflection_camera,
                            immediate_shadows: false,
                            sun_cascades,
                            lines: &lines,
                            sky: self.cam.ortho.is_none(),
                            water: roblox_editor_render::water::WaterLook {
                                time: roblox_editor_core::sim_clock::scenery_since(started).as_secs_f32(),
                                ..self.water_waves
                            },
                            clouds,
                            probe,
                            wireframe: self.show_wireframe,
                        },
                        fx,
                    )
                }
                _ => None,
            };
            if swapped {
                self.swap_client_window_scene(idx);
            }
            (tex, wire_texts)
        } else {
            (cached_tex, Vec::new())
        };
        match tex {
            Some(id) => {
                painter.image(
                    id,
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                painter.rect_filled(rect, 0.0, theme::bg());
            }
        }
        for (p, text, font_size, c) in wire_texts {
            if let Some(at) = self.cam.project(rect, p) {
                let col = Color32::from_rgba_unmultiplied(
                    (c[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[2].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[3] * 255.0) as u8,
                );
                painter.text(at, egui::Align2::LEFT_BOTTOM, text, egui::FontId::monospace(font_size), col);
            }
        }

        // 3. Draw this Client's ScreenGuis / CoreGui / BillboardGuis / SurfaceGuis & handle GUI input.
        let prev_detail = {
            let mut sh = roblox_editor_engine::gui::share();
            std::mem::replace(&mut sh.blur_detail, quality.map(|p| p.detail() as u8))
        };
        let doc_dir = self.doc.path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
        let gui_took = {
            let _sgui = roblox_editor_core::bench::scope("client_win_gui");
            let Game { assets, play, render_state, fixed_dt, show_core_gui, terrain_drawn, .. } = self;
            let show_core_gui = *show_core_gui;
            let mut took = false;
            if let Some(win) = play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
                win.gui.world_batches.clear();
                win.gui.begin_vram_frame();
                win.gui.pointer_override = lock_center_held.then(|| rect.center());
                win.gui.device = None;
                win.gui.pointer_map = None;
                win.gui.touch_id = None;
                win.gui.hide_core_gui = !show_core_gui;
                win.gui.topbar_chat = Some(win.chat_on);
                win.gui.topbar_inset = win.topbar_inset;
                if std::env::var_os("ROBLOX_EDITOR_NO_GUI").is_none() {
                    win.gui.sync_roots(&mut win.doc);
                    win.gui.draw(
                        &ctx,
                        &painter,
                        roblox_editor_engine::gui::DrawIn {
                            render_state: render_state.as_ref(),
                            doc: &win.doc,
                            cam: &win.cam,
                            rect,
                            store: assets,
                            doc_dir: doc_dir.as_deref(),
                            sight: Some(roblox_editor_engine::gui_sight::Sight {
                                scene: &win.scene,
                                terrain: terrain_drawn.as_ref().map(|(_, _, voxels)| voxels),
                            }),
                            playing: true,
                            fixed_step: fixed_dt.is_some(),
                            roots: roblox_editor_engine::gui::Roots::View,
                        },
                    );
                    let mouse = ctx
                        .input(|i| i.pointer.latest_pos())
                        .filter(|p| rect.contains(*p) && win.game_grab.is_none());
                    let held = win.game_grab.as_ref()
                        .and_then(|g| roblox_editor_engine::mouse_lock::hidden_at(g.start));
                    let cursor = roblox_editor_engine::mouse_lock::drawn_cursor(
                        win.mouse_icon, win.cursor_image.as_ref(), lock_center_held, rect, mouse, held,
                    );
                    if let Some(c) = win.cursor_image.as_ref().and_then(|c| c.pad) {
                        c.draw(&painter, rect.min + Vec2::from(c.at));
                    }
                    if let Some((id, at)) = cursor {
                        if win.gui.draw_cursor(&ctx, &painter, assets, doc_dir.as_deref(), &id, at)
                            && !lock_center_held && win.game_grab.is_none()
                        {
                            ctx.set_cursor_icon(egui::CursorIcon::None);
                        }
                    }
                }
                if menu_open {
                    // (the menu covers the game's GUIs)
                    win.gui.clear_hover();
                } else if focused {
                    took = win.gui.input(&ctx, &resp, rect);
                    if win.gui.wheel_sunk() {
                        win.pending_wheel_processed = true;
                    }
                    win.gui.keyboard(&ctx, &win.doc);
                    win.gui.navigate(&ctx, &win.doc);
                }
                win.pending_gui_events.append(&mut win.gui.events);
                if win.gui.take_layout_change() {
                    win.pending_gui_layout = win.gui.layout.clone();
                    win.pending_gui_layout_changed = true;
                }
            }
            took
        };
        let requests = {
            let mut sh = roblox_editor_engine::gui::share();
            sh.blur_detail = prev_detail;
            std::mem::take(&mut sh.core_requests)
        };
        self.with_window_menu(idx, in_app, |game| {
            for request in requests {
                game.core_request(request);
            }
        });

        // 4. Finish this Client's 3D pass (world GUIs + per-window particles +
        //    postfx, plus forcefields/highlights on the focused Client) and
        //    restore the Main window's render target.
        if render_3d {
            let swapped_fx = self.swap_client_window_scene(idx);
            let ff = if hi_q { self.forcefield_draws() } else { Vec::new() };
            if hi_q && !ff.is_empty() {
                self.forcefield_clock += fx_step_dt.clamp(0.0, 0.1);
            }
            let hl = if hi_q { self.highlight_draws() } else { Vec::new() };
            let curve = roblox_editor_render::lighting::tone_curve_on(&self.doc).then_some(mech::TONE_CURVE_DEFAULT);
            if swapped_fx {
                self.swap_client_window_scene(idx);
            }
            let Game { renderer, render_state, play, forcefield_clock, .. } = self;
            if let (Some(r), Some(rs)) = (renderer.as_mut(), render_state.as_ref()) {
                let empty_batches = Vec::new();
                let world_batches = match play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
                    Some(w) => &w.gui.world_batches,
                    None => &empty_batches,
                };
                r.draw_world_gui(rs, ctx.font_texture_update(), world_batches, curve);
                if !ff.is_empty() {
                    r.draw_forcefields(
                        rs,
                        &ff,
                        mech::NEAR,
                        *forcefield_clock,
                    );
                }
                r.finish_frame(rs);
                if !hl.is_empty() {
                    r.draw_highlights(rs, &hl);
                }
                if extra_active {
                    r.end_extra_viewport(&rs.device, slot);
                }
            }
        }

        // 5. Kick banner & InspectMenu over this Client's viewport (3D Explosion visuals render in effects.rs).
        let _ = (flashes, now);
        if let Some(msg) = kicked {
            crate::play::game::draw_kicked(&painter, rect, &msg);
        }
        if self.show_core_gui && !core_scripts {
            self.with_window_menu(idx, in_app, |game| {
                game.performance_stats(ui, rect);
                game.game_menu(ui, rect);
                if !menu_open {
                    game.emote_wheel(ui, rect, &picks);
                }
            });
        } else if inspect_open {
            self.inspect_menu(ui, rect);
        }
        drop(own);

        // 6. Pointer ray, ClickDetector clicks, world mouse buttons, and hotbar keys for this Client.
        let pointer = roblox_editor_engine::mouse_lock::game_pointer(lock_center_held, rect, resp.hover_pos()).map(|p| {
            let ray = self.cam.ray(rect, p);
            crate::play::game::Pointer {
                origin: ray.origin,
                dir: ray.dir,
                hit: None,
                click: None,
                xy: [p.x - rect.left(), p.y - rect.top()],
                view: [rect.width(), rect.height()],
                side: roblox_editor_engine::runtime::Side::Client,
            }
        });
        if let Some(win) = self.play.as_mut().and_then(|s| s.client_windows.get_mut(idx)) {
            let over_gui = gui_took || menu_open || win.gui.pointer_over_sink();
            if focused {
                win.pending_input.pointer = pointer;
                ctx.input(|i| {
                    for e in &i.events {
                        if !lock_center_held {
                            win.world_mouse.moved(e);
                        }
                        if let egui::Event::PointerButton { pos, button, pressed, .. } = e {
                            let Some(b) = crate::play::game::mouse_button(*button) else { continue };
                            let grabbed_here = win.game_grab.is_some();
                            let in_view = grabbed_here || (rect.contains(*pos) && resp.hovered());
                            if win.world_mouse.hear(b, *pressed, resp.hovered() || grabbed_here) && !(menu_open && *pressed) {
                                win.pending_uis_mouse.push((b, *pressed, over_gui || !in_view));
                            }
                            let accepts = in_view && !over_gui && i.focused;
                            if win.world_mouse.click(b, *pressed, accepts, *pos) {
                                win.pending_input.ray_clicks.extend(pointer.map(|p| (p, b)));
                            }
                            if win.world_mouse.event(b, *pressed, accepts) {
                                win.pending_input.buttons.push((b, *pressed));
                            }
                        }
                    }
                    let down = [i.pointer.primary_down(), i.pointer.secondary_down(), i.pointer.middle_down()];
                    win.world_mouse.let_go(&mut win.pending_input.buttons, &mut win.pending_uis_mouse, |b| {
                        menu_open || !i.focused || !down[usize::from(b) - 1]
                    });
                });
                if !core_scripts && !ctx.egui_wants_keyboard_input() && win.gui.focus.is_none() {
                    if win.pending_key_taps.iter().any(|tap| tap.key == egui::Key::Backspace) {
                        win.pending_input.drop_tool = true;
                    }
                }
                let pad = win.cursor_image.as_ref().and_then(|c| c.pad);
                win.pending_input.dot_sunk = Some(win.gui.sinks_pointer_at(pad.map_or(rect.center(), |c| rect.min + Vec2::from(c.at))));
                if win.clickable && !over_gui && !lock_center_held {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            } else {
                win.world_mouse.let_go(&mut win.pending_input.buttons, &mut win.pending_uis_mouse, |_| true);
            }
        }

        // Restore Main (Server) window camera.
        self.cam = saved_cam;
    }
}

/// Packs SurfaceAppearance NormalMap (RG), RoughnessMap (B), and MetalnessMap (A)
/// into a single `w x h` RGBA8 buffer: a map of that size is copied, another
/// one resampled (box filter when it shrinks, bilinear when it grows).
fn pack_surface_maps(
    w: u32,
    h: u32,
    maps: &[Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>],
) -> Vec<u8> {
    let mut packed = flat_surface_maps(w, h);
    for (k, map) in maps.iter().take(3).enumerate() {
        if let Some(im) = map {
            pack_surface_map(&mut packed, w, h, k, im);
        }
    }
    packed
}

/// The packed map of a surface that has none.
pub(crate) fn flat_surface_maps(w: u32, h: u32) -> Vec<u8> {
    [128, 128, 255, 0].repeat(w as usize * h as usize)
}

/// Writes a surface's normal (`k` 0), roughness (1) or metalness map (2) into `packed`.
pub(crate) fn pack_surface_map(packed: &mut [u8], w: u32, h: u32, k: usize, im: &roblox_editor_core::texture::Rgba) {
    if im.width == 0 || im.height == 0 || im.pixels.len() < (im.width * im.height * 4) as usize {
        return;
    }
    // The normal map's X and Y go to R and G, the roughness map's red
    // to B, the metalness map's red to A.
    let (from, to): (&[usize], &[usize]) = if k == 0 { (&[0, 1], &[0, 1]) } else { (&[0], &[1 + k]) };
    if (im.width, im.height) == (w, h) {
        for (dst, src) in packed.chunks_exact_mut(4).zip(im.pixels.chunks_exact(4)) {
            for (&t, &f) in to.iter().zip(from) {
                dst[t] = src[f];
            }
        }
    } else {
        let resampled = roblox_editor_core::texture::resample_channels(&im.pixels, im.width, im.height, from, w, h);
        for (dst, src) in packed.chunks_exact_mut(4).zip(resampled.chunks_exact(from.len())) {
            for (&t, v) in to.iter().zip(src) {
                dst[t] = *v;
            }
        }
    }
}

/// The size a SurfaceAppearance's normal, roughness and metalness maps are
/// packed at: the largest of them (not the ColorMap's: a 1K normal map on
/// a 4K colour map stays 1K, a 4K one on a 512 colour map stays 4K),
/// halved until it fits `max_side` (Renderer::texture_max_dim) and
/// mech::SURFACE_MAPS_MAX_SIDE. The others are resampled to it. At least
/// 2×2: the part shader takes a 1-texel-wide pack for "no maps".
pub(crate) fn surface_pack_size(maps: &[Option<std::sync::Arc<roblox_editor_core::texture::Rgba>>], max_side: u32) -> (u32, u32) {
    pack_size(maps.iter().take(3).flatten().map(|im| (im.width, im.height)), max_side)
}

/// [`surface_pack_size`] from the maps' sizes.
pub(crate) fn pack_size(maps: impl Iterator<Item = (u32, u32)>, max_side: u32) -> (u32, u32) {
    let (mut w, mut h) = maps.fold((2u32, 2u32), |(w, h), im| (w.max(im.0), h.max(im.1)));
    let limit = max_side.clamp(1, roblox_editor_core::mech::SURFACE_MAPS_MAX_SIDE);
    while (w > limit || h > limit) && w.min(h) > 2 {
        (w, h) = ((w / 2).max(2), (h / 2).max(2));
    }
    (w.min(limit.max(2)), h.min(limit.max(2)))
}

/// SurfaceAppearance maps pack at the largest map's size within the
/// texture budget, and a smaller map is blended up, not repeated.
#[cfg(test)]
#[test]
fn surface_maps_pack_at_the_largest_map_within_the_budget() {
    use roblox_editor_core::texture::Rgba;
    let map = |width: u32, height: u32, pixels: Vec<u8>| Some(std::sync::Arc::new(Rgba { width, height, pixels }));
    let flat = |w: u32, h: u32| map(w, h, vec![0; (w * h * 4) as usize]);
    assert_eq!(surface_pack_size(&[None, None, None, None], u32::MAX), (2, 2));
    assert_eq!(surface_pack_size(&[flat(1024, 1024), flat(256, 256), None], u32::MAX), (1024, 1024));
    assert_eq!(surface_pack_size(&[None, flat(512, 256), flat(2048, 2048)], u32::MAX), (2048, 2048));
    assert_eq!(surface_pack_size(&[flat(8192, 4096), None, None], u32::MAX), (4096, 2048));
    assert_eq!(surface_pack_size(&[flat(2048, 2048), None, None], 512), (512, 512));
    let normal = map(4, 1, [100, 150, 9, 9].repeat(4));
    let rough = map(2, 1, vec![0, 0, 0, 0, 255, 0, 0, 0]);
    let (w, h) = surface_pack_size(&[normal.clone(), rough.clone(), None], u32::MAX);
    assert_eq!((w, h), (4, 2));
    let packed = pack_surface_maps(4, 1, &[normal, rough, None]);
    assert_eq!(packed, [100, 150, 0, 0, 100, 150, 64, 0, 100, 150, 191, 0, 100, 150, 255, 0]);
}

#[cfg(test)]
#[test]
fn glass_binds_coverage_maps_in_both_material_tables() {
    assert!(uses_part_pack(3.0, 1568));
    assert!(!uses_part_pack(3.0, 1584));
    for modern in [false, true] {
        let pack = roblox_editor_render::matpack::entry(1568, modern).unwrap().pack;
        let constants = roblox_editor_render::matpack::full_consts(pack).unwrap();
        assert_eq!(constants[0], 10.0, "expected Glass shader parameters");
    }
}

#[cfg(test)]
#[test]
fn surface_occlusion_rides_in_the_mask_green() {
    use roblox_editor_core::texture::Rgba;
    let mask = Rgba { width: 2, height: 1, pixels: vec![200, 0, 0, 255, 50, 0, 0, 255] };
    let occlusion = Rgba { width: 4, height: 2, pixels: (0..8u8).flat_map(|i| [i * 30, 0, 0, 255]).collect() };
    let both = mask_with_occlusion(Some(&mask), Some(&occlusion));
    assert_eq!((both.width, both.height), (4, 2));
    let texel = |x: usize, y: usize| &both.pixels[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
    assert_eq!(texel(0, 0), [200, 0, 0, 255]);
    assert_eq!(texel(3, 1), [50, 210, 0, 255]);
    let unloaded = mask_with_occlusion(Some(&mask), None);
    assert!(unloaded.width > 1 && unloaded.pixels.chunks(4).all(|p| p[1] == 255));
    assert_eq!(mask_with_occlusion(None, Some(&occlusion)).pixels[4..8], [0, 30, 0, 255]);
    assert_eq!(surface_inputs(None, None, None).len(), 4);
    let ids = surface_inputs(Some([Some("n".into()), None, None]), None, Some("o".into()));
    assert_eq!(ids, vec![Some("n".into()), None, None, None, Some("o".into())]);
}

#[cfg(test)]
#[test]
fn crossed_surface_masks_keep_both_fields() {
    use roblox_editor_core::texture::Rgba;
    let field = |w, h, values: [u8; 8]| Rgba {
        width: w,
        height: h,
        pixels: values.into_iter().flat_map(|v| [v, 0, 0, 255]).collect(),
    };
    let wide = field(4, 2, [0, 255, 0, 255, 31, 63, 127, 191]);
    let tall = field(2, 4, [5, 7, 11, 13, 17, 19, 23, 29]);
    for (mask, occlusion) in [(&wide, &tall), (&tall, &wide)] {
        let both = mask_with_occlusion(Some(mask), Some(occlusion));
        assert_eq!((both.width, both.height), (mask.width, mask.height));
        for (i, p) in both.pixels.chunks_exact(4).enumerate() {
            let (x, y) = (i % both.width as usize, i / both.width as usize);
            let j = x * occlusion.width as usize + y;
            assert_eq!(p, [mask.pixels[i * 4], occlusion.pixels[j * 4], 255, 255]);
        }
    }
    assert_eq!(mask_layout(Some((8, 2)), Some((4, 4))), ((8, 4), false));
    assert_eq!(mask_layout(Some((1, 8)), Some((8, 1))), ((1, 8), true));
}

#[cfg(test)]
mod draw_turn_tests {
    use super::*;
    use roblox_editor_core::mech::DRAW_SYNC_WINDOW;
    use std::time::Duration;

    /// Parts near the camera that change every frame and need more than the
    /// whole budget must not keep the others from being resolved, however
    /// many wait: a frame resolves one part when each needs more than the
    /// budget, and every one gets its turn within three times as many frames.
    #[test]
    fn parts_that_never_rest_do_not_starve_the_rest() {
        let scene = roblox_editor_render::scene::Scene::default();
        let part = Duration::from_millis(5);
        for (loading, loads) in [(40, true), (40, false), (3 * DRAW_SYNC_WINDOW, true), (3 * DRAW_SYNC_WINDOW, false)] {
            let mut cache = DrawCache::default();
            let busy: Vec<Ref> = (0..DRAW_SYNC_WINDOW + 8).map(|_| Ref::new()).collect();
            let mut left: std::collections::HashSet<Ref> = (0..loading).map(|_| Ref::new()).collect();
            for (i, &r) in left.iter().enumerate() {
                cache.put_off(Turn { pos: Vec3::X * (100.0 + i as f32), r, since: 0, unfinished: loads });
            }
            let (mut frames, mut near) = (0, 0);
            while !left.is_empty() {
                frames += 1;
                assert!(frames <= 3 * loading, "{} of {loading} still wait after {frames} frames", left.len());
                for &r in &busy {
                    if !cache.deferred_set.contains(&r) {
                        cache.put_off(Turn { pos: Vec3::X, r, since: frames as u64, unfinished: false });
                    }
                }
                let (mut turns, _) = cache.queue(Vec::new(), &scene, Vec3::ZERO, true, frames as u64);
                let mut elapsed = Duration::ZERO;
                while let Some(turn) = turns.next(elapsed, Some(Duration::from_millis(4))) {
                    elapsed += part;
                    cache.deferred_set.remove(&turn.r);
                    left.remove(&turn.r);
                    near += usize::from(turn.pos == Vec3::X);
                }
                assert_eq!(elapsed, part, "one part that takes the whole budget");
                assert!(near >= frames / 3, "the nearest go on too");
                for turn in turns.rest() {
                    cache.put_off(turn);
                }
            }
        }
    }

    /// Without a budget everything is resolved in the frame, each part once.
    #[test]
    fn every_part_has_one_turn() {
        let list: Vec<Turn> = (0..50u64).map(|i| Turn { pos: Vec3::X * i as f32, r: Ref::new(), since: i * 7 % 50, unfinished: i % 3 == 0 }).collect();
        let all: std::collections::HashSet<Ref> = list.iter().map(|t| t.r).collect();
        let (mut turns, mut elapsed, mut got) = (Turns::new(list, 0), Duration::ZERO, Vec::new());
        while let Some(turn) = turns.next(elapsed, None) {
            elapsed += Duration::from_millis(1);
            got.push(turn.r);
        }
        assert_eq!(got.len(), all.len());
        assert_eq!(got.into_iter().collect::<std::collections::HashSet<_>>(), all);
    }
}

#[cfg(test)]
mod sky_turn_tests {
    use super::*;
    use std::time::Duration;

    fn png(rgb: [u8; 3]) -> std::sync::Arc<Vec<u8>> {
        let img = image::RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([rgb[0].wrapping_add(x as u8 * 8), rgb[1].wrapping_add(y as u8 * 8), rgb[2], 255])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        std::sync::Arc::new(out.into_inner())
    }

    fn faces() -> Vec<std::sync::Arc<Vec<u8>>> {
        [[200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0], [0, 200, 200], [200, 0, 200]]
            .into_iter()
            .map(png)
            .collect()
    }

    #[test]
    fn a_sky_is_asked_for_again_with_the_last_of_its_late_files() {
        let faces: Vec<String> = [1, 2, 3, 4, 5, 6].map(|n| format!("rbxassetid://{n}")).into();
        assert!(!sky_completed_by(&faces, &[5], |id| id <= 5), "the sixth is still missing");
        assert!(sky_completed_by(&faces, &[6], |_| true));
        assert!(!sky_completed_by(&faces, &[7], |_| true), "not a file of this sky");
        assert!(!sky_completed_by(&faces, &[], |_| false), "refused files bring nothing to ask for");
        assert!(!sky_completed_by(&["rbxasset://sky/up.jpg".to_owned()], &[6], |_| true));
    }

    /// A sky re-turned from the kept faces is the sky prepared from the
    /// files at that orientation (the kept faces stay unturned).
    #[test]
    fn re_turning_the_kept_faces_matches_a_fresh_sky() {
        let bytes = faces();
        let (base, at, first) = prepare_sky(&bytes, Vec3::new(0.0, 10.0, 0.0), max_sky()).unwrap();
        assert_eq!(at, Vec3::new(0.0, 10.0, 0.0));
        let to = Vec3::new(0.0, 37.5, 5.0);
        let (_, _, fresh) = prepare_sky(&bytes, to, max_sky()).unwrap();
        let again = turn_sky(&base, to);
        assert_eq!(again.0, fresh.0);
        assert!(again.1 == fresh.1, "re-turned cube differs from a fresh one");
        assert_eq!(again.2, fresh.2);
        assert!(first.1 != again.1, "the orientation changed nothing");
        assert_eq!(*base, sky_faces_of(&bytes, max_sky()).unwrap());
    }

    /// One turn at a time, none while the orientation is the drawn one, and
    /// a sky turning every frame re-turns at most every SKY_TURN_EVERY_S.
    #[test]
    fn a_turning_sky_is_re_turned_at_a_bounded_rate() {
        let a = Vec3::ZERO;
        let b = Vec3::new(0.0, 0.005, 0.0);
        let long = Some(Duration::from_secs_f32(SKY_TURN_EVERY_S));
        assert!(!sky_turn_due(a, a, false, long));
        assert!(sky_turn_due(a, b, false, long));
        assert!(sky_turn_due(a, b, false, None));
        assert!(!sky_turn_due(a, b, true, long));
        assert!(!sky_turn_due(a, b, false, Some(Duration::from_millis(16))));
        // 60 frames a second for 10 s, a turn taking 0.2 s.
        let (mut shown, mut job_end, mut last, mut turns) = (Vec3::ZERO, None::<f32>, None::<f32>, 0);
        for frame in 0..600 {
            let t = frame as f32 / 60.0;
            if job_end.is_some_and(|e| t >= e) {
                job_end = None;
            }
            let want = Vec3::new(0.0, 0.3 * t, 0.0);
            if sky_turn_due(shown, want, job_end.is_some(), last.map(|l| Duration::from_secs_f32(t - l))) {
                shown = want;
                last = Some(t);
                job_end = Some(t + 0.2);
                turns += 1;
            }
        }
        assert!((18..=21).contains(&turns), "{turns} turns in 10 s");
    }

    /// Flat water's mesh and the camera fog must cross the same level,
    /// including a partially filled top voxel at a negative elevation.
    #[test]
    fn terrain_water_surface_matches_camera_fog() {
        use roblox_editor_core::terrain::{self, Voxels};
        for (row, occupancy) in [(0, 1.0), (-2, 0.5), (0, 0.62)] {
            let mut voxels = Voxels::empty();
            for x in 0..4 {
                for z in 0..4 {
                    voxels.set([x, row - 1, z], terrain::WATER, 1.0);
                    voxels.set([x, row, z], terrain::WATER, occupancy);
                }
            }
            let expected = (row as f32 + voxels.water(1, row, 1)) * terrain::VOXEL;
            let top = terrain::build_water_meshes(&voxels).iter()
                .flat_map(|m| m.positions.iter().map(|p| p[1]))
                .fold(f32::NEG_INFINITY, f32::max);
            assert!((top - expected).abs() < 1e-4, "mesh={top}, water={expected}");
            assert!(voxels.under_drawn_water([8.0, top - 0.1, 8.0]));
            assert!(!voxels.under_drawn_water([8.0, top + 0.1, 8.0]));
        }
    }
}

#[cfg(test)]
mod gpu_tests;

/// Whether a `TouchPhase::Start` at `pos` targets the active Play viewport
/// rather than a sibling docked panel (Explorer, Properties, Output, Ribbon in
/// Desktop UI), an overlying window/popup, or a modal dialog.
pub(crate) fn touch_targets_game_viewport(
    rect: Rect,
    vp_layer: egui::LayerId,
    modal_open: bool,
    top_layer_at_pos: Option<egui::LayerId>,
    pos: Pos2,
) -> bool {
    if modal_open || !rect.contains(pos) {
        return false;
    }
    match top_layer_at_pos {
        None => true,
        Some(l) => l == vp_layer,
    }
}

/// Collapse multiple `TouchPhase::Move` samples for the same finger within a
/// single UI frame (e.g. 120Hz iOS touch digitizer vs 44-60 FPS frames) into a
/// single `Move` at the finger's latest position, preserving `Start`/`End`/`Cancel`
/// ordering and interleaved multi-touch fingers.
fn coalesce_touch_moves(
    touches: Vec<(egui::TouchId, egui::TouchPhase, Pos2)>,
) -> Vec<(egui::TouchId, egui::TouchPhase, Pos2)> {
    let mut out: Vec<(egui::TouchId, egui::TouchPhase, Pos2)> = Vec::with_capacity(touches.len());
    let mut last_move: std::collections::HashMap<u64, usize> =
        std::collections::HashMap::new();
    for (id, phase, pos) in touches {
        if matches!(phase, egui::TouchPhase::Move) {
            if let Some(&idx) = last_move.get(&id.0) {
                out[idx].2 = pos;
                continue;
            }
            last_move.insert(id.0, out.len());
        } else {
            last_move.remove(&id.0);
        }
        out.push((id, phase, pos));
    }
    out
}

#[cfg(test)]
mod decal_tests {
    use super::*;

    /// A face's Decal / Texture quad is that face of the part's unit box,
    /// corner for corner (so drawn with the part's transform it has the
    /// face's own vertices and only the depth bias puts it in front, at any
    /// distance from the origin), with the image where Studio puts it.
    #[test]
    fn decal_quad_is_the_face_itself() {
        let normals = [Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z];
        let uv = [glam::Vec2::ZERO, glam::Vec2::X, glam::Vec2::ONE, glam::Vec2::Y];
        for (face, n) in normals.into_iter().enumerate() {
            let corners = decal_face_corners(face as u32, n);
            for (k, c) in corners.iter().enumerate() {
                assert!(c.to_array().iter().all(|e| e.abs() == 0.5), "face {face}: {c} is not a box corner");
                assert_eq!(c.dot(n), 0.5, "face {face}: {c} is off the face");
                assert_eq!(roblox_editor_render::scene::decal_face_uv(face as u32, *c), uv[k], "face {face} corner {k}");
            }
            for i in 0..4 {
                for j in i + 1..4 {
                    assert_ne!(corners[i], corners[j], "face {face}: corners {i} and {j} meet");
                }
            }
            // Front faces (wgpu's counter-clockwise) seen from outside: lit
            // with the face's normal, not turned into the part.
            for t in DECAL_QUAD.chunks(3) {
                let [a, b, c] = [corners[t[0]], corners[t[1]], corners[t[2]]];
                assert!((b - a).cross(c - a).dot(n) > 0.0, "face {face}: triangle {t:?} faces into the part");
            }
        }
    }

    #[test]
    fn coalesce_touch_moves_merges_same_finger_and_preserves_phases() {
        let f1 = egui::TouchId(1);
        let f2 = egui::TouchId(2);
        let input = vec![
            (f1, egui::TouchPhase::Start, egui::pos2(10.0, 10.0)),
            (f1, egui::TouchPhase::Move, egui::pos2(15.0, 10.0)),
            (f2, egui::TouchPhase::Move, egui::pos2(100.0, 20.0)),
            (f1, egui::TouchPhase::Move, egui::pos2(25.0, 12.0)),
            (f2, egui::TouchPhase::Move, egui::pos2(110.0, 25.0)),
            (f1, egui::TouchPhase::End, egui::pos2(25.0, 12.0)),
        ];
        let got = coalesce_touch_moves(input);
        assert_eq!(
            got,
            vec![
                (f1, egui::TouchPhase::Start, egui::pos2(10.0, 10.0)),
                (f1, egui::TouchPhase::Move, egui::pos2(25.0, 12.0)),
                (f2, egui::TouchPhase::Move, egui::pos2(110.0, 25.0)),
                (f1, egui::TouchPhase::End, egui::pos2(25.0, 12.0)),
            ]
        );
    }

    #[test]
    fn capped_render_ppp_is_invariant_under_ui_zoom() {
        // iPhone 13 Pro Max: 2778×1284 physical pixels at 3.0 native DPR.
        let phys_w = 2778.0_f32;
        let phys_h = 1284.0_f32;
        let native_ppp = 3.0_f32;
        let cap = Some(1.75_f32);
        let expected_w = (phys_w * (1.75 / native_ppp)).round() as u32;
        let expected_h = (phys_h * (1.75 / native_ppp)).round() as u32;
        assert_eq!((expected_w, expected_h), (1621, 749));

        for zoom in [0.5_f32, 0.8, 1.0, 1.25] {
            let ppp = native_ppp * zoom;
            let rect_w = phys_w / ppp;
            let rect_h = phys_h / ppp;
            let render_ppp = capped_render_ppp(ppp, native_ppp, cap);
            let w = (rect_w * render_ppp).round() as u32;
            let h = (rect_h * render_ppp).round() as u32;
            assert_eq!((w, h), (expected_w, expected_h), "zoom={zoom} must not change 3D size");
        }

        // Below the cap (e.g. 1.5x display) or uncapped desktop: unchanged.
        assert!((capped_render_ppp(1.2, 1.5, cap) - 1.2).abs() < 1e-6);
        assert!((capped_render_ppp(2.4, 3.0, None) - 2.4).abs() < 1e-6);
    }

    #[test]
    fn desktop_ui_panels_never_clickthrough_to_play_touch_camera() {
        let vp_rect = Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(700.0, 600.0));
        let vp_layer = egui::LayerId::new(egui::Order::Background, egui::Id::new("central_panel"));
        let explorer_pos = egui::pos2(820.0, 260.0); // Explorer docked beside viewport on same Order::Background layer
        let ribbon_pos = egui::pos2(200.0, 30.0); // Top ribbon panel
        let in_vp_pos = egui::pos2(300.0, 300.0);
        let floating_win = egui::LayerId::new(egui::Order::Middle, egui::Id::new("floating_explorer"));
        let sibling_bg = egui::LayerId::new(egui::Order::Background, egui::Id::new("side_panel"));

        // Docked Explorer & Ribbon outside viewport rect must be rejected even on same layer.
        assert!(!touch_targets_game_viewport(vp_rect, vp_layer, false, Some(vp_layer), explorer_pos));
        assert!(!touch_targets_game_viewport(vp_rect, vp_layer, false, Some(sibling_bg), ribbon_pos));
        // Touch inside viewport on viewport layer is accepted.
        assert!(touch_targets_game_viewport(vp_rect, vp_layer, false, Some(vp_layer), in_vp_pos));
        // Floating window, popup, or modal over viewport is rejected.
        assert!(!touch_targets_game_viewport(vp_rect, vp_layer, false, Some(floating_win), in_vp_pos));
        assert!(!touch_targets_game_viewport(vp_rect, vp_layer, false, Some(sibling_bg), in_vp_pos));
        assert!(!touch_targets_game_viewport(vp_rect, vp_layer, true, Some(vp_layer), in_vp_pos));
    }
}

/// The point of a unit box's face at an image's (u, v), which runs from the
/// top left. The inverse of `decal_face_uv`.
fn face_point(face: u32, u: f32, v: f32) -> Vec3 {
    match face {
        0 => Vec3::new(0.5, 0.5 - v, 0.5 - u),
        1 => Vec3::new(0.5 - u, 0.5, 0.5 - v),
        2 => Vec3::new(u - 0.5, 0.5 - v, 0.5),
        3 => Vec3::new(-0.5, 0.5 - v, u - 0.5),
        4 => Vec3::new(u - 0.5, -0.5, 0.5 - v),
        _ => Vec3::new(0.5 - u, 0.5 - v, -0.5),
    }
}

/// Which face of a shape shows on the side `axis`, `sign` of a part that draws
/// the shape turned by `rot`.
fn turned_face(rot: glam::Mat3, axis: usize, sign: f32) -> u32 {
    let mut side = Vec3::ZERO;
    side[axis] = sign;
    let own = rot.transpose() * side;
    let axis = own.abs().max_position();
    axis as u32 + if own[axis] > 0.0 { 0 } else { 3 }
}

#[cfg(test)]
mod face_tests {
    use super::*;

    #[test]
    fn a_picture_on_a_standing_cylinder_is_upright() {
        let rot = glam::Mat3::from_rotation_z(std::f32::consts::FRAC_PI_2);
        assert_eq!(turned_face(rot, 2, -1.0), 5);
        // The top of the cylinder is an end of the lying one.
        assert_eq!(turned_face(rot, 1, 1.0), 0);
        for (axis, sign, face) in [(0, 1.0, 0), (1, 1.0, 1), (2, 1.0, 2), (0, -1.0, 3), (1, -1.0, 4), (2, -1.0, 5)] {
            let own = turned_face(rot, axis, sign);
            let at = rot * face_point(own, 0.25, 0.75);
            let uv = roblox_editor_render::scene::decal_face_uv(face, at);
            assert!((face_point(face, uv.x, uv.y) - at).length() < 1e-5, "face {face}");
        }
    }
}
