//! DragDetector drags in Play: the mouse (play_game's pointer and button
//! events) and every finger on the world, each with a drag of its own, drive domains/world_drag.rs on the server, and the dragging
//! client fires its own DragStart / DragContinue / DragEnd first, with the
//! same arguments (Studio 0.705: the client's events come before the
//! server's). DragContinue goes out once per cursor move.

use super::game::{FingerPhase, WorldFinger};
use super::*;
use roblox_editor_engine::runtime::domains::world::drag::{self, Hand};

/// Where a drag runs.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Runs {
    /// On the server, or at a guest's host; the client fires its events first.
    Server,
    /// Nowhere: the server refused it. The client fires its events all the same.
    Refused,
    /// On this client alone (DragDetector.RunLocally).
    Client,
}

#[derive(Clone, Copy)]
pub(super) struct Active {
    /// The detector and the part it drags in the client's DataModel.
    det: Ref,
    part: Ref,
    runs: Runs,
    last: (Vec3, Vec3),
    view: Xform,
}

/// What the dragging client tells its server of a drag.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum DragStep {
    /// A press on `part` at `hit`, whose face has `normal`.
    Start { part: Ref, hit: Vec3, normal: Vec3, at: Cursor },
    Move(Cursor),
    End,
}

/// The cursor's ray, the camera's CFrame, whether the mode key is down and
/// whether the cursor is a finger.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Cursor {
    pub origin: Vec3,
    pub dir: Vec3,
    pub view: Xform,
    pub mode: bool,
    pub touch: bool,
}

impl Cursor {
    fn on<T>(&self, f: impl FnOnce(&drag::Pointing) -> T) -> T {
        let ray = drag::cursor_ray(self.origin, self.dir);
        f(&drag::Pointing { ray: &ray, view: self.view, mode: self.mode, touch: self.touch })
    }
}

fn face_normal(d: &Document, part: Ref, p: Vec3) -> Vec3 {
    let Some(x) = roblox_editor_render::scene::xform_of(d, part) else { return Vec3::Y };
    let h = roblox_editor_render::scene::vec3_of(d.prop(part, "Size")).unwrap_or(Vec3::ONE) * 0.5;
    let l = x.rot.transpose() * (p - x.pos) / h.max(Vec3::splat(1e-4));
    let a = l.abs();
    if a.x >= a.y && a.x >= a.z {
        x.rot.x_axis * l.x.signum()
    } else if a.y >= a.z {
        x.rot.y_axis * l.y.signum()
    } else {
        x.rot.z_axis * l.z.signum()
    }
}

/// One step of `hand`'s drag in the world `rt` runs.
fn run_drag(rt: &Runtime, hand: Hand, step: DragStep) -> bool {
    match step {
        DragStep::Start { part, hit, normal, at } => {
            at.on(|at| drag::start(&rt.lua, part, hand, at, hit, normal)).ok().flatten().is_some()
        }
        DragStep::Move(at) => at.on(|at| drag::motion(&rt.lua, hand, at)).is_ok(),
        DragStep::End => drag::end(&rt.lua, hand).is_ok(),
    }
}

impl Game {
    fn drag_c(&self, server: Ref) -> Option<Ref> {
        self.play.as_ref()?.map.s2c.get(&server).copied()
    }

    fn drag_s(&self, side: Side, r: Ref) -> Option<Ref> {
        match side {
            Side::Server => Some(r),
            Side::Client => self.play.as_ref()?.map.c2s.get(&r).copied(),
        }
    }

    /// The client camera's CFrame (the server is in front, the client's
    /// DataModel is `other_doc`).
    pub(super) fn client_view(&self, fallback: (Vec3, Vec3)) -> Xform {
        let cam = self.play.as_ref().and_then(|s| s.other_doc.as_ref()).and_then(|d| {
            let ws = d.workspace()?;
            let c = match d.prop(ws, "CurrentCamera")? {
                Variant::Ref(c) if c.is_some() => c,
                _ => return None,
            };
            roblox_editor_render::scene::xform_of(d, c)
        });
        cam.unwrap_or_else(|| roblox_editor_engine::ltypes::look_at(fallback.0, fallback.0 + fallback.1, Vec3::Y))
    }

    /// Whether a key that switches the client's detector `det` to its second
    /// mode is held (a finger has none).
    fn drag_mode(&self, det: Ref) -> bool {
        let Some(s) = self.play.as_ref() else { return false };
        let (Some(cd), Some(w)) = (s.other_doc.as_ref(), s.client.as_ref().and_then(|c| c.world.as_ref())) else { return false };
        let [key, button] = drag::mode_keys(cd, det);
        w.keys_down.contains(key.as_str()) || w.input.gamepads.iter().flatten().any(|pad| pad.held.contains(&button.as_str()))
    }

