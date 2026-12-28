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
    Gallery,
    Report,
    Help,
    ConfirmReset,
    ConfirmLeave,
}

const TABS: [(MenuPage, &str, &str); 5] = [
    (MenuPage::People, "People", "users"),
    (MenuPage::Settings, "Settings", "settings"),
    (MenuPage::Gallery, "Gallery", "photo"),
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
    /// ControlMode MouseLockSwitch: Shift locks the mouse.
    pub(crate) shift_lock: bool,
    /// PerformanceStatsVisible: the Performance Stats readout is on.
    pub(crate) stats: bool,
    /// OnScreenProfilerEnabled: the MicroProfiler window is open.
    pub(crate) profiler: bool,
}

/// The client's UserGameSettings (library.luau's table; MouseSensitivity,
/// MasterVolume, CameraYInverted, ControlMode, PerformanceStatsVisible,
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
        shift_lock: t.raw_get::<mlua::Value>("ControlMode").and_then(|v| v.to_string())
            .is_ok_and(|mode| mode == "Enum.ControlMode.MouseLockSwitch"),
        stats: on("PerformanceStatsVisible"),
        profiler: on("OnScreenProfilerEnabled"),
    })
}

/// Something in the menu that can be chosen.
#[derive(Clone, Copy)]
struct Item {
    id: egui::Id,
    rect: Rect,
    /// On the page (it scrolls), not on the bars around it.
    paged: bool,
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
    /// What can be chosen, as drawn this frame and the last one, for a
    /// controller and the arrow keys.
    items: Vec<Item>,
    items_before: Vec<Item>,
    /// The item a controller or the arrow keys are on.
    nav: Option<egui::Id>,
    /// It was pressed: the next frame drawn clicks it.
    press: bool,
    /// A controller was the last to ask for something.
    pad: bool,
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
    /// The Emotes wheel and its notice.
    pub(crate) emotes: crate::emote_wheel::Emotes,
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

/// The Resume button, the menu's first choice.
const PRIMARY: Color32 = Color32::from_rgb(51, 95, 230);

/// The menu's measures: on a phone the bars take less of the screen.
#[derive(Clone, Copy)]
struct Measure {
    compact: bool,
    bar: f32,
    bottom: f32,
    pad_x: f32,
    pad_bottom: f32,
}

impl Measure {
    fn of(safe: Rect) -> Self {
        let compact = safe.width() < 640.0 || safe.height() < 480.0;
        Self {
            compact,
            bar: if compact { 48.0 } else { BAR_H },
            bottom: if compact { 60.0 } else { BOTTOM_H },
            pad_x: if compact { 10.0 } else { PAD_X },
            pad_bottom: if compact { 0.0 } else { PAD_BOTTOM },
        }
    }
}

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
    /// Shift Lock Switch turned on or off.
    shift_lock: Option<bool>,
    /// Performance Stats (PerformanceStatsVisible) turned on or off.
    stats: Option<bool>,
    /// Micro Profiler (OnScreenProfilerEnabled) turned on or off.
    profiler: Option<bool>,
    /// The settings the page showed (what a change starts from).
    settings: Option<MenuSettings>,
    fullscreen: Option<bool>,
    inspect_user: Option<i64>,
}

#[derive(Clone, Copy, PartialEq)]
enum ButtonLook {
    Plain,
    Primary,
    /// Shown, but it does nothing now.
    Off,
}

impl ButtonLook {
    fn plain(interactive: bool) -> Self {
        if interactive { Self::Plain } else { Self::Off }
    }
}

