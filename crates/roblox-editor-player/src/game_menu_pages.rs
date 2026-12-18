//! Player list, settings, reports and control help for the in-game menu.
use super::*;

impl Game {
    /// Players.lua: a 62 px row per player, 80 apart (Slate, 8 px corners),
    /// headshot 36 at 12,12, display name over @name from x = 60, plus an
    /// Examine button on the right to open the Avatar Inspect menu.
    pub(super) fn menu_people(
        &self,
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
                let d = if s.showing == Side::Client { Some(&self.doc) } else { s.other_doc.as_ref() }?;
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
        for (n, (uid, display, user)) in players.iter().enumerate() {
            let r = Rect::from_min_size(top + Vec2::new(0.0, 80.0 * n as f32), Vec2::new(w, 62.0));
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
                let resp = if interactive {
                    Some(ui.interact(btn, egui::Id::new(("menu_people_inspect", n)), egui::Sense::click()))
                } else {
                    None
                };
                let hovered = resp.as_ref().is_some_and(|r| r.hovered());
                p.rect_filled(btn, CornerRadius::same(6), if hovered { white(0.22) } else { white(0.12) });
                p.text(btn.center(), egui::Align2::CENTER_CENTER, "Examine", btn_f.clone(), Color32::WHITE);
                if resp.is_some_and(|r| r.clicked()) {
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
            return 80.0;
        }
        80.0 * players.len() as f32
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
    ) -> f32 {
        let ctx = ui.ctx().clone();
        // A change just asked for shows at once.
        let now = ctx.input(|i| i.time);
        let live = self.client_settings().unwrap_or(MenuSettings {
            sensitivity: 0.52,
            volume: roblox_editor_engine::audio::master_volume() as f64,
            inverted: false,
            stats: false,
            profiler: false,
        });
        let settings = match self.play.as_ref().and_then(|s| s.game.menu.shown) {
            Some((asked, until)) if now < until => asked,
            _ => live,
        };
        asked.settings = Some(settings);
        let MenuSettings { sensitivity: sens, volume: vol, inverted, stats, profiler } = settings;
        let full = self.fullscreen;
        let label_f = font(&ctx, 16.0 * NOMINAL, Weight::Medium);
        let w = view.width();
        let row = |n: usize| Rect::from_min_size(top + Vec2::new(0.0, 50.0 * n as f32), Vec2::new(w, 50.0));
        let mut n = 0;
        let label = |p: &egui::Painter, n: usize, text: &str| {
            let r = row(n);
            p.text(
                Pos2::new(r.min.x + 10.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                text,
                label_f.clone(),
                Color32::WHITE,
            );
            r
        };
        if let Some(profile) = self.preview_quality {
            // Keep the full track and both touch targets reachable without
            // scrolling, even in short landscape and narrow portrait views.
            let compact = w < 440.0;
            let r = row(n);
            let slider = if compact {
                row(n + 1)
            } else {
                Rect::from_min_max(Pos2::new(r.max.x - 0.6 * w, r.min.y), r.max)
            };
            let level = u32::from(profile.level());
            let kind = MenuSlider::Graphics;
            let selected = self.menu_slider(ui, p, slider, kind, level, interactive).unwrap_or(level);
            if selected != level {
                self.preview_quality = Some(QualityProfile::at(selected as u8));
                ctx.request_repaint();
            }
            label(p, n, "Graphics Quality");
            let right = if compact { r.right() } else { slider.left() };
            p.text(
                Pos2::new(right - 10.0, r.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{selected} / {}", kind.bounds().1),
                label_f.clone(),
                SELECTED,
            );
            n += if compact { 2 } else { 1 };
        }
        // Camera Sensitivity: 10 steps and the value box (60 wide, 20 apart).
        let r = label(p, n, "Camera Sensitivity");
        let step = sensitivity_to_step(sens);
        let slider = Rect::from_min_max(
            Pos2::new(r.max.x - 0.6 * w, r.min.y + 3.0),
            Pos2::new(r.max.x - 80.0, r.max.y - 3.0),
        );
        if let Some(x) = self.menu_slider(ui, p, slider, MenuSlider::Sensitivity, step, interactive) {
            asked.sensitivity = Some(x);
        }
        let tb = Rect::from_min_size(
            Pos2::new(slider.max.x + 10.0, r.center().y - 0.4 * 50.0),
            Vec2::new(60.0, 0.8 * 50.0),
        );
        p.rect_filled(tb, CornerRadius::same(RADIUS as u8), Color32::from_gray(51));
        p.text(
            tb.center(),
            egui::Align2::CENTER_CENTER,
            format!("{:.2}", sens),
            font(&ctx, 18.0 * NOMINAL, Weight::Regular),
            Color32::WHITE,
        );
        n += 1;
        // Volume: MasterVolume × 10 on 10 steps.
        let r = label(p, n, "Volume");
        let level = (vol * 10.0 + 0.5).floor().clamp(0.0, 10.0) as u32;
        let slider = Rect::from_min_max(Pos2::new(r.max.x - 0.6 * w, r.min.y), r.max);
        if let Some(x) = self.menu_slider(ui, p, slider, MenuSlider::Volume, level, interactive) {
            asked.volume = Some(x);
        }
        n += 1;
        let r = label(p, n, "Camera Inverted");
        if let Some(i) = self.menu_selector(ui, p, r, w, "inv", &["Off", "On"], inverted as usize, interactive) {
            asked.inverted = Some(i == 1);
        }
        n += 1;
        let r = label(p, n, "Fullscreen");
        if let Some(i) = self.menu_selector(ui, p, r, w, "full", &["On", "Off"], if full { 0 } else { 1 }, interactive) {
            asked.fullscreen = Some(i == 0);
        }
        n += 1;
        // GameSettings.lua's createPerformanceStatsOptions and
        // createMicroProfilerOptions: On / Off selectors after the graphics
        // rows, for PerformanceStatsVisible and OnScreenProfilerEnabled.
        let r = label(p, n, "Performance Stats");
        if let Some(i) = self.menu_selector(ui, p, r, w, "stats", &["On", "Off"], if stats { 0 } else { 1 }, interactive) {
            asked.stats = Some(i == 0);
        }
        n += 1;
        let r = label(p, n, "Micro Profiler");
        if let Some(i) = self.menu_selector(ui, p, r, w, "micro", &["On", "Off"], if profiler { 0 } else { 1 }, interactive) {
            asked.profiler = Some(i == 0);
        }
        n += 1;
        50.0 * n as f32
    }

    /// The client's UserGameSettings: from its Lua state when it runs on
    /// this thread, else as the gameplay worker published them with the
    /// frame (PlayView.settings).
    pub(crate) fn client_settings(&self) -> Option<MenuSettings> {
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
        let ctx = ui.ctx().clone();
        let arrow_w = if id == MenuSlider::Graphics { 44.0 } else { 32.0 };
        let arrow_w = (r.width() * 0.35).min(arrow_w).max(0.0);
        let less = Rect::from_min_size(Pos2::new(r.min.x, r.min.y), Vec2::new(arrow_w, r.height()));
        let more = Rect::from_min_size(Pos2::new(r.max.x - arrow_w, r.min.y), Vec2::new(arrow_w, r.height()));
        let track_width = (r.width() - (r.width() * 0.7).min(100.0)).max(1.0);
        let steps = Rect::from_center_size(r.center(), Vec2::new(track_width, r.height()));
        let mut out = None;
        for (ar, img, dir) in [(less, LESS, -1i32), (more, MORE, 1)] {
            let resp = ui.interact(ar, ui.id().with(("game_menu_slider", id, dir)), Sense::click());
            let c = if interactive && resp.hovered() { Color32::WHITE } else { ARROW };
            if let Some((tex, _)) = self.gui.texture(&ctx, &mut self.assets, None, img) {
                p.image(
                    tex,
                    Rect::from_center_size(ar.center(), Vec2::splat(30.0)),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    c,
                );
            } else {
                // Standalone offline players may not have Studio's arrow textures.
                let center = ar.center();
                let half = Vec2::new(7.0, 0.0);
                p.line_segment([center - half, center + half], Stroke::new(2.0, c));
                if dir > 0 {
                    let half = Vec2::new(0.0, 7.0);
                    p.line_segment([center - half, center + half], Stroke::new(2.0, c));
                }
            }
            if interactive && resp.clicked() {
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

    /// Utility CreateSelector: the value between Left / Right arrows (18 × 30,
    /// in 32-wide buttons); clicking cycles it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn menu_selector(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        row: Rect,
        w: f32,
        id: &'static str,
        values: &[&str],
        index: usize,
        interactive: bool,
    ) -> Option<usize> {
        let ctx = ui.ctx().clone();
        let r = Rect::from_min_max(Pos2::new(row.max.x - 0.6 * w, row.min.y), row.max);
        let n = values.len();
        let mut out = None;
        let body = ui.interact(r, ui.id().with(("game_menu_sel", id)), Sense::click());
        for (dx, img, dir) in [(0.0, LEFT, n - 1), (r.width() - 32.0, RIGHT, 1)] {
            let ar = Rect::from_min_size(Pos2::new(r.min.x + dx, r.min.y), Vec2::new(32.0, r.height()));
            let resp = ui.interact(ar, ui.id().with(("game_menu_sel_arrow", id, dir)), Sense::click());
            let c = if interactive && resp.hovered() { Color32::WHITE } else { ARROW };
            if let Some((tex, _)) = self.gui.texture(&ctx, &mut self.assets, None, img) {
                p.image(
                    tex,
                    Rect::from_center_size(ar.center(), Vec2::new(18.0, 30.0)),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    c,
                );
            }
            if interactive && resp.clicked() {
                out = Some((index + dir) % n);
            }
        }
        if out.is_none() && interactive && body.clicked() {
            out = Some((index + 1) % n);
        }
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            values[out.unwrap_or(index).min(n - 1)],
            font(&ctx, 22.0 * NOMINAL, Weight::Regular),
            Color32::WHITE,
        );
        out
    }

    /// ReportAbuseMenuContainerPage: what to report, then Submit (a test
    /// session sends nothing).
    pub(super) fn menu_report(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        view: Rect,
        top: Pos2,
        interactive: bool,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> f32 {
        let ctx = ui.ctx().clone();
        let w = view.width();
        let label_f = font(&ctx, 16.0 * NOMINAL, Weight::Medium);
        let rows = [
            ("Game or Player?", "Experience"),
            ("Which Player?", "Choose One"),
            ("Type Of Abuse", "Choose One"),
            ("Short Description (Optional)", ""),
        ];
        for (n, (name, value)) in rows.iter().enumerate() {
            let r = Rect::from_min_size(top + Vec2::new(0.0, 50.0 * n as f32), Vec2::new(w, 50.0));
            p.text(
                Pos2::new(r.min.x + 10.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                *name,
                label_f.clone(),
                Color32::WHITE,
            );
            // DropDownFrame: ControlInputBackground (Slate), Divider stroke.
            let d = Rect::from_min_size(
                Pos2::new(r.max.x - 0.6 * w, r.center().y - 20.0),
                Vec2::new(0.6 * w, 40.0),
            );
            p.rect_filled(d, CornerRadius::same(RADIUS as u8), SLATE);
            p.rect_stroke(
                d,
                CornerRadius::same(RADIUS as u8),
                Stroke::new(1.0, white(DIVIDER_A)),
                egui::StrokeKind::Inside,
            );
            let dim = n == 1;
            p.text(
                Pos2::new(d.min.x + 12.0, d.center().y),
                egui::Align2::LEFT_CENTER,
                *value,
                font(&ctx, 22.0 * NOMINAL, Weight::Regular),
                white(if dim { 0.5 } else { 1.0 }),
            );
            if n < 3 {
                roblox_editor_engine::ti::paint(
                    p,
                    Rect::from_center_size(Pos2::new(d.max.x - 20.0, d.center().y), Vec2::splat(18.0)),
                    "chevron-down",
                    white(0.7),
                );
            }
        }
        let y = top.y + 50.0 * rows.len() as f32 + 20.0;
        let r = Rect::from_min_size(Pos2::new(view.center().x - 100.0, y), Vec2::new(200.0, 48.0));
        self.menu_button(ui, p, r, "submit", "Submit", None, 22.0 * NOMINAL, interactive, rects);
        y + 48.0 - top.y
    }

    /// Help.lua (keyboard): groups of action / key rows, 42 tall, 2 apart,
    /// on BackgroundUIDefault with 3 px corners, three columns.
    pub(super) fn menu_help(&self, ctx: &egui::Context, p: &egui::Painter, top: Pos2, w: f32) -> f32 {
        let groups: [(&str, &[(&str, &str)]); 5] = [
            (
                "Character Movement",
                &[
                    ("Move Forward", "W/Up Arrow"),
                    ("Move Backward", "S/Down Arrow"),
                    ("Move Left", "A/Left Arrow"),
                    ("Move Right", "D/Right Arrow"),
                    ("Jump", "Space"),
                ],
            ),
            (
                "Accessories",
                &[
                    ("Equip Tools", "1,2,3..."),
                    ("Unequip Tools", "1,2,3..."),
                    ("Drop Tool", "Backspace"),
                    ("Use Tool", "Left Mouse Button"),
                ],
            ),
            (
                "Misc",
                &[
                    ("UI Selection Toggle", "\\"),
                    ("Screenshot", "Alt + 1"),
                    ("Record Video", "F12"),
                    ("Dev Console", "F9"),
                    ("Mouselock", "Shift"),
                    ("Graphics Level", "F10"),
                    ("Fullscreen", "F11"),
                    ("Perf. Stats", "Ctrl + Shift + F7"),
                ],
            ),
            (
                "Camera Movement",
                &[
                    ("Rotate", "Right Mouse Button"),
                    ("Zoom In/Out", "Mouse Wheel"),
                    ("Zoom In", "I"),
                    ("Zoom Out", "O"),
                ],
            ),
            ("Menu Items", &[("Roblox Menu", "Esc"), ("Backpack", "~"), ("Playerlist", "Tab"), ("Chat", "/")]),
        ];
        let gap = 10.0; // PC_TABLE_SPACING
        let col_w = (w - 2.0 * gap) / 3.0;
        let title_f = font(ctx, 14.0, Weight::Medium);
        let text_f = font(ctx, 14.0, Weight::Regular);
        let mut bottom: f32 = 0.0;
        let mut col_y = [0.0f32; 3];
        for (n, (title, rows)) in groups.iter().enumerate() {
            // Character Movement, Accessories, Misc across; Camera Movement
            // under the first, Menu Items under the second (rowOffset 50).
            let col = n % 3;
            let y = if n < 3 { 0.0 } else { col_y[col] + 50.0 };
            let x = top.x + col as f32 * (col_w + gap);
            p.text(
                Pos2::new(x + 10.0, top.y + y + 15.0),
                egui::Align2::LEFT_CENTER,
                *title,
                title_f.clone(),
                Color32::WHITE,
            );
            let mut ry = top.y + y + 30.0;
            for (action, keys) in rows.iter() {
                let r = Rect::from_min_size(Pos2::new(x, ry), Vec2::new(col_w, 42.0));
                p.rect_filled(r, CornerRadius::same(3), FLINT);
                p.text(
                    Pos2::new(r.min.x + 10.0, r.center().y),
                    egui::Align2::LEFT_CENTER,
                    *action,
                    title_f.clone(),
                    Color32::WHITE,
                );
                p.text(
                    Pos2::new(r.min.x + col_w * 0.5 - 4.0, r.center().y),
                    egui::Align2::LEFT_CENTER,
                    *keys,
                    text_f.clone(),
                    Color32::WHITE,
                );
                ry += 44.0;
            }
            col_y[col] = ry - top.y;
            bottom = bottom.max(ry - top.y);
        }
        bottom
    }
}