    /// The enabled DragDetector in reach that a press on `part` (a `side`
    /// ref) takes, as the client has them: the detector and the part.
    pub(super) fn drag_detector_under(&self, side: Side, part: Ref) -> Option<(Ref, Ref)> {
        let s = self.play.as_ref()?;
        let cd = s.other_doc.as_ref()?;
        let part = match side {
            Side::Server => self.drag_c(part)?,
            Side::Client => part,
        };
        let det = drag::detector_for(cd, part)?;
        let reach = roblox_editor_render::scene::f32_of(cd.prop(det, "MaxActivationDistance")).unwrap_or(32.0);
        let near = self
            .character_pos_for_drag()
            .zip(roblox_editor_render::scene::xform_of(cd, part))
            .is_none_or(|(at, x)| (x.pos - at).length() <= reach);
        near.then_some((det, part))
    }

    /// The cursor over a detector, or while it drags: CursorIcon and
    /// ActivatedCursorIcon of UIDragDetectors, DragDetectors and
    /// ClickDetectors. Without one a DragDetector has its own cursors and a
    /// ClickDetector the hand.
    pub(super) fn detector_cursor(&mut self, pointer: Option<super::game::Pointer>) {
        let Some(s) = self.play.as_ref() else { return };
        let Some(cd) = s.other_doc.as_ref() else { return };
        let icon = |det: Ref, held: bool| {
            super::game::cursor_property(cd, det, if held { "ActivatedCursorIcon" } else { "CursorIcon" })
        };
        let dragged = s.game.drags.get(&None).or_else(|| s.game.drags.values().next()).map(|a| a.det);
        let on_gui = || {
            let sh = roblox_editor_engine::gui::share();
            let held = sh.buttons[0];
            sh.hovered.iter().filter_map(|o| cd.dom.get_by_ref(*o)).flat_map(|o| o.children()).find_map(|c| {
                let detector = cd.class_of(*c).is_some_and(|k| k == "UIDragDetector")
                    && !matches!(cd.prop(*c, "Enabled"), Some(Variant::Bool(false)));
                detector.then(|| icon(*c, held)).flatten()
            })
        };
        let under = pointer.and_then(|p| p.hit.map(|(r, _)| (p.side, r))).and_then(|(side, r)| self.drag_detector_under(side, r));
        let click = s.game.hover_detector.and_then(|(det, client)| if client { Some(det) } else { self.drag_c(det) });
        let image = match dragged {
            Some(det) => Some(icon(det, true).unwrap_or_else(|| roblox_editor_engine::mouse_lock::DRAG_HELD.into())),
            None => on_gui()
                .or_else(|| {
                    let p = pointer?;
                    let (part, at) = p.click?;
                    let part = if p.side == Side::Client { part } else { self.drag_c(part)? };
                    super::game::hover_icon(cd, part, at, self.character_pos_for_drag())
                })
                .or_else(|| under.map(|(det, _)| icon(det, false).unwrap_or_else(|| roblox_editor_engine::mouse_lock::DRAG_HOVER.into())))
                .or_else(|| click.and_then(|det| icon(det, false))),
        };
        let clickable = dragged.is_some() || under.is_some();
        if let Some(s) = self.play.as_mut() {
            s.game.clickable |= clickable;
            s.game.detector_icon = image;
        }
    }

    /// Fires a drag event of the client's detector `det`.
    fn drag_client_event(&mut self, det: Ref, ev: &str, at: &Cursor, hit: Option<(Xform, Ref)>) {
        let Some(player) = self.play.as_ref().and_then(|s| self.drag_c(s.player)) else { return };
        let ray = drag::cursor_ray(at.origin, at.dir);
        self.with_side(Side::Client, |rt, _, _| {
            if let Ok(args) = drag::event_args(&rt.lua, ev, player, &ray, at.view, hit, at.mode) {
                rt.fire(det, ev, args);
            }
        });
    }

    /// One step of a RunLocally drag, all on the client.
    fn client_drag(&mut self, finger: Option<u32>, step: DragStep) -> bool {
        let Some(player) = self.play.as_ref().and_then(|s| self.drag_c(s.player)) else { return false };
        self.with_side(Side::Client, |rt, _, _| run_drag(rt, Hand { player, finger }, step)).unwrap_or(false)
    }

