//! DragDetector drags in Play: the mouse (play_game's pointer and button
//! events) drives domains/world_drag.rs on the server, and the dragging
//! client fires its own DragStart / DragContinue / DragEnd first, with the
//! same arguments (Studio 0.705: the client's events come before the
//! server's). DragContinue goes out once per cursor move.

use super::game::{FingerPhase, WorldFinger};
use std::cell::RefCell;

use super::*;
use roblox_editor_engine::runtime::domains::world::drag;

/// Where a drag runs.
#[derive(Clone, Copy, PartialEq)]
enum Runs {
    /// On the server, or at a guest's host; the client fires its events first.
    Server,
    /// Nowhere: the server refused it. The client fires its events all the same.
    Refused,
    /// On this client alone (DragDetector.RunLocally).
    Client,
}

#[derive(Clone, Copy)]
struct Active {
    /// The detector in the client's DataModel.
    det: Ref,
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

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Whether a detector is being dragged.
fn dragging() -> bool {
    ACTIVE.with(|a| a.borrow().is_some())
}

/// The face normal of `part`'s box nearest the point `p`.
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

/// One step of `player`'s drag in the world `rt` runs.
fn run_drag(rt: &Runtime, player: Ref, step: DragStep) -> bool {
    match step {
        DragStep::Start { part, hit, normal, at } => {
            at.on(|at| drag::start(&rt.lua, part, player, at, hit, normal)).ok().flatten().is_some()
        }
        DragStep::Move(at) => at.on(|at| drag::motion(&rt.lua, player, at)).is_ok(),
        DragStep::End => drag::end(&rt.lua, player).is_ok(),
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
            let name = if held { "ActivatedCursorIconContent" } else { "CursorIconContent" };
            match cd.prop(det, name) {
                Some(Variant::Content(c)) => c.as_uri().map(str::to_string),
                Some(Variant::ContentId(c)) => Some(c.as_str().to_string()),
                Some(Variant::String(c)) => Some(c),
                _ => None,
            }
            .filter(|c| !c.trim().is_empty())
        };
        let dragged = ACTIVE.with(|a| a.borrow().map(|a| a.det));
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
            Some(det) => icon(det, true).or(Some(roblox_editor_engine::mouse_lock::DRAG_HELD.into())),
            None => on_gui()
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
    fn client_drag(&mut self, step: DragStep) -> bool {
        let Some(player) = self.play.as_ref().and_then(|s| self.drag_c(s.player)) else { return false };
        self.with_side(Side::Client, |rt, _, _| run_drag(rt, player, step)).unwrap_or(false)
    }

    /// Mouse button 1 presses, moves and releases for DragDetectors, and the
    /// fingers on the world: one put down on a detector grabs it at once.
    pub(super) fn drag_detectors(&mut self, buttons: &[(u8, bool)], fingers: &[WorldFinger]) {
        let Some((player, pointer)) = self.play.as_ref().map(|s| (s.player, s.game.last_pointer)) else {
            ACTIVE.with(|a| *a.borrow_mut() = None);
            return;
        };
        if self.drag_with_fingers(player, fingers) {
            return;
        }
        // A finger's tap and long press are button 1 as well. They grab nothing:
        // the finger did when it landed, or it landed elsewhere.
        let mut edges =
            buttons.iter().filter_map(|(b, down)| (*b == 1 && !(*down && !fingers.is_empty())).then_some(*down)).peekable();
        if edges.peek().is_none() {
            self.drag_detector_step(player, pointer, false, false);
        } else {
            for down in edges {
                self.drag_detector_step(player, pointer, down, !down);
            }
        }
    }

    /// The drag of a finger, and whether there is one. That finger's touch
    /// events are the detector's (gameProcessedEvent), so the camera stays
    /// where it is; other fingers go on as they do.
    fn drag_with_fingers(&mut self, player: Ref, fingers: &[WorldFinger]) -> bool {
        let mut dragged = false;
        for finger in fingers {
            let held = self.play.as_ref().and_then(|s| s.game.drag_finger);
            let ended = finger.phase == FingerPhase::Ended;
            if held == Some(finger.id) {
                self.drag_detector_step(player, Some(finger.pointer), false, ended);
            } else if finger.phase == FingerPhase::Began && held.is_none() && !dragging() {
                let pointer = self.pointer_hits(finger.pointer);
                self.drag_detector_step(player, Some(pointer), true, false);
                if !dragging() {
                    continue;
                }
            } else {
                continue;
            }
            dragged = true;
            if let Some(s) = self.play.as_mut() {
                s.game.drag_finger = (!ended).then_some(finger.id);
                // (a tap, pan or swipe names no finger: it is this one's while it is alone)
                let alone = fingers.iter().all(|f| f.id == finger.id);
                for (event, processed) in &mut s.game.touch_input {
                    *processed |= event.finger().map_or(alone, |id| id == finger.id);
                }
            }
        }
        dragged || self.play.as_ref().is_some_and(|s| s.game.drag_finger.is_some())
    }

    fn drag_detector_step(&mut self, player: Ref, pointer: Option<super::game::Pointer>, pressed: bool, released: bool) {
        let touch = self.touch_mode() && !self.play.as_ref().is_some_and(|s| s.game.pad_pointer);
        // A drag whose detector went away with the session or was destroyed.
        let gone = |a: &Active| !self.play.as_ref().and_then(|s| s.other_doc.as_ref()).is_some_and(|d| d.exists(a.det));
        let active = ACTIVE.with(|a| {
            let mut a = a.borrow_mut();
            if a.as_ref().is_some_and(gone) {
                *a = None;
            }
            *a
        });
        match (active, pointer) {
            (None, Some(p)) if pressed && !self.dot_on_gui() => {
                let Some((hit_ref, hit)) = p.hit else { return };
                let Some((det, part)) = self.drag_detector_under(p.side, hit_ref) else { return };
                let Some(cd) = self.play.as_ref().and_then(|s| s.other_doc.as_ref()) else { return };
                let normal = face_normal(cd, part, hit);
                let local = matches!(cd.prop(det, "RunLocally"), Some(Variant::Bool(true)));
                let view = self.client_view((p.origin, p.dir));
                let at = Cursor { origin: p.origin, dir: p.dir, view, mode: self.drag_mode(det), touch };
                let runs = if local {
                    if !self.client_drag(DragStep::Start { part, hit, normal, at }) {
                        return;
                    }
                    Runs::Client
                } else {
                    // The client fires its events whatever the server's permission
                    // says (Studio: a refused drag still fires on the client).
                    self.drag_client_event(det, "DragStart", &at, Some((drag::hit_frame(hit, normal), part)));
                    let on_server = self.drag_s(Side::Client, part);
                    match on_server.is_some_and(|part| self.server_drag(player, DragStep::Start { part, hit, normal, at })) {
                        true => Runs::Server,
                        false => Runs::Refused,
                    }
                };
                ACTIVE.with(|a| *a.borrow_mut() = Some(Active { det, runs, last: (p.origin, p.dir), view }));
            }
            (Some(a), p) => {
                let mode = self.drag_mode(a.det);
                if let Some(p) = p {
                    let view = self.client_view((p.origin, p.dir));
                    let moved = (p.origin - a.last.0).length() > 1e-5
                        || (p.dir.normalize_or_zero() - a.last.1.normalize_or_zero()).length() > 1e-6
                        || (view.pos - a.view.pos).length() > 1e-5;
                    if moved {
                        let at = Cursor { origin: p.origin, dir: p.dir, view, mode, touch };
                        self.drag_on(a, player, DragStep::Move(at), &at);
                        ACTIVE.with(|x| *x.borrow_mut() = Some(Active { last: (p.origin, p.dir), view, ..a }));
                    }
                }
                if released {
                    let at = Cursor { origin: a.last.0, dir: a.last.1, view: a.view, mode, touch };
                    self.drag_on(a, player, DragStep::End, &at);
                    ACTIVE.with(|x| *x.borrow_mut() = None);
                }
            }
            _ => {}
        }
    }

    /// The next step of the drag `a`, where it runs.
    fn drag_on(&mut self, a: Active, player: Ref, step: DragStep, at: &Cursor) {
        if a.runs == Runs::Client {
            self.client_drag(step);
            return;
        }
        let ev = if step == DragStep::End { "DragEnd" } else { "DragContinue" };
        self.drag_client_event(a.det, ev, at, None);
        if a.runs == Runs::Server {
            self.server_drag(player, step);
        }
    }

    /// `player`'s drag on the server, here or at a guest's host. Whether the
    /// server took a Start (a guest goes on as if: its host drops the rest).
    pub(super) fn server_drag(&mut self, player: Ref, step: DragStep) -> bool {
        if self.play.as_mut().is_some_and(|s| s.guest.is_some() && s.ask_host(guest_character::Request::Drag(step.clone()))) {
            return true;
        }
        self.with_side(Side::Server, |rt, _, _| run_drag(rt, player, step)).unwrap_or(false)
    }

    /// Whether `player`'s character may start the drag of `part`, as its own
    /// client decides it.
    pub(super) fn drag_in_reach(&self, part: Ref) -> bool {
        let Some(det) = drag::detector_for(&self.doc, part) else { return false };
        let reach = roblox_editor_render::scene::f32_of(self.doc.prop(det, "MaxActivationDistance")).unwrap_or(32.0);
        self.character_pos_for_drag()
            .zip(roblox_editor_render::scene::xform_of(&self.doc, part))
            .is_none_or(|(at, x)| (x.pos - at).length() <= reach + mech::WALK_SPEED * 0.5)
    }

    /// The player's character position (for MaxActivationDistance).
    fn character_pos_for_drag(&self) -> Option<Vec3> {
        self.play.as_ref()?.character.as_ref().filter(|c| !c.dead).map(|c| c.body.pos)
    }
}
