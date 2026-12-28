//! The Roblox menu of each client window of a local test ("Server & Clients"):
//! every player has its own, as every window of Roblox does.

use super::*;

/// What a player did in the menu since the last step.
#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct MenuInput {
    open: bool,
    events: Vec<bool>,
    settings: Vec<String>,
    reset: bool,
    leave: bool,
}

impl MenuInput {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Nothing was done: the client keeps the menu that it has. (Opening and
    /// closing it is an event.)
    pub(crate) fn leaving(&self) -> bool {
        self.leave
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty() && self.settings.is_empty() && !self.reset && !self.leave
    }
}

impl GameState {
    pub(crate) fn take_menu_input(&mut self) -> MenuInput {
        MenuInput {
            open: self.menu_open,
            events: std::mem::take(&mut self.menu_events),
            settings: std::mem::take(&mut self.menu.lua),
            reset: std::mem::take(&mut self.reset_request),
            leave: std::mem::take(&mut self.leave_request),
        }
    }

    pub(crate) fn hear_menu(&mut self, input: MenuInput) {
        self.menu_open = input.open;
        self.menu_events.extend(input.events);
        self.menu.lua.extend(input.settings);
        self.reset_request |= input.reset;
        self.leave_request |= input.leave;
    }
}

/// The menu of one client window.
#[derive(Default)]
pub(crate) struct WindowMenu {
    pub(crate) menu: MenuState,
    pub(crate) open: bool,
    events: Vec<bool>,
    reset: bool,
    leave: bool,
    /// The window (one of its own, not a tab of the editor) fills the screen.
    fullscreen: bool,
}

impl WindowMenu {
    /// What the window's client has not heard yet.
    pub(crate) fn take_input(&mut self) -> Option<MenuInput> {
        let input = MenuInput {
            open: self.open,
            events: std::mem::take(&mut self.events),
            settings: std::mem::take(&mut self.menu.lua),
            reset: std::mem::take(&mut self.reset),
            leave: std::mem::take(&mut self.leave),
        };
        (!input.is_empty()).then_some(input)
    }

    /// It is on the screen, or still sliding out.
    pub(crate) fn shown(&self) -> bool {
        let since = self.menu.changed_at.map_or(f64::MAX, |at| Game::menu_clock() - at);
        self.open || since < CLOSE_S || self.menu.emotes.shown()
    }
}

impl Game {
    /// Runs `f` with the menu, the GUI and the presses of client window `idx`
    /// in the place of the game view's.
    pub(crate) fn with_window_menu<R>(&mut self, idx: usize, in_app: bool, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let own = self.play.as_ref()?.client_guis.get(idx).cloned().flatten();
        let _own = own.map(roblox_editor_engine::gui::client_share);
        self.swap_window_menu(idx, in_app)?;
        let device = self.device.take();
        let before = self.play.as_mut().and_then(|s| s.menu_window.replace(idx));
        let result = f(self);
        self.device = device;
        if let Some(s) = self.play.as_mut() {
            s.menu_window = before;
        }
        self.swap_window_menu(idx, in_app);
        Some(result)
    }

    fn swap_window_menu(&mut self, idx: usize, in_app: bool) -> Option<()> {
        let Self { play, gui, fullscreen, .. } = self;
        let s = play.as_mut()?;
        let win = s.client_windows.get_mut(idx)?;
        let g = &mut s.game;
        std::mem::swap(gui, &mut win.gui);
        std::mem::swap(&mut g.menu, &mut win.menu.menu);
        std::mem::swap(&mut g.menu_open, &mut win.menu.open);
        std::mem::swap(&mut g.menu_events, &mut win.menu.events);
        std::mem::swap(&mut g.reset_request, &mut win.menu.reset);
        std::mem::swap(&mut g.leave_request, &mut win.menu.leave);
        std::mem::swap(&mut g.core_scripts_active, &mut win.core_scripts_active);
        std::mem::swap(&mut g.input, &mut win.pending_input);
        if !in_app {
            std::mem::swap(fullscreen, &mut win.menu.fullscreen);
        }
        Some(())
    }

    /// The client window whose menu is in front (see `with_window_menu`).
    pub(super) fn menu_window(&self) -> Option<&crate::play::ClientWindowState> {
        let s = self.play.as_ref()?;
        s.client_windows.get(s.menu_window?)
    }

    /// The keys pressed in a client window, as `game_keys` hears those of the
    /// game view. Returns those that are left for the game, and the emotes picked.
    pub(crate) fn window_keys(&mut self, taps: Vec<KeyTap>) -> (Vec<KeyTap>, Vec<usize>) {
        use egui::Key;
        let core_scripts = self.play.as_ref().is_some_and(|s| s.game.core_scripts_active);
        if core_scripts || !self.show_core_gui || taps.is_empty() {
            return (taps, Vec::new());
        }
        // (Escape is the menu's; scripts hear it as processed, whatever is open)
        let (escapes, taps): (Vec<_>, Vec<_>) = taps.into_iter().partition(|tap| tap.key == Key::Escape);
        if !escapes.is_empty() {
            self.menu_escape();
        }
        let (mut left, mut picks) = (Vec::new(), Vec::new());
        let keys: Vec<Key> = taps.iter().map(|tap| tap.key).collect();
        if !self.game_menu_keys(&keys) {
            let wheel = self.emotes_open();
            left.extend(taps.into_iter().map(|mut tap| {
                tap.processed |= wheel && crate::game::digit(tap.key);
                tap
            }));
            if keys.contains(&Key::Period) {
                self.toggle_emotes();
            }
            if wheel {
                picks.extend(keys.iter().filter_map(|key| crate::emote_wheel::slot_of(*key)));
            }
        }
        left.extend(escapes.into_iter().map(|mut tap| {
            tap.processed = true;
            tap
        }));
        (left, picks)
    }

    /// Escape on Roblox's own interface: it closes the emotes, else it opens
    /// or closes the menu.
    pub(crate) fn menu_escape(&mut self) {
        if self.emotes_open() {
            self.close_emotes();
        } else {
            self.toggle_game_menu();
        }
    }
}