    /// Mouse button 1 presses, moves and releases for DragDetectors, and the
    /// fingers on the world: one put down on a detector grabs it at once.
    pub(super) fn drag_detectors(&mut self, buttons: &[(u8, bool)], fingers: &[WorldFinger]) {
        self.drag_with_fingers(fingers);
        let Some(s) = self.play.as_ref() else { return };
        // A finger moves the pointer, and its tap and long press are button 1 as
        // well. They grab nothing: the finger did when it landed, or it landed
        // elsewhere.
        let touched = !fingers.is_empty() || s.game.drags.keys().any(Option::is_some);
        let pointer = s.game.last_pointer.filter(|_| !touched);
        let mut edges = buttons.iter().filter_map(|(b, down)| (*b == 1 && !(*down && touched)).then_some(*down)).peekable();
        if edges.peek().is_none() {
            self.drag_detector_step(None, pointer, false, false);
        } else {
            for down in edges {
                self.drag_detector_step(None, pointer, down, !down);
            }
        }
    }

    /// The drags of the fingers. A dragging finger's touch events are the
    /// detector's (gameProcessedEvent), so the camera stays where it is; the
    /// others go on as they do.
    fn drag_with_fingers(&mut self, fingers: &[WorldFinger]) {
        let mut dragging = Vec::new();
        for finger in fingers {
            let id = Some(finger.id);
            let held = |game: &Self| game.play.as_ref().is_some_and(|s| s.game.drags.contains_key(&id));
            if finger.phase == FingerPhase::Began {
                self.drag_detector_step(id, None, false, true);
                let pointer = self.pointer_hits(finger.pointer);
                self.drag_detector_step(id, Some(pointer), true, false);
            } else if held(self) {
                // (what it dragged may be gone by now: the finger stays the detector's)
                dragging.push(finger.id);
                self.drag_detector_step(id, Some(finger.pointer), false, finger.phase == FingerPhase::Ended);
            }
            if held(self) {
                dragging.push(finger.id);
            }
        }
        if dragging.is_empty() {
            return;
        }
        // (a tap, pan or swipe names no finger: it is theirs while no other is down)
        let alone = fingers.iter().all(|f| dragging.contains(&f.id));
        if let Some(s) = self.play.as_mut() {
            for (event, processed) in &mut s.game.touch_input {
                *processed |= event.finger().map_or(alone, |id| dragging.contains(&id));
            }
        }
    }

    /// Lets go of everything this client's player drags.
    pub(super) fn end_drags(&mut self) {
        let held: Vec<_> = self.play.iter().flat_map(|s| s.game.drags.keys().copied()).collect();
        for finger in held {
            self.drag_detector_step(finger, None, false, true);
        }
    }

    fn drag_detector_step(&mut self, finger: Option<u32>, pointer: Option<super::game::Pointer>, pressed: bool, released: bool) {
        let Some(s) = self.play.as_ref() else { return };
        let hand = Hand { player: s.player, finger };
        let touch = finger.is_some() || self.touch_mode() && !s.game.pad_pointer;
        let active = s.game.drags.get(&finger).copied();
        match (active, pointer) {
            (None, Some(p)) if pressed && !self.dot_on_gui() => {
                let Some((hit_ref, hit)) = p.hit else { return };
                let Some((det, part)) = self.drag_detector_under(p.side, hit_ref) else { return };
                // (another finger has it already)
                if s.game.drags.values().any(|a| a.det == det) {
                    return;
                }
                let Some(cd) = s.other_doc.as_ref() else { return };
                let normal = face_normal(cd, part, hit);
                let local = matches!(cd.prop(det, "RunLocally"), Some(Variant::Bool(true)));
                let view = self.client_view((p.origin, p.dir));
                let at = Cursor { origin: p.origin, dir: p.dir, view, mode: self.drag_mode(det), touch };
                let runs = if local {
                    if !self.client_drag(finger, DragStep::Start { part, hit, normal, at }) {
                        return;
                    }
                    Runs::Client
                } else {
                    // The client fires its events whatever the server's permission
                    // says (Studio: a refused drag still fires on the client).
                    self.drag_client_event(det, "DragStart", &at, Some((drag::hit_frame(hit, normal), part)));
                    let on_server = self.drag_s(Side::Client, part);
                    match on_server.is_some_and(|part| self.server_drag(hand, DragStep::Start { part, hit, normal, at })) {
                        true => Runs::Server,
                        false => Runs::Refused,
                    }
                };
                if let Some(s) = self.play.as_mut() {
                    s.game.drags.insert(finger, Active { det, part, runs, last: (p.origin, p.dir), view });
                }
            }
            (Some(mut a), p) => {
                let mode = self.drag_mode(a.det);
                // (its detector or part is gone, or no longer to be dragged)
                let lost = !s.other_doc.as_ref().is_some_and(|d| drag::holds(d, a.det, a.part));
                if let Some(p) = p.filter(|_| !lost) {
                    let view = self.client_view((p.origin, p.dir));
                    let moved = (p.origin - a.last.0).length() > 1e-5
                        || (p.dir.normalize_or_zero() - a.last.1.normalize_or_zero()).length() > 1e-6
                        || (view.pos - a.view.pos).length() > 1e-5;
                    if moved {
                        let at = Cursor { origin: p.origin, dir: p.dir, view, mode, touch };
                        self.drag_on(a, hand, DragStep::Move(at), &at);
                        (a.last, a.view) = ((p.origin, p.dir), view);
                        if let Some(s) = self.play.as_mut() {
                            s.game.drags.insert(finger, a);
                        }
                    }
                }
                if released || lost {
                    if let Some(s) = self.play.as_mut() {
                        s.game.drags.remove(&finger);
                    }
                    let at = Cursor { origin: a.last.0, dir: a.last.1, view: a.view, mode, touch };
                    self.drag_on(a, hand, DragStep::End, &at);
                }
            }
            _ => {}
        }
    }

