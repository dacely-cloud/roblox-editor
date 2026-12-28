//! Player list, settings and control help for the in-game menu.
use super::*;

/// The People page: its heading, and from one player's row to the next.
const HEADING: f32 = 58.0;
const ROW: f32 = 70.0;

impl Game {
    /// The players in this server, a row each, with a button to look at the
    /// avatar.
    pub(super) fn menu_people(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        top: Pos2,
        w: f32,
        interactive: bool,
        asked: &mut Asked,
    ) -> f32 {
        let ctx = ui.ctx().clone();
        let players: Vec<(i64, String, String)> = self
            .play
            .as_ref()
            .and_then(|s| {
                let d = match self.menu_window() {
                    Some(win) => &win.doc,
                    None if s.showing == Side::Client => &self.doc,
                    None => s.other_doc.as_ref()?,
                };
                let ps = d.find_child(d.dom.root_ref(), "Players")?;
                Some(
                    d.dom
                        .get_by_ref(ps)?
                        .children()
                        .iter()
                        .filter_map(|c| d.dom.get_by_ref(*c))
                        .filter(|i| i.class == "Player")
                        .map(|i| {
                            let uid = match i.properties.get(&rbx_dom_weak::ustr("UserId")) {
                                Some(Variant::Int64(n)) => *n,
                                Some(Variant::Int32(n)) => *n as i64,
                                _ => 0,
                            };
                            let display = match i.properties.get(&rbx_dom_weak::ustr("DisplayName")) {
                                Some(Variant::String(t)) if !t.is_empty() => t.clone(),
                                _ => i.name.clone(),
                            };
                            (uid, display, i.name.clone())
                        })
                        .collect(),
                )
            })
            .unwrap_or_default();
        let name_f = font(&ctx, 18.0, Weight::Medium);
        let user_f = font(&ctx, 14.0, Weight::Regular);
        let btn_f = font(&ctx, 14.0, Weight::Medium);
        let mut inspect_uid: Option<i64> = None;
        p.text(
            top + Vec2::new(12.0, HEADING / 2.0),
            egui::Align2::LEFT_CENTER,
            "In this server",
            font(&ctx, 20.0, Weight::Bold),
            Color32::WHITE,
        );
        let top = top + Vec2::new(0.0, HEADING);
        for (n, (uid, display, user)) in players.iter().enumerate() {
            let r = Rect::from_min_size(top + Vec2::new(0.0, ROW * n as f32), Vec2::new(w, 62.0));
            p.rect_filled(r, CornerRadius::same(RADIUS as u8), SLATE);
            let head = Rect::from_min_size(r.min + Vec2::new(12.0, 12.0), Vec2::splat(36.0));
            p.circle_filled(head.center(), 18.0, FLINT);
            p.text(
                head.center(),
                egui::Align2::CENTER_CENTER,
                display.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default(),
                font(&ctx, 18.0, Weight::Bold),
                Color32::WHITE,
            );
            p.text(
                Pos2::new(r.min.x + 60.0, r.center().y - 10.0),
                egui::Align2::LEFT_CENTER,
                display,
                name_f.clone(),
                Color32::WHITE,
            );
            p.text(
                Pos2::new(r.min.x + 60.0, r.center().y + 12.0),
                egui::Align2::LEFT_CENTER,
                format!("@{user}"),
                user_f.clone(),
                Color32::from_rgb(162, 162, 162),
            );
            if *uid != 0 && w >= 240.0 {
                let btn = Rect::from_min_size(
                    Pos2::new(r.max.x - 108.0, r.center().y - 16.0),
                    Vec2::new(96.0, 32.0),
                );
                let (hovered, clicked) = self.menu_hit(ui, p, btn, ("inspect", n), interactive);
                p.rect_filled(btn, CornerRadius::same(6), if hovered { white(0.22) } else { white(0.12) });
                p.text(btn.center(), egui::Align2::CENTER_CENTER, "Examine", btn_f.clone(), Color32::WHITE);
                if clicked {
                    inspect_uid = Some(*uid);
                }
            }
        }
        if let Some(uid) = inspect_uid {
            asked.inspect_user = Some(uid);
        }
        if players.is_empty() {
            p.text(
                top + Vec2::new(w / 2.0, 40.0),
                egui::Align2::CENTER_CENTER,
                "No one else is here",
                name_f,
                white(0.7),
            );
            return HEADING + ROW;
        }
        HEADING + ROW * players.len() as f32
    }

