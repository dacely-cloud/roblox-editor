//! The in-game menu (Esc while playing): Roblox's SettingsHub, drawn with
//! the CoreScripts' own layout and theme values (Studio's
//! ExtraContent/scripts/CoreScripts/Modules/Settings: SettingsHub.lua,
//! SettingsPageFactory.lua, Utility.lua, Theme.lua, Pages/*, and UIBlox's
//! DarkTheme / Colors). Open, it frees a locked cursor (SettingsHub pushes
//! OverrideMouseIconBehavior.ForceShow and a Modal button) and keeps the
//! game's input (RbxSettingsHubStopCharacter sinks movement), while
//! UserInputService.MouseBehavior keeps whatever the game set.

use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use super::*;
use roblox_editor_render::quality::Profile as QualityProfile;

/// The hub's tabs, in SettingsHub's AddPage order, and its confirmation
/// pages (ResetCharacter / LeaveGame).
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuPage {
    #[default]
    People,
    Settings,
    Captures,
    Report,
    Help,
    ConfirmReset,
    ConfirmLeave,
}

const TABS: [(MenuPage, &str, &str); 5] = [
    (MenuPage::People, "People", "users"),
    (MenuPage::Settings, "Settings", "settings"),
    (MenuPage::Captures, "Captures", "camera"),
    (MenuPage::Report, "Report", "flag"),
    (MenuPage::Help, "Help", "help-circle"),
];

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum MenuSlider {
    Sensitivity,
    Volume,
    Graphics,
}

impl MenuSlider {
    fn bounds(self) -> (u32, u32) {
        match self {
            Self::Graphics => (1, u32::from(QualityProfile::highest().level())),
            Self::Sensitivity | Self::Volume => (0, 10),
        }
    }

    fn step(self, value: u32, delta: i32) -> u32 {
        let (min, max) = self.bounds();
        value.saturating_add_signed(delta).clamp(min, max)
    }
}

/// The client's UserGameSettings the Settings page shows.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct MenuSettings {
    pub(crate) sensitivity: f64,
    pub(crate) volume: f64,
    pub(crate) inverted: bool,
    /// PerformanceStatsVisible: the Performance Stats readout is on.
    pub(crate) stats: bool,
    /// OnScreenProfilerEnabled: the MicroProfiler window is open.
    pub(crate) profiler: bool,
}

/// The client's UserGameSettings (library.luau's table; MouseSensitivity,
/// MasterVolume, CameraYInverted, PerformanceStatsVisible,
/// OnScreenProfilerEnabled), from its Lua state between frames.
pub(crate) fn user_game_settings(lua: &mlua::Lua) -> Option<MenuSettings> {
    let t: mlua::Table = lua.named_registry_value("rs_user_game_settings").ok()?;
    let num = |name: &str| match t.raw_get::<mlua::Value>(name).ok()? {
        mlua::Value::Number(n) => Some(n),
        mlua::Value::Integer(n) => Some(n as f64),
        _ => None,
    };
    let on = |name: &str| matches!(t.raw_get::<mlua::Value>(name), Ok(mlua::Value::Boolean(true)));
    Some(MenuSettings {
        sensitivity: num("MouseSensitivity")?,
        volume: num("MasterVolume").unwrap_or(1.0),
        inverted: on("CameraYInverted"),
        stats: on("PerformanceStatsVisible"),
        profiler: on("OnScreenProfilerEnabled"),
    })
}

/// The menu's own state for a play session.
#[derive(Default)]
pub struct MenuState {
    pub page: MenuPage,
    /// The tab a confirmation page was opened from (Esc / Don't goes back:
    /// SettingsHub's MenuStack).
    back: Option<MenuPage>,
    /// When it last opened or closed (egui time), for the shield tween.
    pub(crate) changed_at: Option<f64>,
    /// Scroll of the page view, per tab.
    scroll: [f32; 5],
    /// Where each button was drawn last frame (self-test clicks them).
    pub rects: HashMap<&'static str, Rect>,
    /// Client Luau to run next tick (UserGameSettings changes).
    pub lua: Vec<String>,
    /// The Volume slider's level before the first change (MasterVolume × 10).
    volume: Option<u32>,
    /// What the Settings page last asked for, shown until this egui time:
    /// the client applies it on its next tick and, on the gameplay worker,
    /// publishes it a frame or two later. Without this the slider and the
    /// Camera Inverted selector snapped back for those frames (and on the
    /// worker, where the main thread has no client, never caught up: the
    /// selector showed Off whatever was set, so each tap set On again).
    shown: Option<(MenuSettings, f64)>,
    /// The view has let go of the cursor for this opening of the menu
    /// (viewport.rs: free_cursor_for_menu); false again once it closes.
    pub cursor_freed: bool,
    /// Frame times for the Performance Stats readout while it is on.
    pub(crate) perf: stats::PerfStats,
}