    /// The next step of the drag `a`, where it runs.
    fn drag_on(&mut self, a: Active, hand: Hand, step: DragStep, at: &Cursor) {
        if a.runs == Runs::Client {
            self.client_drag(hand.finger, step);
            return;
        }
        let ev = if step == DragStep::End { "DragEnd" } else { "DragContinue" };
        if self.play.as_ref().and_then(|s| s.other_doc.as_ref()).is_some_and(|d| d.exists(a.det)) {
            self.drag_client_event(a.det, ev, at, None);
        }
        if a.runs == Runs::Server {
            self.server_drag(hand, step);
        }
    }

    /// `hand`'s drag on the server, here or at a guest's host. Whether the
    /// server took a Start (a guest goes on as if: its host drops the rest).
    pub(super) fn server_drag(&mut self, hand: Hand, step: DragStep) -> bool {
        if let Some(s) = self.play.as_mut() {
            if s.guest.is_some() {
                return s.ask_host(guest_character::Request::Drag(hand.finger, step));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if s.server.is_none() && s.client.is_some() {
                s.game.outgoing_drags.push((hand.finger, step));
                return true;
            }
        }
        self.with_side(Side::Server, |rt, _, _| run_drag(rt, hand, step)).unwrap_or(false)
    }

    /// Whether the server believes a guest that says it presses `part` at
    /// `hit`: its detector is not the client's own (RunLocally), and part and
    /// point are where this player reaches, give or take half a second's walk.
    /// (`drag::start` asks the rest: Enabled and PermissionPolicy.)
    pub(super) fn guest_may_drag(&self, part: Ref, hit: Vec3) -> bool {
        let slack = mech::WALK_SPEED * 0.5;
        let d = &self.doc;
        let Some(det) = drag::detector_for(d, part) else { return false };
        let Some(x) = roblox_editor_render::scene::xform_of(d, part) else { return false };
        let half = roblox_editor_render::scene::vec3_of(d.prop(part, "Size")).unwrap_or(Vec3::ONE) * 0.5;
        let beside = ((x.rot.transpose() * (hit - x.pos)).abs() - half).max(Vec3::ZERO).length();
        let reach = roblox_editor_render::scene::f32_of(d.prop(det, "MaxActivationDistance")).unwrap_or(32.0);
        !matches!(d.prop(det, "RunLocally"), Some(Variant::Bool(true)))
            && beside <= slack
            && self.character_pos_for_drag().is_none_or(|at| (x.pos - at).length() <= reach + slack)
    }

    /// The player's character position (for MaxActivationDistance).
    fn character_pos_for_drag(&self) -> Option<Vec3> {
        let s = self.play.as_ref()?;
        if let Some(c) = s.character.as_ref().filter(|c| !c.dead) {
            return Some(c.body.pos);
        }
        if s.server.is_none() {
            let cd = s.other_doc.as_ref()?;
            let local = *s.map.s2c.get(&s.player)?;
            let Variant::Ref(model) = cd.prop(local, "Character")? else { return None };
            let root = cd
                .find_named(model, "HumanoidRootPart")
                .or_else(|| match cd.prop(model, "PrimaryPart") {
                    Some(Variant::Ref(r)) if r.is_some() && cd.exists(r) => Some(r),
                    _ => None,
                })?;
            return roblox_editor_render::scene::xform_of(cd, root).map(|xf| xf.pos);
        }
        None
    }
}