    /// GameSettings.lua rows (Utility AddNewRow, 50 tall): the label on the
    /// left 40%, the control on the right 60%.
    pub(super) fn menu_settings(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        view: Rect,
        top: Pos2,
        interactive: bool,
        asked: &mut Asked,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> f32 {
        let ctx = ui.ctx().clone();
        // A change just asked for shows at once.
        let now = ctx.input(|i| i.time);
        let live = self.client_settings().unwrap_or(MenuSettings {
            sensitivity: 0.52,
            volume: roblox_editor_engine::audio::master_volume() as f64,
            inverted: false,
            shift_lock: false,
            stats: false,
            profiler: false,
        });
        let settings = match self.play.as_ref().and_then(|s| s.game.menu.shown) {
            Some((asked, until)) if now < until => asked,
            _ => live,
        };
        asked.settings = Some(settings);
        let MenuSettings { sensitivity: sens, volume: vol, inverted, shift_lock, stats, profiler } = settings;
        let full = self.fullscreen;
        let label_f = font(&ctx, 16.0, Weight::Medium);
        let head_f = font(&ctx, 20.0, Weight::Bold);
        let w = view.width();
        // Where the next row goes, below `top`.
        let mut y = 0.0;
        // Sections as Roblox's menu has them, a line between two.
        let mut head = |y: &mut f32, text: &str| {
            if *y > 0.0 {
                let line = top.y + *y + 4.0;
                p.hline(top.x + 10.0..=top.x + w - 10.0, line, Stroke::new(1.0, white(0.15)));
                *y += 8.0;
            }
            p.text(top + Vec2::new(10.0, *y + 22.0), egui::Align2::LEFT_CENTER, text, head_f.clone(), Color32::WHITE);
            *y += 40.0;
        };
        // A 50 px row: its label, then its control on the right 60%.
        let label = |y: &mut f32, text: &str| {
            let r = Rect::from_min_size(top + Vec2::new(0.0, *y), Vec2::new(w, 50.0));
            let room = Rect::from_min_max(r.min, Pos2::new(r.max.x - 0.6 * w - 4.0, r.max.y));
            let text = p.layout(text.to_string(), label_f.clone(), white(0.9), room.width() - 10.0);
            p.galley(Pos2::new(r.min.x + 10.0, r.center().y - text.size().y / 2.0), text, white(0.9));
            *y += 50.0;
            r
        };
        head(&mut y, "Audio");
        // MasterVolume × 10 on 10 steps.
        let r = label(&mut y, "Volume");
        let level = (vol * 10.0 + 0.5).floor().clamp(0.0, 10.0) as u32;
        let slider = Rect::from_min_max(Pos2::new(r.max.x - 0.6 * w, r.min.y), r.max);
        rects.insert("volume", slider);
        asked.volume = self.menu_slider(ui, p, slider, MenuSlider::Volume, level, interactive);
        head(&mut y, "Display & Graphics");
        if let Some(profile) = self.preview_quality {
            // Keep the full track and both touch targets reachable without
            // scrolling, even in short landscape and narrow portrait views.
            let level = u32::from(profile.level());
            let kind = MenuSlider::Graphics;
            let r = label(&mut y, "Graphics Quality");
            let slider = if w < 440.0 {
                y += 50.0;
                r.translate(Vec2::new(0.0, 50.0))
            } else {
                Rect::from_min_max(Pos2::new(r.max.x - 0.6 * w, r.min.y), r.max)
            };
            rects.insert("graphics", slider);
            let selected = self.menu_slider(ui, p, slider, kind, level, interactive);
            if let Some(selected) = selected {
                self.choose_quality(selected as u8);
                ctx.request_repaint();
            }
            let selected = selected.unwrap_or(level);
            p.text(
                Pos2::new(if w < 440.0 { r.right() } else { slider.left() } - 10.0, r.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{selected} / {}", kind.bounds().1),
                label_f.clone(),
                SELECTED,
            );
        }
        // GameSettings.lua's createPerformanceStatsOptions and
        // createMicroProfilerOptions set PerformanceStatsVisible and
        // OnScreenProfilerEnabled.
        for (id, text, on) in [("full", "Fullscreen", full), ("stats", "Performance Stats", stats), ("micro", "Micro Profiler", profiler)] {
            let r = label(&mut y, text);
            if let Some(on) = self.menu_switch(ui, p, r, w, id, on, interactive, rects) {
                match id {
                    "full" => asked.fullscreen = Some(on),
                    "stats" => asked.stats = Some(on),
                    _ => asked.profiler = Some(on),
                }
            }
        }
        head(&mut y, "Camera");
        // 10 steps and the value beside them (60 wide).
        let r = label(&mut y, "Camera Sensitivity");
        let slider = Rect::from_min_max(
            Pos2::new(r.max.x - 0.6 * w, r.min.y + 3.0),
            Pos2::new(r.max.x - 60.0, r.max.y - 3.0),
        );
        rects.insert("sensitivity", slider);
        asked.sensitivity = self.menu_slider(ui, p, slider, MenuSlider::Sensitivity, sensitivity_to_step(sens), interactive);
        p.text(
            Pos2::new(r.max.x - 28.0, r.center().y),
            egui::Align2::CENTER_CENTER,
            format!("{sens:.2}"),
            font(&ctx, 18.0 * NOMINAL, Weight::Regular),
            Color32::WHITE,
        );
        let r = label(&mut y, "Camera Inverted");
        asked.inverted = self.menu_switch(ui, p, r, w, "inv", inverted, interactive, rects);
        let r = label(&mut y, "Shift Lock Switch");
        asked.shift_lock = self.menu_switch(ui, p, r, w, "shift", shift_lock, interactive, rects);
        y
    }

    /// The client's UserGameSettings: from its Lua state when it runs on
    /// this thread, else as the gameplay worker published them with the
    /// frame (PlayView.settings).
    pub(crate) fn client_settings(&self) -> Option<MenuSettings> {
        if let Some(win) = self.menu_window() {
            return win.settings;
        }
        self.play_side_lua(Side::Client)
            .and_then(user_game_settings)
            .or_else(|| self.play.as_ref()?.presentation.as_ref()?.settings)
    }

    /// Utility CreateNewSlider: Less / More arrows (32 wide) round `steps`
    /// bars 24 tall and 4 apart, IGM_Selected up to the value, Flint after;
    /// the end bars rounded. Returns a new value when clicked.
    pub(super) fn menu_slider(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        r: Rect,
        id: MenuSlider,
        value: u32,
        interactive: bool,
    ) -> Option<u32> {
        let (_, count) = id.bounds();
        let arrow_w = if id == MenuSlider::Graphics { 44.0 } else { 32.0 };
        let arrow_w = (r.width() * 0.35).min(arrow_w).max(0.0);
        let less = Rect::from_min_size(Pos2::new(r.min.x, r.min.y), Vec2::new(arrow_w, r.height()));
        let more = Rect::from_min_size(Pos2::new(r.max.x - arrow_w, r.min.y), Vec2::new(arrow_w, r.height()));
        let track_width = (r.width() - (r.width() * 0.7).min(100.0)).max(1.0);
        let steps = Rect::from_center_size(r.center(), Vec2::new(track_width, r.height()));
        let mut out = None;
        for (ar, icon, dir) in [(less, "minus", -1i32), (more, "plus", 1)] {
            let (hovered, clicked) = self.menu_hit(ui, p, ar, ("slider", id, dir), interactive);
            let c = if hovered { Color32::WHITE } else { ARROW };
            p.circle_stroke(ar.center(), 10.0, Stroke::new(1.5, c));
            roblox_editor_engine::ti::paint(p, Rect::from_center_size(ar.center(), Vec2::splat(15.0)), icon, c);
            if clicked {
                out = Some(id.step(value, dir));
            }
        }
        let sw = steps.width() / count as f32;
        let gap = (sw * 0.25).min(4.0);
        let resp = ui.interact(steps, ui.id().with(("game_menu_steps", id)), Sense::click_and_drag());
        if interactive && (resp.clicked() || resp.dragged()) {
            if let Some(q) = resp.interact_pointer_pos() {
                let i = ((q.x - steps.min.x) / sw).floor() + 1.0;
                out = Some(i.clamp(1.0, count as f32) as u32);
            }
        }
        let shown = out.unwrap_or(value);
        for i in 1..=count {
            let b = Rect::from_min_size(
                Pos2::new(steps.min.x + (i - 1) as f32 * sw + gap / 2.0, steps.center().y - 12.0),
                Vec2::new(sw - gap, 24.0),
            );
            let c = if i <= shown { SELECTED } else { FLINT };
            let cr = match i {
                1 => CornerRadius { nw: RADIUS as u8, sw: RADIUS as u8, ne: 0, se: 0 },
                i if i == count => CornerRadius { nw: 0, sw: 0, ne: RADIUS as u8, se: RADIUS as u8 },
                _ => CornerRadius::ZERO,
            };
            p.rect_filled(b, cr, c);
        }
        out
    }

    /// A setting that is on or off; clicking anywhere on it turns it.
    #[allow(clippy::too_many_arguments)]
    fn menu_switch(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        row: Rect,
        w: f32,
        id: &'static str,
        on: bool,
        interactive: bool,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> Option<bool> {
        let ctx = ui.ctx().clone();
        let r = Rect::from_min_max(Pos2::new(row.max.x - 0.6 * w, row.min.y + 2.0), Pos2::new(row.max.x, row.max.y - 2.0));
        rects.insert(id, r);
        let (hovered, clicked) = self.menu_hit(ui, p, r, ("switch", id), interactive);
        let c = if hovered { Color32::WHITE } else { ARROW };
        for (x, icon) in [(r.min.x + 16.0, "chevron-left"), (r.max.x - 16.0, "chevron-right")] {
            roblox_editor_engine::ti::paint(p, Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::splat(22.0)), icon, c);
        }
        let shown = on != clicked;
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            if shown { "On" } else { "Off" },
            font(&ctx, 22.0 * NOMINAL, Weight::Regular),
            Color32::WHITE,
        );
        clicked.then_some(shown)
    }

    /// What the keys, the controller or the fingers do, in groups side by
    /// side as far as the width allows: only what this player answers to.
    pub(super) fn menu_help_touch(
        &self,
        ctx: &egui::Context,
        p: &egui::Painter,
        view: Rect,
        top: Pos2,
        w: f32,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> f32 {
        const ITEMS: [(&str, &str, &str, &str); 6] = [
            ("help.zoom", "zoom-in", "Zoom in/out", "Pinch with two fingers"),
            ("help.rotate", "rotate", "Rotate camera", "Drag on screen"),
            ("help.tool", "hand-click", "Use tool", "Tap screen"),
            ("help.move", "arrows-move", "Move", "Drag thumbstick"),
            ("help.jump", "arrow-up", "Jump", "Tap jump button"),
            ("help.equip", "backpack", "Equip/Unequip Tools", "Tap hotbar slot"),
        ];
        let cols: usize = if w >= 420.0 { 2 } else { 1 };
        let gap = 10.0;
        let card_w = ((w - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(120.0);
        let card_h = 62.0;
        let title_f = font(ctx, 15.0, Weight::Medium);
        let sub_f = font(ctx, 12.5, Weight::Regular);
        let mut bottom: f32 = 0.0;

        for (i, (key, icon, title, desc)) in ITEMS.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let x = top.x + col as f32 * (card_w + gap);
            let y = top.y + 4.0 + row as f32 * (card_h + gap);
            let card = Rect::from_min_size(Pos2::new(x, y), Vec2::new(card_w, card_h));
            rects.insert(*key, card);
            let card_clip = view.intersect(card);
            if card_clip.is_positive() {
                let cp = p.with_clip_rect(card_clip);
                cp.rect_filled(card, CornerRadius::same(6), FLINT);
                let badge = Rect::from_min_size(
                    Pos2::new(card.min.x + 11.0, card.center().y - 19.0),
                    Vec2::splat(38.0),
                );
                cp.rect_filled(badge, CornerRadius::same(8), SLATE);
                roblox_editor_engine::ti::paint(
                    &cp,
                    Rect::from_center_size(badge.center(), Vec2::splat(22.0)),
                    icon,
                    Color32::WHITE,
                );
                let text_left = badge.max.x + 12.0;
                let text_clip = card_clip.intersect(Rect::from_min_max(
                    Pos2::new(text_left, card.min.y),
                    Pos2::new((card.max.x - 10.0).max(text_left), card.max.y),
                ));
                if text_clip.is_positive() {
                    let tp = p.with_clip_rect(text_clip);
                    tp.text(
                        Pos2::new(text_left, card.center().y - 9.0),
                        egui::Align2::LEFT_CENTER,
                        *title,
                        title_f.clone(),
                        Color32::WHITE,
                    );
                    tp.text(
                        Pos2::new(text_left, card.center().y + 10.0),
                        egui::Align2::LEFT_CENTER,
                        *desc,
                        sub_f.clone(),
                        white(SECONDARY_A),
                    );
                }
            }
            bottom = bottom.max(card.max.y - top.y + 4.0);
        }
        bottom
    }

    pub(super) fn menu_help(&self, ctx: &egui::Context, p: &egui::Painter, top: Pos2, w: f32) -> f32 {
        type Group = (&'static str, &'static [(&'static str, &'static str)]);
        const KEYS: &[Group] = &[
            (
                "Character Movement",
                &[
                    ("Move Forward", "W / Up"),
                    ("Move Backward", "S / Down"),
                    ("Move Left", "A / Left"),
                    ("Move Right", "D / Right"),
                    ("Jump", "Space"),
                ],
            ),
            (
                "Tools",
                &[
                    ("Equip or Unequip", "1 to 9, 0"),
                    ("Use Tool", "Left Mouse Button"),
                    ("Drop Tool", "Backspace"),
                    ("Inventory", "`"),
                ],
            ),
            (
                "Menus",
                &[
                    ("This Menu", "Esc"),
                    ("Leaderboard", "Tab"),
                    ("Chat", "/"),
                    ("Emotes", "."),
                    ("Performance Stats", "Ctrl + Shift + F7"),
                    ("Micro Profiler", "Ctrl + F6"),
                ],
            ),
            (
                "Camera Movement",
                &[
                    ("Rotate", "Right Mouse Button"),
                    ("Zoom", "Mouse Wheel"),
                    ("Zoom In", "I"),
                    ("Zoom Out", "O"),
                    ("Mouse Lock, if on", "Shift"),
                ],
            ),
        ];
        const PAD: &[Group] = &[
            ("Character Movement", &[("Move", "Left Stick"), ("Jump", "A")]),
            ("Camera Movement", &[("Rotate", "Right Stick"), ("Zoom", "Press Right Stick")]),
            ("Tools", &[("Next or Previous Tool", "RB / LB"), ("Use Tool", "RT")]),
            ("Menus", &[("This Menu", "Start"), ("Select on the Screen", "Select"), ("Back", "B")]),
        ];
        let pad = self.play.as_ref().is_some_and(|s| s.game.menu.pad);
        let groups = if pad {
            PAD
        } else {
            KEYS
        };
        let gap = 10.0; // PC_TABLE_SPACING
        let columns = ((w + gap) / 250.0).floor().clamp(1.0, 3.0) as usize;
        let col_w = (w - (columns - 1) as f32 * gap) / columns as f32;
        let title_f = font(ctx, 14.0, Weight::Medium);
        let text_f = font(ctx, 14.0, Weight::Regular);
        let mut ends = [0.0f32; 3];
        for (title, rows) in groups {
            // Each group goes under the shortest column so far.
            let col = (0..columns).min_by(|a, b| ends[*a].total_cmp(&ends[*b])).unwrap_or(0);
            let x = top.x + col as f32 * (col_w + gap);
            let mut y = top.y + ends[col];
            p.text(Pos2::new(x + 10.0, y + 15.0), egui::Align2::LEFT_CENTER, *title, title_f.clone(), Color32::WHITE);
            y += 30.0;
            for (action, keys) in *rows {
                let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(col_w, 36.0));
                p.rect_filled(r, CornerRadius::same(3), FLINT);
                p.text(Pos2::new(r.min.x + 10.0, r.center().y), egui::Align2::LEFT_CENTER, *action, title_f.clone(), Color32::WHITE);
                p.text(Pos2::new(r.max.x - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, *keys, text_f.clone(), white(0.8));
                y += 38.0;
            }
            ends[col] = y - top.y + 12.0;
        }
        ends.into_iter().fold(0.0, f32::max)
    }
}