impl Game {
    /// The Device Simulator's Android back button: Roblox's in-game menu
    /// opens or closes (GuiService.MenuOpened fires), with no key event
    /// (measured in Studio). With Roblox's CoreScripts it is their
    /// SettingsHub.
    pub fn android_back(&mut self) {
        if self.is_multi_window() && self.menu_window().is_none() {
            // (the menu is that of the client window in use; the server has none)
            if let Some(idx) = self.focused_play_client() {
                self.with_window_menu(idx, true, Self::android_back);
            }
            return;
        }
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
                g.menu.nav = None;
                g.menu.page = MenuPage::People;
                g.menu.back = None;
            }
        }
    }

    /// What was asked for in the top bar or on a controller.
    pub(crate) fn core_request(&mut self, request: CoreRequest) {
        if !self.show_core_gui {
            return;
        }
        let open = self.play.as_ref().is_some_and(|s| s.game.menu_open);
        if let Some(s) = self.play.as_mut() {
            s.game.menu.pad = !matches!(request, CoreRequest::Menu | CoreRequest::Emotes);
        }
        match request {
            CoreRequest::Menu | CoreRequest::MenuPad => {
                if self.gui.focus.take().is_some() {
                    roblox_editor_engine::gui::share().focus = None;
                }
                if let Some(s) = self.play.as_mut() {
                    s.game.chat_open = false;
                }
                self.android_back();
            }
            CoreRequest::Emotes => self.toggle_emotes(),
            CoreRequest::Respawn if !self.menu_can_reset() => {}
            CoreRequest::Report | CoreRequest::Respawn => {
                if !open {
                    self.core_request(CoreRequest::Menu);
                }
                if let Some(g) = self.play.as_mut().map(|s| &mut s.game).filter(|g| g.menu_open) {
                    if request == CoreRequest::Report {
                        g.menu.page = MenuPage::Report;
                    } else {
                        g.menu.back = Some(MenuPage::People);
                        g.menu.page = MenuPage::ConfirmReset;
                    }
                }
            }
            CoreRequest::MenuMove(x, y) if open => self.menu_move(x, y),
            CoreRequest::MenuPress if open => {
                if let Some(s) = self.play.as_mut() {
                    s.game.menu.press = true;
                }
            }
            CoreRequest::MenuTab(by) if open => {
                if let Some(m) = self.play.as_mut().map(|s| &mut s.game.menu).filter(|m| m.back.is_none()) {
                    let at = TABS.iter().position(|t| t.0 == m.page).unwrap_or(0) as i32;
                    m.page = TABS[(at + i32::from(by)).rem_euclid(TABS.len() as i32) as usize].0;
                    m.nav = None;
                }
            }
            CoreRequest::MenuMove(..) | CoreRequest::MenuPress | CoreRequest::MenuTab(_) => {}
        }
    }

    /// Goes to the nearest item that way, scrolling the page to it.
    fn menu_move(&mut self, x: i8, y: i8) {
        let Some(m) = self.play.as_mut().map(|s| &mut s.game.menu) else { return };
        let way = Vec2::new(f32::from(x), f32::from(y));
        let from = m.items_before.iter().find(|i| Some(i.id) == m.nav).copied();
        let next = match from {
            None => m.items_before.first().copied(),
            Some(from) => m
                .items_before
                .iter()
                .filter(|i| i.id != from.id)
                .filter_map(|i| {
                    // (from edge to edge along the way, so wide rows count as near)
                    let gap = i.rect.center() - from.rect.center();
                    let along = gap.dot(way);
                    let across = if x != 0 {
                        (i.rect.top() - from.rect.bottom()).max(from.rect.top() - i.rect.bottom()).max(0.0)
                    } else {
                        (i.rect.left() - from.rect.right()).max(from.rect.left() - i.rect.right()).max(0.0)
                    };
                    (along > 1.0).then_some((along + 3.0 * across, *i))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, i)| i),
        };
        let Some(next) = next else { return };
        m.nav = Some(next.id);
        if let Some(view) = m.rects.get("page").copied().filter(|_| next.paged) {
            let tab = TABS.iter().position(|t| t.0 == m.page).unwrap_or(0);
            let under = next.rect.bottom() + 8.0 - view.bottom();
            let over = view.top() + 8.0 - next.rect.top();
            m.scroll[tab] = (m.scroll[tab] + under.max(0.0) - over.max(0.0)).max(0.0);
        }
    }

    /// One thing that can be chosen: (pointed at or selected, chosen).
    fn menu_hit(&mut self, ui: &egui::Ui, p: &egui::Painter, r: Rect, key: impl std::hash::Hash + std::fmt::Debug, interactive: bool) -> (bool, bool) {
        let id = ui.id().with(("game_menu", key));
        let resp = ui.interact(r, id, Sense::click());
        let Some(m) = self.play.as_mut().map(|s| &mut s.game.menu).filter(|_| interactive) else {
            return (false, false);
        };
        let paged = m.rects.get("page").is_some_and(|v| p.clip_rect().bottom() <= v.bottom() + 1.0);
        m.items.push(Item { id, rect: r, paged });
        let on = m.nav == Some(id);
        if on {
            p.rect_stroke(r, CornerRadius::same(RADIUS as u8), Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
        }
        (resp.hovered() || on, resp.clicked() || on && m.press)
    }

    /// ResetButtonCallback(false) takes the player's way to respawn away.
    fn menu_can_reset(&self) -> bool {
        if let Some(win) = self.menu_window() {
            return win.reset_on;
        }
        self.play.as_ref().and_then(|s| s.presentation.as_ref()).map_or_else(
            || {
                self.play.as_ref().and_then(|s| s.client.as_ref())
                    .and_then(|c| c.with_world(|w| w.reset_button != roblox_editor_engine::runtime::ext::ResetButton::Off))
                    .unwrap_or(true)
            },
            |view| view.reset_on,
        )
    }

    /// A script may have disabled the button while its confirmation was open.
    fn refresh_reset(&mut self) -> bool {
        let enabled = self.menu_can_reset();
        if let Some(m) = self.play.as_mut().map(|s| &mut s.game.menu)
            .filter(|m| !enabled && m.page == MenuPage::ConfirmReset)
        {
            m.page = m.back.take().unwrap_or_default();
            m.nav = None;
            m.press = false;
        }
        enabled
    }

    /// Consume a confirmed reset on the owning client, including when the
    /// character is absent. Only a default reset goes on to the server.
    pub(crate) fn take_menu_reset(&mut self) -> bool {
        let Some(s) = self.play.as_mut() else { return false };
        if !std::mem::take(&mut s.game.reset_request) {
            return false;
        }
        if s.network_proxy() {
            return true;
        }
        self.with_side(Side::Client, |rt, _, _| {
            let handled = roblox_editor_engine::runtime::ext::reset_confirmed(&rt.lua).unwrap_or(false);
            rt.dispatch();
            !handled
        }).unwrap_or(true)
    }

    fn close_menu(g: &mut GameState, reset: bool, leave: bool) {
        g.menu_open = false;
        g.menu_events.push(false);
        g.menu.changed_at = Some(Self::menu_clock());
        g.menu.back = None;
        g.menu.press = false;
        g.reset_request |= reset;
        g.leave_request |= leave;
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
        if !self.play.as_ref().is_some_and(|s| s.game.menu_open) {
            return false;
        }
        if let Some(s) = self.play.as_mut().filter(|_| !taps.is_empty()) {
            s.game.menu.pad = false;
        }
        let can_reset = self.refresh_reset();
        let picked = self.play.as_ref().is_some_and(|s| s.game.menu.nav.is_some());
        for k in taps {
            match k {
                Key::ArrowUp => self.menu_move(0, -1),
                Key::ArrowDown => self.menu_move(0, 1),
                Key::ArrowLeft if picked => self.menu_move(-1, 0),
                Key::ArrowRight if picked => self.menu_move(1, 0),
                Key::Enter => {
                    if let Some(s) = self.play.as_mut() {
                        let g = &mut s.game;
                        match g.menu.page {
                            MenuPage::ConfirmReset if g.menu.nav.is_none() && can_reset => {
                                Self::close_menu(g, true, false);
                                break;
                            }
                            MenuPage::ConfirmLeave if g.menu.nav.is_none() => {
                                Self::close_menu(g, false, true);
                                break;
                            }
                            _ => g.menu.press = true,
                        }
                    }
                }
                _ => {}
            }
            let Some(g) = self.play.as_mut().map(|s| &mut s.game) else { break };
            let on_tab = g.menu.back.is_none();
            if let Some(profile) = self.preview_quality.as_mut().filter(|_| on_tab && !picked) {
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
                        g.menu.scroll[1] = 0.0;
                        // (Tab and F10 only show the setting)
                        if !matches!(k, Key::Tab | Key::F10) {
                            self.choose_quality(next as u8);
                        }
                        continue;
                    }
                }
            }
            match k {
                egui::Key::R if on_tab && can_reset => {
                    g.menu.nav = None;
                    g.menu.back = Some(g.menu.page);
                    g.menu.page = MenuPage::ConfirmReset;
                }
                egui::Key::L if on_tab => {
                    g.menu.nav = None;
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
    /// while loading). Buying needs Roblox: the button is off and says so.
    pub(crate) fn inspect_menu(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some(view) = roblox_editor_engine::gui::share().inspect.clone() else { return };
        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        let rect = self.menu_safe_rect(rect);
        let small = rect.width() < 700.0 || rect.height() < 480.0;
        let side = if small { 8.0 } else { 31.0 };
        let panel = Rect::from_min_max(
            Pos2::new(rect.left() + side, rect.top() + if small { 60.0 } else { 92.0 }),
            Pos2::new(rect.right() - side, rect.bottom() - if small { 8.0 } else { 35.0 }),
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
        let column = 608.0_f32.min(panel.width() - 24.0);
        let x0 = panel.center().x - column / 2.0;
        // (the title's height in the panel)
        let head = if small { 60.0 } else { 208.0 };
        let rows = view.items.len().max(if view.loading { 3 } else { 0 });
        let content_h = head + 49.0 + rows as f32 * 116.0;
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
            Pos2::new(x0, top + head),
            egui::Align2::LEFT_CENTER,
            &view.title,
            font(&ctx, 20.0, Weight::Bold),
            white(1.0),
        );
        clip.text(
            Pos2::new(x0 + 2.0, top + head + 23.0),
            egui::Align2::LEFT_CENTER,
            format!("{} Robux", view.robux),
            font(&ctx, 16.0, Weight::Regular),
            white(0.85),
        );
        let buy = Rect::from_min_size(Pos2::new(x0 + column - 120.0, top + head - 9.0), Vec2::new(120.0, 40.0));
        clip.rect_filled(buy, CornerRadius::same(8), white(0.08));
        clip.text(buy.center(), egui::Align2::CENTER_CENTER, "Buy in Roblox", font(&ctx, 14.0, Weight::Medium), white(0.45));
        for i in 0..rows {
            let r = Rect::from_min_size(Pos2::new(x0, top + head + 49.0 + i as f32 * 116.0), Vec2::new(column, 100.0));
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
        self.refresh_reset();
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
        // The page view is as tall as the screen allows, at most 600.
        let safe = self.menu_safe_rect(rect);
        let measure = Measure::of(safe);
        let pad_x = measure.pad_x;
        let hub_w = HUB_W.min((safe.width() - 2.0 * pad_x - if measure.compact { 0.0 } else { 16.0 }).max(160.0));
        let bars = measure.bar + measure.bottom + measure.pad_bottom;
        // It leaves the top bar free, and as much of the bottom as Roblox's does.
        let room = if measure.compact {
            safe.shrink2(Vec2::new(0.0, 4.0))
        } else {
            Rect::from_min_max(safe.min + Vec2::new(0.0, 66.0), safe.max - Vec2::new(0.0, 46.0))
        };
        let page_h = (room.height() - bars).clamp(60.0, 600.0);
        let size = if confirm {
            // The confirmation page: its question and two buttons.
            Vec2::new(hub_w + 2.0 * pad_x, 270.0_f32.min(safe.height() - 8.0))
        } else {
            Vec2::new(hub_w + 2.0 * pad_x, page_h + bars)
        };
        let container = Rect::from_center_size(if confirm { safe } else { room }.center() + Vec2::new(0.0, dy), size);
        painter.rect_filled(
            container,
            CornerRadius::same(CONTAINER_RADIUS as u8),
            // (over the top bar on a small screen: its buttons must not shine through)
            Color32::from_black_alpha((if measure.compact { 0.94 } else { CONTAINER_ALPHA } * 255.0) as u8),
        );
        // The menu takes the mouse over the whole view (its Modal shield):
        // nothing under it is hovered or clicked.
        let shield = ui.interact(rect, ui.id().with("game_menu_shield"), Sense::click());
        let _ = shield;
        let inner = Rect::from_min_max(
            container.min + Vec2::new(pad_x, 0.0),
            container.max - Vec2::new(pad_x, measure.pad_bottom),
        );
        let mut asked = Asked::default();
        let mut rects: HashMap<&'static str, Rect> = HashMap::new();
        let interactive = open && k > 0.5;
        // (the self-test sweeps the pointer over these)
        rects.insert("container", container);
        if confirm {
            self.menu_confirm(ui, &painter, inner, page, interactive, &mut asked, &mut rects);
        } else {
            // HubBar: the tabs side by side, a divider underneath.
            let bar = Rect::from_min_size(inner.min, Vec2::new(inner.width(), measure.bar));
            self.menu_tabs(ui, &painter, bar, page, interactive, &mut asked);
            let view = Rect::from_min_size(
                Pos2::new(inner.min.x, bar.max.y + 1.0),
                Vec2::new(inner.width(), page_h - 1.0),
            );
            rects.insert("page", view);
            self.menu_page(ui, &painter, view, page, interactive, &mut asked, &mut rects);
            let bottom = Rect::from_min_size(
                Pos2::new(inner.min.x, view.max.y),
                Vec2::new(inner.width(), measure.bottom),
            );
            self.menu_bottom(ui, &painter, bottom, interactive, &mut asked, &mut rects);
        }
        if let Some(m) = self.play.as_mut().map(|s| &mut s.game.menu) {
            m.items_before = std::mem::take(&mut m.items);
            m.press = false;
        }
        self.menu_apply(&ctx, asked, rects);
    }

    /// The part of the view that no notch or rounded corner cuts.
    fn menu_safe_rect(&self, rect: Rect) -> Rect {
        self.device.as_ref().map_or_else(|| self.native_safe_rect(rect), |v| v.safe_rect_win())
    }

    fn menu_apply(&mut self, ctx: &egui::Context, asked: Asked, rects: HashMap<&'static str, Rect>) {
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
            g.menu.nav = None;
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
            || asked.shift_lock.is_some() || asked.stats.is_some() || asked.profiler.is_some()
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
                if let Some(on) = asked.shift_lock {
                    shown.shift_lock = on;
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
        if let Some(on) = asked.shift_lock {
            let mode = if on { "MouseLockSwitch" } else { "Classic" };
            g.menu.lua.push(format!(
                "UserSettings():GetService(\"UserGameSettings\").ControlMode = Enum.ControlMode.{mode}"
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
            Self::close_menu(g, false, false);
            g.menu.lua.push(format!(
                "game:GetService(\"GuiService\"):InspectPlayerFromUserId({uid})"
            ));
        }
        if asked.close || asked.reset || asked.leave {
            Self::close_menu(g, asked.reset, asked.leave);
        }
    }

    /// A button of the bottom bar or a page, with the key that does the same.
    #[allow(clippy::too_many_arguments)]
    fn menu_button(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        r: Rect,
        id: &'static str,
        label: &str,
        hint: Option<&str>,
        look: ButtonLook,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> bool {
        let ctx = ui.ctx().clone();
        rects.insert(id, r);
        let (hovered, clicked) = self.menu_hit(ui, painter, r, id, look != ButtonLook::Off);
        let corner = CornerRadius::same(RADIUS as u8);
        let alpha = if look == ButtonLook::Off { 0.3 } else { 0.95 };
        if look == ButtonLook::Primary {
            painter.rect_filled(r, corner, if hovered { PRIMARY.gamma_multiply(1.2) } else { PRIMARY });
        } else {
            painter.rect_filled(r, corner, if hovered { HOVER } else { white(0.08) });
        }
        let text = painter.layout_no_wrap(label.to_string(), font(&ctx, 22.0 * NOMINAL, Weight::Medium), white(alpha));
        let hint = hint
            .map(|key| painter.layout_no_wrap(key.to_string(), font(&ctx, 13.0, Weight::Bold), white(alpha)))
            // (the bar's three buttons alike: all with their key or none)
            .filter(|_| r.width() >= 150.0);
        // The key and the label, centred together.
        let mut middle = r.center().x;
        if let Some(key) = hint {
            let side = (key.size().x + 6.0).max(26.0);
            middle += (side + 14.0) / 2.0;
            let cap = Rect::from_center_size(
                Pos2::new(middle - text.size().x / 2.0 - 14.0 - side / 2.0, r.center().y),
                Vec2::new(side, 26.0),
            );
            painter.rect_stroke(cap, CornerRadius::same(4), Stroke::new(1.5, white(0.7 * alpha)), egui::StrokeKind::Inside);
            painter.galley(cap.center() - key.size() / 2.0, key, white(alpha));
        }
        painter.galley(Pos2::new(middle, r.center().y) - text.size() / 2.0, text, white(alpha));
        clicked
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
        let w = bar.width() / TABS.len() as f32;
        // Under 120 px a tab shows its icon over a small title.
        let small = w < 120.0;
        let title = font(&ctx, if small { 12.0 } else { 24.0 * NOMINAL }, Weight::Medium);
        for (n, (p, name, icon)) in TABS.iter().enumerate() {
            let r = Rect::from_min_size(bar.min + Vec2::new(w * n as f32, 0.0), Vec2::new(w, bar.height()));
            let (_, clicked) = self.menu_hit(ui, painter, r, ("tab", n), interactive);
            if clicked && *p != page {
                asked.page = Some(*p);
            }
            let on = *p == page;
            // Unselected tabs are at half transparency; the open one has a
            // 2 px white bar along the bottom (TabSelection).
            let c = white(if on { 1.0 } else { 0.5 });
            let galley = painter.layout_no_wrap(name.to_string(), title.clone(), c);
            // Icon 36 × 2/3 = 24, 10 px, the title; centred together.
            let icon_s = if small { 20.0 } else { 24.0 };
            let (at, text) = if small {
                let half = galley.size().x / 2.0;
                (Pos2::new(r.center().x - 10.0, r.min.y + 5.0), Pos2::new(r.center().x - half, r.min.y + 26.0))
            } else {
                let x0 = r.center().x - (icon_s + 10.0 + galley.size().x) / 2.0;
                (
                    Pos2::new(x0, r.center().y - icon_s / 2.0),
                    Pos2::new(x0 + icon_s + 10.0, r.center().y - galley.size().y / 2.0 - 2.0),
                )
            };
            roblox_editor_engine::ti::paint(painter, Rect::from_min_size(at, Vec2::splat(icon_s)), icon, c);
            painter.galley(text, galley, c);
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

    /// The bottom bar: Leave (L), Respawn (R), Resume (Esc).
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
        let can_reset = self.menu_can_reset();
        let keys = !self.device_input().flags.touch;
        for (id, label, key) in [("leave", "Leave", "L"), ("reset", "Respawn", "R"), ("resume", "Resume", "ESC")] {
            let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bw, BUTTON.y));
            let look = match id {
                "reset" if !can_reset => ButtonLook::Off,
                "resume" if interactive => ButtonLook::Primary,
                _ => ButtonLook::plain(interactive),
            };
            if self.menu_button(ui, painter, r, id, label, keys.then_some(key), look, rects) {
                match id {
                    "reset" => asked.page = Some(MenuPage::ConfirmReset),
                    "leave" => asked.page = Some(MenuPage::ConfirmLeave),
                    _ => asked.close = true,
                }
            }
            x += bw + BUTTON_GAP;
        }
    }

    /// The question before a respawn or before leaving, and its two buttons.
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
            ("Are you sure you want to respawn your character?", "Respawn", "Don't Respawn")
        } else {
            ("Are you sure you want to leave the experience?", "Leave", "Don't Leave")
        };
        let bw = 200.0_f32.min((inner.width() - 20.0) / 2.0);
        let y = inner.max.y - 60.0;
        let band = Rect::from_min_max(inner.min, Pos2::new(inner.max.x, y));
        let galley = painter.layout(
            question.to_string(),
            font(&ctx, if inner.width() < 500.0 { 22.0 } else { 28.0 }, Weight::Bold),
            Color32::WHITE,
            band.width() - 20.0,
        );
        painter.galley(band.center() - galley.size() / 2.0, galley, Color32::WHITE);
        let x = inner.center().x - bw - 10.0;
        let a = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bw, 50.0));
        let b = Rect::from_min_size(Pos2::new(x + bw + 20.0, y), Vec2::new(bw, 50.0));
        let look = ButtonLook::plain(interactive);
        if self.menu_button(ui, painter, a, "confirm", yes, None, look, rects) {
            if page == MenuPage::ConfirmReset {
                asked.reset = true;
            } else {
                asked.leave = true;
            }
        }
        if self.menu_button(ui, painter, b, "cancel", no, None, look, rects) {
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
        // (rows scrolled away cannot be hit under the bars, and a finger
        // drags the page)
        let clip = ui.clip_rect();
        ui.set_clip_rect(view.intersect(clip));
        let drag = ui.interact(view, ui.id().with("game_menu_page"), Sense::drag()).drag_delta().y;
        let height = match page {
            MenuPage::People => self.menu_people(ui, &p, top, view.width(), interactive, asked),
            MenuPage::Settings => self.menu_settings(ui, &p, view, top, interactive, asked, rects),
            MenuPage::Gallery => menu_absent(
                &ctx,
                &p,
                view,
                top,
                "photo",
                "No captures",
                "Captures are kept in your Roblox account, which this player is not signed in to.",
            ),
            MenuPage::Report => menu_absent(
                &ctx,
                &p,
                view,
                top,
                "flag",
                "Reports can't be sent from here",
                "Reports go to Roblox's moderators, and this player is not connected to Roblox. \
                 To report an experience or a player, open the experience in Roblox and use Report there.",
            ),
            MenuPage::Help => {
                let flags = self.device_input().flags;
                let pad = self.play.as_ref().is_some_and(|s| s.game.menu.pad);
                if !pad && (roblox_editor_core::roblox_editor_settings::touch_device() || flags.touch && !flags.keyboard) {
                    self.menu_help_touch(&ctx, &p, view, top, view.width(), rects)
                } else {
                    self.menu_help(&ctx, &p, top, view.width())
                }
            }
            _ => 0.0,
        };
        ui.set_clip_rect(clip);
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
                *v = (*v - wheel - drag).clamp(0.0, max);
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

/// A page whose content only Roblox has: what is missing, and why.
fn menu_absent(ctx: &egui::Context, p: &egui::Painter, view: Rect, top: Pos2, icon: &str, title: &str, why: &str) -> f32 {
    let x = view.center().x;
    roblox_editor_engine::ti::paint(p, Rect::from_center_size(Pos2::new(x, top.y + 48.0), Vec2::splat(40.0)), icon, white(0.5));
    p.text(Pos2::new(x, top.y + 92.0), egui::Align2::CENTER_CENTER, title, font(ctx, 18.0, Weight::Medium), Color32::WHITE);
    let mut job = egui::text::LayoutJob::simple(
        why.to_string(),
        font(ctx, 15.0, Weight::Regular),
        white(0.7),
        (view.width() - 24.0).min(460.0),
    );
    job.halign = egui::Align::Center;
    let text = p.layout_job(job);
    let height = text.size().y;
    p.galley(Pos2::new(x, top.y + 112.0), text, white(0.7));
    112.0 + height
}

#[path = "game_menu_pages.rs"]
mod pages;
#[path = "game_menu_windows.rs"]
pub(crate) mod windows;
#[path = "game_menu_stats.rs"]
pub(crate) mod stats;

#[cfg(test)]
mod tests {
    use super::*;

    fn open_menu_on_help(game: &mut Game) {
        game.start_play(RunMode::Play, &mut (), false, None);
        if let Some(s) = game.play.as_mut() {
            s.game.core_scripts_active = false;
            s.game.menu_open = true;
            s.game.menu.page = MenuPage::Help;
            s.game.menu.changed_at = Some(-10.0);
        }
    }

    #[test]
    fn help_tab_touch_layout_stays_within_bounds_and_scrolls_cleanly() {
        let _touch = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(Some(true), Some(true));
        let ctx = egui::Context::default();
        ctx.set_fonts(roblox_editor_engine::ti::build_font_definitions(&Default::default()));
        let mut game = Game::new(None);
        open_menu_on_help(&mut game);

        for (w, h) in [(390.0_f32, 720.0_f32), (720.0_f32, 340.0_f32)] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| {
                    game.game_menu(ui, rect);
                },
            );
            out.textures_delta.clear();

            let rects = &game.play.as_ref().unwrap().game.menu.rects;
            let container = *rects.get("container").expect("container rect recorded");
            let page = *rects.get("page").expect("page rect recorded");
            assert!(
                container.min.x >= rect.min.x - 0.5
                    && container.max.x <= rect.max.x + 0.5
                    && container.min.y >= rect.min.y - 0.5
                    && container.max.y <= rect.max.y + 0.5,
                "menu container {container:?} must fit inside viewport {rect:?}"
            );

            let card_keys = [
                "help.zoom",
                "help.rotate",
                "help.tool",
                "help.move",
                "help.jump",
                "help.equip",
            ];
            let cards: Vec<(&str, Rect)> = card_keys
                .iter()
                .map(|k| (*k, *rects.get(k).unwrap_or_else(|| panic!("missing {k}"))))
                .collect();
            for (k, r) in &cards {
                assert!(
                    r.min.x >= page.min.x - 0.5 && r.max.x <= page.max.x + 0.5,
                    "touch help card {k} ({r:?}) must stay horizontally within page bounds ({page:?})"
                );
                assert!(r.width() >= 100.0 && r.height() >= 48.0, "card {k} too small: {r:?}");
            }
            for i in 0..cards.len() {
                for j in (i + 1)..cards.len() {
                    let inter = cards[i].1.intersect(cards[j].1);
                    assert!(
                        !inter.is_positive(),
                        "touch help cards {} and {} must not overlap ({:?} vs {:?})",
                        cards[i].0,
                        cards[j].0,
                        cards[i].1,
                        cards[j].1
                    );
                }
            }
        }

        // Scroll in compact landscape and verify cards shift upward while staying horizontally bounded.
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 340.0));
        let y_before = game.play.as_ref().unwrap().game.menu.rects["help.zoom"].min.y;
        game.play.as_mut().unwrap().game.menu.scroll[4] = 40.0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ui| {
                game.game_menu(ui, rect);
            },
        );
        out.textures_delta.clear();
        let rects = &game.play.as_ref().unwrap().game.menu.rects;
        let page = rects["page"];
        let zoom_after = rects["help.zoom"];
        assert!(
            (zoom_after.min.y - (y_before - 40.0)).abs() < 1.0,
            "scrolled Help card should move up by scroll offset ({y_before} -> {})",
            zoom_after.min.y
        );
        assert!(zoom_after.min.x >= page.min.x - 0.5 && zoom_after.max.x <= page.max.x + 0.5);
    }

    #[test]
    fn help_tab_keyboard_layout_fits_narrow_and_wide_viewports() {
        let _desktop = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(Some(false), Some(false));
        let ctx = egui::Context::default();
        ctx.set_fonts(roblox_editor_engine::ti::build_font_definitions(&Default::default()));
        let mut game = Game::new(None);
        open_menu_on_help(&mut game);

        for (w, h) in [(340.0_f32, 600.0_f32), (900.0_f32, 700.0_f32)] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| {
                    game.game_menu(ui, rect);
                },
            );
            out.textures_delta.clear();
            let container = game.play.as_ref().unwrap().game.menu.rects["container"];
            assert!(
                container.min.x >= rect.min.x - 0.5
                    && container.max.x <= rect.max.x + 0.5
                    && container.min.y >= rect.min.y - 0.5
                    && container.max.y <= rect.max.y + 0.5,
                "keyboard Help container {container:?} must fit inside {rect:?}"
            );
        }
    }

    /// Esc, R, Enter with each SetCore ResetButtonCallback, as measured in
    /// Studio 0.751. With false, R does nothing. A BindableEvent fires and the
    /// character lives, and it fires with no character too. With true, the
    /// character dies.
    #[test]
    fn a_solo_reset_does_what_the_games_scripts_set() {
        let ctx = egui::Context::default();
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        open_menu_on_help(&mut game);
        let spawned = (0..60).find(|_| {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            game.play_has_character()
        });
        assert!(spawned.is_some(), "no character");
        let reset = |game: &mut Game, code: &str| {
            assert_eq!(game.run_luau(Side::Client, code), None);
            let g = &mut game.play.as_mut().unwrap().game;
            g.menu_open = true;
            g.menu.page = MenuPage::People;
            g.menu.back = None;
            game.game_menu_keys(&[egui::Key::R]);
            let asked = game.play.as_ref().unwrap().game.menu.page == MenuPage::ConfirmReset;
            game.game_menu_keys(&[egui::Key::Enter]);
            for _ in 0..5 {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            let fired = (0..9).find(|n| game.run_luau(Side::Client, &format!("assert(_G.resets == {n})")).is_none());
            (asked, fired, game.play_has_character())
        };
        let event = "_G.resets = 0
            _G.event = Instance.new('BindableEvent')
            _G.event.Event:Connect(function() _G.resets += 1 end)
            game.StarterGui:SetCore('ResetButtonCallback', _G.event)";
        let set = |value: &str| format!("game.StarterGui:SetCore('ResetButtonCallback', {value})");
        assert_eq!(reset(&mut game, event), (true, Some(1), true));
        assert_eq!(reset(&mut game, &set("false")), (false, Some(1), true));
        assert_eq!(reset(&mut game, &set("_G.event")), (true, Some(2), true));
        assert_eq!(reset(&mut game, &set("true")), (true, Some(2), false));

        let no_character = "local player = game.Players:GetPlayers()[1]
            player.Character:Destroy()
            player.Character = nil";
        assert_eq!(game.run_luau(Side::Server, no_character), None);
        for _ in 0..5 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(game.run_luau(Side::Client, "assert(not game.Players.LocalPlayer.Character)"), None);
        assert!(game.play.as_ref().unwrap().character.is_none());
        assert_eq!(reset(&mut game, &set("_G.event")), (true, Some(3), false));
    }

    #[test]
    fn enter_confirms_reset_and_leave_in_native_game_menu() {
        let mut game = Game::new(None);
        open_menu_on_help(&mut game);
        {
            let g = &mut game.play.as_mut().unwrap().game;
            g.menu.page = MenuPage::People;
            g.menu.back = None;
        }
        assert!(game.game_menu_keys(&[egui::Key::R]));
        assert_eq!(game.play.as_ref().unwrap().game.menu.page, MenuPage::ConfirmReset);
        assert!(game.game_menu_keys(&[egui::Key::Enter]));
        {
            let g = &game.play.as_ref().unwrap().game;
            assert!(!g.menu_open, "Enter on ConfirmReset should close menu");
            assert!(g.reset_request, "Enter on ConfirmReset should request character reset");
        }

        {
            let g = &mut game.play.as_mut().unwrap().game;
            g.menu_open = true;
            g.menu.page = MenuPage::People;
            g.menu.back = None;
            g.reset_request = false;
            g.leave_request = false;
        }
        assert!(game.game_menu_keys(&[egui::Key::L]));
        assert_eq!(game.play.as_ref().unwrap().game.menu.page, MenuPage::ConfirmLeave);
        assert!(game.game_menu_keys(&[egui::Key::Enter]));
        {
            let g = &game.play.as_ref().unwrap().game;
            assert!(!g.menu_open, "Enter on ConfirmLeave should close menu");
            assert!(g.leave_request, "Enter on ConfirmLeave should request leave");
        }
    }
}