// ---------------------------------------------------------------- theme
// Theme.lua + UIBlox DarkTheme / Colors.
/// Overlay: Black at 0.5 transparency (DarkenBackground).
const DARKEN_ALPHA: f32 = 0.5;
/// MenuContainer → BackgroundUIContrast: Black, transparency 0.3.
const CONTAINER_ALPHA: f32 = 0.7;
/// Theme.MenuContainerCornerRadius / DefaultCornerRadius.
const CONTAINER_RADIUS: f32 = 10.0;
const RADIUS: f32 = 8.0;
/// Theme.HubPadding (desktop): left/right 20, bottom 14, top 0.
const PAD_X: f32 = 20.0;
const PAD_BOTTOM: f32 = 14.0;
/// HubBar 800 × 60 (desktop), BottomButtonFrame 80 tall.
const HUB_W: f32 = 800.0;
const BAR_H: f32 = 60.0;
const BOTTOM_H: f32 = 80.0;
/// addBottomBarButtonOld: 260 × LargeButtonHeight 48, 12 apart.
const BUTTON: Vec2 = Vec2::new(260.0, 48.0);
const BUTTON_GAP: f32 = 12.0;
/// IGM_ButtonHover (56, 57, 59).
const HOVER: Color32 = Color32::from_rgb(56, 57, 59);
/// SecondaryDefault / SecondaryContent: White at 0.3 transparency.
const SECONDARY_A: f32 = 0.7;
/// Divider: White at 0.8 transparency.
const DIVIDER_A: f32 = 0.2;
/// Colors.Slate (BackgroundDefault: player rows), Flint (BackgroundUIDefault).
const SLATE: Color32 = Color32::from_rgb(35, 37, 39);
const FLINT: Color32 = Color32::from_rgb(57, 59, 61);
/// IGM_Selected (217, 217, 217): slider steps up to the value.
const SELECTED: Color32 = Color32::from_rgb(217, 217, 217);
/// Utility.lua's ARROW_COLOR / ARROW_COLOR_HOVER.
const ARROW: Color32 = Color32::from_rgb(204, 204, 204);
/// nominalSizeFactor: Roblox → Builder Sans text sizes.
const NOMINAL: f32 = 0.794;
/// SettingsHub's shield tween: up from 36 px below the screen in 0.5 s
/// (Quart InOut), down in 0.4 s (Quad In); the darkening fades with it.
const OPEN_S: f64 = 0.5;
const CLOSE_S: f64 = 0.4;

const ESC_ICON: &str = "rbxasset://textures/ui/Settings/Help/EscapeIcon.png";
const LEAVE_ICON: &str = "rbxasset://textures/ui/Settings/Help/LeaveIcon.png";
const RESET_ICON: &str = "rbxasset://textures/ui/Settings/Help/ResetIcon.png";
const LESS: &str = "rbxasset://textures/ui/Settings/Slider/Less.png";
const MORE: &str = "rbxasset://textures/ui/Settings/Slider/More.png";
const LEFT: &str = "rbxasset://textures/ui/Settings/Slider/Left.png";
const RIGHT: &str = "rbxasset://textures/ui/Settings/Slider/Right.png";

#[derive(Clone, Copy)]
enum Weight {
    Regular,
    Medium,
    Bold,
}

/// Builder Sans at Roblox TextSize `px` (a line is `px` tall, as gui_walk sizes it).
fn font(ctx: &egui::Context, px: f32, w: Weight) -> FontId {
    let fam = match w {
        Weight::Regular => FontFamily::Proportional,
        Weight::Medium => FontFamily::Name("medium".into()),
        Weight::Bold => FontFamily::Name("bold".into()),
    };
    let line = ctx.fonts_mut(|f| f.row_height(&FontId::new(100.0, fam.clone()))) / 100.0;
    FontId::new(px * mech::GUI_FONT_EM_PER_TEXT_SIZE / line.max(0.5), fam)
}

/// Client Luau setting UserGameSettings.OnScreenProfilerEnabled: the
/// Settings page's Micro Profiler row, and Ctrl+F6 keeping the setting with
/// the window it toggled.
pub(crate) fn profiler_setting_lua(on: bool) -> String {
    format!("UserSettings():GetService(\"UserGameSettings\").OnScreenProfilerEnabled = {on}")
}

