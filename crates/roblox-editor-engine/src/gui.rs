//! GUI drawing and input: ScreenGui, SurfaceGui and BillboardGui with their
//! GuiObjects (Frame, TextLabel/Button/Box, ImageLabel/Button, ScrollingFrame,
//! CanvasGroup, ViewportFrame) and modifiers (UIListLayout, UIGridLayout,
//! UIPadding, UIScale, UIAspectRatioConstraint, UISizeConstraint,
//! UITextSizeConstraint, UICorner, UIGradient, UIStroke), following the public
//! Roblox docs and measured against Roblox Studio (offline Studio; see docs/MECHANICS.md).
//!
//! Every GUI is laid out in its own canvas (pixels), turned into egui shapes,
//! tessellated, clipped in canvas space, and only then mapped to the screen:
//! straight for ScreenGuis, through the 3D camera for SurfaceGuis (so a
//! tilted panel is drawn in perspective) and BillboardGuis. Fonts are Studio's
//! own font files from the content folder (fonts/families/*.json).
//!
//! gui_walk.rs lays out and draws one GUI; gui_input.rs places GUIs on the
//! screen and handles the mouse and keyboard.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard};

use egui::epaint::{Mesh, Vertex};
use egui::{Color32, FontFamily, Pos2, Rect, TextureHandle};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};

use roblox_editor_core::assets::{AssetStore, Fetch};
use roblox_editor_render::camera::Camera;
use roblox_editor_core::doc::{self, Document};
use roblox_editor_core::editable_source;
use roblox_editor_core::texture::downsample_max;
use roblox_editor_core::{mech, InputSink};
use roblox_editor_render::scene::{enum_u32, f32_of};

/// GUI image decodes running or waiting to upload at once; a further image
/// waits for a slot (estimate).
const GUI_DECODES_IN_FLIGHT: usize = 16;

#[path = "gui_input.rs"]
mod input;
pub use input::InlineEditResult;
#[path = "gui_asking.rs"]
mod asking;
pub use asking::{asking, question};
pub(crate) use input::surface_studs_canvas;
#[path = "gui_message.rs"]
mod message;
#[path = "gui_walk.rs"]
mod walk;
pub(crate) use walk::padded as read_padding;
#[path = "gui_fx.rs"]
mod fx;
#[path = "gui_gradient.rs"]
mod gradient;
use gradient::{recolor_galley_grad, Grad, GradGalleyKey, GradLut, GradSample};
#[cfg(test)]
use gradient::{grad_basis, linear_to_srgb, srgb_to_linear};
#[path = "gui_canvas_gpu.rs"]
mod canvas_gpu;
pub use canvas_gpu::prepare as prepare_canvases;
#[path = "gui_adorn.rs"]
mod adorn;
#[path = "gui_textbox.rs"]
pub mod textbox;
#[path = "gui_image_work.rs"]
pub mod image_work;
#[path = "gui_link.rs"]
pub mod link;
#[path = "gui_names.rs"]
pub(crate) mod names;

/// Fast map type for GUI layout readbacks (`AbsolutePosition`/`AbsoluteSize`/etc.).
pub type GuiLayoutMap = rustc_hash::FxHashMap<Ref, GuiBox>;

/// Incremental per-root GUI layout update delivered from the renderer (`Gui`) to
/// the play/script runtime without cloning unchanged `ScreenGui` trees.
#[derive(Clone, Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct GuiLayoutDelta {
    /// True when the entire layout map was reset (document switch / clear).
    pub reset: bool,
    /// Roots whose laid-out boxes changed: `(root_ref, root_box, child_boxes)`.
    pub updated: Vec<(Ref, Option<GuiBox>, Arc<[(Ref, GuiBox)]>)>,
    /// Roots that are no longer drawn and should be removed.
    pub removed: Vec<Ref>,
}

impl GuiLayoutDelta {
    pub fn is_empty(&self) -> bool {
        !self.reset && self.updated.is_empty() && self.removed.is_empty()
    }

    /// Merges a newer delta into `self` (coalescing multiple UI frames before a worker step).
    pub fn merge(&mut self, other: GuiLayoutDelta) {
        if other.reset {
            *self = other;
            return;
        }
        for r in other.removed {
            self.updated.retain(|(g, _, _)| *g != r);
            if !self.removed.contains(&r) {
                self.removed.push(r);
            }
        }
        for (g, rb, boxes) in other.updated {
            self.removed.retain(|&x| x != g);
            if let Some(slot) = self.updated.iter_mut().find(|(x, _, _)| *x == g) {
                *slot = (g, rb, boxes);
            } else {
                self.updated.push((g, rb, boxes));
            }
        }
    }
}

/// Compact class tag for hot GUI walk paths (avoids per-node `String` allocations).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum GuiClass {
    Other = 0,
    Frame,
    ScrollingFrame,
    CanvasGroup,
    TextLabel,
    InputActionLabel,
    TextButton,
    TextBox,
    ImageLabel,
    ImageButton,
    ViewportFrame,
    VideoFrame,
    VideoDisplay,
    Folder,
    ScreenGui,
    SurfaceGui,
    BillboardGui,
    DockWidgetPluginGui,
}

impl GuiClass {
    #[inline]
    pub(super) fn from_str(s: &str) -> Self {
        match s {
            "Frame" => Self::Frame,
            "ScrollingFrame" => Self::ScrollingFrame,
            "CanvasGroup" => Self::CanvasGroup,
            "TextLabel" => Self::TextLabel,
            "InputActionLabel" => Self::InputActionLabel,
            "TextButton" => Self::TextButton,
            "TextBox" => Self::TextBox,
            "ImageLabel" => Self::ImageLabel,
            "ImageButton" => Self::ImageButton,
            "ViewportFrame" => Self::ViewportFrame,
            "VideoFrame" => Self::VideoFrame,
            "VideoDisplay" => Self::VideoDisplay,
            "Folder" => Self::Folder,
            "ScreenGui" => Self::ScreenGui,
            "SurfaceGui" => Self::SurfaceGui,
            "BillboardGui" => Self::BillboardGui,
            "DockWidgetPluginGui" => Self::DockWidgetPluginGui,
            _ => Self::Other,
        }
    }

    #[inline]
    pub(super) fn is_text(self) -> bool {
        matches!(self, Self::TextLabel | Self::TextButton | Self::TextBox | Self::InputActionLabel)
    }

    #[inline]
    pub(super) fn is_button(self) -> bool {
        matches!(self, Self::TextButton | Self::ImageButton)
    }

    #[inline]
    pub(super) fn is_image(self) -> bool {
        matches!(self, Self::ImageLabel | Self::ImageButton)
    }

    #[inline]
    pub(super) fn is_video(self) -> bool {
        matches!(self, Self::VideoFrame | Self::VideoDisplay)
    }
}

/// Bitflags for enabled UI modifiers and child presence on a `CachedGuiNode`.
pub(super) mod mod_mask {
    pub(super) const UI_SCALE: u32 = 1 << 0;
    pub(super) const UI_PADDING: u32 = 1 << 1;
    pub(super) const UI_CORNER: u32 = 1 << 2;
    pub(super) const UI_GRADIENT: u32 = 1 << 3;
    pub(super) const UI_STROKE: u32 = 1 << 4;
    pub(super) const UI_SHADOW: u32 = 1 << 5;
    pub(super) const UI_LIST_LAYOUT: u32 = 1 << 6;
    pub(super) const UI_GRID_LAYOUT: u32 = 1 << 7;
    pub(super) const UI_TABLE_LAYOUT: u32 = 1 << 8;
    pub(super) const UI_PAGE_LAYOUT: u32 = 1 << 9;
    pub(super) const UI_SIZE_CONSTRAINT: u32 = 1 << 10;
    pub(super) const UI_ASPECT_CONSTRAINT: u32 = 1 << 11;
    pub(super) const UI_TEXT_SIZE_CONSTRAINT: u32 = 1 << 12;
    pub(super) const UI_FLEX_ITEM: u32 = 1 << 13;
    pub(super) const UI_DRAG_DETECTOR: u32 = 1 << 14;
    pub(super) const UI_BLUR: u32 = 1 << 15;
    pub(super) const PATH2D: u32 = 1 << 16;
    pub(super) const PARTICLE_EMITTER_2D: u32 = 1 << 17;
    pub(super) const HAS_GUI_CHILDREN: u32 = 1 << 18;
    pub(super) const HAS_ANY_MOD_CHILD: u32 = 1 << 19;
    pub(super) const HAS_LAYOUT: u32 = UI_LIST_LAYOUT | UI_GRID_LAYOUT | UI_TABLE_LAYOUT | UI_PAGE_LAYOUT;
    pub(super) const HAS_SIZE_MOD: u32 = UI_SIZE_CONSTRAINT | UI_ASPECT_CONSTRAINT;
}

/// Retained per-`Ref` snapshot of hot GUI properties and modifier links,
/// populated lazily and invalidated surgically by `cache_marks` and style updates.
#[derive(Clone, Copy)]
pub(super) struct CachedGuiNode {
    pub(super) parent: Ref,
    pub(super) class: GuiClass,
    pub(super) mods: u32,
    pub(super) ui_padding: Option<Ref>,
    pub(super) ui_corner: Option<Ref>,
    pub(super) ui_gradient: Option<Ref>,
    pub(super) ui_list_layout: Option<Ref>,
    pub(super) ui_grid_layout: Option<Ref>,
    pub(super) ui_table_layout: Option<Ref>,
    pub(super) ui_page_layout: Option<Ref>,
    pub(super) ui_size_constraint: Option<Ref>,
    pub(super) ui_aspect_constraint: Option<Ref>,
    pub(super) ui_text_size_constraint: Option<Ref>,
    pub(super) visible: bool,
    pub(super) clips: bool,
    pub(super) interactable: bool,
    pub(super) active: bool,
    pub(super) draggable: bool,
    pub(super) z_index: i32,
    pub(super) auto_size: u32,
    pub(super) size_constraint: u32,
    pub(super) border_mode: u32,
    pub(super) border_px: f32,
    pub(super) bg_trans: f32,
    pub(super) scale_val: f32,
    pub(super) size: [f32; 4],
    pub(super) pos: [f32; 4],
    pub(super) anchor: [f32; 2],
    pub(super) rotation: f32,
}

/// Where a GuiObject ended up (the values scripts read as AbsolutePosition /
/// AbsoluteSize / AbsoluteRotation), plus its text's size (TextBounds).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct GuiBox {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub rot: f32,
    pub text: Option<[f32; 2]>,
    /// Whether a text object's full layout fits inside its padded box (TextFits).
    pub text_fits: bool,
    /// A ScrollingFrame's canvas (CanvasSize / AutomaticCanvasSize), pixels;
    /// for a UIGridLayout, its AbsoluteCellCount.
    pub canvas: Option<[f32; 2]>,
    /// A ScrollingFrame's AbsoluteWindowSize, pixels;
    /// for a UIGridLayout, its AbsoluteCellSize.
    pub window: Option<[f32; 2]>,
    /// How that canvas was made, so the scroll range can be worked out again
    /// from CanvasSize before the next layout (a glide re-reads it each frame).
    pub canvas_fit: Option<CanvasFit>,
}

/// A ScrollingFrame's layout facts behind `GuiBox::canvas`: the canvas is
/// max(CanvasSize.Scale x parent_content + Offset x scale, floor).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct CanvasFit {
    /// The parent's content size that CanvasSize.Scale multiplies.
    pub basis: [f32; 2],
    /// The least canvas (frame less active scrollbar insets, or AutomaticCanvasSize content).
    pub floor: [f32; 2],
    /// The UI scale CanvasSize offsets were multiplied by.
    pub scale: f32,
}

/// ScrollingFrame multiplies canvas scale by its parent's content size,
/// but truncates the scaled offsets to integer pixels (Studio 0.747).
pub(crate) fn canvas_size(cs: [f32; 4], parent: [f32; 2], scale: f32) -> [f32; 2] {
    [cs[0] * parent[0] + (cs[1] * scale).trunc(), cs[2] * parent[1] + (cs[3] * scale).trunc()]
}

/// Absolute canvas and window sizes read back through the far corner.
pub(crate) fn extent_at(pos: f32, size: f32) -> f32 {
    ((pos + size) - pos).abs()
}

/// A scrollbar cuts the frame after the first corner read. The window
/// itself is read back through that same corner (including inverted axes).
pub(crate) fn scroll_extents(pos: f32, frame: f32, bar: f32, canvas: f32, inset: bool) -> (f32, f32) {
    let window = extent_at(pos, extent_at(pos, frame) - bar);
    let canvas = if inset && canvas == frame - bar { window } else { extent_at(pos, canvas) };
    (canvas, window)
}

/// Local origin inset and child basis, measured on scrolling frames in
/// Studio. The two insets are rounded separately, so subtracting them is
/// not interchangeable with using the canvas width directly.
pub(crate) fn canvas_axis(
    frame: f32, canvas: f32, inset_bar: Option<f32>, scroll: f32, scale: f32, density: f32,
    leading: [f32; 2], trailing: [f32; 2],
) -> (f32, f32) {
    let inverse = scale.recip();
    let offset = ((scroll * density).round() / density) * inverse;
    let local = canvas * inverse;
    let start = leading[0] * local + leading[1];
    let end = trailing[0] * local + trailing[1];
    let left = offset - start;
    let far = inset_bar.map_or(local, |bar| frame - bar) - offset;
    let right = far - end;
    let basis = (frame + left) - (frame - right);
    // Studio resolves the origin against the distance between the unpadded
    // edges. Sizing above instead pads each edge before subtracting. The two
    // orders differ at fractional scales, even when both edges are positive.
    let shift = if basis < 0.0 {
        right
    } else if leading[0] != 0.0 {
        let span = (frame + offset) - (frame - far);
        (leading[0] * span + leading[1]) - offset
    } else {
        -left
    };
    (shift * scale, basis.abs())
}

impl GuiBox {
    /// Whether a ScrollingFrame shows its horizontal bar, which then cuts the
    /// window's height. A vertical bar alone also leaves the canvas wider
    /// than the window, but has nothing to grab along the lower edge.
    pub fn shows_horizontal_bar(&self) -> bool {
        self.window.is_some_and(|window| window[1] < self.size[1].abs() - 0.5)
    }

    /// The canvas a ScrollingFrame would get now with CanvasSize `cs`
    /// (scale x, offset x, scale y, offset y), at its last laid-out size.
    pub fn canvas_for(&self, cs: [f32; 4]) -> Option<[f32; 2]> {
        let f = self.canvas_fit?;
        let size = canvas_size(cs, f.basis, f.scale);
        Some(std::array::from_fn(|i| extent_at(self.pos[i], size[i].max(f.floor[i]))))
    }
}

/// What the viewport's GUI and the client's scripts tell each other between
/// frames (crates/roblox-editor-engine/src/domains/gui_input.rs): which TextBox has the keyboard, what
/// is hovered / pressed (GuiObject.GuiState), which images have loaded
/// (ImageLabel.IsLoaded), and the focus changes each side asked for. One
/// play client per process, so one of these.
pub(crate) fn fallback_topbar_inset(width: f32, chat: bool) -> crate::ltypes::LRect {
    crate::ltypes::LRect {
        min: glam::Vec2::new(mech::gui_topbar_left(chat).min(width), 0.0),
        max: glam::Vec2::new(width, mech::GUI_TOP_INSET),
    }
}

/// Control point published from Luau `Path2D:SetControlPoints` for GUI rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Path2DPointData {
    /// `[x_scale, x_offset, y_scale, y_offset]`
    pub pos: [f32; 4],
    pub left: [f32; 4],
    pub right: [f32; 4],
}

/// A TextBox gained or lost the keyboard: (box, gained, enter pressed, the
/// mouse button and GUI position that caused it).
pub type FocusEvent = (Ref, bool, bool, Option<(u8, f32, f32)>);

/// A part of the core UI the player draws itself, asked for from the top bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CoreRequest {
    Menu,
    Emotes,
    /// The menu's Report page.
    Report,
    /// The menu's question before a respawn.
    Respawn,
    /// A controller's Start button: the menu opens or closes.
    MenuPad,
    /// A controller moves (right, down) in the open menu.
    MenuMove(i8, i8),
    /// It chooses what it is on.
    MenuPress,
    /// It goes this many tabs on.
    MenuTab(i8),
}

/// A script's CaptureFocus (`target` is Some) or ReleaseFocus (None).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FocusRequest {
    pub target: Option<Ref>,
    /// The key that the scripts had just heard: what is typed after it belongs to
    /// the TextBox, and its own character does not.
    pub after: Option<KeyPress>,
}

/// A press of a key as the scripts hear it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeyPress {
    /// Its KeyCode's name.
    pub key: String,
    /// The viewport's pass that heard it (`egui::Context::cumulative_pass_nr`):
    /// the same key can have gone down again since. None for a key that the
    /// scripts found held before the viewport reported the press.
    pub pass: Option<u64>,
}

#[derive(Default)]
pub struct GuiShare {
    /// The TextBox typing goes to (both sides keep this up to date).
    pub focus: Option<Ref>,
    /// Scripts' CaptureFocus and ReleaseFocus for the viewport.
    pub focus_req: Vec<FocusRequest>,
    /// The key whose InputBegan the scripts heard last, and when.
    pub heard_key: Option<(KeyPress, roblox_editor_core::time::Instant)>,
    /// The player's clicks / Enter / Esc changing focus, for the scripts to
    /// fire Focused / FocusLost in Studio's order: (box, gained, enter
    /// pressed, the mouse button and GUI position that caused it).
    pub focus_events: Vec<FocusEvent>,
    /// Live 1-based CursorPosition / SelectionStart mirrored between UI and Luau.
    pub tb_cursor: HashMap<Ref, i32>,
    pub tb_sel: HashMap<Ref, i32>,
    /// Script writes to TextBox.CursorPosition / SelectionStart for the UI to pick up.
    pub tb_script_sel: Vec<(Ref, Option<i32>, Option<i32>)>,
    /// Initial 1-based caret position from a mouse click that focused a TextBox.
    pub tb_focus_click: Option<(Ref, usize)>,
    pub hovered: HashSet<Ref>,
    pub pressed: Option<Ref>,
    /// Mouse button presses / releases over the view this frame, in order:
    /// (button, down, a GUI object took it).
    pub mouse_edges: Vec<(u8, bool, bool)>,
    /// Mouse buttons held over the view (1, 2, 3).
    pub buttons: [bool; 3],
    /// True while a touch finger is actively dragging a `Draggable` / `UIDragDetector` GUI object.
    pub touch_dragging: bool,
    /// A controller or the arrow keys drag the selected object (ui_drag.luau).
    pub selection_drag: bool,
    /// Mouse/touch drags of Draggable objects / UIDragDetectors for the scripts:
    /// (object, 0 begin / 1 move / 2 end, GUI x, y).
    pub drags: Vec<(Ref, u8, f32, f32)>,
    /// Fingers whose touch stopped being the pressed object's: a
    /// ScrollingFrame or UIPageLayout scrolls with it, or a Draggable object
    /// / UIDragDetector follows it (what took it, touch id). Their gestures
    /// end for GuiObjects (domains/gui_input.luau `gui_gesture`).
    pub touch_taken: Vec<(Ref, u32)>,
    /// Automatic viewport detail. None uses the manual detail setting.
    pub blur_detail: Option<u8>,
    /// ParticleEmitter2D:Emit(n) / Clear() from the scripts (n = 0: clear).
    pub p2d: Vec<(Ref, u32)>,
    /// GuiService's inspect menu (game_menu.rs draws it): None closed.
    pub inspect: Option<InspectView>,
    /// The player closed it (back arrow / Esc) since the scripts last looked.
    pub inspect_closed: bool,
    /// Mouse-wheel or touch-swipe page turns queued by the viewport UI for
    /// `UIPageLayout`s: `(layout_ref, delta -1/+1, is_touch)`.
    pub page_scrolls: Vec<(Ref, i8, bool)>,
    pub adorn_hot: bool,
    /// ... and it is a Handles / ArcHandles: the press is processed
    /// (UserInputService gameProcessed, no PluginMouse Button1Down: Studio,
    /// checks/plugins/widgets/captures/studio-core.txt). A HandleAdornment
    /// (Model Reflect's plane marker under the cursor) leaves it unprocessed.
    pub adorn_handles: bool,
    /// A CoreGui menu is open (`GuiService:SetMenuIsOpen` / inspect menu).
    pub core_menu_open: bool,
    /// Keyboard / gamepad selection cursor is visible (hidden on mouse input).
    pub selection_visible: bool,
    /// What the player asked for in the fallback top bar and the player draws.
    pub core_requests: Vec<CoreRequest>,
    /// Emote error toast message (e.g. "You can't use Emotes right now.").
    pub emote_notice: Option<String>,
}

/// What scripts and the drawing publish for one another by instance or document,
/// and the player's own settings: the same for every client of a playtest.
#[derive(Default)]
pub struct Published {
    /// Image content ids decoded for drawing.
    pub loaded: HashSet<String>,
    /// UIPageLayout scroll: (page it leaves, page it goes to, tween alpha, direction -1/0/+1).
    pub pages: HashMap<Ref, (Ref, Ref, f32, i8)>,
    /// Bumped whenever `pages` changes so cached ScreenGuis re-walk.
    pub pages_rev: u64,
    /// Path2D control points published by scripts, keyed by Path2D instance Ref.
    pub path2d: HashMap<Ref, Vec<Path2DPointData>>,
    /// Bumped whenever `path2d` changes so cached ScreenGuis re-walk.
    pub path2d_rev: u64,
    /// Bounded `(path2d_rev, path2d_ref)` log for surgical cache invalidation.
    pub path2d_dirty_log: std::collections::VecDeque<(u64, Ref)>,
    /// Lowest `path2d_rev` still retained in `path2d_dirty_log` (strictly greater means overflow).
    pub path2d_dirty_floor: u64,
    /// Custom child order computed by Luau `UIGridStyleLayout:SetCustomSortFunction`.
    pub custom_sorts: HashMap<Ref, Vec<Ref>>,
    /// Bumped whenever `custom_sorts` changes so cached ScreenGuis re-walk.
    pub custom_sorts_rev: u64,
    /// Bounded `(custom_sorts_rev, layout_ref)` log for surgical cache invalidation.
    pub custom_sorts_dirty_log: std::collections::VecDeque<(u64, Ref)>,
    pub custom_sorts_dirty_floor: u64,
    /// The AnimationPlayer frame an ImageLabel shows in place of its Image.
    pub sprites: HashMap<Ref, crate::runtime::domains::anim::anim_images::Shown>,
    /// Bumped whenever `sprites` changes, so those labels' ScreenGuis re-walk.
    pub sprites_rev: u64,
    /// Effective styled properties applied by StyleSheets per document id,
    /// isolated from DOM `Instance.properties` so scripts read own/default
    /// values from `inst[k]` while layout & painting read the styled values
    /// and concurrent documents (Edit / Server / Client) never clobber one another.
    pub styled_by_doc: rustc_hash::FxHashMap<u64, Arc<StyledPropMap>>,
    /// Maps a presentation mirror document id (from `RenderSnapshot::apply`) to
    /// the live source document id whose `styled_by_doc` entry it displays.
    pub styled_doc_alias: rustc_hash::FxHashMap<u64, u64>,
    /// Bumped whenever `styled_by_doc` or `styled_doc_alias` changes so cached ScreenGuis re-walk.
    pub styled_rev: u64,
    /// Bounded `(styled_rev, doc_id, target_ref)` log for surgical cache invalidation.
    /// `Ref::none()` acts as a full-document clear barrier (e.g., alias or clear_styled_doc).
    pub styled_dirty_log: std::collections::VecDeque<(u64, u64, Ref)>,
    pub styled_dirty_floor: u64,
    /// The nodes of `styled_by_doc` written since `link` last sent them;
    /// None where the viewport reads this very share.
    pub styled_changes: Option<HashSet<(u64, Ref)>>,
    /// `UserGameSettings.UiNavigationKeyBindEnabled == false` disables `\` toggle.
    pub ui_nav_toggle_disabled: bool,
    /// Pending window fullscreen change requested by `UserGameSettings.Fullscreen`.
    pub fullscreen_req: Option<bool>,
    /// Pending MicroProfiler toggle requested by `UserGameSettings.OnScreenProfilerEnabled`.
    pub microprofiler_req: Option<bool>,
    /// Client `UserGameSettings.SavedQualityLevel` (0 = Automatic, 1..=10 = Manual).
    pub saved_quality: Option<u8>,
}

/// What the inspect menu shows: "<name>'s Avatar", the Robux total of
/// what's for sale, and the worn items (name, price or None off sale);
/// `loading` until the lookups come back.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InspectView {
    pub title: String,
    pub robux: i64,
    pub items: Vec<(String, Option<i64>)>,
    pub loading: bool,
    pub scroll: f32,
}

/// Three GUI channels: 0 the game's (the Play client and the viewport's
/// GUIs, and the Play client's plugin widgets: one DataModel, one focused
/// TextBox), 1 the edit DataModel's plugins (their dock widgets and
/// CoreGui, src/plugin_host/widgets_ui.rs), 2 the Play server's plugin
/// widgets. `share_channel` selects one for this thread; the plugin host
/// selects 1 while the edit VM runs and while plugin GUIs are drawn.
///
/// The channels belong to the whole program. A test steps its scripts and draws
/// on one thread and has channels of its own: tests run beside each other.
#[derive(Default)]
struct Channel {
    share: Mutex<GuiShare>,
    published: Mutex<Published>,
    /// `Published::styled_rev`, and whether any document has styled nodes.
    styled_rev: std::sync::atomic::AtomicU64,
    has_styled: std::sync::atomic::AtomicBool,
}

fn channel() -> &'static Channel {
    type Channels = [Channel; 3];
    #[cfg(not(test))]
    let channels = {
        static CHANNELS: std::sync::OnceLock<Channels> = std::sync::OnceLock::new();
        CHANNELS.get_or_init(Default::default)
    };
    #[cfg(test)]
    let channels = {
        thread_local!(static CHANNELS: &'static Channels = Box::leak(Box::default()));
        CHANNELS.with(|c| *c)
    };
    &channels[SHARE_CHANNEL.with(|c| c.get()).min(2) as usize]
}

/// The focus, presses, menus and requests between the viewport and the scripts
/// of the client this thread works for (`select_client`), else of its channel.
/// Whoever needs `published` too locks this one first.
pub fn share() -> MutexGuard<'static, GuiShare> {
    let own = CLIENT.with(|c| c.borrow().as_ref().map(|client| client.share));
    own.unwrap_or(&channel().share).lock().unwrap_or_else(|e| e.into_inner())
}

/// What is known by instance or document in this thread's channel.
pub fn published() -> MutexGuard<'static, Published> {
    channel().published.lock().unwrap_or_else(|e| e.into_inner())
}

/// One of several clients that play in this program has a `GuiShare` of its own:
/// its text field, its presses and its menus are no other client's.
pub struct ClientGui {
    share: &'static Mutex<GuiShare>,
}

/// The shares of clients that left, for the next ones.
static FREE_SHARES: Mutex<Vec<&'static Mutex<GuiShare>>> = Mutex::new(Vec::new());

impl ClientGui {
    pub fn new() -> Arc<Self> {
        let free = FREE_SHARES.lock().unwrap_or_else(|e| e.into_inner()).pop();
        Arc::new(Self { share: free.unwrap_or_else(|| Box::leak(Box::default())) })
    }
}

impl Drop for ClientGui {
    fn drop(&mut self) {
        *self.share.lock().unwrap_or_else(|e| e.into_inner()) = GuiShare::default();
        FREE_SHARES.lock().unwrap_or_else(|e| e.into_inner()).push(self.share);
    }
}

thread_local! {
    static SHARE_CHANNEL: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static CLIENT: RefCell<Option<Arc<ClientGui>>> = const { RefCell::new(None) };
}

/// Selects the client this thread works for from now on (None: the only one,
/// or none).
pub fn select_client(client: Option<Arc<ClientGui>>) {
    let before = CLIENT.with(|c| c.replace(client));
    drop(before);
}

/// Selects this thread's GUI channel (see `Channel`) until the guard drops.
pub fn share_channel(ch: u8) -> ShareChannel {
    ShareChannel { channel: SHARE_CHANNEL.with(|c| c.replace(ch)), client: CLIENT.with(|c| c.take()) }
}

/// Selects a client for this thread (see `select_client`) until the guard drops.
pub fn client_share(client: Arc<ClientGui>) -> ShareChannel {
    ShareChannel { channel: SHARE_CHANNEL.with(|c| c.get()), client: CLIENT.with(|c| c.replace(Some(client))) }
}

pub struct ShareChannel {
    channel: u8,
    client: Option<Arc<ClientGui>>,
}

/// Keeps the channels beside the game's to one test at a time: they belong to
/// the whole process, and tests run on several threads.
#[cfg(test)]
pub(crate) fn alone_on_channels() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Isolate tests using the shared GUI channels from unrelated game input.
#[cfg(test)]
pub(crate) fn own_share() -> (ShareChannel, MutexGuard<'static, ()>) {
    let guard = alone_on_channels();
    (share_channel(2), guard)
}

impl Drop for ShareChannel {
    fn drop(&mut self) {
        SHARE_CHANNEL.with(|c| c.set(self.channel));
        select_client(self.client.take());
    }
}

/// Isolated StyleSheet-applied property values per instance Ref.
pub type StyledPropMap = rustc_hash::FxHashMap<Ref, StyledNode>;

#[derive(Clone, Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct StyledNode {
    /// Small flat `(prop, Variant)` list — 99% of styled nodes have 1-3 styled
    /// properties, so a `Vec` avoids a `FxHashMap` heap allocation per node.
    values: Vec<(rbx_dom_weak::Ustr, Variant)>,
    // Detached UI components participate in layout and paint, not in the
    // script-visible hierarchy. Real components are considered first.
    modifiers: Vec<Ref>,
    /// A detached component's own instance, as its host last synced: Play's
    /// presentation mirror copies the DataModel's tree only, so the walk
    /// reads a component it lacks (a StyleSheet's `::UIListLayout`, ...)
    /// from here (`modifier_class`, `eff_prop`).
    detached: Option<Arc<rbx_dom_weak::Instance>>,
}

impl StyledNode {
    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.modifiers.is_empty() && self.detached.is_none()
    }

    #[inline]
    fn get_val(&self, key: rbx_dom_weak::Ustr) -> Option<&Variant> {
        self.values.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    #[inline]
    fn set_val(&mut self, key: rbx_dom_weak::Ustr, val: Variant) {
        if let Some((_, existing)) = self.values.iter_mut().find(|(k, _)| *k == key) {
            *existing = val;
        } else {
            self.values.push((key, val));
        }
    }

    #[inline]
    fn remove_val(&mut self, key: rbx_dom_weak::Ustr) {
        if let Some(pos) = self.values.iter().position(|(k, _)| *k == key) {
            self.values.swap_remove(pos);
        }
    }
}

pub(crate) fn with_style_modifiers<T>(d: &Document, host: Ref, f: impl FnOnce(&[Ref]) -> T) -> T {
    ACTIVE_STYLED.with(|cell| {
        let snap = cell.borrow();
        let node = snap.as_ref().filter(|(id, _, _)| *id == d.id).and_then(|(_, _, map)| map.get(&host));
        f(node.map_or(&[], |n| n.modifiers.as_slice()))
    })
}

/// The detached style component `r` as its host last synced it, when `d`
/// has no instance `r` (Play's presentation mirror).
fn with_detached<T>(d: &Document, r: Ref, f: impl FnOnce(&rbx_dom_weak::Instance) -> T) -> Option<T> {
    if d.dom.get_by_ref(r).is_some() {
        return None;
    }
    ACTIVE_STYLED.with(|cell| {
        let snap = cell.borrow();
        let (id, _, map) = snap.as_ref()?;
        (*id == d.id).then_some(())?;
        map.get(&r)?.detached.as_deref().map(f)
    })
}

/// The class of `r`, a child or a detached style component of a GUI object.
pub(crate) fn modifier_class(d: &Document, r: Ref) -> Option<rbx_dom_weak::Ustr> {
    d.class_of(r).or_else(|| with_detached(d, r, |i| i.class))
}

thread_local! {
    /// `(doc_id, styled_rev, snapshot)` for the document currently entered on this thread.
    static ACTIVE_STYLED: std::cell::RefCell<Option<(u64, u64, Arc<StyledPropMap>)>> = const { std::cell::RefCell::new(None) };
    /// Fast-path cache for `alias_styled_doc` on the presentation thread: `(channel, mirror_id, source_id)`.
    static LAST_STYLED_ALIAS: std::cell::Cell<(u8, u64, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
}
/// RAII guard installing the active `Published::styled_by_doc` snapshot for
/// `doc_id` on this thread (zero-lock when unstyled or already entered at the current rev).
pub(crate) struct StyledGuard {
    prev: Option<Option<(u64, u64, Arc<StyledPropMap>)>>,
}

impl Drop for StyledGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            ACTIVE_STYLED.with(|c| *c.borrow_mut() = prev);
        }
    }
}

/// Binds the current channel's styled-property snapshot for `doc_id` while the
/// returned guard lives. Re-entrant calls for the same `(doc_id, styled_rev)` are no-ops.
#[inline]
pub(crate) fn enter_styled(doc_id: u64) -> StyledGuard {
    use std::sync::atomic::Ordering;
    if !channel().has_styled.load(Ordering::Acquire) {
        let need_clear = ACTIVE_STYLED.with(|c| c.borrow().is_some());
        if !need_clear {
            return StyledGuard { prev: None };
        }
        let prev = ACTIVE_STYLED.with(|c| c.borrow_mut().take());
        return StyledGuard { prev: Some(prev) };
    }
    let cur_rev = channel().styled_rev.load(Ordering::Acquire);
    let already = ACTIVE_STYLED.with(|c| c.borrow().as_ref().is_some_and(|(id, rev, _)| *id == doc_id && *rev == cur_rev));
    if already {
        return StyledGuard { prev: None };
    }
    let snap = {
        let sh = published();
        let eff_id = sh.styled_doc_alias.get(&doc_id).copied().unwrap_or(doc_id);
        sh.styled_by_doc
            .get(&eff_id)
            .filter(|m| !m.is_empty())
            .map(|m| (sh.styled_rev, m.clone()))
    };
    let next = snap.map(|(rev, m)| (doc_id, rev, m));
    let prev = ACTIVE_STYLED.with(|c| std::mem::replace(&mut *c.borrow_mut(), next));
    StyledGuard { prev: Some(prev) }
}

/// Associates a presentation mirror document (`mirror_doc_id`) with the live
/// source document (`source_doc_id`) so `enter_styled(mirror_doc_id)` reads the
/// source document's StyleSheet overlay without copying it per snapshot.
pub fn alias_styled_doc(mirror_doc_id: u64, source_doc_id: u64) {
    use std::sync::atomic::Ordering;
    if mirror_doc_id == source_doc_id {
        return;
    }
    let ch = SHARE_CHANNEL.with(|c| c.get()).min(2);
    if LAST_STYLED_ALIAS.with(|c| c.get()) == (ch, mirror_doc_id, source_doc_id) {
        return;
    }
    let mut sh = published();
    if sh.styled_doc_alias.get(&mirror_doc_id).copied() != Some(source_doc_id) {
        sh.styled_doc_alias.insert(mirror_doc_id, source_doc_id);
        if sh.styled_by_doc.contains_key(&source_doc_id) {
            sh.styled_rev = sh.styled_rev.wrapping_add(1).max(1);
            push_styled_dirty(&mut sh, source_doc_id, Ref::none());
            channel().styled_rev.store(sh.styled_rev, Ordering::Release);
        }
    }
    LAST_STYLED_ALIAS.with(|c| c.set((ch, mirror_doc_id, source_doc_id)));
}

/// Immutable, `Arc`-backed StyleSheet overlay captured alongside a `RenderSnapshot`
/// so the presentation thread can render DOM + StyleSheet state from the exact same tick.
#[derive(Clone, Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct StyledSnapshot {
    rev: u64,
    map: Option<Arc<StyledPropMap>>,
}

/// Captures an `O(1)` (`Arc::clone`) snapshot of `source_doc_id`'s current StyleSheet
/// overrides (for attaching to a `RenderSnapshot` on the simulation thread).
pub fn capture_styled_snapshot(source_doc_id: u64) -> StyledSnapshot {
    use std::sync::atomic::Ordering;
    if !channel().has_styled.load(Ordering::Acquire) {
        return StyledSnapshot::default();
    }
    let sh = published();
    StyledSnapshot {
        rev: sh.styled_rev,
        map: sh.styled_by_doc.get(&source_doc_id).cloned(),
    }
}

/// Installs a `StyledSnapshot` directly onto `mirror_doc_id` (removing any live alias
/// to `source_doc_id`) so presentation reads a tick-consistent StyleSheet overlay.
pub fn apply_styled_snapshot(mirror_doc_id: u64, snap: StyledSnapshot) {
    use std::sync::atomic::Ordering;
    let mut sh = published();
    let had_alias = sh.styled_doc_alias.remove(&mirror_doc_id).is_some();
    let same = match (sh.styled_by_doc.get(&mirror_doc_id), &snap.map) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !had_alias && same {
        return;
    }
    match snap.map {
        Some(m) if !m.is_empty() => {
            sh.styled_by_doc.insert(mirror_doc_id, m);
        }
        _ => {
            sh.styled_by_doc.remove(&mirror_doc_id);
        }
    }
    sh.styled_rev = sh.styled_rev.wrapping_add(1).max(snap.rev.max(1));
    push_styled_dirty(&mut sh, mirror_doc_id, Ref::none());
    let has = !sh.styled_by_doc.is_empty();
    let rev = sh.styled_rev;
    channel().has_styled.store(has, Ordering::Release);
    channel().styled_rev.store(rev, Ordering::Release);
    LAST_STYLED_ALIAS.with(|c| {
        if c.get().1 == mirror_doc_id {
            c.set((0, 0, 0));
        }
    });
}

/// Releases any retained StyleSheet overrides for a finished document so stopped
/// Play sessions do not accumulate entries in `Published::styled_by_doc`.
pub fn clear_styled_doc(doc_id: u64) {
    use std::sync::atomic::Ordering;
    LAST_STYLED_ALIAS.with(|c| {
        let (_, m, s) = c.get();
        if m == doc_id || s == doc_id {
            c.set((0, 0, 0));
        }
    });
    let mut sh = published();
    let removed_props = sh.styled_by_doc.remove(&doc_id).is_some();
    let prev_aliases = sh.styled_doc_alias.len();
    sh.styled_doc_alias.retain(|&m, &mut s| m != doc_id && s != doc_id);
    if removed_props || sh.styled_doc_alias.len() != prev_aliases {
        sh.styled_rev = sh.styled_rev.wrapping_add(1).max(1);
        push_styled_dirty(&mut sh, doc_id, Ref::none());
        let has = !sh.styled_by_doc.is_empty();
        let rev = sh.styled_rev;
        channel().has_styled.store(has, Ordering::Release);
        channel().styled_rev.store(rev, Ordering::Release);
        ACTIVE_STYLED.with(|c| {
            let mut slot = c.borrow_mut();
            if slot.as_ref().is_some_and(|(id, _, _)| *id == doc_id) {
                *slot = None;
            }
        });
    }
}
const DIRTY_LOG_CAP: usize = 4096;
const STYLED_DIRTY_HALF: usize = DIRTY_LOG_CAP / 2;

fn drop_active_styled(doc_id: u64) -> bool {
    // Drop this thread's cached snapshot for `doc_id` before `Arc::make_mut`
    // so in-place mutation avoids cloning the whole `StyledPropMap` when no
    // other thread holds a reference.
    ACTIVE_STYLED.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.as_ref().is_some_and(|(id, _, _)| *id == doc_id) {
            *slot = None;
            true
        } else {
            false
        }
    })
}

pub(crate) fn push_path2d_dirty(sh: &mut Published, r: Ref) {
    sh.path2d_rev = sh.path2d_rev.wrapping_add(1).max(1);
    let rev = sh.path2d_rev;
    if sh.path2d_dirty_log.len() >= DIRTY_LOG_CAP {
        if let Some((dropped_rev, _)) = sh.path2d_dirty_log.pop_front() {
            sh.path2d_dirty_floor = sh.path2d_dirty_floor.max(dropped_rev);
        }
    }
    sh.path2d_dirty_log.push_back((rev, r));
}

pub(crate) fn push_custom_sort_dirty(sh: &mut Published, r: Ref) {
    sh.custom_sorts_rev = sh.custom_sorts_rev.wrapping_add(1).max(1);
    let rev = sh.custom_sorts_rev;
    if sh.custom_sorts_dirty_log.len() >= DIRTY_LOG_CAP {
        if let Some((dropped_rev, _)) = sh.custom_sorts_dirty_log.pop_front() {
            sh.custom_sorts_dirty_floor = sh.custom_sorts_dirty_floor.max(dropped_rev);
        }
    }
    sh.custom_sorts_dirty_log.push_back((rev, r));
}

fn push_styled_dirty(sh: &mut Published, doc_id: u64, r: Ref) {
    let rev = sh.styled_rev;
    if sh.styled_dirty_log.len() >= DIRTY_LOG_CAP {
        if let Some((dropped_rev, _, _)) = sh.styled_dirty_log.pop_front() {
            sh.styled_dirty_floor = sh.styled_dirty_floor.max(dropped_rev);
        }
    }
    sh.styled_dirty_log.push_back((rev, doc_id, r));
}

/// Applies a batch of styled-property sets and deletions for `doc_id` into
/// `Published` and bumps `styled_rev` so layout and painting re-walk.
pub(crate) fn update_styled_props(
    doc_id: u64,
    sets: &[(Ref, rbx_dom_weak::Ustr, Variant)],
    dels: &[(Ref, Option<rbx_dom_weak::Ustr>)],
    modifiers: Vec<(Ref, Vec<(Ref, Arc<rbx_dom_weak::Instance>)>)>,
) {
    if sets.is_empty() && dels.is_empty() && modifiers.is_empty() {
        return;
    }
    let had_tl = drop_active_styled(doc_id);
    let mut sh = published();
    if let Some(mut changed) = sh.styled_changes.take() {
        changed.extend(dels.iter().map(|d| (doc_id, d.0)));
        changed.extend(sets.iter().map(|s| (doc_id, s.0)));
        for (host, components) in &modifiers {
            changed.insert((doc_id, *host));
            changed.extend(components.iter().map(|c| (doc_id, c.0)));
            // (those it had until now, too)
            let had = sh.styled_by_doc.get(&doc_id).and_then(|m| m.get(host)).map_or(&[][..], |n| &n.modifiers);
            changed.extend(had.iter().map(|c| (doc_id, *c)));
        }
        sh.styled_changes = Some(changed);
    }
    let map = Arc::make_mut(sh.styled_by_doc.entry(doc_id).or_default());
    if sets.len() > 16 {
        map.reserve(sets.len());
    }
    let mut dirty_overflow = sets.len() + dels.len() + modifiers.len() > STYLED_DIRTY_HALF;
    let mut dirty_refs: rustc_hash::FxHashSet<Ref> = Default::default();
    for &(r, key) in dels {
        if !dirty_overflow {
            dirty_refs.insert(r);
            if dirty_refs.len() > STYLED_DIRTY_HALF {
                dirty_overflow = true;
                dirty_refs.clear();
            }
        }
        if let Some(m) = map.get_mut(&r) {
            // (all its values, or one; its components stay with their host)
            match key {
                Some(k) => m.remove_val(k),
                None => m.values.clear(),
            }
            if m.is_empty() {
                map.remove(&r);
            }
        }
    }
    for (r, k, v) in sets {
        if !dirty_overflow {
            dirty_refs.insert(*r);
            if dirty_refs.len() > STYLED_DIRTY_HALF {
                dirty_overflow = true;
                dirty_refs.clear();
            }
        }
        map.entry(*r).or_default().set_val(*k, v.clone());
    }
    for (host, components) in modifiers {
        if !dirty_overflow {
            dirty_refs.insert(host);
        }
        let refs: Vec<Ref> = components.iter().map(|(c, _)| *c).collect();
        let old = map.get_mut(&host).map(|m| std::mem::replace(&mut m.modifiers, refs.clone())).unwrap_or_default();
        // (a component the host no longer has is forgotten)
        for gone in old.into_iter().filter(|c| !refs.contains(c)) {
            if !dirty_overflow {
                dirty_refs.insert(gone);
            }
            if let Some(m) = map.get_mut(&gone) {
                m.detached = None;
                if m.is_empty() {
                    map.remove(&gone);
                }
            }
        }
        for (c, inst) in components {
            if !dirty_overflow {
                dirty_refs.insert(c);
            }
            map.entry(c).or_default().detached = Some(inst);
        }
        if refs.is_empty() {
            if map.get(&host).is_some_and(StyledNode::is_empty) {
                map.remove(&host);
            }
        } else {
            map.entry(host).or_default().modifiers = refs;
        }
        if !dirty_overflow && dirty_refs.len() > STYLED_DIRTY_HALF {
            dirty_overflow = true;
            dirty_refs.clear();
        }
    }
    let dirty = (!dirty_overflow).then_some(dirty_refs.into_iter());
    styled_changed(sh, doc_id, had_tl, dirty);
}

/// `doc_id`'s styled nodes were just written: a new revision for the readers.
fn styled_changed(
    mut sh: MutexGuard<'_, Published>,
    doc_id: u64,
    had_tl: bool,
    dirty: Option<impl ExactSizeIterator<Item = Ref>>,
) {
    use std::sync::atomic::Ordering;
    let doc_snap = sh.styled_by_doc.get(&doc_id).filter(|m| !m.is_empty()).cloned();
    if doc_snap.is_none() {
        sh.styled_by_doc.remove(&doc_id);
    }
    sh.styled_rev = sh.styled_rev.wrapping_add(1).max(1);
    if let Some(refs) = dirty.filter(|refs| refs.len() <= STYLED_DIRTY_HALF) {
        for r in refs {
            push_styled_dirty(&mut sh, doc_id, r);
        }
    } else {
        push_styled_dirty(&mut sh, doc_id, Ref::none());
    }
    let has = !sh.styled_by_doc.is_empty();
    let rev = sh.styled_rev;
    channel().has_styled.store(has, Ordering::Release);
    channel().styled_rev.store(rev, Ordering::Release);
    // Refresh any active thread-local snapshot for this document immediately.
    if had_tl {
        let next = doc_snap.map(|m| (doc_id, rev, m));
        ACTIVE_STYLED.with(|c| {
            *c.borrow_mut() = next;
        });
    }
}

/// The styled nodes written since the last call (`Published::styled_changes`).
fn take_styled() -> Vec<(u64, Ref, Option<StyledNode>)> {
    let mut sh = published();
    let changed = match &mut sh.styled_changes {
        Some(changed) if !changed.is_empty() => std::mem::take(changed),
        _ => return Vec::new(),
    };
    changed.into_iter().map(|(doc, r)| (doc, r, sh.styled_by_doc.get(&doc).and_then(|m| m.get(&r)).cloned())).collect()
}

/// Nodes another memory's `take_styled` gave.
fn put_styled(mut nodes: Vec<(u64, Ref, Option<StyledNode>)>) {
    nodes.sort_unstable_by_key(|n| n.0);
    for of_doc in nodes.chunk_by_mut(|a, b| a.0 == b.0) {
        let doc_id = of_doc[0].0;
        let had_tl = drop_active_styled(doc_id);
        let mut sh = published();
        let map = Arc::make_mut(sh.styled_by_doc.entry(doc_id).or_default());
        for (_, r, node) in &mut *of_doc {
            match node.take() {
                Some(node) => map.insert(*r, node),
                None => map.remove(r),
            };
        }
        styled_changed(sh, doc_id, had_tl, Some(of_doc.iter().map(|entry| entry.1)));
    }
}

/// Before a playtest: what scripts published for the last one's objects.
fn forget_published() {
    let docs: Vec<u64> = published().styled_by_doc.keys().copied().collect();
    for doc in docs {
        clear_styled_doc(doc);
    }
    let mut sh = published();
    sh.pages.clear();
    sh.pages_rev = sh.pages_rev.wrapping_add(1);
    sh.path2d.clear();
    sh.path2d_rev = sh.path2d_rev.wrapping_add(1);
    sh.path2d_dirty_log.clear();
    sh.path2d_dirty_floor = sh.path2d_rev;
    sh.custom_sorts.clear();
    sh.custom_sorts_rev = sh.custom_sorts_rev.wrapping_add(1);
    sh.custom_sorts_dirty_log.clear();
    sh.custom_sorts_dirty_floor = sh.custom_sorts_rev;
    sh.sprites.clear();
    sh.sprites_rev = sh.sprites_rev.wrapping_add(1);
    (sh.ui_nav_toggle_disabled, sh.saved_quality) = (false, None);
    drop(sh);
    let mut sh = share();
    sh.hovered.clear();
    (sh.pressed, sh.inspect, sh.core_menu_open, sh.selection_visible) = (None, None, false, false);
}

fn variant_matches_default(own: &Variant, def: &Variant) -> bool {
    if own == def {
        return true;
    }
    match (own, def) {
        (Variant::Float32(a), Variant::Float64(b)) => (*a as f64 - *b).abs() <= 1e-5,
        (Variant::Float64(a), Variant::Float32(b)) => (*a - *b as f64).abs() <= 1e-5,
        (Variant::Color3(a), Variant::Color3uint8(b)) => {
            (a.r - b.r as f32 / 255.0).abs() <= 0.004
                && (a.g - b.g as f32 / 255.0).abs() <= 0.004
                && (a.b - b.b as f32 / 255.0).abs() <= 0.004
        }
        (Variant::Color3uint8(a), Variant::Color3(b)) => {
            (a.r as f32 / 255.0 - b.r).abs() <= 0.004
                && (a.g as f32 / 255.0 - b.g).abs() <= 0.004
                && (a.b as f32 / 255.0 - b.b).abs() <= 0.004
        }
        (Variant::Content(a), Variant::ContentId(b)) => a.as_uri().unwrap_or("") == b.as_str(),
        (Variant::ContentId(a), Variant::Content(b)) => a.as_str() == b.as_uri().unwrap_or(""),
        (Variant::Content(a), Variant::String(b)) => a.as_uri().unwrap_or("") == b.as_str(),
        (Variant::String(a), Variant::Content(b)) => a.as_str() == b.as_uri().unwrap_or(""),
        (Variant::ContentId(a), Variant::String(b)) => a.as_str() == b.as_str(),
        (Variant::String(a), Variant::ContentId(b)) => a.as_str() == b.as_str(),
        _ => false,
    }
}

fn styled_content_twin(name: &str) -> Option<&'static str> {
    match name {
        "Image" => Some("ImageContent"),
        "HoverImage" => Some("HoverImageContent"),
        "PressedImage" => Some("PressedImageContent"),
        "TopImage" => Some("TopImageContent"),
        "MidImage" => Some("MidImageContent"),
        "BottomImage" => Some("BottomImageContent"),
        _ => None,
    }
}

fn own_prop_overrides(inst: &rbx_dom_weak::Instance, name: &str) -> bool {
    let check = |prop_name: &str| -> bool {
        let Some(k) = rbx_dom_weak::Ustr::from_existing(prop_name) else {
            return false;
        };
        let Some(own_v) = inst.properties.get(&k) else {
            return false;
        };
        let def = doc::class_default(inst.class.as_str(), prop_name)
            .or_else(|| (prop_name == "Enabled").then_some(Variant::Bool(true)));
        match def {
            Some(def_v) => !variant_matches_default(own_v, &def_v),
            None => true,
        }
    };
    if check(name) {
        return true;
    }
    if let Some(twin) = styled_content_twin(name) {
        if check(twin) {
            return true;
        }
    }
    if name == "FontFace" && check("Font") {
        return true;
    }
    false
}

/// Looks up an active StyleSheet override for `(r, name)` if `r`'s own DOM
/// property is unset or at its class default.
#[inline]
pub(crate) fn styled_override(d: &Document, r: Ref, name: &str) -> Option<Variant> {
    match styled_read(d, r, name) {
        Styled::Value(v) => Some(v),
        _ => None,
    }
}

/// What `styled_read` found for a property.
enum Styled {
    /// The StyleSheet's value.
    Value(Variant),
    /// A detached style component the document lacks: its own value.
    Own(Option<Variant>),
    /// Nothing styled: the document's own property.
    Doc,
}

fn styled_read(d: &Document, r: Ref, name: &str) -> Styled {
    ACTIVE_STYLED.with(|cell| {
        let borrow = cell.borrow();
        let Some((doc_id, _, map)) = borrow.as_ref() else { return Styled::Doc };
        let Some(node) = map.get(&r).filter(|_| *doc_id == d.id) else { return Styled::Doc };
        let key = rbx_dom_weak::Ustr::from_existing(name);
        let styled_v = key.and_then(|k| node.get_val(k)).or_else(|| {
            styled_content_twin(name)
                .and_then(rbx_dom_weak::Ustr::from_existing)
                .and_then(|k| node.get_val(k))
        });
        let (inst, own) = match d.dom.get_by_ref(r) {
            Some(inst) => (inst, false),
            None => match node.detached.as_deref() {
                Some(inst) => (inst, true),
                None => return Styled::Doc,
            },
        };
        match styled_v {
            Some(v) if !own_prop_overrides(inst, name) => Styled::Value(v.clone()),
            _ if own => Styled::Own(key.and_then(|k| inst.properties.get(&k).cloned())),
            _ => Styled::Doc,
        }
    })
}

/// Borrow an effective property `&Variant` without cloning `Variant` or `String`.
#[inline]
pub(super) fn with_eff_prop<R>(
    d: &Document,
    r: Ref,
    key: rbx_dom_weak::Ustr,
    f: impl FnOnce(Option<&Variant>) -> R,
) -> R {
    ACTIVE_STYLED.with(|cell| {
        let borrow = cell.borrow();
        if let Some((doc_id, _, map)) = borrow.as_ref() {
            if *doc_id == d.id {
                if let Some(node) = map.get(&r) {
                    let name = key.as_str();
                    let styled_v = node.get_val(key).or_else(|| {
                        styled_content_twin(name)
                            .and_then(rbx_dom_weak::Ustr::from_existing)
                            .and_then(|k| node.get_val(k))
                    });
                    let (inst, own) = match d.dom.get_by_ref(r) {
                        Some(inst) => (Some(inst), false),
                        None => (node.detached.as_deref(), true),
                    };
                    if let Some(inst) = inst {
                        match styled_v {
                            Some(v) if !own_prop_overrides(inst, name) => return f(Some(v)),
                            _ if own => return f(inst.properties.get(&key)),
                            _ => return f(inst.properties.get(&key)),
                        }
                    }
                }
            }
        }
        drop(borrow);
        f(d.dom.get_by_ref(r).and_then(|i| i.properties.get(&key)))
    })
}

/// Borrow an effective string/content property `&str` without allocating a `String`.
#[inline]
pub(super) fn with_eff_str<R>(
    d: &Document,
    r: Ref,
    key: rbx_dom_weak::Ustr,
    f: impl FnOnce(&str) -> R,
) -> R {
    with_eff_prop(d, r, key, |v| match v {
        Some(Variant::String(s)) => f(s.as_str()),
        Some(Variant::ContentId(c)) => f(c.as_str()),
        Some(Variant::Content(c)) => f(c.as_uri().unwrap_or("")),
        _ => f(""),
    })
}

/// Effective property read for GUI layout & painting: returns the StyleSheet
/// styled value when active and not overridden by a non-default own property,
/// otherwise falls back to `d.prop(r, name)` (for a detached style component
/// the document lacks, its own value as its host last synced).
#[inline]
pub(crate) fn eff_prop(d: &Document, r: Ref, name: &str) -> Option<Variant> {
    match styled_read(d, r, name) {
        Styled::Value(v) => Some(v),
        Styled::Own(v) => v,
        Styled::Doc => d.prop(r, name),
    }
}

/// Whether `(r, name)` has either an explicit DOM property or an active styled value.
#[inline]
pub(crate) fn has_eff_prop(d: &Document, r: Ref, name: &str) -> bool {
    if d.dom
        .get_by_ref(r)
        .is_some_and(|i| rbx_dom_weak::Ustr::from_existing(name).is_some_and(|k| i.properties.contains_key(&k)))
    {
        return true;
    }
    styled_override(d, r, name).is_some()
}

/// Something for the game to hear about (fired on the client).
#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub enum GuiEvent {
    /// Instance, event name, arguments.
    Fire(Ref, #[cfg_attr(target_arch = "wasm32", serde(deserialize_with = "event_name"))] SignalName, Vec<GuiArg>),
    /// A TextBox's text typed by the player.
    SetText(Ref, String),
    /// A TextBox edit/navigation commit with Roblox's exact signal ordering
    /// (all fields updated first, then CursorPosition -> SelectionStart -> Text).
    TextBoxUpdate {
        r: Ref,
        text: Option<String>,
        cursor: Option<i32>,
        selection: Option<i32>,
        seq: u64,
    },
    /// GuiService.SelectedObject moved by keyboard navigation.
    Select(Option<Ref>),
    /// GuiService.SelectedCoreObject moved by keyboard navigation.
    SelectCore(Option<Ref>),
    /// GuiObject.GuiState may have changed (hover / press / focus transition).
    GuiStateChanged(Ref),
    /// ScrollingFrame.CanvasPosition moved by the wheel (pixels).
    Scroll(Ref, [f32; 2]),
    /// ScrollingFrame.CanvasPosition dragged directly by a touch finger (pixels).
    TouchScroll(Ref, [f32; 2]),
}

#[derive(Debug, Clone)]
pub(crate) struct PendingTextBoxEdit {
    pub(crate) r: Ref,
    pub(crate) base_doc_text: String,
    pub(crate) sent: std::collections::VecDeque<(u64, String)>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum TouchScrollMode {
    Content,
    ThumbY(f32),
    ThumbX(f32),
    PageSwipe { pl: Ref, vertical: bool },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TouchScroll {
    pub sf: Ref,
    pub start: Pos2,
    pub last: Pos2,
    pub dragging: bool,
    pub mode: TouchScrollMode,
}

#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub enum GuiArg {
    /// An InputObject: mouse button (1/2, 0 = none), began, position.
    Input {
        button: u8,
        began: bool,
        x: f32,
        y: f32,
    },
    #[allow(dead_code)]
    Bool(bool),
    Num(f64),
    /// A finger's InputObject (mouse-as-touch on a simulated device): the
    /// same object UserInputService's Touch events carry. State 0 Begin,
    /// 1 Change, 2 End.
    Touch {
        id: u32,
        state: u8,
        x: f32,
        y: f32,
    },
    /// Array of Vector2 positions for `GuiObject.TouchTap(touchPositions)`.
    TouchPositions(Vec<[f32; 2]>),
}

/// Cached layout of a drawn `TextBox` so pointer clicks, double-clicks, and drags
/// can hit-test exact glyph positions on the UI thread.
#[derive(Clone)]
pub(super) struct TextBoxLayout {
    pub galley: Arc<egui::Galley>,
    /// Text origin in canvas space (already includes horizontal scroll `-scroll_x`).
    pub text_origin: Pos2,
    /// Screen origin of the containing `ScreenGui` (None for world GUIs).
    pub screen_origin: Option<Pos2>,
    aff: walk::Aff,
    pub is_placeholder: bool,
    pub text: String,
}

/// An interactive object, in screen space, in draw order.
#[derive(Debug, Clone)]
struct Hit {
    r: Ref,
    quad: [Pos2; 4],
    clip: Option<[Pos2; 4]>,
    /// Clamped per-corner radii `[TL, TR, BR, BL]` in local canvas pixels (for rounded hit-testing).
    corner: [f32; 4],
    /// Unrotated local canvas rect (paired with `inv_aff` when `corner` has non-zero radii).
    local_rect: Rect,
    /// Inverse transform from screen space back to local canvas space (for rounded hit-testing).
    inv_aff: Option<walk::Aff>,
    button: bool,
    textbox: bool,
    /// Sinks clicks (Active, buttons, text boxes).
    sink: bool,
    scrolling: bool,
    /// ScrollingFrame: vertical scrollbar sits on the left (`VerticalScrollBarPosition == Left`).
    scroll_left: bool,
    /// ScrollingFrame: scaled scrollbar thickness in screen pixels.
    scroll_thickness: f32,
    /// `(layout_ref, wheel_enabled, touch_enabled, vertical_fill)`.
    page_layout: Option<(Ref, bool, bool, bool)>,
    drag: bool,
    painted: bool,
    /// InputSink where something set it (`sink` follows it).
    input_sink: Option<InputSink>,
    /// True when this hit came from a `CoreGui` root (e.g. SettingsHub, Topbar).
    core: bool,
    /// On a SurfaceGui, which takes clicks but not mouse movement.
    surface: bool,
}

enum Img {
    Ready {
        handle: TextureHandle,
        size: [usize; 2],
        base_bytes: usize,
        mip_bytes: usize,
        last_used: u64,
    },
    Failed,
}

struct EditableTex {
    handle: TextureHandle,
    size: [usize; 2],
    base_bytes: usize,
    gen: u64,
}

enum FxImg {
    Ready {
        handle: TextureHandle,
        bytes: usize,
        last_used: u64,
    },
    Failed,
}

/// A live effect texture keeps one handle as the image changes. Its texels
/// have straight alpha, so a GUI displaying the same image needs its own copy.
struct EditableFx {
    handle: TextureHandle,
    generation: u64,
    bytes: usize,
}

/// The worker returns the base image. egui-wgpu builds smaller levels on the GPU.
type DecodedImage = (String, Option<egui::ColorImage>);

/// What decides how large GUI and effect images are kept: a phone-sized UI
/// (`mobile_ui` on the web, iOS or Android), a low-VRAM GPU, an out-of-memory
/// error seen, and the GUI texture budget with the bytes already in it.
#[derive(Clone, Copy, Debug)]
struct ImagePressure {
    mobile: bool,
    low: bool,
    oom: bool,
    budget: usize,
    used: usize,
}

impl ImagePressure {
    /// The maximum side (px) and number of GPU mipmaps for a GUI image.
    /// Phones keep 512 px (this player's own limit, not a Roblox one: a
    /// 512 px atlas's ImageRectOffset / SliceCenter cells would halve and
    /// blur at 256; measured here, a 1024 px and a 512 px atlas then take
    /// 2,621,440 bytes of GUI texture memory instead of 655,360, about a
    /// tenth of the web's 24 MiB phone budget), with one mip; low-VRAM GPUs 512 px and two. An out-of-memory error drops to 64
    /// (phones, low VRAM) or 128 px without mips; the texture budget steps
    /// down to 256 px at half, 128 at four fifths and 64 when full.
    fn gui_image_limits(self) -> (u32, usize) {
        let (mut max_dim, mut max_mips) = if self.mobile {
            (512u32, 1usize)
        } else if self.low {
            (512u32, 2usize)
        } else {
            (u32::MAX, 8usize)
        };
        if self.oom {
            max_dim = max_dim.min(if self.low || self.mobile { 64 } else { 128 });
            max_mips = 0;
        }
        if self.budget < usize::MAX {
            let b = self.budget.max(1);
            if self.used >= b {
                max_dim = max_dim.min(64);
                max_mips = 0;
            } else if self.used.saturating_mul(5) >= b.saturating_mul(4) {
                max_dim = max_dim.min(128);
                max_mips = 0;
            } else if self.used.saturating_mul(2) >= b {
                max_dim = max_dim.min(if self.oom { 64 } else { 256 });
                max_mips = max_mips.min(1);
            }
        }
        (max_dim, max_mips)
    }

    /// The largest side (px) of a 3D effect image (particles, beams,
    /// trails): 256 on phones and low-VRAM GPUs, stepping down under an
    /// out-of-memory error and the texture budget.
    fn fx_image_max_dim(self) -> u32 {
        let small = self.low || self.mobile;
        let mut max_dim = if small { 256u32 } else { u32::MAX };
        if self.oom {
            max_dim = max_dim.min(if small { 64 } else { 128 });
        }
        if self.budget < usize::MAX {
            let b = self.budget.max(1);
            if self.used >= b {
                max_dim = max_dim.min(64);
            } else if self.used.saturating_mul(5) >= b.saturating_mul(4) {
                max_dim = max_dim.min(if small || self.oom { 64 } else { 256 });
            } else if self.used.saturating_mul(2) >= b {
                max_dim = max_dim.min(if small || self.oom { 64 } else { 512 });
            }
        }
        max_dim
    }
}

/// Whether an image has a side longer than `max_dim`.
fn larger(image: &egui::ColorImage, max_dim: u32) -> bool {
    image.size[0].max(image.size[1]) > max_dim as usize
}

fn gui_texture_options(want_mips: bool) -> egui::TextureOptions {
    if want_mips {
        egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear))
    } else {
        egui::TextureOptions::LINEAR
    }
}

/// RGBA8 bytes of the smaller levels allocated by egui-wgpu. A fixed
/// fraction of the base size would undercount long, narrow images.
fn mip_bytes_for([mut w, mut h]: [usize; 2], limit: usize) -> usize {
    let mut bytes = 0;
    for _ in 0..limit {
        if w <= 1 && h <= 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        bytes += w * h * 4;
    }
    bytes
}

fn decode_gui_image(bytes: &[u8], max_dim: u32) -> Option<egui::ColorImage> {
    // Keep GUI spritesheets crisp up to 512px on mobile AND preserve the
    // original image dimensions in `source_size` so `ImageRectOffset`,
    // `ImageRectSize`, and 9-slice `SliceCenter` stay aligned even when
    // downsampled or compacted.
    let (decoded, [orig_w, orig_h]) = roblox_editor_core::texture::decode_with_orig_size(bytes, 512).ok()?;
    let img = downsample_max(decoded, max_dim);
    let size = [img.width as usize, img.height as usize];
    let mut base = egui::ColorImage::from_rgba_unmultiplied(size, &img.pixels);
    base.source_size = egui::vec2(orig_w as f32, orig_h as f32);
    Some(base)
}

/// Decodes an image for 3D effects (particles, sparkles, beams, trails) as
/// straight (unpremultiplied) RGBA8. Studio's ParticleCustomFS,
/// ParticleCurveCrazySparklesFS and TrailFSLight sample unpremultiplied texels
/// and premultiply (or split RGB/A) in the fragment shader after filtering.
fn decode_fx_image(bytes: &[u8], max_dim: u32) -> Option<egui::ColorImage> {
    let img = roblox_editor_core::texture::decode(bytes).ok()?;
    Some(fx_pixels(downsample_max(img, max_dim)))
}

fn fx_pixels(img: roblox_editor_core::texture::Rgba) -> egui::ColorImage {
    let size = [img.width as usize, img.height as usize];
    // `Color32::from_rgba_premultiplied` stores the four bytes untouched so
    // wgpu uploads and mipmaps straight RGBA8 without egui premultiplication.
    let pixels = img
        .pixels
        .chunks_exact(4)
        .map(|p| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3]))
        .collect();
    egui::ColorImage {
        size,
        source_size: egui::vec2(size[0] as f32, size[1] as f32),
        pixels,
    }
}

/// GUI state kept between frames (textures, fonts, hover, focus).
/// Seconds clock for TextBox blink, double-click, and key-repeat timing:
/// follows simulated time under `--fixed-dt`, otherwise `egui`'s monotonic input time.
pub(super) fn ui_time(ctx: &egui::Context) -> f64 {
    roblox_editor_core::sim_clock::seconds().unwrap_or_else(|| ctx.input(|i| i.time))
}

/// A simulated device's screen (Device Simulator): the view's GUI is laid
/// out in device points, its whole screen `screen` around the safe area the
/// view's rect is, and drawn `scale` window points per device point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceFrame {
    pub screen: Rect,
    pub scale: f32,
}

#[derive(Default)]
pub struct Gui {
    /// Where the game's mouse is when it isn't the pointer: the middle of
    /// the view while LockCenter holds the cursor (mouse_lock::game_pointer).
    pub pointer_override: Option<Pos2>,
    /// The simulated device the view's GUI is laid out on, and the map from
    /// window points to its points for the pointer (`Gui::input`).
    pub device: Option<DeviceFrame>,
    pub pointer_map: Option<egui::emath::TSTransform>,
    /// Mouse-as-touch: the finger the pointer is (its touch id). The GUI
    /// then gets Touch InputObjects, no hover, and no right button or wheel.
    pub touch_id: Option<u32>,
    /// Finger supplying a plugin click when the platform sent no primary pointer down.
    pub(crate) plugin_touch: Option<u64>,
    /// Per-finger pressed GUI target `(ref, is_button)` for real multi-touch input (`Gui::input_touches`).
    pub(crate) touch_pressed: HashMap<u32, (Ref, bool)>,
    /// Buttons pressed through ones above them that sink nothing
    /// (InputSink None), by finger; the mouse is `MOUSE_PRESS`.
    pub(crate) passed_presses: HashMap<u32, Vec<Ref>>,
    /// Per-finger hovered GUI targets for real multi-touch input (`Gui::input_touches`).
    pub(crate) touch_hovered: HashMap<u32, HashSet<Ref>>,
    /// Per-finger active touch-scroll state on a `ScrollingFrame` (`Gui::input_touches`).
    pub(crate) touch_scroll: HashMap<u32, TouchScroll>,
    /// Per-finger active touch-drag state `(object_ref, start_pos, moved_past_slop)`
    /// for `Draggable` / `UIDragDetector` objects (`Gui::input_touches`).
    pub(crate) touch_dragging: HashMap<u32, (Ref, Pos2, bool)>,
    /// The inset input positions are measured below (InputObject.Position,
    /// MouseEnter's x, y): None, the game's top bar (GUI_TOP_INSET); a
    /// plugin widget's or the edit viewport's CoreGui: 0.
    pub input_inset: Option<f32>,
    /// Whether Roblox's chat button is on the top bar (the Chat CoreGui):
    /// where the bar's free area — GuiService.TopbarInset, and a ScreenGui
    /// with ScreenInsets TopbarSafeInsets — starts (`mech::gui_topbar_left`).
    /// Set by the view before each draw; None reads as on (Roblox's default).
    pub topbar_chat: Option<bool>,
    /// Free rectangle published by the client CoreScripts, in viewport pixels.
    pub topbar_inset: Option<crate::ltypes::LRect>,
    /// Hide Play Core UI (`CoreGui`: topbar, leaderboard, chat, backpack, …)
    /// while keeping game UI (`PlayerGui` and world GUIs) visible.
    pub hide_core_gui: bool,
    /// Hide what lies over the view (ScreenGuis, Messages, Humanoids' names)
    /// while keeping what stands in the world: SurfaceGuis, BillboardGuis,
    /// adornments. A film without the game's interface shows its signs.
    pub world_only: bool,
    /// SurfaceGui / BillboardGui triangles (AlwaysOnTop false) for the
    /// renderer's depth-tested pass, by egui texture (round 23).
    pub world_batches: Vec<roblox_editor_render::world_gui::GuiBatch>,
    /// Recycled `GuiBatch` vertex/index allocations reused across frames.
    pub(crate) world_batch_pool: Vec<roblox_editor_render::world_gui::GuiBatch>,
    /// ViewportFrames (drawn by the renderer, vf_render.rs): each one's
    /// render size from its last walk, the texture the renderer drew it
    /// into (`set_vf_textures`), the one that walk composited, and the
    /// frames drawn this frame (walked or from a kept GUI).
    vf_size: HashMap<Ref, [u32; 2]>,
    vf_tex: HashMap<Ref, (egui::TextureId, [u32; 2])>,
    vf_walked: HashMap<Ref, Option<egui::TextureId>>,
    vf_live: HashSet<Ref>,
    /// Planar meshes keep a logical ID while targets are resized or retired.
    /// Only the final world batches bind a real texture, in the same frame.
    planar_views: HashMap<egui::TextureId, PlanarMesh>,
    planar_serial: u64,
    images: HashMap<String, Img>,
    /// Nearest-neighbor GPU handles for `ResampleMode::Pixelated` images.
    images_nearest: HashMap<String, TextureHandle>,
    /// Decoded CPU pixels kept for `ResampleMode::Pixelated` and `CanvasGroup` offscreen compositing.
    images_cpu: HashMap<String, Arc<egui::ColorImage>>,
    /// TextureId → image id reverse lookup for `CanvasGroup` CPU rasterization.
    tex_to_id: HashMap<egui::TextureId, String>,
    /// Cached offscreen composited textures for `CanvasGroup` instances (CPU fallback / world GUIs).
    canvas_groups: HashMap<Ref, TextureHandle>,
    /// Cached `(size_px, radii, content_hash)` for CPU `CanvasGroup` textures so
    /// scrolling a `CanvasGroup` skips CPU rasterization and texture upload.
    canvas_group_cpu_key: rustc_hash::FxHashMap<Ref, ([usize; 2], [u32; 4], u64)>,
    /// CPU pixel mirrors of composited `CanvasGroup` textures (for nested CPU `CanvasGroup`s).
    canvas_group_cpu: HashMap<egui::TextureId, Arc<egui::ColorImage>>,
    /// Cached 256×1 premultiplied 1D Gaussian CDF lookup texture for `UIShadow`
    /// (plus CPU pixel mirror for CPU `CanvasGroup` rasterization).
    shadow_lut: Option<(TextureHandle, Arc<egui::ColorImage>)>,

    /// Persistent GPU offscreen render targets for ScreenGui `CanvasGroup` instances.
    gpu_canvas_groups: HashMap<Ref, canvas_gpu::GpuCanvasTarget>,
    /// Reverse lookup `TextureId -> CanvasGroup Ref` for bottom-up GPU pass scheduling.
    gpu_canvas_by_tex: HashMap<egui::TextureId, Ref>,
    /// Set by `GpuCanvasBatch::prepare_with_textures` when a child texture was not
    /// yet uploaded to `egui_wgpu::Renderer`; polled in `Gui::draw` to request repaint.
    gpu_canvas_missing: Arc<std::sync::atomic::AtomicBool>,
    /// Images being decoded off the main thread (`texture`), the channel
    /// their pixels come back on, and decoded ones waiting for their upload.
    images_decoding: HashSet<String>,
    /// Images currently `Fetch::Pending` in `AssetStore`; avoids re-probing
    /// `store.texture_content` on every walk until `wake_image_waiters` sees them land.
    images_pending: rustc_hash::FxHashSet<String>,
    image_decode: Option<(std::sync::mpsc::Sender<DecodedImage>, std::sync::mpsc::Receiver<DecodedImage>)>,
    images_ready: std::collections::VecDeque<DecodedImage>,
    /// Straight (unpremultiplied) RGBA textures for 3D effects (`fx_texture`).
    fx_images: HashMap<String, FxImg>,
    /// By image number, independent of the generation cached by an effect.
    editable_fx: HashMap<String, EditableFx>,
    fx_images_decoding: HashSet<String>,
    fx_image_decode: Option<(
        std::sync::mpsc::Sender<image_work::DecodedFx>,
        std::sync::mpsc::Receiver<image_work::DecodedFx>,
    )>,
    fx_images_ready: std::collections::VecDeque<image_work::DecodedFx>,
    /// What this frame made textures of already, for GUIs and for effects.
    image_arrivals: image_work::Arrivals,
    fx_image_arrivals: image_work::Arrivals,
    /// Estimated GPU bytes uploaded into egui for GUI + 3D effect textures.
    gui_vram_bytes: usize,
    /// Logged once when `gui_vram_bytes` hits `gpu_caps::gui_vram_budget()`.
    gui_vram_warned: bool,
    /// Frame counter for LRU eviction of unused GUI / FX textures.
    vram_frame: u64,
    /// Last `gpu_health::oom_epoch()` reacted to by reclaiming optional VRAM.
    last_oom_epoch: u64,
    /// Last `AssetStore::retry_epoch()` observed; advancing clears stale `Img::Failed` / `FxImg::Failed` and `fonts_failed`.
    last_retry_epoch: u64,
    /// Last `(studio_vfs::generation(), studio_content::generation(), studio_dir().is_some())`
    /// observed; advancing clears stale missing/failed font entries so Studio fonts load immediately.
    last_studio_content_sig: Option<(u64, u64, bool)>,
    /// EditableImage GPU textures (runtime/editable.rs) keyed by id without
    /// generation: slot `0` is bilinear (`ResampleMode::Default`), slot `1` is
    /// nearest-neighbor (`ResampleMode::Pixelated`). Each mode is uploaded
    /// lazily and updated in place when its generation advances.
    editable_images: [HashMap<String, EditableTex>; 2],
    /// Font file → `(FontFamily, confirmed_ready_in_egui)` once added to egui.
    fonts: rustc_hash::FxHashMap<String, (FontFamily, bool)>,
    /// Last `FONT_RESET_GEN` observed by `self.fonts` (cleared when `set_fonts` wipes dynamic families).
    fonts_reset_gen: u64,
    fonts_failed: HashSet<String>,
    /// Faces a web page or Nexa was asked for, by the file's ID. Their text
    /// stays in the default face until they come. The nearest other weight is
    /// asked for only once the answer is no.
    font_waits: HashMap<String, (u64, roblox_editor_core::studio_vfs::PreviewWait)>,
    /// Font files a game names by asset ID, on their way through `font_check`.
    font_checks: roblox_editor_core::asset_work::Jobs<Option<crate::font_check::Ligatures>>,
    /// The frame `draw` last began, and the last one with text that stood in
    /// for a checked face or with a check that ended (`decoding`).
    font_frame: u64,
    font_wait: Option<u64>,
    /// The document `preload_faces` last ran for.
    faces_preloaded: Option<u64>,
    /// Open font files here when faces were last chosen.
    open_fonts_seen: usize,
    /// egui font size per Roblox TextSize, by family.
    em_ratio: rustc_hash::FxHashMap<FontFamily, f32>,
    /// TextScaled sizes and reusable measurements of their size probes.
    text_fit: walk::TextFitCache,
    /// Per-root cached hit slices with bounding AABBs for O(1) root skipping
    /// and zero-clone reuse on cached ScreenGuis.
    hit_layers: Vec<(Rect, Arc<[Hit]>)>,
    /// Ad-hoc/loose hits (unit tests pushing directly onto `gui.hits`).
    hits: Vec<Hit>,
    /// Layout of everything drawn last frame. Kept from frame to frame: a
    /// GUI walked again replaces its own entries (`layout_from`), one no
    /// longer drawn takes them away; `layout_changed` tells the game.
    pub layout: GuiLayoutMap,
    layout_from: rustc_hash::FxHashMap<Ref, Vec<Ref>>,
    layout_roots: Vec<Ref>,
    /// Pending incremental per-root layout updates for the play worker.
    layout_delta: GuiLayoutDelta,
    /// Each drawn ScreenGui's place among ScreenGuis of its DisplayOrder:
    /// counted up when it is first drawn (it came into the PlayerGui or
    /// CoreGui, or was enabled again), the latest on top.
    screen_seq: HashMap<Ref, u64>,
    next_screen_seq: u64,
    layout_changed: bool,
    /// Combined active hover set (`pointer_hovered ∪ touch_hovered`), mirrored to `share().hovered`.
    hovered: HashSet<Ref>,
    /// Hover set driven by desktop / Virtual Mouse pointer input (`Gui::input_pointer`).
    pointer_hovered: HashSet<Ref>,
    pressed: Option<(Ref, u8)>,
    /// Whether the pointer was over a sinking GuiObject on the last `input` call.
    last_over_sink: bool,
    /// Whether `last_over_sink` was only because of a SurfaceGui.
    last_sink_on_surface: bool,
    /// Whether the mouse wheel was over a sinking / scrolling GuiObject on the last `input` call.
    last_wheel_sunk: bool,
    /// The object being dragged with the left button.
    dragging: Option<(Ref, Pos2, bool)>,
    /// Desktop mouse scrollbar thumb drag: `(sf_ref, is_horizontal, start_canvas_axis, start_pointer)`.
    pub(crate) mouse_scroll_drag: Option<(Ref, bool, f32, Pos2)>,
    /// ParticleEmitter2D particles (gui_fx.rs).
    p2d: HashMap<Ref, fx::Emitter>,
    p2d_clock: Option<roblox_editor_core::time::Instant>,
    p2d_dt: f32,
    pub focus: Option<Ref>,
    /// Live editing cursor (1-based UTF-8 byte offset, or -1 unfocused) & selection anchor.
    tb_cursor: i32,
    tb_sel: i32,
    /// Monotonic counter for `GuiEvent::TextBoxUpdate` text edits emitted by this `Gui`.
    tb_edit_seq: u64,
    /// Optimistic local text for the focused `TextBox` while `TextBoxUpdate` edits are
    /// in flight to the play/client worker, so a lagging mirrored `Document` never clamps
    /// `tb_cursor` behind newly typed characters or overwrites rapid keystrokes.
    tb_pending: Option<PendingTextBoxEdit>,
    /// Horizontal scroll offset (canvas px) per unwrapped TextBox.
    tb_scroll: HashMap<Ref, f32>,
    /// Last laid-out glyph geometry per drawn TextBox (for mouse click/drag hit-testing).
    tb_layouts: HashMap<Ref, TextBoxLayout>,
    /// TextBox currently being drag-selected with the left mouse button.
    tb_selecting: Option<Ref>,
    /// Last click inside a TextBox for double-click word selection (`egui` input time in seconds).
    tb_last_click: Option<(Ref, f64, Pos2)>,
    /// Caret blink anchor in `egui` input time (reset on every edit/navigation).
    tb_blink: f64,
    /// Active IME preedit composition string shown inline at the focused TextBox caret.
    pub(crate) ime_preedit: String,
    /// Per-TextBox vertical scroll offset (px) for multiline TextBoxes.
    pub(crate) tb_scroll_y: HashMap<Ref, f32>,
    /// Per-ScrollingFrame inertial coast velocity `([vx, vy] px/s, last_time_s)`.
    pub(crate) scroll_inertia: HashMap<Ref, ([f32; 2], f64)>,
    /// Last quantized gamepad thumbstick direction `(dx, dy)` for UI navigation edges.
    pub pad_nav_stick: (i8, i8),
    /// Last focused `Ref` that published `PlatformOutput::ime` (detects focus
    /// switches so `should_interrupt_composition` clears stale mobile/IME buffers).
    tb_ime_last_focus: Option<Ref>,
    /// `egui` input time (seconds) when the current `TextBox` or inline text edit
    /// gained focus (guards against stale browser blur events on the opening frames).
    tb_focus_at: f64,
    /// True when the currently focused `TextBox` gained focus programmatically via
    /// Lua `CaptureFocus()` rather than from a direct user tap/click.
    tb_script_focus: bool,
    /// When true (Edit mode / Plugin GUIs), programmatic `TextBox:CaptureFocus()`
    /// never opens the OS virtual keyboard on touch devices — only direct user
    /// taps on a visible `TextBox` do. Prevents plugins (e.g. Eclipse Animator)
    /// from popping the Android/iOS keyboard on every limb/part click.
    pub suppress_script_ime: bool,
    /// Internal clipboard mirror (synced alongside OS clipboard via `ctx.copy_text`,
    /// also enables headless Ctrl+C/X/V).
    tb_clipboard: String,
    /// Held navigation/delete key for synthetic key repeat when OS repeats aren't sent
    /// (e.g. headless harness holds). `(key, mods, pressed_at, last_repeat, saw_os_repeat)`.
    tb_held_key: Option<(egui::Key, egui::Modifiers, f64, f64, bool)>,
    /// What the keyboard gave while no TextBox had it, the newest last. A
    /// script's CaptureFocus comes frames after the key that caused it, and
    /// takes from here what was typed in between (gui_input.rs `keyboard`).
    /// Each with the pass that heard it, as in `KeyPress`.
    typed_ahead: std::collections::VecDeque<(u64, egui::Event)>,
    /// The last pass in which `keyboard` listened.
    keyboard_pass: u64,
    /// The keys whose presses the focused TextBox does not hear.
    held_before: Option<input::HeldBefore>,
    pub events: Vec<GuiEvent>,
    /// Per-instance mirror of `share().focus_events` so unit tests do not race
    /// with parallel runtime tests draining the process-global queue.
    #[cfg(test)]
    test_focus_events: Vec<(Ref, bool, bool, Option<(u8, f32, f32)>)>,
    /// The last button clicked (the self-test reads it).
    pub last_click: Option<Ref>,
    /// Shapes drawn last frame (the self-test counts them).
    pub drawn: usize,
    /// SurfaceGuis / BillboardGuis under Workspace, in tree order (kept by
    /// `sync_roots`), for the document `roots_doc`.
    world_roots: Vec<Ref>,
    world_roots_set: HashSet<Ref>,
    /// Whether the last `draw` listed a lit sign that is not under Workspace.
    lit_screen_signs: bool,
    /// Humanoids under Workspace (kept by `sync_roots`), for native overhead
    /// nameplates and health bars.
    humanoid_roots: Vec<Ref>,
    humanoid_roots_set: HashSet<Ref>,
    /// Handle adornments under Workspace (gui_adorn.rs).
    adorn_roots: HashSet<Ref>,
    /// Projected 2D screen bounding boxes of visible adornments drawn this
    /// frame (used for immediate touch hit-testing of plugin 3D gizmos on
    /// frame 1 before mobile camera look-touch claims the finger).
    pub(crate) adorn_screen_rects: Vec<Rect>,
    /// Recorded 2D screen-space geometry for visible `Handles` and `ArcHandles`
    /// drawn this frame (owned per-`Gui` so dropped instances never leak hits
    /// across reused allocations).
    pub(crate) handle_hits: adorn::HandleAdornHits,
    /// True once the viewport has collected depth-tested 3D adornments for GPU `AdornPass`,
    /// so the 2D `egui` adornment pass skips overdrawing `AlwaysOnTop = false` 3D shapes.
    pub(crate) depth_tested_adorn_gpu: bool,
    /// When true (`Roots::CoreGui`), 2D ScreenGui shapes are held aside in
    /// `deferred_screen` so the viewport can paint Studio's 3D gizmos and
    /// ViewCube underneath CoreGui ScreenGuis, then call `flush_deferred_screen`.
    pub defer_screen_shapes: bool,
    pub(crate) deferred_screen: Vec<egui::Shape>,
    pub(crate) deferred_clip: Option<Rect>,
    pub(crate) deferred_atlas_h: usize,
    /// Single-finger touch-scroll state for `ScrollingFrame`s inside Edit-mode
    /// `CoreGui` and `DockWidgetPluginGui` (`input_pointer`).
    pub(crate) pointer_touch_scroll: Option<(u64, TouchScroll)>,
    /// Overlay egui layers (such as the idle mobile Fly joystick zone) that
    /// yield pointer/touch events to painted/interactive `CoreGui` controls
    /// directly underneath them.
    pub pass_through_layers: Vec<egui::LayerId>,
    /// Adornments under the LocalPlayer's PlayerGui (`adorn_pg_of`), kept
    /// from the journal; their tree order once asked for (None: stale).
    adorn_pg: HashSet<Ref>,
    adorn_pg_of: Option<Ref>,
    adorn_pg_order: Option<Vec<Ref>>,
    roots_doc: u64,
    /// face_file per (family, weight, italic), with when it was looked up.
    faces: HashMap<(String, u32, bool), (FaceLookup, roblox_editor_core::time::Instant)>,
    /// Each GUI root's layout from its last walk (for frames it is skipped).
    root_boxes: rustc_hash::FxHashMap<Ref, Arc<[(Ref, GuiBox)]>>,
    /// ScreenGuis drawn as they were last frame (gui_input.rs `RootCache`).
    cache: rustc_hash::FxHashMap<Ref, input::RootCache>,
    /// Model adornees' boxes (`billboard_model_box`), invalidated through the
    /// document journal.
    billboard_model_boxes: HashMap<Ref, Option<(roblox_editor_core::math::Xform, Vec3)>>,
    /// Workspace SurfaceGuis' own placement properties (gui_input.rs
    /// `SurfaceSpec`), invalidated through the document journal.
    surface_specs: rustc_hash::FxHashMap<Ref, input::SurfaceSpec>,
    /// Each placed SurfaceSpec's corners for its host part's last CFrame and
    /// Size (gui_input.rs `SurfaceGeo`): recomputed when those change.
    surface_geo: rustc_hash::FxHashMap<Ref, Option<input::SurfaceGeo>>,
    /// Each drawn root's own ZIndexBehavior and ClipsDescendants (gui_input.rs
    /// `RootProps`), dropped with `surface_specs` by the journal.
    root_props: rustc_hash::FxHashMap<Ref, input::RootProps>,
    /// Reads from archived canvases can outlive the active walk's ownership.
    billboard_archive_owner: rustc_hash::FxHashMap<Ref, Ref>,
    /// Recent exact canvas layouts for each billboard.
    billboard_canvases: rustc_hash::FxHashMap<Ref, input::BillboardArchive>,
    /// Monotonic counter for LRU eviction of `billboard_canvases`.
    billboard_archive_tick: u64,
    /// What a cached ScreenGui's walk read → that ScreenGui: instances whose
    /// properties it read (`cache_owner`) and whose children it listed
    /// (`cache_kids`); per ScreenGui, both lists, to drop them again. A
    /// hidden menu's own changes (Place E animates its hidden Index menu every
    /// frame) touch nothing a walk read, so they leave the cache alone.
    /// (`cache_owner`: read instance → its GUI and the object whose walk
    /// read it.)
    cache_owner: rustc_hash::FxHashMap<Ref, (Ref, Ref, u32)>,
    /// Bumped per `cache_own`: which walk last read an instance.
    own_gen: u32,
    cache_kids: rustc_hash::FxHashMap<Ref, Ref>,
    cache_owned: rustc_hash::FxHashMap<Ref, (Vec<(Ref, Ref)>, Vec<Ref>)>,
    /// The current walk's reads (see `cache_owner`): (instance, reader).
    walk_reads: Vec<(Ref, Ref)>,
    walk_kids: Vec<Ref>,
    /// Each root's last walk's item, hit and box counts: its next walk's
    /// lists start that large (a lobby GUI walked every frame grew its
    /// replayed items by doubling, copying them about twice more).
    walk_sizes: rustc_hash::FxHashMap<Ref, [usize; 3]>,
    /// Active rotated clip half-planes (`[nx, ny, d]`, canvas space) while walking
    /// inside a rotated `CanvasGroup`.
    rot_clips: Vec<[f32; 3]>,
    rot_clips_arc: Option<Arc<[[f32; 3]]>>,
    /// The CoreGui roots as listed, kept from the journal (input::CorePlan).
    core_plan: Option<input::CorePlan>,
    /// Each drawn GuiObject's output from its last walk (gui_walk.rs
    /// `Memo`), replayed while its inputs are the same and no mark touched
    /// it or anything under it: Studio's per-node LayoutDirty /
    /// ViewportDirty bits.
    memo: rustc_hash::FxHashMap<Ref, Arc<walk::Memo>>,
    /// Roots evicted from `cache` solely by paint-only property marks since their
    /// last walk (layout/boxes/read-sets unchanged; skip layout wipe & delta).
    paint_only_roots: rustc_hash::FxHashSet<Ref>,
    /// Roots that received any non-paint-only mark since their last walk.
    layout_dirty_roots: rustc_hash::FxHashSet<Ref>,
    /// True during a `Walk` whose root was evicted solely by paint-only marks.
    walk_paint_only: bool,
    /// Cached scroll-invariant layout & AutomaticCanvasSize results per
    /// `ScrollingFrame`, preserved across `CanvasPosition`-only changes.
    scroll_cache: rustc_hash::FxHashMap<Ref, walk::ScrollLayoutCache>,
    /// Retained per-`Ref` GUI node cache (hot properties + modifier links),
    /// surgically invalidated on document marks and style updates.
    node_cache: rustc_hash::FxHashMap<Ref, CachedGuiNode>,
    /// Reverse lookup from UI modifier child `Ref` -> host `Ref` for O(1)
    /// `node_cache` invalidation when a modifier is mutated or removed.
    node_mod_parent: rustc_hash::FxHashMap<Ref, Ref>,
    node_cache_doc: u64,
    memo_frames: u32,
    /// ROBLOX_EDITOR_GUI_CACHE_VERIFY's second walk: no memo is used.
    memo_off: bool,
    /// This frame's objects drawn from memos / walked (bench).
    memo_hits: u64,
    memo_walks: u64,
    /// What the cached outputs were drawn with besides the document.
    cache_with: input::CacheWith,
    /// Set while walking when something drawn depends on more than the
    /// document (an image still loading, a caret, particles, the 3D view
    /// behind a UIBlur…): that GUI is walked again next frame.
    no_cache: Option<&'static str>,
    /// The last `family` lookup stood in egui's default font for a face still
    /// loading or not usable until the next pass: what text it lays out is
    /// drawn this frame but not measured for scripts (`Walk::text`).
    face_pending: bool,
    /// The scripts run where no text can be measured, as in a web player:
    /// what they read is the size that was drawn, also in a stand-in's face.
    pub scripts_apart: bool,
    /// AutomaticSize objects whose children pushed them past the size they
    /// measured them at, with that size: their children lay out against it
    /// (gui_walk.rs `AutoText::note_base`, taken by `Walk::object`).
    auto_bases: rustc_hash::FxHashMap<Ref, egui::Vec2>,
    /// Exact sizes of the items a layout placed this walk (`Walk::place_children`),
    /// for their AbsoluteSize: a rect's max − min loses float32 bits.
    laid_sizes: rustc_hash::FxHashMap<Ref, egui::Vec2>,
    /// Sizes text children keep from their AutomaticSize X parent's measure
    /// this walk, (width, height) (gui_walk.rs `Sizer::text_child_extent`,
    /// `Sizer::list_item_in_room`).
    carries: rustc_hash::FxHashMap<Ref, [Option<f32>; 2]>,
    /// Images the current walk drew without (still downloading, decoding,
    /// or waiting for a decode slot), with the object that asked for each.
    walk_waits: Vec<(String, Ref)>,
    /// The object `Walk::object_memo` is walking, for `walk_waits`.
    walk_cur: Option<Ref>,
    /// Image id → the GUIs and objects drawn without it. They are kept as
    /// drawn and walked again when it lands (`wake_image_waiters`): a GUI
    /// was walked again every frame while any of its images loaded (a
    /// leaderboard of thumbnails, 14-17 ms a frame until all were in).
    image_waiters: HashMap<String, Vec<(Ref, Ref)>>,
    /// ROBLOX_EDITOR_GUI_CACHE_WHY: the mark that dropped a kept GUI.
    cache_why: HashMap<Ref, String>,
    /// ViewportFrames the current walk drew.
    walk_vfs: Vec<Ref>,
    /// Resolved ViewportFrame targets drawn in the current walk (for memo replay).
    walk_vf_meta: Vec<(Ref, [u32; 2], egui::TextureId)>,
    /// Cached per-Folder check for whether a Folder subtree contains any GuiObject,
    /// keyed by `(doc.id, doc.tree_revision)`. Lets `gui_children` skip script-only
    /// folders such as `CoreGui.RobloxGui.Modules` (2,250+ ModuleScripts) in O(1).
    folder_has_gui_rev: (u64, u64),
    folder_has_gui: rustc_hash::FxHashMap<Ref, bool>,
    messages: message::LegacyMessages,
    /// Last `Published::pages_rev` seen by `cache_check`, and the active
    /// `UIPageLayout` refs from that revision.
    pages_rev: u64,
    last_pages: Vec<Ref>,
    /// Last `Published::path2d_rev`, `custom_sorts_rev`, and `styled_rev` seen by `cache_check`.
    path2d_rev: u64,
    custom_sorts_rev: u64,
    styled_rev: u64,
    /// Last `Published::sprites_rev` seen, and the frames of that revision.
    sprites_rev: u64,
    last_sprites: HashMap<Ref, crate::runtime::domains::anim::anim_images::Shown>,
    /// `GuiButton`s whose drawn appearance reacts directly to hover/press
    /// (`AutoButtonColor`, `HoverImage`, or `PressedImage`). Plain frames and
    /// non-reactive buttons skip hover-driven cache invalidation (`:hover`
    /// StyleRules invalidate surgically via `styled_dirty_log`).
    hover_visual: rustc_hash::FxHashSet<Ref>,
}

/// Everything a draw needs from the editor.
pub struct DrawIn<'a> {
    pub render_state: Option<&'a egui_wgpu::RenderState>,
    pub doc: &'a Document,
    pub cam: &'a Camera,
    pub rect: Rect,
    pub store: &'a mut AssetStore,
    pub doc_dir: Option<&'a std::path::Path>,
    /// The drawn world, for what hides a Humanoid's name (None: nothing does).
    pub sight: Option<crate::gui_sight::Sight<'a>>,
    /// Play (the LocalPlayer's PlayerGui) or edit (StarterGui).
    pub playing: bool,
    /// Fixed-step replays resolve layout synchronously so measured bounds
    /// and captured frames don't depend on the host's clock.
    pub fixed_step: bool,
    /// Which GUIs: the view's (above), or the edit DataModel's plugin GUIs.
    pub roots: Roots,
}

/// The GUIs a `Gui` draws.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Roots {
    /// The game's: PlayerGui / StarterGui ScreenGuis, Workspace's
    /// SurfaceGuis / BillboardGuis, adornments while playing.
    #[default]
    View,
    /// What plugins put in CoreGui (ScreenGuis, BillboardGuis /
    /// SurfaceGuis, handle adornments), over the edit viewport.
    CoreGui,
    /// One DockWidgetPluginGui filling the rect (its panel's content).
    Widget(Ref),
}

// ------------------------------------------------------------------ helpers

fn udim2(d: &Document, r: Ref, name: &str) -> [f32; 4] {
    match eff_prop(d, r, name) {
        Some(Variant::UDim2(u)) => [u.x.scale, u.x.offset as f32, u.y.scale, u.y.offset as f32],
        _ => [0.0; 4],
    }
}

fn udim(d: &Document, r: Ref, name: &str) -> [f32; 2] {
    match eff_prop(d, r, name) {
        Some(Variant::UDim(u)) => [u.scale, u.offset as f32],
        _ => [0.0; 2],
    }
}

/// A UISizeConstraint bound times the UIScale above it. MaxSize defaults to
/// infinity, and infinity × a UIScale of 0 (a GUI tweened in from nothing)
/// is NaN, which `f32::clamp` panics on: an infinite bound stays infinite.
/// A Scale below 0 or not a number (a file or the Properties panel can give
/// one; a script's is held to 1e-7 and up) counts as 0: a negative one put
/// MaxSize below MinSize, the other panic of `clamp`.
pub(crate) fn constraint_bound(bound: f32, scale: f32) -> f32 {
    if bound.is_infinite() { bound } else { bound * scale.max(0.0) }
}

fn vec2(d: &Document, r: Ref, name: &str, default: [f32; 2]) -> [f32; 2] {
    match eff_prop(d, r, name) {
        Some(Variant::Vector2(v)) => [v.x, v.y],
        _ => default,
    }
}

/// AnchorPoint as layout places by it: each component clamped to [0, 1]; the
/// property keeps what was set [verified: Roblox client screenshot, a
/// crosshair pip with AnchorPoint (2, 1) placed as with (1, 1);
/// measured in a 0.747 client].
pub(crate) fn anchor_point(d: &Document, r: Ref) -> [f32; 2] {
    let [x, y] = vec2(d, r, "AnchorPoint", [0.0, 0.0]);
    [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]
}

fn color(d: &Document, r: Ref, name: &str, default: [f32; 3]) -> [f32; 3] {
    match eff_prop(d, r, name) {
        Some(Variant::Color3(c)) => [c.r, c.g, c.b],
        Some(Variant::Color3uint8(c)) => {
            [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0]
        }
        _ => default,
    }
}

fn num(d: &Document, r: Ref, name: &str, default: f32) -> f32 {
    f32_of(eff_prop(d, r, name)).unwrap_or(default)
}

fn boolp(d: &Document, r: Ref, name: &str, default: bool) -> bool {
    match eff_prop(d, r, name) {
        Some(Variant::Bool(b)) => b,
        _ => default,
    }
}

fn text_prop(d: &Document, r: Ref, name: &str) -> String {
    match eff_prop(d, r, name) {
        Some(Variant::String(s)) => s,
        Some(Variant::ContentId(c)) => c.as_str().to_string(),
        Some(Variant::Content(c)) => c.as_uri().unwrap_or("").to_string(),
        _ => String::new(),
    }
}

/// The text a class draws. An InputActionLabel's is worked out here where no
/// Play session stored it (editing).
fn drawn_text(d: &Document, r: Ref, class: &str) -> String {
    if class == "InputActionLabel" && !label_resolved(d, r) {
        return crate::key_label::text(d, r);
    }
    text_prop(d, r, walk::text_name(class))
}

/// Whether a text object shows no text now.
pub(crate) fn text_empty(d: &Document, r: Ref) -> bool {
    let text = drawn_text(d, r, d.class_of(r).as_deref().unwrap_or_default());
    text.is_empty() || (boolp(d, r, "RichText", false) && content_text(&text).is_empty())
}

/// Whether Play keeps this InputActionLabel's ResolvedText.
fn label_resolved(d: &Document, r: Ref) -> bool {
    d.dom.get_by_ref(r).is_some_and(|i| i.properties.contains_key(&rbx_dom_weak::ustr("ResolvedText")))
}

fn rgba(c: [f32; 3], alpha: f32) -> Color32 {
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(to(c[0]), to(c[1]), to(c[2]), to(alpha))
}

fn children(d: &Document, r: Ref) -> Vec<Ref> {
    d.dom
        .get_by_ref(r)
        .map(|i| i.children().to_vec())
        .unwrap_or_default()
}

/// The first enabled child of a class (UI modifiers).
pub(crate) fn child_of_class(d: &Document, r: Ref, class: &str) -> Option<Ref> {
    let enabled = |&c: &Ref| d.class_of(c).is_some_and(|k| k == class) && boolp(d, c, "Enabled", true);
    // (a detached style component may be missing from `d`: Play's
    // presentation mirror, `modifier_class`)
    let styled = |&c: &Ref| modifier_class(d, c).is_some_and(|k| k == class) && boolp(d, c, "Enabled", true);
    d.dom.get_by_ref(r)?.children().iter().copied().find(enabled)
        .or_else(|| with_style_modifiers(d, r, |mods| mods.iter().copied().find(styled)))
}

fn name_of(d: &Document, r: Ref) -> String {
    d.dom
        .get_by_ref(r)
        .map(|i| i.name.clone())
        .unwrap_or_default()
}

/// A copy of a laid-out galley drawn at `pos` with every vertex colour
/// replaced by `f(screen position, colour)` (UIGradient over text).
fn recolor_galley(
    galley: &Arc<egui::Galley>,
    pos: Pos2,
    color_glyph_override: Option<Color32>,
    f: impl Fn(Pos2, Color32) -> Color32,
) -> Arc<egui::Galley> {
    let mut g = (**galley).clone();
    for pr in &mut g.rows {
        let off = pos.to_vec2() + pr.pos.to_vec2();
        let row = Arc::make_mut(&mut pr.row);
        let color_starts = &row.visuals.color_glyph_vertex_starts;
        for (vi, v) in row.visuals.mesh.vertices.iter_mut().enumerate() {
            let is_color = !color_starts.is_empty()
                && color_starts
                    .iter()
                    .any(|&s| vi >= s as usize && vi < s as usize + 4);
            if is_color {
                if let Some(ov) = color_glyph_override {
                    v.color = ov;
                }
            } else {
                v.color = f(v.pos + off, v.color);
            }
        }
    }
    Arc::new(g)
}

/// Quarter-circle unit `(cos, sin)` samples from `0°` to `90°` inclusive (`n + 1` points),
/// cached once per segment count so rounded outlines do zero trig in the hot path.
fn quarter_arc(n: usize) -> &'static [(f32, f32)] {
    use std::sync::OnceLock;
    fn build(n: usize) -> Vec<(f32, f32)> {
        (0..=n)
            .map(|k| {
                if k == 0 {
                    (1.0, 0.0)
                } else if k == n {
                    (0.0, 1.0)
                } else {
                    let a = std::f32::consts::FRAC_PI_2 * k as f32 / n as f32;
                    (a.cos(), a.sin())
                }
            })
            .collect()
    }
    match n {
        4 => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(4)) }
        8 => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(8)) }
        12 => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(12)) }
        16 => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(16)) }
        24 => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(24)) }
        _ => { static T: OnceLock<Vec<(f32, f32)>> = OnceLock::new(); T.get_or_init(|| build(32)) }
    }
}

/// Number of arc segments per quadrant for corner radius `r` (keeps chord sagitta < ~0.12 px).
fn corner_segments(r: f32) -> usize {
    if r <= 2.0 {
        4
    } else if r <= 6.0 {
        8
    } else if r <= 16.0 {
        12
    } else if r <= 36.0 {
        16
    } else if r <= 80.0 {
        24
    } else {
        32
    }
}

/// Clamp per-corner radii `[TL, TR, BR, BL]` proportionally so adjacent corner
/// arcs never overlap on `rect`.
pub(crate) fn clamp_corner_radii(rect: Rect, radii: [f32; 4]) -> [f32; 4] {
    let w = rect.width().max(0.0);
    let h = rect.height().max(0.0);
    if w <= 0.0 || h <= 0.0 {
        return [0.0; 4];
    }
    let out = radii.map(|v| v.max(0.0));
    let mut s = 1.0f32;
    for (sum, dim) in [
        (out[0] + out[1], w),
        (out[1] + out[2], h),
        (out[2] + out[3], w),
        (out[3] + out[0], h),
    ] {
        if sum > dim && sum > 0.0 {
            s = s.min(dim / sum);
        }
    }
    out.map(|v| v * s)
}

/// Signed distance (negative inside, positive outside) to a rounded rectangle
/// with clamped per-corner radii `[TL, TR, BR, BL]`.
pub(crate) fn rounded_rect_sdf(rect: Rect, radii: [f32; 4], p: Pos2) -> f32 {
    let r = clamp_corner_radii(rect, radii);
    let c = rect.center();
    let half = rect.size() * 0.5;
    let rel = p - c;
    let rad = if rel.x < 0.0 {
        if rel.y < 0.0 { r[0] } else { r[3] }
    } else if rel.y < 0.0 {
        r[1]
    } else {
        r[2]
    };
    let q = egui::vec2(rel.x.abs() - half.x + rad, rel.y.abs() - half.y + rad);
    q.x.max(0.0).hypot(q.y.max(0.0)) + q.x.max(q.y).min(0.0) - rad
}

/// A rounded rectangle's deduplicated clockwise boundary with exact outward normals,
/// supporting individual per-corner radii `[TL, TR, BR, BL]`.
fn rounded_path_radii(rect: Rect, radii: [f32; 4]) -> Vec<(Pos2, egui::Vec2)> {
    let r = clamp_corner_radii(rect, radii);
    if r.iter().all(|&v| v < 0.5) {
        return vec![
            (rect.left_top(), egui::vec2(-1.0, -1.0)),
            (rect.right_top(), egui::vec2(1.0, -1.0)),
            (rect.right_bottom(), egui::vec2(1.0, 1.0)),
            (rect.left_bottom(), egui::vec2(-1.0, 1.0)),
        ];
    }
    let (l, t, ri, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let (w, h) = (rect.width(), rect.height());
    let mut pts = Vec::with_capacity(68);

    // Q0: top-left, 180° -> 270° (normal: (-c, -s))
    if r[0] < 0.5 {
        pts.push((Pos2::new(l, t), egui::vec2(-1.0, -1.0)));
    } else {
        let n = corner_segments(r[0]);
        let arc = quarter_arc(n);
        let c0 = Pos2::new(l + r[0], t + r[0]);
        let flat_top = w > r[0] + r[1] + 1e-3;
        let end0 = if flat_top || r[1] < 0.5 { n + 1 } else { n };
        for &(co, si) in &arc[..end0] {
            let normal = egui::vec2(-co, -si);
            pts.push((c0 + normal * r[0], normal));
        }
    }
    // Q1: top-right, 270° -> 360° (normal: (s, -c))
    if r[1] < 0.5 {
        pts.push((Pos2::new(ri, t), egui::vec2(1.0, -1.0)));
    } else {
        let n = corner_segments(r[1]);
        let arc = quarter_arc(n);
        let c1 = Pos2::new(ri - r[1], t + r[1]);
        let flat_right = h > r[1] + r[2] + 1e-3;
        let end1 = if flat_right || r[2] < 0.5 { n + 1 } else { n };
        for &(co, si) in &arc[..end1] {
            let normal = egui::vec2(si, -co);
            pts.push((c1 + normal * r[1], normal));
        }
    }
    // Q2: bottom-right, 0° -> 90° (normal: (c, s))
    if r[2] < 0.5 {
        pts.push((Pos2::new(ri, b), egui::vec2(1.0, 1.0)));
    } else {
        let n = corner_segments(r[2]);
        let arc = quarter_arc(n);
        let c2 = Pos2::new(ri - r[2], b - r[2]);
        let flat_bottom = w > r[2] + r[3] + 1e-3;
        let end2 = if flat_bottom || r[3] < 0.5 { n + 1 } else { n };
        for &(co, si) in &arc[..end2] {
            let normal = egui::vec2(co, si);
            pts.push((c2 + normal * r[2], normal));
        }
    }
    // Q3: bottom-left, 90° -> 180° (normal: (-s, c))
    if r[3] < 0.5 {
        pts.push((Pos2::new(l, b), egui::vec2(-1.0, 1.0)));
    } else {
        let n = corner_segments(r[3]);
        let arc = quarter_arc(n);
        let c3 = Pos2::new(l + r[3], b - r[3]);
        let flat_left = h > r[3] + r[0] + 1e-3;
        let end3 = if flat_left || r[0] < 0.5 { n + 1 } else { n };
        for &(co, si) in &arc[..end3] {
            let normal = egui::vec2(-si, co);
            pts.push((c3 + normal * r[3], normal));
        }
    }
    pts
}

/// A rounded rectangle's deduplicated clockwise boundary with uniform radius.
fn rounded_path(rect: Rect, radius: f32) -> Vec<(Pos2, egui::Vec2)> {
    rounded_path_radii(rect, [radius; 4])
}

/// A filled convex polygon as a mesh, coloured per point (no feathering; used for
/// axis-aligned sharp rectangles and borders).
fn fill_mesh(pts: &[Pos2], col: &dyn Fn(Pos2) -> Color32) -> Mesh {
    let mut m = Mesh::default();
    if pts.len() < 3 {
        return m;
    }
    let c =
        (pts.iter().fold(egui::Vec2::ZERO, |a, p| a + p.to_vec2()) / pts.len() as f32).to_pos2();
    m.vertices.push(Vertex {
        pos: c,
        uv: egui::epaint::WHITE_UV,
        color: col(c),
    });
    for p in pts {
        m.vertices.push(Vertex {
            pos: *p,
            uv: egui::epaint::WHITE_UV,
            color: col(*p),
        });
    }
    let n = pts.len() as u32;
    for i in 0..n {
        m.indices.extend_from_slice(&[0, 1 + i, 1 + (i + 1) % n]);
    }
    m
}

/// Filled rounded rectangle with 1-pixel anti-aliased feathering along its boundary
/// and individual per-corner radii `[TL, TR, BR, BL]`.
fn fill_rounded_aa_mesh_radii(
    rect: Rect,
    radii: [f32; 4],
    feather: f32,
    uv: Option<Rect>,
    tex: egui::TextureId,
    col: &dyn Fn(Pos2) -> Color32,
    center_vertex: bool,
) -> Mesh {
    let mut m = Mesh::with_texture(tex);
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return m;
    }
    let path = rounded_path_radii(rect, radii);
    let n = path.len();
    if n < 3 {
        return m;
    }
    let uv_at = |p: Pos2| match uv {
        Some(u) => {
            let fx = ((p.x - rect.left()) / rect.width().max(1e-6)).clamp(0.0, 1.0);
            let fy = ((p.y - rect.top()) / rect.height().max(1e-6)).clamp(0.0, 1.0);
            Pos2::new(u.left() + u.width() * fx, u.top() + u.height() * fy)
        }
        None => egui::epaint::WHITE_UV,
    };
    if feather <= 0.0 {
        if center_vertex {
            let c = rect.center();
            m.vertices.push(Vertex { pos: c, uv: uv_at(c), color: col(c) });
            for &(p, _) in &path {
                m.vertices.push(Vertex { pos: p, uv: uv_at(p), color: col(p) });
            }
            let nu = n as u32;
            for i in 0..nu {
                m.indices.extend_from_slice(&[0, 1 + i, 1 + (i + 1) % nu]);
            }
        } else {
            for &(p, _) in &path {
                m.vertices.push(Vertex { pos: p, uv: uv_at(p), color: col(p) });
            }
            for i in 2..n as u32 {
                m.indices.extend_from_slice(&[0, i - 1, i]);
            }
        }
        return m;
    }

    let half = 0.5 * feather;
    let in_d = half.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let has_center = center_vertex;
    m.vertices.reserve(2 * n + usize::from(has_center));
    m.indices.reserve(3 * (n * 3));

    if has_center {
        let c = rect.center();
        m.vertices.push(Vertex { pos: c, uv: uv_at(c), color: col(c) });
    }
    let base = m.vertices.len() as u32;
    for &(p, normal) in &path {
        let p_in = p - normal * in_d;
        let p_out = p + normal * half;
        m.vertices.push(Vertex { pos: p_in, uv: uv_at(p_in), color: col(p_in) });
        m.vertices.push(Vertex { pos: p_out, uv: uv_at(p_out), color: Color32::TRANSPARENT });
    }

    let nu = n as u32;
    if has_center {
        for i in 0..nu {
            let next = (i + 1) % nu;
            m.indices.extend_from_slice(&[0, base + i * 2, base + next * 2]);
        }
    } else {
        for i in 2..nu {
            m.indices.extend_from_slice(&[base, base + (i - 1) * 2, base + i * 2]);
        }
    }
    // Anti-aliasing outer fringe (inner opaque -> outer transparent).
    for i in 0..nu {
        let next = (i + 1) % nu;
        let i_in = base + i * 2;
        let i_out = i_in + 1;
        let n_in = base + next * 2;
        let n_out = n_in + 1;
        m.indices.extend_from_slice(&[i_in, i_out, n_out, i_in, n_out, n_in]);
    }
    m
}

/// Filled rounded rectangle with uniform radius and 1-pixel anti-aliased feathering.
fn fill_rounded_aa_mesh(
    rect: Rect,
    radius: f32,
    feather: f32,
    uv: Option<Rect>,
    tex: egui::TextureId,
    col: &dyn Fn(Pos2) -> Color32,
    center_vertex: bool,
) -> Mesh {
    fill_rounded_aa_mesh_radii(rect, [radius; 4], feather, uv, tex, col, center_vertex)
}

/// Anti-aliased closed ring around `rect`, outside it by `thickness`, with
/// concentric rounded corners (per-corner radii `[TL, TR, BR, BL]`).
fn stroke_rounded_aa_mesh_radii(
    rect: Rect,
    corner: Option<[f32; 4]>,
    thickness: f32,
    feather: f32,
    col: &dyn Fn(Pos2) -> Color32,
) -> Mesh {
    let mut m = Mesh::default();
    if thickness <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return m;
    }
    let clamped = corner
        .map(|c| clamp_corner_radii(rect, c))
        .unwrap_or([0.0; 4]);
    let mid_rect = rect.expand(thickness * 0.5);
    let mid_r = clamped.map(|r| if r >= 0.5 { r + thickness * 0.5 } else { 0.0 });
    let path = rounded_path_radii(mid_rect, mid_r);
    let n = path.len();
    if n < 3 {
        return m;
    }
    let nu = n as u32;
    let half_th = thickness * 0.5;
    let half_f = 0.5 * feather.max(0.0);

    if feather > 0.0 && thickness <= feather {
        // Sub-pixel thin stroke: fade opacity linearly instead of collapsing geometry.
        let opacity = (thickness / feather).clamp(0.0, 1.0);
        m.vertices.reserve(3 * n);
        m.indices.reserve(12 * n);
        for &(p, normal) in &path {
            let p_in = p - normal * feather;
            let p_out = p + normal * feather;
            let c = col(p).gamma_multiply(opacity);
            m.vertices.push(Vertex { pos: p_in, uv: egui::epaint::WHITE_UV, color: Color32::TRANSPARENT });
            m.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color: c });
            m.vertices.push(Vertex { pos: p_out, uv: egui::epaint::WHITE_UV, color: Color32::TRANSPARENT });
        }
        for i in 0..nu {
            let next = (i + 1) % nu;
            let a = i * 3;
            let b = next * 3;
            m.indices.extend_from_slice(&[
                a, a + 1, b + 1, a, b + 1, b,
                a + 1, a + 2, b + 2, a + 1, b + 2, b + 1,
            ]);
        }
    } else if feather > 0.0 {
        // 4 concentric rings: inner AA -> inner solid -> outer solid -> outer AA.
        m.vertices.reserve(4 * n);
        m.indices.reserve(18 * n);
        for &(p, normal) in &path {
            let p0 = p - normal * (half_th + half_f);
            let p1 = p - normal * (half_th - half_f);
            let p2 = p + normal * (half_th - half_f);
            let p3 = p + normal * (half_th + half_f);
            m.vertices.push(Vertex { pos: p0, uv: egui::epaint::WHITE_UV, color: Color32::TRANSPARENT });
            m.vertices.push(Vertex { pos: p1, uv: egui::epaint::WHITE_UV, color: col(p1) });
            m.vertices.push(Vertex { pos: p2, uv: egui::epaint::WHITE_UV, color: col(p2) });
            m.vertices.push(Vertex { pos: p3, uv: egui::epaint::WHITE_UV, color: Color32::TRANSPARENT });
        }
        for i in 0..nu {
            let next = (i + 1) % nu;
            let a = i * 4;
            let b = next * 4;
            m.indices.extend_from_slice(&[
                a, a + 1, b + 1, a, b + 1, b,
                a + 1, a + 2, b + 2, a + 1, b + 2, b + 1,
                a + 2, a + 3, b + 3, a + 2, b + 3, b + 2,
            ]);
        }
    } else {
        m.vertices.reserve(2 * n);
        m.indices.reserve(6 * n);
        for &(p, normal) in &path {
            let p_in = p - normal * half_th;
            let p_out = p + normal * half_th;
            m.vertices.push(Vertex { pos: p_in, uv: egui::epaint::WHITE_UV, color: col(p_in) });
            m.vertices.push(Vertex { pos: p_out, uv: egui::epaint::WHITE_UV, color: col(p_out) });
        }
        for i in 0..nu {
            let next = (i + 1) % nu;
            let a = i * 2;
            let b = next * 2;
            m.indices.extend_from_slice(&[a, a + 1, b + 1, a, b + 1, b]);
        }
    }
    m
}

/// Anti-aliased closed ring around `rect` with uniform corner radius.
fn stroke_rounded_aa_mesh(
    rect: Rect,
    corner: Option<f32>,
    thickness: f32,
    feather: f32,
    col: &dyn Fn(Pos2) -> Color32,
) -> Mesh {
    stroke_rounded_aa_mesh_radii(rect, corner.map(|c| [c; 4]), thickness, feather, col)
}

/// UIStroke.LineJoinMode: how a border stroke's corners are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StrokeJoin {
    Round,
    Bevel,
    Miter,
}

impl StrokeJoin {
    /// From Enum.LineJoinMode (Round 0, Bevel 1, Miter 2).
    pub(crate) fn from_enum(v: u32) -> StrokeJoin {
        match v {
            1 => StrokeJoin::Bevel,
            2 => StrokeJoin::Miter,
            _ => StrokeJoin::Round,
        }
    }
}

/// `r` with a negative width or height collapsed onto its centre line.
fn collapse_inverted(r: Rect) -> Rect {
    let (cx, cy) = (r.center().x, r.center().y);
    let (x0, x1) = if r.min.x <= r.max.x { (r.min.x, r.max.x) } else { (cx, cx) };
    let (y0, y1) = if r.min.y <= r.max.y { (r.min.y, r.max.y) } else { (cy, cy) };
    Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1))
}

/// One edge of a border stroke's band, supporting individual per-corner radii
/// and bevel chamfers `[TL, TR, BR, BL]`. Every contour here is convex.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Contour {
    rect: Rect,
    chamfers: [f32; 4],
    radii: [f32; 4],
}

impl Contour {
    fn from_parts(r: Rect, radii: [f32; 4], chamfers: [f32; 4]) -> Contour {
        let rect = collapse_inverted(r);
        let sums = [0, 1, 2, 3].map(|q| radii[q].max(0.0) + chamfers[q].max(0.0));
        let clamped_sums = clamp_corner_radii(rect, sums);
        let mut out_r = [0.0; 4];
        let mut out_c = [0.0; 4];
        for q in 0..4 {
            if sums[q] > 0.0 {
                let s = (clamped_sums[q] / sums[q]).min(1.0);
                out_r[q] = radii[q].max(0.0) * s;
                out_c[q] = chamfers[q].max(0.0) * s;
            }
        }
        Contour { rect, chamfers: out_c, radii: out_r }
    }
    fn bounds(&self) -> Rect {
        self.rect
    }
    fn is_sharp_corner(&self, q: usize) -> bool {
        self.chamfers[q] <= 0.0 && self.radii[q] <= 0.0
    }
    fn max_corner(&self) -> f32 {
        (0..4).fold(0.0f32, |m, q| m.max(self.radii[q]).max(self.chamfers[q]))
    }
    /// The contour's point whose outward normal is `u`, in quadrant `q`
    /// (`0=TL, 1=TR, 2=BR, 3=BL`, corner toward `sign`).
    fn at(&self, q: usize, sign: egui::Vec2, u: egui::Vec2, horizontal: bool) -> Pos2 {
        let rad = self.radii[q];
        let ch = self.chamfers[q];
        let inset = rad + ch;
        let c = Pos2::new(
            if sign.x < 0.0 { self.rect.min.x + inset } else { self.rect.max.x - inset },
            if sign.y < 0.0 { self.rect.min.y + inset } else { self.rect.max.y - inset },
        );
        let v = if horizontal {
            c + egui::vec2(sign.x * ch, 0.0)
        } else {
            c + egui::vec2(0.0, sign.y * ch)
        };
        v + u * rad
    }
}

/// The band a Border UIStroke covers around `rect` with per-corner radii
/// `[TL, TR, BR, BL]`, as its inner and outer contours.
fn stroke_band_radii(
    rect: Rect,
    corner: [f32; 4],
    th: f32,
    shift: f32,
    join: StrokeJoin,
    outside: bool,
) -> (Contour, Contour) {
    let (i, o) = (shift - th * 0.5, shift + th * 0.5);
    let r = clamp_corner_radii(rect, corner);
    let inner_rect = rect.expand(i);
    let outer_rect = rect.expand(o);
    let mut inner_r = [0.0; 4];
    let mut outer_r = [0.0; 4];
    let mut outer_ch = [0.0; 4];
    let sharp_e = o.clamp(0.0, th);
    for q in 0..4 {
        if r[q] >= 0.5 {
            inner_r[q] = (r[q] + i).max(0.0);
            if outside && join != StrokeJoin::Round {
                match join {
                    StrokeJoin::Bevel => {
                        outer_r[q] = inner_r[q];
                        outer_ch[q] = th;
                    }
                    StrokeJoin::Miter => {
                        outer_r[q] = inner_r[q];
                    }
                    StrokeJoin::Round => {
                        outer_r[q] = (r[q] + o).max(0.0);
                    }
                }
            } else {
                outer_r[q] = (r[q] + o).max(0.0);
            }
        } else {
            inner_r[q] = 0.0;
            match join {
                StrokeJoin::Round => outer_r[q] = sharp_e,
                StrokeJoin::Bevel => outer_ch[q] = sharp_e,
                StrokeJoin::Miter => {}
            }
        }
    }
    (
        Contour::from_parts(inner_rect, inner_r, [0.0; 4]),
        Contour::from_parts(outer_rect, outer_r, outer_ch),
    )
}

fn stroke_band(
    rect: Rect,
    corner: f32,
    th: f32,
    shift: f32,
    join: StrokeJoin,
    outside: bool,
) -> (Contour, Contour) {
    stroke_band_radii(rect, [corner; 4], th, shift, join, outside)
}

/// A UIStroke bordering a box, as drawn [verified: Studio 0.747
/// MultiBorderStrokeModifier::getScaledThickness, getTotalCenterLineShift,
/// strokeIsEnabledAndVisible].
struct BorderStroke {
    stroke: Ref,
    th: f32,
    /// The band's centre line, out from the box edge.
    shift: f32,
    join: StrokeJoin,
    /// Wholly outside the box: Outer, or Center with BorderOffset ≥ 0.
    outside: bool,
    z: i32,
    transparency: f32,
    color: [f32; 3],
}

impl BorderStroke {
    /// `s` around `rect` under a UIScale of `scale`; None when it draws nothing.
    fn read(d: &Document, s: Ref, rect: Rect, scale: f32) -> Option<BorderStroke> {
        let transparency = num(d, s, "Transparency", 0.0);
        let short = rect.width().min(rect.height());
        // StrokeSizingMode ScaledSize: Thickness is a fraction of the box's
        // shorter side; FixedSize: pixels, grown by UIScale.
        let per = if enum_u32(eff_prop(d, s, "StrokeSizingMode")).unwrap_or(0) == 1 { short } else { scale };
        let th = num(d, s, "Thickness", 1.0) * per;
        if !(th > 0.0) || transparency >= 1.0 {
            return None;
        }
        // BorderOffset: scale of the shorter side, offset in pixels grown by UIScale.
        let [k, px] = udim(d, s, "BorderOffset");
        let offset = k * short + px * scale;
        // BorderStrokePosition: Outer 0, Center 1, Inner 2.
        let (shift, outside) = match enum_u32(eff_prop(d, s, "BorderStrokePosition")).unwrap_or(0) {
            1 => (0.0, offset >= 0.0),
            2 => (-th * 0.5, false),
            _ => (th * 0.5, true),
        };
        Some(BorderStroke {
            stroke: s,
            th,
            shift: shift + offset,
            join: StrokeJoin::from_enum(enum_u32(eff_prop(d, s, "LineJoinMode")).unwrap_or(0)),
            outside,
            z: num(d, s, "ZIndex", 1.0) as i32,
            transparency,
            color: color(d, s, "Color", [0.0, 0.0, 0.0]),
        })
    }
}

/// The band between `inner` and `outer` as a mesh in `col`. Both contours
/// are sampled at the same outward normals, so each step is a quad.
/// Edges are feathered `feather` wide, except straight axis-aligned ones
/// when `crisp` (an unturned box: they sit on pixel edges, as fills do).
/// A band thinner than `feather` is drawn as a faded centre line.
fn stroke_band_mesh(inner: Contour, outer: Contour, feather: f32, crisp: bool, col: Color32) -> Mesh {
    let mut m = Mesh::default();
    let ob = outer.bounds();
    if ob.width() <= 0.0 || ob.height() <= 0.0 {
        return m;
    }
    let ib = inner.bounds();
    let hole = ib.width() > 0.0 && ib.height() > 0.0;
    let n = corner_segments(inner.max_corner().max(outer.max_corner()));
    let arc = quarter_arc(n);
    // Clockwise from the top-left corner: (quadrant, corner side, normal at arc
    // sample (cos, sin), whether the quadrant starts on a side edge).
    let quads: [(usize, egui::Vec2, fn(f32, f32) -> egui::Vec2, bool); 4] = [
        (0, egui::vec2(-1.0, -1.0), |c, s| egui::vec2(-c, -s), true),
        (1, egui::vec2(1.0, -1.0), |c, s| egui::vec2(s, -c), false),
        (2, egui::vec2(1.0, 1.0), |c, s| egui::vec2(c, s), true),
        (3, egui::vec2(-1.0, 1.0), |c, s| egui::vec2(-s, c), false),
    ];
    let mut samples: Vec<(Pos2, Pos2, egui::Vec2, usize)> = Vec::with_capacity(4 * (n + 2));
    for (q, sign, normal, starts_on_side) in quads {
        for (k, &(co, si)) in arc.iter().enumerate() {
            let u = normal(co, si);
            let mut push = |first: bool| {
                let side = first == starts_on_side;
                samples.push((inner.at(q, sign, u, side), outer.at(q, sign, u, side), u, q));
            };
            if 2 * k == n {
                push(true);
                push(false);
            } else {
                push(2 * k < n);
            }
        }
    }
    let half = |c: &Contour, q: usize, u: egui::Vec2| {
        let axis = u.x == 0.0 || u.y == 0.0;
        if crisp && (axis || c.is_sharp_corner(q)) { 0.0 } else { feather * 0.5 }
    };
    let th = samples.iter().map(|(a, b, _, _)| (*b - *a).length()).fold(0.0f32, f32::max);
    let clear = Color32::TRANSPARENT;
    let rings: usize;
    if feather > 0.0 && th < feather {
        let fade = col.gamma_multiply((th / feather).clamp(0.0, 1.0));
        rings = 3;
        for &(a, b, u, _) in &samples {
            let mid = a + (b - a) * 0.5;
            for (p, c) in [(mid - u * feather * 0.5, clear), (mid, fade), (mid + u * feather * 0.5, clear)] {
                m.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color: c });
            }
        }
    } else {
        rings = 4;
        for &(a, b, u, q) in &samples {
            let hi = if hole { half(&inner, q, u) } else { 0.0 };
            let ho = half(&outer, q, u);
            for (p, c) in [(a - u * hi, clear), (a + u * hi, col), (b - u * ho, col), (b + u * ho, clear)] {
                m.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color: c });
            }
        }
    }
    let (count, w) = (samples.len() as u32, rings as u32);
    for s in 0..count {
        let (a, b) = (s * w, ((s + 1) % count) * w);
        for j in 0..w - 1 {
            m.indices.extend_from_slice(&[a + j, a + j + 1, b + j + 1, a + j, b + j + 1, b + j]);
        }
    }
    m
}

/// A textured quad with smooth anti-aliased per-corner rounded corners.
fn rounded_quad_mesh_radii(
    rect: Rect,
    uv: Rect,
    tex: egui::TextureId,
    col: &dyn Fn(Pos2) -> Color32,
    radii: [f32; 4],
    feather: f32,
) -> Mesh {
    fill_rounded_aa_mesh_radii(rect, radii, feather, Some(uv), tex, col, true)
}

/// A textured quad with smooth anti-aliased rounded corners (an image under a UICorner).
fn rounded_quad_mesh(
    rect: Rect,
    uv: Rect,
    tex: egui::TextureId,
    col: &dyn Fn(Pos2) -> Color32,
    radius: f32,
    feather: f32,
) -> Mesh {
    rounded_quad_mesh_radii(rect, uv, tex, col, [radius; 4], feather)
}

/// Clips a mesh's triangles to a rounded rectangle with per-corner radii
/// `[TL, TR, BR, BL]` (used for Slice/Tile images and Inset shadows with UICorner).
fn clip_mesh_rounded(m: Mesh, rect: Rect, radii: [f32; 4]) -> Mesh {
    let r = clamp_corner_radii(rect, radii);
    if r.iter().all(|&v| v < 0.5) {
        return clip_mesh(m, rect);
    }
    let m = clip_mesh(m, rect);
    if m.indices.is_empty() {
        return m;
    }
    // Precompute clockwise chord half-planes `(a, b)` for each rounded corner.
    let (l, t, ri, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mut corner_planes: [Vec<(Pos2, Pos2)>; 4] = Default::default();
    let corner_boxes = [
        Rect::from_min_max(Pos2::new(l, t), Pos2::new(l + r[0], t + r[0])),
        Rect::from_min_max(Pos2::new(ri - r[1], t), Pos2::new(ri, t + r[1])),
        Rect::from_min_max(Pos2::new(ri - r[2], b - r[2]), Pos2::new(ri, b)),
        Rect::from_min_max(Pos2::new(l, b - r[3]), Pos2::new(l + r[3], b)),
    ];
    for q in 0..4 {
        if r[q] < 0.5 {
            continue;
        }
        let n = corner_segments(r[q]).min(12);
        let arc = quarter_arc(n);
        let pts: Vec<Pos2> = match q {
            0 => {
                let c = Pos2::new(l + r[0], t + r[0]);
                arc.iter().map(|&(co, si)| c + egui::vec2(-co, -si) * r[0]).collect()
            }
            1 => {
                let c = Pos2::new(ri - r[1], t + r[1]);
                arc.iter().map(|&(co, si)| c + egui::vec2(si, -co) * r[1]).collect()
            }
            2 => {
                let c = Pos2::new(ri - r[2], b - r[2]);
                arc.iter().map(|&(co, si)| c + egui::vec2(co, si) * r[2]).collect()
            }
            _ => {
                let c = Pos2::new(l + r[3], b - r[3]);
                arc.iter().map(|&(co, si)| c + egui::vec2(-si, co) * r[3]).collect()
            }
        };
        corner_planes[q] = pts.windows(2).map(|w| (w[0], w[1])).collect();
    }

    let mut out = Mesh::with_texture(m.texture_id);
    let mut poly: Vec<Vertex> = Vec::with_capacity(20);
    let mut next: Vec<Vertex> = Vec::with_capacity(20);
    for tri in m.indices.chunks_exact(3) {
        let (Some(va), Some(vb), Some(vc)) = (
            m.vertices.get(tri[0] as usize),
            m.vertices.get(tri[1] as usize),
            m.vertices.get(tri[2] as usize),
        ) else { continue };
        let mut tb = Rect::from_two_pos(va.pos, vb.pos);
        tb.extend_with(vc.pos);
        let mut touches_any = false;
        for q in 0..4 {
            if !corner_planes[q].is_empty() && tb.intersects(corner_boxes[q]) {
                touches_any = true;
                break;
            }
        }
        if !touches_any {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&[*va, *vb, *vc]);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
            continue;
        }
        poly.clear();
        poly.extend_from_slice(&[*va, *vb, *vc]);
        for q in 0..4 {
            if corner_planes[q].is_empty() || !tb.intersects(corner_boxes[q]) {
                continue;
            }
            for &(pa, pb) in &corner_planes[q] {
                if poly.is_empty() {
                    break;
                }
                let e = pb - pa;
                let signed = |p: Pos2| e.x * (p.y - pa.y) - e.y * (p.x - pa.x);
                next.clear();
                let len = poly.len();
                for k in 0..len {
                    let a = &poly[k];
                    let b = &poly[(k + 1) % len];
                    let da = signed(a.pos);
                    let db = signed(b.pos);
                    if da >= -1e-5 {
                        next.push(*a);
                    }
                    if (da >= 0.0) != (db >= 0.0) && (da - db).abs() > 1e-7 {
                        let t = (da / (da - db)).clamp(0.0, 1.0);
                        next.push(lerp_vertex(a, b, t));
                    }
                }
                std::mem::swap(&mut poly, &mut next);
            }
        }
        if poly.len() >= 3 {
            let base = out.vertices.len() as u32;
            let n = poly.len() as u32;
            out.vertices.extend_from_slice(&poly);
            for k in 1..n - 1 {
                out.indices.extend_from_slice(&[base, base + k, base + k + 1]);
            }
        }
    }
    out
}

fn quad_mesh(
    rect: Rect,
    uv: Rect,
    tex: egui::TextureId,
    col: &dyn Fn(Pos2) -> Color32,
    steps: usize,
) -> Mesh {
    let mut m = Mesh::with_texture(tex);
    let n = steps.max(1);
    for j in 0..=n {
        for i in 0..=n {
            let (fx, fy) = (i as f32 / n as f32, j as f32 / n as f32);
            let p = Pos2::new(
                rect.left() + rect.width() * fx,
                rect.top() + rect.height() * fy,
            );
            let t = Pos2::new(uv.left() + uv.width() * fx, uv.top() + uv.height() * fy);
            m.vertices.push(Vertex {
                pos: p,
                uv: t,
                color: col(p),
            });
        }
    }
    let w = (n + 1) as u32;
    for j in 0..n as u32 {
        for i in 0..n as u32 {
            let a = j * w + i;
            m.indices
                .extend_from_slice(&[a, a + 1, a + w, a + 1, a + w + 1, a + w]);
        }
    }
    m
}

fn lerp_vertex(a: &Vertex, b: &Vertex, t: f32) -> Vertex {
    let c = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Vertex {
        pos: a.pos + (b.pos - a.pos) * t,
        uv: a.uv + (b.uv - a.uv) * t,
        color: Color32::from_rgba_premultiplied(
            c(a.color.r(), b.color.r()),
            c(a.color.g(), b.color.g()),
            c(a.color.b(), b.color.b()),
            c(a.color.a(), b.color.a()),
        ),
    }
}

/// The part of a SurfaceGui mesh (canvas space) in front of the camera:
/// each triangle cut (Sutherland–Hodgman) where `w`, a canvas point's
/// clip-space w, falls to `min_w`. A SurfaceGui's canvas lies on a plane,
/// so w is affine over it and the cut exact. A canvas reaching behind the
/// camera (one standing inside a booth of SurfaceGui walls) is drawn cut
/// at the near plane, as the GPU cuts any surface; it isn't dropped.
/// Borrowed back when every vertex is in front.
fn clip_mesh_front(m: &Mesh, w: impl Fn(Pos2) -> f32, min_w: f32) -> std::borrow::Cow<'_, Mesh> {
    use std::borrow::Cow;
    let ws: Vec<f32> = m.vertices.iter().map(|v| w(v.pos)).collect();
    if ws.iter().all(|w| *w >= min_w) {
        return Cow::Borrowed(m);
    }
    let mut out = Mesh::with_texture(m.texture_id);
    for tri in m.indices.chunks_exact(3) {
        let corner = |i: u32| m.vertices.get(i as usize).zip(ws.get(i as usize));
        let (Some(a), Some(b), Some(c)) = (corner(tri[0]), corner(tri[1]), corner(tri[2])) else { continue };
        // (one plane adds at most one vertex to a triangle)
        let mut poly = [Vertex::default(); 4];
        let mut len = 0;
        let tri = [a, b, c];
        for k in 0..3 {
            let ((va, &wa), (vb, &wb)) = (tri[k], tri[(k + 1) % 3]);
            if wa >= min_w {
                poly[len] = *va;
                len += 1;
            }
            if (wa >= min_w) != (wb >= min_w) {
                poly[len] = lerp_vertex(va, vb, (min_w - wa) / (wb - wa));
                len += 1;
            }
        }
        if len >= 3 {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&poly[..len]);
            for k in 1..len as u32 - 1 {
                out.indices.extend_from_slice(&[base, base + k, base + k + 1]);
            }
        }
    }
    Cow::Owned(out)
}

/// Clips a mesh's triangles to a rect (Sutherland–Hodgman).
fn clip_mesh(m: Mesh, clip: Rect) -> Mesh {
    if m.vertices.is_empty() || !clip.is_positive() {
        return Mesh::with_texture(m.texture_id);
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in &m.vertices {
        min_x = min_x.min(v.pos.x);
        min_y = min_y.min(v.pos.y);
        max_x = max_x.max(v.pos.x);
        max_y = max_y.max(v.pos.y);
    }
    if min_x >= clip.left() && max_x <= clip.right() && min_y >= clip.top() && max_y <= clip.bottom() {
        return m;
    }
    if max_x < clip.left() || min_x > clip.right() || max_y < clip.top() || min_y > clip.bottom() {
        return Mesh::with_texture(m.texture_id);
    }
    let mut out = Mesh::with_texture(m.texture_id);
    let cl = clip.left();
    let cr = clip.right();
    let ct = clip.top();
    let cb = clip.bottom();
    for tri in m.indices.chunks_exact(3) {
        let (Some(a), Some(b), Some(c)) = (
            m.vertices.get(tri[0] as usize),
            m.vertices.get(tri[1] as usize),
            m.vertices.get(tri[2] as usize),
        ) else { continue };
        let t_min_x = a.pos.x.min(b.pos.x).min(c.pos.x);
        let t_max_x = a.pos.x.max(b.pos.x).max(c.pos.x);
        let t_min_y = a.pos.y.min(b.pos.y).min(c.pos.y);
        let t_max_y = a.pos.y.max(b.pos.y).max(c.pos.y);
        if t_max_x < cl || t_min_x > cr || t_max_y < ct || t_min_y > cb {
            continue;
        }
        if t_min_x >= cl && t_max_x <= cr && t_min_y >= ct && t_max_y <= cb {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&[*a, *b, *c]);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
            continue;
        }
        // Each of the four planes adds at most one vertex to a convex polygon.
        let mut poly = [Vertex::default(); 7];
        poly[..3].copy_from_slice(&[*a, *b, *c]);
        let mut len = 3;
        for (axis, val, ge) in [
            (0, cl, true),
            (0, cr, false),
            (1, ct, true),
            (1, cb, false),
        ] {
            if len == 0 {
                break;
            }
            let get = |v: &Vertex| if axis == 0 { v.pos.x } else { v.pos.y };
            let ins = |v: &Vertex| if ge { get(v) >= val } else { get(v) <= val };
            let mut next = [Vertex::default(); 7];
            let mut count = 0;
            for k in 0..len {
                let a = &poly[k];
                let b = &poly[(k + 1) % len];
                if ins(a) {
                    next[count] = *a;
                    count += 1;
                }
                if ins(a) != ins(b) {
                    next[count] = lerp_vertex(a, b, (val - get(a)) / (get(b) - get(a)));
                    count += 1;
                }
            }
            poly = next;
            len = count;
        }
        if len >= 3 {
            let base = out.vertices.len() as u32;
            let n = len as u32;
            out.vertices.extend_from_slice(&poly[..len]);
            for k in 1..n - 1 {
                out.indices
                    .extend_from_slice(&[base, base + k, base + k + 1]);
            }
        }
    }
    out
}

/// Clips a mesh's triangles against arbitrary canvas-space half-planes `[nx, ny, d]`
/// (`nx * x + ny * y + d >= 0` is inside), used for rotated `CanvasGroup`s.
fn clip_mesh_planes(m: Mesh, planes: &[[f32; 3]]) -> Mesh {
    if planes.is_empty() || m.vertices.is_empty() {
        return m;
    }
    // Single-pass AABB early-accept / early-reject against every half-plane.
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in &m.vertices {
        min_x = min_x.min(v.pos.x);
        min_y = min_y.min(v.pos.y);
        max_x = max_x.max(v.pos.x);
        max_y = max_y.max(v.pos.y);
    }
    let mut all_inside_aabb = true;
    for &[nx, ny, d] in planes {
        // Maximum signed distance over the AABB: if < 0, the entire mesh is outside.
        let p_max = nx * (if nx >= 0.0 { max_x } else { min_x })
            + ny * (if ny >= 0.0 { max_y } else { min_y })
            + d;
        if p_max < 0.0 {
            return Mesh::with_texture(m.texture_id);
        }
        // Minimum signed distance over the AABB: if < -1e-4, AABB straddles this plane.
        let p_min = nx * (if nx >= 0.0 { min_x } else { max_x })
            + ny * (if ny >= 0.0 { min_y } else { max_y })
            + d;
        if p_min < -1e-4 {
            all_inside_aabb = false;
        }
    }
    if all_inside_aabb {
        return m;
    }
    let mut out = Mesh::with_texture(m.texture_id);
    let mut poly: Vec<Vertex> = Vec::with_capacity(planes.len() + 4);
    let mut next: Vec<Vertex> = Vec::with_capacity(planes.len() + 4);
    for tri in m.indices.chunks_exact(3) {
        let (Some(a), Some(b), Some(c)) = (
            m.vertices.get(tri[0] as usize),
            m.vertices.get(tri[1] as usize),
            m.vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        let mut tri_all_in = true;
        let mut tri_culled = false;
        for &[nx, ny, d] in planes {
            let da = nx * a.pos.x + ny * a.pos.y + d;
            let db = nx * b.pos.x + ny * b.pos.y + d;
            let dc = nx * c.pos.x + ny * c.pos.y + d;
            if da < 0.0 && db < 0.0 && dc < 0.0 {
                tri_culled = true;
                break;
            }
            if da < -1e-4 || db < -1e-4 || dc < -1e-4 {
                tri_all_in = false;
            }
        }
        if tri_culled {
            continue;
        }
        if tri_all_in {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&[*a, *b, *c]);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
            continue;
        }
        poly.clear();
        poly.extend_from_slice(&[*a, *b, *c]);
        for &[nx, ny, d] in planes {
            if poly.is_empty() {
                break;
            }
            next.clear();
            let dist = |v: &Vertex| nx * v.pos.x + ny * v.pos.y + d;
            let len = poly.len();
            for k in 0..len {
                let va = &poly[k];
                let vb = &poly[(k + 1) % len];
                let da = dist(va);
                let db = dist(vb);
                let ia = da >= 0.0;
                let ib = db >= 0.0;
                if ia {
                    next.push(*va);
                }
                if ia != ib {
                    let denom = da - db;
                    let t = if denom.abs() > 1e-12 { (da / denom).clamp(0.0, 1.0) } else { 0.5 };
                    next.push(lerp_vertex(va, vb, t));
                }
            }
            std::mem::swap(&mut poly, &mut next);
        }
        if poly.len() >= 3 {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&poly);
            for k in 1..poly.len() as u32 - 1 {
                out.indices.extend_from_slice(&[base, base + k, base + k + 1]);
            }
        }
    }
    out
}

/// Splits a SurfaceGui mesh (canvas space) where perspective would bend
/// its colours or texture: `screen` gives a canvas point's screen position
/// and clip-space w. Projection keeps straight edges straight, so a triangle
/// with one colour and one uv is exact as it is; any other is split until
/// screen-space interpolation is within `err` pixels of perspective-correct
/// (about edge × (w_max / w_min − 1) / 4), at most 5 times. Pieces that
/// fall wholly past one edge of `view` (screen) are dropped. A mesh whose
/// whole screen extent passes that test (no triangle in it can fail it)
/// comes back as it is.
///
/// The mesh is borrowed back when it needs no splitting; `projected` then
/// holds each vertex's screen position (as `screen` gives it), else it is
/// left empty.
fn subdivide<'a>(
    m: &'a Mesh,
    err: f32,
    view: Rect,
    screen: &dyn Fn(Pos2) -> Option<(Pos2, f32)>,
    projected: &mut Vec<Pos2>,
) -> std::borrow::Cow<'a, Mesh> {
    use std::borrow::Cow;
    projected.clear();
    {
        let (mut b, mut wlo, mut whi) = (Rect::NOTHING, f32::INFINITY, 0.0f32);
        let mut known = true;
        for v in &m.vertices {
            match screen(v.pos) {
                Some((p, w)) => {
                    projected.push(p);
                    b.extend_with(p);
                    wlo = wlo.min(w);
                    whi = whi.max(w);
                }
                None => {
                    known = false;
                    break;
                }
            }
        }
        // (Behind the camera in part: the caller drops the mesh anyway.)
        if !known {
            projected.clear();
            return Cow::Borrowed(m);
        }
        let screen = |p: Pos2| screen(p).map(|(p, w)| (p, w, ()));
        match subdivide_known(m, err, view, screen, b, wlo, whi, &mut Vec::new()) {
            None => Cow::Borrowed(m),
            Some(out) => {
                projected.clear();
                Cow::Owned(out)
            }
        }
    }
}

/// `subdivide` once every vertex is known to be in front of the camera,
/// with the screen bounds `b` of their projections and their least and
/// greatest clip-space w: None when the mesh needs no splitting. `screen`
/// may give something more with each projection (a world point): the
/// split mesh's vertices then get theirs in `seen`, in order (None: one
/// behind the camera).
#[allow(clippy::too_many_arguments)]
fn subdivide_known<X: Copy>(
    m: &Mesh,
    err: f32,
    view: Rect,
    screen: impl Fn(Pos2) -> Option<(Pos2, f32, X)>,
    b: Rect,
    wlo: f32,
    whi: f32,
    seen: &mut Vec<Option<(Pos2, X)>>,
) -> Option<Mesh> {
    seen.clear();
    if m.vertices.is_empty() || b.size().length() * (whi / wlo - 1.0) * 0.25 <= err {
        return None;
    }
    let flat = |a: &Vertex, b: &Vertex, c: &Vertex| {
        a.uv == b.uv && a.uv == c.uv && a.color == b.color && a.color == c.color
    };
    let tri_flat = |t: &[u32]| match (
        m.vertices.get(t[0] as usize),
        m.vertices.get(t[1] as usize),
        m.vertices.get(t[2] as usize),
    ) {
        (Some(a), Some(b), Some(c)) => flat(a, b, c),
        _ => true,
    };
    if m.indices.chunks_exact(3).all(tri_flat) {
        return None;
    }
    let mut out = Mesh::with_texture(m.texture_id);
    let mut stack: Vec<([Vertex; 3], u8)> = Vec::new();
    for tri in m.indices.chunks_exact(3) {
        let (Some(a), Some(b), Some(c)) = (
            m.vertices.get(tri[0] as usize),
            m.vertices.get(tri[1] as usize),
            m.vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        stack.push(([*a, *b, *c], 0));
    }
    while let Some(([a, b, c], depth)) = stack.pop() {
        let on_screen = (screen(a.pos), screen(b.pos), screen(c.pos));
        if let (Some((pa, _, _)), Some((pb, _, _)), Some((pc, _, _))) = on_screen {
            let past = |f: &dyn Fn(Pos2) -> bool| f(pa) && f(pb) && f(pc);
            if past(&|p| p.x < view.min.x)
                || past(&|p| p.x > view.max.x)
                || past(&|p| p.y < view.min.y)
                || past(&|p| p.y > view.max.y)
            {
                continue;
            }
        }
        let done = depth >= 5
            || flat(&a, &b, &c)
            || match on_screen {
                (Some((pa, wa, _)), Some((pb, wb, _)), Some((pc, wc, _))) => {
                    let long = (pa - pb).length().max((pb - pc).length()).max((pc - pa).length());
                    let ratio = wa.max(wb).max(wc) / wa.min(wb).min(wc);
                    long * (ratio - 1.0) * 0.25 <= err
                }
                // Behind the camera: the caller drops the mesh anyway.
                _ => true,
            };
        if done {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&[a, b, c]);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
            let (sa, sb, sc) = on_screen;
            seen.extend([sa, sb, sc].map(|s| s.map(|(p, _, x)| (p, x))));
            continue;
        }
        let (ab, bc, ca) = (
            lerp_vertex(&a, &b, 0.5),
            lerp_vertex(&b, &c, 0.5),
            lerp_vertex(&c, &a, 0.5),
        );
        for t in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
            stack.push((t, depth + 1));
        }
    }
    Some(out)
}

fn point_in_quad(q: &[Pos2; 4], p: Pos2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let c = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    // A point in line with every edge only happens for a quad with no area
    // (a zero-size GuiObject, such as legacy chat's MessageMode button),
    // which takes no input in Roblox.
    sign != 0.0
}

fn point_in_hit(h: &Hit, p: Pos2) -> bool {
    if !point_in_quad(&h.quad, p) || !h.clip.is_none_or(|c| point_in_quad(&c, p)) {
        return false;
    }
    if h.corner.iter().any(|&r| r > 0.5) {
        if let Some(inv) = h.inv_aff {
            let lp = inv.apply(p);
            if rounded_rect_sdf(h.local_rect, h.corner, lp) > 0.0 {
                return false;
            }
        }
    }
    true
}

/// Slices a canvas-space mesh along `slices - 1` equally spaced vertical lines
/// across `[0, canvas_w]` so a curved SurfaceGui bends flat-colored quads cleanly
/// along its cylindrical arc without T-junctions.
fn slice_mesh_horizontal(m: &Mesh, canvas_w: f32, slices: usize) -> Mesh {
    if m.indices.is_empty() || slices <= 1 || canvas_w <= 1.0 {
        return m.clone();
    }
    let step = canvas_w / slices as f32;
    let mut out = Mesh::with_texture(m.texture_id);
    let mut tris: Vec<[Vertex; 3]> = Vec::new();
    let mut next: Vec<[Vertex; 3]> = Vec::new();
    for tri in m.indices.chunks_exact(3) {
        let (Some(&a), Some(&b), Some(&c)) = (
            m.vertices.get(tri[0] as usize),
            m.vertices.get(tri[1] as usize),
            m.vertices.get(tri[2] as usize),
        ) else {
            continue;
        };
        let min_x = a.pos.x.min(b.pos.x).min(c.pos.x);
        let max_x = a.pos.x.max(b.pos.x).max(c.pos.x);
        let k0 = ((min_x / step).floor() as i32 + 1).max(1);
        let k1 = ((max_x / step).ceil() as i32 - 1).min(slices as i32 - 1);
        if k0 > k1 {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(&[a, b, c]);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
            continue;
        }
        tris.clear();
        tris.push([a, b, c]);
        for k in k0..=k1 {
            let x_cut = k as f32 * step;
            next.clear();
            for &[v0, v1, v2] in &tris {
                let d0 = v0.pos.x - x_cut;
                let d1 = v1.pos.x - x_cut;
                let d2 = v2.pos.x - x_cut;
                let s0 = d0 >= 0.0;
                let s1 = d1 >= 0.0;
                let s2 = d2 >= 0.0;
                if (s0 && s1 && s2) || (!s0 && !s1 && !s2) {
                    next.push([v0, v1, v2]);
                    continue;
                }
                // Rotate vertices so `lone` is the unique side and `p1, p2` are the other side.
                let (lone, p1, p2, dl, d_p1, d_p2) = if s0 != s1 && s0 != s2 {
                    (v0, v1, v2, d0, d1, d2)
                } else if s1 != s0 && s1 != s2 {
                    (v1, v2, v0, d1, d2, d0)
                } else {
                    (v2, v0, v1, d2, d0, d1)
                };
                let t1 = (dl / (dl - d_p1)).clamp(0.0, 1.0);
                let t2 = (dl / (dl - d_p2)).clamp(0.0, 1.0);
                let i1 = lerp_vertex(&lone, &p1, t1);
                let i2 = lerp_vertex(&lone, &p2, t2);
                next.push([lone, i1, i2]);
                next.push([i1, p1, p2]);
                next.push([i1, p2, i2]);
            }
            std::mem::swap(&mut tris, &mut next);
        }
        for t in &tris {
            let base = out.vertices.len() as u32;
            out.vertices.extend_from_slice(t);
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
    }
    out
}

// ------------------------------------------------------------------ fonts

/// Enum.Font → (family file, weight, italic), as Font.fromEnum maps them
/// (Gotham is Montserrat in current Studio's content folder).
fn legacy_font(name: &str) -> (String, u32, bool) {
    let f = |fam: &str, w: u32, i: bool| (format!("rbxasset://fonts/families/{fam}.json"), w, i);
    match name {
        "Legacy" => f("LegacyArial", 400, false),
        "Arial" => f("Arimo", 400, false),
        "ArialBold" | "ArimoBold" => f("Arimo", 700, false),
        "SourceSans" => f("SourceSansPro", 400, false),
        "SourceSansBold" => f("SourceSansPro", 700, false),
        "SourceSansSemibold" => f("SourceSansPro", 600, false),
        "SourceSansLight" => f("SourceSansPro", 300, false),
        "SourceSansItalic" => f("SourceSansPro", 400, true),
        "Bodoni" => f("AccanthisADFStd", 400, false),
        "Garamond" => f("Guru", 400, false),
        "Cartoon" => f("ComicNeueAngular", 400, false),
        "Code" => f("Inconsolata", 400, false),
        "Highway" => f("HighwayGothic", 400, false),
        "SciFi" => f("Zekton", 400, false),
        "Arcade" => f("PressStart2P", 400, false),
        "Fantasy" => f("Balthazar", 400, false),
        "Antique" => f("RomanAntique", 400, false),
        "Gotham" => f("Montserrat", 400, false),
        "GothamMedium" | "GothamSemibold" => f("Montserrat", 500, false),
        "GothamBold" => f("Montserrat", 700, false),
        "GothamBlack" => f("Montserrat", 900, false),
        "BuilderSans" => f("BuilderSans", 400, false),
        "BuilderSansMedium" => f("BuilderSans", 500, false),
        "BuilderSansBold" => f("BuilderSans", 700, false),
        "BuilderSansExtraBold" => f("BuilderSans", 800, false),
        other => f(other, 400, false),
    }
}

fn weight_of(w: rbx_dom_weak::types::FontWeight) -> u32 {
    use rbx_dom_weak::types::FontWeight as W;
    match w {
        W::Thin => 100,
        W::ExtraLight => 200,
        W::Light => 300,
        W::Regular => 400,
        W::Medium => 500,
        W::SemiBold => 600,
        W::Bold => 700,
        W::ExtraBold => 800,
        W::Heavy => 900,
        _ => 400,
    }
}

/// How much bigger than its TextSize Studio draws the Legacy font (Arimo
/// from fonts/families/LegacyArial.json): a default TextLabel (Font Legacy,
/// TextSize 8) draws "row 1" 26 x 8 ink pixels in Studio's own capture
/// checks/plugins/widgets/captures/studio-wleft.png, Arimo at TextSize 12.
pub(crate) fn legacy_text_scale(font: &(String, u32, bool)) -> f32 {
    if font.0.ends_with("/LegacyArial.json") {
        roblox_editor_core::mech::GUI_LEGACY_TEXT_SCALE
    } else {
        1.0
    }
}

/// A text object's font: family file, weight, italic. FontFace wins when set;
/// a script that set the legacy Font enum gets that one.
fn font_of(d: &Document, r: Ref) -> (String, u32, bool) {
    let inst = d.dom.get_by_ref(r);
    let has = |n: &str| inst.is_some_and(|i| i.properties.contains_key(&rbx_dom_weak::ustr(n)));
    let face = || match eff_prop(d, r, "FontFace") {
        Some(Variant::Font(f)) => Some((
            // Studio writes Gotham (Font.Gotham*) as GothamSSm.json and
            // Arial as Arial.json, families its content doesn't have; it
            // draws Montserrat and Arimo for them, as the legacy fonts here
            // (`legacy_font`).
            crate::font_enum::drawn_family(&f.family),
            weight_of(f.weight),
            matches!(f.style, rbx_dom_weak::types::FontStyle::Italic),
        )),
        _ => None,
    };
    let legacy = || {
        let v = enum_u32(d.prop(r, "Font"))?;
        let name = doc::db()
            .enums
            .get("Font")?
            .items
            .iter()
            .find(|(_, val)| **val == v)
            .map(|(n, _)| n.to_string())?;
        Some(legacy_font(&name))
    };
    if styled_override(d, r, "FontFace").is_some() {
        if let Some(f) = face() {
            return f;
        }
    }
    if has("FontFace") {
        if let Some(f) = face() {
            return f;
        }
    }
    if has("Font") {
        if let Some(f) = legacy() {
            return f;
        }
    }
    face()
        .or_else(legacy)
        .unwrap_or_else(|| legacy_font("SourceSans"))
}

/// The faces a family file names: weight, italic and font file. Empty for a
/// file that isn't one.
fn family_faces(file: &[u8]) -> Vec<(u32, bool, String)> {
    let Ok(family) = serde_json::from_slice::<serde_json::Value>(file) else { return Vec::new() };
    let Some(faces) = family.get("faces").and_then(|f| f.as_array()) else { return Vec::new() };
    faces
        .iter()
        .filter_map(|f| {
            Some((
                u32::try_from(f.get("weight")?.as_u64()?).ok()?,
                f.get("style")?.as_str()?.eq_ignore_ascii_case("italic"),
                f.get("assetId")?.as_str()?.trim().to_string(),
            ))
        })
        .collect()
}

/// The request to the web page or Nexa for a file, while it isn't answered with the file.
fn preview_wait(uri: &str) -> Option<(u64, roblox_editor_core::studio_vfs::PreviewWait)> {
    let id = roblox_editor_core::assets::asset_ref(uri)?.id;
    Some((id, roblox_editor_core::studio_vfs::preview_wait(id)?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FaceLookup {
    Ready(String),
    Pending,
    Missing,
}

impl FaceLookup {
    fn as_path(&self) -> Option<&str> {
        match self {
            Self::Ready(p) => Some(p.as_str()),
            Self::Pending | Self::Missing => None,
        }
    }
}

fn is_rbxasset_uri(uri: &str) -> bool {
    uri.trim()
        .as_bytes()
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"rbxasset://"))
}

fn studio_fonts_loading() -> bool {
    roblox_editor_core::studio_vfs::is_bg_loading() || roblox_editor_core::studio_content::is_installing()
}

/// The face file for a family/weight/style: the nearest weight (same style
/// first) whose file is here or is a cloud asset still to download (Laser
/// Tag's Builder Mono, rbxassetid://16658246179, has only cloud faces: they
/// were never fetched, so its timer drew in the default font). `failed`
/// faces (download refused) are skipped for the nearest one here.
///
/// Only successfully parsed, non-empty family manifests are cached in
/// `FAMILIES`: transient `Fetch::Pending` / `Fetch::Unavailable` responses
/// (e.g. cloud fonts still downloading, web Studio bundles streaming in, or
/// desktop Studio content installing in the background) are never cached so
/// retries resolve the real face as soon as it arrives.
fn face_file(
    store: &mut AssetStore,
    family: &str,
    weight: u32,
    italic: bool,
    failed: &HashSet<String>,
) -> FaceLookup {
    static FAMILIES: std::sync::Mutex<Option<HashMap<String, Vec<(u32, bool, String)>>>> =
        std::sync::Mutex::new(None);
    let family = family.trim();
    if family.is_empty() {
        return FaceLookup::Missing;
    }
    let fallback = || {
        crate::open_fonts::face(family, weight, italic)
            .filter(|id| !failed.contains(id))
            .map_or(FaceLookup::Missing, FaceLookup::Ready)
    };
    let Ok(mut g) = FAMILIES.lock() else {
        return FaceLookup::Missing;
    };
    let map = g.get_or_insert_with(HashMap::new);
    if !map.contains_key(family) {
        match store.content(family, None) {
            Fetch::Ready(bytes) => {
                let faces = family_faces(&bytes);
                if faces.is_empty() {
                    return fallback();
                }
                map.insert(family.to_string(), faces);
            }
            Fetch::Pending => return FaceLookup::Pending,
            Fetch::Unavailable(_) if is_rbxasset_uri(family) && studio_fonts_loading() => return FaceLookup::Pending,
            Fetch::Unavailable(_) => return fallback(),
        }
    }
    let available = |id: &str| -> bool {
        if failed.contains(id) {
            false
        } else if is_rbxasset_uri(id) {
            roblox_editor_core::studio_vfs::read_uri(id).is_some()
                || roblox_editor_core::assets::resolve(id, None).is_some_and(|p| p.is_file())
        } else {
            // here, or fetched by `family` (Pending until it arrives)
            roblox_editor_core::assets::asset_ref(id).is_some()
        }
    };
    let Some(faces) = map.get(family) else {
        return FaceLookup::Missing;
    };
    let mut best: Option<(u32, bool, &String)> = None;
    let mut has_unloaded_rbxasset = false;
    for (w, it, id) in faces {
        if !available(id) {
            if is_rbxasset_uri(id) && !failed.contains(id) {
                has_unloaded_rbxasset = true;
            }
            continue;
        }
        let cost = w.abs_diff(weight) + if *it != italic { 1000 } else { 0 };
        if best.is_none_or(|(c, _, _)| cost < c) {
            best = Some((cost, *it, id));
        }
    }
    match best {
        Some((_, is_it, id)) => {
            note_face_italic(&format!("rbx:{id}"), is_it);
            FaceLookup::Ready(id.clone())
        }
        None if has_unloaded_rbxasset && studio_fonts_loading() => FaceLookup::Pending,
        None => fallback(),
    }
}

/// Fonts for glyphs a game font lacks, matching Roblox Studio's bundled
/// fallback chain (`FontSubsystem`): Builder Sans & Source Sans Pro (for
/// display fonts lacking Latin/symbols), RobloxEmoji (Robux/Verified/Premium
/// PUA), TwemojiMozilla (colour emoji, before Arimo/CJK so emoji render in
/// colour), Arimo (Hebrew/Cyrillic/Greek), Studio's Noto UI script faces
/// (Arabic, Bengali, Devanagari, Georgian, Khmer, Myanmar, Sinhala, Thai),
/// and Studio's PlatformContent NotoSansCJK (or cached/OS CJK fallback when
/// Studio's CJK font is absent).
///
/// Intentionally excludes OS system symbol fonts (`AppleSymbols`,
/// `NotoSansSymbols*`, `DejaVuSans`, `seguisym`) so Roblox GUI text in the
/// viewport matches Roblox Client glyph coverage instead of silently hiding
/// symbols like `♛` (U+265B) or `⌖` (U+2316) that turn into missing-glyph
/// boxes after publishing. Editor UI chrome and the Script Editor append
/// [`editor_extra_fallback_fonts`] separately in `ti.rs`.
pub(crate) fn fallback_fonts() -> &'static [&'static [u8]] {
    static CACHE: std::sync::Mutex<Option<(u64, u64, bool, &'static [&'static [u8]])>> = std::sync::Mutex::new(None);
    let vfs_gen = roblox_editor_core::studio_vfs::generation();
    let content_gen = roblox_editor_core::studio_content::generation();
    let studio_ready = roblox_editor_core::default_scripts::studio_dir().is_some();
    if let Ok(mut guard) = CACHE.lock() {
        if let Some((g, cg, sr, fonts)) = *guard {
            if g == vfs_gen && cg == content_gen && sr == studio_ready {
                if let Some(cjk) = crate::fallback::loaded_cjk() {
                    if !fonts.iter().any(|f| std::ptr::eq(*f, cjk)) {
                        let mut updated = fonts.to_vec();
                        updated.push(cjk);
                        let updated = Box::leak(updated.into_boxed_slice());
                        *guard = Some((g, cg, sr, updated));
                        return updated;
                    }
                }
                return fonts;
            }
        }
    }

    let mut out: Vec<&'static [u8]> = Vec::new();
    // A snapshot of the player scripts alone brings no fonts: those stay on disk.
    let vfs = roblox_editor_core::studio_vfs::has_studio_dir("content/fonts");
    let content = roblox_editor_core::assets::content_dir().join("fonts");
    let mut scripts: Vec<String> = if vfs {
        roblox_editor_core::studio_vfs::list_dir("content/fonts")
            .into_iter()
            .filter_map(|(name, dir)| (!dir).then_some(name))
            .collect()
    } else {
        std::fs::read_dir(&content).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    };
    scripts.retain(|n| n.starts_with("NotoSans") || n.starts_with("NotoNaskh"));
    scripts.extend(crate::fallback::BUNDLED.iter().map(|(name, _)| name.to_string())
        .filter(|n| n.starts_with("Noto")));
    scripts.sort();
    scripts.dedup();
    let base = ["BuilderSans-Regular.otf", "SourceSansPro-Regular.ttf", "RobloxEmoji.ttf",
        "TwemojiMozilla.ttf", "Arimo-Regular.ttf"];
    for name in base.into_iter().chain(scripts.iter().map(String::as_str)) {
        let bytes = if vfs {
            roblox_editor_core::studio_vfs::read_studio(&format!("content/fonts/{name}"))
                .map(|bytes| bytes.as_slice().to_vec())
        } else {
            std::fs::read(content.join(name)).ok()
        };
        if let Some(bytes) = bytes.filter(|b| !b.is_empty()) {
            out.push(Box::leak(bytes.into_boxed_slice()));
        } else if let Some((_, bytes)) = crate::fallback::BUNDLED.iter().find(|(n, _)| *n == name) {
            out.push(bytes);
        }
    }

    let mut has_cjk = false;
    if vfs {
        let mut cjk_vfs: Vec<String> = roblox_editor_core::studio_vfs::list_dir("PlatformContent/pc/fonts")
            .into_iter()
            .filter_map(|(name, is_dir)| (!is_dir && name.starts_with("NotoSansCJK")).then_some(name))
            .collect();
        cjk_vfs.sort();
        for name in cjk_vfs {
            if let Some(bytes) = roblox_editor_core::studio_vfs::read_studio(&format!("PlatformContent/pc/fonts/{name}")) {
                out.push(Box::leak(bytes.as_slice().to_vec().into_boxed_slice()));
                has_cjk = true;
            }
        }
    } else {
        let mut files = Vec::new();
        let studio_root = roblox_editor_core::default_scripts::studio_dir().or_else(|| {
            let c = roblox_editor_core::assets::content_dir();
            std::fs::canonicalize(&c)
                .unwrap_or(c)
                .parent()
                .map(|p| p.to_path_buf())
        });
        if let Some(studio) = studio_root {
            let pc_fonts = studio.join("PlatformContent/pc/fonts");
            let mut cjk_files: Vec<std::path::PathBuf> = std::fs::read_dir(&pc_fonts)
                .map(|d| {
                    d.flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_file()
                                && p.file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.starts_with("NotoSansCJK"))
                        })
                        .collect()
                })
                .unwrap_or_default();
            cjk_files.sort();
            if cjk_files.is_empty() {
                let cjk = pc_fonts.join("NotoSansCJKjp-Regular.otf");
                if cjk.is_file() {
                    cjk_files.push(cjk);
                }
            }
            if !cjk_files.is_empty() {
                has_cjk = true;
                files.extend(cjk_files);
            }
        }

        // If Studio's PlatformContent CJK font isn't present, fall back to a
        // verified system CJK font so Chinese/Japanese/Korean text never renders as tofu.
        if !has_cjk {
            if let Some(cjk_sys) = roblox_editor_core::platform::cjk_fallback_font_file() {
                files.push(cjk_sys);
                has_cjk = true;
            }
        }

        for p in &files {
            if let Ok(b) = std::fs::read(p) {
                if !b.is_empty() {
                    out.push(Box::leak(b.into_boxed_slice()));
                }
            }
        }
    }

    if let Some(bytes) = crate::fallback::loaded_cjk().or_else(|| {
        if has_cjk { None } else { crate::fallback::cached_cjk() }
    }) {
        out.push(bytes);
    }
    let leaked: &'static [&'static [u8]] = Box::leak(out.into_boxed_slice());
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((vfs_gen, content_gen, studio_ready, leaked));
    }
    leaked
}

/// Extra OS system symbol fallback fonts (`AppleSymbols`, `NotoSansSymbols*`,
/// `DejaVuSans`, `seguisym`) used ONLY by Roblox editor's own editor UI and Script
/// Editor (`ti.rs`), kept out of Roblox game GUI `rbx:*` families so glyphs
/// unsupported by Roblox Client surface immediately before publishing.
pub(crate) fn editor_extra_fallback_fonts() -> &'static [&'static [u8]] {
    static CACHE: std::sync::OnceLock<&'static [&'static [u8]]> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        if cfg!(target_arch = "wasm32") {
            return &[];
        }
        let mut out: Vec<&'static [u8]> = Vec::new();
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let mut sys_budget: u64 = 8 * 1024 * 1024;
        for p in roblox_editor_core::platform::fallback_font_files()
            .iter()
            .map(std::path::PathBuf::from)
        {
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                let is_ttc = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ttc") || e.eq_ignore_ascii_case("otc"));
                if is_ttc {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&p) else {
                    continue;
                };
                let len = meta.len();
                if len == 0 || len > 6 * 1024 * 1024 || len > sys_budget {
                    continue;
                }
                sys_budget -= len;
            }
            if let Ok(b) = std::fs::read(&p) {
                if !b.is_empty() {
                    out.push(Box::leak(b.into_boxed_slice()));
                }
            }
        }
        Box::leak(out.into_boxed_slice())
    })
}

/// Non-blocking fallback font lookup for realtime Play/UI frames: returns
/// `Some` once the fallback font files are cached in memory, otherwise kicks
/// off a one-shot background thread to read them off disk and returns `None`
/// so `Gui::family` renders with the default face until ready instead of
/// stalling the main thread on disk I/O. Deterministic / test / wasm builds
/// load synchronously.
fn fallback_fonts_ready(ctx: &egui::Context) -> Option<&'static [&'static [u8]]> {
    #[cfg(any(target_arch = "wasm32", test))]
    {
        let _ = ctx;
        return Some(fallback_fonts());
    }
    #[cfg(not(any(target_arch = "wasm32", test)))]
    {
        if roblox_editor_core::sim_clock::on() {
            return Some(fallback_fonts());
        }
        static LOADING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static READY: std::sync::Mutex<Option<(u64, u64, bool, &'static [&'static [u8]])>> = std::sync::Mutex::new(None);
        let vfs_gen = roblox_editor_core::studio_vfs::generation();
        let content_gen = roblox_editor_core::studio_content::generation();
        let studio_ready = roblox_editor_core::default_scripts::studio_dir().is_some();
        if let Ok(guard) = READY.lock() {
            if let Some((g, cg, sr, fonts)) = *guard {
                if g == vfs_gen && cg == content_gen && sr == studio_ready {
                    // Refresh fast if background CJK just landed (no disk I/O).
                    if crate::fallback::loaded_cjk()
                        .is_some_and(|cjk| !fonts.iter().any(|f| std::ptr::eq(*f, cjk)))
                    {
                        drop(guard);
                        let updated = fallback_fonts();
                        if let Ok(mut g2) = READY.lock() {
                            *g2 = Some((vfs_gen, content_gen, studio_ready, updated));
                        }
                        return Some(updated);
                    }
                    return Some(fonts);
                }
            }
        }
        if !LOADING.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let repaint = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("roblox-editor-fonts".into())
                .spawn(roblox_editor_core::loading::counted(move || {
                    let g = roblox_editor_core::studio_vfs::generation();
                    let cg = roblox_editor_core::studio_content::generation();
                    let sr = roblox_editor_core::default_scripts::studio_dir().is_some();
                    let fonts = fallback_fonts();
                    if let Ok(mut guard) = READY.lock() {
                        *guard = Some((g, cg, sr, fonts));
                    }
                    LOADING.store(false, std::sync::atomic::Ordering::Release);
                    repaint.request_repaint();
                }));
            if spawned.is_err() {
                LOADING.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        None
    }
}

/// Shared `FontData` for a fallback font with Roblox Studio's per-face
/// line-height normalization enabled.
pub(crate) fn fallback_font_data(bytes: &'static [u8]) -> egui::FontData {
    let mut tweak = egui::epaint::text::FontTweak::default();
    tweak.normalize_line_height = true;
    egui::FontData::from_static(bytes).tweak(tweak)
}

impl Gui {
    /// Faces that weren't there, looked for again once a second: true when
    /// one has turned up (what was drawn without it must be walked again).
    /// A GUI with text in a missing face (the test place's 200 NPC name tags)
    /// was walked every frame so that `family` would ask again.
    ///
    /// An open font file that arrived may be nearer than the face standing in
    /// for it: every face is then chosen again.
    pub(crate) fn retry_missing_faces(&mut self, store: &mut AssetStore) -> bool {
        let arrived = crate::open_fonts::arrived();
        if arrived != self.open_fonts_seen {
            self.open_fonts_seen = arrived;
            self.faces.clear();
            return true;
        }
        let due: Vec<(String, u32, bool)> = self
            .faces
            .iter()
            .filter(|(k, (lookup, at))| {
                let delay = match lookup {
                    FaceLookup::Ready(_) => return false,
                    FaceLookup::Pending => 0.15,
                    FaceLookup::Missing => 1.0,
                };
                roblox_editor_core::sim_clock::since(*at).as_secs_f32() >= delay && store.allows(&k.0)
            })
            .map(|(k, _)| k.clone())
            .collect();
        let (waits, mut refused) = (self.font_waits.len(), false);
        self.font_waits.retain(|path, (id, wait)| {
            if wait.ready() {
                self.fonts_failed.remove(path);
            } else if roblox_editor_core::assets::preview_delivery::refused(*id) {
                refused |= self.fonts_failed.insert(path.clone());
            }
            !wait.ready()
        });
        let mut found = refused || self.font_waits.len() != waits;
        if found {
            self.faces.clear();
        }
        for key in due {
            let lookup = face_file(store, &key.0, key.1, key.2, &self.fonts_failed);
            found |= matches!(lookup, FaceLookup::Ready(_));
            self.faces.insert(key, (lookup, roblox_editor_core::sim_clock::now()));
        }
        found
    }

    pub(crate) fn has_pending_faces(&self) -> bool {
        self.faces.values().any(|(lookup, _)| matches!(lookup, FaceLookup::Pending))
            || !self.font_checks.is_empty()
    }

    /// Adds every face the document's text objects name, once per
    /// document, so egui rebuilds its glyph atlas once for them instead of
    /// once per face as GUIs first show text in it (each rebuild re-walks
    /// every kept GUI: a game added faces 3–4 times during a round).
    pub(crate) fn preload_faces(&mut self, ctx: &egui::Context, store: &mut AssetStore, d: &Document) {
        if self.faces_preloaded == Some(d.id) {
            return;
        }
        self.faces_preloaded = Some(d.id);
        let _p = roblox_editor_core::bench::scope("gui_preload_faces");
        let mut seen = HashSet::new();
        for &top in d.dom.root().children() {
            let Some(svc) = d.dom.get_by_ref(top) else { continue };
            if !matches!(
                svc.class.as_str(),
                "Workspace"
                    | "StarterGui"
                    | "CoreGui"
                    | "Players"
                    | "ReplicatedFirst"
                    | "ReplicatedStorage"
                    | "PluginGuiService"
            ) {
                continue;
            }
            for inst in d.dom.descendants_of(top) {
                if walk::draws_text(&inst.class) {
                    let font = font_of(d, inst.referent());
                    if seen.insert(font.clone()) {
                        self.family(ctx, store, &font);
                    }
                }
            }
        }
        self.no_cache = None;
    }

    /// Collects the fonts checked since; text takes its own as it is drawn.
    pub(crate) fn poll_fonts(&mut self) {
        if self.font_checks.poll() {
            self.font_wait = Some(self.font_frame);
        }
    }

    /// The next lookup takes the nearest face that is here instead.
    fn give_up_font(&mut self, path: String) {
        self.faces.retain(|_, (p, _)| p.as_path() != Some(path.as_str()));
        self.fonts_failed.insert(path);
    }

    /// The egui family for a font (Studio's file for the nearest available
    /// face); egui's default font until the file has been added (next frame),
    /// with `face_pending` set while that default stands in for a face that
    /// is loading, being checked or being added.
    fn family(
        &mut self,
        ctx: &egui::Context,
        store: &mut AssetStore,
        font: &(String, u32, bool),
    ) -> FontFamily {
        self.face_pending = false;
        // face_file stats every face's file: once per face, not per text
        // object per frame (60 µs each, most of Place B's GUI walk). A face
        // not here yet is looked for again a second later.
        if !store.allows(&font.0) {
            return FontFamily::Proportional;
        }
        let key = font.clone();
        let lookup = match self.faces.get(&key) {
            Some((l @ FaceLookup::Ready(_), _)) => l.clone(),
            Some((FaceLookup::Pending, at)) if roblox_editor_core::sim_clock::since(*at).as_secs_f32() < 0.15 => FaceLookup::Pending,
            Some((FaceLookup::Missing, at)) if roblox_editor_core::sim_clock::since(*at).as_secs_f32() < 1.0 => FaceLookup::Missing,
            _ => {
                let l = face_file(store, &font.0, font.1, font.2, &self.fonts_failed);
                self.faces.insert(key, (l.clone(), roblox_editor_core::sim_clock::now()));
                l
            }
        };
        let path = match lookup {
            FaceLookup::Ready(path) => path,
            FaceLookup::Pending => {
                self.no_cache = Some("font family loading");
                self.face_pending = true;
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return FontFamily::Proportional;
            }
            FaceLookup::Missing => {
                // (looked for again in a second, by `retry_missing_faces`: GUIs
                // drawn without it are kept until it turns up)
                return FontFamily::Proportional;
            }
        };
        let open = crate::open_fonts::is_face(&path);
        if !open && !store.allows(&path) {
            return FontFamily::Proportional;
        }
        let reset_gen = FONT_RESET_GEN.load(std::sync::atomic::Ordering::Acquire);
        if self.fonts_reset_gen != reset_gen {
            self.fonts.clear();
            self.fonts_reset_gen = reset_gen;
        }
        if let Some((fam, ready)) = self.fonts.get_mut(&path) {
            if ctx.fonts(|f| f.definitions().families.contains_key(fam)) {
                *ready = true;
                return fam.clone();
            }
            if *ready {
                // It was bound and no longer is: `ctx.set_fonts` replaces the
                // definitions at the next pass, after `text_fonts_reset`, so a
                // face looked up in between was found in the old ones. What
                // was laid out with it goes, and it is added again below.
                self.fonts.remove(&path);
                self.text_fit.clear_galleys();
            }
        }
        if self.fonts.contains_key(&path) {
            self.no_cache = Some("font not ready");
            self.face_pending = true;
            self.font_wait = Some(self.font_frame);
            ctx.request_repaint();
            return FontFamily::Proportional;
        }
        if self.fonts_failed.contains(&path) || self.font_waits.contains_key(&path) {
            return FontFamily::Proportional;
        }
        // Reuse font families already registered on this egui::Context by an
        // earlier Gui (Play restart, plugin widget, multi-window client) without
        // re-reading disk, rebuilding the font atlas, or clearing probe fonts.
        let name = format!("rbx:{path}");
        let existing_fam = FontFamily::Name(name.as_str().into());
        if ctx.fonts(|f| f.definitions().families.contains_key(&existing_fam)) {
            self.fonts.insert(path, (existing_fam.clone(), true));
            return existing_fam;
        }
        let Some(fallbacks) = fallback_fonts_ready(ctx) else {
            self.no_cache = Some("fallback fonts loading");
            self.face_pending = true;
            return FontFamily::Proportional;
        };
        let fetched = if open {
            crate::open_fonts::bytes(&path).map_or_else(|| Fetch::Unavailable(path.clone()), Fetch::Ready)
        } else {
            store.content(&path, None)
        };
        // (a run in fixed steps takes the same frames each time)
        let here = open || path.starts_with("rbxasset://") || rbx_dom_weak::deterministic();
        let checked = match fetched {
            Fetch::Ready(b) if here => Some(crate::font_check::read(&b).map(|ligatures| (b, ligatures))),
            Fetch::Ready(b) => {
                self.poll_fonts();
                let checked = self.font_checks.take(&path);
                if checked.is_none() {
                    let file = b.clone();
                    let kind = roblox_editor_core::offload::kind::FONT;
                    let here = move || crate::font_check::read(&file);
                    self.font_checks.start_offloaded(&path, kind, b.clone(), 0, crate::font_check::arrived, here);
                }
                checked.map(|font| font.map(|ligatures| (b, ligatures)))
            }
            Fetch::Pending => None,
            Fetch::Unavailable(_) if is_rbxasset_uri(&path) && studio_fonts_loading() => None,
            Fetch::Unavailable(_) => {
                match preview_wait(&path) {
                    Some(wait) => {
                        self.font_waits.insert(path, wait);
                    }
                    None => self.give_up_font(path),
                }
                return FontFamily::Proportional;
            }
        };
        let (bytes, ligatures) = match checked {
            Some(Some(font)) => font,
            None => {
                self.no_cache = Some("font loading");
                self.face_pending = true;
                return FontFamily::Proportional;
            }
            Some(None) => {
                store.messages.push(format!("Font {path} not loaded: the file is damaged. Its text is drawn in another font."));
                self.give_up_font(path);
                return FontFamily::Proportional;
            }
        };
        register_font_ligatures(&name, ligatures);
        register_face_bytes(&name, &bytes);
        let family = FontFamily::Name(name.clone().into());
        ctx.add_font(egui::epaint::text::FontInsert::new(
            &name,
            egui::FontData::from_owned(bytes.to_vec()),
            vec![egui::epaint::text::InsertFontFamily {
                family: family.clone(),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
        // Glyphs the face lacks ("▶" in Sarpanch, emoji, CJK, Arabic, ...)
        // come from the shared fallback fonts after it, as Roblox's text falls
        // back. Sharing the fallback FontFace keys across families avoids
        // re-parsing large fonts (e.g. 16 MB NotoSansCJKjp, 1.3 MB Twemoji) per family.
        for (i, bytes) in fallbacks.iter().enumerate() {
            ctx.add_font(egui::epaint::text::FontInsert::new(
                &format!("rbx:fallback{i}"),
                fallback_font_data(bytes),
                vec![egui::epaint::text::InsertFontFamily {
                    family: family.clone(),
                    priority: egui::epaint::text::FontPriority::Lowest,
                }],
            ));
        }
        self.fonts.insert(path, (family, false));
        text_fonts_changed();
        // (the face is used from the next frame)
        self.no_cache = Some("font added");
        self.face_pending = true;
        self.font_wait = Some(self.font_frame);
        FontFamily::Proportional
    }

    /// Returns the cached `CachedGuiNode` for `r`, populating it in one pass over
    /// `inst.properties` and `inst.children()` on miss. Invalidated surgically by
    /// `cache_marks` and `styled_dirty_log`.
    pub(super) fn node_of(&mut self, d: &Document, r: Ref) -> Option<CachedGuiNode> {
        if self.node_cache_doc != d.id {
            self.node_cache.clear();
            self.node_mod_parent.clear();
            self.node_cache_doc = d.id;
        }
        if let Some(&cached) = self.node_cache.get(&r) {
            return Some(cached);
        }
        let inst = d.dom.get_by_ref(r)?;
        let class = GuiClass::from_str(inst.class.as_str());
        let parent = inst.parent();
        let (
            visible,
            clips,
            interactable,
            active,
            draggable,
            z_index,
            auto_size,
            size_constraint,
            border_mode,
            border_px,
            bg_trans,
            size,
            pos,
            anchor,
            rotation,
            has_styled_mods,
        ) = ACTIVE_STYLED.with(|cell| {
            let borrow = cell.borrow();
            let snode = borrow
                .as_ref()
                .filter(|(doc_id, _, _)| *doc_id == d.id)
                .and_then(|(_, _, map)| map.get(&r));
            let get = |key: rbx_dom_weak::Ustr| -> Option<&Variant> {
                if let Some(sn) = snode {
                    if let Some(sv) = sn.get_val(key) {
                        if !own_prop_overrides(inst, key.as_str()) {
                            return Some(sv);
                        }
                    }
                }
                inst.properties.get(&key)
            };
            let bool_v = |key: rbx_dom_weak::Ustr, def: bool| match get(key) {
                Some(Variant::Bool(b)) => *b,
                _ => def,
            };
            let f32_v = |key: rbx_dom_weak::Ustr, def: f32| match get(key) {
                Some(Variant::Float32(v)) => *v,
                Some(Variant::Float64(v)) => *v as f32,
                Some(Variant::Int32(v)) => *v as f32,
                Some(Variant::Int64(v)) => *v as f32,
                _ => def,
            };
            let enum_v = |key: rbx_dom_weak::Ustr, def: u32| match get(key) {
                Some(Variant::Enum(e)) => e.to_u32(),
                Some(Variant::EnumItem(e)) => e.value,
                Some(Variant::Int32(v)) => *v as u32,
                Some(Variant::Int64(v)) => *v as u32,
                _ => def,
            };
            let udim2_v = |key: rbx_dom_weak::Ustr| match get(key) {
                Some(Variant::UDim2(u)) => [u.x.scale, u.x.offset as f32, u.y.scale, u.y.offset as f32],
                _ => [0.0; 4],
            };
            let anchor_v = match get(roblox_editor_core::ukey!("AnchorPoint")) {
                Some(Variant::Vector2(v)) => [v.x.clamp(0.0, 1.0), v.y.clamp(0.0, 1.0)],
                _ => [0.0, 0.0],
            };
            let interactable = bool_v(roblox_editor_core::ukey!("Interactable"), true);
            let active_default = matches!(
                class,
                GuiClass::TextButton | GuiClass::ImageButton | GuiClass::ScrollingFrame
            ) || (interactable && class == GuiClass::TextBox);
            (
                bool_v(roblox_editor_core::ukey!("Visible"), true),
                bool_v(roblox_editor_core::ukey!("ClipsDescendants"), false),
                interactable,
                bool_v(roblox_editor_core::ukey!("Active"), active_default),
                bool_v(roblox_editor_core::ukey!("Draggable"), false),

                f32_v(roblox_editor_core::ukey!("ZIndex"), 1.0) as i32,
                enum_v(roblox_editor_core::ukey!("AutomaticSize"), 0),
                enum_v(roblox_editor_core::ukey!("SizeConstraint"), 0),
                enum_v(roblox_editor_core::ukey!("BorderMode"), 0),
                f32_v(roblox_editor_core::ukey!("BorderSizePixel"), 0.0),
                f32_v(roblox_editor_core::ukey!("BackgroundTransparency"), 0.0),
                udim2_v(roblox_editor_core::ukey!("Size")),
                udim2_v(roblox_editor_core::ukey!("Position")),
                anchor_v,
                f32_v(roblox_editor_core::ukey!("Rotation"), 0.0),
                snode.is_some_and(|sn| !sn.modifiers.is_empty()),
            )
        });

        let mut mods = 0u32;
        let mut ui_scale = None;
        let mut ui_padding = None;
        let mut ui_corner = None;
        let mut ui_gradient = None;
        let mut ui_list_layout = None;
        let mut ui_grid_layout = None;
        let mut ui_table_layout = None;
        let mut ui_page_layout = None;
        let mut ui_size_constraint = None;
        let mut ui_aspect_constraint = None;
        let mut ui_text_size_constraint = None;

        let mut record_mod = |c: Ref, k: &str, mod_parent: &mut rustc_hash::FxHashMap<Ref, Ref>| {
            let is_enabled = || boolp(d, c, "Enabled", true);
            match k {
                "UIScale" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_scale.is_none() && is_enabled() {
                        ui_scale = Some(c);
                        mods |= mod_mask::UI_SCALE;
                    }
                }
                "UIPadding" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_padding.is_none() && is_enabled() {
                        ui_padding = Some(c);
                        mods |= mod_mask::UI_PADDING;
                    }
                }
                "UICorner" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_corner.is_none() && is_enabled() {
                        ui_corner = Some(c);
                        mods |= mod_mask::UI_CORNER;
                    }
                }
                "UIGradient" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_gradient.is_none() && is_enabled() {
                        ui_gradient = Some(c);
                        mods |= mod_mask::UI_GRADIENT;
                    }
                }
                "UIStroke" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if is_enabled() {
                        mods |= mod_mask::UI_STROKE;
                    }
                }
                "UIShadow" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if is_enabled() {
                        mods |= mod_mask::UI_SHADOW;
                    }
                }
                "UIListLayout" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_list_layout.is_none() && is_enabled() {
                        ui_list_layout = Some(c);
                        mods |= mod_mask::UI_LIST_LAYOUT;
                    }
                }
                "UIGridLayout" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_grid_layout.is_none() && is_enabled() {
                        ui_grid_layout = Some(c);
                        mods |= mod_mask::UI_GRID_LAYOUT;
                    }
                }
                "UITableLayout" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_table_layout.is_none() && is_enabled() {
                        ui_table_layout = Some(c);
                        mods |= mod_mask::UI_TABLE_LAYOUT;
                    }
                }
                "UIPageLayout" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_page_layout.is_none() && is_enabled() {
                        ui_page_layout = Some(c);
                        mods |= mod_mask::UI_PAGE_LAYOUT;
                    }
                }
                "UISizeConstraint" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_size_constraint.is_none() && is_enabled() {
                        ui_size_constraint = Some(c);
                        mods |= mod_mask::UI_SIZE_CONSTRAINT;
                    }
                }
                "UIAspectRatioConstraint" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_aspect_constraint.is_none() && is_enabled() {
                        ui_aspect_constraint = Some(c);
                        mods |= mod_mask::UI_ASPECT_CONSTRAINT;
                    }
                }
                "UITextSizeConstraint" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if ui_text_size_constraint.is_none() && is_enabled() {
                        ui_text_size_constraint = Some(c);
                        mods |= mod_mask::UI_TEXT_SIZE_CONSTRAINT;
                    }
                }
                "UIFlexItem" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if is_enabled() {
                        mods |= mod_mask::UI_FLEX_ITEM;
                    }
                }
                "UIDragDetector" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if is_enabled() {
                        mods |= mod_mask::UI_DRAG_DETECTOR;
                    }
                }
                "UIBlur" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD;
                    mod_parent.insert(c, r);
                    if is_enabled() {
                        mods |= mod_mask::UI_BLUR;
                    }
                }
                "Path2D" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD | mod_mask::PATH2D;
                    mod_parent.insert(c, r);
                }
                "ParticleEmitter2D" => {
                    mods |= mod_mask::HAS_ANY_MOD_CHILD | mod_mask::PARTICLE_EMITTER_2D;
                    mod_parent.insert(c, r);
                }
                "Folder" => {
                    mods |= mod_mask::HAS_GUI_CHILDREN;
                }
                other => {
                    if doc::is_a(other, "GuiObject") {
                        mods |= mod_mask::HAS_GUI_CHILDREN;
                    } else if doc::is_a(other, "UIBase") {
                        mods |= mod_mask::HAS_ANY_MOD_CHILD;
                        mod_parent.insert(c, r);
                    }
                }
            }
        };

        for &c in inst.children() {
            if let Some(ci) = d.dom.get_by_ref(c) {
                record_mod(c, ci.class.as_str(), &mut self.node_mod_parent);
            }
        }
        if has_styled_mods {
            with_style_modifiers(d, r, |smods| {
                for &c in smods {
                    if let Some(k) = modifier_class(d, c) {
                        record_mod(c, k.as_str(), &mut self.node_mod_parent);
                    }
                }
            });
        }
        let scale_val = ui_scale.map_or(1.0, |s| num(d, s, "Scale", 1.0));
        let node = CachedGuiNode {
            parent,
            class,
            mods,
            ui_padding,
            ui_corner,
            ui_gradient,
            ui_list_layout,
            ui_grid_layout,
            ui_table_layout,
            ui_page_layout,
            ui_size_constraint,
            ui_aspect_constraint,
            ui_text_size_constraint,
            visible,
            clips,
            interactable,
            active,
            draggable,
            z_index,
            auto_size,
            size_constraint,
            border_mode,
            border_px,
            bg_trans,
            scale_val,
            size,
            pos,
            anchor,
            rotation,
        };
        self.node_cache.insert(r, node);
        Some(node)
    }

    /// Takes the pending incremental per-root layout delta since the last call
    /// (zero clones of unchanged `ScreenGui` trees).
    pub fn take_layout_delta(&mut self) -> Option<GuiLayoutDelta> {
        let changed = std::mem::take(&mut self.layout_changed);
        if self.layout_delta.is_empty() && !changed {
            return None;
        }
        Some(std::mem::take(&mut self.layout_delta))
    }

    /// A game's mouse cursor image (UserInputService.MouseIcon / Mouse.Icon)
    /// drawn centred on the pointer at its own pixel size, as Roblox does.
    /// False while the image isn't loaded (the system cursor stays then).
    pub fn draw_cursor(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        store: &mut AssetStore,
        doc_dir: Option<&std::path::Path>,
        id: &str,
        at: Pos2,
    ) -> bool {
        let Some((tex, size)) = self.texture(ctx, store, doc_dir, id) else {
            return false;
        };
        let s = egui::vec2(size[0] as f32, size[1] as f32);
        painter.image(
            tex,
            crate::mouse_lock::icon_rect(at, s, ctx.pixels_per_point()),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        true
    }

    /// Advances the LRU frame clock and reclaims optional GUI/FX VRAM if a new
    /// GPU OOM event occurred elsewhere in the renderer.
    pub fn begin_vram_frame(&mut self) {
        self.vram_frame = self.vram_frame.saturating_add(1);
        // A dropped image may have lost its last emitter along with it.
        // The runtime looks up the image number even without a generation.
        self.editable_fx.retain(|base, entry| {
            if editable_source::image_generation(base).is_some() {
                return true;
            }
            self.gui_vram_bytes = self.gui_vram_bytes.saturating_sub(entry.bytes);
            false
        });
        self.sync_oom_pressure();
    }

    fn sync_oom_pressure(&mut self) -> bool {
        let epoch = roblox_editor_render::gpu_health::oom_epoch();
        if epoch != self.last_oom_epoch {
            self.last_oom_epoch = epoch;
            self.reclaim_vram(0, true);
            true
        } else {
            false
        }
    }

    /// Reclaims GUI/FX texture VRAM without disabling active particles, beams,
    /// trails, or visible GUIs:
    /// 1. Drops optional CPU-generated GUI mip chains (~25-33% of GUI VRAM).
    /// 2. Evicts least-recently-used cold textures not used this frame.
    /// 3. If still over budget, evicts oversized (> 64×64) textures so they
    ///    reload at compact resolution on next use.
    fn reclaim_vram(&mut self, needed_bytes: usize, force_oom_trim: bool) {
        let budget = roblox_editor_render::gpu_caps::gui_vram_budget();
        let over_budget = budget < usize::MAX && self.gui_vram_bytes.saturating_add(needed_bytes) > budget;
        if !force_oom_trim && !over_budget {
            return;
        }
        if over_budget && !self.gui_vram_warned {
            self.gui_vram_warned = true;
            roblox_editor_render::gpu_health::warn_gui_budget(self.gui_vram_bytes, budget);
        }
        let target = if budget == usize::MAX {
            usize::MAX
        } else if force_oom_trim {
            (budget * 3 / 4).saturating_sub(needed_bytes)
        } else {
            budget.saturating_sub(needed_bytes)
        };
        let mut freed = 0usize;
        let mut evicted_gui = false;

        // Pass 1: Evict least-recently-used cold textures (never those used on
        // the current frame, and never EditableImages).
        let need_evict = (budget < usize::MAX && self.gui_vram_bytes > target) || force_oom_trim;
        if need_evict {
            let cur = self.vram_frame;
            // When budget is unlimited (e.g. ROBLOX_EDITOR_GUI_VRAM_MB=0) but an OOM
            // happened, only evict textures idle for >= 120 frames (~2s).
            let max_last_used = if budget == usize::MAX {
                cur.saturating_sub(120)
            } else {
                cur.saturating_sub(1)
            };
            let mut candidates: Vec<(u64, usize, bool, String)> = Vec::new();
            for (k, v) in &self.images {
                if let Img::Ready { base_bytes, mip_bytes, last_used, .. } = v {
                    if *last_used <= max_last_used {
                        candidates.push((*last_used, base_bytes + mip_bytes, false, k.clone()));
                    }
                }
            }
            for (k, v) in &self.fx_images {
                if let FxImg::Ready { bytes, last_used, .. } = v {
                    if *last_used <= max_last_used {
                        candidates.push((*last_used, *bytes, true, k.clone()));
                    }
                }
            }
            // Oldest first; break ties by largest allocation first.
            candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
            let idle_cut = cur.saturating_sub(120);
            for (last_used, bytes, is_fx, key) in candidates {
                let still_over = budget < usize::MAX && self.gui_vram_bytes > target;
                if !still_over && !(force_oom_trim && last_used <= idle_cut) {
                    break;
                }
                if is_fx {
                    self.fx_images.remove(&key);
                } else {
                    evicted_gui = true;
                    self.images.remove(&key);
                    self.images_nearest.remove(&key);
                    self.images_cpu.remove(&key);
                }
                self.gui_vram_bytes = self.gui_vram_bytes.saturating_sub(bytes);
                freed = freed.saturating_add(bytes);
            }
        }

        // Pass 3: If STILL over budget (everything is active at once), evict
        // oversized (> 64×64) textures from earlier frames so they reload at
        // compact 64×64 (~16 KiB) resolution instead of stopping effects.
        const COMPACT_BYTES: usize = 64 * 64 * 4;
        if budget < usize::MAX && self.gui_vram_bytes > target {
            let mut oversized: Vec<(u64, usize, bool, String)> = Vec::new();
            for (k, v) in &self.images {
                if let Img::Ready { base_bytes, mip_bytes, last_used, .. } = v {
                    let b = base_bytes + mip_bytes;
                    if b > COMPACT_BYTES && *last_used < self.vram_frame {
                        oversized.push((*last_used, b, false, k.clone()));
                    }
                }
            }
            for (k, v) in &self.fx_images {
                if let FxImg::Ready { bytes, last_used, .. } = v {
                    if *bytes > COMPACT_BYTES && *last_used < self.vram_frame {
                        oversized.push((*last_used, *bytes, true, k.clone()));
                    }
                }
            }
            oversized.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (_, bytes, is_fx, key) in oversized {
                if self.gui_vram_bytes <= target {
                    break;
                }
                if is_fx {
                    self.fx_images.remove(&key);
                } else {
                    evicted_gui = true;
                    self.images.remove(&key);
                    self.images_nearest.remove(&key);
                    self.images_cpu.remove(&key);
                }
                self.gui_vram_bytes = self.gui_vram_bytes.saturating_sub(bytes);
                freed = freed.saturating_add(bytes);
            }
        }

        if evicted_gui {
            // Cached ScreenGui/BillboardGui meshes retain TextureIds of evicted
            // handles; clear caches so visible GUIs re-fetch fresh handles on
            // the next frame instead of drawing missing textures every frame.
            self.memo.clear();
            self.cache.clear();
            self.paint_only_roots.clear();
            self.layout_dirty_roots.clear();
            self.clear_billboard_canvases();
        }

        roblox_editor_render::gpu_health::note_vram_reclaimed("GUI/FX textures", freed);
    }

    fn compact_color_image(mut img: egui::ColorImage, max_dim: usize) -> egui::ColorImage {
        let orig_source_size = img.source_size;
        while (img.size[0] > max_dim || img.size[1] > max_dim) && (img.size[0] > 1 || img.size[1] > 1) {
            img = half_image(&img);
        }
        if orig_source_size.x >= 1.0 && orig_source_size.y >= 1.0 {
            img.source_size = orig_source_size;
        }
        img
    }

    /// Whether an image went through `texture` (GUI images and, since
    /// round 26, effect textures): loaded, failed, or never asked for (None).
    pub fn image_state(&self, id: &str) -> Option<Result<(), String>> {
        if let Some((base, _)) = roblox_editor_core::editable_source::image_key(id) {
            return self.editable_images.iter().any(|m| m.contains_key(base)).then_some(Ok(()));
        }
        match self.images.get(id)? {
            Img::Ready { .. } => Some(Ok(())),
            Img::Failed => Some(Err("not decoded or unavailable".into())),
        }
    }

    /// An EditableImage as an egui texture, updated in place when its
    /// generation advances. `nearest = false` uses bilinear filtering without
    /// mipmaps (`ResampleMode::Default`); `nearest = true` uses
    /// nearest-neighbor (`ResampleMode::Pixelated`). Each mode is uploaded
    /// lazily so single-mode usage pays for only one GPU texture.
    fn editable_texture(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        base: &str,
        gen: u64,
        nearest: bool,
    ) -> Option<(egui::TextureId, [usize; 2])> {
        // (EditableImage pixels change without a document mark)
        self.no_cache = Some("editable image");
        let slot = usize::from(nearest);
        if let Some(entry) = self.editable_images[slot].get(base) {
            if entry.gen >= gen {
                return Some((entry.handle.id(), entry.size));
            }
        }
        let (now, img) = roblox_editor_core::editable_source::image_pixels(id)?;
        let size = [img.width as usize, img.height as usize];
        let new_bytes = size[0].saturating_mul(size[1]).saturating_mul(4);
        let color = egui::ColorImage::from_rgba_unmultiplied(size, &img.pixels);
        let opts = if nearest {
            egui::TextureOptions::NEAREST
        } else {
            egui::TextureOptions::LINEAR
        };
        let next_gen = now.max(gen);
        let out = match self.editable_images[slot].get_mut(base) {
            Some(entry) => {
                entry.handle.set(color, opts);
                entry.size = size;
                self.gui_vram_bytes = self
                    .gui_vram_bytes
                    .saturating_sub(entry.base_bytes)
                    .saturating_add(new_bytes);
                entry.base_bytes = new_bytes;
                entry.gen = next_gen;
                (entry.handle.id(), size)
            }
            None => {
                let name = if nearest {
                    format!("gui-nearest:{base}")
                } else {
                    format!("gui:{base}")
                };
                let handle = ctx.load_texture(name, color, opts);
                let out = (handle.id(), size);
                self.gui_vram_bytes = self.gui_vram_bytes.saturating_add(new_bytes);
                self.editable_images[slot].insert(
                    base.to_string(),
                    EditableTex {
                        handle,
                        size,
                        base_bytes: new_bytes,
                        gen: next_gen,
                    },
                );
                out
            }
        };
        Some(out)
    }

    /// An image as an egui texture (and its pixel size), loaded on first use.
    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        store: &mut AssetStore,
        doc_dir: Option<&std::path::Path>,
        id: &str,
    ) -> Option<(egui::TextureId, [usize; 2])> {
        let now_frame = self.vram_frame;
        if let Some((base, gen)) = roblox_editor_core::editable_source::image_key(id) {
            return self.editable_texture(ctx, id, base, gen, false);
        }
        if !store.allows(id) {
            return None;
        }
        if self.images_decoding.contains(id) {
            self.poll_images(ctx);
        }
        if let Some(i) = self.images.get_mut(id) {
            return match i {
                Img::Ready { handle, size, last_used, .. } => {
                    *last_used = now_frame;
                    Some((handle.id(), *size))
                }
                Img::Failed => None,
            };
        }
        if self.images_decoding.contains(id) || self.images_pending.contains(id) {
            self.wait_image(id);
            return None;
        }
        let _load = roblox_editor_core::bench::scope("gui_image_load");
        // Route through `store.texture_content` so TextureResolver handles
        // XML/binary Decal & Image redirects (Texture / TextureContent / ColorMap)
        // and properly wakes up aliased GUI entries once the target finishes downloading.
        let bytes = match store.texture_content(id, doc_dir) {
            Fetch::Ready(b) => b,
            Fetch::Pending => {
                self.images_pending.insert(id.to_string());
                self.wait_image(id);
                return None;
            }
            Fetch::Unavailable(_) => {
                self.images.insert(id.to_string(), Img::Failed);
                return None;
            }
        };
        self.sync_oom_pressure();
        let (max_dim, _) = self.gui_image_limits();
        // Fixed-step runs decode here, so captures don't depend on the
        // host's timing; otherwise the decode is done on the decode threads
        // and GPU mipmaps are generated when egui-wgpu uploads the texture.
        if roblox_editor_core::sim_clock::on() {
            let decoded = decode_gui_image(&bytes, max_dim);
            return self.finish_image(ctx, id, decoded);
        }
        if self.images_decoding.len() + self.images_ready.len() >= GUI_DECODES_IN_FLIGHT {
            self.wait_image(id);
            ctx.request_repaint();
            return None;
        }
        let (tx, _) = self.image_decode.get_or_insert_with(std::sync::mpsc::channel);
        let tx = tx.clone();
        let repaint = ctx.clone();
        image_work::decode(id.to_string(), bytes, max_dim, tx, repaint);
        self.images_decoding.insert(id.to_string());
        self.wait_image(id);
        None
    }

    /// The walk drew without image `id` (`image_waiters`).
    fn wait_image(&mut self, id: &str) {
        let at = (id.to_string(), self.walk_cur.unwrap_or_else(Ref::none));
        if !self.walk_waits.contains(&at) {
            self.walk_waits.push(at);
        }
    }

    /// The device and memory state the image size limits depend on.
    fn image_pressure(&self) -> ImagePressure {
        ImagePressure {
            mobile: cfg!(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))
                && roblox_editor_core::roblox_editor_settings::mobile_ui(),
            low: roblox_editor_render::gpu_caps::is_low_vram_global(),
            oom: roblox_editor_render::gpu_health::oom_seen(),
            budget: roblox_editor_render::gpu_caps::gui_vram_budget(),
            used: self.gui_vram_bytes,
        }
    }

    fn gui_image_limits(&self) -> (u32, usize) {
        self.image_pressure().gui_image_limits()
    }

    fn fx_image_max_dim(&self) -> u32 {
        self.image_pressure().fx_image_max_dim()
    }

    /// Makes the textures of images decoded off the main thread, at most
    /// about 8 MB of new texels a frame (the rest the next frames: one image
    /// at least).
    fn poll_images(&mut self, ctx: &egui::Context) {
        if let Some((_, rx)) = &self.image_decode {
            self.images_ready.extend(rx.try_iter());
        }
        let frame = ctx.cumulative_frame_nr();
        let mut limits = self.gui_image_limits();
        while let Some((_, decoded)) = self.images_ready.front_mut() {
            // Others arrived since this one was asked for: it keeps to the
            // limits of now, and one too large for them is asked for again.
            let (max_dim, max_mips) = limits;
            if let Some(base) = decoded {
                if larger(base, max_dim) {
                    let (id, _) = self.images_ready.pop_front().expect("front");
                    self.images_decoding.remove(&id);
                    ctx.request_repaint();
                    continue;
                }
            }
            let bytes = decoded.as_ref().map_or(0, |base| base.pixels.len() * 4 + mip_bytes_for(base.size, max_mips));
            if !self.image_arrivals.take(frame, bytes) {
                ctx.request_repaint();
                break;
            }
            let (id, decoded) = self.images_ready.pop_front().expect("front");
            self.images_decoding.remove(&id);
            self.finish_image(ctx, &id, decoded);
            limits = self.gui_image_limits();
        }
    }

    /// Uploads a decoded GUI image into egui (with native GPU mipmaps when
    /// within VRAM budget).
    fn finish_image(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        decoded: Option<egui::ColorImage>,
    ) -> Option<(egui::TextureId, [usize; 2])> {
        let Some(mut base) = decoded else {
            self.images.insert(id.to_string(), Img::Failed);
            return None;
        };
        let oom_changed = self.sync_oom_pressure();
        let oom = roblox_editor_render::gpu_health::oom_seen();
        let budget = roblox_editor_render::gpu_caps::gui_vram_budget();
        let (_, max_mips) = self.gui_image_limits();
        let mut base_bytes = base.pixels.len() * 4;
        let mut want_mips = !oom && max_mips > 0 && (base.size[0] > 1 || base.size[1] > 1);
        let mut mip_bytes = if want_mips { mip_bytes_for(base.size, max_mips) } else { 0 };
        if oom || (budget < usize::MAX && self.gui_vram_bytes.saturating_add(base_bytes + mip_bytes) > budget) {
            // Drop optional mipmaps first and reclaim LRU textures so the
            // image still loads instead of disappearing.
            want_mips = false;
            mip_bytes = 0;
            self.reclaim_vram(base_bytes, oom_changed);
            if oom || (budget < usize::MAX && self.gui_vram_bytes.saturating_add(base_bytes) > budget) {
                let cap = if budget < usize::MAX && self.gui_vram_bytes.saturating_add(base_bytes) > budget {
                    64
                } else {
                    self.gui_image_limits().0 as usize
                };
                if base.size[0] > cap || base.size[1] > cap {
                    base = Self::compact_color_image(base, cap);
                    base_bytes = base.pixels.len() * 4;
                }
            }
        }
        // Report the original pre-downscale source dimensions so ImageRectOffset,
        // ImageRectSize, and 9-slice SliceCenter divide by the texture's authored
        // pixel coordinates even when downsampled on mobile or low-VRAM GPUs.
        let size = if base.source_size.x >= 1.0 && base.source_size.y >= 1.0 {
            [
                base.source_size.x.round() as usize,
                base.source_size.y.round() as usize,
            ]
        } else {
            base.size
        };
        let cpu_copy = (base.pixels.len() <= 1024 * 1024).then(|| Arc::new(base.clone()));
        let mut options = gui_texture_options(want_mips);
        options.mipmap_limit = u8::try_from(max_mips).ok();
        let handle = ctx.load_texture(format!("gui:{id}"), base, options);
        let added_bytes = base_bytes.saturating_add(mip_bytes);
        self.gui_vram_bytes = self.gui_vram_bytes.saturating_add(added_bytes);
        let tid = handle.id();
        let out = (tid, size);
        if let Some(cpu) = cpu_copy {
            self.images_cpu.insert(id.to_string(), cpu);
            self.tex_to_id.insert(tid, id.to_string());
        }
        self.images.insert(
            id.to_string(),
            Img::Ready {
                handle,
                size,
                base_bytes,
                mip_bytes,
                last_used: self.vram_frame,
            },
        );
        published().loaded.insert(id.to_string());
        Some(out)
    }

    /// An image as an egui texture with nearest-neighbor filtering (`ResampleMode::Pixelated`).
    pub fn texture_nearest(
        &mut self,
        ctx: &egui::Context,
        store: &mut AssetStore,
        doc_dir: Option<&std::path::Path>,
        id: &str,
    ) -> Option<(egui::TextureId, [usize; 2])> {
        if let Some((base, gen)) = roblox_editor_core::editable_source::image_key(id) {
            return self.editable_texture(ctx, id, base, gen, true);
        }
        let (_base_tid, size) = self.texture(ctx, store, doc_dir, id)?;
        if let Some(handle) = self.images_nearest.get(id) {
            return Some((handle.id(), size));
        }
        let cpu = self.images_cpu.get(id)?;
        let handle = ctx.load_texture(
            format!("gui-nearest:{id}"),
            (**cpu).clone(),
            egui::TextureOptions::NEAREST,
        );
        let tid = handle.id();
        self.tex_to_id.insert(tid, id.to_string());
        self.images_nearest.insert(id.to_string(), handle);
        Some((tid, size))
    }

    /// Pictures of the GUI or of effects are still being decoded, a font is
    /// being checked, or the frame just drawn has text in the default face
    /// because its own was only added in it. A checked font whose text is gone
    /// since keeps nobody waiting.
    pub fn decoding(&self) -> bool {
        self.font_checks.any_running()
            || self.font_wait == Some(self.font_frame)
            || !(self.images_decoding.is_empty()
            && self.images_ready.is_empty()
            && self.fx_images_decoding.is_empty()
            && self.fx_images_ready.is_empty())
    }

    /// ParticleEmitter, Beam and Trail can hold the same TextureContent for
    /// many frames. Read the live generation even if the effect still names
    /// the first one. Unchanged images need neither a pixel copy nor an upload.
    fn editable_fx_texture(&mut self, ctx: &egui::Context, id: &str, base: &str) -> Option<egui::TextureId> {
        let generation = editable_source::image_generation(id)?;
        let previous = match self.editable_fx.get(base) {
            Some(entry) if entry.generation == generation => return Some(entry.handle.id()),
            Some(entry) => entry.bytes,
            None => 0,
        };
        let (generation, pixels) = editable_source::image_pixels(id)?;
        let mut pressure = self.image_pressure();
        pressure.used = pressure.used.saturating_sub(previous);
        let mut pixels = downsample_max(pixels, pressure.fx_image_max_dim());
        let extra = pixels.pixels.len().saturating_sub(previous);
        if self.gui_vram_bytes.saturating_add(extra) > pressure.budget {
            self.reclaim_vram(extra, false);
            if self.gui_vram_bytes.saturating_add(extra) > pressure.budget {
                pixels = downsample_max(pixels, 64);
            }
        }
        let bytes = pixels.pixels.len();
        let color = fx_pixels(pixels);
        self.gui_vram_bytes = self.gui_vram_bytes.saturating_sub(previous).saturating_add(bytes);
        if let Some(entry) = self.editable_fx.get_mut(base) {
            entry.handle.set(color, egui::TextureOptions::LINEAR);
            entry.generation = generation;
            entry.bytes = bytes;
            return Some(entry.handle.id());
        }
        let handle = ctx.load_texture(format!("fx:{base}"), color, egui::TextureOptions::LINEAR);
        let texture = handle.id();
        self.editable_fx.insert(base.to_string(), EditableFx { handle, generation, bytes });
        Some(texture)
    }

    /// Straight (unpremultiplied) RGBA texture for 3D effects (ParticleEmitter,
    /// Sparkles, Beam, Trail). Kept separate from `texture` so egui's
    /// premultiplied GUI textures stay untouched while 3D effect shaders get
    /// exact unpremultiplied RGB and A channels for filtering and mipmapping.
    pub fn fx_texture(
        &mut self,
        ctx: &egui::Context,
        store: &mut AssetStore,
        doc_dir: Option<&std::path::Path>,
        id: &str,
    ) -> Option<egui::TextureId> {
        let oom_changed = self.sync_oom_pressure();
        if let Some((_, rx)) = &self.fx_image_decode {
            self.fx_images_ready.extend(rx.try_iter());
        }
        let frame = ctx.cumulative_frame_nr();
        let budget = roblox_editor_render::gpu_caps::gui_vram_budget();
        let oom = roblox_editor_render::gpu_health::oom_seen();
        while let Some((_, decoded)) = self.fx_images_ready.front() {
            // (as `poll_images`)
            if decoded.as_ref().is_some_and(|img| larger(img, self.fx_image_max_dim())) {
                let (name, _) = self.fx_images_ready.pop_front().expect("front");
                self.fx_images_decoding.remove(&name);
                ctx.request_repaint();
                continue;
            }
            let bytes = decoded.as_ref().map_or(0, |img| img.pixels.len() * 4);
            if !self.fx_image_arrivals.take(frame, bytes) {
                ctx.request_repaint();
                break;
            }
            let (name, decoded) = self.fx_images_ready.pop_front().expect("front");
            self.fx_images_decoding.remove(&name);
            let entry = match decoded {
                None => FxImg::Failed,
                Some(mut img) => {
                    let mut b = img.pixels.len() * 4;
                    let mut want_mips = !oom
                        && roblox_editor_render::gpu_caps::world_gui_mips_budget() > 0
                        && (img.size[0] > 1 || img.size[1] > 1);
                    let mut mip_b = if want_mips { mip_bytes_for(img.size, usize::MAX) } else { 0 };
                    if oom || (budget < usize::MAX && self.gui_vram_bytes.saturating_add(b + mip_b) > budget) {
                        want_mips = false;
                        mip_b = 0;
                        self.reclaim_vram(b, oom_changed);
                        let cap = if budget < usize::MAX && self.gui_vram_bytes.saturating_add(b) > budget {
                            64
                        } else {
                            self.fx_image_max_dim() as usize
                        };
                        if img.size[0] > cap || img.size[1] > cap {
                            img = Self::compact_color_image(img, cap);
                            b = img.pixels.len() * 4;
                        }
                    }
                    let total_b = b.saturating_add(mip_b);
                    self.gui_vram_bytes = self.gui_vram_bytes.saturating_add(total_b);
                    let handle = ctx.load_texture(format!("fx:{name}"), img, gui_texture_options(want_mips));
                    if want_mips {
                        egui_wgpu::mipgen::mark_straight_alpha(handle.id());
                    }
                    FxImg::Ready { handle, bytes: total_b, last_used: self.vram_frame }
                }
            };
            self.fx_images.insert(name, entry);
        }
        if let Some((base, _)) = editable_source::image_key(id) {
            return self.editable_fx_texture(ctx, id, base);
        }
        if !store.allows(id) {
            return None;
        }
        if let Some(entry) = self.fx_images.get_mut(id) {
            return match entry {
                FxImg::Ready { handle, last_used, .. } => {
                    *last_used = self.vram_frame;
                    Some(handle.id())
                }
                FxImg::Failed => None,
            };
        }
        if self.fx_images_decoding.contains(id) {
            return None;
        }
        let mut bytes = match store.content(id, doc_dir) {
            Fetch::Ready(b) => b,
            Fetch::Pending => return None,
            Fetch::Unavailable(_) => {
                self.fx_images.insert(id.to_string(), FxImg::Failed);
                return None;
            }
        };
        if bytes.starts_with(b"<roblox") {
            let inner = Document::decode(&bytes).ok().and_then(|dom| {
                dom.descendants().find_map(|i| {
                    match i.properties.get(&rbx_dom_weak::ustr("Texture")) {
                        Some(Variant::ContentId(c)) => Some(c.as_str().to_string()),
                        Some(Variant::Content(c)) => c.as_uri().map(|s| s.to_string()),
                        _ => None,
                    }
                })
            });
            match inner.map(|i| store.content(&i, doc_dir)) {
                Some(Fetch::Ready(b)) => bytes = b,
                Some(Fetch::Pending) => return None,
                _ => {
                    self.fx_images.insert(id.to_string(), FxImg::Failed);
                    return None;
                }
            }
        }
        let max_dim = self.fx_image_max_dim();
        if roblox_editor_core::sim_clock::on() {
            let entry = match decode_fx_image(&bytes, max_dim) {
                None => FxImg::Failed,
                Some(mut img) => {
                    let mut b = img.pixels.len() * 4;
                    let mut want_mips = !oom
                        && roblox_editor_render::gpu_caps::world_gui_mips_budget() > 0
                        && (img.size[0] > 1 || img.size[1] > 1);
                    let mut mip_b = if want_mips { mip_bytes_for(img.size, usize::MAX) } else { 0 };
                    if oom || (budget < usize::MAX && self.gui_vram_bytes.saturating_add(b + mip_b) > budget) {
                        want_mips = false;
                        mip_b = 0;
                        self.reclaim_vram(b, oom_changed);
                        if budget < usize::MAX && self.gui_vram_bytes.saturating_add(b) > budget {
                            img = Self::compact_color_image(img, 64);
                            b = img.pixels.len() * 4;
                        }
                    }
                    let total_b = b.saturating_add(mip_b);
                    self.gui_vram_bytes = self.gui_vram_bytes.saturating_add(total_b);
                    let handle = ctx.load_texture(format!("fx:{id}"), img, gui_texture_options(want_mips));
                    if want_mips {
                        egui_wgpu::mipgen::mark_straight_alpha(handle.id());
                    }
                    FxImg::Ready { handle, bytes: total_b, last_used: self.vram_frame }
                }
            };
            let tid = match &entry {
                FxImg::Ready { handle, .. } => Some(handle.id()),
                FxImg::Failed => None,
            };
            self.fx_images.insert(id.to_string(), entry);
            return tid;
        }
        if self.fx_images_decoding.len() + self.fx_images_ready.len() >= 16 {
            ctx.request_repaint();
            return None;
        }
        let (tx, _) = self.fx_image_decode.get_or_insert_with(std::sync::mpsc::channel);
        let tx = tx.clone();
        let repaint = ctx.clone();
        image_work::decode_fx(id.to_string(), bytes, max_dim, tx, repaint);
        self.fx_images_decoding.insert(id.to_string());
        None
    }

}

impl Gui {
    /// The ViewportFrames drawn this frame (their parts make up the
    /// viewport's ViewportFrame scene).
    pub fn viewport_frames(&self) -> &HashSet<Ref> {
        &self.vf_live
    }

    /// True when the latest GUI walk discovered at least one visible
    /// `ViewportFrame` that has no rendered texture yet (first appearance).
    pub fn has_unrendered_vfs(&self) -> bool {
        self.vf_live.iter().any(|r| !self.vf_tex.contains_key(r))
    }

    /// The last laid-out render size of a ViewportFrame, if known.
    pub fn vf_size_of(&self, r: Ref) -> Option<[u32; 2]> {
        self.vf_size.get(&r).copied()
    }

    /// What each ViewportFrame drawn this frame shows, read now: its size
    /// from the last walk, its camera (`vf_camera`), Ambient, LightColor and
    /// LightDirection.
    pub fn vf_requests(&self, d: &Document) -> HashMap<Ref, roblox_editor_render::render::vf::Request> {
        let mut out = HashMap::new();
        for &r in &self.vf_live {
            if self.vf_walked.get(&r).copied().flatten().is_some_and(|id| self.planar_views.contains_key(&id)) {
                continue;
            }
            let Some(&size) = self.vf_size.get(&r) else { continue };
            if let Some(req) = vf_request_for(d, r, size) {
                out.insert(r, req);
            }
        }
        // The walk alone doesn't imply a draw. SurfaceView has now culled
        // away back faces, fully clipped meshes and off-screen surfaces.
        if !self.planar_views.is_empty() {
            for batch in &self.world_batches {
                let Some(mesh) = batch.texture.and_then(|id| self.planar_views.get(&id)) else { continue };
                let Some(run) = &batch.surface else { continue };
                let Some(&size) = self.vf_size.get(&mesh.view) else { continue };
                if let Some(req) = mesh.request(d, run.root, size) {
                    out.insert(mesh.view, req);
                }
            }
        }
        out
    }

    /// The textures the renderer drew the ViewportFrames into.
    pub fn set_vf_textures(&mut self, tex: impl Fn(Ref) -> Option<(egui::TextureId, [u32; 2])>) -> bool {
        let mut next = HashMap::with_capacity(self.vf_live.len());
        self.planar_views.retain(|id, mesh| self.vf_live.contains(&mesh.view)
            && self.vf_walked.get(&mesh.view) == Some(&Some(*id)));
        if !self.planar_views.is_empty() {
            self.world_batches.retain_mut(|batch| {
                let Some(mesh) = batch.texture.and_then(|id| self.planar_views.get(&id)) else { return true };
                let Some((id, _)) = tex(mesh.view) else { return false };
                batch.texture = Some(id);
                true
            });
        }
        for &r in &self.vf_live {
            if let Some(id) = self.vf_walked.get(&r).copied().flatten().filter(|id| self.planar_views.contains_key(id)) {
                next.insert(r, (id, self.vf_size[&r]));
            } else if let Some(t) = tex(r) {
                next.insert(r, t);
            }
        }
        let changed = next != self.vf_tex;
        self.vf_tex = next;
        let live = &self.vf_live;
        self.vf_size.retain(|r, _| live.contains(r));
        self.vf_walked.retain(|r, _| live.contains(r));
        changed
    }
}

struct PlanarMesh {
    view: Ref,
    /// Off-axis crop in units of the full ViewportFrame's half-height.
    crop: [f32; 4],
}

fn planar_root(d: &Document, view: Ref) -> Option<Ref> {
    let vf = d.dom.get_by_ref(view)?;
    let marked = |r, key| matches!(d.dom.get_by_ref(r)?.properties.get(&roblox_editor_core::ukey!("Attributes")),
        Some(Variant::Attributes(a)) if a.get(key) == Some(&Variant::Bool(true))).then_some(());
    marked(view, "NexaPlanarView")?;
    let root = vf.parent();
    if d.class_of(root)?.as_str() != "SurfaceGui"
        || d.class_of(d.dom.get_by_ref(root)?.parent())?.as_str() != "PlayerGui"
        || boolp(d, root, "AlwaysOnTop", false) || !boolp(d, root, "ClipsDescendants", true) || enum_u32(d.prop(root, "Shape")).unwrap_or(0) != 0 {
        return None;
    }
    let [child] = vf.children() else { return None };
    if d.class_of(*child)?.as_str() != "Camera" || !matches!(d.prop(view, "CurrentCamera"), Some(Variant::Ref(c)) if c == *child) {
        return None;
    }
    let ws = d.workspace()?;
    if matches!(d.dom.get_by_ref(ws)?.properties.get(&roblox_editor_core::ukey!("Attributes")),
        Some(Variant::Attributes(a)) if a.get("Mirrors") == Some(&Variant::Bool(false))) {
        return None;
    }
    marked(ws, "NexaPlanarReflections")?;
    let Some(Variant::Ref(camera)) = d.prop(ws, "CurrentCamera") else { return None };
    marked(camera, "NexaPlanarReflections")?;
    Some(root)
}

impl PlanarMesh {
    fn request(&self, d: &Document, root: Ref, size: [u32; 2]) -> Option<roblox_editor_render::render::vf::Request> {
        use roblox_editor_render::{render::vf::PlanarView, scene::{vec3_of, xform_of}};
        if planar_root(d, self.view)? != root { return None; }
        let Some(Variant::Ref(host)) = d.prop(root, "Adornee") else { return None };
        let xf = xform_of(d, host)?;
        let (axis, _, _) = input::surface_face_axes(enum_u32(d.prop(root, "Face")).unwrap_or(5));
        let normal = xf.rot * axis;
        let half = (axis * vec3_of(d.prop(host, "Size")).unwrap_or(Vec3::ONE)).length() * 0.5;
        let mut req = vf_request_for(d, self.view, size)?;
        let distance = (req.cam.pos - xf.pos).dot(normal) - half;
        let lens = (0.5 * req.fov_y).tan();
        if !distance.is_finite() || distance <= 0.0 || !lens.is_finite() || lens <= 0.0
            || !req.cam.rot.is_finite() || req.cam.rot.z_axis.dot(normal) <= 0.0 {
            return None;
        }
        req.planar = Some(PlanarView { distance, slopes: self.crop.map(|v| v * lens) });
        Some(req)
    }
}

/// Builds a `vf::Request` for a `ViewportFrame` at `size` (shared by live GUI
/// draws and `ViewportFrame:CaptureSnapshotAsync`).
pub fn vf_request_for(d: &Document, r: Ref, size: [u32; 2]) -> Option<roblox_editor_render::render::vf::Request> {
    if !d.exists(r) {
        return None;
    }
    let (xf, fov) = vf_camera(d, r);
    let fov = fov.to_radians();
    let ambient = color(d, r, "Ambient", [200.0 / 255.0; 3]);
    let light = color(d, r, "LightColor", [140.0 / 255.0; 3]);
    let mut ldir = roblox_editor_render::scene::vec3_of(eff_prop(d, r, "LightDirection")).unwrap_or(Vec3::splat(-1.0));
    let length2 = ldir.length_squared();
    let tolerance = if (length2.abs() + 1.0).is_infinite() { 1.0e-5 } else { (length2.abs() + 1.0) * 1.0e-5 };
    if !(tolerance < length2.abs()) {
        ldir = Vec3::splat(-1.0);
    }
    let bg = color(d, r, "BackgroundColor3", [1.0; 3]);
    let bt = f32_of(eff_prop(d, r, "BackgroundTransparency")).unwrap_or(0.0).clamp(0.0, 1.0);
    Some(roblox_editor_render::render::vf::Request {
        size: [size[0].clamp(1, 4096), size[1].clamp(1, 4096)],
        cam: xf,
        fov_y: fov,
        planar: None,
        ambient,
        light,
        light_dir: ldir.normalize_or_zero(),
        background: [bg[0], bg[1], bg[2], 1.0 - bt],
    })
}

/// The view a ViewportFrame renders from, (CFrame, vertical field of view
/// in degrees). Roblox renders every ViewportFrame from its own
/// `CameraCFrame` and `CameraFieldOfView` (radians), which mirror
/// CurrentCamera's CFrame and vertical FieldOfView while one is set
/// (updated as the camera changes) and are reset to the identity CFrame
/// and 70° when it is set to nil. Those two replicate while CurrentCamera
/// and Cameras never do, so a client's frame whose Camera stayed on the
/// server, or a clone of one, renders from them [verified: matches Roblox;
/// the default field of view is 1.2217 rad; the render camera comes from
/// those fields alone, CurrentCamera only setting its near plane; the
/// replication schema lists ViewportFrame CameraCFrame and
/// CameraFieldOfView].
pub fn vf_camera(d: &Document, r: Ref) -> (roblox_editor_core::math::Xform, f32) {
    use roblox_editor_core::math::Xform;
    if let Some(Variant::Ref(c)) = d.prop(r, "CurrentCamera") {
        if let Some(xf) = d.exists(c).then(|| roblox_editor_render::scene::xform_of(d, c)).flatten() {
            return (xf, f32_of(d.prop(c, "FieldOfView")).unwrap_or(70.0));
        }
    }
    let xf = match d.prop(r, "CameraCFrame") {
        Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf).orthonormalized(),
        _ => Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY },
    };
    let fov = f32_of(d.prop(r, "CameraFieldOfView")).map_or(70.0, f32::to_degrees);
    (xf, fov)
}

/// Picks a snapshot render size for a `ViewportFrame` (laid-out size if given,
/// else its `Size` UDim2 offset, else 128×128).
pub fn vf_snapshot_size(d: &Document, r: Ref, laid_out: Option<[u32; 2]>) -> [u32; 2] {
    if let Some(s) = laid_out {
        if s[0] > 0 && s[1] > 0 {
            return [s[0].clamp(1, 512), s[1].clamp(1, 512)];
        }
    }
    if let Some(Variant::UDim2(u)) = eff_prop(d, r, "Size") {
        let w = if u.x.offset > 0 { u.x.offset as u32 } else { 128 };
        let h = if u.y.offset > 0 { u.y.offset as u32 } else { 128 };
        return [w.clamp(1, 512), h.clamp(1, 512)];
    }
    [128, 128]
}

#[derive(Default)]
struct VfSnapQueue {
    next_id: u64,
    pending: Vec<(u64, Ref)>,
    done: HashMap<u64, String>,
}

fn vf_snaps() -> std::sync::MutexGuard<'static, VfSnapQueue> {
    static Q: std::sync::OnceLock<std::sync::Mutex<VfSnapQueue>> = std::sync::OnceLock::new();
    Q.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Queues a `ViewportFrame:CaptureSnapshotAsync` request; returns its poll id.
pub fn vf_snap_request(vf: Ref) -> u64 {
    let mut q = vf_snaps();
    q.next_id += 1;
    let id = q.next_id;
    q.pending.push((id, vf));
    id
}

/// Pending snapshot requests to render and read back this frame.
pub fn vf_snap_pending() -> Vec<(u64, Ref)> {
    vf_snaps().pending.clone()
}

/// Marks a snapshot request finished with its `rbxtemp://…` content id (or `""`).
pub fn vf_snap_complete(id: u64, content_id: String) {
    let mut q = vf_snaps();
    q.pending.retain(|(i, _)| *i != id);
    q.done.insert(id, content_id);
}

/// Polls a snapshot request (returns `Some(content_id)` once complete).
pub fn vf_snap_poll(id: u64) -> Option<String> {
    vf_snaps().done.remove(&id)
}

/// An image at half size (odd edges keep their last texel), each texel the
/// mean of up to four premultiplied texels.
fn half_image(src: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = src.size;
    let (nw, nh) = (w.div_ceil(2).max(1), h.div_ceil(2).max(1));
    let mut out = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        for x in 0..nw {
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = (x * 2 + dx, y * 2 + dy);
                if sx < w && sy < h {
                    let c = src.pixels[sy * w + sx];
                    for (a, v) in acc.iter_mut().zip(c.to_array()) {
                        *a += v as u32;
                    }
                    n += 1;
                }
            }
            let v = |i: usize| ((acc[i] + n / 2) / n) as u8;
            out.push(Color32::from_rgba_premultiplied(v(0), v(1), v(2), v(3)));
        }
    }
    egui::ColorImage::new([nw, nh], out)
}

// ------------------------------------------------------------------ rich text

/// One run of rich text.
#[derive(Clone, Debug, Default)]
struct Run {
    text: String,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<[f32; 3]>,
    size: Option<f32>,
    transparency: Option<f32>,
    font_face: Option<String>,
    weight: Option<u32>,
    smallcaps: bool,
    mark_color: Option<[f32; 3]>,
    mark_transparency: Option<f32>,
    stroke_color: Option<[f32; 3]>,
    stroke_thickness: Option<f32>,
    stroke_joins: Option<u32>,
    stroke_transparency: Option<f32>,
}

fn parse_color(s: &str) -> Option<[f32; 3]> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        if h.len() == 3 {
            let v = u32::from_str_radix(h, 16).ok()?;
            let r = ((v >> 8) & 15) * 17;
            let g = ((v >> 4) & 15) * 17;
            let b = (v & 15) * 17;
            return Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]);
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        return Some([
            ((v >> 16) & 255) as f32 / 255.0,
            ((v >> 8) & 255) as f32 / 255.0,
            (v & 255) as f32 / 255.0,
        ]);
    }
    let inner = s.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')'))?;
    let v: Vec<f32> = inner
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    (v.len() == 3).then(|| [v[0] / 255.0, v[1] / 255.0, v[2] / 255.0])
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", name.to_ascii_lowercase());
    let mut from = 0;
    while let Some(rel) = lower[from..].find(&needle) {
        let i = from + rel;
        let ok_boundary = i == 0 || lower.as_bytes()[i - 1].is_ascii_whitespace();
        if ok_boundary {
            let rest = &tag[i + needle.len()..];
            let q = rest.chars().next()?;
            return if q == '"' || q == '\'' {
                let end = rest[1..].find(q)?;
                Some(rest[1..1 + end].to_string())
            } else {
                Some(
                    rest.split_whitespace()
                        .next()?
                        .trim_end_matches(['>', '/'])
                        .to_string(),
                )
            };
        }
        from = i + 1;
    }
    None
}

fn parse_font_weight(w: &str) -> Option<u32> {
    let w = w.trim();
    if let Ok(n) = w.parse::<u32>() {
        return Some(n.clamp(100, 900));
    }
    match w.to_ascii_lowercase().as_str() {
        "thin" => Some(100),
        "extralight" => Some(200),
        "light" => Some(300),
        "regular" => Some(400),
        "medium" => Some(500),
        "semibold" => Some(600),
        "bold" => Some(700),
        "extrabold" => Some(800),
        "heavy" => Some(900),
        _ => None,
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Roblox RichText: `<b> <i> <u> <s> <font color size transparency weight face family>`
/// `<stroke color thickness joins transparency> <mark color transparency>`
/// `<br/> <uppercase>/<uc> <smallcaps>/<sc> <comment> <!-- ... -->` and XML escapes.
fn rich_runs(src: &str) -> Vec<Run> {
    #[derive(Clone, Default)]
    struct St {
        b: bool,
        i: bool,
        u: bool,
        s: bool,
        upper: bool,
        smallcaps: bool,
        comment: bool,
        color: Option<[f32; 3]>,
        size: Option<f32>,
        tr: Option<f32>,
        font_face: Option<String>,
        weight: Option<u32>,
        mark_color: Option<[f32; 3]>,
        mark_tr: Option<f32>,
        stroke_color: Option<[f32; 3]>,
        stroke_thickness: Option<f32>,
        stroke_joins: Option<u32>,
        stroke_tr: Option<f32>,
    }
    let mut stack: Vec<(String, St)> = Vec::new();
    let mut st = St::default();
    let mut out = Vec::new();
    let mut rest = src;
    let push_run = |out: &mut Vec<Run>, text: String, st: &St, smallcaps: bool| {
        if text.is_empty() {
            return;
        }
        out.push(Run {
            text,
            bold: st.b,
            italic: st.i,
            underline: st.u,
            strike: st.s,
            color: st.color,
            size: st.size,
            transparency: st.tr,
            font_face: st.font_face.clone(),
            weight: st.weight,
            smallcaps,
            mark_color: st.mark_color,
            mark_transparency: st.mark_tr,
            stroke_color: st.stroke_color,
            stroke_thickness: st.stroke_thickness,
            stroke_joins: st.stroke_joins,
            stroke_transparency: st.stroke_tr,
        });
    };
    let push = |out: &mut Vec<Run>, text: &str, st: &St| {
        if text.is_empty() || st.comment {
            return;
        }
        let t = unescape(text);
        if st.upper {
            push_run(out, t.to_uppercase(), st, false);
        } else if st.smallcaps {
            // Split lowercase letters (rendered as scaled-down uppercase) from other characters.
            let mut cur = String::new();
            let mut cur_small = false;
            for ch in t.chars() {
                let is_low = ch.is_lowercase();
                if !cur.is_empty() && is_low != cur_small {
                    push_run(out, std::mem::take(&mut cur), st, cur_small);
                }
                cur_small = is_low;
                if is_low {
                    for u in ch.to_uppercase() {
                        cur.push(u);
                    }
                } else {
                    cur.push(ch);
                }
            }
            push_run(out, cur, st, cur_small);
        } else {
            push_run(out, t, st, false);
        }
    };
    while let Some(lt) = rest.find('<') {
        push(&mut out, &rest[..lt], &st);
        if rest[lt..].starts_with("<!--") {
            if let Some(end) = rest[lt + 4..].find("-->") {
                rest = &rest[lt + 4 + end + 3..];
                continue;
            } else {
                return out;
            }
        }
        let Some(gt) = rest[lt..].find('>') else {
            push(&mut out, &rest[lt..], &st);
            return out;
        };
        let tag = &rest[lt + 1..lt + gt];
        rest = &rest[lt + gt + 1..];
        let lower = tag.trim().to_ascii_lowercase();
        if lower == "br" || lower == "br/" || lower == "br /" {
            push(&mut out, "\n", &st);
            continue;
        }
        if let Some(name) = lower.strip_prefix('/') {
            if let Some(pos) = stack.iter().rposition(|(n, _)| n == name.trim()) {
                st = stack[pos].1.clone();
                stack.truncate(pos);
            }
            continue;
        }
        let name = lower
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_string();
        let prev = st.clone();
        match name.as_str() {
            "b" => st.b = true,
            "i" => st.i = true,
            "u" => st.u = true,
            "s" => st.s = true,
            "uppercase" | "uc" => st.upper = true,
            "smallcaps" | "sc" => st.smallcaps = true,
            "font" => {
                if let Some(c) = attr(tag, "color").and_then(|c| parse_color(&c)) {
                    st.color = Some(c);
                }
                if let Some(s) = attr(tag, "size").and_then(|s| s.parse().ok()) {
                    st.size = Some(s);
                }
                if let Some(t) = attr(tag, "transparency").and_then(|s| s.parse().ok()) {
                    st.tr = Some(t);
                }
                if let Some(f) = attr(tag, "family").or_else(|| attr(tag, "face")) {
                    st.font_face = Some(f);
                }
                if let Some(w) = attr(tag, "weight").and_then(|w| parse_font_weight(&w)) {
                    st.weight = Some(w);
                    if w >= 600 {
                        st.b = true;
                    }
                }
            }
            "stroke" => {
                if let Some(c) = attr(tag, "color").and_then(|c| parse_color(&c)) {
                    st.stroke_color = Some(c);
                }
                if let Some(th) = attr(tag, "thickness").and_then(|s| s.parse().ok()) {
                    st.stroke_thickness = Some(th);
                }
                if let Some(j) = attr(tag, "joins") {
                    st.stroke_joins = Some(match j.trim().to_ascii_lowercase().as_str() {
                        "bevel" => 1,
                        "miter" => 2,
                        _ => 0,
                    });
                }
                if let Some(t) = attr(tag, "transparency").and_then(|s| s.parse().ok()) {
                    st.stroke_tr = Some(t);
                }
            }
            "mark" => {
                let c = attr(tag, "color")
                    .and_then(|c| parse_color(&c))
                    .unwrap_or([1.0, 1.0, 0.0]);
                st.mark_color = Some(c);
                st.mark_tr = Some(
                    attr(tag, "transparency")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0.0),
                );
            }
            _ => {
                // Not a tag Roblox knows: shown as text.
                push(&mut out, &format!("<{tag}>"), &st);
                continue;
            }
        }
        if !tag.trim_end().ends_with('/') {
            stack.push((name, prev));
        }
    }
    push(&mut out, rest, &st);
    out
}

/// Returns true if `c` extends the preceding grapheme cluster (combining mark,
/// variation selector, or skin-tone modifier).
fn is_grapheme_extender(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF
    )
}

/// Truncate parsed RichText runs to at most `max_vis` visible grapheme clusters
/// (applied after tag parsing so markup tags do not consume grapheme budget).
fn truncate_runs_graphemes(runs: Vec<Run>, max_vis: i32) -> Vec<Run> {
    if max_vis < 0 {
        return runs;
    }
    if max_vis == 0 {
        return Vec::new();
    }
    let limit = max_vis as usize;
    let mut count = 0usize;
    let mut out = Vec::with_capacity(runs.len());
    let mut prev_zwj = false;
    for mut run in runs {
        let mut cut: Option<usize> = None;
        for (idx, ch) in run.text.char_indices() {
            if ch == '\u{200D}' {
                prev_zwj = true;
                continue;
            }
            let extends = prev_zwj || is_grapheme_extender(ch);
            prev_zwj = false;
            if !extends {
                if count == limit {
                    cut = Some(idx);
                    break;
                }
                count += 1;
            }
        }
        if let Some(byte_end) = cut {
            run.text.truncate(byte_end);
            if !run.text.is_empty() {
                out.push(run);
            }
            break;
        }
        out.push(run);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SurfaceGui piece reaching behind the camera is cut at the near
    /// plane, not dropped: what's left lies wholly in front, covers the
    /// part of the piece that was, and keeps its uvs and colours there.
    #[test]
    fn surface_mesh_behind_the_camera_is_cut_at_the_near_plane() {
        let mut m = Mesh::default();
        m.add_rect_with_uv(
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
            Color32::GREEN,
        );
        // w falls from 50 at the top edge to -50 at the bottom: the near
        // plane (w 0.1) crosses the canvas at y 49.9.
        let w = |p: Pos2| 50.0 - p.y;
        let cut = clip_mesh_front(&m, w, mech::NEAR);
        assert!(!cut.indices.is_empty());
        for v in &cut.vertices {
            assert!(w(v.pos) >= mech::NEAR - 1e-4, "{v:?}");
            assert!((v.uv.y - v.pos.y / 100.0).abs() < 1e-5 && v.color == Color32::GREEN, "{v:?}");
        }
        let area: f32 = cut
            .indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| cut.vertices[t[k] as usize].pos);
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() * 0.5
            })
            .sum();
        assert!((area - 100.0 * (50.0 - mech::NEAR)).abs() < 0.01, "{area}");
        // Wholly in front: the same mesh, not a copy.
        assert!(matches!(clip_mesh_front(&m, |_| 5.0, mech::NEAR), std::borrow::Cow::Borrowed(_)));
    }

    /// Pictures asked for together keep to the memory limits as they arrive:
    /// one too large by then is dropped for a smaller decode, not kept.
    #[test]
    fn pictures_keep_to_the_limits_of_their_arrival() {
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        let (tx, _) = gui.image_decode.get_or_insert_with(std::sync::mpsc::channel);
        for id in ["large", "small"] {
            let side = if id == "large" { 512 } else { 64 };
            let picture = |side| egui::ColorImage::filled([side, side], Color32::WHITE);
            tx.send((id.to_string(), Some(picture(side)))).unwrap();
            gui.images_decoding.insert(id.to_string());
        }
        // (full: 64 px and no smaller copies)
        let budget = roblox_editor_render::gpu_caps::gui_vram_budget();
        if budget == usize::MAX { return; }
        gui.gui_vram_bytes = budget;
        assert_eq!(gui.gui_image_limits(), (64, 0));
        gui.poll_images(&ctx);
        assert!(!gui.images.contains_key("large") && !gui.images_decoding.contains("large"), "asked for again");
        assert!(matches!(gui.images.get("small"), Some(Img::Ready { mip_bytes: 0, .. })));
    }

    /// GUI images get halved copies with premultiplied means (odd edges kept).
    #[test]
    fn half_image_box_filter() {
        let px = |a: u8| Color32::from_rgba_premultiplied(a, a, a, a);
        let img = egui::ColorImage::new([3, 2], vec![px(0), px(255), px(10), px(255), px(0), px(30)]);
        let h = half_image(&img);
        assert_eq!(h.size, [2, 1]);
        assert_eq!(h.pixels[0], px(128));
        assert_eq!(h.pixels[1], px(20));
    }

    /// Phones keep GUI images at 512 px with one mip; out-of-memory and the
    /// texture budget still step them down to 64 / 128 / 256 px as before,
    /// and 3D effect images stay at 256 px on phones.
    #[test]
    fn gpu_mip_cost_follows_the_allocated_odd_and_narrow_levels() {
        assert_eq!(mip_bytes_for([7, 3], 2), 4 * (3 + 1));
        assert_eq!(mip_bytes_for([1, 16], usize::MAX), 4 * (8 + 4 + 2 + 1));
        assert_eq!(mip_bytes_for([32, 1], 0), 0);
        assert_eq!(mip_bytes_for([1, 1], 8), 0);
    }

    #[test]
    fn gui_image_limits_on_phones_and_under_pressure() {
        const MB: usize = 1 << 20;
        let calm = ImagePressure { mobile: false, low: false, oom: false, budget: usize::MAX, used: 0 };
        let phone = ImagePressure { mobile: true, budget: 24 * MB, ..calm };
        assert_eq!(phone.gui_image_limits(), (512, 1));
        assert_eq!(ImagePressure { oom: true, ..phone }.gui_image_limits(), (64, 0));
        assert_eq!(ImagePressure { used: 12 * MB, ..phone }.gui_image_limits(), (256, 1));
        assert_eq!(ImagePressure { used: 20 * MB, ..phone }.gui_image_limits(), (128, 0));
        assert_eq!(ImagePressure { used: 24 * MB, ..phone }.gui_image_limits(), (64, 0));
        assert_eq!(ImagePressure { used: 12 * MB - 1, ..phone }.gui_image_limits(), (512, 1));
        let low = ImagePressure { low: true, ..calm };
        assert_eq!(low.gui_image_limits(), (512, 2));
        assert_eq!(ImagePressure { oom: true, ..low }.gui_image_limits(), (64, 0));
        assert_eq!(calm.gui_image_limits(), (u32::MAX, 8));
        assert_eq!(ImagePressure { oom: true, ..calm }.gui_image_limits(), (128, 0));
        assert_eq!(phone.fx_image_max_dim(), 256);
        assert_eq!(ImagePressure { oom: true, ..phone }.fx_image_max_dim(), 64);
        assert_eq!(ImagePressure { used: 12 * MB, ..phone }.fx_image_max_dim(), 64);
        assert_eq!(calm.fx_image_max_dim(), u32::MAX);
    }

    /// GUI texture bytes on a phone (`ImagePressure::mobile`) for a 1024 px
    /// and a 512 px RGBA atlas, counted as `finish_image` adds them to
    /// `gui_vram_bytes` (base level plus mips): 256 px with one mip before,
    /// 512 px with one mip now (`cargo test gui_image_phone_atlas_bytes --
    /// --nocapture` prints them).
    #[test]
    fn gui_image_phone_atlas_bytes() {
        let png = |side: u32| {
            let img = image::RgbaImage::from_fn(side, side, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]));
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let atlases = [(1024, png(1024)), (512, png(512))];
        let bytes = |max_dim: u32, max_mips: usize| -> (usize, Vec<[usize; 2]>) {
            let mut total = 0;
            let mut sizes = Vec::new();
            for (side, a) in &atlases {
                let base = decode_gui_image(a, max_dim).unwrap();
                assert_eq!(base.source_size, egui::vec2(*side as f32, *side as f32), "rect cells stay in source px");
                total += base.pixels.len() * 4 + mip_bytes_for(base.size, max_mips);
                sizes.push(base.size);
            }
            (total, sizes)
        };
        let phone = ImagePressure { mobile: true, low: false, oom: false, budget: 24 << 20, used: 0 };
        let (dim, mips) = phone.gui_image_limits();
        let (before, before_sizes) = bytes(256, 1);
        let (after, after_sizes) = bytes(dim, mips);
        eprintln!("phone GUI atlases 1024 px + 512 px: {before} bytes at 256 px {before_sizes:?}, {after} bytes at {dim} px {after_sizes:?}");
        assert_eq!(before_sizes, vec![[256, 256], [256, 256]]);
        assert_eq!(after_sizes, vec![[512, 512], [512, 512]]);
        assert_eq!(before, 2 * (256 * 256 + 128 * 128) * 4);
        assert_eq!(after, 2 * (512 * 512 + 256 * 256) * 4);
    }

    #[test]
    fn downscale_rgba_keeps_edges_and_reuses_unchanged_buffers() {
        use roblox_editor_core::texture::Rgba;
        let pixels = vec![0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255];
        let ptr = pixels.as_ptr();
        let img = downsample_max(Rgba { width: 3, height: 1, pixels }, 3);
        assert_eq!(img.pixels.as_ptr(), ptr);
        assert_eq!(downsample_max(img, 0).pixels, [85, 0, 0, 85]);
        let partial = Rgba { width: 3, height: 1, pixels: vec![1; 4] };
        assert_eq!(downsample_max(partial.clone(), 1), partial);
    }

    #[test]
    fn downscale_rgba_caps_large_textures() {
        let img = roblox_editor_core::texture::Rgba {
            width: 512,
            height: 256,
            pixels: vec![120u8; 512 * 256 * 4],
        };
        let out = downsample_max(img, 128);
        assert_eq!((out.width, out.height), (128, 64));
        assert_eq!(out.pixels.len(), 128 * 64 * 4);
        assert!(out.pixels.iter().all(|&b| b == 120));
    }

    #[test]
    fn editable_fx_keeps_straight_texels_and_tracks_writes_and_disposal() {
        use crate::runtime::editable;

        editable::serve();
        let image = Ref::new();
        let first = [240, 120, 30, 51];
        let id = editable::external_image(image, 1, 1, first.to_vec());
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        let mut store = AssetStore::default();
        let manager = ctx.tex_manager();
        // Act as the painter. Drain both queues before checking the commands
        // so a failed assertion can't also panic in TexturesDelta::drop.
        let take_changes = || {
            let mut delta = manager.write().take_delta();
            (std::mem::take(&mut delta.set), std::mem::take(&mut delta.free))
        };
        let assert_unchanged = || {
            let (uploads, freed) = take_changes();
            assert!(uploads.is_empty() && freed.is_empty());
        };
        let fx = gui.fx_texture(&ctx, &mut store, None, &id).unwrap();
        let (ui, _) = gui.texture(&ctx, &mut store, None, &id).unwrap();
        assert_ne!(fx, ui);
        let (uploads, freed) = take_changes();
        assert!(freed.is_empty());
        let egui::ImageData::Color(color) = &uploads[&fx][0].image;
        assert_eq!(color.pixels[0].to_array(), first);
        let egui::ImageData::Color(gui_color) = &uploads[&ui][0].image;
        assert_ne!(gui_color.pixels[0], color.pixels[0]);
        assert_eq!(gui.gui_vram_bytes, 8);
        gui.begin_vram_frame();
        assert_eq!(gui.fx_texture(&ctx, &mut store, None, &id), Some(fx));
        assert_unchanged();

        // The effect keeps its original URI even while another user sees a
        // newer one. Both must see the same pixels with only one new upload.
        let next = editable::external_image(image, 2, 1, vec![16, 32, 64, 128, 9, 8, 7, 6]);
        assert_ne!(id, next);
        gui.begin_vram_frame();
        assert_eq!(gui.fx_texture(&ctx, &mut store, None, &id), Some(fx));
        let (changed, freed) = take_changes();
        assert!(freed.is_empty());
        assert_eq!(changed.len(), 1);
        let egui::ImageData::Color(color) = &changed[&fx][0].image;
        assert_eq!(color.size, [2, 1]);
        assert_eq!(color.pixels[1].to_array(), [9, 8, 7, 6]);
        assert_eq!(gui.fx_texture(&ctx, &mut store, None, &next), Some(fx));
        assert_unchanged();
        assert_eq!(gui.gui_vram_bytes, 12);

        // The emitter can disappear in the same frame as its image.
        editable::drop_external_image(image);
        gui.begin_vram_frame();
        let (uploads, freed) = take_changes();
        assert!(uploads.is_empty());
        assert!(freed.contains(&fx));
        assert_eq!(gui.gui_vram_bytes, 4);
        assert_eq!(gui.fx_texture(&ctx, &mut store, None, &id), None);
        assert!(gui.editable_fx.is_empty() && gui.fx_images.is_empty());
    }

    #[test]
    fn editable_fx_reaches_a_world_space_burst_beam_and_trail() {
        use crate::runtime::editable;
        use rbx_dom_weak::{InstanceBuilder, types::{CFrame, Content, Enum, Matrix3, NumberRange, Vector3}};
        use roblox_editor_render::effects::{self, Effects, FrameIn, SceneLight};

        editable::serve();
        let image = Ref::new();
        let id = editable::external_image(image, 1, 1, vec![255; 4]);
        let content = Content::from_referent(image);
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let at = |x, y| CFrame::new(Vector3::new(x, y, 0.0), Matrix3::identity());
        let part = doc.dom.insert(ws, InstanceBuilder::new("Part").with_property("CFrame", at(0.0, 0.0)));
        let a = doc.dom.insert(part, InstanceBuilder::new("Attachment").with_property("CFrame", at(-1.0, 0.0)));
        let b = doc.dom.insert(part, InstanceBuilder::new("Attachment").with_property("CFrame", at(1.0, 0.0)));
        for class in ["Beam", "Trail"] {
            doc.dom.insert(part, InstanceBuilder::new(class)
                .with_property("Attachment0", Variant::Ref(a))
                .with_property("Attachment1", Variant::Ref(b))
                .with_property("FaceCamera", true)
                .with_property("Enabled", true)
                .with_property("TextureContent", content.clone()));
        }
        let emitter = doc.dom.insert(a, InstanceBuilder::new("ParticleEmitter")
            .with_property("Enabled", false)
            .with_property("Orientation", Enum::from_u32(3)) // VelocityPerpendicular
            .with_property("EmissionDirection", Enum::from_u32(1)) // Top
            .with_property("Speed", NumberRange::new(0.012, 0.012))
            .with_property("TextureContent", content));
        let mut cam = Camera::default();
        cam.pos = Vec3::new(0.0, 3.0, 8.0);
        cam.yaw = 0.0;
        cam.pitch = -0.3;
        let ctx = egui::Context::default();
        let mut store = AssetStore::default();
        let mut gui = Gui::default();
        let mut fx = Effects::default();
        effects::emit(doc.id, emitter, 1);
        let mut initial_strip = 0;
        for step in 0..2 {
            if step == 1 {
                doc.set_prop_live(part, rbx_dom_weak::ustr("CFrame"), Variant::CFrame(at(0.0, 1.0)));
            }
            let mut reads = 0;
            fx.frame(FrameIn {
                doc: &mut doc, cam: &cam, quality: None, dt: 1.0 / 60.0,
                rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 360.0)),
                light: &SceneLight::default(), glass: &[], server: None,
                texture: &mut |name| {
                    assert_eq!(name, id.as_str());
                    reads += 1;
                    gui.fx_texture(&ctx, &mut store, None, name)
                },
            });
            let frame = fx.drawn().unwrap();
            assert_eq!(reads, 1, "the effects share a single texture lookup per frame");
            assert_eq!(frame.particles.len(), 1);
            let particle = &frame.particles[0];
            assert!((particle.centre[0] + 1.0).abs() < 1e-4 && particle.centre[1].abs() < 0.001);
            assert!(particle.e1[1].abs() < 1e-4 && particle.e2[1].abs() < 1e-4);
            assert_eq!(particle.soft, 0.0);
            let handle = gui.fx_texture(&ctx, &mut store, None, &id).unwrap();
            assert!(frame.draws.iter().all(|draw| draw.texture == handle));
            if step == 0 {
                initial_strip = frame.strips.len();
                assert!(initial_strip > 0);
            } else {
                assert!(frame.strips.len() > initial_strip, "the moved trail adds its own strip");
            }
        }
        editable::drop_external_image(image);
    }

    #[test]
    fn reclaim_vram_drops_mips_and_lru_without_blocking_active_fx() {
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        gui.vram_frame = 1;

        // Frame 1: load a cold GUI texture (native GPU mips) and a cold FX texture.
        let big = egui::ColorImage::filled([256, 256], Color32::from_rgba_premultiplied(200, 100, 50, 255));
        assert!(gui.finish_image(&ctx, "cold_gui", Some(big.clone())).is_some());
        let cold_fx_h = ctx.load_texture("fx:cold_fx", big.clone(), egui::TextureOptions::LINEAR);
        let cold_fx_bytes = big.pixels.len() * 4;
        gui.gui_vram_bytes += cold_fx_bytes;
        gui.fx_images.insert(
            "cold_fx".into(),
            FxImg::Ready { handle: cold_fx_h, bytes: cold_fx_bytes, last_used: 1 },
        );

        // Frame 2: load an active FX texture used this frame.
        gui.vram_frame = 2;
        let active_fx_h = ctx.load_texture("fx:active_fx", big.clone(), egui::TextureOptions::LINEAR);
        gui.gui_vram_bytes += cold_fx_bytes;
        gui.fx_images.insert(
            "active_fx".into(),
            FxImg::Ready { handle: active_fx_h, bytes: cold_fx_bytes, last_used: 2 },
        );
        let before = gui.gui_vram_bytes;
        assert!(before > 0);

        // Force OOM reclamation: evicts cold LRU entries,
        // keeps the active current-frame FX texture alive.
        gui.vram_frame = 200;
        if let Some(FxImg::Ready { last_used, .. }) = gui.fx_images.get_mut("active_fx") {
            *last_used = 200;
        }
        gui.reclaim_vram(0, true);
        assert!(gui.gui_vram_bytes < before, "reclaim_vram should free tracked bytes");
        assert!(matches!(gui.fx_images.get("active_fx"), Some(FxImg::Ready { .. })));

        // Compact helper scales oversized images cleanly to <= 64x64 (~16 KiB).
        let compacted = Gui::compact_color_image(big, 64);
        assert_eq!(compacted.size, [64, 64]);
        assert_eq!(compacted.pixels.len() * 4, 64 * 64 * 4);
    }

    #[test]
    fn editable_image_resample_modes_are_lazy_and_filtered() {
        use crate::runtime::editable;

        let lua = mlua::Lua::new();
        editable::install(&lua).expect("install editable source");
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        let mut store = AssetStore::default();

        let k_lin = Ref::new();
        let k_pix = Ref::new();
        let px_4x4 = vec![255u8; 4 * 4 * 4];
        let id_lin = editable::external_image(k_lin, 4, 4, px_4x4.clone());
        let id_pix = editable::external_image(k_pix, 4, 4, px_4x4.clone());

        // 1. Default (bilinear) upload only allocates the linear slot with LINEAR (no mipmaps).
        let (tid_lin, sz_lin) = gui.texture(&ctx, &mut store, None, &id_lin).expect("linear texture");
        assert_eq!(sz_lin, [4, 4]);
        assert_eq!(gui.editable_images[0].len(), 1);
        assert_eq!(gui.editable_images[1].len(), 0);
        assert_eq!(gui.gui_vram_bytes, 4 * 4 * 4);
        assert!(matches!(gui.image_state(&id_lin), Some(Ok(()))));

        // 2. Pixelated-only EditableImage only allocates the nearest slot with NEAREST.
        let (tid_pix, sz_pix) =
            gui.texture_nearest(&ctx, &mut store, None, &id_pix).expect("nearest texture");
        assert_eq!(sz_pix, [4, 4]);
        assert_eq!(gui.editable_images[0].len(), 1);
        assert_eq!(gui.editable_images[1].len(), 1);
        assert_eq!(gui.gui_vram_bytes, 2 * 4 * 4 * 4);
        assert_ne!(tid_lin, tid_pix);

        // Verify the uploaded TextureOptions from egui's texture delta.
        let mut delta = ctx.tex_manager().write().take_delta();
        let opts_of = |tid: egui::TextureId| {
            delta
                .set
                .iter()
                .find(|(id, _)| **id == tid)
                .and_then(|(_, ds)| ds.last().map(|d| d.options))
                .expect("texture delta present")
        };
        assert_eq!(opts_of(tid_lin), egui::TextureOptions::LINEAR);
        assert_eq!(opts_of(tid_lin).mipmap_mode, None);
        assert_eq!(opts_of(tid_pix), egui::TextureOptions::NEAREST);
        delta.clear();

        // 3. Using both modes on the same EditableImage keeps distinct handles and updates in place.
        let (tid_lin_nearest, _) =
            gui.texture_nearest(&ctx, &mut store, None, &id_lin).expect("second mode");
        assert_ne!(tid_lin, tid_lin_nearest);
        assert_eq!(gui.editable_images[0].len(), 1);
        assert_eq!(gui.editable_images[1].len(), 2);

        let id_lin_v2 = editable::external_image(k_lin, 8, 4, vec![128u8; 8 * 4 * 4]);
        let (tid_lin_v2, sz_v2) =
            gui.texture(&ctx, &mut store, None, &id_lin_v2).expect("updated linear");
        assert_eq!(tid_lin_v2, tid_lin, "linear EditableImage updates in place");
        assert_eq!(sz_v2, [8, 4]);
        let mut delta2 = ctx.tex_manager().write().take_delta();
        assert_eq!(delta2.set.len(), 2, "nearest init + linear v2 update only");
        let v2_opts = delta2
            .set
            .iter()
            .find(|(id, _)| **id == tid_lin)
            .and_then(|(_, ds)| ds.last().map(|d| d.options))
            .expect("v2 linear delta");
        assert_eq!(v2_opts, egui::TextureOptions::LINEAR);
        delta2.clear();
        assert_eq!(gui.gui_vram_bytes, (8 * 4 + 4 * 4 + 4 * 4) * 4);

        editable::drop_external_image(k_lin);
        editable::drop_external_image(k_pix);
    }

    #[test]
    fn rich_text_runs() {
        let runs = rich_runs(
            "a <b>bold</b> <font color=\"#FF0000\" size=\"20\">red</font><br/>x &lt;y&gt;",
        );
        let texts: Vec<&str> = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec!["a ", "bold", " ", "red", "\n", "x <y>"]);
        assert!(runs[1].bold);
        assert_eq!(runs[3].color, Some([1.0, 0.0, 0.0]));
        assert_eq!(runs[3].size, Some(20.0));
    }

    #[test]
    fn clip_keeps_inside() {
        let m = quad_mesh(
            Rect::from_min_max(Pos2::new(-10.0, -10.0), Pos2::new(10.0, 10.0)),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::TextureId::default(),
            &|_| Color32::WHITE,
            1,
        );
        let c = clip_mesh(m, Rect::from_min_max(Pos2::ZERO, Pos2::new(5.0, 5.0)));
        assert!(c.vertices.iter().all(|v| v.pos.x >= -1e-4
            && v.pos.x <= 5.0001
            && v.pos.y >= -1e-4
            && v.pos.y <= 5.0001));
        assert!(!c.indices.is_empty());
    }

    #[test]
    fn point_in_turned_quad() {
        let q = [
            Pos2::new(0.0, 5.0),
            Pos2::new(5.0, 0.0),
            Pos2::new(10.0, 5.0),
            Pos2::new(5.0, 10.0),
        ];
        assert!(point_in_quad(&q, Pos2::new(5.0, 5.0)));
        assert!(!point_in_quad(&q, Pos2::new(0.5, 0.5)));
        // Keep edges and corners interactive, with either winding order.
        for q in [q, [q[3], q[2], q[1], q[0]]] {
            assert!(point_in_quad(&q, Pos2::new(2.5, 2.5)));
            assert!(point_in_quad(&q, q[0]));
            assert!(point_in_quad(&q, Pos2::new(5.0, 5.0)));
        }
    }

    #[test]
    fn rounded_path_deduplicates_circles_and_pills() {
        let circle = Rect::from_min_size(Pos2::ZERO, egui::vec2(44.0, 44.0));
        let pts = rounded_path(circle, 22.0);
        assert_eq!(pts.len(), 64); // 4 * 16 segments, zero duplicates
        for i in 0..pts.len() {
            let (p0, n0) = pts[i];
            let (p1, _) = pts[(i + 1) % pts.len()];
            assert!((p1 - p0).length() > 1e-3, "duplicate vertex at {i}");
            assert!((n0.length() - 1.0).abs() < 1e-4, "non-unit normal at {i}");
        }

        let pill = Rect::from_min_size(Pos2::ZERO, egui::vec2(96.0, 44.0));
        let p_pts = rounded_path(pill, 22.0);
        assert_eq!(p_pts.len(), 66); // 64 + 2 tangent endpoints along flat top/bottom
        for i in 0..p_pts.len() {
            let (p0, _) = p_pts[i];
            let (p1, _) = p_pts[(i + 1) % p_pts.len()];
            assert!((p1 - p0).length() > 1e-3, "duplicate pill vertex at {i}");
        }
    }

    #[test]
    fn rounded_aa_fill_and_stroke_have_feathered_edges_and_valid_indices() {
        let r = Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(96.0, 44.0));
        let fill = fill_rounded_aa_mesh(
            r,
            22.0,
            1.0,
            None,
            egui::TextureId::default(),
            &|_| Color32::WHITE,
            false,
        );
        assert!(fill.is_valid());
        assert!(fill.vertices.iter().any(|v| v.color == Color32::TRANSPARENT));
        assert!(fill.vertices.iter().any(|v| v.color == Color32::WHITE));

        let stroke = stroke_rounded_aa_mesh(r, Some(22.0), 2.0, 1.0, &|_| Color32::WHITE);
        assert!(stroke.is_valid());
        let max_bound = r.expand(3.0);
        // No miter spikes: every vertex stays tightly within rect + thickness + feather.
        assert!(stroke.vertices.iter().all(|v| max_bound.contains(v.pos)));

        // Textured rounded quad clamps UVs to the requested sub-rect.
        let uv = Rect::from_min_max(Pos2::new(0.25, 0.25), Pos2::new(0.75, 0.75));
        let img = rounded_quad_mesh(r, uv, egui::TextureId::default(), &|_| Color32::WHITE, 12.0, 1.0);
        assert!(img.is_valid());
        assert!(img.vertices.iter().all(|v| {
            v.uv.x >= 0.2499 && v.uv.x <= 0.7501 && v.uv.y >= 0.2499 && v.uv.y <= 0.7501
        }));
    }

    /// A mesh's interpolated vertex alpha at p (the triangle holding it).
    fn mesh_alpha_at(m: &Mesh, p: Pos2) -> Option<f32> {
        mesh_rgba_at(m, p).map(|c| c[3])
    }

    /// A mesh's interpolated (premultiplied) vertex colour at p.
    pub(super) fn mesh_rgba_at(m: &Mesh, p: Pos2) -> Option<[f32; 4]> {
        for t in m.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| m.vertices[t[i] as usize]);
            let d = (b.pos.y - c.pos.y) * (a.pos.x - c.pos.x) + (c.pos.x - b.pos.x) * (a.pos.y - c.pos.y);
            if d.abs() < 1e-9 {
                continue;
            }
            let wa = ((b.pos.y - c.pos.y) * (p.x - c.pos.x) + (c.pos.x - b.pos.x) * (p.y - c.pos.y)) / d;
            let wb = ((c.pos.y - a.pos.y) * (p.x - c.pos.x) + (a.pos.x - c.pos.x) * (p.y - c.pos.y)) / d;
            let wc = 1.0 - wa - wb;
            if wa >= -1e-4 && wb >= -1e-4 && wc >= -1e-4 {
                let ch = |i: usize| {
                    let v = |x: Vertex| x.color.to_array()[i] as f32;
                    wa * v(a) + wb * v(b) + wc * v(c)
                };
                return Some([ch(0), ch(1), ch(2), ch(3)]);
            }
        }
        None
    }

    /// A Border UIStroke's band: outside, centred on or inside the edge
    /// (BorderStrokePosition), moved by BorderOffset, its sharp outer
    /// corners by LineJoinMode, concentric around a UICorner, and a band
    /// wider than the box fills it.
    #[test]
    fn border_stroke_band_by_position_offset_join_and_corner() {
        let r = Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(100.0, 50.0));
        let band = |th: f32, shift: f32, join: StrokeJoin, corner: f32, outside: bool| {
            let (inner, outer) = stroke_band(r, corner, th, shift, join, outside);
            let m = stroke_band_mesh(inner, outer, 1.0, true, Color32::WHITE);
            assert!(m.is_valid());
            m
        };
        let on = |m: &Mesh, x: f32, y: f32| mesh_alpha_at(m, Pos2::new(x, y)).is_some_and(|a| a > 250.0);
        let off = |m: &Mesh, x: f32, y: f32| mesh_alpha_at(m, Pos2::new(x, y)).is_none_or(|a| a < 5.0);
        use StrokeJoin::*;

        // Outer, 10 px: wholly outside the box; Round (the default) rounds
        // the outer corner about the box's corner, Bevel cuts it, Miter keeps it.
        let round = band(10.0, 5.0, Round, 0.0, true);
        assert!(on(&round, 60.0, 12.0) && on(&round, 60.0, 78.0) && on(&round, 4.0, 45.0));
        assert!(off(&round, 60.0, 22.0) && off(&round, 60.0, 8.0));
        assert!(on(&round, 3.5, 13.5), "9.2 px from the corner: inside the arc");
        assert!(off(&round, 1.0, 11.0), "12.7 px from the corner: outside the arc");
        let miter = band(10.0, 5.0, Miter, 0.0, true);
        assert!(on(&miter, 1.0, 11.0));
        let bevel = band(10.0, 5.0, Bevel, 0.0, true);
        assert!(on(&bevel, 6.0, 17.0) && off(&bevel, 2.0, 13.0), "cut along |dx| + |dy| = 10");

        // Center: half outside, half inside; the outer corner rounds by 5.
        let center = band(10.0, 0.0, Round, 0.0, true);
        assert!(on(&center, 60.0, 16.0) && on(&center, 60.0, 24.0));
        assert!(off(&center, 60.0, 13.5) && off(&center, 60.0, 26.5));
        assert!(on(&center, 12.0, 22.0), "the inner corner stays sharp");

        // Inner: wholly inside; the box's own corner stays sharp.
        let inner = band(10.0, -5.0, Round, 0.0, false);
        assert!(on(&inner, 60.0, 25.0) && on(&inner, 11.0, 21.0));
        assert!(off(&inner, 60.0, 18.0) && off(&inner, 60.0, 31.5));

        // BorderOffset 8 on a 3 px Outer stroke: a gap, then the band.
        let offset = band(3.0, 1.5 + 8.0, Round, 0.0, true);
        assert!(off(&offset, 60.0, 14.0) && on(&offset, 60.0, 10.5));

        // UICorner 8, Outer 4: rings 8..12 about the corner's centre (18, 28).
        let at = |d: f32| (18.0 - d * std::f32::consts::FRAC_1_SQRT_2, 28.0 - d * std::f32::consts::FRAC_1_SQRT_2);
        let rounded = band(4.0, 2.0, Round, 8.0, true);
        let (x, y) = at(10.0);
        assert!(on(&rounded, x, y));
        let (x, y) = at(6.5);
        assert!(off(&rounded, x, y));
        let (x, y) = at(13.5);
        assert!(off(&rounded, x, y));
        for join in [Bevel, Miter] {
            band(4.0, 2.0, join, 8.0, true);
        }

        // Inner 10 under a UICorner of 20: rings 10..20 about (30, 40).
        let inside = band(10.0, -5.0, Round, 20.0, false);
        let at = |d: f32| (30.0 - d * std::f32::consts::FRAC_1_SQRT_2, 40.0 - d * std::f32::consts::FRAC_1_SQRT_2);
        let (x, y) = at(15.0);
        assert!(on(&inside, x, y));
        let (x, y) = at(21.5);
        assert!(off(&inside, x, y));
        let (x, y) = at(8.5);
        assert!(off(&inside, x, y));

        // Inner 30 on a box 50 tall: no hole left.
        let full = band(30.0, -15.0, Round, 0.0, false);
        assert!(on(&full, 60.0, 45.0) && on(&full, 20.0, 30.0));
    }

    /// A UIGradient cut (a 0.001-wide transparency step moved by Offset,
    /// as health bars use) stays a hard edge at the cut, with or without a
    /// UICorner, instead of fading across the triangles around it.
    #[test]
    fn gradient_cut_stays_hard() {
        use rbx_dom_weak::{types::{NumberSequence, NumberSequenceKeypoint, Vector2}, InstanceBuilder};
        let mut doc = Document::new_place();
        let root = doc.dom.root_ref();
        let kp = |t: f32, v: f32| NumberSequenceKeypoint::new(t, v, 0.0);
        let g = doc.dom.insert(root, InstanceBuilder::new("UIGradient")
            .with_property("Transparency", NumberSequence {
                keypoints: vec![kp(0.0, 0.0), kp(0.5, 0.0), kp(0.501, 1.0), kp(1.0, 1.0)],
            })
            // Cut at 60% of the bar: Offset = fraction - 0.5.
            .with_property("Offset", Vector2::new(0.1, 0.0)));
        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), egui::vec2(200.0, 17.0));
        let gr = Grad::new(&doc, g, rect);
        let paint = |(_, t): GradSample| rgba([1.0, 0.0, 0.0], 1.0 - t);
        let white = |_: Pos2| Color32::WHITE;
        let uv = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
        for (name, shape) in [
            ("square", quad_mesh(rect, uv, egui::TextureId::default(), &white, 1)),
            ("rounded", fill_rounded_aa_mesh(rect, 6.0, 1.0, None, egui::TextureId::default(), &white, true)),
        ] {
            let m = gr.mesh(shape, &paint);
            for y in [3.0, 8.5, 14.0] {
                // The cut is at x = 120 (0.2 px wide); 1 px either side is
                // fully drawn / fully cut.
                let left = mesh_alpha_at(&m, Pos2::new(119.0, y)).unwrap();
                let right = mesh_alpha_at(&m, Pos2::new(121.0, y)).unwrap();
                assert!(left > 254.0, "{name}: {left} just left of the cut at y {y}");
                assert!(right < 1.0, "{name}: {right} just right of the cut at y {y}");
                let mid = mesh_alpha_at(&m, Pos2::new(60.0, y)).unwrap();
                assert!(mid > 254.0, "{name}: {mid} inside the fill at y {y}");
            }
        }
    }

    /// A gradient that fades colour and transparency together (white to
    /// black while fading out) is cut finer than its keypoints: its
    /// premultiplied colour is their product, which isn't linear between
    /// two vertices, so halfway it is a half-transparent grey, not white.
    #[test]
    fn gradient_colour_and_transparency_fade_together() {
        use rbx_dom_weak::{
            types::{Color3, ColorSequence, ColorSequenceKeypoint, NumberSequence, NumberSequenceKeypoint},
            InstanceBuilder,
        };
        let mut doc = Document::new_place();
        let root = doc.dom.root_ref();
        let g = doc.dom.insert(root, InstanceBuilder::new("UIGradient")
            .with_property("Color", ColorSequence {
                keypoints: vec![
                    ColorSequenceKeypoint::new(0.0, Color3::new(1.0, 1.0, 1.0)),
                    ColorSequenceKeypoint::new(1.0, Color3::new(0.0, 0.0, 0.0)),
                ],
            })
            .with_property("Transparency", NumberSequence {
                keypoints: vec![NumberSequenceKeypoint::new(0.0, 0.0, 0.0), NumberSequenceKeypoint::new(1.0, 1.0, 0.0)],
            }));
        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), egui::vec2(200.0, 20.0));
        let gr = Grad::new(&doc, g, rect);
        let paint = |(c, t): GradSample| rgba(c, 1.0 - t);
        let col = |p: Pos2| paint(gr.at(p));
        let white = |_: Pos2| Color32::WHITE;
        let uv = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
        let m = gr.mesh(quad_mesh(rect, uv, egui::TextureId::default(), &white, 1), &paint);
        for x in [25.0, 50.0, 100.0, 150.0] {
            let p = Pos2::new(x, 10.0);
            let want = col(p);
            let got = mesh_rgba_at(&m, p).unwrap();
            for (i, w) in want.to_array().iter().enumerate() {
                assert!((got[i] - *w as f32).abs() <= 2.0, "at x {x}: {got:?}, want {want:?}");
            }
        }
    }

    /// Cut gradient meshes match the gradient everywhere inside the shape,
    /// for rotated gradients, Offset, many colour keypoints and a
    /// transparency sequence of its own, square or rounded.
    #[test]
    fn gradient_mesh_matches_gradient() {
        use rbx_dom_weak::{
            types::{Color3, ColorSequence, ColorSequenceKeypoint, NumberSequence, NumberSequenceKeypoint, Vector2},
            InstanceBuilder,
        };
        let colours: Vec<_> = (0..=12)
            .map(|i| {
                let f = i as f32 / 12.0;
                ColorSequenceKeypoint::new(f, Color3::new((f * 7.0).sin().abs(), 1.0 - f, (i % 2) as f32))
            })
            .collect();
        let tr = NumberSequence {
            keypoints: vec![
                NumberSequenceKeypoint::new(0.0, 0.0, 0.0),
                NumberSequenceKeypoint::new(0.3, 0.6, 0.0),
                NumberSequenceKeypoint::new(1.0, 0.2, 0.0),
            ],
        };
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(160.0, 48.0));
        let white = |_: Pos2| Color32::WHITE;
        let uv = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
        for rot in [0.0f32, 45.0, 90.0, 200.0] {
            let mut doc = Document::new_place();
            let root = doc.dom.root_ref();
            let g = doc.dom.insert(root, InstanceBuilder::new("UIGradient")
                .with_property("Color", ColorSequence { keypoints: colours.clone() })
                .with_property("Transparency", tr.clone())
                .with_property("Rotation", rot)
                .with_property("Offset", Vector2::new(0.15, -0.1)));
            let gr = Grad::new(&doc, g, rect);
            let paint = |(c, t): GradSample| rgba(c, 1.0 - t);
            let col = |p: Pos2| paint(gr.at(p));
            for (name, shape) in [
                ("square", quad_mesh(rect, uv, egui::TextureId::default(), &white, 1)),
                ("rounded", fill_rounded_aa_mesh(rect, 8.0, 1.0, None, egui::TextureId::default(), &white, true)),
            ] {
                let m = gr.mesh(shape, &paint);
                for i in 0..20 {
                    for j in 0..6 {
                        let p = Pos2::new(rect.left() + 12.0 + i as f32 * 7.0, rect.top() + 6.0 + j as f32 * 7.0);
                        let want = col(p).to_array();
                        let got = mesh_rgba_at(&m, p).unwrap();
                        for k in 0..4 {
                            assert!(
                                (got[k] - want[k] as f32).abs() <= 3.0,
                                "{name} rot {rot} at {p:?}: {got:?}, want {want:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Colours mix in linear light, as Roblox's release notes for the
    /// gradient upgrade say ("Gradients now interpolate colors in linear
    /// space instead of sRGB space", DevForum "[Full Release] Upgraded UI
    /// Gradients"). The want values are measured from that post's Linear /
    /// Radial / Conical picture (upload e08d7b522d6508e138a97665b75ae526956bd157,
    /// 1662 x 1116): its Linear 1x square, blue (84, 130, 255) to red
    /// (255, 4, 1) across x 277.5..477.5, read along y = 280. Mixing in sRGB
    /// is 14 to 62 steps off at these points.
    #[test]
    fn gradient_mixes_colours_in_linear_space() {
        use rbx_dom_weak::{
            types::{Color3, ColorSequence, ColorSequenceKeypoint},
            InstanceBuilder,
        };
        let c = |r: u8, g: u8, b: u8| Color3::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
        let mut doc = Document::new_place();
        let root = doc.dom.root_ref();
        let g = doc.dom.insert(root, InstanceBuilder::new("UIGradient").with_property("Color", ColorSequence {
            keypoints: vec![ColorSequenceKeypoint::new(0.0, c(84, 130, 255)), ColorSequenceKeypoint::new(1.0, c(255, 4, 1))],
        }));
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 200.0));
        let gr = Grad::new(&doc, g, rect);
        let paint = |(c, t): GradSample| rgba(c, 1.0 - t);
        let white = |_: Pos2| Color32::WHITE;
        let uv = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
        let m = gr.mesh(quad_mesh(rect, uv, egui::TextureId::default(), &white, 1), &paint);
        let measured = [
            (0.10, [115.0, 123.0, 243.0]),
            (0.25, [148.0, 112.0, 220.0]),
            (0.50, [192.0, 91.0, 180.0]),
            (0.75, [227.0, 64.0, 126.0]),
            (0.90, [244.0, 42.0, 81.0]),
        ];
        for (t, want) in measured {
            let got = mesh_rgba_at(&m, Pos2::new(200.0 * t, 100.0)).unwrap();
            for k in 0..3 {
                assert!((got[k] - want[k]).abs() <= 12.0, "at t {t}: {got:?}, the post's picture {want:?}");
            }
        }
    }

    /// A UIGradient from black to red (so its red channel, decoded to
    /// linear light, is `t`) with `props` set.
    fn ramp_gradient(props: &[(&str, Variant)]) -> (Document, Ref) {
        use rbx_dom_weak::{
            types::{Color3, ColorSequence, ColorSequenceKeypoint},
            InstanceBuilder,
        };
        let mut doc = Document::new_place();
        let root = doc.dom.root_ref();
        let mut b = InstanceBuilder::new("UIGradient").with_property("Color", ColorSequence {
            keypoints: vec![
                ColorSequenceKeypoint::new(0.0, Color3::new(0.0, 0.0, 0.0)),
                ColorSequenceKeypoint::new(1.0, Color3::new(1.0, 0.0, 0.0)),
            ],
        });
        for (name, v) in props {
            b = b.with_property(*name, v.clone());
        }
        let g = doc.dom.insert(root, b);
        (doc, g)
    }

    /// Where each GradientType puts the gradient over a 200 x 100 box, with
    /// Rotation, Offset, Scale and each TileMode, and the colour table text
    /// uses agreeing. The expected values follow create.roblox.com's
    /// GradientType, GradientTileMode and UIGradient (Rotation, Offset,
    /// Scale) reference pages; the ones marked "estimate" are our reading
    /// where those pages say nothing.
    #[test]
    fn gradient_types_place_t_like_roblox() {
        use rbx_dom_weak::types::{Enum, Vector2};
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        let kind = |k: u32| ("Type", Variant::Enum(Enum::from_u32(k)));
        let tile = |k: u32| ("TileMode", Variant::Enum(Enum::from_u32(k)));
        let scale = |s: f32| ("Scale", Variant::Float32(s));
        let rot = |r: f32| ("Rotation", Variant::Float32(r));
        let on_circle = |deg: f32, r: f32| {
            let a = deg.to_radians();
            (100.0 + r * a.cos(), 50.0 + r * a.sin())
        };
        let check = |props: &[(&str, Variant)], pts: &[((f32, f32), f32)]| {
            let (doc, g) = ramp_gradient(props);
            let gr = Grad::new(&doc, g, rect);
            let lut = GradLut::new(&doc, g, rect);
            for &((x, y), want) in pts {
                let p = Pos2::new(x, y);
                let got = srgb_to_linear(gr.at(p).0[0]);
                assert!((got - want).abs() < 2e-3, "{props:?} at {p:?}: t {got}, want {want}");
                let from_lut = lut.tint(p, Color32::WHITE).r() as f32 / 255.0;
                let want_red = linear_to_srgb(want);
                assert!((from_lut - want_red).abs() < 3.0 / 255.0, "{props:?} at {p:?}: table {from_lut}, want {want_red}");
            }
        };
        // Radial: (w + h) / 4 = 75 px from the centre, Rotation ignored,
        // Offset moves the centre.
        let radial = [((100.0, 50.0), 0.0), ((137.5, 50.0), 0.5), ((100.0, 87.5), 0.5), ((175.0, 50.0), 1.0), ((195.0, 90.0), 1.0)];
        check(&[kind(1)], &radial);
        check(&[kind(1), rot(70.0)], &radial);
        check(&[kind(1), ("Offset", Variant::Vector2(Vector2::new(0.1, 0.0)))], &[((120.0, 50.0), 0.0), ((157.5, 50.0), 0.5)]);
        // Elliptical: radii w / 2 and h / 2, turned by Rotation.
        check(&[kind(3)], &[((150.0, 50.0), 0.5), ((100.0, 75.0), 0.5), ((200.0, 50.0), 1.0), ((100.0, 100.0), 1.0)]);
        check(&[kind(3), rot(90.0)], &[((100.0, 75.0), 0.25), ((150.0, 50.0), 1.0)]);
        // Conical: clockwise from Rotation, a full turn (0 points right as
        // UIGradient.Rotation runs "from left to right"; the angle measured
        // in pixels is an estimate).
        check(
            &[kind(2)],
            &[((150.0, 50.01), 0.0), ((100.0, 90.0), 0.25), ((50.0, 50.0), 0.5), ((100.0, 10.0), 0.75), ((150.0, 49.99), 1.0)],
        );
        check(&[kind(2), rot(90.0)], &[((99.99, 90.0), 0.0), ((50.0, 50.0), 0.25), ((100.0, 10.0), 0.5), ((150.0, 50.0), 0.75)]);
        // Scale: Linear's span (about its centre: an estimate), the radius,
        // the radii and the sweep.
        check(&[scale(0.5)], &[((50.0, 50.0), 0.0), ((75.0, 50.0), 0.25), ((150.0, 50.0), 1.0), ((25.0, 50.0), 0.0)]);
        check(&[kind(1), scale(2.0)], &[((175.0, 50.0), 0.5)]);
        check(&[kind(3), scale(0.5)], &[((125.0, 50.0), 0.5), ((100.0, 62.5), 0.5)]);
        check(&[kind(2), scale(0.5)], &[((100.0, 90.0), 0.5), ((100.0, 10.0), 1.0)]);
        check(&[kind(2), scale(4.0)], &[((50.0, 50.0), 0.5)]);
        check(&[scale(0.0)], &[((100.2, 50.0), 1.0), ((99.8, 50.0), 0.0)]);
        // TileMode past the sequence's ends.
        check(&[scale(0.5), tile(1)], &[((25.0, 50.0), 0.75), ((175.0, 50.0), 0.25), ((100.0, 50.0), 0.5)]);
        check(&[scale(0.5), tile(2)], &[((25.0, 50.0), 0.25), ((175.0, 50.0), 0.75), ((160.0, 50.0), 0.9)]);
        check(&[kind(1), scale(0.5), tile(1)], &[((146.875, 50.0), 0.25)]);
        check(&[kind(1), scale(0.5), tile(2)], &[((146.875, 50.0), 0.75)]);
        check(&[kind(2), scale(0.25), tile(1)], &[(on_circle(112.5, 40.0), 0.25)]);
        check(&[kind(2), scale(0.25), tile(2)], &[(on_circle(112.5, 40.0), 0.75)]);
    }

    /// Cut and refined gradient meshes match every GradientType and
    /// TileMode inside the shape, to within a third of a pixel, square or
    /// rounded.
    #[test]
    fn gradient_type_meshes_match_the_gradient() {
        use rbx_dom_weak::types::{Color3, ColorSequence, ColorSequenceKeypoint, Enum, NumberSequence, NumberSequenceKeypoint, Vector2};
        let colours: Vec<_> = (0..=6)
            .map(|i| {
                let f = i as f32 / 6.0;
                ColorSequenceKeypoint::new(f, Color3::new((f * 7.0).sin().abs(), 1.0 - f, (i % 2) as f32))
            })
            .collect();
        let tr = NumberSequence {
            keypoints: vec![
                NumberSequenceKeypoint::new(0.0, 0.0, 0.0),
                NumberSequenceKeypoint::new(0.3, 0.6, 0.0),
                NumberSequenceKeypoint::new(1.0, 0.2, 0.0),
            ],
        };
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), egui::vec2(160.0, 48.0));
        let white = |_: Pos2| Color32::WHITE;
        let uv = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
        let near: Vec<egui::Vec2> = (0..8).map(|i| egui::Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * 0.33).collect();
        for kind in [0u32, 1, 2, 3] {
            for tile in [0u32, 1, 2] {
                for scale in [1.0f32, 0.4] {
                    let (doc, g) = ramp_gradient(&[
                        ("Type", Variant::Enum(Enum::from_u32(kind))),
                        ("TileMode", Variant::Enum(Enum::from_u32(tile))),
                        ("Scale", Variant::Float32(scale)),
                        ("Rotation", Variant::Float32(30.0)),
                        ("Offset", Variant::Vector2(Vector2::new(0.1, -0.05))),
                        ("Color", Variant::ColorSequence(ColorSequence { keypoints: colours.clone() })),
                        ("Transparency", Variant::NumberSequence(tr.clone())),
                    ]);
                    let gr = Grad::new(&doc, g, rect);
                    let paint = |(c, t): GradSample| rgba(c, 1.0 - t);
                    let center = rect.center() + egui::vec2(0.1 * 160.0, -0.05 * 48.0);
                    for (name, shape) in [
                        ("square", quad_mesh(rect, uv, egui::TextureId::default(), &white, 1)),
                        ("rounded", fill_rounded_aa_mesh(rect, 8.0, 1.0, None, egui::TextureId::default(), &white, true)),
                    ] {
                        let m = gr.mesh(shape, &paint);
                        for i in 0..20 {
                            for j in 0..6 {
                                let p = Pos2::new(rect.left() + 12.0 + i as f32 * 7.0, rect.top() + 6.0 + j as f32 * 7.0);
                                if kind == 2 && (p - center).length() < 2.0 {
                                    continue;
                                }
                                let got = mesh_rgba_at(&m, p).unwrap();
                                // The gradient a third of a pixel either way.
                                let u = gr.u(p);
                                let du = near.iter().map(|&dp| (gr.u(p + dp) - u).abs()).fold(0.0, f32::max);
                                let err = (0..=64)
                                    .map(|s| {
                                        let want = paint(gr.at_u(u - du + 2.0 * du * s as f32 / 64.0)).to_array();
                                        (0..4).map(|k| (got[k] - want[k] as f32).abs()).fold(0.0, f32::max)
                                    })
                                    .fold(f32::INFINITY, f32::min);
                                assert!(
                                    err <= 3.0,
                                    "{name} type {kind} tile {tile} scale {scale} at {p:?} (u {}): {got:?}, want {:?}",
                                    gr.u(p),
                                    paint(gr.at(p)).to_array()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// Text under a Radial gradient: glyph triangles are cut and refined
    /// so the colour follows the circle, and colour glyphs are left alone.
    #[test]
    fn radial_gradient_over_text_follows_the_circle() {
        use rbx_dom_weak::types::Enum;
        let ctx = egui::Context::default();
        let mut galley = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let job = egui::text::LayoutJob::simple_singleline(
                "MMMMMMMMMMMM".into(),
                egui::FontId::new(40.0, FontFamily::Proportional),
                Color32::WHITE,
            );
            galley = Some(ui.ctx().fonts_mut(|f| f.layout_job(job)));
        });
        out.textures_delta.clear();
        let galley = galley.unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, galley.size());
        let (doc, g) = ramp_gradient(&[("Type", Variant::Enum(Enum::from_u32(1)))]);
        let gr = Grad::new(&doc, g, rect);
        let colored = recolor_galley_grad(&galley, Pos2::ZERO, &gr, None);
        let verts = |g: &egui::Galley| g.rows.iter().map(|r| r.row.visuals.mesh.vertices.len()).sum::<usize>();
        assert!(verts(&colored) > verts(&galley), "glyphs were cut");
        let mut checked = 0;
        for pr in &colored.rows {
            for v in &pr.row.visuals.mesh.vertices {
                let p = v.pos + pr.pos.to_vec2();
                if v.color.a() == 255 {
                    // Cut vertices sit within the refinement's quarter pixel
                    // of their circle: near the black middle, where the sRGB
                    // curve is steep, that is more than two 8-bit steps.
                    let out = p - rect.center();
                    let near = |by: f32| gr.at(rect.center() + out * (1.0 + by / out.length()).max(0.0)).0[0] * 255.0;
                    let (least, most, got) = (near(-0.25) - 1.0, near(0.25) + 1.0, v.color.r() as f32);
                    assert!((least..=most).contains(&got), "at {p:?}: {got} not in {least}..{most}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 100, "{checked}");
    }

    #[test]
    fn point_in_zero_size_quad() {
        // A zero-size object (all four corners at one point) is hit nowhere.
        let p = Pos2::new(12.0, 147.3);
        assert!(!point_in_quad(&[p; 4], Pos2::new(480.0, 300.0)));
        assert!(!point_in_quad(&[p; 4], p));

        // A single collapsed dimension is also noninteractive, even on the
        // resulting line or its endpoints. Include rotated and reversed quads.
        for end in [
            Pos2::new(10.0, 0.0),
            Pos2::new(0.0, 10.0),
            Pos2::new(10.0, 10.0),
        ] {
            for q in [
                [Pos2::ZERO, end, end, Pos2::ZERO],
                [Pos2::ZERO, Pos2::ZERO, end, end],
            ] {
                for p in [
                    Pos2::ZERO,
                    end,
                    Pos2::new(end.x * 0.5, end.y * 0.5),
                    Pos2::new(20.0, 3.0),
                ] {
                    assert!(!point_in_quad(&q, p), "quad {q:?} accepted {p:?}");
                }
            }
        }
    }

    /// A ViewportFrame with no CurrentCamera (on a client its Camera never
    /// replicates) renders from its CameraCFrame and CameraFieldOfView
    /// (radians); a camera, when it has one, wins; neither: the identity
    /// at 70°. Every frame renders.
    #[test]
    fn viewport_frame_without_a_camera_renders_from_its_own_cframe() {
        use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
        use rbx_dom_weak::InstanceBuilder;
        let mut d = Document::new_place();
        let root = d.dom.root_ref();
        let at = |x: f32| CFrame::new(Vector3::new(x, 2.0, 3.0), Matrix3::identity());
        let bare = d.dom.insert(root, InstanceBuilder::new("ViewportFrame"));
        let mirrored = d.dom.insert(
            root,
            InstanceBuilder::new("ViewportFrame")
                .with_property("CameraCFrame", at(-80.0))
                .with_property("CameraFieldOfView", 20f32.to_radians()),
        );
        let cam = d.dom.insert(mirrored, InstanceBuilder::new("Camera").with_property("CFrame", at(5.0)).with_property("FieldOfView", 40f32));
        let req = |d: &Document, r| vf_request_for(d, r, [10, 10]).unwrap();
        let r = req(&d, mirrored);
        assert!((r.cam.pos - Vec3::new(-80.0, 2.0, 3.0)).length() < 1e-5 && (r.fov_y - 20f32.to_radians()).abs() < 1e-6, "{r:?}");
        let r = req(&d, bare);
        assert!(r.cam.pos == Vec3::ZERO && r.cam.rot == glam::Mat3::IDENTITY && (r.fov_y - 70f32.to_radians()).abs() < 1e-6, "{r:?}");
        d.dom.get_by_ref_mut(mirrored).unwrap().properties.insert("CurrentCamera".into(), Variant::Ref(cam));
        let r = req(&d, mirrored);
        assert!((r.cam.pos - Vec3::new(5.0, 2.0, 3.0)).length() < 1e-5 && (r.fov_y - 40f32.to_radians()).abs() < 1e-6, "{r:?}");
    }
}

#[cfg(test)]
mod calibrate {
    /// Prints egui's width for Roblox's measured strings (TextService:GetTextSize
    /// in Studio: "START GAME" Oswald 14 → 46×14, 18 → 58×18, 24 → 78×24, 32 → 104×32).
    #[test]
    fn oswald_width() {
        let path = roblox_editor_core::assets::content_dir().join("fonts/Oswald-Regular.ttf");
        let Ok(bytes) = std::fs::read(&path) else {
            roblox_editor_core::test_files::skip("Roblox Studio's fonts");
            return;
        };
        let ctx = egui::Context::default();
        let mut defs = egui::FontDefinitions::default();
        defs.font_data.insert(
            "oswald".into(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families.insert(
            egui::FontFamily::Name("oswald".into()),
            vec!["oswald".into()],
        );
        ctx.set_fonts(defs);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for s in [14.0f32, 18.0, 24.0, 32.0] {
                let g = ui.ctx().fonts_mut(|f| {
                    f.layout_job(egui::text::LayoutJob::simple_singleline(
                        "START GAME".into(),
                        egui::FontId::new(s, egui::FontFamily::Name("oswald".into())),
                        egui::Color32::WHITE,
                    ))
                });
                println!("CAL oswald {s}: {:.2} x {:.2}", g.size().x, g.size().y);
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn fallback_color_emoji_and_bidi_metrics() {
        let ss_path = roblox_editor_core::assets::content_dir().join("fonts/SourceSansPro-Regular.ttf");
        let Ok(ss_bytes) = std::fs::read(&ss_path) else {
            roblox_editor_core::test_files::skip("Roblox Studio's fonts");
            return;
        };
        let ctx = egui::Context::default();
        let mut defs = egui::FontDefinitions::default();
        defs.font_data.insert(
            "ss".into(),
            std::sync::Arc::new(egui::FontData::from_owned(ss_bytes)),
        );
        let mut fam_list = vec!["ss".to_string()];
        for (i, bytes) in super::fallback_fonts().iter().enumerate() {
            let key = format!("rbx:fallback{i}");
            defs.font_data
                .insert(key.clone(), std::sync::Arc::new(super::fallback_font_data(bytes)));
            fam_list.push(key);
        }
        let fam = egui::FontFamily::Name("ss".into());
        defs.families.insert(fam.clone(), fam_list);
        ctx.set_fonts(defs);

        let mut output = ctx.run_ui(Default::default(), |ui| {
            let line = ui.ctx().fonts_mut(|f| f.row_height(&egui::FontId::new(100.0, fam.clone()))) / 100.0;
            let em = roblox_editor_core::mech::GUI_FONT_EM_PER_TEXT_SIZE / line.max(0.5);
            let font_id = egui::FontId::new(24.0 * em, fam.clone());

            // 1. Color emoji (COLR/CPAL) rasterize as color glyphs and match Studio's exact 21px width at 24px.
            for sample in ["🏆", "🛒", "🎟", "❤️", "👨‍👩‍👧‍👦", "🇺🇸", "1️⃣"] {
                let mut f = egui::TextFormat::simple(font_id.clone(), egui::Color32::from_rgb(255, 70, 70));
                f.studio_text_size = Some(24.0);
                f.line_height = Some(24.0);
                let mut job = egui::text::LayoutJob::default();
                job.append(sample, 0.0, f);
                job.round_output_to_gui = false;
                let g = ui.ctx().fonts_mut(|fo| fo.layout_job(job));
                let w = g.rect.width().ceil();
                assert_eq!(w, 21.0, "{sample:?} width={w} (Studio=21)");
                let row = &g.rows[0].row;
                assert!(
                    !row.visuals.color_glyph_vertex_starts.is_empty(),
                    "{sample:?} should render as a COLR color glyph"
                );
                // Color glyph vertex must be white (un-tinted), not red (255, 70, 70).
                let v0 = row.visuals.mesh.vertices[row.visuals.color_glyph_vertex_starts[0] as usize];
                assert_eq!(v0.color, egui::Color32::WHITE, "{sample:?} color glyph was tinted");
            }

            // 2. Hebrew + Latin RTL paragraph visually reorders "שלום עולם Hello 42" -> "Hello 42" on left.
            let mut f = egui::TextFormat::simple(font_id.clone(), egui::Color32::WHITE);
            f.studio_text_size = Some(24.0);
            f.line_height = Some(24.0);
            let mut job = egui::text::LayoutJob::default();
            job.append("שלום עולם Hello 42", 0.0, f);
            job.round_output_to_gui = false;
            let g = ui.ctx().fonts_mut(|fo| fo.layout_job(job));
            let first_chr = g.rows[0].row.glyphs.first().map(|gl| gl.chr);
            assert_eq!(first_chr, Some('H'), "RTL paragraph should place 'Hello 42' on the left");

            // 3. Roblox game GUI fallback excludes OS system symbol fonts so glyphs
            // absent from Roblox's bundled fonts (e.g. ♛ U+265B, ⌖ U+2316) surface
            // as missing in the viewport instead of silently breaking after publish.
            for non_roblox in ['\u{265B}', '\u{2316}'] {
                assert!(
                    !ui.ctx().fonts_mut(|fo| fo.has_glyph(&font_id, non_roblox)),
                    "Roblox GUI fallback must not include OS-only symbol U+{:04X}",
                    non_roblox as u32
                );
            }
            for roblox_bundled in ['\u{25B6}', '\u{2699}', '\u{2714}', '\u{1F3AE}'] {
                assert!(
                    ui.ctx().fonts_mut(|fo| fo.has_glyph(&font_id, roblox_bundled)),
                    "Roblox GUI fallback must preserve bundled glyph U+{:04X}",
                    roblox_bundled as u32
                );
            }
        });
        output.textures_delta.clear();
    }
}

/// Faces the GUI walk has drawn text with (font -> egui family, em per
/// TextSize), and its egui context: what `text_bounds_now` measures with.
pub type FaceKey = (String, u32, bool);
static TEXT_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
static TEXT_FACES: std::sync::Mutex<Option<HashMap<FaceKey, (FontFamily, f32)>>> = std::sync::Mutex::new(None);
/// OpenType GSUB Type-4 ligatures (e.g. BuilderIcons `"tilt"` -> U+F200) per egui font family name.
static FONT_LIGATURES: std::sync::Mutex<Option<HashMap<String, HashMap<String, char>>>> = std::sync::Mutex::new(None);

pub(crate) fn parse_ttf_ligatures(data: &[u8]) -> Option<HashMap<String, char>> {
    // One step for each character, table entry and glyph read. A real font has
    // bytes of its own for each, but the 65,536 characters it may name in
    // ranges. Tables that lie over each other, in a damaged file, have no end.
    let mut steps = data.len() + 0x1_0000;
    let mut step = || -> Option<()> {
        steps = steps.checked_sub(1)?;
        Some(())
    };
    let u16be = |off: usize| -> Option<u16> { Some(u16::from_be_bytes([*data.get(off)?, *data.get(off + 1)?])) };
    let i16be = |off: usize| -> Option<i16> { Some(i16::from_be_bytes([*data.get(off)?, *data.get(off + 1)?])) };
    let u32be = |off: usize| -> Option<u32> {
        Some(u32::from_be_bytes([*data.get(off)?, *data.get(off + 1)?, *data.get(off + 2)?, *data.get(off + 3)?]))
    };
    let num_tables = u16be(4)? as usize;
    let mut cmap_off = None;
    let mut gsub_off = None;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag = data.get(rec..rec + 4)?;
        let off = u32be(rec + 8)? as usize;
        if tag == b"cmap" { cmap_off = Some(off); }
        else if tag == b"GSUB" { gsub_off = Some(off); }
    }
    let (c_off, g_off) = (cmap_off?, gsub_off?);
    // Parse cmap format 4 to build glyph_id -> char
    let n_sub = u16be(c_off + 2)? as usize;
    let mut g2c: HashMap<u16, char> = HashMap::new();
    for i in 0..n_sub {
        let sub_off = u32be(c_off + 4 + i * 8 + 4)? as usize;
        let so = c_off + sub_off;
        step()?;
        if u16be(so)? != 4 { continue; }
        let seg_count = (u16be(so + 6)? / 2) as usize;
        let end_base = so + 14;
        let start_base = end_base + seg_count * 2 + 2;
        let delta_base = start_base + seg_count * 2;
        let ro_base = delta_base + seg_count * 2;
        for s in 0..seg_count {
            let ec = u16be(end_base + s * 2)?;
            if ec == 0xFFFF { continue; }
            let sc = u16be(start_base + s * 2)?;
            let dl = i16be(delta_base + s * 2)? as i32;
            let ro = u16be(ro_base + s * 2)? as usize;
            for cp in sc..=ec {
                step()?;
                let gid = if ro == 0 {
                    ((cp as i32 + dl) & 0xFFFF) as u16
                } else {
                    let ptr = ro_base + s * 2 + ro + (cp - sc) as usize * 2;
                    let raw = u16be(ptr)?;
                    if raw == 0 { 0 } else { ((raw as i32 + dl) & 0xFFFF) as u16 }
                };
                if gid != 0 {
                    if let Some(ch) = char::from_u32(cp as u32) {
                        g2c.entry(gid).or_insert(ch);
                    }
                }
            }
        }
    }
    // Parse GSUB LookupList -> Type 4 (LigatureSubst)
    let ll_off = g_off + u16be(g_off + 8)? as usize;
    let n_lookups = u16be(ll_off)? as usize;
    let mut ligs: HashMap<String, char> = HashMap::new();
    for i in 0..n_lookups {
        let lo = ll_off + u16be(ll_off + 2 + i * 2)? as usize;
        let ltype = u16be(lo)?;
        if ltype != 4 { continue; }
        let n_st = u16be(lo + 4)? as usize;
        for j in 0..n_st {
            step()?;
            let so = lo + u16be(lo + 6 + j * 2)? as usize;
            let cov_off = so + u16be(so + 2)? as usize;
            let cov_fmt = u16be(cov_off)?;
            let mut cov = Vec::new();
            if cov_fmt == 1 {
                let n = u16be(cov_off + 2)? as usize;
                for k in 0..n { cov.push(u16be(cov_off + 4 + k * 2)?); }
            } else if cov_fmt == 2 {
                let n = u16be(cov_off + 2)? as usize;
                for k in 0..n {
                    let a = u16be(cov_off + 4 + k * 6)?;
                    let b = u16be(cov_off + 6 + k * 6)?;
                    for g in a..=b {
                        step()?;
                        cov.push(g);
                    }
                }
            }
            let n_ls = u16be(so + 4)? as usize;
            for (ci, &first_gid) in cov.iter().take(n_ls).enumerate() {
                let lso = so + u16be(so + 6 + ci * 2)? as usize;
                let n_l = u16be(lso)? as usize;
                step()?;
                for li in 0..n_l {
                    step()?;
                    let ligo = lso + u16be(lso + 2 + li * 2)? as usize;
                    let lig_gid = u16be(ligo)?;
                    let cc = u16be(ligo + 2)? as usize;
                    let Some(&lig_ch) = g2c.get(&lig_gid) else { continue };
                    let mut seq = String::with_capacity(cc);
                    let mut ok = true;
                    if let Some(&ch0) = g2c.get(&first_gid) {
                        seq.push(ch0);
                    } else {
                        ok = false;
                    }
                    for ci2 in 0..cc.saturating_sub(1) {
                        step()?;
                        let g = u16be(ligo + 4 + ci2 * 2)?;
                        if let Some(&ch) = g2c.get(&g) { seq.push(ch); } else { ok = false; break; }
                    }
                    if ok && !seq.is_empty() {
                        ligs.insert(seq, lig_ch);
                    }
                }
            }
        }
    }
    (!ligs.is_empty()).then_some(ligs)
}

fn register_font_ligatures(family_name: &str, ligs: crate::font_check::Ligatures) {
    if ligs.is_empty() {
        return;
    }
    let mut guard = FONT_LIGATURES.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(HashMap::new).insert(family_name.to_string(), ligs);
}

/// Font bytes of the faces `Gui::family` added, by family name, for their
/// ellipsis' hinted advance (`hinted_ellipsis_px`).
static FACE_BYTES: std::sync::Mutex<Option<HashMap<String, Arc<Vec<u8>>>>> = std::sync::Mutex::new(None);
/// Whether each registered font family is already a real italic/oblique face
/// (detected from the family JSON `style == "italic"` and the font's OS/2,
/// head, and post tables) so numeric cloud asset IDs like
/// `rbx:rbxassetid://11598119154` are never double-italicized with synthetic
/// oblique shear.
static FACE_IS_ITALIC: std::sync::Mutex<Option<HashMap<String, bool>>> = std::sync::Mutex::new(None);
/// `hinted_ellipsis_px` by family name and whole device px text size.
static HINTED_ELLIPSIS: std::sync::Mutex<Option<HashMap<(String, i64), Option<f32>>>> = std::sync::Mutex::new(None);

pub(crate) fn note_face_italic(family_name: &str, is_italic: bool) {
    let mut guard = FACE_IS_ITALIC.lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .get_or_insert_with(HashMap::new)
        .entry(family_name.to_string())
        .or_insert(false);
    *entry |= is_italic;
}

fn ttf_is_italic(bytes: &[u8]) -> bool {
    use skrifa::raw::TableProvider;
    let Ok(font) = skrifa::FontRef::new(bytes) else {
        return false;
    };
    let os2_italic = font
        .os2()
        .ok()
        .is_some_and(|o| (o.fs_selection().bits() & (0x0001 | 0x0200)) != 0);
    let head_italic = font
        .head()
        .ok()
        .is_some_and(|h| (h.mac_style().bits() & 0x0002) != 0);
    let post_italic = font
        .post()
        .ok()
        .is_some_and(|p| p.italic_angle().to_f32().abs() > 0.5);
    os2_italic || head_italic || post_italic
}

pub(crate) fn face_is_italic(family: &FontFamily) -> bool {
    let FontFamily::Name(name) = family else {
        return false;
    };
    if let Some(&known) = FACE_IS_ITALIC
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(name.as_ref()))
    {
        return known;
    }
    name.contains("Italic") || name.contains("Oblique")
}

fn register_face_bytes(family_name: &str, bytes: &Arc<Vec<u8>>) {
    note_face_italic(family_name, ttf_is_italic(bytes));
    let mut guard = FACE_BYTES.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(HashMap::new).insert(family_name.to_string(), bytes.clone());
}

/// How many whole device px TextTruncate's ellipsis advances by in `family`
/// at text size `ts` (logical px). Roblox draws whole-pixel text, and the
/// ellipsis advances by FreeType's hinted advance rather than its rounded
/// one (RUR native/src/engine/text/layout.rs `TextEngine::ellipsis`:
/// SourceSansPro at 30 px is 24 px where the advance rounds to 23; with it,
/// truncated = the kept word's TextBounds + this advance in 159 of 159
/// samples of data/studio/whole/ellipsis-1x.json). None for a face this has
/// no bytes of or without U+2026: the caller's rounded advance then.
pub(crate) fn hinted_ellipsis_px(family: &FontFamily, ts: f32, ppp: f32) -> Option<f32> {
    let FontFamily::Name(name) = family else { return None };
    // (the whole px size epaint lays Studio text out at, `studio_pixel_size`)
    let px = ((ts * ppp + 1e-3).floor() as i64).max(1);
    let key = (name.to_string(), px);
    if let Some(found) = HINTED_ELLIPSIS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&key)) {
        return *found;
    }
    let bytes = FACE_BYTES.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(name.as_ref())?.clone();
    let advance = hinted_ellipsis(&bytes, px);
    HINTED_ELLIPSIS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key, advance);
    advance
}

/// The hinted advance of a font's U+2026 at whole px size `px`, loaded as a
/// Roblox client loads glyphs (RUR native/src/glyphs/r_interface_glyph.c): a
/// size of px + 1 over the hhea line height (ascender − descender + line
/// gap), FreeType's default hinting (the font's own TrueType bytecode), and
/// the auto-hinter for TrueType outlines without bytecode (no fpgm, or
/// maxSizeOfInstructions 0).
fn hinted_ellipsis(bytes: &[u8], px: i64) -> Option<f32> {
    use skrifa::outline::pen::NullPen;
    use skrifa::outline::{DrawSettings, Engine, HintingInstance, HintingOptions, SmoothMode, Target};
    use skrifa::raw::{types::Tag, TableProvider};
    use skrifa::{instance::LocationRef, instance::Size, FontRef, MetadataProvider};
    let font = FontRef::new(bytes).ok()?;
    let glyph = font.charmap().map(0x2026u32)?;
    let hhea = font.hhea().ok()?;
    let height = f64::from(hhea.ascender().to_i16()) - f64::from(hhea.descender().to_i16()) + f64::from(hhea.line_gap().to_i16());
    if height <= 0.0 {
        return None;
    }
    let ppem = ((px + 1) as f64 * f64::from(font.head().ok()?.units_per_em()) / height) as f32;
    let bytecode = font.table_data(Tag::new(b"fpgm")).is_some()
        && font.maxp().ok().and_then(|m| m.max_size_of_instructions()).unwrap_or(0) > 0;
    let engine = if font.table_data(Tag::new(b"glyf")).is_some() && !bytecode { Engine::Auto(None) } else { Engine::Interpreter };
    let options = HintingOptions {
        engine,
        target: Target::Smooth { mode: SmoothMode::Normal, symmetric_rendering: true, preserve_linear_metrics: false },
    };
    let outlines = font.outline_glyphs();
    let instance = HintingInstance::new(&outlines, Size::new(ppem), LocationRef::default(), options).ok()?;
    let metrics = outlines.get(glyph)?.draw(DrawSettings::hinted(&instance, false), &mut NullPen).ok()?;
    metrics.advance_width.map(f32::round)
}

pub(super) fn apply_font_ligatures<'a>(family: &FontFamily, text: &'a str) -> Cow<'a, str> {
    let FontFamily::Name(name) = family else { return Cow::Borrowed(text) };
    let guard = FONT_LIGATURES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ligs) = guard.as_ref().and_then(|m| m.get(name.as_ref())) else {
        return Cow::Borrowed(text);
    };
    if let Some(&ch) = ligs.get(text) {
        return Cow::Owned(ch.to_string());
    }
    Cow::Borrowed(text)
}

pub fn legacy_face_key(enum_name: &str) -> FaceKey {
    legacy_font(enum_name)
}

pub fn normalize_face_key(family: &str, weight: u32, italic: bool) -> FaceKey {
    (crate::font_enum::drawn_family(family), weight, italic)
}

/// Standalone measure-only `Fonts` backed by Studio's local content fonts +
/// fallback chain, used by `measure_text_string` / `text_bounds_now` when a
/// requested face has not yet been registered in `TEXT_FACES` (or before the
/// first GUI frame).
struct StandaloneFonts {
    defs: egui::FontDefinitions,
    fonts: egui::epaint::text::Fonts,
    fallback_keys: Vec<String>,
    faces: HashMap<std::path::PathBuf, FontFamily>,
    /// What `ensure_face` answered while the content it reads stays the same:
    /// a layout asks for its face several times a frame, and each answer read
    /// the family file and every face file in it again.
    answers: HashMap<FaceKey, Option<FontFamily>>,
    answers_at: (u64, u64),
}

static STANDALONE_FONTS: std::sync::Mutex<Option<StandaloneFonts>> = std::sync::Mutex::new(None);

fn local_face_bytes(family_json: &str, weight: u32, italic: bool) -> Option<(String, Vec<u8>)> {
    studio_face_bytes(family_json, weight, italic).or_else(|| {
        let id = crate::open_fonts::face(family_json, weight, italic)?;
        let bytes = crate::open_fonts::bytes(&id)?;
        Some((id, bytes.as_ref().clone()))
    })
}

fn studio_face_bytes(family_json: &str, weight: u32, italic: bool) -> Option<(String, Vec<u8>)> {
    let raw = roblox_editor_core::assets::read_local_bytes(family_json, None)?;
    let j: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let mut best: Option<(u32, String, Vec<u8>)> = None;
    for f in j.get("faces")?.as_array()? {
        let id = f.get("assetId")?.as_str()?;
        if !id.starts_with("rbxasset://") {
            continue;
        }
        let Some(bytes) = roblox_editor_core::assets::read_local_bytes(id, None) else {
            continue;
        };
        let w = f.get("weight")?.as_u64()? as u32;
        let it = f.get("style")?.as_str()?.eq_ignore_ascii_case("italic");
        let cost = w.abs_diff(weight) + if it != italic { 1000 } else { 0 };
        if best.as_ref().is_none_or(|(c, _, _)| cost < *c) {
            best = Some((cost, id.to_string(), bytes.as_ref().clone()));
        }
    }
    best.map(|(_, id, b)| (id, b))
}

impl StandaloneFonts {
    fn new() -> Self {
        let mut defs = egui::FontDefinitions::empty();
        let mut fallback_keys = Vec::new();
        for (i, bytes) in fallback_fonts().iter().enumerate() {
            let key = format!("rbx:fallback{i}");
            defs.font_data.insert(key.clone(), std::sync::Arc::new(fallback_font_data(bytes)));
            fallback_keys.push(key);
        }
        let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), defs.clone());
        fonts.set_measure_only(true);
        Self { defs, fonts, fallback_keys, faces: HashMap::new(), answers: HashMap::new(), answers_at: (0, 0) }
    }

    fn ensure_face(&mut self, font: &FaceKey) -> Option<FontFamily> {
        use roblox_editor_core::studio_vfs;
        let at = (studio_vfs::generation(), studio_vfs::rbx_asset_inserts());
        if self.answers_at != at {
            self.answers.clear();
            self.answers_at = at;
        }
        if let Some(fam) = self.answers.get(font) {
            return fam.clone();
        }
        let fam = self.load_face(font);
        self.answers.insert(font.clone(), fam.clone());
        fam
    }

    fn load_face(&mut self, font: &FaceKey) -> Option<FontFamily> {
        let (id, bytes) = local_face_bytes(&font.0, font.1, font.2)
            .or_else(|| local_face_bytes("rbxasset://fonts/families/SourceSansPro.json", 400, false))?;
        let key = std::path::PathBuf::from(&id);
        if let Some(fam) = self.faces.get(&key) {
            return Some(fam.clone());
        }
        let name = format!("rbx:local:{id}");
        register_font_ligatures(&name, parse_ttf_ligatures(&bytes).unwrap_or_default());
        register_face_bytes(&name, &std::sync::Arc::new(bytes.clone()));
        let fam = FontFamily::Name(name.clone().into());
        self.defs.font_data.insert(name.clone(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        let mut chain = Vec::with_capacity(1 + self.fallback_keys.len());
        chain.push(name);
        chain.extend(self.fallback_keys.iter().cloned());
        self.defs.families.insert(fam.clone(), chain);
        self.fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), self.defs.clone());
        self.fonts.set_measure_only(true);
        self.faces.insert(key, fam.clone());
        Some(fam)
    }
}

fn build_measure_job(
    text: &str,
    ts: f32,
    line_height: f32,
    scale: f32,
    legacy_scale: f32,
    wrap: f32,
    rich: bool,
    font: &FaceKey,
    mut resolve_fam: impl FnMut(&FaceKey) -> (FontFamily, f32),
) -> (egui::text::LayoutJob, bool) {
    let mut job = egui::text::LayoutJob::default();
    let mut has_custom_size = false;
    if rich {
        let runs = rich_runs(text);
        let base = resolve_fam(font);
        let bold_face = font.1 >= 600;
        let italic_face = font.2;
        let bold_fam = if !bold_face && runs.iter().any(|r| r.bold && !r.italic) {
            Some(resolve_fam(&(font.0.clone(), 700, font.2)))
        } else {
            None
        };
        let italic_fam = if !italic_face && runs.iter().any(|r| r.italic && !r.bold) {
            Some(resolve_fam(&(font.0.clone(), font.1, true)))
        } else {
            None
        };
        let bold_italic_fam = if !(bold_face && italic_face) && runs.iter().any(|r| r.bold && r.italic) {
            Some(resolve_fam(&(font.0.clone(), 700, true)))
        } else {
            None
        };
        for run in &runs {
            if run.size.is_some() {
                has_custom_size = true;
            }
            let rs = run.size.map(|s| s * scale * legacy_scale).unwrap_or(ts).max(1.0);
            let (fam, em) = match (run.bold, run.italic) {
                (true, true) => bold_italic_fam
                    .as_ref()
                    .or(bold_fam.as_ref())
                    .or(italic_fam.as_ref())
                    .unwrap_or(&base),
                (true, false) => bold_fam.as_ref().unwrap_or(&base),
                (false, true) => italic_fam.as_ref().unwrap_or(&base),
                (false, false) => &base,
            };
            let shaped = apply_font_ligatures(fam, &run.text);
            let mut f = egui::TextFormat::simple(egui::FontId::new(rs * *em, fam.clone()), Color32::WHITE);
            f.studio_text_size = Some(rs);
            f.studio_advance = Some(walk::text_advance());
            f.line_height = Some(rs * line_height);
            job.append(shaped.as_ref(), 0.0, f);
        }
    } else {
        let (fam, em) = resolve_fam(font);
        let shaped = apply_font_ligatures(&fam, text);
        let mut f = egui::TextFormat::simple(egui::FontId::new(ts * em, fam), Color32::WHITE);
        f.studio_text_size = Some(ts);
        f.studio_advance = Some(walk::text_advance());
        f.line_height = Some(ts * line_height);
        job.append(shaped.as_ref(), 0.0, f);
    }
    job.wrap.max_width = wrap;
    job.keep_trailing_whitespace = true;
    job.round_output_to_gui = false;
    (job, has_custom_size)
}

/// A read's text layout (TextBounds, AutomaticSize, TextService) outside the
/// walk: `text` as `build_measure_job` builds it, in the face the walk drew
/// `font` with, else in Studio's own face for it loaded for reads
/// (`StandaloneFonts`: a label whose font the walk has not drawn yet, read
/// right after its FontFace was set, measured in a stand-in face before:
/// RUR's tools/studio/measure-text.luau reads every font that way once
/// GetTextBoundsAsync has loaded it), else in the walk's default face. At
/// the walk's pixels per point (1 before any GUI frame). Also returns
/// whether a rich run sets its own size. None with no face at all.
fn read_layout(
    text: &str,
    ts: f32,
    line_height: f32,
    scale: f32,
    legacy_scale: f32,
    wrap: f32,
    rich: bool,
    font: &FaceKey,
) -> Option<(Arc<egui::Galley>, bool)> {
    if let Some((ctx, base_fam, base_em)) = exact_text_face(font) {
        let (job, custom) = build_measure_job(
            text, ts, line_height, scale, legacy_scale, wrap, rich, font,
            |fk| exact_text_face(fk).map(|(_, f, e)| (f, e)).unwrap_or_else(|| (base_fam.clone(), base_em)),
        );
        return Some((measured_layout(ctx, job), custom));
    }
    {
        let ppp = TEXT_CTX.get().map_or(1.0, |c| c.pixels_per_point());
        let mut guard = STANDALONE_FONTS.lock().unwrap_or_else(|e| e.into_inner());
        let sf = guard.get_or_insert_with(StandaloneFonts::new);
        if let Some(base_fam) = sf.ensure_face(font) {
            let (job, custom) = build_measure_job(
                text, ts, line_height, scale, legacy_scale, wrap, rich, font,
                |fk| (sf.ensure_face(fk).unwrap_or_else(|| base_fam.clone()), 1.0),
            );
            return Some((sf.fonts.with_pixels_per_point(ppp).layout_job(job), custom));
        }
    }
    let (ctx, family, em) = text_face(font)?;
    let (job, custom) = build_measure_job(
        text, ts, line_height, scale, legacy_scale, wrap, rich, font,
        |fk| exact_text_face(fk).map(|(_, f, e)| (f, e)).unwrap_or_else(|| (family.clone(), em)),
    );
    Some((measured_layout(ctx, job), custom))
}

/// Measures `text` for TextService:GetTextSize / GetTextBoundsAsync using the
/// same egui font faces and LayoutJob as the GUI walk.
pub fn measure_text_string(text: &str, text_size: f32, font: &FaceKey, frame_w: f32, rich: bool) -> [f32; 2] {
    let legacy_scale = legacy_text_scale(font);
    let ts = text_size.max(1.0) * legacy_scale;
    if text.is_empty() || (rich && content_text(text).is_empty()) {
        return [0.0, ts.ceil()];
    }
    let ppp = TEXT_CTX.get().map_or(1.0, |c| c.pixels_per_point());
    let wrap = if frame_w > 0.0 && frame_w.is_finite() { walk::wrap_width(frame_w, rich, ppp) } else { f32::INFINITY };
    if let Some((g, has_custom_size)) = read_layout(text, ts, 1.0, 1.0, legacy_scale, wrap, rich, font) {
        let h = if has_custom_size { g.rect.height().ceil() } else { walk::text_rows_height(g.rows.len(), ts, 1.0).ceil() };
        return [g.rect.width().ceil(), h];
    }
    // Pre-first-frame fallback (when no Studio content folder is present).
    let plain = if rich { Cow::Owned(content_text(text)) } else { Cow::Borrowed(text) };
    let char_w = ts * 0.52;
    let max_w = wrap;
    let mut best_w = 0.0f32;
    let mut lines = 0u32;
    for raw_line in plain.split('\n') {
        let w = raw_line.chars().count() as f32 * char_w;
        if w <= max_w {
            best_w = best_w.max(w);
            lines += 1;
        } else {
            best_w = best_w.max(max_w);
            lines += (w / max_w).ceil().max(1.0) as u32;
        }
    }
    [best_w.ceil(), (lines.max(1) as f32 * ts).ceil()]
}

pub(super) fn note_text_face(ctx: &egui::Context, font: &FaceKey, family: &FontFamily, em: f32) {
    let _ = TEXT_CTX.set(ctx.clone());
    let mut m = TEXT_FACES.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(HashMap::new);
    if (*family != FontFamily::Proportional || !m.contains_key(font)) && m.get(font).is_none_or(|(f, e)| f != family || *e != em) {
        m.insert(font.clone(), (family.clone(), em));
        FACES_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// Faces registered for reads (`TEXT_FACES`) changed this many times.
static FACES_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Moves whenever a read's text measurement may come out differently for
/// the same object: fonts added, another pixels per point (`MEASURE_GEN`),
/// or another face registered for a font (`FACES_GEN`). (Both only grow,
/// so their sum moves when either does.)
pub(crate) fn text_measure_gen() -> u64 {
    use std::sync::atomic::Ordering;
    #[cfg(test)]
    if FACES_HELD.get() {
        return 0;
    }
    MEASURE_GEN.load(Ordering::Acquire).wrapping_add(FACES_GEN.load(Ordering::Acquire))
}

/// Galleys laid out for reads outside the GUI walk (TextBounds, TextFits,
/// AutomaticSize, TextService:GetTextSize), by their job. egui's own cache
/// keeps only what its last pass used (epaint `GalleyCache::flush_cache`),
/// so a script polling the same labels laid each one out again on every
/// read, under the drawing thread's context lock. An entry counts while
/// the fonts and pixels per point are those it was laid out with
/// (`MEASURE_GEN`).
static MEASURED: std::sync::Mutex<Option<HashMap<u64, (u64, Arc<egui::Galley>)>>> = std::sync::Mutex::new(None);
static MEASURE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A font was added: it takes effect at the context's next pass.
static FONTS_ADDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MEASURE_PPP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Entries kept before the cache starts over (a bound on its memory, not a
/// behaviour: a miss lays the text out as before).
const MEASURED_MAX: usize = 4096;

/// Whether every named family in `job` is bound in `defs`.
pub(super) fn job_is_bound(defs: &egui::FontDefinitions, job: &egui::text::LayoutJob) -> bool {
    job.sections.iter().all(|s| {
        let family = &s.format.font_id.family;
        !matches!(family, FontFamily::Name(_)) || defs.families.contains_key(family)
    })
}

/// Puts egui's default font in place of every family of `job` that isn't
/// bound in `defs` (still loading, missing, failed, or dropped by a
/// `ctx.set_fonts`): epaint panics on one (`FontsImpl::font`).
pub(super) fn bind_job(defs: &egui::FontDefinitions, job: &mut egui::text::LayoutJob) {
    for sec in &mut job.sections {
        let family = &mut sec.format.font_id.family;
        if matches!(family, FontFamily::Name(_)) && !defs.families.contains_key(family) {
            *family = FontFamily::Proportional;
        }
    }
}

/// `ctx.fonts_mut(|f| f.layout_job(job))` for a read outside the walk.
fn measured_layout(ctx: &egui::Context, mut job: egui::text::LayoutJob) -> Arc<egui::Galley> {
    use std::sync::atomic::Ordering;
    ctx.fonts(|f| bind_job(f.definitions(), &mut job));
    let key = egui::epaint::util::hash(&job);
    let generation = MEASURE_GEN.load(Ordering::Acquire);
    {
        let m = MEASURED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((g, galley)) = m.as_ref().and_then(|m| m.get(&key)) {
            if *g == generation {
                return galley.clone();
            }
        }
    }
    let galley = ctx.fonts_mut(|fo| fo.layout_job(job));
    let mut m = MEASURED.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(HashMap::new);
    if m.len() >= MEASURED_MAX {
        m.clear();
    }
    m.insert(key, (generation, galley.clone()));
    galley
}

/// Drops cached measured text galleys under mobile/iOS memory pressure or on Play stop.
pub fn clear_measured_cache() {
    if let Ok(mut m) = MEASURED.lock() {
        if let Some(map) = m.as_mut() {
            map.clear();
        }
    }
}

/// Bumped whenever `ctx.set_fonts(...)` replaces egui's font definitions and
/// clears dynamically added `rbx:*` families.
static FONT_RESET_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Fonts were added to the text context: what was measured before, and
/// until its next pass puts them to use, is measured again.
pub(super) fn text_fonts_changed() {
    MEASURE_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    FONTS_ADDED.store(true, std::sync::atomic::Ordering::Release);
    walk::clear_probe_fonts_pool();
}

/// Called after `ctx.set_fonts(...)` replaces all font definitions: drops cached
/// `rbx:*` family references from `TEXT_FACES` and signals `Gui::family` to
/// re-register dynamic Roblox fonts on the next frame.
pub(super) fn text_fonts_reset() {
    *STANDALONE_FONTS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    FONT_RESET_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    {
        let mut m = TEXT_FACES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = m.as_mut() {
            map.retain(|_, (fam, _)| !matches!(fam, FontFamily::Name(n) if n.starts_with("rbx:")));
        }
    }
    FACES_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    text_fonts_changed();
}

/// Once a frame on the drawing thread, inside the context's pass: fonts
/// added since the last pass, or another pixels per point, start the
/// measurement cache over. (While the GUI isn't drawn nothing adds fonts.)
pub(super) fn note_text_pass(ctx: &egui::Context) {
    use std::sync::atomic::Ordering;
    if TEXT_CTX.get().is_none_or(|t| t != ctx) {
        return;
    }
    static MEASURE_ATLAS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ppp = ctx.pixels_per_point().to_bits();
    let ppp_changed = MEASURE_PPP.swap(ppp, Ordering::AcqRel) != ppp;
    let atlas_gen = ctx.fonts(|f| f.font_atlas_generation());
    let atlas_changed = MEASURE_ATLAS_GEN.swap(atlas_gen, Ordering::AcqRel) != atlas_gen;
    if FONTS_ADDED.swap(false, Ordering::AcqRel) || ppp_changed || atlas_changed {
        MEASURE_GEN.fetch_add(1, Ordering::AcqRel);
    }
}

/// TextBounds of a text object that wasn't drawn with its current text or
/// box (`size`, its AbsoluteSize): Studio measures on the read, so a script
/// reading it right after the object appeared (the title templates'
/// EmitterSize scripts) gets the text's size, not a guess. Measured like the
/// walk does (TextScaled fitted to the box, wrapping, UITextSizeConstraint),
/// in the face `read_layout` picks (the walk's for this font, else Studio's
/// own, else the default face), at the walk's pixels per point (1 before
/// any frame: Studio lays text out for a read whether or not anything drew
/// it, REE gui_layout_text). None with no face at all.
pub fn text_bounds_now(d: &Document, r: Ref, size: [f32; 2], ui_scale: f32) -> Option<[f32; 2]> {
    let _styled = enter_styled(d.id);
    let ppp = TEXT_CTX.get().map_or(1.0, |c| c.pixels_per_point());
    let font = font_of(d, r);
    let text = drawn_text(d, r, d.class_of(r).as_deref().unwrap_or_default());
    let rich = boolp(d, r, "RichText", false);
    let wrapped = boolp(d, r, "TextWrapped", false);
    let scaled = boolp(d, r, "TextScaled", false);
    let line_height = num(d, r, "LineHeight", 1.0);
    let tsc = child_of_class(d, r, "UITextSizeConstraint");
    let legacy_scale = legacy_text_scale(&font);
    let mut ts = walk::scaled_text_size(num(d, r, "TextSize", 14.0), ui_scale);
    if !scaled {
        if let Some(c) = tsc {
            let (lo, hi) = walk::text_size_bounds(d, c);
            ts = ts.clamp(lo, hi);
        }
    }
    ts = walk::device_text_size(ts, legacy_scale, ppp);
    if text.is_empty() || (rich && content_text(&text).is_empty()) {
        return Some([0.0, ts]);
    }
    let layout = |ts: f32, wrap: bool| {
        let max_w = if wrap { walk::wrap_width(size[0].max(1.0), rich && !scaled, ppp) } else { f32::INFINITY };
        read_layout(&text, ts, line_height, ui_scale, legacy_scale, max_w, rich, &font)
    };
    if scaled {
        let max = tsc.map_or(100.0 * ui_scale.max(1.0), |c| walk::text_size_bounds(d, c).1.min(100.0));
        let mut lo = 1i32;
        let mut hi = (max.floor().max(1.0) as i32) + 1;
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            let (g, _) = layout(mid as f32, true)?;
            let h = walk::text_rows_height(g.rows.len(), mid as f32, line_height);
            if !walk::has_mid_word_break(&g) && g.size().x <= walk::wrap_width(size[0], false, ppp) && h <= size[1] + 0.5 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let least = tsc.map_or(lo as f32, |c| (lo as f32).max(walk::text_size_bounds(d, c).0));
        ts = walk::device_text_size(least, 1.0, ppp);
    }
    let (g, has_custom_size) = layout(ts, wrapped || scaled)?;
    let h = if has_custom_size && (line_height - 1.0).abs() < 1e-4 {
        g.rect.height()
    } else {
        walk::text_rows_height(g.rows.len(), ts, line_height)
    };
    let mut w = g.rect.width();
    // TextTruncate AtEnd on an unwrapped plain line: the cut the walk draws.
    if !wrapped && !scaled && !rich && !text.contains('\n') && enum_u32(eff_prop(d, r, "TextTruncate")) == Some(1) {
        if let Some((dots, _)) = read_layout("\u{2026}", ts, line_height, ui_scale, legacy_scale, f32::INFINITY, false, &font) {
            let ellipsis = dots.job.sections.first().map_or((dots.rect.width() * ppp).round(), |s| walk::ellipsis_px(&s.format, dots.rect.width(), ppp));
            match walk::at_end_cut(&g, ellipsis, size[0], ppp) {
                Some(c) => w = c.width,
                // (a box narrower than the ellipsis shows nothing)
                None if (size[0].max(0.0) * ppp).floor() < ellipsis && w > size[0] => w = 0.0,
                None => {}
            }
        }
    }
    Some([walk::text_bound(w), walk::text_bound(h)])
}

/// Exact face registered by the GUI walk for `font`.
fn exact_text_face(font: &FaceKey) -> Option<(&'static egui::Context, FontFamily, f32)> {
    let ctx = TEXT_CTX.get()?;
    let m = TEXT_FACES.lock().unwrap_or_else(|e| e.into_inner());
    let (family, em) = m.as_ref()?.get(font)?.clone();
    Some((ctx, family, em))
}

/// The face the walk last drew `font` with (else its default face), and
/// the egui context it measures with: None before any text was drawn.
fn text_face(font: &FaceKey) -> Option<(&'static egui::Context, FontFamily, f32)> {
    let ctx = TEXT_CTX.get()?;
    let m = TEXT_FACES.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.as_ref()?;
    let (family, em) = match m.get(font) {
        Some(f) => f.clone(),
        None => m
            .iter()
            .find(|(_, (f, _))| *f == FontFamily::Proportional)
            .or_else(|| m.iter().next())
            .map(|(_, f)| f.clone())?,
    };
    Some((ctx, family, em))
}

#[cfg(test)]
thread_local! {
    static FACES_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// For a test that counts what is worked out again: until the guard drops,
/// fonts and faces other tests register at the same time change nothing here.
#[cfg(test)]
pub(crate) fn hold_text_faces() -> impl Drop {
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            FACES_HELD.set(false);
        }
    }
    FACES_HELD.set(true);
    Held
}

thread_local! {
    static TEXT_UNMEASURED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Text measures as nothing in reads until the guard drops: a play server
/// lays its GUI out without measuring text (REE server gui_server "text 80
/// 10 ... automatic 0 0 @ 5 100 0 0"; `runtime::server_gui`).
pub(crate) fn text_unmeasured() -> TextUnmeasured {
    TextUnmeasured(TEXT_UNMEASURED.with(|c| c.replace(true)))
}

pub(crate) struct TextUnmeasured(bool);

impl Drop for TextUnmeasured {
    fn drop(&mut self) {
        let was = self.0;
        TEXT_UNMEASURED.with(|c| c.set(was));
    }
}

/// `Walk::measure_text` outside the walk, with the walk's faces.
struct FaceText;

impl walk::AutoText for FaceText {
    fn measure_text(&mut self, d: &Document, r: Ref, wrap: f32, scale: f32, clip: f32) -> egui::Vec2 {
        if TEXT_UNMEASURED.with(|c| c.get()) {
            return egui::Vec2::ZERO;
        }
        let class = d.class_of(r);
        let mut text = drawn_text(d, r, class.as_deref().unwrap_or_default());
        if text.is_empty() && class.as_deref() == Some("TextBox") {
            text = text_prop(d, r, "PlaceholderText");
        }
        let rich = boolp(d, r, "RichText", false);
        let font = font_of(d, r);
        let legacy_scale = legacy_text_scale(&font);
        let mut size = walk::scaled_text_size(num(d, r, "TextSize", 14.0), scale);
        if let Some(c) = child_of_class(d, r, "UITextSizeConstraint") {
            let (lo, hi) = walk::text_size_bounds(d, c);
            size = size.clamp(lo, hi);
        }
        let ppp = TEXT_CTX.get().map_or(1.0, |c| c.pixels_per_point());
        let size = walk::device_text_size(size, legacy_scale, ppp);
        if text.is_empty() || (rich && content_text(&text).is_empty()) {
            return egui::vec2(0.0, size);
        }
        let lh = num(d, r, "LineHeight", 1.0);
        let clip = if rich || !boolp(d, r, "TextWrapped", false) { f32::INFINITY } else { clip };
        let Some((g, has_custom_size)) = read_layout(&text, size, lh, scale, legacy_scale, walk::wrap_width(wrap.max(1.0), rich, ppp), rich, &font) else {
            return egui::vec2(0.0, size);
        };
        let h = if has_custom_size && (lh - 1.0).abs() < 1e-4 {
            g.rect.height()
        } else {
            walk::text_rows_height(walk::shown_rows(g.rows.len(), size, lh, clip), size, lh)
        };
        egui::vec2(walk::text_bound(g.rect.width()), walk::text_bound(h))
    }
}

/// Slots in a single list or grid, in coordinates relative to the parent content origin.
pub(crate) fn layout_slots(
    d: &Document,
    parent: Ref,
    size: [f32; 2],
    scale: f32,
) -> (rustc_hash::FxHashMap<Ref, Rect>, Vec<(Ref, GuiBox)>) {
    let _styled = enter_styled(d.id);
    let mut gui = Gui::default();
    let ctx = egui::Context::default();
    let cam = Camera::default();
    let mut store = AssetStore::default();
    let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0], size[1]));
    let mut input = DrawIn {
        render_state: None, doc: d, cam: &cam, rect, store: &mut store,
        doc_dir: None, sight: None, playing: false, fixed_step: true, roots: Roots::View,
    };
    let mut walk = walk::Walk {
        gui: &mut gui, ctx: &ctx, input: &mut input, items: Vec::new(),
        hits: Vec::new(), seq: 0, boxes: Vec::new(), global_z: false,
        abs_offset: [0.0; 2], screen: None, fullscreen_ext: None, cur: parent, rec: Vec::new(),
        replaying: 0, clip_stack: Vec::new(), table_cells: HashMap::new(),
    };
    // (the content's local size, as the walk carries it, where the document
    // gives it; else at scale 1 the content's size: lists and grids are laid
    // out in float32 in it as the walk lays them out, `place_children`)
    let basis = walk::read_content_basis(d, parent).or_else(|| (scale == 1.0).then_some(rect.size()));
    let slots = walk.place_children(parent, rect, scale, true, basis);
    (slots, walk.boxes)
}

/// Grows the requested axes from a resolved box, including a grid cell.
pub(crate) fn grow_axes(d: &Document, r: Ref, size: [f32; 2], scale: f32, auto: u32, room: f32) -> [f32; 2] {
    let _styled = enter_styled(d.id);
    let mut sizer = walk::Sizer::new(d, FaceText);
    let c = sizer.content_size_in(r, egui::vec2(size[0], size[1]), scale, auto, 0, egui::vec2(room, f32::INFINITY));
    [
        if auto & 1 != 0 { size[0].max(c.x) } else { size[0] },
        if auto & 2 != 0 { size[1].max(c.y) } else { size[1] },
    ]
}

/// An AutomaticSize object's `size` (from its Size in a `parent` content
/// box) grown to hold its content, for a script reading AbsoluteSize before
/// the GUI walk has laid it out (Studio's ProximityPrompt reads its
/// AutomaticSize X frame two RenderSteppeds after building it: with the Play
/// worker the walk's boxes reach scripts a step later, and it read 0).
/// The walk's rules (`walk::Sizer`) with the text faces available to scripts.
pub fn auto_grow_now(d: &Document, r: Ref, size: [f32; 2], parent: [f32; 2], position: [f32; 2], scale: f32) -> Option<[f32; 2]> {
    let _styled = enter_styled(d.id);
    let auto = enum_u32(eff_prop(d, r, "AutomaticSize")).unwrap_or(0);
    Some(grow_axes(d, r, size, scale, auto, parent[0] - position[0]))
}

/// Tests: lets reads measure text as if the walk had drawn some with
/// egui's default face.
#[cfg(test)]
pub(crate) fn prime_text_measure() {
    let ctx = TEXT_CTX.get_or_init(egui::Context::default).clone();
    ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
    let line = ctx.fonts_mut(|f| f.row_height(&egui::FontId::new(100.0, FontFamily::Proportional))) / 100.0;
    let em = roblox_editor_core::mech::GUI_FONT_EM_PER_TEXT_SIZE / line.max(0.5);
    let mut m = TEXT_FACES.lock().unwrap_or_else(|e| e.into_inner());
    let faces = m.get_or_insert_with(HashMap::new);
    if !faces.contains_key(&(String::new(), 0, false)) {
        faces.insert((String::new(), 0, false), (FontFamily::Proportional, em));
        FACES_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// What RichText leaves of a string once its tags are gone (ContentText).
pub fn content_text(src: &str) -> String {
    rich_runs(src).into_iter().map(|r| r.text).collect()
}

#[cfg(test)]
mod unbound_font_tests {
    use super::*;

    #[test]
    fn direct_play_layout_survives_unbound_web_fonts() {
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        ctx.fonts_mut(|f| {
            for family in ["rbxasset://fonts/SourceSanPro-Regular.ttf",
                           "rbx:rbxasset://fonts/BuilderSans-Medium.otf"] {
                let font = egui::FontId::new(15.0, FontFamily::Name(family.into()));
                assert!(f.row_height(&font) > 0.0);
                let galley = f.layout_no_wrap("Play".into(), font, Color32::WHITE);
                assert!(galley.rect.width() > 0.0);
            }
        });
    }

    #[test]
    fn measured_layout_falls_back_when_rbx_font_family_is_unbound() {
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let mut job = egui::text::LayoutJob::default();
        job.append(
            "Hello",
            0.0,
            egui::TextFormat::simple(
                egui::FontId::new(14.0, FontFamily::Name("rbx:rbxasset://fonts/BuilderSans-Bold.otf".into())),
                egui::Color32::WHITE,
            ),
        );
        let galley = measured_layout(&ctx, job);
        assert!(galley.rect.width() > 0.0);
    }

    /// A font reset takes effect a pass after it is asked for: a face looked
    /// up in between is found in the old definitions and gone from the new.
    #[test]
    fn a_face_dropped_by_a_font_reset_falls_back_then_returns() {
        // (any TrueType font does: the family's file is served from memory)
        let bytes = egui::FontDefinitions::default().font_data.into_values().next().expect("egui's font");
        let pid = std::process::id();
        // (served from memory, but parsed as a cloud asset: `asset_ref`)
        let face = format!("rbxtemp://roblox.com/unbound-{pid}?id=1");
        let json = format!("rbxtemp://roblox-editor/unbound-{pid}.json");
        roblox_editor_core::assets::register_generated(&face, bytes.font.to_vec());
        roblox_editor_core::assets::register_generated(
            &json,
            format!(r#"{{"faces":[{{"name":"Regular","weight":400,"style":"normal","assetId":"{face}"}}]}}"#).into_bytes(),
        );
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        let mut store = AssetStore::default();
        let font = (json.clone(), 400, false);
        let bound = FontFamily::Name(format!("rbx:{face}").into());
        // One frame drawing a label in `font`; the family it got.
        let mut frame = |reset: bool| {
            let mut fam = FontFamily::Proportional;
            ctx.run_ui(Default::default(), |ui| {
                if reset {
                    ui.ctx().set_fonts(egui::FontDefinitions::default());
                }
                fam = gui.family(ui.ctx(), &mut store, &font);
                ui.ctx().fonts_mut(|f| f.row_height(&egui::FontId::new(20.0, fam.clone())));
            })
            .textures_delta
            .clear();
            fam
        };
        // The face is validated by a worker. Count time, not frames that run
        // back to back before the worker gets a turn.
        let until_bound = |frame: &mut dyn FnMut(bool) -> FontFamily| {
            let began = std::time::Instant::now();
            while frame(false) != bound {
                if began.elapsed().as_secs() >= 5 {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            true
        };
        assert!(until_bound(&mut frame), "the face is drawn once registered");
        assert_eq!(frame(true), bound, "the old definitions last until the next pass");
        assert_eq!(frame(false), FontFamily::Proportional, "stands in while the face is added again");
        assert!(until_bound(&mut frame), "the real face comes back");
        roblox_editor_core::assets::unregister_generated(&face);
        roblox_editor_core::assets::unregister_generated(&json);
    }
}

#[cfg(test)]
mod cloud_font_tests {
    use super::*;
    use roblox_editor_core::studio_vfs::insert_rbx_asset;

    /// The family text gets once nothing stands in for a face on its way.
    fn drawn(gui: &mut Gui, ctx: &egui::Context, store: &mut AssetStore, family: &str) -> FontFamily {
        gui.faces.clear();
        let began = std::time::Instant::now();
        for frame in 0.. {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                gui.family(ui.ctx(), store, &(family.to_string(), 400, false));
            });
            out.textures_delta.clear();
            if frame > 0 && gui.font_checks.is_empty() && !gui.face_pending || began.elapsed().as_secs() > 60 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        gui.family(ctx, store, &(family.to_string(), 400, false))
    }

    fn family_of(face: u64) -> Arc<Vec<u8>> {
        let json = format!(r#"{{"faces":[{{"weight":400,"style":"normal","assetId":"rbxassetid://{face}"}}]}}"#);
        Arc::new(json.into_bytes())
    }

    #[test]
    fn a_family_and_a_face_that_arrive_late_are_drawn() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let font = std::fs::read(folder.join("AmaticSC-Regular.ttf")).unwrap();
        let (family, face) = (9_100_000_000_000_000_101, 9_100_000_000_000_000_102);
        let uri = format!("rbxassetid://{family}");
        let (ctx, mut gui, mut store) = (egui::Context::default(), Gui::default(), AssetStore::default());
        insert_rbx_asset(face, Arc::new(font));
        assert_eq!(drawn(&mut gui, &ctx, &mut store, &uri), FontFamily::Proportional);
        insert_rbx_asset(family, family_of(face));
        let name = format!("rbx:rbxassetid://{face}");
        assert_eq!(drawn(&mut gui, &ctx, &mut store, &uri), FontFamily::Name(name.into()));
    }

    #[test]
    fn a_decode_worker_finds_the_same_in_a_font() {
        use crate::font_check::{arrived, read, work};
        let ligatures = |file: &[u8]| arrived(work(file));
        let icons = face_named("../fallback/TwemojiMozilla.ttf");
        for file in [icons, face_named("AmaticSC-Regular.ttf"), with_a_ligature()] {
            let found = ligatures(&file);
            assert!(found.is_some());
            assert_eq!(found, read(&file));
        }
        assert_eq!(ligatures(&with_a_ligature()).unwrap().get("AB"), Some(&'C'));
        assert_eq!(ligatures(b"<html>not a font</html>"), None);
        let mut cut = work(&with_a_ligature()).unwrap();
        cut.pop();
        assert_eq!(arrived(Ok(cut)), None);
    }

    /// A font that draws C for A and B side by side.
    fn with_a_ligature() -> Vec<u8> {
        let mut font = face_named("AmaticSC-Regular.ttf");
        let id = |font: &[u8], c: char| {
            let font = skrifa::FontRef::new(font).unwrap();
            skrifa::MetadataProvider::charmap(&font).map(c).unwrap().to_u32() as u16
        };
        let [a, b, c] = ['A', 'B', 'C'].map(|c| id(&font, c));
        // (header, no scripts or features, one lookup of type 4 with one subtable)
        let words = [1, 0, 10, 10, 10, 1, 4, 4, 0, 1, 8, 1, 8, 1, 14, 1, 1, a, 1, 4, c, 2, b];
        let record = table(&font, b"GSUB").unwrap().0;
        put(&mut font, record, words.iter().flat_map(|w: &u16| w.to_be_bytes()).collect());
        font
    }

    #[test]
    fn a_file_that_is_no_font_is_drawn_in_the_default_face() {
        let (family, face) = (9_100_000_000_000_000_201, 9_100_000_000_000_000_202);
        let (ctx, mut gui, mut store) = (egui::Context::default(), Gui::default(), AssetStore::default());
        insert_rbx_asset(family, family_of(face));
        insert_rbx_asset(face, Arc::new(b"<html>not a font</html>".to_vec()));
        let uri = format!("rbxassetid://{family}");
        for _ in 0..3 {
            assert_eq!(drawn(&mut gui, &ctx, &mut store, &uri), FontFamily::Proportional);
        }
        let said: Vec<_> = store.messages.iter().filter(|m| m.contains(&face.to_string())).collect();
        assert_eq!(said.len(), 1, "{said:?}");
    }

    fn be(b: &[u8], at: usize, n: usize) -> usize {
        b[at..at + n].iter().fold(0, |v, x| v << 8 | *x as usize)
    }

    /// Where a table's record is in the directory, where the table begins, its length.
    fn table(font: &[u8], name: &[u8; 4]) -> Option<(usize, usize, usize)> {
        let at = (0..be(font, 4, 2)).map(|k| 12 + 16 * k).find(|at| &font[*at..*at + 4] == name)?;
        Some((at, be(font, at + 8, 4), be(font, at + 12, 4)))
    }

    fn face_named(file: &str) -> Vec<u8> {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        std::fs::read(folder.join(file)).unwrap()
    }

    /// Draws text with a font file as a game's label does, and says whether in that font.
    fn draws(file: Vec<u8>) -> bool {
        draws_text(file, &[(14.0, "AVATAR office fi 0123 \u{e9}\u{2026}"), (96.0, "Wag & jump!")])
    }

    fn draws_text(file: Vec<u8>, texts: &[(f32, &str)]) -> bool {
        // (all of them give their file the same asset ID)
        static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let (family, face) = (9_100_000_000_000_000_301, 9_100_000_000_000_000_302);
        let (ctx, mut gui, mut store) = (egui::Context::default(), Gui::default(), AssetStore::default());
        insert_rbx_asset(family, family_of(face));
        insert_rbx_asset(face, Arc::new(file));
        let shown = drawn(&mut gui, &ctx, &mut store, &format!("rbxassetid://{family}"));
        for &(size, text) in texts {
            let text = apply_font_ligatures(&shown, text).into_owned();
            let format = egui::TextFormat::simple(egui::FontId::new(size, shown.clone()), Color32::WHITE);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let mut job = egui::text::LayoutJob::default();
                job.append(&text, 0.0, format.clone());
                let galley = measured_layout(ui.ctx(), job);
                ui.painter().galley(Pos2::ZERO, galley, Color32::WHITE);
            });
            ctx.tessellate(std::mem::take(&mut out.shapes), 1.0);
            out.textures_delta.clear();
            hinted_ellipsis_px(&shown, size, 1.0);
        }
        FACE_BYTES.lock().unwrap_or_else(|e| e.into_inner()).take();
        HINTED_ELLIPSIS.lock().unwrap_or_else(|e| e.into_inner()).take();
        shown != FontFamily::Proportional
    }

    /// Glyphs that each contain the next one twice, 31 deep: 2^31 parts.
    fn doubling(mut font: Vec<u8>) -> Vec<u8> {
        let glyphs = be(&font, table(&font, b"maxp").unwrap().1 + 4, 2);
        let old = (table(&font, b"glyf").unwrap(), table(&font, b"loca").unwrap(), table(&font, b"head").unwrap().1);
        let (mut glyf, mut loca) = (Vec::new(), Vec::new());
        for id in 0..glyphs {
            loca.extend((glyf.len() as u32).to_be_bytes());
            let next = if id < 31 { id + 1 } else if id == 31 { continue } else { 0 };
            glyf.extend([255, 255, 0, 0, 0, 0, 1, 0, 1, 0]);
            for more in [0x22u16, 0x02] {
                glyf.extend(more.to_be_bytes());
                glyf.extend((next as u16).to_be_bytes());
                glyf.extend([0, 0]);
            }
        }
        loca.extend((glyf.len() as u32).to_be_bytes());
        font[old.2 + 50..old.2 + 52].copy_from_slice(&[0, 1]);
        put(&mut font, old.0 .0, glyf);
        put(&mut font, old.1 .0, loca);
        font
    }

    /// Gives the table with its record at `at` other content.
    fn put(font: &mut Vec<u8>, at: usize, content: Vec<u8>) {
        let start = font.len() as u32;
        font[at + 8..at + 12].copy_from_slice(&start.to_be_bytes());
        font[at + 12..at + 16].copy_from_slice(&(content.len() as u32).to_be_bytes());
        font.extend(content);
    }

    /// PostScript glyphs that are a square after ten subroutines, each of
    /// which calls the next `calls` times.
    fn subroutines(calls: usize) -> Vec<u8> {
        fn index(items: &[Vec<u8>]) -> Vec<u8> {
            let mut out = (items.len() as u16).to_be_bytes().to_vec();
            out.push(4);
            let mut at = 1u32;
            out.extend(at.to_be_bytes());
            for item in items {
                at += item.len() as u32;
                out.extend(at.to_be_bytes());
            }
            out.extend(items.concat());
            out
        }
        let mut font = face_named("AccanthisADFStd-Regular.otf");
        let glyphs = be(&font, table(&font, b"maxp").unwrap().1 + 4, 2);
        let mut chain: Vec<Vec<u8>> = (1..10).map(|next| [32 + next, 29].repeat(calls)).collect();
        chain.push(Vec::new());
        chain.iter_mut().for_each(|code| code.push(11));
        // (moves by 100 each way, then draws by 100 to the right, up and left)
        let square = [32, 29, 239, 239, 21, 239, 6, 239, 7, 39, 6, 14];
        let dict = |at: u32| index(&[[&[29][..], &at.to_be_bytes(), &[17]].concat()]);
        let head = [vec![1, 0, 4, 4], index(&[b"A".to_vec()])].concat();
        let tail = [vec![0, 0], index(&chain)].concat();
        let at = (head.len() + dict(0).len() + tail.len()) as u32;
        let cff = [head, dict(at), tail, index(&vec![square.to_vec(); glyphs])].concat();
        let record = table(&font, b"CFF ").unwrap().0;
        put(&mut font, record, cff);
        font
    }

    #[test]
    fn a_glyph_that_calls_too_much_is_not_drawn() {
        assert!(!draws(subroutines(100)));
        let began = std::time::Instant::now();
        assert!(draws(subroutines(1)) && draws(subroutines(2)));
        println!("two calls each: {:?}", began.elapsed());
        assert!(began.elapsed().as_secs() < 5);
    }

    const EMOJI: &str = "../fallback/TwemojiMozilla.ttf";
    const FACES: [(f32, &str); 2] = [(14.0, "\u{1f600}\u{2764}\u{1f3ae}"), (96.0, "\u{1f600}\u{1f1e8}\u{1f1e6}")];

    #[test]
    fn a_colour_glyph_with_too_many_layers_is_not_drawn() {
        let good = face_named(EMOJI);
        assert!(draws_text(good.clone(), &FACES));
        let (record, colr, _) = table(&good, b"COLR").unwrap();
        let (glyphs, first) = (be(&good, colr + 2, 2), colr + be(&good, colr + 4, 4));
        let with_layers = |n: u16| {
            let mut font = good.clone();
            for glyph in 0..glyphs {
                font[first + 6 * glyph + 2..first + 6 * glyph + 4].copy_from_slice(&[0, 0]);
                font[first + 6 * glyph + 4..first + 6 * glyph + 6].copy_from_slice(&n.to_be_bytes());
            }
            font
        };
        assert!(!draws_text(with_layers(5000), &FACES));
        // About as many as are let through.
        let most = (1..1024).rev().find(|n| crate::font_check::drawable(&with_layers(*n))).unwrap();
        let began = std::time::Instant::now();
        assert!(draws_text(with_layers(most), &FACES));
        println!("{most} layers: {:?}", began.elapsed());
        assert!(began.elapsed().as_secs() < 5);

        // Paints that each contain the next one twice, 40 deep.
        let glyph = skrifa::MetadataProvider::charmap(&skrifa::FontRef::new(&good).unwrap()).map('\u{1f600}').unwrap();
        let paints = |deep: usize| {
            let mut table = vec![0, 1];
            table.extend([0; 12]);
            table.extend(34u32.to_be_bytes());
            table.extend([0; 16]);
            table.extend(1u32.to_be_bytes());
            table.extend((glyph.to_u32() as u16).to_be_bytes());
            table.extend(10u32.to_be_bytes());
            table.extend([32, 0, 0, 8, 3, 0, 0, 8].repeat(deep));
            table.extend([2, 0, 0, 64, 0]);
            let mut font = good.clone();
            put(&mut font, record, table);
            font
        };
        assert!(crate::font_check::drawable(&paints(3)));
        assert!(!draws_text(paints(40), &FACES));
    }

    #[test]
    fn a_glyph_made_of_too_many_or_of_itself_is_not_drawn() {
        let good = face_named("AmaticSC-Regular.ttf");
        assert!(draws(good.clone()));
        let mut font = doubling(good);
        assert!(!draws(font.clone()));
        // The last of the chain contains the first.
        let glyf = table(&font, b"glyf").unwrap().1;
        font[glyf + 30 * 22 + 12..glyf + 30 * 22 + 14].copy_from_slice(&[0, 0]);
        assert!(!draws(font));
    }

    #[test]
    fn a_glyph_of_any_size_or_advance_is_drawn_or_left_out() {
        let good = face_named("AmaticSC-Regular.ttf");
        let (head, hmtx) = (table(&good, b"head").unwrap().1, table(&good, b"hmtx").unwrap());
        for units in [0u16, 1, 16, u16::MAX] {
            let mut font = good.clone();
            font[head + 18..head + 20].copy_from_slice(&units.to_be_bytes());
            font[hmtx.1..hmtx.1 + hmtx.2].fill(255);
            let began = std::time::Instant::now();
            draws(font);
            assert!(began.elapsed().as_secs() < 5, "{units} units: {:?}", began.elapsed());
        }
    }

    /// `cases` damaged copies of a font: none stops the player or holds it.
    fn damaged(file: &str, cases: u64, draws: impl Fn(Vec<u8>) -> bool + std::panic::RefUnwindSafe) {
        let good = face_named(file);
        let named = |k: usize| table(&good, good[12 + 16 * k..16 + 16 * k].try_into().unwrap()).unwrap();
        let tables: Vec<_> = (0..be(&good, 4, 2)).map(named).filter(|t| t.2 > 0).collect();
        let (mut slowest, mut kept, mut stops) = ((std::time::Duration::ZERO, 0), 0, Vec::new());
        for case in 0..cases {
            let mut seed = case.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5DEE_CE66;
            let mut random = |below: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 16) as usize % below.max(1)
            };
            let mut font = good.clone();
            let (record, start, length) = tables[case as usize % tables.len()];
            // (most of a table's structure is at its beginning)
            let reach = if random(2) == 0 { length.min(256) } else { length };
            match random(5) {
                0 => (0..1 + random(8)).for_each(|_| font[start + random(reach)] = random(256) as u8),
                1 => (0..1 + random(8)).for_each(|_| font[start + random(reach)] ^= 1 << random(8)),
                2 => {
                    let (at, fill) = (random(reach), if random(2) == 0 { 0 } else { 255 });
                    let end = (at + 1 + random(64)).min(length);
                    font[start + at..start + end].fill(fill);
                }
                3 => {
                    let short = random(length) as u32;
                    font[record + 12..record + 16].copy_from_slice(&short.to_be_bytes());
                }
                _ => {
                    let (from, to, n) = (random(length), random(length), 1 + random(128));
                    let n = n.min(length - from).min(length - to);
                    font.copy_within(start + from..start + from + n, start + to);
                }
            }
            let began = std::time::Instant::now();
            match std::panic::catch_unwind(|| draws(font)) {
                Ok(shown) => kept += u64::from(shown),
                Err(_) => stops.push(case),
            }
            slowest = slowest.max((began.elapsed(), case));
        }
        println!("{file}: {cases} cases, {kept} drawn in the font, slowest {slowest:?}");
        assert!(stops.is_empty(), "{file}: cases {stops:?} stop the player");
        assert!(slowest.0.as_secs() < 5, "{file}: {slowest:?}");
    }

    #[test]
    fn damaged_fonts_never_stop_the_player() {
        let cases = std::env::var("FONT_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
        // (the second has PostScript outlines, the third is a variable font)
        for file in ["AmaticSC-Regular.ttf", "AccanthisADFStd-Regular.otf", "Oswald-Regular.ttf", "PressStart2P-Regular.ttf"] {
            damaged(file, cases, draws);
        }
        damaged(EMOJI, cases, |font| draws_text(font, &FACES));
    }

    #[test]
    fn every_font_that_comes_with_the_player_is_drawable() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let folders = ["fonts", "fallback"].map(|folder| std::fs::read_dir(assets.join(folder)).unwrap());
        let files: Vec<_> = folders.into_iter().flatten().map(|file| file.unwrap().path()).collect();
        let fonts: Vec<_> = files.iter().filter(|path| path.extension().is_some_and(|e| e == "ttf" || e == "otf")).collect();
        assert!(fonts.len() > 50);
        for path in fonts {
            assert!(crate::font_check::drawable(&std::fs::read(path).unwrap()), "{path:?}");
        }
    }
}

#[cfg(test)]
mod ui_fix_tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;
    use rbx_dom_weak::types::{Color3, ColorSequence, ColorSequenceKeypoint, NumberSequence, NumberSequenceKeypoint};

    #[test]
    fn scrolling_frame_resolves_padding_origin_and_length_from_separate_edges() {
        // Measured child origin under UIScale and fractional scroll at 1x, 1.5x and 2x.
        for (density, y) in [(1.0, 286.154663), (1.5, 286.154663), (2.0, 286.654663)] {
            let (shift, _) = canvas_axis(42.9, 223.79849, None, 21.71, 0.885, density, [0.029, 0.0], [0.0; 2]);
            assert_eq!(301.66449 + shift, y);
        }
        let (_, width) = canvas_axis(102.2, 506.36002, None, 31.1, 1.3, 1.5, [0.031, 7.0], [0.0; 2]);
        assert_eq!(width * 1.3, 481.5628357);
    }

    #[test]
    fn styled_by_doc_isolates_concurrent_documents() {
        let mut doc_a = Document::new_place();
        let mut doc_b = Document::new_place();
        let frame_a = doc_a.dom.insert(doc_a.dom.root_ref(), InstanceBuilder::new("Frame"));
        let frame_b = doc_b.dom.insert(doc_b.dom.root_ref(), InstanceBuilder::new("Frame"));
        let key = rbx_dom_weak::Ustr::from("BackgroundColor3");
        let col_a = Variant::Color3(Color3::new(0.1, 0.2, 0.3));
        let col_b = Variant::Color3(Color3::new(0.8, 0.7, 0.6));

        update_styled_props(doc_a.id, &[(frame_a, key, col_a.clone())], &[], Vec::new());
        update_styled_props(doc_b.id, &[(frame_b, key, col_b.clone())], &[], Vec::new());

        {
            let _ga = enter_styled(doc_a.id);
            assert_eq!(eff_prop(&doc_a, frame_a, "BackgroundColor3").as_ref(), Some(&col_a));
        }
        {
            let _gb = enter_styled(doc_b.id);
            assert_eq!(eff_prop(&doc_b, frame_b, "BackgroundColor3").as_ref(), Some(&col_b));
        }
        clear_styled_doc(doc_a.id);
        clear_styled_doc(doc_b.id);
    }

    #[test]
    fn clip_mesh_planes_clips_rotated_box() {
        let mut mesh = Mesh::default();
        let r = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0));
        mesh.add_colored_rect(r, Color32::WHITE);
        // Diagonal half-plane: x + y <= 100 -> -x - y + 100 >= 0 (normalized).
        let inv = std::f32::consts::FRAC_1_SQRT_2;
        let planes = [[-inv, -inv, 100.0 * inv]];
        let clipped = clip_mesh_planes(mesh, &planes);
        assert!(!clipped.vertices.is_empty());
        for v in &clipped.vertices {
            assert!(
                v.pos.x + v.pos.y <= 100.01,
                "vertex {:?} leaked past diagonal clip plane",
                v.pos
            );
        }
    }

    #[test]
    fn recolor_galley_grad_slices_sharp_text_cuts() {
        let ctx = egui::Context::default();
        let mut galley_opt = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let mut job = egui::text::LayoutJob::default();
            job.append(
                "FIGHTERS",
                0.0,
                egui::TextFormat::simple(egui::FontId::new(48.0, FontFamily::Proportional), Color32::WHITE),
            );
            galley_opt = Some(ui.ctx().fonts_mut(|f| f.layout_job(job)));
        });
        out.textures_delta.clear();
        let galley = galley_opt.unwrap();
        let orig_verts: usize = galley.rows.iter().map(|r| r.row.visuals.mesh.vertices.len()).sum();

        let mut doc = Document::new_place();
        let g = doc.dom.insert(
            doc.dom.root_ref(),
            InstanceBuilder::new("UIGradient")
                .with_property("Rotation", 90.0f32)
                .with_property(
                    "Color",
                    ColorSequence {
                        keypoints: vec![
                            ColorSequenceKeypoint::new(0.0, Color3::new(1.0, 0.0, 0.0)),
                            ColorSequenceKeypoint::new(0.49, Color3::new(1.0, 0.0, 0.0)),
                            ColorSequenceKeypoint::new(0.51, Color3::new(0.0, 0.0, 1.0)),
                            ColorSequenceKeypoint::new(1.0, Color3::new(0.0, 0.0, 1.0)),
                        ],
                    },
                )
                .with_property(
                    "Transparency",
                    NumberSequence {
                        keypoints: vec![
                            NumberSequenceKeypoint::new(0.0, 0.0, 0.0),
                            NumberSequenceKeypoint::new(0.49, 0.0, 0.0),
                            NumberSequenceKeypoint::new(0.51, 1.0, 0.0),
                            NumberSequenceKeypoint::new(1.0, 1.0, 0.0),
                        ],
                    },
                ),
        );
        let rect = Rect::from_min_size(Pos2::ZERO, galley.size());
        let grad = Grad::new(&doc, g, rect);
        let colored = recolor_galley_grad(&galley, Pos2::ZERO, &grad, None);
        let new_verts: usize = colored.rows.iter().map(|r| r.row.visuals.mesh.vertices.len()).sum();
        assert!(
            new_verts > orig_verts,
            "sharp UIGradient cuts must subdivide glyph triangles ({new_verts} <= {orig_verts})"
        );
    }

    /// A UIGradient of `kind` (Enum.GradientType), black to white.
    fn typed_gradient(kind: u32, rot: f32, offset: [f32; 2]) -> (Document, Ref) {
        let mut doc = Document::new_place();
        let g = doc.dom.insert(
            doc.dom.root_ref(),
            InstanceBuilder::new("UIGradient")
                .with_property("Type", rbx_dom_weak::types::Enum::from_u32(kind))
                .with_property("Rotation", rot)
                .with_property("Offset", rbx_dom_weak::types::Vector2::new(offset[0], offset[1]))
                .with_property("Color", ColorSequence {
                    keypoints: vec![
                        ColorSequenceKeypoint::new(0.0, Color3::new(0.0, 0.0, 0.0)),
                        ColorSequenceKeypoint::new(1.0, Color3::new(1.0, 1.0, 1.0)),
                    ],
                }),
        );
        (doc, g)
    }

    /// What the GPU draws of `m` at `p`: the red its triangles interpolate.
    fn drawn_red(m: &Mesh, p: Pos2) -> Option<f32> {
        m.indices.chunks_exact(3).find_map(|t| {
            let [a, b, c] = [0, 1, 2].map(|i| m.vertices[t[i] as usize]);
            let cross = |a: Pos2, b: Pos2, c: Pos2| (b - a).x * (c - a).y - (b - a).y * (c - a).x;
            let area = cross(a.pos, b.pos, c.pos);
            if area.abs() < 1e-6 {
                return None;
            }
            let k = [cross(p, b.pos, c.pos) / area, cross(a.pos, p, c.pos) / area, cross(a.pos, b.pos, p) / area];
            k.iter().all(|&k| k >= -1e-4).then(|| {
                k[0] * a.color.r() as f32 + k[1] * b.color.r() as f32 + k[2] * c.color.r() as f32
            })
        })
    }

    /// Measures rebuilding the geometry of a moving gradient. The digest is
    /// over the expanded triangles so vertex sharing cannot hide a difference.
    #[test]
    #[ignore = "gradient tessellation benchmark"]
    fn gradient_tessellation_benchmark() {
        use std::hash::{Hash, Hasher};
        let rect = Rect::from_min_size(Pos2::new(700.0, 300.0), egui::vec2(200.0, 100.0));
        for kind in 0..=3 {
            let (doc, g) = typed_gradient(kind, 0.0, [0.0; 2]);
            let gr = Grad::new(&doc, g, rect);
            let mut rect_mesh = Mesh::default();
            rect_mesh.add_colored_rect(rect, Color32::WHITE);
            let draw = || gr.mesh(std::hint::black_box(rect_mesh.clone()), &|(c, _)| rgba(c, 1.0));
            let m = draw();
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            for &i in &m.indices {
                let v = m.vertices[i as usize];
                [v.pos.x, v.pos.y, v.uv.x, v.uv.y].map(f32::to_bits).hash(&mut hash);
                v.color.hash(&mut hash);
            }
            let mut samples = [0; 5];
            for t in &mut samples {
                let start = std::time::Instant::now();
                for _ in 0..100 {
                    std::hint::black_box(draw());
                }
                *t = start.elapsed().as_micros() / 100;
            }
            samples.sort_unstable();
            eprintln!("kind {kind}: {} vertices, {:016x}, µs {samples:?}", m.vertices.len(), hash.finish());
        }
    }

    /// Radial, Conical and Elliptical as Studio draws them (issue #266's
    /// picture; Roblox's reference for the sizes and Rotation), sampled off the
    /// drawn triangles of a plain two-triangle box.
    #[test]
    fn ui_gradient_types_draw_their_shape() {
        let rect = Rect::from_min_size(Pos2::new(700.0, 300.0), egui::vec2(200.0, 100.0));
        let c = rect.center();
        let at = |x: f32, y: f32| c + egui::vec2(x, y);
        let white = |r: Rect| {
            let mut m = Mesh::default();
            m.add_colored_rect(r, Color32::WHITE);
            m
        };
        let check = |kind: u32, rot: f32, offset: [f32; 2], points: &[(Pos2, f32)]| {
            let (doc, g) = typed_gradient(kind, rot, offset);
            let gr = Grad::new(&doc, g, rect);
            let m = gr.mesh(white(rect), &|(c, _)| rgba(c, 1.0));
            assert!(m.vertices.len() < 2000, "type {kind}: {} vertices", m.vertices.len());
            for &(p, t) in points {
                let red = drawn_red(&m, p).unwrap_or_else(|| panic!("type {kind}: nothing drawn at {p:?}"));
                // Samples are in display space. The stops interpolate in linear light.
                let want = 255.0 * linear_to_srgb(t);
                assert!((red - want).abs() < 4.0, "type {kind} rot {rot} at {:?}: {red}, not {want}", p - c);
            }
        };
        // Linear, for reference: left to right.
        check(0, 0.0, [0.0; 2], &[(at(-50.0, 20.0), 0.25), (at(50.0, -20.0), 0.75)]);
        // Radial: a circle of radius (200 + 100) / 4 = 75, whatever Rotation.
        for rot in [0.0, 30.0] {
            check(1, rot, [0.0; 2], &[(at(0.0, 0.0), 0.0), (at(37.5, 0.0), 0.5), (at(0.0, 45.0), 0.6), (at(-36.0, 27.0), 0.6), (at(90.0, 0.0), 1.0)]);
        }
        check(1, 0.0, [0.25, 0.0], &[(at(50.0, 0.0), 0.0), (at(12.5, 0.0), 0.5)]);
        // Elliptical: reaches 1 at the edges' midpoints.
        check(3, 0.0, [0.0; 2], &[(at(0.0, 0.0), 0.0), (at(50.0, 0.0), 0.5), (at(0.0, 25.0), 0.5), (at(-60.0, 40.0), 1.0), (at(30.0, -20.0), 0.5)]);
        // ... with its axes turned: the long one now down the box.
        check(3, 90.0, [0.0; 2], &[(at(0.0, 40.0), 0.4), (at(25.0, 0.0), 0.5)]);
        // Conical: clockwise from +x, the last colour meeting the first there.
        let seam = (0.6_f32 / 40.0).atan() / std::f32::consts::TAU;
        check(2, 0.0, [0.0; 2], &[(at(40.0, 0.6), seam), (at(30.0, 30.0), 0.125), (at(0.0, 30.0), 0.25), (at(-60.0, 0.0), 0.5), (at(0.0, -30.0), 0.75), (at(40.0, -0.6), 1.0 - seam)]);
        // ... from Rotation on.
        check(2, 90.0, [0.0; 2], &[(at(-60.0, 0.0), 0.25), (at(0.0, -30.0), 0.5), (at(60.0, 0.0), 0.75)]);
    }

    /// Glyphs under a Radial gradient are coloured by their distance.
    #[test]
    fn text_takes_a_radial_gradient() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let job = egui::text::LayoutJob::simple_singleline("MMMMMMMM".into(), egui::FontId::proportional(40.0), Color32::WHITE);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let rect = Rect::from_min_size(Pos2::ZERO, galley.size());
            let (doc, g) = typed_gradient(1, 0.0, [0.0; 2]);
            let grad = Grad::new(&doc, g, rect);
            let colored = recolor_galley_grad(&galley, Pos2::ZERO, &grad, Some(Color32::WHITE));
            let radius = (rect.width() + rect.height()) * 0.25;
            let mut seen = [false; 2];
            for pr in &colored.rows {
                for v in &pr.row.visuals.mesh.vertices {
                    let t = ((v.pos + pr.pos.to_vec2() - rect.center()).length() / radius).min(1.0);
                    seen[usize::from(t > 0.8)] |= !(0.2..=0.8).contains(&t);
                    assert!((v.color.r() as f32 - 255.0 * linear_to_srgb(t)).abs() < 6.0, "t {t}: {:?}", v.color);
                }
            }
            assert_eq!(seen, [true; 2]);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn face_file_does_not_poison_cache_when_family_initially_unavailable() {
        let mut store = AssetStore::default();
        let failed = HashSet::new();
        let uri = format!("rbxtemp://roblox-editor/test-font-family-{}.json", std::process::id());
        roblox_editor_core::assets::unregister_generated(&uri);

        // First lookup before the family manifest is available must not poison FAMILIES.
        assert_eq!(
            face_file(&mut store, &uri, 400, false, &failed),
            FaceLookup::Missing
        );

        // Once the manifest arrives (with mixed-case style), the very next lookup resolves it.
        let json = br#"{
            "name": "TestFamily",
            "faces": [
                { "name": "Regular", "weight": 400, "style": "Normal", "assetId": "rbxassetid://12187365977" },
                { "name": "Italic", "weight": 400, "style": "Italic", "assetId": "rbxassetid://12187365978" }
            ]
        }"#;
        roblox_editor_core::assets::register_generated(&uri, json.to_vec());
        assert_eq!(
            face_file(&mut store, &uri, 400, false, &failed),
            FaceLookup::Ready("rbxassetid://12187365977".to_string())
        );
        assert_eq!(
            face_file(&mut store, &uri, 400, true, &failed),
            FaceLookup::Ready("rbxassetid://12187365978".to_string())
        );
        roblox_editor_core::assets::unregister_generated(&uri);
    }

    #[test]
    fn fredoka_one_resolves_and_registers_when_studio_fonts_present() {
        let has_fredoka = roblox_editor_core::assets::resolve("rbxasset://fonts/families/FredokaOne.json", None)
            .is_some_and(|p| p.is_file())
            && roblox_editor_core::assets::resolve("rbxasset://fonts/FredokaOne-Regular.ttf", None)
                .is_some_and(|p| p.is_file());
        if !has_fredoka {
            roblox_editor_core::test_files::skip("Roblox Studio's fonts");
            return;
        }
        let ctx = egui::Context::default();
        let mut gui = Gui::default();
        let mut store = AssetStore::default();
        let key = ("rbxasset://fonts/families/FredokaOne.json".to_string(), 400, false);

        // Frame 1 registers the font with egui; frame 2 sees the registered custom family.
        let mut fam1 = FontFamily::Proportional;
        let mut out1 = ctx.run_ui(Default::default(), |ui| {
            fam1 = gui.family(ui.ctx(), &mut store, &key);
        });
        out1.textures_delta.clear();
        assert!(gui.face_pending, "first pass should mark font pending while egui queues add_font");

        let mut fam2 = FontFamily::Proportional;
        let mut out2 = ctx.run_ui(Default::default(), |ui| {
            fam2 = gui.family(ui.ctx(), &mut store, &key);
        });
        out2.textures_delta.clear();
        assert_eq!(
            fam2,
            FontFamily::Name("rbx:rbxasset://fonts/FredokaOne-Regular.ttf".into()),
            "FredokaOne must resolve to its registered custom family, not Proportional fallback"
        );
        assert!(!gui.face_pending);
    }
}

type SignalName = &'static str;

// The event names come from the viewport's fixed set of GUI signals.
#[cfg(target_arch = "wasm32")]
fn event_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let name: String = serde::Deserialize::deserialize(d)?;
    Ok(rbx_dom_weak::ustr(&name).as_str())
}