fn white(a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

fn quart_in_out(t: f32) -> f32 {
    if t < 0.5 {
        8.0 * t.powi(4)
    } else {
        1.0 - (-2.0 * t + 2.0).powi(4) / 2.0
    }
}

/// GameSettings.lua's Camera Sensitivity slider ↔ MouseSensitivity: the
/// curve through (0, 0.2), (5, 1), (10, 4).
fn sensitivity_to_step(s: f64) -> u32 {
    if s <= 0.2 {
        return 0;
    }
    let x = if s <= 1.0 { (s - 0.2) / 0.16 + 0.5 } else { (s + 2.0) / 0.6 + 0.5 };
    (x.floor() as i64).clamp(0, 10) as u32
}

fn step_to_sensitivity(x: u32) -> f64 {
    let x = x as f64;
    let y = if x <= 5.0 { 0.16 * x + 0.2 } else { 0.6 * x - 2.0 };
    y.max(0.2)
}

/// What a frame of the menu asked for.
#[derive(Default)]
struct Asked {
    page: Option<MenuPage>,
    close: bool,
    reset: bool,
    leave: bool,
    sensitivity: Option<u32>,
    volume: Option<u32>,
    inverted: Option<bool>,
    /// Performance Stats (PerformanceStatsVisible) turned on or off.
    stats: Option<bool>,
    /// Micro Profiler (OnScreenProfilerEnabled) turned on or off.
    profiler: Option<bool>,
    /// The settings the page showed (what a change starts from).
    settings: Option<MenuSettings>,
    fullscreen: Option<bool>,
    inspect_user: Option<i64>,
}

impl Game {
    /// The Device Simulator's Android back button: Roblox's in-game menu
    /// opens or closes (GuiService.MenuOpened fires), with no key event
    /// (measured in Studio). With Roblox's CoreScripts it is their
    /// SettingsHub.
    pub fn android_back(&mut self) {
        let core_scripts = self.play.as_ref().is_some_and(|s| s.game.core_scripts_active);
        if !core_scripts {
            self.toggle_game_menu();
            return;
        }
        let _ = self.run_luau_as(
            roblox_editor_engine::runtime::Side::Client,
            r#"local hub = require(game:GetService("CoreGui").RobloxGui.Modules.Settings.SettingsHub)
hub:ToggleVisibility()"#,
            roblox_editor_engine::runtime::security::CORE,
        );
    }

    /// Esc during Play opens (and closes) the in-game menu, as in Roblox; a
    /// focused TextBox or the chat box take Esc first. On a confirmation
    /// page Esc goes back to the tab it came from (SettingsHub:PopMenu).
    pub fn toggle_game_menu(&mut self) {
        if self.gui.focus.is_some() {
            return;
        }
        // Esc closes the inspect menu first (its back arrow does too).
        {
            let mut sh = roblox_editor_engine::gui::share();
            if sh.inspect.is_some() {
                sh.inspect = None;
                sh.inspect_closed = true;
                return;
            }
        }
        let now = Self::menu_clock();
        if let Some(s) = self.play.as_mut().filter(|s| s.mode == RunMode::Play && !s.game.chat_open) {
            let g = &mut s.game;
            if g.menu_open {
                if let Some(back) = g.menu.back.take() {
                    g.menu.page = back;
                    return;
                }
            }
            g.menu_open = !g.menu_open;
            g.menu_events.push(g.menu_open);
            g.menu.changed_at = Some(now);
            if g.menu_open {
                // SettingsHub opens on its first tab (People).
                g.menu.page = MenuPage::People;
                g.menu.back = None;
            }
        }
    }

    /// Keys while the menu is open: R and L open Reset Character / Leave
    /// (the bottom bar's hotkeys, bound only while it shows). True when the
    /// menu has the keyboard: the game hears none of these keys.
    pub fn game_menu_keys(&mut self, taps: &[egui::Key]) -> bool {
        use egui::Key;
        // The shortcut listed in Help goes straight to the preview's
        // Settings tab. Keep the game's keys while a text box has focus.
        if self.preview_quality.is_some() && self.show_core_gui
            && taps.contains(&Key::F10) && !self.any_menu_open()
        {
            self.toggle_game_menu();
        }
        let Some(g) = self.play.as_mut().map(|s| &mut s.game).filter(|g| g.menu_open) else {
            return false;
        };
        for k in taps {
            let on_tab = g.menu.back.is_none();
            if let Some(profile) = self.preview_quality.as_mut().filter(|_| on_tab) {
                if *k == Key::F10 || *k == Key::Tab {
                    g.menu.page = MenuPage::Settings;
                }
                if g.menu.page == MenuPage::Settings {
                    let level = u32::from(profile.level());
                    let slider = MenuSlider::Graphics;
                    let next = match k {
                        Key::ArrowLeft => Some(slider.step(level, -1)),
                        Key::ArrowRight => Some(slider.step(level, 1)),
                        Key::Home => Some(slider.bounds().0),
                        Key::End => Some(slider.bounds().1),
                        Key::Tab | Key::F10 => Some(level),
                        _ => None,
                    };
                    if let Some(next) = next {
                        *profile = QualityProfile::at(next as u8);
                        g.menu.scroll[1] = 0.0;
                        continue;
                    }
                }
            }
            match k {
                egui::Key::R if on_tab => {
                    g.menu.back = Some(g.menu.page);
                    g.menu.page = MenuPage::ConfirmReset;
                }
                egui::Key::L if on_tab => {
                    g.menu.back = Some(g.menu.page);
                    g.menu.page = MenuPage::ConfirmLeave;
                }
                _ => {}
            }
        }
        true
    }

    /// FILE.cursor.json beside a harness shot: the menu and the cursor grab
    /// (what the pause-menu captures check).
    pub fn write_cursor_state(&self, shot: &std::path::Path) {
        let s = self.play.as_ref();
        let body = serde_json::json!({
            "menu_open": s.is_some_and(|s| s.game.menu_open),
            "page": s.map(|s| format!("{:?}", s.game.menu.page)),
            "mouse_behavior": s.map(|s| s.mouse_behavior),
            "grabbed": self.game_grab.is_some(),
            "cursor_hidden": self.game_cursor_hidden,
            "cursor_log": self.cursor_log,
        });
        let _ = std::fs::write(shot.with_extension("cursor.json"), body.to_string());
    }

    /// GuiService's inspect menu (InspectPlayerFromUserId / …FromHumanoid-
    /// Description), laid out as Studio's InspectAndBuy WideView measured in
    /// an offline Studio (862 × 677 view): a dark rounded panel 31 px in from the
    /// sides, 92 px from the top and 35 from the bottom; a back arrow at
    /// (28, 28) in it; a 608 px column centred with "<name>'s Avatar" (bold
    /// 20) 208 px down, the Robux total under it, "Buy items" (120 × 40) on
    /// the right; then a 100 px row per item, 16 px apart (placeholder rows
    /// while loading). Buying is not wired: it never spends Robux here.
    pub(crate) fn inspect_menu(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(view) = roblox_editor_engine::gui::share().inspect.clone() else { return };
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let panel = Rect::from_min_max(
            Pos2::new(rect.left() + 31.0, rect.top() + 92.0),
            Pos2::new(rect.right() - 31.0, rect.bottom() - 35.0),
        );
        painter.rect_filled(panel, CornerRadius::same(8), Color32::from_rgba_unmultiplied(17, 18, 21, 217));
        // Back arrow.
        let a = Pos2::new(panel.left() + 28.0, panel.top() + 28.0);
        painter.line_segment([a + Vec2::new(4.0, -7.0), a + Vec2::new(-3.0, 0.0)], Stroke::new(2.0, white(1.0)));
        painter.line_segment([a + Vec2::new(-3.0, 0.0), a + Vec2::new(4.0, 7.0)], Stroke::new(2.0, white(1.0)));
        let back = Rect::from_center_size(a, Vec2::splat(32.0));
        let resp = ui.interact(back, ui.id().with("inspect_back"), Sense::click());
        if resp.clicked() {
            let mut sh = roblox_editor_engine::gui::share();
            sh.inspect = None;
            sh.inspect_closed = true;
            return;
        }
        // Wheel scrolls the list.
        let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| panel.contains(p));
        let wheel = if hovered { ctx.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
        let x0 = panel.center().x - 304.0;
        let rows = view.items.len().max(if view.loading { 3 } else { 0 });
        let content_h = 257.0 + rows as f32 * 116.0;
        let max_scroll = (content_h - panel.height()).max(0.0);
        let scroll = (view.scroll - wheel).clamp(0.0, max_scroll);
        if scroll != view.scroll {
            if let Some(v) = roblox_editor_engine::gui::share().inspect.as_mut() {
                v.scroll = scroll;
            }
        }
        let clip = painter.with_clip_rect(panel.shrink(4.0));
        let top = panel.top() - scroll;
        clip.text(
            Pos2::new(x0, top + 208.0),
            egui::Align2::LEFT_CENTER,
            &view.title,
            font(&ctx, 20.0, Weight::Bold),
            white(1.0),
        );
        clip.text(
            Pos2::new(x0 + 2.0, top + 231.0),
            egui::Align2::LEFT_CENTER,
            format!("{} Robux", view.robux),
            font(&ctx, 16.0, Weight::Regular),
            white(0.85),
        );
        let buy = Rect::from_min_size(Pos2::new(x0 + 488.0, top + 199.0), Vec2::new(120.0, 40.0));
        clip.rect_filled(buy, CornerRadius::same(8), Color32::from_rgb(44, 64, 140));
        clip.text(buy.center(), egui::Align2::CENTER_CENTER, "Buy items", font(&ctx, 14.0, Weight::Medium), white(0.7));
        for i in 0..rows {
            let r = Rect::from_min_size(Pos2::new(x0, top + 257.0 + i as f32 * 116.0), Vec2::new(608.0, 100.0));
            clip.rect_filled(r, CornerRadius::ZERO, white(0.08));
            if let Some((name, price)) = view.items.get(i) {
                clip.text(
                    Pos2::new(r.left() + 16.0, r.center().y - 10.0),
                    egui::Align2::LEFT_CENTER,
                    name,
                    font(&ctx, 16.0, Weight::Medium),
                    white(1.0),
                );
                let p = match price {
                    Some(p) => format!("{p} Robux"),
                    None => "Off sale".to_string(),
                };
                clip.text(
                    Pos2::new(r.left() + 16.0, r.center().y + 12.0),
                    egui::Align2::LEFT_CENTER,
                    p,
                    font(&ctx, 14.0, Weight::Regular),
                    white(0.7),
                );
            }
        }
    }

    /// Real seconds. The game's own time advances by `mech::MAX_FRAME_DT` a
    /// frame at most, so at a frame a second the menu would slide in, and
    /// refuse clicks, for many seconds.
    fn menu_clock() -> f64 {
        roblox_editor_core::sim_clock::epoch_secs()
    }

    /// The menu over the game view, sliding in and out.
    pub(crate) fn game_menu(&mut self, ui: &mut egui::Ui, rect: Rect) {
        self.inspect_menu(ui, rect);
        let now = Self::menu_clock();
        let Some((open, changed)) = self
            .play
            .as_ref()
            .map(|s| (s.game.menu_open, s.game.menu.changed_at))
        else {
            return;
        };
        let since = changed.map(|t| (now - t).max(0.0)).unwrap_or(f64::MAX);
        if !open && since >= CLOSE_S {
            return;
        }
        let ctx = ui.ctx().clone();
        // How far in it is: 0 hidden (below the screen), 1 in place.
        let k = if open {
            quart_in_out((since / OPEN_S).min(1.0) as f32)
        } else {
            let t = (since / CLOSE_S).min(1.0) as f32;
            1.0 - t * t
        };
        let dark = if open {
            let t = (since / OPEN_S).min(1.0) as f32;
            1.0 - (1.0 - t) * (1.0 - t)
        } else {
            let t = (since / CLOSE_S).min(1.0) as f32;
            (1.0 - t).powi(4)
        };
        if since < OPEN_S.max(CLOSE_S) {
            ctx.request_repaint();
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha((DARKEN_ALPHA * dark * 255.0) as u8));
        let dy = (1.0 - k) * (rect.height() + 36.0);

        let page = self.play.as_ref().map(|s| s.game.menu.page).unwrap_or_default();
        let confirm = matches!(page, MenuPage::ConfirmReset | MenuPage::ConfirmLeave);
        // SettingsHub's sizes: the page view is as tall as the screen allows
        // (5% margins, the bars), at most 600 and at least 150.
        let pad_x = PAD_X.min((rect.width() * 0.05).max(8.0));
        let hub_w = HUB_W.min((rect.width() - 2.0 * pad_x - 16.0).max(160.0));
        let buffer = 0.05 * rect.height();
        let page_h = (rect.height() - 2.0 * buffer - BAR_H - BOTTOM_H).clamp(120.0, 600.0);
        let size = if confirm {
            // The confirmation page: its question (200 tall) and two 200×50 buttons.
            Vec2::new(hub_w + 2.0 * pad_x, 250.0 + PAD_BOTTOM + 20.0)
        } else {
            Vec2::new(hub_w + 2.0 * pad_x, BAR_H + page_h + BOTTOM_H + PAD_BOTTOM)
        };
        // Centred, 10 px low (Theme.MenuContainerPosition).
        let container = Rect::from_center_size(rect.center() + Vec2::new(0.0, 10.0 + dy), size);
        painter.rect_filled(
            container,
            CornerRadius::same(CONTAINER_RADIUS as u8),
            Color32::from_black_alpha((CONTAINER_ALPHA * 255.0) as u8),
        );
        // The menu takes the mouse over the whole view (its Modal shield):
        // nothing under it is hovered or clicked.
        let shield = ui.interact(rect, ui.id().with("game_menu_shield"), Sense::click());
        let _ = shield;
        let inner = Rect::from_min_max(
            container.min + Vec2::new(pad_x, 0.0),
            container.max - Vec2::new(pad_x, PAD_BOTTOM),
        );
        let mut asked = Asked::default();
        let mut rects: HashMap<&'static str, Rect> = HashMap::new();
        let interactive = open && k > 0.5;
        // (the self-test sweeps the pointer over these)
        rects.insert("container", container);
        if confirm {
            self.menu_confirm(ui, &painter, inner, page, interactive, &mut asked, &mut rects);
        } else {
            // HubBar: five tabs, 1/5 wide each, a divider underneath.
            let bar = Rect::from_min_size(inner.min, Vec2::new(inner.width(), BAR_H));
            self.menu_tabs(ui, &painter, bar, page, interactive, &mut asked);
            let view = Rect::from_min_size(
                Pos2::new(inner.min.x, bar.max.y + 1.0),
                Vec2::new(inner.width(), page_h - 1.0),
            );
            rects.insert("page", view);
            self.menu_page(ui, &painter, view, page, interactive, &mut asked, &mut rects);
            let bottom = Rect::from_min_size(
                Pos2::new(inner.min.x, view.max.y),
                Vec2::new(inner.width(), BOTTOM_H),
            );
            self.menu_bottom(ui, &painter, bottom, interactive, &mut asked, &mut rects);
        }
        self.menu_apply(&ctx, asked, rects);
    }

    fn menu_apply(&mut self, ctx: &egui::Context, asked: Asked, rects: HashMap<&'static str, Rect>) {
        let now = Self::menu_clock();
        if let Some(on) = asked.fullscreen {
            if on != self.fullscreen {
                self.fullscreen = on;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
            }
        }
        let keep = self.keep_game_settings;
        let Some(s) = self.play.as_mut() else { return };
        let g = &mut s.game;
        g.menu.rects = rects;
        if let Some(p) = asked.page {
            match p {
                MenuPage::ConfirmReset | MenuPage::ConfirmLeave => {
                    g.menu.back = Some(g.menu.page);
                }
                _ => g.menu.back = None,
            }
            g.menu.page = p;
        }
        if keep && (asked.sensitivity.is_some() || asked.volume.is_some() || asked.inverted.is_some()) {
            roblox_editor_core::game_settings::update(|saved| {
                if let Some(x) = asked.sensitivity {
                    saved.sensitivity = Some(step_to_sensitivity(x));
                }
                if let Some(v) = asked.volume {
                    saved.volume = Some(v as f32 / 10.0);
                }
                if let Some(on) = asked.inverted {
                    saved.inverted = Some(on);
                }
            });
        }
        if asked.sensitivity.is_some() || asked.volume.is_some() || asked.inverted.is_some()
            || asked.stats.is_some() || asked.profiler.is_some()
        {
            if let Some(mut shown) = asked.settings {
                if let Some(x) = asked.sensitivity {
                    shown.sensitivity = step_to_sensitivity(x);
                }
                if let Some(v) = asked.volume {
                    shown.volume = v as f64 / 10.0;
                }
                if let Some(on) = asked.inverted {
                    shown.inverted = on;
                }
                if let Some(on) = asked.stats {
                    shown.stats = on;
                }
                if let Some(on) = asked.profiler {
                    shown.profiler = on;
                }
                g.menu.shown = Some((shown, ctx.input(|i| i.time) + 1.0));
            }
        }
        if let Some(x) = asked.sensitivity {
            g.menu.lua.push(format!(
                "UserSettings():GetService(\"UserGameSettings\").MouseSensitivity = {}",
                step_to_sensitivity(x)
            ));
        }
        if let Some(v) = asked.volume {
            let changed = v != (roblox_editor_engine::audio::master_volume() * 10.0 + 0.5).floor() as u32;
            g.menu.volume = Some(v);
            let f = v as f32 / 10.0;
            g.menu.lua.push(format!(
                "UserSettings():GetService(\"UserGameSettings\").MasterVolume = {f}"
            ));
            match g.audio.as_mut() {
                Some(a) => a.set_master(f),
                None => roblox_editor_engine::audio::set_master_global(f),
            }
            // GameSettings.lua: each ValueChanged plays VolumeChangeSound
            // (rbxasset://sounds/uuhhh.mp3) from the start at Volume = level / 10.
            if changed {
                if let Some(b) = roblox_editor_core::assets::read_local_bytes("rbxasset://sounds/uuhhh.mp3", None) {
                    let a = g.audio.get_or_insert_with(roblox_editor_engine::audio::Audio::new);
                    let _ = a.play(u64::MAX, b, f, 1.0, false, 0.0, Default::default());
                }
            }
        }
        if let Some(on) = asked.inverted {
            g.menu.lua.push(format!(
                "UserSettings():GetService(\"UserGameSettings\").CameraYInverted = {on}"
            ));
        }
        if let Some(on) = asked.stats {
            g.menu.lua.push(format!(
                "UserSettings():GetService(\"UserGameSettings\").PerformanceStatsVisible = {on}"
            ));
        }
        if let Some(on) = asked.profiler {
            g.menu.lua.push(profiler_setting_lua(on));
        }
        if let Some(uid) = asked.inspect_user {
            g.menu_open = false;
            g.menu_events.push(false);
            g.menu.changed_at = Some(now);
            g.menu.back = None;
            g.menu.lua.push(format!(
                "game:GetService(\"GuiService\"):InspectPlayerFromUserId({uid})"
            ));
        }
        if asked.close || asked.reset || asked.leave {
            g.menu_open = false;
            g.menu_events.push(false);
            g.menu.changed_at = Some(now);
            g.menu.back = None;
            g.reset_request |= asked.reset;
            g.leave_request |= asked.leave;
        }
    }

    /// A Utility:MakeStyledButton: clear, a 1 px White 0.3 stroke, 8 px
    /// corners, IGM_ButtonHover under the pointer.
    #[allow(clippy::too_many_arguments)]
    fn menu_button(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        r: Rect,
        id: &'static str,
        label: &str,
        hint: Option<&str>,
        text_px: f32,
        interactive: bool,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> bool {
        let ctx = ui.ctx().clone();
        let resp = ui.interact(r, ui.id().with(("game_menu", id)), Sense::click());
        rects.insert(id, r);
        let hovered = interactive && resp.hovered();
        if hovered {
            painter.rect_filled(r, CornerRadius::same(RADIUS as u8), HOVER);
        }
        painter.rect_stroke(
            r,
            CornerRadius::same(RADIUS as u8),
            Stroke::new(1.0, white(SECONDARY_A)),
            egui::StrokeKind::Inside,
        );
        let mut text_rect = r;
        if let Some(icon) = hint {
            // The key hint: 33 × 33, 2.5% in from the left, tinted like the text.
            let pad = r.width() * 0.025;
            let ir = Rect::from_min_size(
                Pos2::new(r.min.x + pad, r.center().y - 16.5),
                Vec2::splat(33.0),
            );
            if let Some((tex, _)) = self.gui.texture(&ctx, &mut self.assets, None, icon) {
                painter.image(
                    tex,
                    ir,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    white(SECONDARY_A),
                );
            }
            text_rect.min.x = ir.max.x;
            text_rect.max.x -= pad;
        }
        painter.text(
            text_rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font(&ctx, text_px, Weight::Medium),
            white(SECONDARY_A),
        );
        interactive && resp.clicked()
    }

    fn menu_tabs(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        bar: Rect,
        page: MenuPage,
        interactive: bool,
        asked: &mut Asked,
    ) {
        let ctx = ui.ctx().clone();
        // The offline player has neither a capture gallery nor a reporting
        // endpoint. Keep People, Settings and Help in the existing menu.
        let offline = roblox_editor_core::offline::enabled();
        let tabs = TABS.iter().filter(|tab| {
            !offline || !matches!(tab.0, MenuPage::Captures | MenuPage::Report)
        });
        let w = bar.width() / tabs.clone().count() as f32;
        let title = font(&ctx, 24.0 * NOMINAL, Weight::Medium);
        for (n, (p, name, icon)) in tabs.enumerate() {
            let r = Rect::from_min_size(bar.min + Vec2::new(w * n as f32, 0.0), Vec2::new(w, bar.height()));
            let resp = ui.interact(r, ui.id().with(("game_menu_tab", n)), Sense::click());
            if interactive && resp.clicked() && *p != page {
                asked.page = Some(*p);
            }
            let on = *p == page;
            // Unselected tabs are at half transparency; the open one has a
            // 2 px white bar along the bottom (TabSelection).
            let c = white(if on { 1.0 } else { 0.5 });
            let galley = painter.layout_no_wrap(name.to_string(), title.clone(), c);
            // Icon 36 × 2/3 = 24, 10 px, the title; centred together.
            let icon_s = 24.0;
            let total = icon_s + 10.0 + galley.size().x;
            let x0 = r.center().x - total / 2.0;
            roblox_editor_engine::ti::paint(
                painter,
                Rect::from_min_size(Pos2::new(x0, r.center().y - icon_s / 2.0), Vec2::splat(icon_s)),
                icon,
                c,
            );
            painter.galley(
                Pos2::new(x0 + icon_s + 10.0, r.center().y - galley.size().y / 2.0 - 2.0),
                galley,
                c,
            );
            if on {
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(r.min.x + 3.0, r.max.y - 2.0),
                        Vec2::new(r.width() - 2.0, 2.0),
                    ),
                    0.0,
                    Color32::WHITE,
                );
            }
        }
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(bar.min.x, bar.max.y - 1.0), Vec2::new(bar.width(), 1.0)),
            0.0,
            white(DIVIDER_A),
        );
    }

    /// BottomButtonFrame: Reset Character (R), Leave (L), Resume (Esc).
    fn menu_bottom(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        bottom: Rect,
        interactive: bool,
        asked: &mut Asked,
        rects: &mut HashMap<&'static str, Rect>,
    ) {
        let bw = BUTTON.x.min((bottom.width() - 2.0 * BUTTON_GAP) / 3.0);
        let total = 3.0 * bw + 2.0 * BUTTON_GAP;
        let mut x = bottom.center().x - total / 2.0;
        let y = bottom.center().y - BUTTON.y / 2.0;
        // (addBottomBarButtonOld's text is Size24 under a Button-font
        // UITextSizeConstraint: 22 × 0.794.)
        let px = 22.0 * NOMINAL;
        for (id, label, icon) in [
            ("reset", "Reset Character", RESET_ICON),
            ("leave", "Leave", LEAVE_ICON),
            ("resume", "Resume", ESC_ICON),
        ] {
            let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bw, BUTTON.y));
            if self.menu_button(ui, painter, r, id, label, Some(icon), px, interactive, rects) {
                match id {
                    "reset" => asked.page = Some(MenuPage::ConfirmReset),
                    "leave" => asked.page = Some(MenuPage::ConfirmLeave),
                    _ => asked.close = true,
                }
            }
            x += bw + BUTTON_GAP;
        }
    }

    /// ResetCharacter.lua / LeaveGame.lua: the question in Bold 28 over a
    /// 200 px band, then two 200 × 50 buttons 20 apart.
    #[allow(clippy::too_many_arguments)]
    fn menu_confirm(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        inner: Rect,
        page: MenuPage,
        interactive: bool,
        asked: &mut Asked,
        rects: &mut HashMap<&'static str, Rect>,
    ) {
        let ctx = ui.ctx().clone();
        let (question, yes, no) = if page == MenuPage::ConfirmReset {
            ("Are you sure you want to reset your character?", "Reset", "Don't Reset")
        } else {
            ("Are you sure you want to leave the experience?", "Leave", "Don't Leave")
        };
        let band = Rect::from_min_size(inner.min + Vec2::new(0.0, 10.0), Vec2::new(inner.width(), 200.0));
        let galley = painter.layout(
            question.to_string(),
            font(&ctx, 28.0, Weight::Bold),
            Color32::WHITE,
            band.width() - 40.0,
        );
        painter.galley(band.center() - galley.size() / 2.0, galley, Color32::WHITE);
        let y = band.max.y;
        let x = inner.center().x - 210.0;
        let a = Rect::from_min_size(Pos2::new(x, y), Vec2::new(200.0, 50.0));
        let b = Rect::from_min_size(Pos2::new(x + 220.0, y), Vec2::new(200.0, 50.0));
        let px = 22.0 * NOMINAL;
        if self.menu_button(ui, painter, a, "confirm", yes, None, px, interactive, rects) {
            if page == MenuPage::ConfirmReset {
                asked.reset = true;
            } else {
                asked.leave = true;
            }
        }
        if self.menu_button(ui, painter, b, "cancel", no, None, px, interactive, rects) {
            let back = self
                .play
                .as_ref()
                .and_then(|s| s.game.menu.back)
                .unwrap_or_default();
            asked.page = Some(back);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn menu_page(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        view: Rect,
        page: MenuPage,
        interactive: bool,
        asked: &mut Asked,
        rects: &mut HashMap<&'static str, Rect>,
    ) {
        let ctx = ui.ctx().clone();
        let tab = TABS.iter().position(|t| t.0 == page).unwrap_or(0);
        let scroll = self.play.as_ref().map(|s| s.game.menu.scroll[tab]).unwrap_or(0.0);
        let p = painter.with_clip_rect(view);
        // (5 px top padding: PageViewInnerFrame's UIPadding)
        let top = view.min + Vec2::new(0.0, 5.0 - scroll);
        let height = match page {
            MenuPage::People => self.menu_people(ui, &p, top, view.width(), interactive, asked),
            MenuPage::Settings => {
                // Scrolled rows cannot cover the tab bar or the Resume button.
                let clip = ui.clip_rect();
                ui.set_clip_rect(view.intersect(clip));
                let height = self.menu_settings(ui, &p, view, top, interactive, asked);
                ui.set_clip_rect(clip);
                height
            }
            MenuPage::Captures => {
                let c = Pos2::new(view.center().x, top.y + 120.0);
                roblox_editor_engine::ti::paint(&p, Rect::from_center_size(c, Vec2::splat(48.0)), "photo", white(0.5));
                p.text(
                    c + Vec2::new(0.0, 48.0),
                    egui::Align2::CENTER_CENTER,
                    "No captures yet",
                    font(&ctx, 18.0, Weight::Medium),
                    Color32::WHITE,
                );
                p.text(
                    c + Vec2::new(0.0, 76.0),
                    egui::Align2::CENTER_CENTER,
                    "Screenshots you take in this experience show up here.",
                    font(&ctx, 16.0 * NOMINAL, Weight::Regular),
                    white(0.7),
                );
                240.0
            }
            MenuPage::Report => self.menu_report(ui, &p, view, top, interactive, rects),
            MenuPage::Help => self.menu_help(&ctx, &p, top, view.width()),
            _ => 0.0,
        };
        // The wheel scrolls the page view (PageView, a ScrollingFrame).
        if interactive {
            let over = ctx.input(|i| i.pointer.latest_pos()).is_some_and(|q| view.contains(q));
            let wheel: f32 = if over {
                ctx.input(|i| {
                    i.raw
                        .events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                                egui::MouseWheelUnit::Line => delta.y * 40.0,
                                egui::MouseWheelUnit::Point => delta.y,
                                egui::MouseWheelUnit::Page => delta.y * view.height(),
                            }),
                            _ => None,
                        })
                        .sum()
                })
            } else {
                0.0
            };
            let max = (height + 10.0 - view.height()).max(0.0);
            if let Some(s) = self.play.as_mut() {
                let v = &mut s.game.menu.scroll[tab];
                *v = (*v - wheel).clamp(0.0, max);
            }
            if max > 0.0 {
                // DefaultScrollBarThickness 1.
                let frac = view.height() / (height + 10.0);
                let h = view.height() * frac;
                let y = view.min.y + (view.height() - h) * (scroll / max).clamp(0.0, 1.0);
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(view.max.x - 1.0, y), Vec2::new(1.0, h)),
                    0.0,
                    white(0.5),
                );
            }
        }
    }
}

#[path = "game_menu_pages.rs"]
mod pages;
#[path = "game_menu_stats.rs"]
pub(crate) mod stats;
