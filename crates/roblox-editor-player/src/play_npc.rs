//! Every other Humanoid in Workspace as Studio's Humanoid too
//! (checks/humanoid-physics SPEC.md §4.1 item 8): a character that isn't the
//! player's — an NPC a server Script walks with Humanoid:Move / MoveTo, a
//! dummy that just stands — is the same dynamic assembly
//! (physics_humanoid.rs) pushed by the same controller (roblox_editor_physics::humanoid) as
//! the player's (play_humanoid.rs), simulated by the server: its Humanoid's
//! values are the server's, its joint transforms the server Animator's, its
//! pose is written to the server's DataModel and the client's copy.
//!
//! Before, such a character was a plain rigid body with its rotation
//! locked that `game_tick_end` pushed by setting its velocity for MoveTo;
//! Humanoid:Move did nothing to it, and two characters walking into each
//! other passed at full speed (probe T11).
//!
//! They stand, walk, jump, climb, swim, sit, fall, tip over and get up.

use super::*;
use roblox_editor_physics::humanoid::{FrameIn, Humanoid, StepIn};
use roblox_editor_physics::physics::hum_body::HumCtl;
use rapier3d::rayon::prelude::*;

/// Frames between looks for new / gone Humanoids under Workspace.
const SCAN_EVERY: u32 = 30;

/// The seat a Humanoid sits in, as `Character::seat` and its neighbours keep it.
#[derive(Default)]
struct NpcSeat {
    seat: Option<Ref>,
    /// Seated by a SeatWeld or Seat:Sit: a seat that is Disabled keeps it.
    by_weld: bool,
    /// The seat it left last, and how long that one doesn't seat it again.
    /// A seat it began to touch.
    touched: Option<Ref>,
}

pub(crate) struct Npc {
    humanoid: Ref,
    root: Ref,
    pub(super) rig: rig::Rig,
    rig_key: u64,
    r6: bool,
    shape: roblox_editor_physics::physics::HumShape,
    pub(crate) hum: Humanoid,
    had_floor: bool,
    floor_part: Option<Ref>,
    transforms: rustc_hash::FxHashMap<Ref, Xform>,
    last_speed: f32,
    last_root: Option<Xform>,
    /// The root as stepHumanoid left it, whether it is Anchored and whether anything holds it
    /// there (None while a seat or another assembly does): a script's write before the world
    /// step differs from it.
    root_seen: Option<(Xform, bool, bool)>,
    floor_material: u32,
    seat: NpcSeat,
    /// Humanoid.Jump / :ChangeState(Jumping) asked for a jump.
    jump: bool,
    /// Whether a Neck joint connecting Torso/UpperTorso and Head was present
    /// while `RequiresNeck` was true (for neck-removal death parity).
    had_neck: bool,
    /// Cached `(torso, head, joint)` for O(1) per-frame `RequiresNeck` check.
    neck_joint: Option<(Ref, Ref, Ref)>,
    /// Whether this NPC has ever been seen alive (`Health > 0`) on a step.
    lived: bool,
    /// Not stepped yet since it was taken up new (its birth step: the
    /// RunningNoPhysics to Running it says then).
    born: bool,
    /// Sliding 2-frame window `[prev, cur]` of `Health > 0` for `BreakJointsOnDeath`.
    healthy: [bool; 2],
    parts: Vec<Ref>,
    /// was read from changed (`Npcs::journal`).
    view: Option<NpcView>,
    /// The rig's own pose (no Transforms), relative to the root: fixed for
    /// the rig read at the start.
    rest: Option<rustc_hash::FxHashMap<Ref, Xform>>,
    /// The body `transforms` were last put on (`npc_pose`): the same
    /// Transforms on the same body put every collider where it already is.
    posed_on: Option<rapier3d::prelude::RigidBodyHandle>,
    /// Cached static-floor sample `(root_pos, floor, frames_since_raycast)` so
    /// stationary NPCs skip redundant 5-ray Rapier BVH queries every frame.
    cached_floor: Option<(Vec3, (roblox_editor_physics::humanoid::Floor, Option<Ref>), u8)>,
    /// Whether `transforms` changed since the last `npc_post` write.
    transforms_dirty: bool,
    /// Root transform that `npc_post` last wrote to both documents.
    last_posed_root: Option<Xform>,
}

/// One character's parts and the values read from them, cached between
/// frames: the walk over its descendants, the part signature hash
/// (`Physics::refresh_humanoid`) and the CanCollide map were ~200 000
/// instructions per character per frame on a 230-NPC place (the NPC test place).
struct NpcView {
    /// Every BasePart of the model (descendant order).
    parts: Vec<Ref>,
    own: std::collections::HashSet<Ref, rustc_hash::FxBuildHasher>,
    collide: HashMap<Ref, bool>,
    legs: f32,
    head: Option<Ref>,
    /// Every descendant of the model (parts and the rest), to see which
    /// character a change journal entry is about.
    members: Vec<Ref>,
    /// The body's signature as `refresh_humanoid` last found it matching
    /// the document, and the meshes it was without: the check can be
    /// skipped while the body still carries it and none of them changed.
    verified: Option<(u64, roblox_editor_physics::physics::hum_body::MeshWaits)>,
    /// The journal says something it was read from changed.
    stale: bool,
    /// The rig's joints whose C0, C1 or attachments moved since it was read.
    reframed: Vec<Ref>,
    /// Collider settings already applied to this body.
    applied_collide: Option<rapier3d::prelude::RigidBodyHandle>,
    applied_freefall: Option<(rapier3d::prelude::RigidBodyHandle, bool)>,
}

#[derive(Clone, Copy)]
pub(super) enum NpcEvent {
    Prop(Ref, &'static str),
    State(Ref, State, State, Option<Ref>),
    Running(Ref, f32),
    Move(Ref, &'static str, f32),
}

#[derive(Default)]
pub(crate) struct Npcs {
    /// These are the characters that only a client has: its LocalScripts made or cloned
    /// them, and its own world steps them (`Game::swap_client_world`).
    pub(super) client_made: bool,
    // (FxHash: NPCs step in this map's order; see physics.rs)
    pub(super) by_model: rustc_hash::FxHashMap<Ref, Npc>,
    /// NPC Humanoids whose Health reached 0 (so `GetState()` reports `Dead`
    /// and death processing runs once per death).
    pub(super) dead: rustc_hash::FxHashSet<Ref>,
    pub(super) scan_in: u32,
    pub(super) events: Vec<NpcEvent>,
    /// Events already dispatched on the server in PreAnimation, queued for client replication.
    pub(super) client_events: Vec<NpcEvent>,
    /// Pending `Humanoid:ChangeState(s)` requests for server NPCs.
    pub(super) forced: rustc_hash::FxHashMap<Ref, String>,
    /// Pending `Seat:Sit(humanoid)` requests for server NPCs in call order `(seat, humanoid)`.
    pub(super) sit_on: Vec<(Ref, Ref)>,
    /// Recent dismounts by Humanoid. Anchoring temporarily removes its
    /// physics body, but touching the old seat must still respect cooldown.
    seat_cooldowns: rustc_hash::FxHashMap<Ref, (Ref, f32)>,
    /// Dead ones asked another state, by the state, until the scan takes
    /// them up again in it.
    pub(super) revived: rustc_hash::FxHashMap<Ref, State>,
    /// Dead ones at no Health asked another state this frame: Dead again
    /// the next, from that state.
    pub(super) redie: Vec<(Ref, State)>,
    /// Per-NPC disabled HumanoidStateType names (`Humanoid:SetStateEnabled`).
    pub(super) states_off: rustc_hash::FxHashMap<Ref, rustc_hash::FxHashSet<String>>,
    /// Descendant of a driven model → (the model, whether it is a BasePart).
    member_of: rustc_hash::FxHashMap<Ref, (Ref, bool)>,
    /// Every Humanoid seen under Workspace since the last full scan (some may
    /// have left since), kept from the journal's tree changes up to
    /// `cands_pos`: a scan reads these instead of walking the whole
    /// Workspace (a large test place: ~116k instances every 30 frames, ~2.5% of the
    /// Play step). None: walk it again.
    cands: Option<rustc_hash::FxHashSet<Ref>>,
    cands_pos: u64,
    /// Reused per-frame scratch buffers for `server_pose_rigs` and `npc_pose`.
    skip_scratch: rustc_hash::FxHashSet<Ref>,
    pose_local_scratch: rustc_hash::FxHashMap<Ref, Xform>,
}

impl Npcs {
    /// Those of a client.
    pub(super) fn of_client() -> Self {
        Self { client_made: true, ..Default::default() }
    }

    /// Whether there is one to step or to keep dead.
    pub(super) fn any(&self) -> bool {
        !self.by_model.is_empty() || !self.dead.is_empty()
    }

    /// The Humanoid is one this module drives.
    pub fn has_humanoid(&self, h: Ref) -> bool {
        self.by_model.values().any(|n| n.humanoid == h)
    }

    /// A script asked the Humanoid to jump.
    pub fn jump(&mut self, h: Ref) {
        if let Some(n) = self.by_model.values_mut().find(|n| n.humanoid == h) {
            n.jump = true;
        }
    }

    /// Current state of a driven NPC model, if any.
    pub(super) fn state_of(&self, model: Ref) -> Option<State> {
        self.by_model.get(&model).map(|n| n.hum.state)
    }

    /// Each driven (or dead, or revived) NPC Humanoid's state name (GetState).
    pub fn states(&self) -> impl Iterator<Item = (Ref, &'static str)> + '_ {
        self.by_model
            .values()
            .map(|n| (n.humanoid, n.hum.state.enum_name()))
            .chain(self.dead.iter().map(|&h| (h, State::Dead.enum_name())))
            .chain(self.revived.iter().map(|(&h, st)| (h, st.enum_name())))
            .chain(self.redie.iter().map(|&(h, st)| (h, st.enum_name())))
    }
}

fn senses_floor(s: State) -> bool {
    matches!(s, State::Jumping | State::Freefall | State::Landed | State::Running | State::Climbing)
}

impl Game {
    /// Finds the Humanoids to drive: models under Workspace with a Humanoid
    /// and an unanchored HumanoidRootPart, alive, not the player's character.
    fn npc_scan(&mut self) {
        let Some(ws) = self.doc.workspace() else { return };
        let mine: HashSet<Ref> = self
            .play
            .as_ref()
            .map(|s| s.all_player_character_models().into_iter().collect())
            .unwrap_or_default();
        let doc = &self.doc;
        // The known Humanoids, brought up to date with the tree changes the
        // journal (npc_journal) hasn't handed over yet, still under Workspace.
        let known = self.play.as_mut().and_then(|s| s.npcs.cands.take()).and_then(|mut cands| {
            for m in doc.marks_since(self.play.as_ref()?.npcs.cands_pos)? {
                if let doc::Mark::Tree(t) = *m {
                    cands.extend(doc.walk(t).filter(|r| doc.class_of(*r).is_some_and(|c| c == "Humanoid")));
                }
            }
            cands.retain(|&h| doc.class_of(h).is_some_and(|c| c == "Humanoid") && doc.is_ancestor(ws, h));
            Some(cands)
        });
        let by_model = self.play.as_ref().map(|s| &s.npcs.by_model);
        let dead = self.play.as_ref().map(|s| &s.npcs.dead);
        // (and one the engine's own step killed before the NPC simulation
        // took it up: born at 0 and seen alive)
        let engine_states = self.play.as_ref().and_then(|s| s.server.as_ref()?.world.as_ref()).map(|w| &w.humanoid_states);
        let replicated = self.play.as_ref().filter(|s| s.npcs.client_made).map(|s| &s.map.c2s);
        let drivable = |h: Ref| -> Option<(Ref, Ref, Ref)> {
            // (a dead one stays Dead, healed too, until asked another state)
            if dead.is_some_and(|d| d.contains(&h)) || engine_states.is_some_and(|st| st.get(&h) == Some(&"Dead")) {
                return None;
            }
            // (a client steps what only it has: the server's are copies there)
            if replicated.is_some_and(|c2s| c2s.contains_key(&h)) {
                return None;
            }
            let model = doc.dom.get_by_ref(h)?.parent();
            if mine.contains(&model) || !doc.class_of(model).is_some_and(|c| c == "Model") {
                return None;
            }
            let root = doc.find_named(model, "HumanoidRootPart")?;
            if !doc.class_of(root).is_some_and(|c| doc::is_a(&c, "BasePart")) {
                return None;
            }
            // (one at 0 Health from the start is born and lives on: REE
            // server/humanoid_death "born at 0 free")
            let anchored = matches!(doc.prop(root, "Anchored"), Some(Variant::Bool(true)));
            if anchored {
                return None;
            }
            // Only disqualify when the root or core torso is anchored (not an
            // arbitrary accessory/tool descendant).
            if !by_model.is_some_and(|m| m.contains_key(&model))
                && ["Torso", "LowerTorso", "UpperTorso"].iter().any(|name| {
                    doc.find_named(model, name)
                        .is_some_and(|p| matches!(doc.prop(p, "Anchored"), Some(Variant::Bool(true))))
                })
            {
                return None;
            }
            Some((model, h, root))
        };
        let quick = known.as_ref().and_then(|cands| {
            let found: Vec<(Ref, Ref, Ref)> = cands.iter().filter_map(|&h| drivable(h)).collect();
            // A new character's place in the scan order decides when it is
            // added: with more than one new, walk in document order.
            let new = found.iter().filter(|f| by_model.is_none_or(|m| !m.contains_key(&f.0))).count();
            (new <= 1).then_some(found)
        });
        // ROBLOX_EDITOR_NPC_SCAN_CHECK=1: the full walk as well, compared.
        static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if let (Some(q), true) = (&quick, *CHECK.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NPC_SCAN_CHECK").is_some())) {
            let full: Vec<(Ref, Ref, Ref)> =
                doc.dom.descendants_of(ws).filter(|i| i.class == "Humanoid").filter_map(|i| drivable(i.referent())).collect();
            let key = |v: &[(Ref, Ref, Ref)]| {
                let mut k: Vec<String> = v.iter().map(|f| format!("{:?}", f)).collect();
                k.sort();
                k
            };
            roblox_editor_core::bench::add("npc_scan_checked", 0.0, 1);
            if key(q) != key(&full) {
                roblox_editor_core::bench::add("npc_scan_mismatch", 0.0, 1);
                eprintln!("NPC_SCAN_CHECK mismatch: quick {} full {}", q.len(), full.len());
            }
        }
        let (found, cands) = match quick {
            Some(found) => (found, known.unwrap_or_default()),
            None => {
                let mut found: Vec<(Ref, Ref, Ref)> = Vec::new();
                let mut cands = rustc_hash::FxHashSet::default();
                for i in doc.dom.descendants_of(ws) {
                    if i.class != "Humanoid" {
                        continue;
                    }
                    cands.insert(i.referent());
                    found.extend(drivable(i.referent()));
                }
                (found, cands)
            }
        };
        let journal_end = self.doc.journal_end();
        if let Some(s) = self.play.as_mut() {
            s.npcs.cands = Some(cands);
            s.npcs.cands_pos = journal_end;
        }
        let keep: HashSet<Ref> = found.iter().map(|f| f.0).collect();
        let gone: Vec<Ref> = self
            .play
            .as_ref()
            .map(|s| s.npcs.by_model.keys().copied().filter(|m| !keep.contains(m)).collect())
            .unwrap_or_default();
        for m in gone {
            self.npc_remove(m);
        }
        for (model, humanoid, root) in found {
            if self.play.as_ref().is_some_and(|s| s.npcs.by_model.contains_key(&model)) {
                continue;
            }
            let mut parts: Vec<Ref> = self
                .doc
                .dom
                .descendants_of(model)
                .filter(|i| doc::is_a(&i.class, "BasePart"))
                .map(|i| i.referent())
                .collect();
            // Core torso anchored check (matches `drivable` above).
            if ["Torso", "LowerTorso", "UpperTorso"].iter().any(|name| {
                self.doc
                    .find_named(model, name)
                    .is_some_and(|p| matches!(self.doc.prop(p, "Anchored"), Some(Variant::Bool(true))))
            }) {
                continue;
            }
            let rig_key = rig::joints_key(&self.doc, model);
            let rig = rig::Rig::read(&self.doc, model);
            for r in rig.posed_parts() {
                if !parts.contains(&r) {
                    parts.push(r);
                }
            }
            let r6 = self.doc.find_named(model, "UpperTorso").is_none();
            let shape = hum_shape(&self.doc, model, 0.0);
            let revived = self.play.as_mut().and_then(|s| s.npcs.revived.remove(&humanoid));
            let npc = Npc {
                humanoid,
                root,
                rig,
                rig_key,
                r6,
                shape,
                hum: match revived {
                    Some(state) => Humanoid { state, ..Default::default() },
                    // (born RunningNoPhysics, read as Running: REE server/
                    // humanoid_states "birth free", "before the first step")
                    None => Humanoid { state: State::Running, ..Default::default() },
                },
                born: revived.is_none(),
                had_floor: false,
                floor_part: None,
                transforms: Default::default(),
                // (born or revived Running, it has said so)
                last_speed: if revived.is_none_or(|st| st == State::Running) { 0.0 } else { -1.0 },
                last_root: None,
                root_seen: None,
                floor_material: mech::MATERIAL_AIR,
                seat: NpcSeat::default(),
                jump: false,
                had_neck: false,
                neck_joint: None,
                lived: false,
                healthy: [false, false],
                parts: parts.clone(),
                view: None,
                rest: None,
                posed_on: None,
                cached_floor: None,
                transforms_dirty: true,
                last_posed_root: None,
            };
            if roblox_editor_physics::physics::hum_debug() {
                let name = |r: Ref| self.doc.dom.get_by_ref(r).map(|i| i.name.clone()).unwrap_or_default();
                eprintln!(
                    "HUMDBG npc added: {} {:?} at {:?} (player characters: {:?})",
                    name(model),
                    model,
                    roblox_editor_render::scene::xform_of(&self.doc, root).map(|x| x.pos),
                    mine.iter().copied().map(name).collect::<Vec<_>>(),
                );
            }
            if let Some(s) = self.play.as_mut() {
                // Out of the general assemblies: the character is one body
                // of its own (physics_humanoid.rs).
                s.physics.skip.extend(parts.iter().copied());
                s.physics.refresh(parts);
                s.npcs.by_model.insert(model, npc);
            }
        }
    }

    /// Hands a character back to the general physics (it died, went away,
    /// was anchored).
    pub(super) fn npc_remove(&mut self, model: Ref) {
        let Some(s) = self.play.as_mut() else { return };
        let Some(n) = s.npcs.by_model.remove(&model) else { return };
        if let Some(v) = &n.view {
            for m in &v.members {
                s.npcs.member_of.remove(m);
            }
        }
        let v = s.physics.humanoid_root(model).map(|(_, v, _)| v);
        s.physics.seat_humanoid(model, None);
        s.physics.remove_humanoid(model);
        s.physics.skip.retain(|x| !n.parts.contains(x));
        let live: Vec<Ref> = n.parts.iter().copied().filter(|p| self.doc.exists(*p)).collect();
        s.physics.refresh(live.iter().copied());
        if let Some(v) = v {
            for r in &live {
                s.physics.set_velocity(*r, v);
            }
        }
        // Dead or gone, it leaves its seat (one only anchored stays in it).
        let dead = s.npcs.dead.contains(&n.humanoid);
        if let Some(seat) = n.seat.seat {
            let there = self.doc.workspace().is_some_and(|ws| self.doc.exists(n.humanoid) && self.doc.is_ancestor(ws, n.humanoid));
            if dead || !there {
                self.unseat_humanoid(n.humanoid, seat, n.root);
            }
        }
    }

    /// A touch that began between a part of one of these Humanoids and a seat.
    pub(super) fn npc_seat_touch(&mut self, a: Ref, b: Ref) {
        let Some(s) = self.play.as_mut() else { return };
        let can = |r: Ref| !matches!(self.doc.prop(r, "CanTouch"), Some(Variant::Bool(false)));
        for (part, seat) in [(a, b), (b, a)] {
            if let Some((model, _)) = s.npcs.member_of.get(&part) {
                if usable(&self.doc, seat) && can(part) && can(seat) {
                    if let Some(n) = s.npcs.by_model.get_mut(model) {
                        n.seat.touched = Some(seat);
                    }
                }
            }
        }
    }

    /// Release invalid holds before applying Seat:Sit in script order. A seat
    /// vacated in this frame can take another sitter. Touches come after explicit
    /// requests and respect the cooldown on the seat the character just left.
    fn npc_seats(&mut self, models: &[Ref], dt: f32, gravity: f32) -> HashSet<Ref> {
        let mut released = HashSet::new();
        let Some(s) = self.play.as_mut().filter(|s| !s.npcs.client_made) else { return released };
        let mut sit_reqs = std::mem::take(&mut s.npcs.sit_on);
        s.npcs.seat_cooldowns.retain(|h, (seat, remaining)| {
            *remaining -= dt;
            *remaining > 0.0 && self.doc.exists(*h) && self.doc.exists(*seat)
        });
        let ws = self.doc.workspace();
        let to_release: Vec<(Ref, Ref, Ref, Ref)> = self
            .play
            .as_ref()
            .map(|s| {
                s.npcs
                    .by_model
                    .iter()
                    .filter_map(|(&model, n)| {
                        let seat = n.seat.seat?;
                        let humanoid = n.humanoid;
                        let root = n.root;
                        let in_ws = ws.is_some_and(|w| self.doc.is_ancestor(w, seat));
                        let held = in_ws
                            && if n.seat.by_weld {
                                seat_part(&self.doc, seat)
                            } else {
                                usable(&self.doc, seat)
                            };
                        let h_props = self.doc.dom.get_by_ref(humanoid).map(|i| &i.properties);
                        let sit_false = matches!(
                            h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("Sit"))),
                            Some(Variant::Bool(false))
                        );
                        let weld_ok = self.seat_weld_holding(root).is_some_and(|(s, _)| s == seat);
                        let eval_sm = !matches!(
                            h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("EvaluateStateMachine"))),
                            Some(Variant::Bool(false))
                        );
                        let unseating = if eval_sm {
                            let off = s.npcs.states_off.get(&humanoid);
                            let seat_off = off.is_some_and(|set| set.contains("Seated"));
                            let f = |name: rbx_dom_weak::Ustr, d: f32| match h_props.and_then(|p| p.get(&name)) {
                                Some(Variant::Float32(v)) => *v,
                                Some(Variant::Float64(v)) => *v as f32,
                                _ => d,
                            };
                            let b = |name: rbx_dom_weak::Ustr, d: bool| match h_props.and_then(|p| p.get(&name)) {
                                Some(Variant::Bool(v)) => *v,
                                _ => d,
                            };
                            let jump_velocity = if b(roblox_editor_core::ukey!("UseJumpPower"), true) {
                                f(roblox_editor_core::ukey!("JumpPower"), mech::JUMP_POWER)
                            } else {
                                ((2.0 * gravity * f(roblox_editor_core::ukey!("JumpHeight"), mech::JUMP_HEIGHT))
                                    .max(0.0)
                                    .sqrt()
                                    / mech::JUMP_TAKEOFF_FACTOR)
                                    .clamp(0.0, mech::JUMP_SPEED_MAX)
                            };
                            let jump_ok = jump_velocity > 0.0 && !off.is_some_and(|set| set.contains("Jumping"));
                            let want_jump = n.jump || b(roblox_editor_core::ukey!("Jump"), false);
                            let seat_jump = want_jump && jump_ok && n.hum.state == State::Seated;
                            let forced_away = n.hum.state == State::Seated
                                && s.npcs.forced.get(&humanoid).is_some_and(|req| {
                                    let norm = match req.as_str() {
                                        "RunningNoPhysics" | "StrafingNoPhysics" => "Running",
                                        other => other,
                                    };
                                    norm == "Dead" || State::from_name(norm).is_some_and(|st| st != State::Seated)
                                });
                            seat_off || seat_jump || forced_away
                        } else {
                            false
                        };
                        (!held || sit_false || !weld_ok || unseating).then_some((model, humanoid, root, seat))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (model, humanoid, root, seat) in to_release {
            self.unseat_humanoid(humanoid, seat, root);
            if let Some(s) = self.play.as_mut() {
                if let Some(n) = s.npcs.by_model.get_mut(&model) {
                    n.seat = NpcSeat::default();
                    s.npcs.seat_cooldowns.insert(humanoid, (seat, mech::SEAT_COOLDOWN_S));
                }
                s.physics.seat_humanoid(model, None);
            }
            released.insert(model);
        }
        for &model in models {
            let Some(s) = self.play.as_mut() else { break };
            let Some(n) = s.npcs.by_model.get_mut(&model) else { continue };
            let touched = n.seat.touched.take();
            let (humanoid, root) = (n.humanoid, n.root);
            if n.seat.seat.is_some() || !self.doc.exists(root) || !self.doc.exists(humanoid)
                || !ws.is_some_and(|w| self.doc.is_ancestor(w, humanoid))
                || hum_glue::state_machine_off(&self.doc, humanoid)
                || s.npcs.states_off.get(&humanoid).is_some_and(|o| o.contains("Seated"))
            {
                continue;
            }
            let refused = s.npcs.seat_cooldowns.get(&humanoid).map(|&(seat, _)| seat);
            if let Some((seat, _)) = self.seat_weld_holding(root) {
                self.with_side(Side::Server, |rt, _, _| {
                    rt.spawn_global("__rs_seated", vec![rt.inst(humanoid), rt.inst(seat)]);
                    rt.dispatch();
                });
                if let Some(n) = self.play.as_mut().and_then(|s| s.npcs.by_model.get_mut(&model)) {
                    n.seat = NpcSeat { seat: Some(seat), by_weld: true, ..Default::default() };
                }
            } else if let Some(seat) = touched.filter(|r| usable(&self.doc, *r) && refused != Some(*r)) {
                sit_reqs.push((seat, humanoid));
            }
        }
        for (seat, humanoid) in sit_reqs {
            if !seat_part(&self.doc, seat) || !ws.is_some_and(|w| self.doc.is_ancestor(w, seat)) {
                continue;
            }
            let Some(model) = self.doc.dom.get_by_ref(humanoid).map(|i| i.parent()) else {
                continue;
            };
            let Some(root) = self.play.as_ref().and_then(|s| {
                if s.npcs.states_off.get(&humanoid).is_some_and(|o| o.contains("Seated")) {
                    return None;
                }
                s.npcs
                    .by_model
                    .get(&model)
                    .filter(|n| n.humanoid == humanoid && n.seat.seat.is_none())
                    .map(|n| n.root)
            }) else {
                continue;
            };
            if matches!(
                self.doc.prop(humanoid, "EvaluateStateMachine"),
                Some(Variant::Bool(false))
            ) {
                continue;
            }
            if Self::root_is_anchored(&self.doc, root) || !self.seat_is_vacant(seat) || self.seat_weld_holding(root).is_some() {
                continue;
            }
            let by_sit = !usable(&self.doc, seat);
            self.with_side(Side::Server, |rt, _, _| {
                rt.spawn_global(
                    "__rs_seat",
                    vec![rt.inst(humanoid), rt.inst(seat), rt.inst(root)],
                );
                rt.dispatch();
            });
            let seat_root = self.seat_weld_holding(root)
                .filter(|&(s, _)| s == seat)
                .and_then(|hold| self.seat_root_xform_for(hold));
            if let Some(s) = self.play.as_mut() {
                if let Some(n) = s.npcs.by_model.get_mut(&model) {
                    n.seat = NpcSeat { seat: Some(seat), by_weld: by_sit, ..Default::default() };
                    if let Some(xf) = seat_root {
                        n.last_root = Some(xf);
                    }
                }
                s.physics.seat_humanoid(model, seat_root.map(|xf| (seat, xf)));
            }
        }
        released
    }

    /// Re-attach seated NPCs after `physics.sync` so a seat moved in
    /// `Stepped` / `PreSimulation` updates the kinematic target immediately,
    /// and a rebuilt dynamic seat/vehicle assembly gets a live `FixedJoint`.
    pub(super) fn resync_npc_seats(&mut self) {
        let seated: Vec<(Ref, Ref, Ref)> = self
            .play
            .as_ref()
            .map(|s| {
                s.npcs
                    .by_model
                    .iter()
                    .filter_map(|(&model, n)| n.seat.seat.map(|seat| (model, n.root, seat)))
                    .collect()
            })
            .unwrap_or_default();
        for (model, root, seat) in seated {
            if let Some(hold) = self.seat_weld_holding(root).filter(|&(s, _)| s == seat) {
                if let Some(xf) = self.seat_root_xform_for(hold) {
                    if let Some(s) = self.play.as_mut() {
                        s.physics.seat_humanoid(model, Some((seat, xf)));
                    }
                }
            }
        }
    }

    /// A dead one healed or hurt below 0 and not asked another state goes
    /// back to no Health (REE server/humanoid_death "dead, healed": Changed
    /// Health 0, no Died again; "dead, hurt": -10 to 0). A player's character
    /// too: Roblox's own Health script goes on healing it until it respawns.
    ///
    /// Runs after the server's scripts and before their changes leave for the
    /// clients, so that no client sees a dead one with Health. What hears the
    /// change runs with the next events, whose own healing is taken back too.
    pub(super) fn npc_keep_dead(&mut self) {
        let asked: Vec<Ref> = self.server_world().map_or_else(Vec::new, |w| w.requests.change_state.iter().map(|(h, _)| *h).collect());
        let Some(s) = self.play.as_ref() else { return };
        let characters = s.character.iter().chain(s.client_slots.iter().flatten().filter_map(|slot| slot.character.as_ref()));
        let healed: Vec<Ref> = s
            .npcs
            .dead
            .iter()
            .copied()
            .filter(|h| !s.npcs.forced.contains_key(h) && !asked.contains(h))
            .chain(characters.filter(|c| c.dead && self.doc.exists(c.rig.root)).map(|c| c.humanoid))
            .filter(|&h| match self.doc.prop_key(h, roblox_editor_core::ukey!("Health")) {
                Some(Variant::Float32(v)) => v != 0.0,
                Some(Variant::Float64(v)) => v != 0.0,
                _ => false,
            })
            .collect();
        if healed.is_empty() {
            return;
        }
        self.with_side(Side::Server, |rt, _, _| {
            for &h in &healed {
                rt.keep_dead(h);
            }
        });
        for h in healed {
            self.record(RepOp::Prop(h, "Health".into()));
        }
    }

    /// stepHumanoid for every other Humanoid (the player's: `hum_pre`).
    pub(super) fn npc_pre(&mut self, dt: f32) {
        let mut gone_npcs: Vec<Ref> = Vec::new();
        {
            let Some(s) = self.play.as_mut() else { return };
            // Drop dead NPC tracking once the Humanoid is destroyed. A dead
            // one healed stays Dead until it is asked another state (REE
            // server/humanoid_states "Dead, healed, to Running").
            s.npcs.dead.retain(|&h| self.doc.exists(h));
            s.npcs.sit_on.retain(|&(seat, h)| self.doc.exists(h) && self.doc.exists(seat));
            // (one that left the Workspace is taken up anew as it comes back,
            // a new rig: REE server/humanoid_states "out and in again")
            let left = s.server.as_mut().and_then(|x| x.world.as_mut()).map(|w| std::mem::take(&mut w.hums_left)).unwrap_or_default();
            if !left.is_empty() {
                // (a dead one too: back in, it starts over as Running and
                // dies again at 0, REE server/humanoid_death "dead, out and in")
                s.npcs.dead.retain(|h| !left.contains(h));
                let models: Vec<Ref> = s.npcs.by_model.iter().filter(|(_, n)| left.contains(&n.humanoid)).map(|(&m, _)| m).collect();
                if !models.is_empty() {
                    s.npcs.scan_in = 0;
                }
                gone_npcs.extend(models);
            }
            // A dead one asked another state leaves Dead for it, at its
            // Health (REE server/humanoid_states "Dead to Running": at 0 it
            // dies again the frame after; "Dead, healed, to GettingUp": it
            // goes on from there). Dead asked again is nothing.
            for (h, from) in std::mem::take(&mut s.npcs.redie) {
                if self.doc.exists(h) && s.npcs.dead.insert(h) {
                    s.npcs.events.push(NpcEvent::State(h, from, State::Dead, None));
                }
            }
            if !s.npcs.forced.is_empty() && !s.npcs.dead.is_empty() {
                let doc = &self.doc;
                let npcs = &mut s.npcs;
                let asked: Vec<(Ref, State)> = npcs
                    .forced
                    .iter()
                    .filter(|(h, _)| npcs.dead.contains(h))
                    .filter_map(|(&h, to)| {
                        let to = match to.as_str() {
                            "RunningNoPhysics" | "StrafingNoPhysics" => "Running",
                            other => other,
                        };
                        Some((h, State::from_name(to).filter(|&st| st != State::Dead)?))
                    })
                    .collect();
                npcs.forced.retain(|h, _| !npcs.dead.contains(h));
                for (h, to) in asked {
                    npcs.dead.remove(&h);
                    npcs.events.push(NpcEvent::State(h, State::Dead, to, None));
                    let alive = match doc.prop(h, "Health") {
                        Some(Variant::Float32(v)) => v > 0.0,
                        Some(Variant::Float64(v)) => v > 0.0,
                        _ => true,
                    };
                    if alive {
                        // (taken up again the frame after, in that state)
                        npcs.revived.insert(h, to);
                        npcs.scan_in = 1;
                    } else {
                        npcs.redie.push((h, to));
                    }
                }
            }
            s.physics.prune_humanoids(&self.doc);
        }
        for model in gone_npcs {
            self.npc_remove(model);
        }
        self.npc_journal();
        {
            let Some(s) = self.play.as_mut() else { return };
            if s.npcs.scan_in == 0 {
                s.npcs.scan_in = SCAN_EVERY;
                self.npc_scan();
            } else {
                s.npcs.scan_in -= 1;
            }
        }
        let models: Vec<Ref> = self.play.as_ref().map(|s| s.npcs.by_model.keys().copied().collect()).unwrap_or_default();
        let gravity = self.play.as_ref().map(|s| s.physics.gravity).unwrap_or(mech::GRAVITY);
        // (SetNetworkOwner(nil) on their root) against client-owned characters.
        // (In a client's own world every body is that client's.)
        if let Some(s) = self.play.as_mut().filter(|s| !s.npcs.client_made) {
            let mut server: Vec<Ref> = s
                .npcs
                .by_model
                .iter()
                .filter(|(_, n)| s.authority.server || s.part_manual_owner(&self.doc, n.root) == Some(Ref::none()))
                .map(|(m, _)| *m)
                .collect();
            let mut clients: Vec<Ref> = Vec::new();
            for (model, root) in s.all_alive_player_characters() {
                if s.authority.server || s.part_manual_owner(&self.doc, root) == Some(Ref::none()) {
                    server.push(model);
                } else {
                    clients.push(model);
                }
            }
            s.physics.set_ownership_split_multi(&clients, &server);
        }
        let stood_up = self.npc_seats(&models, dt, gravity);
        let workspace = self.doc.workspace();
        // Build bodies and apply script teleports before taking the frame's
        // floor snapshot. Every sensor reads the same collision world.
        for &model in &models {
            let Some((humanoid, root)) = self.play.as_ref().and_then(|s| s.npcs.by_model.get(&model)).map(|n| (n.humanoid, n.root)) else {
                continue;
            };
            if !self.doc.exists(humanoid) || !self.doc.exists(root) || !workspace.is_some_and(|ws| self.doc.is_ancestor(ws, model)) {
                self.npc_remove(model);
                continue;
            }
            let h_props = self.doc.dom.get_by_ref(humanoid).map(|i| &i.properties);
            let eval_sm = !matches!(
                h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("EvaluateStateMachine"))),
                Some(Variant::Bool(false))
            );
            if !eval_sm {
                // Keep an existing hold in sync with its weld even while state
                // evaluation is paused. Don't initiate a sit or jump here.
                if let Some(hold) = self.seat_weld_holding(root) {
                    let target = self.seat_root_xform_for(hold).map(|xf| (hold.0, xf));
                    if let Some(s) = self.play.as_mut() {
                        s.physics.seat_humanoid(model, target);
                    }
                }
                if let Some(s) = self.play.as_mut() {
                    s.physics.set_humanoid_ctl(model, None);
                    if let Some(n) = s.npcs.by_model.get(&model) {
                        hum_glue::sync_loose_limbs(&mut self.doc, &mut s.physics, model, &n.rig, n.hum.state, false, None);
                    }
                }
                continue;
            }
            let health = match h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("Health"))) {
                Some(Variant::Float32(v)) => *v,
                Some(Variant::Float64(v)) => *v as f32,
                _ => 100.0,
            };
            let dead_disabled = self
                .play
                .as_ref()
                .is_some_and(|s| s.npcs.states_off.get(&humanoid).is_some_and(|o| o.contains("Dead")));
            let requires_neck = !matches!(
                h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("RequiresNeck"))),
                Some(Variant::Bool(false))
            );
            let cached_neck = self.play.as_ref().and_then(|s| s.npcs.by_model.get(&model)?.neck_joint);
            let found_neck = if requires_neck {
                let r15 = roblox_editor_render::scene::enum_u32(
                    h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("RigType"))).cloned(),
                ) == Some(1);
                roblox_editor_engine::runtime::domains::anim::find_neck_joint(&self.doc, model, r15, cached_neck)
            } else {
                None
            };
            let has_neck = found_neck.is_some();
            let (lost_neck, lived, was_healthy) = if let Some(n) = self.play.as_mut().and_then(|s| s.npcs.by_model.get_mut(&model)) {
                let lost = requires_neck && n.had_neck && !has_neck;
                n.had_neck = has_neck;
                n.neck_joint = found_neck;
                if health > 0.0 {
                    n.lived = true;
                }
                let prev_healthy = n.healthy[1];
                n.healthy = [prev_healthy, health > 0.0];
                (lost, n.lived, prev_healthy)
            } else {
                (false, false, false)
            };
            // (or a script's Health write above 0 saw it alive: REE
            // server/humanoid_death "50 and 0 before the first step")
            let lived = lived
                || (health <= 0.0
                    && self
                        .with_side(Side::Server, |rt, _, _| roblox_editor_engine::runtime::domains::anim::humanoid_lived(&rt.lua, humanoid))
                        .unwrap_or(false));
            if ((lived && health <= 0.0) || lost_neck) && !dead_disabled {
                // (one asked another state in the frame it dies goes there
                // first, and dies the frame after: REE server/humanoid_states
                // "and killed")
                let asked_first = self.play.as_mut().is_some_and(|s| {
                    !s.npcs.dead.contains(&humanoid) && s.npcs.forced.get(&humanoid).is_some_and(|to| to != "Dead")
                });
                if !asked_first {
                    self.kill_npc(humanoid, was_healthy);
                    continue;
                }
            }
            if matches!(
                self.doc.dom.get_by_ref(root).and_then(|i| i.properties.get(&roblox_editor_core::ukey!("Anchored"))),
                Some(Variant::Bool(true))
            ) {
                self.npc_remove(model);
                continue;
            }
            // A script moving a joint (its C0 each frame, as procedural
            // animation does) needs only that joint's frames read again.
            if let Some(n) = self.play.as_mut().and_then(|s| s.npcs.by_model.get_mut(&model)) {
                if let Some(v) = n.view.as_mut().filter(|v| !v.reframed.is_empty()) {
                    let joints = std::mem::take(&mut v.reframed);
                    if !v.stale {
                        v.stale = !joints.into_iter().all(|j| n.rig.reframe(&self.doc, j));
                        n.rest = None;
                        n.posed_on = None;
                    }
                }
            }
            if self.play.as_ref().and_then(|s| s.npcs.by_model.get(&model)).is_some_and(|n| n.view.as_ref().is_none_or(|v| v.stale)) {
                let rig_key = rig::joints_key(&self.doc, model);
                if let Some(s) = self.play.as_mut() {
                    // Rebuild or refresh joints/attached parts BEFORE rebuilding
                    // `npc_view`, so `view.parts` and `s.physics.skip` stay in
                    // lockstep with every descendant and external carried part.
                    if let Some(n) = s.npcs.by_model.get_mut(&model) {
                        if n.rig_key != rig_key {
                            n.rig_key = rig_key;
                            n.rig = rig::Rig::read(&self.doc, model);
                        } else {
                            n.rig.refresh_attached(&self.doc, model);
                        }
                        n.rest = None;
                        n.posed_on = None;
                    }
                    npc_view(&self.doc, &mut s.npcs, model);
                    let loose = s.physics.is_humanoid_articulated(model);
                    if let Some(n) = s.npcs.by_model.get_mut(&model) {
                        if let Some(view) = n.view.as_ref() {
                            if loose {
                                n.parts = view.parts.clone();
                            } else {
                                let now: HashSet<Ref> = view.parts.iter().copied().collect();
                                let mut changed: Vec<Ref> = Vec::new();
                                for &r in &view.parts {
                                    if s.physics.skip.insert(r) {
                                        changed.push(r);
                                    }
                                }
                                s.physics.release_limbs(model, n.rig.loose.iter().copied());
                                for &r in &n.parts {
                                    if !now.contains(&r) && !n.rig.loose.contains(&r) {
                                        s.physics.skip.remove(&r);
                                        if self.doc.exists(r) {
                                            changed.push(r);
                                        }
                                    }
                                }
                                n.parts = view.parts.clone();
                                if !changed.is_empty() {
                                    s.physics.refresh(changed);
                                }
                            }
                        }
                    }
                }
            }
            let doc_root = roblox_editor_render::scene::xform_of(&self.doc, root);
            let seat = self.play.as_ref().and_then(|s| s.npcs.by_model.get(&model)?.seat.seat);
            // Rigidly joined to a part outside it whose assembly it joins (a
            // cart, whoever carries it, an Anchored part), it is held as in a
            // seat (the player's: `weld_hold`).
            let grounded = roblox_editor_engine::runtime::domains::world::part::with_graph(&self.doc, |g| g.grounded(&self.doc, root));
            let hold = match seat {
                Some(seat) => self.seat_weld_holding(root).filter(|(r, _)| *r == seat)
                    .and_then(|hold| self.seat_root_xform_for(hold)).map(|at| (seat, at)),
                None => Self::joined_outside(&self.doc, model, root, |_| false).and_then(|(part, frame)| {
                    let at = roblox_editor_render::scene::xform_of(&self.doc, part)?;
                    Some((part, roblox_editor_engine::ltypes::cf_mul(&at, &frame)))
                }),
            };
            // The body, at the parts' poses (only when it is built or its
            // parts may have changed).
            let posed = |doc: &Document, list: &[Ref]| -> Vec<(Ref, Xform)> {
                list.iter().filter_map(|r| roblox_editor_render::scene::xform_of(doc, *r).map(|x| (*r, x))).collect()
            };
            {
                let s = self.play.as_mut().expect("playing");
                let Some(n) = s.npcs.by_model.get_mut(&model) else { continue };
                let view = n.view.as_mut().expect("npc view");
                if s.physics.is_humanoid_articulated(model) {
                    // Articulated Ragdoll/Physics NPC: parts live in general physics;
                    // register any late-added parts so they stay attached to the ragdoll.
                    let parts = posed(&self.doc, &view.parts);
                    s.physics.join_loose_humanoid(model, &parts);
                } else if !s.physics.has_humanoid(model) {
                    let parts = posed(&self.doc, &view.parts);
                    s.physics.add_humanoid(&self.doc, model, root, &parts);
                    view.verified = None;
                    n.last_root = doc_root;
                } else {
                    let sig = s.physics.humanoid_sig_of(model);
                    if !view.verified.as_ref().is_some_and(|(at, waits)| Some(*at) == sig && waits.unchanged()) {
                        let waits = roblox_editor_physics::physics::Physics::humanoid_waits(&self.doc, &view.parts);
                        let parts = posed(&self.doc, &view.parts);
                        s.physics.refresh_humanoid(&self.doc, model, root, &parts);
                        view.verified = s.physics.humanoid_sig_of(model).map(|sig| (sig, waits));
                    }
                    // A script moved the root: the whole assembly goes there.
                    let last = n.last_root;
                    if let (Some(last), Some(xf)) = (last, doc_root) {
                        if (xf.pos - last.pos).length() > 1e-4 || !(xf.rot - last.rot).abs_diff_eq(Mat3::ZERO, 1e-4) {
                            s.physics.teleport_humanoid(model, &xf);
                            n.last_root = Some(xf);
                        }
                    }
                }
                n.root_seen = doc_root.filter(|_| hold.is_none()).map(|at| (at, Self::root_is_anchored(&self.doc, root), grounded));
                if let Some((_, at)) = hold {
                    n.last_root = Some(at);
                }
                if !s.physics.is_humanoid_articulated(model) {
                    s.physics.seat_humanoid(model, hold);
                    // (a limb of its own Anchored)
                    s.physics.anchor_humanoid(model, doc_root.filter(|_| grounded && hold.is_none()));
                }
                if let Some(ctl) = s.physics.humanoid_ctl(model) {
                    n.hum = ctl.hum.clone();
                }
                if let Some(body) = s.physics.humanoid_body_handle(model) {
                    if view.applied_collide != Some(body) {
                        s.physics.sync_humanoid_collide(model, &view.collide);
                        let cg_key = roblox_editor_core::ukey!("CollisionGroup");
                        let groups: Vec<(Ref, &str)> = view
                            .parts
                            .iter()
                            .map(|&r| {
                                let g = match self.doc.dom.get_by_ref(r).and_then(|i| i.properties.get(&cg_key)) {
                                    Some(Variant::String(s)) if !s.is_empty() => s.as_str(),
                                    _ => roblox_editor_core::collision_groups::DEFAULT,
                                };
                                (r, g)
                            })
                            .collect();
                        s.physics.sync_humanoid_groups(model, groups);
                        view.applied_collide = Some(body);
                    }
                }
            }
        }
        let sensed = {
            let _scope = roblox_editor_core::bench::scope("npc_floor");
            let cam_pos = self.cam.pos;
            let s = self.play.as_ref().expect("playing");
            let physics = &*s.physics;
            let npcs = &s.npcs.by_model;
            let doc = &self.doc;
            let sense = |model: Ref| {
                let npc = npcs.get(&model)?;
                let view = npc.view.as_ref()?;
                let (root, v, w) = physics.humanoid_root(model)?;
                let live_hip_height = match doc
                    .dom
                    .get_by_ref(npc.humanoid)
                    .and_then(|i| i.properties.get(&roblox_editor_core::ukey!("HipHeight")))
                {
                    Some(Variant::Float32(v)) => *v,
                    Some(Variant::Float64(v)) => *v as f32,
                    _ => 0.0,
                };
                let mut sh = npc.shape;
                let live_hip = view.legs + live_hip_height;
                let hip_changed = (sh.hip - live_hip).abs() > 1e-4;
                sh.hip = live_hip;
                let (floor, reused) = if senses_floor(npc.hum.state) {
                    let cached_hit = (!hip_changed).then(|| npc.cached_floor).flatten().and_then(|(last_pos, f, age)| {
                        let max_age: u8 = if cfg!(target_arch = "wasm32")
                            && root.pos.distance_squared(cam_pos) > 120.0 * 120.0
                        {
                            20
                        } else {
                            12
                        };
                        let move_tol_sq = if cfg!(target_arch = "wasm32")
                            && root.pos.distance_squared(cam_pos) > 120.0 * 120.0
                        {
                            0.16
                        } else {
                            0.0025
                        };
                        let still_valid = age < max_age
                            && npc.had_floor
                            && f.0.v == Vec3::ZERO
                            && f.0.w == Vec3::ZERO
                            && physics.floor_static(f.1)
                            && f.1.is_none_or(|p| doc.dom.get_by_ref(p).is_some())
                            && (root.pos - last_pos).length_squared() <= move_tol_sq
                            && (v.length_squared() < 0.01
                                || (cfg!(target_arch = "wasm32")
                                    && root.pos.distance_squared(cam_pos) > 120.0 * 120.0
                                    && v.y.abs() < 0.25));
                        still_valid.then_some(f)
                    });
                    if let Some(f) = cached_hit {
                        (Some(f), true)
                    } else {
                        (
                            physics.humanoid_floor(
                                doc, model, root.pos, glam::Quat::from_mat3(&root.rot),
                                &sh, npc.had_floor, &view.own,
                            ),
                            false,
                        )
                    }
                } else {
                    (None, false)
                };
                let coming = if floor.is_none() && matches!(npc.hum.state, State::Freefall | State::Landed) {
                    physics.floor_on_the_way(doc, model, root.pos, glam::Quat::from_mat3(&root.rot), &npc.shape, v, dt, &view.own)
                } else {
                    None
                };
                let floor = floor.or(coming.map(|c| c.0));
                Some((model, npc.humanoid, npc.root, root, v, w, floor, reused, coming.map(|c| c.1)))
            };
            match rig::character_pool(npcs.len()) {
                Some(pool) => pool.install(|| models.into_par_iter().map(sense).collect::<Vec<_>>()),
                None => models.into_iter().map(sense).collect::<Vec<_>>(),
            }
        };
        // Humanoids whose Jump latch the state machine used up this frame.
        let mut limbs: Vec<(Ref, bool)> = Vec::new();
        let mut jump_spent: Vec<Ref> = Vec::new();
        let mut sit_spent: Vec<Ref> = Vec::new();
        let mut ps_spent: Vec<Ref> = Vec::new();
        for (model, humanoid, root, root_xf, root_v, root_w, floor, floor_reused, catch) in sensed.into_iter().flatten() {
            let h_props = self.doc.dom.get_by_ref(humanoid).map(|i| &i.properties);
            let f = |name: rbx_dom_weak::Ustr, d: f32| match h_props.and_then(|p| p.get(&name)) {
                Some(Variant::Float32(v)) => *v,
                Some(Variant::Float64(v)) => *v as f32,
                _ => d,
            };
            let b = |name: rbx_dom_weak::Ustr, d: bool| match h_props.and_then(|p| p.get(&name)) {
                Some(Variant::Bool(v)) => *v,
                _ => d,
            };
            // The Humanoid's values (the server's).
            let speed = f(roblox_editor_core::ukey!("WalkSpeed"), mech::WALK_SPEED);
            let jump_velocity = if b(roblox_editor_core::ukey!("UseJumpPower"), true) {
                f(roblox_editor_core::ukey!("JumpPower"), mech::JUMP_POWER)
            } else {
                ((2.0 * gravity * f(roblox_editor_core::ukey!("JumpHeight"), mech::JUMP_HEIGHT)).max(0.0).sqrt() / mech::JUMP_TAKEOFF_FACTOR).clamp(0.0, mech::JUMP_SPEED_MAX)
            };
            let max_slope = f(roblox_editor_core::ukey!("MaxSlopeAngle"), mech::MAX_SLOPE_DEG);
            let hip_height = f(roblox_editor_core::ukey!("HipHeight"), 0.0);
            let auto_rotate = b(roblox_editor_core::ukey!("AutoRotate"), true);
            let platform = b(roblox_editor_core::ukey!("PlatformStand"), false);
            let jump_prop = b(roblox_editor_core::ukey!("Jump"), false);
            if !b(roblox_editor_core::ukey!("EvaluateStateMachine"), true) {
                if let Some(s) = self.play.as_mut() {
                    s.physics.set_humanoid_ctl(model, None);
                }
                continue;
            }
            let move_dir = match h_props.and_then(|p| p.get(&roblox_editor_core::ukey!("MoveDirection"))) {
                Some(Variant::Vector3(v)) => Vec3::new(v.x, v.y, v.z),
                _ => Vec3::ZERO,
            };
            let move_dir = if move_dir.is_finite() { move_dir.clamp_length_max(1.0) } else { Vec3::ZERO };
            let sit = matches!(self.doc.prop(humanoid, "Sit"), Some(Variant::Bool(true)));
            let s = self.play.as_mut().expect("playing");
            let Some(n) = s.npcs.by_model.get_mut(&model) else { continue };
            let mut active_seat = n.seat.seat;
            n.cached_floor = match floor {
                Some(_) if floor_reused => n.cached_floor.map(|(p, f, age)| (p, f, age.saturating_add(1))),
                Some(fl) => Some((root_xf.pos, fl, 0)),
                None => None,
            };
            let Some(view) = n.view.as_ref() else { continue };
            // Humanoid:MoveTo's walk (play_game.rs keeps the target).
            let mut dir = move_dir;
            let mut mag = move_dir.length().min(1.0);
            if Vec3::new(dir.x, 0.0, dir.z) == Vec3::ZERO {
                if let Some(w) = s.game.walk_target(humanoid) {
                    let mut to = w - root_xf.pos;
                    to.y = 0.0;
                    if to.length() >= mech::MOVE_TO_REACHED {
                        dir = to.normalize();
                        mag = 1.0;
                    }
                }
            }
            n.had_floor = floor.is_some();
            n.hum.catch = catch;
            n.floor_part = floor.and_then(|f| f.1);
            n.shape.hip = view.legs + hip_height;
            let full_hip = n.shape.root_size.y * 0.5 + view.legs + hip_height;
            let forced = s.npcs.forced.remove(&humanoid);
            let off = s.npcs.states_off.get(&humanoid);
            let is_off = |name: &str| off.is_some_and(|set| set.contains(name));
            let jump_allowed = jump_velocity > 0.0 && !is_off("Jumping");
            let jump = (std::mem::take(&mut n.jump) || jump_prop) && jump_allowed;
            let unseat_jump = jump && sit && n.hum.state == State::Seated;
            if unseat_jump {
                sit_spent.push(humanoid);
                s.npcs.events.push(NpcEvent::Prop(humanoid, "Sit"));
            }
            let unstand_jump = jump && platform && n.hum.state == State::PlatformStanding;
            if unstand_jump {
                ps_spent.push(humanoid);
                s.npcs.events.push(NpcEvent::Prop(humanoid, "PlatformStand"));
            }
            let sit_eff = sit && !unseat_jump && !is_off("Seated");
            let platform_eff = platform && !unstand_jump && !is_off("PlatformStanding");
            let (in_water, submerged) = if is_off("Swimming") {
                (false, false)
            } else {
                s.physics.humanoid_water_state(root_xf.pos, root_xf.rot, n.shape.root_size)
            };
            let scale = roblox_editor_render::scene::f32_of(self.doc.prop(model, "Scale"))
                .filter(|v| v.is_finite() && *v > 1e-3)
                .unwrap_or(1.0);
            let ladder = if !is_off("Climbing")
                && matches!(n.hum.state, State::Running | State::Freefall | State::Climbing)
            {
                let facing = -root_xf.rot.z_axis;
                let facing = Vec3::new(facing.x, 0.0, facing.z).normalize_or(Vec3::NEG_Z);
                let reach = (if n.r6 { mech::CLIMB_REACH } else { mech::CLIMB_REACH_R15 }) * scale;
                let height = n.shape.hip + n.shape.root_size.y * 0.5;
                s.physics.ladder_normal_scaled(&self.doc, root_xf.pos, facing, height, reach, &view.own).is_some()
            } else {
                false
            };
            let inp = FrameIn {
                dt,
                move_dir: dir,
                move_mag: mag,
                walk_speed: speed,
                auto_rotate,
                camera_relative: None,
                jump,
                jump_velocity,
                sit: sit_eff,
                has_seat: n.seat.seat.is_some() || stood_up.contains(&model),
                platform_stand: platform_eff,
                dead: false,
                anchored: false,
                floor: floor.map(|f| f.0),
                full_hip,
                cos_max_slope: max_slope.to_radians().cos(),
                ladder,
                in_water,
                submerged,
                scale,
                root_rot: root_xf.rot,
                root_pos: root_xf.pos,
                root_v,
                root_w,
                torso_up: Some(root_xf.rot.y_axis),
                no_neck: false,
            };
            let mut want_die = false;
            let dead = s.npcs.dead.contains(&humanoid);
            let change = if let Some(req) = forced {
                let norm = match req.as_str() {
                    "RunningNoPhysics" | "StrafingNoPhysics" => "Running",
                    other => other,
                };
                // (Dead asked kills one whose Dead is switched off too; a dead
                // one asked another state leaves Dead for it, and dies again
                // while its Health is 0: REE server/humanoid_states "to Dead,
                // switched off", "Dead to Running")
                if norm == "Dead" {
                    want_die = !dead;
                    None
                } else if let Some(to) = State::from_name(norm) {
                    if dead {
                        s.npcs.dead.remove(&humanoid);
                        n.hum.state = State::Dead;
                    }
                    n.hum.force_state(to, &inp)
                } else {
                    None
                }
            } else if n.hum.state == State::Physics {
                None
            } else {
                n.hum.frame_enabled(&inp, |st| !is_off(st.enum_name())).changed
            };
            // (a new rig's first step with nothing else to do: from
            // RunningNoPhysics, where it was born, to Running; `NpcEvent::State`
            // with Running both ways says so)
            if std::mem::take(&mut n.born) && change.is_none() && n.hum.state == State::Running && !want_die {
                s.npcs.events.push(NpcEvent::State(humanoid, State::Running, State::Running, None));
            }
            if want_die {
                let was_healthy = n.healthy[1];
                self.kill_npc(humanoid, was_healthy);
                continue;
            }
            // Leaving Seated via ChangeState or PlatformStand must release the
            // seat weld, Occupant, SeatPart, and physics hold in the same frame
            // (before Seated/StateChanged events fire), not a frame late.
            if matches!(change, Some((State::Seated, _))) {
                if let Some(seat) = active_seat.take() {
                    self.unseat_humanoid(humanoid, seat, root);
                    let Some(s) = self.play.as_mut() else { continue };
                    if let Some(n) = s.npcs.by_model.get_mut(&model) {
                        n.seat = NpcSeat::default();
                        s.npcs.seat_cooldowns.insert(humanoid, (seat, mech::SEAT_COOLDOWN_S));
                    }
                    s.physics.seat_humanoid(model, None);
                }
            }
            let s = self.play.as_mut().expect("playing");
            let Some(n) = s.npcs.by_model.get_mut(&model) else { continue };
            // (leaving Seated clears Sit, leaving PlatformStanding clears
            // PlatformStand, a request's way out too; Sit and PlatformStand
            // set together seat it first: REE server/humanoid_states "Sit and
            // PlatformStand", "PlatformStand, then Sit", "PlatformStand, asked
            // Running", "Seated, asked Physics")
            if matches!(change, Some((State::Seated, _)))
                && matches!(self.doc.prop(humanoid, "Sit"), Some(Variant::Bool(true)))
                && !unseat_jump
            {
                sit_spent.push(humanoid);
                s.npcs.events.push(NpcEvent::Prop(humanoid, "Sit"));
            }
            if matches!(change, Some((State::PlatformStanding, _))) && platform && !unstand_jump {
                ps_spent.push(humanoid);
                s.npcs.events.push(NpcEvent::Prop(humanoid, "PlatformStand"));
            }
            // Humanoid.Jump is a latch cleared on any state transition.
            if jump_prop && change.is_some() {
                jump_spent.push(humanoid);
                s.npcs.events.push(NpcEvent::Prop(humanoid, "Jump"));
            }
            // (the arbiter answers for the new state and targets: see hum_pre)
            let level = match s.physics.humanoid_body(model) {
                Some(body) => n.hum.level(&body, s.physics.floor_static(n.floor_part), s.physics.humanoid_touching_moving(model), false),
                None => 1,
            };
            let loose = hum_glue::sync_loose_limbs(&mut self.doc, &mut s.physics, model, &n.rig, n.hum.state, true, None);
            if let Some((from, to)) = change {
                // A script-driven ragdoll keeps its own collision choices.
                if let Some(view) = n.view.as_ref().filter(|_| !loose) {
                    limbs.extend(view.collide.iter().filter_map(|(&r, &on)| {
                        let want = hum_glue::state_collision(&self.doc.dom.get_by_ref(r)?.name, to)?;
                        (on != want).then_some((r, want))
                    }));
                }
                n.last_speed = if to == State::Running { 0.0 } else { -1.0 };
                let seat_ev = (to == State::Seated).then_some(active_seat).flatten();
                s.npcs.events.push(NpcEvent::State(humanoid, from, to, seat_ev));
            }
            // Humanoid.Running / Swimming / Climbing (Studio: see hum_pre).
            let sp = match n.hum.state {
                State::Running => Some(Vec3::new(root_v.x, 0.0, root_v.z).length()),
                State::Swimming => Some(root_v.length()),
                State::Climbing => Some(root_v.y),
                _ => None,
            };
            let mut ev = None;
            if let Some(sp) = sp {
                let sp = if sp.abs() < 0.5 { 0.0 } else { sp };
                let last = n.last_speed;
                let sign = (last < 0.0 && sp > 0.0) || (last > 0.0 && sp < 0.0);
                if sp.abs() < last.abs() * 0.95 || last.abs() * 1.05 < sp.abs() || sign {
                    n.last_speed = sp;
                    ev = Some(if n.hum.state == State::Running {
                        NpcEvent::Running(humanoid, sp)
                    } else {
                        NpcEvent::Move(humanoid, n.hum.state.enum_name(), sp)
                    });
                }
            }
            let ceiling = n.hum.state == State::Jumping
                && n.view.as_ref().is_some_and(|v| {
                    let head_y = v
                        .head
                        .and_then(|h| roblox_editor_render::scene::vec3_of(self.doc.prop(h, "Size")))
                        .map(|sz| sz.y);
                    let rot = glam::Quat::from_mat3(&root_xf.rot);
                    s.physics.jump_ceiling(root_xf.pos, rot, n.shape.root_size, head_y, &v.own)
                });
            let step = StepIn { floor: floor.map(|f| f.0), full_hip, cos_max_slope: inp.cos_max_slope, ladder, jump_velocity, accel_scale: 1.0, ceiling };
            let state_after = n.hum.state;
            let ctl = HumCtl { hum: n.hum.clone(), step, floor_part: n.floor_part, hrp: root, last: Default::default(), level };
            let freefall = state_after == State::Freefall;
            s.npcs.events.extend(ev);
            s.physics.set_humanoid_ctl(model, Some(ctl));
            if let (Some(body), Some(view)) = (
                s.physics.humanoid_body_handle(model),
                n.view.as_mut(),
            ) {
                if view.applied_freefall != Some((body, freefall)) {
                    let parts = [root, view.head.unwrap_or(root)];
                    s.physics.humanoid_air_friction(model, &parts, freefall);
                    view.applied_freefall = Some((body, freefall));
                }
            }
        }
        for (r, on) in limbs {
            if let Some(inst) = self.doc.dom.get_by_ref_mut(r) {
                inst.properties.insert(ustr("CanCollide"), Variant::Bool(on));
            }
            self.doc.mark_prop(r, ustr("CanCollide"));
            self.record(RepOp::Prop(r, "CanCollide".into()));
        }
        for humanoid in jump_spent {
            if let Some(inst) = self.doc.dom.get_by_ref_mut(humanoid) {
                inst.properties.insert(ustr("Jump"), Variant::Bool(false));
            }
            self.doc.mark_prop(humanoid, ustr("Jump"));
            self.record(RepOp::Prop(humanoid, "Jump".into()));
        }
        for humanoid in sit_spent {
            if let Some(inst) = self.doc.dom.get_by_ref_mut(humanoid) {
                inst.properties.insert(ustr("Sit"), Variant::Bool(false));
            }
            self.doc.mark_prop(humanoid, ustr("Sit"));
            self.record(RepOp::Prop(humanoid, "Sit".into()));
        }
        for humanoid in ps_spent {
            if let Some(inst) = self.doc.dom.get_by_ref_mut(humanoid) {
                inst.properties.insert(ustr("PlatformStand"), Variant::Bool(false));
            }
            self.doc.mark_prop(humanoid, ustr("PlatformStand"));
            self.record(RepOp::Prop(humanoid, "PlatformStand".into()));
        }
    }

    /// What changed in the document since the last frame: the characters
    /// whose parts (or anything read from them) it touched look again.
    /// Motion (CFrame, velocities, joint transforms) and looks don't change
    /// what a body is made of; anything else on a part, a rename of any
    /// descendant, and any tree change inside a model does.
    fn npc_journal(&mut self) {
        let marks = self.doc.marks_for(doc::Reader::Npcs);
        let Some(s) = self.play.as_mut() else { return };
        // (The players' characters are bodies of the server's world: `ensure_hum_body`.)
        let (mines, carried) = if s.npcs.client_made {
            Default::default()
        } else {
            (s.all_player_character_models(), s.all_player_carried_parts())
        };
        let mut dirty_players: HashSet<Ref> = if matches!(marks, doc::Marks::All) {
            mines.iter().copied().collect()
        } else {
            HashSet::default()
        };
        {
            if let doc::Marks::Some(list) = &marks {
                // (a seat that arrives in Play is heard as the others are)
                for m in list {
                    if let doc::Mark::Tree(t) = *m {
                        for r in self.doc.walk(t) {
                            if seat_part(&self.doc, r) {
                                s.physics.hear_touches(r);
                            }
                        }
                    }
                }
            }
            let npcs = &mut s.npcs;
            // The scan's Humanoids: new ones arrive by tree changes.
            npcs.cands_pos = self.doc.journal_end();
            match (&marks, npcs.cands.as_mut()) {
                (doc::Marks::All, _) => {
                    npcs.cands = None;
                    npcs.scan_in = 0;
                }
                (doc::Marks::Some(list), Some(cands)) => {
                    for m in list {
                        match *m {
                            doc::Mark::Tree(t) => {
                                for r in self.doc.walk(t) {
                                    if self.doc.class_of(r).is_some_and(|c| c == "Humanoid") {
                                        if cands.insert(r) {
                                            npcs.scan_in = 0;
                                        } else {
                                            // Re-parented existing Humanoid into Workspace: rescan promptly.
                                            let model = self.doc.dom.get_by_ref(r).map(|i| i.parent());
                                            if model.is_some_and(|m| !npcs.by_model.contains_key(&m)) {
                                                npcs.scan_in = 0;
                                            }
                                        }
                                    }
                                }
                            }
                            doc::Mark::Prop(r, name) if name.as_str() == "Anchored" => {
                                if matches!(self.doc.prop_key(r, name), Some(Variant::Bool(false))) {
                                    let model = self.doc.dom.get_by_ref(r).map(|i| i.parent());
                                    if model.is_some_and(|m| !npcs.by_model.contains_key(&m)) {
                                        npcs.scan_in = 0;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                (doc::Marks::Some(list), None) => {
                    for m in list {
                        if let doc::Mark::Tree(t) = *m {
                            if self.doc.walk(t).any(|r| self.doc.class_of(r).is_some_and(|c| c == "Humanoid")) {
                                npcs.scan_in = 0;
                                break;
                            }
                        }
                    }
                }
            }
            let mut dirty: Vec<Ref> = Vec::new();
            let mut reframed: Vec<(Ref, Ref)> = Vec::new();
            match marks {
                doc::Marks::All => dirty.extend(npcs.by_model.keys().copied()),
                doc::Marks::Some(list) => {
                    thread_local! {
                        static MOTION: Vec<rbx_dom_weak::Ustr> = [
                            "CFrame", "Velocity", "RotVelocity", "AssemblyLinearVelocity", "AssemblyAngularVelocity",
                            "Position", "Orientation", "Rotation", "Transform", "LocalTransparencyModifier",
                            "Transparency", "Color", "BrickColor", "Color3uint8", "Reflectance", "CastShadow", "Locked",
                        ]
                        .iter()
                        .map(|n| ustr(n))
                        .collect();
                    }
                    let name_key = roblox_editor_core::ukey!("Name");
                    let cf_key = roblox_editor_core::ukey!("CFrame");
                    let tr_key = roblox_editor_core::ukey!("Transform");
                    let alv_key = roblox_editor_core::ukey!("AssemblyLinearVelocity");
                    let aav_key = roblox_editor_core::ukey!("AssemblyAngularVelocity");
                    let mark_joint_endpoints = |j: Ref, dirty: &mut Vec<Ref>, dirty_players: &mut HashSet<Ref>| {
                        if let Some((a, b)) = roblox_editor_core::body::joint_parts(&self.doc, j) {
                            for ep in [a, b] {
                                if let Some(&(model, _)) = npcs.member_of.get(&ep) {
                                    dirty.push(model);
                                }
                                dirty_players.extend(carried.get(&ep));
                                let mut cur = ep;
                                while let Some(i) = self.doc.dom.get_by_ref(cur) {
                                    if mines.contains(&cur) {
                                        dirty_players.insert(cur);
                                        break;
                                    }
                                    cur = i.parent();
                                }
                            }
                        }
                    };
                    // A rigid joint's C0, C1 or attachment moved: the rigs it
                    // holds a part of are behind.
                    let mut reframe = |j: Ref, dirty_players: &mut HashSet<Ref>| {
                        let Some((a, b)) = roblox_editor_core::body::joint_parts(&self.doc, j) else { return };
                        for ep in [a, b] {
                            if let Some(&(model, _)) = npcs.member_of.get(&ep) {
                                if !reframed.contains(&(model, j)) {
                                    reframed.push((model, j));
                                }
                            }
                            // (`ensure_hum_body` watches the joints of a
                            // player's own rig every frame.)
                            let mut cur = ep;
                            while let Some(i) = self.doc.dom.get_by_ref(cur) {
                                if mines.contains(&cur) {
                                    if !rig::in_joints_key(&self.doc, cur, j) {
                                        dirty_players.insert(cur);
                                    }
                                    break;
                                }
                                cur = i.parent();
                            }
                        }
                    };
                    // The models that carry a part from outside themselves, found when
                    // the first removed instance asks: a character that goes is a
                    // hundred of them, and nothing moves while the marks are read.
                    let carriers = std::cell::OnceCell::new();
                    let find_carriers = || -> Vec<Ref> {
                        let outside = |model: Ref, n: &Npc| n.parts.iter().any(|p| !self.doc.is_ancestor(model, *p));
                        npcs.by_model.iter().filter(|(model, n)| outside(**model, n)).map(|(model, _)| *model).collect()
                    };
                    MOTION.with(|motion| {
                        for m in list {
                            match m {
                                doc::Mark::Prop(r, name) => {
                                    // 98%+ of per-frame marks are pose/velocity writes; skip before hashing member_of.
                                    if name == cf_key {
                                        for &j in s.physics.rigid_joints_at(r) {
                                            reframe(j, &mut dirty_players);
                                        }
                                        continue;
                                    }
                                    if name == tr_key || name == alv_key || name == aav_key {
                                        continue;
                                    }
                                    if matches!(name.as_str(), "C0" | "C1") {
                                        reframe(r, &mut dirty_players);
                                        continue;
                                    }
                                    let is_joint_prop = matches!(
                                        name.as_str(),
                                        "Part0" | "Part1" | "Part0Internal" | "Part1Internal" | "Enabled" | "Attachment0" | "Attachment1" | "IsKinematic"
                                    );
                                    if let Some(&(model, part)) = npcs.member_of.get(&r) {
                                        let relevant = if part { !motion.contains(&name) } else { name == name_key || is_joint_prop };
                                        if relevant {
                                            dirty.push(model);
                                        }
                                    }
                                    if is_joint_prop {
                                        let mut cur = r;
                                        while let Some(i) = self.doc.dom.get_by_ref(cur) {
                                            if npcs.by_model.contains_key(&cur) {
                                                dirty.push(cur);
                                            }
                                            if mines.contains(&cur) {
                                                dirty_players.insert(cur);
                                                break;
                                            }
                                            cur = i.parent();
                                        }
                                        mark_joint_endpoints(r, &mut dirty, &mut dirty_players);
                                    }
                                }
                                doc::Mark::Tree(r) => {
                                    if let Some(&(model, _)) = npcs.member_of.get(&r) {
                                        dirty.push(model);
                                    }
                                    if self.doc.class_of(r).is_some_and(|c| roblox_editor_core::body::is_rigid_joint(&c)) {
                                        mark_joint_endpoints(r, &mut dirty, &mut dirty_players);
                                    } else if !self.doc.exists(r) {
                                        // A removed external joint could detach a carried external part.
                                        if carriers.get().is_none() {
                                            dirty.extend(carriers.get_or_init(find_carriers));
                                        }
                                        dirty_players.extend(mines.iter().copied());
                                    }
                                    // Something new under a model (or moved into one).
                                    let mut cur = r;
                                    while let Some(i) = self.doc.dom.get_by_ref(cur) {
                                        if npcs.by_model.contains_key(&cur) {
                                            dirty.push(cur);
                                        }
                                        if mines.contains(&cur) {
                                            dirty_players.insert(cur);
                                        }
                                        cur = i.parent();
                                    }
                                }
                            }
                        }
                    });
                }
            }
            for (m, j) in reframed {
                if let Some(v) = npcs.by_model.get_mut(&m).and_then(|n| n.view.as_mut()) {
                    v.reframed.push(j);
                }
            }
            for m in dirty {
                // (npc_view reads it again; the members map follows there.)
                if let Some(v) = npcs.by_model.get_mut(&m).and_then(|n| n.view.as_mut()) {
                    v.stale = true;
                }
            }
        }
        if !dirty_players.is_empty() {
            let count = s.client_count;
            let prev = s.active_client;
            for idx in 0..count {
                s.swap_client(idx);
                let loose = s
                    .character
                    .as_ref()
                    .is_some_and(|c| s.physics.is_humanoid_articulated(c.model));
                if let Some(ch) = s.character.as_mut().filter(|c| dirty_players.contains(&c.model) && self.doc.exists(c.model)) {
                    let rig_key = rig::joints_key(&self.doc, ch.model);
                    if !ch.dead && ch.rig_key != rig_key {
                        ch.rig_key = rig_key;
                        ch.rig = rig::Rig::read(&self.doc, ch.model);
                    } else {
                        ch.rig.refresh_attached(&self.doc, ch.model);
                    }
                    if !ch.dead && !loose {
                        let now: HashSet<Ref> = ch.rig.posed_parts().collect();
                        let mut changed: Vec<Ref> = Vec::new();
                        for r in &now {
                            if !s.physics.skip.contains(r) {
                                s.physics.skip.insert(*r);
                                ch.carried.insert(*r);
                                changed.push(*r);
                            }
                        }
                        let gone: Vec<Ref> = ch.carried.iter().copied().filter(|r| !now.contains(r) && !self.doc.is_ancestor(ch.model, *r)).collect();
                        for r in gone {
                            ch.carried.remove(&r);
                            s.physics.skip.remove(&r);
                            if self.doc.exists(r) {
                                changed.push(r);
                            }
                        }
                        if !changed.is_empty() {
                            s.physics.refresh(changed);
                        }
                    }
                }
            }
            s.swap_client(prev);
        }
    }

    /// After the Animator: poses server-side AnimationController rigs and
    /// anchored Humanoid rigs (everything not driven by dynamic NPC / player
    /// Humanoid physics) so server scripts read animated Part.CFrames as in Studio.
    pub(super) fn server_pose_rigs(&mut self) {
        // (The server's rigs get no LOD: Roblox's server throttles no
        // Animator. The view is still wasm32's, `ClientJoints::set_lod`.)
        let view = self.lod_view();
        let Some(s) = self.play.as_mut() else { return };
        s.server_joints.set_view(view);
        s.server_joints.set_lod(roblox_editor_physics::client_joints::Lod::Off);
        let mut skip = std::mem::take(&mut s.npcs.skip_scratch);
        skip.clear();
        skip.extend(s.npcs.by_model.keys().copied());
        skip.extend(s.all_player_character_models());
        s.server_joints.solve_server_rigs(&mut self.doc, &skip, &roblox_editor_engine::runtime::domains::world::part::JointGraph);
        skip.clear();
        s.npcs.skip_scratch = skip;
    }

    fn root_is_anchored(doc: &Document, root: Ref) -> bool {
        matches!(doc.prop(root, "Anchored"), Some(Variant::Bool(true)))
    }

    /// After the Animator, Stepped and PreSimulation: a root that a script moved, anchored or
    /// freed there is where and how the world steps the body, and the colliders follow each character's animated
    /// pose (the server's joint transforms).
    pub(super) fn npc_pose(&mut self) {
        let Some(s) = self.play.as_mut() else { return };
        let ident = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
        let key = roblox_editor_core::ukey!("Transform");
        let mut local = std::mem::take(&mut s.npcs.pose_local_scratch);
        for (model, n) in s.npcs.by_model.iter_mut() {
            let seen = n.root_seen.take();
            if s.physics.is_humanoid_articulated(*model) {
                continue;
            }
            if let Some(((was, anchored, grounded), now)) = seen.zip(roblox_editor_render::scene::xform_of(&self.doc, n.root)) {
                let turned = anchored != Self::root_is_anchored(&self.doc, n.root);
                if turned || super::hum_glue::moved(&now, &was) {
                    let held = if turned {
                        roblox_editor_engine::runtime::domains::world::part::with_graph(&self.doc, |g| g.grounded(&self.doc, n.root))
                    } else {
                        grounded
                    };
                    s.physics.teleport_humanoid(*model, &now);
                    s.physics.anchor_humanoid(*model, held.then_some(now));
                    n.last_root = Some(now);
                }
            }
            let body = s.physics.humanoid_body_handle(*model);
            let mut count = 0usize;
            let mut changed = body.is_none() || n.posed_on != body;
            if !changed {
                for j in &n.rig.joints {
                    if let Some(Variant::CFrame(cf)) = self.doc.dom.get_by_ref(j.motor).and_then(|i| i.properties.get(&key)) {
                        count += 1;
                        let xf = Xform::from_cframe(cf);
                        if n.transforms.get(&j.motor) != Some(&xf) {
                            changed = true;
                            break;
                        }
                    }
                }
                if !changed && count != n.transforms.len() {
                    changed = true;
                }
            }
            if !changed {
                continue;
            }
            n.transforms.clear();
            for j in &n.rig.joints {
                if let Some(Variant::CFrame(cf)) = self.doc.dom.get_by_ref(j.motor).and_then(|i| i.properties.get(&key)) {
                    n.transforms.insert(j.motor, Xform::from_cframe(cf));
                }
            }
            n.rig.solve_into_map(ident, &n.transforms, &mut local);
            let rest = n.rest.get_or_insert_with(|| n.rig.solve(ident, &rustc_hash::FxHashMap::default()).into_iter().collect());
            // (The rest mass once per body.)
            s.physics.set_humanoid_pose_with(*model, &local, (n.posed_on != body || body.is_none()).then_some(&*rest));
            n.posed_on = body;
            n.transforms_dirty = true;
        }
        local.clear();
        s.npcs.pose_local_scratch = local;
    }

    /// After the world steps: each character's pose in both DataModels and
    /// its FloorMaterial.
    pub(super) fn npc_post(&mut self) {
        let Some(s) = self.play.as_ref() else { return };
        let fallen_height = s.physics.fallen_height;
        let poses = {
            let _scope = roblox_editor_core::bench::scope("npc_solve_pose");
            let inputs: Vec<_> = s.npcs.by_model.iter().filter_map(|(&model, npc)| {
                let (root, _, _) = s.physics.humanoid_root_shown(model)?;
                let articulated = s.physics.is_humanoid_articulated(model);
                let needs_pose = !articulated
                    && (npc.transforms_dirty
                        || !npc.last_posed_root.is_some_and(|prev| {
                            prev.pos.abs_diff_eq(root.pos, 1e-5) && prev.rot.abs_diff_eq(root.rot, 1e-6)
                        }));
                Some((model, root, needs_pose, &npc.rig, &npc.transforms))
            }).collect();
            let solve = |(model, root, needs_pose, rig, transforms): (Ref, Xform, bool, &rig::Rig, &rustc_hash::FxHashMap<Ref, Xform>)| {
                let pose = needs_pose.then(|| rig.solve(root, transforms));
                (model, root, pose)
            };
            // A rig solve is pure. Batch large crowds across a bounded pool
            // and keep document publication in the original traversal order.
            match rig::character_pool(inputs.len()) {
                Some(pool) => pool.install(|| inputs.into_par_iter().map(solve).collect::<Vec<_>>()),
                None => inputs.into_iter().map(solve).collect::<Vec<_>>(),
            }
        };
        let mat_key = roblox_editor_core::ukey!("Material");
        let fm_key = roblox_editor_core::ukey!("FloorMaterial");
        for (model, root_xf, pose) in poses {
            let Some(s) = self.play.as_mut() else { return };
            let Some(n) = s.npcs.by_model.get_mut(&model) else { continue };
            if let Some(c) = s.physics.humanoid_ctl(model) {
                n.hum = c.hum.clone();
            }
            n.last_root = Some(root_xf);
            let state = n.hum.state;
            let humanoid = n.humanoid;
            let floor = match n.floor_part.filter(|_| senses_floor(state) && n.had_floor) {
                None => mech::MATERIAL_AIR,
                Some(p) if self.doc.class_of(p).is_some_and(|k| k == "Terrain") => s
                    .physics
                    .terrain_material_under(root_xf.pos - Vec3::Y * (n.shape.hip + n.shape.root_size.y * 0.5) + Vec3::Y * 0.1)
                    .and_then(|m| roblox_editor_engine::ltypes::LEnumItem::from_name("Material", roblox_editor_core::terrain::material_name(m)))
                    .map(|e| e.value)
                    .unwrap_or(256),
                Some(p) => roblox_editor_render::scene::enum_u32(
                    self.doc.dom.get_by_ref(p).and_then(|i| i.properties.get(&mat_key)).cloned(),
                )
                .unwrap_or(256),
            };
            let floor_changed = (floor != n.floor_material).then(|| {
                n.floor_material = floor;
                floor
            });
            if let Some(pose) = pose {
                let root = n.root;
                n.transforms_dirty = false;
                n.last_posed_root = Some(root_xf);
                let asm_root = roblox_editor_engine::runtime::domains::world::part::with_graph(&self.doc, |g| g.root(&self.doc, root));
                if !s.npcs.client_made {
                    s.write_pose_to_all_clients(&pose, asm_root);
                }
                rig::write_pose(&mut self.doc, &pose, None);
            }
            if let Some(m) = floor_changed {
                if let Some(inst) = self.doc.dom.get_by_ref_mut(humanoid) {
                    inst.properties.insert(fm_key, Variant::Enum(rbx_dom_weak::types::Enum::from_u32(m)));
                }
                self.doc.mark_prop(humanoid, fm_key);
                self.record(RepOp::Prop(humanoid, "FloorMaterial".into()));
            }
            // Fell out of the world: Studio destroys what falls past
            // FallenPartsDestroyHeight; the general physics does that once
            // the parts are its own again.
            if root_xf.pos.y < fallen_height {
                self.npc_remove(model);
            }
        }
    }
}

/// Reads a character's parts into its `NpcView`.
fn npc_view(doc: &Document, npcs: &mut Npcs, model: Ref) {
    let Some(n) = npcs.by_model.get_mut(&model) else { return };
    let mut members = Vec::new();
    let mut parts = Vec::new();
    for i in doc.dom.descendants_of(model) {
        let r = i.referent();
        let part = doc::is_a(&i.class, "BasePart");
        members.push(r);
        npcs.member_of.insert(r, (model, part));
        // (A part without a pose isn't part of the body.)
        // (Nor is a limb its joint leaves to the physics.)
        if part && !n.rig.loose.contains(&r) && roblox_editor_render::scene::xform_of(doc, r).is_some() {
            parts.push(r);
        }
    }
    for r in n.rig.posed_parts() {
        if !parts.contains(&r) && roblox_editor_render::scene::xform_of(doc, r).is_some() {
            parts.push(r);
            members.push(r);
            npcs.member_of.insert(r, (model, true));
        }
    }
    if let Some(old) = n.view.take() {
        for m in old.members {
            if !members.contains(&m) && npcs.member_of.get(&m).is_some_and(|(o, _)| *o == model) {
                npcs.member_of.remove(&m);
            }
        }
    }
    let legs = if n.r6 {
        roblox_editor_engine::rig::r6_leg_height(doc, model)
    } else {
        0.0
    };
    let own: std::collections::HashSet<Ref, rustc_hash::FxBuildHasher> = parts.iter().chain(&n.rig.loose).copied().collect();
    let collide: HashMap<Ref, bool> = parts.iter().map(|r| (*r, !matches!(doc.prop(*r, "CanCollide"), Some(Variant::Bool(false))))).collect();
    let head = doc.find_named(model, "Head");
    n.view = Some(NpcView { parts, own, collide, legs, head, members, verified: None, stale: false, reframed: Vec::new(), applied_collide: None, applied_freefall: None });
}


#[cfg(test)]
pub(crate) mod tests {
    use crate::game::Game;
    use roblox_editor_engine::runtime::{RunMode, Side};

    /// Humanoid.Jump on a server NPC is a latch (Studio 0.747, server NPC on
    /// a Baseplate): set once it jumps once and reads false from the jump on;
    /// set in the air it stays true until the landing, which clears it
    /// without a second jump. Left set, a game's bots hopped without end.
    #[test]
    fn humanoid_jump_is_a_latch_spent_by_the_jump() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace
            local m = Instance.new("Model")
            m.Name = "JumpLatchNpc"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(5000, 503.5, 5000)
            root.Parent = m
            local h = Instance.new("Humanoid")
            h.HipHeight = 2.5
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.latch = { h = h, jumps = 0, landed = 0 }
            h.StateChanged:Connect(function(_, new)
                if new == Enum.HumanoidStateType.Jumping then _G.latch.jumps += 1 end
                if new == Enum.HumanoidStateType.Landed then _G.latch.landed += 1 end
            end)
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let mut tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        // Settle on the floor, then one Jump.
        tick(&mut game, 120);
        assert_eq!(game.run_luau(Side::Server, "assert(_G.latch.jumps == 0, _G.latch.jumps); _G.latch.h.Jump = true"), None);
        tick(&mut game, 240);
        assert_eq!(
            game.run_luau(Side::Server, "local l = _G.latch; assert(l.jumps == 1, 'jumps ' .. l.jumps); assert(l.h.Jump == false, 'Jump still set')"),
            None
        );
        // Jump set while in the air: no second jump on landing, and cleared.
        assert_eq!(game.run_luau(Side::Server, "_G.latch.h.Jump = true"), None);
        let mut airborne = false;
        for _ in 0..30 {
            tick(&mut game, 1);
            if game.run_luau(Side::Server, "assert(_G.latch.h:GetState() == Enum.HumanoidStateType.Freefall)").is_none() {
                airborne = true;
                break;
            }
        }
        assert!(airborne, "the second jump never left the ground");
        assert_eq!(game.run_luau(Side::Server, "_G.latch.jumps = 0; _G.latch.landed = 0; _G.latch.h.Jump = true"), None);
        tick(&mut game, 240);
        assert_eq!(
            game.run_luau(Side::Server, "local l = _G.latch; assert(l.landed >= 1, 'never landed'); assert(l.jumps == 0, 'jumped again on landing: ' .. l.jumps); assert(l.h.Jump == false, 'Jump still set')"),
            None
        );
    }

    /// Humanoid:ChangeState(Jumping) on a grounded server NPC jumps it, as
    /// Humanoid.Jump does (Studio 0.750, unanchored server-owned NPC: the
    /// root rose from 3.0 to 10.26 and the state went to Freefall).
    /// A server Humanoid that isn't a player's sits in a seat it walks into and in one
    /// Seat:Sit names, rides an unanchored one, and gets up by a jump, by Sit = false
    /// and by dying.
    #[test]
    fn npcs_sit_ride_and_get_up() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let mut run = |frames: usize, src: &str| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert_eq!(game.run_luau(Side::Server, src), None);
        };
        run(0, r#"
            local function part(class, size, pos, anchored)
                local p = Instance.new(class)
                p.Size, p.CFrame, p.Anchored, p.Parent = size, CFrame.new(pos), anchored, workspace
                return p
            end
            part("Part", Vector3.new(400, 2, 100), Vector3.new(5000, 499, 5000), true)
            local function npc(x, seated)
                local m = Instance.new("Model")
                local root = Instance.new("Part")
                root.Name, root.Size = "HumanoidRootPart", Vector3.new(2, 2, 1)
                root.CFrame, root.Parent = CFrame.new(x, 503.5, 5000), m
                local h = Instance.new("Humanoid")
                h.HipHeight, h.Parent, m.PrimaryPart, m.Parent = 2.5, m, root, workspace
                local n = { h = h, root = root, heard = {} }
                h.Seated:Connect(function(on, seat) table.insert(n.heard, { on, seat }) end)
                h.StateChanged:Connect(function(_, new) n.states = (n.states or "") .. new.Name .. " " end)
                return n
            end
            _G.t = {
                walker = npc(5000), bench = part("Seat", Vector3.new(4, 1, 4), Vector3.new(5010, 502.6, 5000), true),
                driver = npc(5050), car = part("VehicleSeat", Vector3.new(4, 1, 4), Vector3.new(5070, 500.6, 5000), false),
                late = npc(5090), other = npc(5110),
            }
            _G.t.car.Disabled = true
            _G.t.car:Sit(_G.t.driver.h)
        "#);
        run(60, r#"
            local t = _G.t
            t.walker.h:Move(Vector3.xAxis)
            assert(t.car.Occupant == t.driver.h and t.driver.h.SeatPart == t.car and t.driver.h.Sit, "Sit() seats, a Disabled seat too")
            assert(t.driver.h:GetState() == Enum.HumanoidStateType.Seated, t.driver.h:GetState().Name)
            assert(t.driver.heard[1][1] == true and t.driver.heard[1][2] == t.car, "Seated(true, seat)")
            t.car:Sit(t.other.h)
            t.off = t.driver.root.Position - t.car.Position
            t.car.AssemblyLinearVelocity = Vector3.new(0, 40, 0)
        "#);
        run(12, r#"
            local t = _G.t
            assert(t.car.Position.Y > 504, "the car flies: " .. t.car.Position.Y)
            assert((t.driver.root.Position - t.car.Position - t.off).Magnitude < 0.05, "its driver rides it")
            assert(t.car.Occupant == t.driver.h and not t.other.h.Sit, "a taken seat stays its sitter's")
        "#);
        run(60, r#"
            local t = _G.t
            assert(t.bench.Occupant == t.walker.h, "touching a seat seats: x " .. t.walker.root.Position.X)
            assert((t.walker.root.Position - t.bench.Position) * Vector3.new(1, 0, 1) == Vector3.zero or
                ((t.walker.root.Position - t.bench.Position) * Vector3.new(1, 0, 1)).Magnitude < 0.05, "over the seat")
            t.walker.h:Move(Vector3.zero)
            t.walker.h.Jump = true
            t.driver.h.Sit = false
        "#);
        run(3, r#"
            local t = _G.t
            assert(t.bench.Occupant == nil and t.walker.h.SeatPart == nil and not t.walker.h.Sit, "a jump gets it up")
            assert(t.walker.states:find("Seated Jumping") and t.walker.root.AssemblyLinearVelocity.Y > 30, t.walker.states)
            assert(t.car.Occupant == nil and not t.car:FindFirstChild("SeatWeld"), "Sit = false gets it up")
            assert(t.walker.heard[2][1] == false, "Seated(false)")
            t.new = Instance.new("Seat")
            t.new.Size, t.new.Anchored = Vector3.new(4, 1, 4), true
            t.new.Position, t.new.Parent = Vector3.new(5098, 502.6, 5000), workspace
            t.late.h:Move(Vector3.xAxis)
        "#);
        run(60, r#"
            local t = _G.t
            assert(t.new.Occupant == t.late.h, "a seat made in Play seats too")
            t.late.h.Health = 0
        "#);
        run(3, r#"
            assert(_G.t.new.Occupant == nil and not _G.t.new:FindFirstChild("SeatWeld"), "the dead leave the seat")
            _G.t.new:Sit(_G.t.other.h)
        "#);
        run(3, "assert(_G.t.new.Occupant == _G.t.other.h) _G.t.other.h.Parent:Destroy()");
        run(3, "assert(_G.t.new.Occupant == nil and not _G.t.new:FindFirstChild('SeatWeld'), 'nor do the destroyed')");
    }

    /// Server Humanoids swim as the player's does: their limbs collide in the water, which
    /// carries them (Studio: R15 11.12 and R6 13.26 studs/s forward, rising 1.63 and 0.446).
    #[test]
    fn npcs_swim_and_float() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let mut run = |frames: usize, src: &str| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert_eq!(game.run_luau(Side::Server, src), None);
        };
        run(0, r#"
            _G.s = {}
            for i, rig in { "R15", "R6" } do
                local at = Vector3.new(600 * i, 500, 0)
                workspace.Terrain:FillBlock(CFrame.new(at), Vector3.new(160, 80, 160), Enum.Material.Water)
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(
                    Instance.new("HumanoidDescription"), Enum.HumanoidRigType[rig])
                m.Parent = workspace
                m:PivotTo(CFrame.new(at))
                _G.s[rig] = { m = m, h = m.Humanoid, root = m.HumanoidRootPart, y = at.Y }
            end
        "#);
        run(60, r#"
            for rig, s in _G.s do
                assert(s.h:GetState() == Enum.HumanoidStateType.Swimming, rig .. s.h:GetState().Name)
                assert((s.m:FindFirstChild("LeftUpperArm") or s.m["Left Arm"]).CanCollide, "limbs collide in the water")
                assert(s.root.AssemblyLinearVelocity.Y > 0, rig .. " sinks: " .. s.root.AssemblyLinearVelocity.Y)
                s.h:Move(-Vector3.zAxis)
            end
        "#);
        run(90, r#"
            for rig, want in { R15 = { 11.12, 1.63 }, R6 = { 13.26, 0.446 } } do
                local v = _G.s[rig].root.AssemblyLinearVelocity
                assert(math.abs(-v.Z - want[1]) < 0.8 and math.abs(v.Y - want[2]) < 0.4, rig .. " swims at " .. tostring(v))
                _G.s[rig].h:Move(Vector3.zero)
                _G.s[rig].m:PivotTo(CFrame.new(_G.s[rig].root.Position + Vector3.new(0, 200, 0)))
            end
        "#);
        run(10, r#"
            for rig, s in _G.s do
                assert(s.h:GetState() == Enum.HumanoidStateType.Freefall, rig .. s.h:GetState().Name)
                assert(not (s.m:FindFirstChild("LeftUpperArm") or s.m["Left Arm"]).CanCollide, "and not out of it")
            end
        "#);
    }

    /// An NPC welded to something heavier, to an Anchored part or to
    /// another character is part of that assembly.
    #[test]
    fn npcs_welded_to_other_assemblies_go_with_them() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let mut run = |frames: usize, src: &str| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert_eq!(game.run_luau(Side::Server, src), None);
        };
        run(0, r#"
            local rigs = { Enum.HumanoidRigType.R15, Enum.HumanoidRigType.R6 }
            local function npc(at, rig)
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), rig)
                m.Parent = workspace
                m:PivotTo(CFrame.new(at))
                return m.HumanoidRootPart
            end
            local function part(at, size, anchored)
                local p = Instance.new("Part")
                p.Anchored, p.Size, p.CFrame, p.Parent = anchored, size, CFrame.new(at), workspace
                return p
            end
            local function weld(a, b)
                local w = Instance.new("WeldConstraint")
                w.Part0, w.Part1, w.Parent = a, b, a
            end
            _G.pairs = {}
            for i, rig in rigs do
                for j, stand in { false, true } do
                    local at = Vector3.new(4000 + i * 300, 500, j * 300)
                    local cart = part(at, Vector3.new(12, 2, 12), false)
                    local lv = Instance.new("LinearVelocity")
                    lv.Attachment0, lv.MaxForce, lv.VectorVelocity = Instance.new("Attachment", cart), 1e9, Vector3.new(20, 0, 0)
                    lv.Parent = cart
                    local hrp = npc(at + Vector3.new(0, 5, 0), rig)
                    hrp.Parent.Humanoid.PlatformStand = stand
                    weld(cart, hrp)
                    table.insert(_G.pairs, { "cart", cart, hrp, cart.CFrame:ToObjectSpace(hrp.CFrame) })
                end
                local at = Vector3.new(4000 + i * 300, 500, 900)
                local post = part(at, Vector3.new(4, 1, 4), true)
                local hung = npc(at + Vector3.new(0, 8, 0), rig)
                weld(post, hung)
                table.insert(_G.pairs, { "post", post, hung, post.CFrame:ToObjectSpace(hung.CFrame) })
                part(at + Vector3.new(0, 0, 300), Vector3.new(200, 1, 200), true)
                local carrier = npc(at + Vector3.new(0, 4, 300), rig)
                local carried = npc(at + Vector3.new(0, 4, 297), rig)
                carried.Parent.Humanoid.PlatformStand = true
                for _, p in carried.Parent:GetDescendants() do
                    if p:IsA("BasePart") then p.Massless = true end
                end
                weld(carrier, carried)
                carrier.Parent.Humanoid:Move(Vector3.new(0, 0, 1))
                table.insert(_G.pairs, { "carried", carrier, carried, carrier.CFrame:ToObjectSpace(carried.CFrame), carrier.Position })
            end
        "#);
        run(120, r#"
            for _, p in _G.pairs do
                local off = (p[2].CFrame:ToObjectSpace(p[3].CFrame).Position - p[4].Position).Magnitude
                assert(off < 0.1, p[1] .. " drifted " .. off)
                assert(not p[5] or (p[2].Position - p[5]).Magnitude > 25, "the carrier walks")
                p[2]:FindFirstChildOfClass("WeldConstraint"):Destroy()
                p[6] = p[3].Position
            end
        "#);
        run(30, r#"
            for _, p in _G.pairs do
                if p[1] == "post" then assert(p[6].Y - p[3].Position.Y > 2, "let go, it falls") end
            end
        "#);
    }

    /// Removals and moves between characters in one step leave each NPC as reading
    /// everything again would: the journal missed none it concerns.
    #[test]
    fn characters_removed_and_traded_limbs_in_one_step_are_read_again() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, frames: usize| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        assert_eq!(game.run_luau(Side::Server, r#"
            local floor = Instance.new("Part")
            floor.Anchored, floor.Size, floor.CFrame, floor.Parent = true, Vector3.new(400, 1, 40), CFrame.new(5000, 500, 5000), workspace
            function _G.npc(name, i)
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R6)
                m.Name, m.Parent = name, workspace
                m:PivotTo(CFrame.new(4900 + i * 12, 503.5, 5000))
                -- a part from outside, carried by a weld that is outside as well
                local held, w = Instance.new("Part"), Instance.new("Weld")
                held.Size, held.CanCollide, held.Massless, held.Name = Vector3.one, false, true, name .. "Held"
                held.CFrame = m.Head.CFrame
                w.Name, w.Part0, w.Part1 = name .. "Weld", m.Head, held
                held.Parent, w.Parent = workspace, workspace
                return m
            end
            for i, name in { "A", "B", "C", "D", "E", "F" } do _G.npc(name, i) end
        "#), None);
        tick(&mut game, 30);
        type Seen = Vec<(String, Vec<rbx_dom_weak::types::Ref>, Vec<rbx_dom_weak::types::Ref>, usize)>;
        let seen = |game: &Game| -> Seen {
            let npcs = &game.play.as_ref().unwrap().npcs;
            let mut out: Seen = npcs.by_model.iter().map(|(&model, n)| {
                let sorted = |parts: &[rbx_dom_weak::types::Ref]| {
                    let mut parts = parts.to_vec();
                    parts.sort_unstable_by_key(|r| rbx_dom_weak::ref_order(*r));
                    parts
                };
                let view = n.view.as_ref().map(|v| sorted(&v.parts)).unwrap_or_default();
                (game.doc.dom.get_by_ref(model).unwrap().name.to_string(), sorted(&n.parts), view, n.rig.joints.len())
            }).collect();
            out.sort_by(|a, b| a.0.cmp(&b.0));
            out
        };
        let names = |seen: &Seen| seen.iter().map(|x| x.0.clone()).collect::<Vec<_>>().join("");
        assert_eq!(names(&seen(&game)), "ABCDEF");
        const IN_ANOTHER: &str = "a limb put into another's model";
        const GIVEN: &str = "a limb joined to another";
        let edits = [
            ("an NPC and another's limb removed", "ABCDE", "workspace.F:Destroy() workspace.E.Torso['Left Shoulder']:Destroy() workspace.E['Left Arm']:Destroy()"),
            // (it hangs from its joint, in whichever model it lies)
            (IN_ANOTHER, "ABCDE", "_G.arm = workspace.A['Right Arm'] _G.arm.Parent = workspace.B"),
            (GIVEN, "ABCDE", "workspace.A.Torso['Right Shoulder']:Destroy() local j = Instance.new('Motor6D') j.Part0, j.Part1, j.C0, j.Parent = workspace.B.Torso, _G.arm, CFrame.new(0, 3, 0), workspace.B.Torso"),
            ("outside welds removed with a character's", "ABCD", "workspace.E:Destroy() workspace.AWeld:Destroy() workspace.BWeld:Destroy()"),
            ("a Humanoid removed, its model stays", "ABD", "workspace.C.Humanoid:Destroy() workspace.D.Torso['Left Hip']:Destroy() workspace.D['Left Leg']:Destroy()"),
            ("a model taken out and put back", "ABD", "local m = workspace.D m.Parent = nil workspace.A.Torso['Left Shoulder']:Destroy() workspace.A['Left Arm']:Destroy() m.Parent = workspace"),
        ];
        let arm = {
            let d = &game.doc;
            let is = |i: &&rbx_dom_weak::Instance| i.name == "Right Arm" && d.dom.get_by_ref(i.parent()).unwrap().name == "A";
            d.dom.descendants_of(d.workspace().unwrap()).find(is).unwrap().referent()
        };
        let mut before = seen(&game);
        for (what, left, edit) in edits {
            assert_eq!(game.run_luau(Side::Server, edit), None, "{what}");
            tick(&mut game, 3);
            let found = seen(&game);
            assert_eq!(names(&found), left, "{what}");
            if what == IN_ANOTHER || what == GIVEN {
                let has = |name: &str| found.iter().any(|n| n.0 == name && n.1.contains(&arm) && n.2.contains(&arm));
                assert_eq!((has("A"), has("B")), (what == IN_ANOTHER, what == GIVEN), "{what}: whose is the arm");
            }
            if what != IN_ANOTHER {
                assert_ne!(found, before, "{what}: nothing changed");
            }
            for n in game.play.as_mut().unwrap().npcs.by_model.values_mut() {
                n.view.as_mut().unwrap().stale = true;
            }
            tick(&mut game, 1);
            let read = |n: &super::Npc| n.view.as_ref().is_some_and(|v| !v.stale);
            assert!(game.play.as_ref().unwrap().npcs.by_model.values().all(read), "{what}: not read again");
            assert_eq!(found, seen(&game), "{what}: reading everything again differs");
            before = found;
        }
    }

    /// A script moving a joint of a standing NPC (C0, C1, or the attachment
    /// that is one) moves the limb and what is held on it, with no other
    /// change to the character; so does moving the joint every frame.
    #[test]
    fn moving_a_joint_of_a_standing_npc_moves_what_it_holds() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let mut run = |frames: usize, src: &str| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert_eq!(game.run_luau(Side::Server, src), None);
        };
        run(0, r#"
            local floor = Instance.new("Part")
            floor.Anchored, floor.Size, floor.CFrame, floor.Parent = true, Vector3.new(80, 1, 40), CFrame.new(5000, 500, 5000), workspace
            local function npc(x, kind)
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), kind)
                m.Parent = workspace
                m:PivotTo(CFrame.new(x, 504, 5000))
                return m
            end
            local function prop(m, limb, class, outside)
                local p = Instance.new("Part")
                p.Size, p.CanCollide, p.Massless, p.CFrame, p.Parent = Vector3.one, false, true, limb.CFrame, outside and workspace or m
                local j = Instance.new(class)
                if class == "Weld" then
                    j.Part0, j.Part1 = limb, p
                else
                    local a, b = Instance.new("Attachment"), Instance.new("Attachment")
                    a.Parent, b.Parent = limb, p
                    j.Attachment0, j.Attachment1 = a, b
                end
                j.Parent = p
                return p, j
            end
            local r6, r15 = npc(4990, Enum.HumanoidRigType.R6), npc(5010, Enum.HumanoidRigType.R15)
            _G.t = { r6 = r6, r15 = r15 }
            _G.t.welded, _G.t.weld = prop(r6, r6.Head, "Weld", true)
            _G.t.fixed, _G.t.rigid = prop(r15, r15.Head, "RigidConstraint")
            function _G.at(limb, part) return limb.CFrame:PointToObjectSpace(part.Position) end
        "#);
        run(120, r#"
            local t = _G.t
            local shoulder = t.r6.Torso["Right Shoulder"]
            assert(shoulder:IsA("Motor6D"), shoulder.ClassName)
            local arm = t.r15:FindFirstChild("RightShoulder", true)
            t.a, t.b = _G.at(t.r6.Torso, t.r6["Right Arm"]), _G.at(t.r15.UpperTorso, t.r15.RightUpperArm)
            t.c, t.d = _G.at(t.r6.Head, t.welded), _G.at(t.r15.Head, t.fixed)
            shoulder.C0 = CFrame.new(0, 2, 0) * shoulder.C0
            if arm:IsA("AnimationConstraint") then
                arm.Attachment0.CFrame = CFrame.new(0, 2, 0) * arm.Attachment0.CFrame
            else
                arm.C0 = CFrame.new(0, 2, 0) * arm.C0
            end
            t.weld.C0 = CFrame.new(0, 2, 0)
            t.rigid.Attachment0.CFrame = CFrame.new(0, 2, 0)
        "#);
        run(10, r#"
            local t = _G.t
            local function up(what, now, before)
                local d = now - before
                assert(d.Y > 1.8 and d.Y < 2.2, what .. " moved " .. tostring(d))
            end
            up("Motor6D.C0", _G.at(t.r6.Torso, t.r6["Right Arm"]), t.a)
            up("shoulder attachment", _G.at(t.r15.UpperTorso, t.r15.RightUpperArm), t.b)
            up("Weld.C0", _G.at(t.r6.Head, t.welded), t.c)
            up("RigidConstraint attachment", _G.at(t.r15.Head, t.fixed), t.d)
            t.n = 0
            t.step = game:GetService("RunService").Stepped:Connect(function()
                t.n += 1
                t.r6.Torso["Right Shoulder"].C1 *= CFrame.new(0, 0.01, 0)
            end)
            t.a = _G.at(t.r6.Torso, t.r6["Right Arm"])
        "#);
        run(60, r#"
            local t = _G.t
            t.step:Disconnect()
            local d = (_G.at(t.r6.Torso, t.r6["Right Arm"]) - t.a).Magnitude
            assert(t.n >= 50 and math.abs(d - t.n * 0.01) < 0.03, "each frame: " .. d .. " after " .. t.n)
        "#);
    }

    /// A rig's own joints make no connector while both ends are on its one body
    /// (`SjCache::rigid`); one hung on a loose part instead holds that part.
    #[test]
    fn a_rig_joint_moved_to_a_loose_part_holds_it() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let ctx = egui::Context::default();
        let mut run = |frames: usize, src: &str| {
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert_eq!(game.run_luau(Side::Server, src), None);
        };
        run(0, r#"
            local floor = Instance.new("Part")
            floor.Anchored, floor.Size, floor.CFrame, floor.Parent = true, Vector3.new(40, 1, 40), CFrame.new(5000, 500, 5000), workspace
            local m = game:GetService("Players"):CreateHumanoidModelFromDescription(
                Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            m.Parent = workspace
            m:PivotTo(CFrame.new(5000, 504, 5000))
            _G.m = m
            local loose = Instance.new("Part")
            loose.Size, loose.CFrame, loose.Parent = Vector3.one, CFrame.new(5010, 501, 5000), workspace
            _G.loose = loose
        "#);
        run(60, r#"
            local socket
            for _, d in _G.m:GetDescendants() do
                if d:IsA("BallSocketConstraint") and d.Attachment1 and d.Attachment1.Parent.Name:find("Hand") then socket = d end
            end
            assert(socket, "an R15 wrist")
            local loose = _G.loose
            loose.CFrame = CFrame.new(socket.Attachment0.WorldPosition + Vector3.new(0, 0, 1))
            socket.Attachment1.CFrame = CFrame.identity
            socket.Attachment1.Parent = loose
            _G.socket = socket
        "#);
        let held = r#"
            local gap = (_G.socket.Attachment1.WorldPosition - _G.socket.Attachment0.WorldPosition).Magnitude
            assert(gap < 0.5, "held at the wrist: " .. gap)
            _G.socket.Attachment1.CFrame = CFrame.new(0, 3, 0)
        "#;
        run(90, held);
        run(90, held);
    }

    /// In Physics and in Ragdoll the parts of an NPC are bodies of the general
    /// physics. A script that changes anything inside the character then (an
    /// attribute, a new NoCollisionConstraint) must not take them out of it:
    /// the NPC hung in the air, and no later state came through.
    #[test]
    fn a_change_inside_a_loose_npc_leaves_it_in_the_physics() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let setup = r#"
            _G.loose = {}
            for i, state in { "Physics", "Ragdoll" } do
                for j, change in { "none", "attribute", "pair" } do
                    local at = Vector3.new(5000 + i * 40, 500, 5000 + j * 40)
                    local floor = Instance.new("Part")
                    floor.Anchored, floor.Size, floor.Position, floor.Parent = true, Vector3.new(30, 1, 30), at, workspace
                    local npc = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
                    npc:PivotTo(CFrame.new(at + Vector3.new(0, 60, 0)))
                    npc.Parent = workspace
                    npc.Humanoid:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false)
                    npc.Humanoid:ChangeState(Enum.HumanoidStateType[state])
                    table.insert(_G.loose, { npc = npc, floor = floor, change = change, name = state .. " " .. change })
                end
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        tick(&mut game, 6);
        let change = r#"
            for _, one in _G.loose do
                one.from = one.npc.HumanoidRootPart.Position.Y
                if one.change == "attribute" then
                    one.npc.HumanoidRootPart:SetAttribute("Seen", 1)
                elseif one.change == "pair" then
                    local pair = Instance.new("NoCollisionConstraint")
                    pair.Part0, pair.Part1, pair.Parent = one.npc.Head, one.floor, one.npc.HumanoidRootPart
                end
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, change), None);
        tick(&mut game, 20);
        let falls = r#"
            for i, one in _G.loose do
                local root = one.npc.HumanoidRootPart
                one.fell = one.from - root.Position.Y
                assert(root.AssemblyLinearVelocity.Y < -40, one.name .. " speed " .. root.AssemblyLinearVelocity.Y)
                assert(math.abs(one.fell - _G.loose[1].fell) < 0.5, one.name .. " fell " .. one.fell .. " and not " .. _G.loose[1].fell)
                one.npc.Humanoid:ChangeState(Enum.HumanoidStateType.Freefall)
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, falls), None);
        tick(&mut game, 120);
        let stands = r#"
            for _, one in _G.loose do
                local state = one.npc.Humanoid:GetState()
                assert(state == Enum.HumanoidStateType.Running, one.name .. " is " .. state.Name)
                local over = one.npc.HumanoidRootPart.Position.Y - one.floor.Position.Y
                assert(over > 2 and over < 5, one.name .. " stands at " .. over)
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, stands), None);
    }

    /// Puts a hat on or takes an arm off each body of `_G.loose`.
    pub(crate) const CHANGE_LOOSE_BODIES: &str = r#"
        for _, one in _G.loose do
            local npc = one.npc
            if one.change == "hat" then
                local hat = Instance.new("Part")
                hat.Name, hat.Size, hat.CFrame = "Hat", Vector3.new(2, 1, 2), npc.Head.CFrame * CFrame.new(0, 1, 0)
                local weld = Instance.new("WeldConstraint")
                weld.Part0, weld.Part1, weld.Parent = npc.Head, hat, hat
                hat.Parent = npc
                one.hat, one.at = hat, npc.Head.CFrame:ToObjectSpace(hat.CFrame)
            elseif one.change == "arm" then
                for _, joint in npc:GetDescendants() do
                    -- (its ball socket would let it hang)
                    if string.find(joint.Name, "^RightShoulder") then joint:Destroy() end
                end
                one.arm = npc.RightUpperArm
                for _, name in { "RightUpperArm", "RightLowerArm", "RightHand" } do npc[name].Parent = workspace end
            end
        end
    "#;

    /// They stand, the hat sits on the head, the arm lies on the floor.
    pub(crate) const CHECK_LOOSE_BODIES: &str = r#"
        for _, one in _G.loose do
            local root = one.npc.HumanoidRootPart
            local state = one.npc.Humanoid:GetState()
            assert(state == Enum.HumanoidStateType.Running, one.name .. " is " .. state.Name)
            local off = root.Position - one.floor.Position
            assert(off.Y > 2 and off.Y < 5 and math.abs(off.X) < 3 and math.abs(off.Z) < 3, one.name .. " stands at " .. tostring(off))
            if one.hat then
                local slip = (one.npc.Head.CFrame:ToObjectSpace(one.hat.CFrame).Position - one.at.Position).Magnitude
                assert(slip < 0.1, one.name .. " slipped " .. slip)
                assert(one.hat.AssemblyRootPart == root, one.name .. " is a body of its own")
            elseif one.arm then
                local over = one.arm.Position.Y - one.floor.Position.Y
                assert(over < 2, one.name .. " hangs at " .. over)
            end
        end
    "#;

    /// What a body has at the end of the loose state belongs to it again: a
    /// hat put on meanwhile, and not an arm that was taken off.
    #[test]
    fn a_loose_npc_gets_up_with_the_parts_it_has_then() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let setup = r#"
            _G.loose = {}
            for i, state in { "Physics", "Ragdoll" } do
                for j, change in { "none", "hat", "arm" } do
                    local at = Vector3.new(5000 + i * 40, 500, 5000 + j * 40)
                    local floor = Instance.new("Part")
                    floor.Anchored, floor.Size, floor.Position, floor.Parent = true, Vector3.new(30, 1, 30), at, workspace
                    local npc = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
                    npc:PivotTo(CFrame.new(at + Vector3.new(0, 60, 0)))
                    npc.Parent = workspace
                    npc.Humanoid:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false)
                    npc.Humanoid:ChangeState(Enum.HumanoidStateType[state])
                    table.insert(_G.loose, { npc = npc, floor = floor, change = change, name = state .. " " .. change })
                end
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        tick(&mut game, 6);
        assert_eq!(game.run_luau(Side::Server, CHANGE_LOOSE_BODIES), None);
        tick(&mut game, 6);
        let up = r#"
            for _, one in _G.loose do one.npc.Humanoid:ChangeState(Enum.HumanoidStateType.Freefall) end
        "#;
        assert_eq!(game.run_luau(Side::Server, up), None);
        tick(&mut game, 150);
        assert_eq!(game.run_luau(Side::Server, CHECK_LOOSE_BODIES), None);
    }

    #[test]
    fn change_state_jumping_makes_an_npc_jump() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace
            local m = Instance.new("Model")
            m.Name = "ChangeStateJumpNpc"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(5000, 503.5, 5000)
            root.Parent = m
            local h = Instance.new("Humanoid")
            h.HipHeight = 2.5
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.cs = { h = h, root = root, jumped = false }
            h.StateChanged:Connect(function(_, new)
                if new == Enum.HumanoidStateType.Jumping then _G.cs.jumped = true end
            end)
            game:GetService("RunService").Heartbeat:Connect(function()
                local y = root.Position.Y
                if _G.cs.peak and y > _G.cs.peak then _G.cs.peak = y end
            end)
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        tick(&mut game, 120);
        assert_eq!(
            game.run_luau(Side::Server, "_G.cs.y0 = _G.cs.root.Position.Y; _G.cs.peak = _G.cs.y0; _G.cs.h:ChangeState(Enum.HumanoidStateType.Jumping)"),
            None
        );
        tick(&mut game, 60);
        assert_eq!(
            game.run_luau(
                Side::Server,
                "local c = _G.cs; assert(c.jumped, 'no Jumping state'); assert(c.peak - c.y0 > 1, 'root rose ' .. (c.peak - c.y0))"
            ),
            None
        );
    }

    #[test]
    fn npc_death_breaks_joints_and_reports_dead_state() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local m = Instance.new("Model")
            m.Name = "Bandit"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(0, 10, 0)
            root.Parent = m
            local head = Instance.new("Part")
            head.Name = "Head"
            head.Size = Vector3.new(1, 1, 1)
            head.CFrame = CFrame.new(0, 12, 0)
            head.Parent = m
            local neck = Instance.new("Motor6D")
            neck.Name = "Neck"
            neck.Part0 = root
            neck.Part1 = head
            neck.Parent = root
            local h = Instance.new("Humanoid")
            h.MaxHealth = 50
            h.Health = 50
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.bandit = { h = h, m = m, root = root, died = 0, dead_state = 0 }
            h.Died:Connect(function() _G.bandit.died += 1 end)
            h.StateChanged:Connect(function(_, new)
                if new == Enum.HumanoidStateType.Dead then _G.bandit.dead_state += 1 end
            end)
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        for _ in 0..3 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(game.run_luau(Side::Server, "_G.bandit.h:TakeDamage(50)"), None);
        for _ in 0..3 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local b = _G.bandit
                    assert(b.died == 1, 'Died count ' .. b.died)
                    assert(b.dead_state == 1, 'Dead StateChanged count ' .. b.dead_state)
                    assert(b.h:GetState() == Enum.HumanoidStateType.Dead, 'state=' .. tostring(b.h:GetState()))
                    assert(b.root:FindFirstChild("Neck") == nil, 'Motor6D joint should be broken on death')
                "#
            ),
            None
        );
    }

    #[test]
    fn ragdoll_articulates_limbs_and_break_joints_on_death_false_preserves_joints() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace

            local m = Instance.new("Model")
            m.Name = "RagdollNpc"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(5000, 508, 5000)
            root.Parent = m
            local torso = Instance.new("Part")
            torso.Name = "Torso"
            torso.Size = Vector3.new(2, 2, 1)
            torso.CFrame = CFrame.new(5000, 508, 5000)
            torso.Parent = m
            local head = Instance.new("Part")
            head.Name = "Head"
            head.Size = Vector3.new(1, 1, 1)
            head.CFrame = CFrame.new(5000, 509.5, 5000)
            head.Parent = m
            local rj = Instance.new("Motor6D")
            rj.Name = "RootJoint"
            rj.Part0 = root
            rj.Part1 = torso
            rj.Parent = root
            local neck = Instance.new("Motor6D")
            neck.Name = "Neck"
            neck.Part0 = torso
            neck.Part1 = head
            neck.C0 = CFrame.new(0, 1, 0)
            neck.C1 = CFrame.new(0, -0.5, 0)
            neck.Parent = torso
            local h = Instance.new("Humanoid")
            h.BreakJointsOnDeath = false
            h.RequiresNeck = true
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.rag = { h = h, m = m, root = root, torso = torso, head = head, neck = neck }
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        for _ in 0..30 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        // Enter live Ragdoll with GettingUp disabled (as Roblox ragdoll scripts do
        // so stationary characters stay ragdolled): DOM Motor6D stays intact, limbs articulate.
        assert_eq!(
            game.run_luau(
                Side::Server,
                "_G.rag.h:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false); _G.rag.h:ChangeState(Enum.HumanoidStateType.Ragdoll)"
            ),
            None
        );
        for _ in 0..20 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local r = _G.rag
                    assert(r.h:GetState() == Enum.HumanoidStateType.Ragdoll, 'state=' .. tostring(r.h:GetState()))
                    assert(r.torso:FindFirstChild("Neck") ~= nil, 'Ragdoll must not destroy DOM Motor6D')
                "#
            ),
            None
        );
        // Re-enable GettingUp and recover to Running, then disable Neck with RequiresNeck=true ->
        // kills Humanoid; BreakJointsOnDeath=false keeps Neck intact!
        assert_eq!(
            game.run_luau(
                Side::Server,
                "_G.rag.h:SetStateEnabled(Enum.HumanoidStateType.GettingUp, true); _G.rag.h:ChangeState(Enum.HumanoidStateType.Running)"
            ),
            None
        );
        for _ in 0..10 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(game.run_luau(Side::Server, "_G.rag.neck.Enabled = false"), None);
        for _ in 0..10 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local r = _G.rag
                    assert(r.h:GetState() == Enum.HumanoidStateType.Dead, 'expected Dead on disabled Neck, got ' .. tostring(r.h:GetState()))
                    assert(r.h.Health == 0, 'expected Health == 0, got ' .. tostring(r.h.Health))
                    assert(r.torso:FindFirstChild("Neck") ~= nil, 'BreakJointsOnDeath=false must keep Neck intact')
                "#
            ),
            None
        );
    }

    /// Roblox's ragdoll for upgraded avatar joints (devforum 4656414): the
    /// limbs' AnimationConstraints stop being kinematic, Root and Waist stay,
    /// the avatar's own BallSocketConstraints hold and limit the limbs. Back
    /// to IsKinematic, the joints follow the animation again.
    #[test]
    fn upgraded_joints_ragdoll_and_return_to_the_animation() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace
            local m = game:GetService("Players"):CreateHumanoidModelFromDescription(
                Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            m:PivotTo(CFrame.new(5000, 504, 5000))
            m.Parent = workspace
            local joints = {}
            for _, j in m:GetDescendants() do
                if j:IsA("AnimationConstraint") then joints[j.Name] = j end
            end
            assert(joints.Neck and joints.LeftElbow and joints.Root, "upgraded joints")
            assert(joints.Neck.IsKinematic, "an avatar's joints are kinematic")
            assert(not pcall(function() joints.Neck.C0 = CFrame.new(1, 2, 3) end) , "C0 is read-only")
            local function set(on)
                m.Humanoid.PlatformStand = on
                for name, j in joints do
                    if name ~= "Root" and name ~= "Waist" then
                        j.IsKinematic = not on
                        j.MaxForce, j.MaxTorque = 0, 0
                    end
                end
            end
            local function bend(name)
                local j = joints[name]
                local rel = j.Attachment0.WorldCFrame:ToObjectSpace(j.Attachment1.WorldCFrame)
                return select(2, (rel * j.Transform:Inverse()):ToAxisAngle()), rel.Position.Magnitude
            end
            _G.rag = { m = m, set = set, bend = bend, joints = joints }
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let mut ticks = |game: &mut Game, n| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        ticks(&mut game, 60);
        let follows = r#"
            for name in _G.rag.joints do
                local turn, apart = _G.rag.bend(name)
                assert(turn < 0.05 and apart < 0.05, `{name} is off by {turn} rad, {apart} studs`)
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, follows), None);
        // One arm goes limp on its own: the character stands on, the arm
        // hangs from its shoulder.
        let arm = r#"
            for _, name in { "RightShoulder", "RightElbow" } do
                local j = _G.rag.joints[name]
                j.IsKinematic = ARM
                j.MaxForce, j.MaxTorque = 0, 0
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, &arm.replace("ARM", "false")), None);
        assert_eq!(game.run_luau(Side::Server, "_G.rag.m.RightHand:ApplyImpulse(Vector3.new(0, 0, 8))"), None);
        ticks(&mut game, 1);
        // The push is the arm's own (its speed was near 8.6 studs a second;
        // shared with the whole character it would be 0.6).
        assert_eq!(
            game.run_luau(
                Side::Server,
                "local v = _G.rag.m.RightHand.AssemblyLinearVelocity.Z assert(v > 2, 'the arm got the push: ' .. v)"
            ),
            None
        );
        ticks(&mut game, 11);
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local r = _G.rag
                    local turn, apart = r.bend("RightShoulder")
                    assert(turn > 0.1 and apart < 0.2, `the arm swings: {turn} rad, {apart} studs`)
                    assert(r.bend("LeftShoulder") < 0.05, "the other arm holds")
                    assert(r.m.Head.Position.Y > 504, "it stands")
                "#
            ),
            None
        );
        assert_eq!(game.run_luau(Side::Server, &arm.replace("ARM", "true")), None);
        ticks(&mut game, 30);
        assert_eq!(game.run_luau(Side::Server, follows), None);
        assert_eq!(game.run_luau(Side::Server, "_G.rag.set(true)"), None);
        ticks(&mut game, 2);
        // (Its new state left the limbs without collisions.)
        assert_eq!(
            game.run_luau(
                Side::Server,
                "for _, p in _G.rag.m:GetChildren() do if p:IsA('BasePart') and p.Name ~= 'HumanoidRootPart' then p.CanCollide = true end end"
            ),
            None
        );
        // How far each joint gave way on the way down (it may come to rest
        // nearly straight).
        for _ in 0..50 {
            ticks(&mut game, 3);
            assert_eq!(
                game.run_luau(
                    Side::Server,
                    r#"
                        local r = _G.rag
                        r.most = r.most or {}
                        for name in r.joints do
                            local turn, apart = r.bend(name)
                            assert(apart < 0.35, `{name} came apart: {apart}`)
                            r.most[name] = math.max(r.most[name] or 0, turn)
                        end
                    "#
                ),
                None
            );
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local r, moved = _G.rag, 0
                    for _, turn in r.most do
                        if turn > 0.2 then moved += 1 end
                    end
                    assert(moved >= 4, `only {moved} joints gave way`)
                    assert(r.bend("Waist") < 0.05, "Waist stays kinematic")
                    assert(r.m.Head.Position.Y < 504, "it lies down: " .. r.m.Head.Position.Y)
                    r.set(false)
                    r.m.Humanoid:ChangeState(Enum.HumanoidStateType.GettingUp)
                "#
            ),
            None
        );
        ticks(&mut game, 180);
        assert_eq!(game.run_luau(Side::Server, follows), None);
        assert_eq!(
            game.run_luau(Side::Server, "assert(_G.rag.m.Head.Position.Y > 504, 'stands: ' .. _G.rag.m.Head.Position.Y)"),
            None
        );
    }

    /// The usual ragdoll of a Motor6D rig: PlatformStand, and every Motor6D
    /// but the root's off (or taken away). The limbs fall as any part does,
    /// take a push, and are back at their joints when those are on again.
    #[test]
    fn limbs_whose_motor6d_is_off_or_gone_fall() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(200, 1, 200)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace
            _G.limp = {}
            for i, how in { "off", "gone", "pushed" } do
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(
                    Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R6)
                m:PivotTo(CFrame.new(5000 + i * 15, 503.5, 5000))
                m.Parent = workspace
                m.Humanoid.RequiresNeck = false
                _G.limp[how] = m
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let ticks = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        ticks(&mut game, 60);
        let let_go = r#"
            _G.motors = {}
            for how, m in _G.limp do
                assert(m.Head.Position.Y > 504.5, how .. " stands")
                for _, n in { "Head", "Left Arm", "Right Arm" } do m[n]:SetAttribute("Stood", m[n].Position.Y) end
                m.Humanoid.PlatformStand = true
                for _, j in m:GetDescendants() do
                    if j:IsA("Motor6D") and j.Part0.Name ~= "HumanoidRootPart" then
                        table.insert(_G.motors, { j, j.Parent })
                        if how == "gone" then j.Parent = nil else j.Enabled = false end
                    end
                end
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, let_go), None);
        // (at once, as a script that blows a character apart does)
        assert_eq!(game.run_luau(Side::Server, "_G.limp.pushed.Head:ApplyImpulse(Vector3.yAxis * _G.limp.pushed.Head.Mass * 60)"), None);
        ticks(&mut game, 12);
        assert_eq!(
            game.run_luau(Side::Server, "local y = _G.limp.pushed.Head.Position.Y assert(y > 507, 'the head flies off alone: ' .. y)"),
            None
        );
        ticks(&mut game, 150);
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    for how, m in _G.limp do
                        for _, n in { "Head", "Left Arm", "Right Arm" } do
                            local fell = m[n]:GetAttribute("Stood") - m[n].Position.Y
                            assert(fell > 1.2, `{how}: {n} fell {fell} studs`)
                        end
                    end
                    for _, was in _G.motors do was[1].Parent, was[1].Enabled = was[2], true end
                    for _, m in _G.limp do m.Humanoid.PlatformStand = false end
                "#
            ),
            None
        );
        ticks(&mut game, 5);
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    for _, was in _G.motors do
                        local j = was[1]
                        local want = j.Part0.CFrame * j.C0 * j.Transform * j.C1:Inverse()
                        local off = (want.Position - j.Part1.Position).Magnitude
                        assert(off < 0.05, `{j.Name} is {off} studs from its joint`)
                    end
                "#
            ),
            None
        );
    }

    /// What a hand holds moves with it as one body wherever its parts and
    /// welds lie: for the server's scripts and on the client, for a player's
    /// character and for an NPC, held by a Weld or a Motor6D.
    #[test]
    fn a_held_assembly_follows_an_animated_hand_on_both_sides() {
        let mut game = Game::new(None);
        game.start_play_joined();
        assert!(game.is_playing());
        let ctx = egui::Context::default();
        let ticks = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        ticks(&mut game, 40);
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(400, 1, 400)
            floor.CFrame = CFrame.new(0, 100, 0)
            floor.Parent = workspace
            local holders = { game.Players:GetPlayers()[1].Character }
            holders[1]:PivotTo(CFrame.new(-20, 104, 0))
            for i = 1, 8 do
                local m = game:GetService("Players"):CreateHumanoidModelFromDescription(
                    Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
                m:PivotTo(CFrame.new(i * 12, 104, 0))
                m.Name = "Npc" .. i
                m.Parent = workspace
                table.insert(holders, m)
            end
            _G.holders = holders
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        ticks(&mut game, 60);
        let hold = r#"
            local function thing(holder, name, inside, jointsInside, class)
                local hand = holder:FindFirstChild("RightHand") or holder["Right Arm"]
                local m = Instance.new("Model")
                m.Name = name
                local function part(n)
                    local p = Instance.new("Part")
                    p.Name, p.Size, p.Massless, p.CanCollide = n, Vector3.new(0.2, 2, 0.2), true, false
                    p.CFrame = hand.CFrame * CFrame.new(3, 3, 3)
                    p.Parent = m
                    return p
                end
                local a, b = part("A"), part("B")
                local function join(parent, p0, p1, c0)
                    local w = Instance.new(class)
                    w.Part0, w.Part1, w.C0 = p0, p1, c0
                    w.Parent = parent
                end
                join(if jointsInside then a else hand, hand, a, CFrame.new(0, -0.5, -1))
                join(b, a, b, CFrame.new(0, 2, 0))
                m.Parent = if inside then holder else workspace
                local at = Instance.new("ObjectValue")
                at.Name, at.Value, at.Parent = "Holds" .. name, m, holder
            end
            for i, holder in _G.holders do
                local class = if i % 2 == 0 then "Motor6D" else "Weld"
                thing(holder, "Own", true, false, class)
                thing(holder, "Out", false, false, class)
                thing(holder, "OutAll", false, true, class)
            end
        "#;
        assert_eq!(game.run_luau(Side::Server, hold), None);
        let wave = r#"
            local t = 0
            game:GetService("RunService").PreSimulation:Connect(function(dt)
                t += dt
                for _, m in workspace:GetChildren() do
                    for _, j in m:GetDescendants() do
                        if j.Name == "RightShoulder" and (j:IsA("Motor6D") or j:IsA("AnimationConstraint")) then
                            j.Transform = CFrame.Angles(math.sin(t * 3) * 1.4, 0, math.cos(t * 2) * 0.8)
                        end
                    end
                end
            end)
        "#;
        assert_eq!(game.run_luau(Side::Server, wave), None);
        assert_eq!(game.run_luau(Side::Client, wave), None);
        ticks(&mut game, 30);
        let check = r#"
            local seen, off = 0, {}
            for _, holder in workspace:GetChildren() do
                for _, v in holder:GetChildren() do
                    if v:IsA("ObjectValue") and v.Name:find("^Holds") then
                        local hand = holder:FindFirstChild("RightHand") or holder["Right Arm"]
                        local a, b = v.Value.A, v.Value.B
                        local grip = (hand.CFrame:ToObjectSpace(a.CFrame).Position - Vector3.new(0, -0.5, -1)).Magnitude
                        local blade = (a.CFrame:ToObjectSpace(b.CFrame).Position - Vector3.new(0, 2, 0)).Magnitude
                        seen += 1
                        if grip > 0.02 or blade > 0.02 then
                            table.insert(off, `{holder.Name} {v.Name}: A {grip}, B {blade}`)
                        end
                    end
                end
            end
            assert(seen == 27, `{seen} things`)
            assert(#off == 0, table.concat(off, "; "))
        "#;
        for tick in 0..20 {
            ticks(&mut game, 3);
            for side in [Side::Client, Side::Server] {
                assert_eq!(game.run_luau(side, check), None, "{side:?}, look {tick}");
            }
        }
    }

    /// A disabled Motor6D lets go of its limb with `EvaluateStateMachine` off
    /// too, in whatever state the Humanoid stopped, and takes it back when it
    /// is enabled again.
    #[test]
    fn a_disabled_joint_lets_go_with_the_state_machine_off() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert_eq!(game.run_luau(Side::Server, r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace
            local m = Instance.new("Model")
            local function part(name, size, y)
                local p = Instance.new("Part")
                p.Name, p.Size, p.CFrame = name, size, CFrame.new(5000, y, 5000)
                p.Parent = m
                return p
            end
            local root = part("HumanoidRootPart", Vector3.new(2, 2, 1), 503)
            local torso = part("Torso", Vector3.new(2, 2, 1), 503)
            local head = part("Head", Vector3.new(1, 1, 1), 504.5)
            local function joint(name, a, b, c0, c1)
                local j = Instance.new("Motor6D")
                j.Name, j.Part0, j.Part1, j.C0, j.C1 = name, a, b, c0, c1
                j.Parent = a
                return j
            end
            joint("RootJoint", root, torso, CFrame.identity, CFrame.identity)
            local neck = joint("Neck", torso, head, CFrame.new(0, 1, 0), CFrame.new(0, -0.5, 0))
            local h = Instance.new("Humanoid")
            h.RequiresNeck = false
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.limp = { h = h, torso = torso, head = head, neck = neck }
        "#), None);
        let ctx = egui::Context::default();
        let mut run = |code: &str, frames: usize| {
            assert_eq!(game.run_luau(Side::Server, &format!("local r = _G.limp\n{code}")), None);
            for _ in 0..frames {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        run("", 30);
        run("r.h.EvaluateStateMachine = false; r.neck.Enabled = false", 2);
        run("r.head.AssemblyLinearVelocity = Vector3.new(15, 10, 0)", 60);
        run(r#"
            local far = (r.head.Position - r.torso.Position).Magnitude
            assert(far > 3, "the head is still on: " .. far)
            r.neck.Enabled = true
            r.h.EvaluateStateMachine = true
        "#, 30);
        run(r#"
            local far = (r.head.Position - r.torso.Position).Magnitude
            assert(math.abs(far - 1.5) < 0.1, "the head is not back on: " .. far)
        "#, 0);
    }

    /// A timed knockdown ragdoll using `Humanoid.PlatformStand = true` plus
    /// disabled `Motor6D`s and `BallSocketConstraint`s must articulate the
    /// character into multi-body physics, preserve script-set limb `CanCollide`,
    /// and re-couple cleanly when `PlatformStand` ends.
    #[test]
    fn platform_stand_ragdoll_articulates_and_preserves_limb_collision() {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_joined();
        let ctx = egui::Context::default();
        for _ in 0..20 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local pl = game:GetService("Players"):GetPlayers()[1]
                    local ch = pl.Character
                    local hum = ch:FindFirstChildOfClass("Humanoid")
                    local torso = ch:FindFirstChild("Torso") or ch:FindFirstChild("UpperTorso")
                    local arm = ch:FindFirstChild("Left Arm") or ch:FindFirstChild("LeftUpperArm")
                    assert(hum and torso and arm, "missing player character parts")
                    hum.RequiresNeck = false
                    local disabled = {}
                    for _, d in ipairs(ch:GetDescendants()) do
                        if d:IsA("Motor6D") and d.Part0 ~= ch.PrimaryPart and d.Part1 ~= ch.PrimaryPart then
                            d.Enabled = false
                            table.insert(disabled, d)
                            local a0 = Instance.new("Attachment")
                            a0.CFrame = d.C0
                            a0.Parent = d.Part0
                            local a1 = Instance.new("Attachment")
                            a1.CFrame = d.C1
                            a1.Parent = d.Part1
                            local bs = Instance.new("BallSocketConstraint")
                            bs.Attachment0 = a0
                            bs.Attachment1 = a1
                            bs.Parent = d.Part0
                        elseif d:IsA("AnimationConstraint") then
                            d.Enabled = false
                            table.insert(disabled, d)
                        end
                    end
                    assert(#disabled > 0, "expected at least one rig joint to disable")
                    arm.CanCollide = true
                    hum.PlatformStand = true
                    _G.kd = { ch = ch, hum = hum, arm = arm, disabled = disabled }
                "#
            ),
            None
        );
        for _ in 0..10 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        let model = game
            .play
            .as_ref()
            .and_then(|s| s.character.as_ref())
            .map(|c| c.model)
            .expect("player character");
        assert!(
            game.play.as_ref().unwrap().physics.is_humanoid_articulated(model),
            "PlatformStand with disabled rig joints must articulate the character (state={:?})",
            game.play.as_ref().unwrap().character.as_ref().map(|c| c.state)
        );
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    assert(_G.kd.arm.CanCollide == true, "ragdoll limb CanCollide must be preserved")
                    for _, d in ipairs(_G.kd.disabled) do
                        d.Enabled = true
                    end
                    _G.kd.hum.PlatformStand = false
                "#
            ),
            None
        );
        for _ in 0..15 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert!(
            !game.play.as_ref().unwrap().physics.is_humanoid_articulated(model),
            "character must re-couple when PlatformStand ends and joints re-enable"
        );
    }

    /// Welding colliding parts onto a server-owned NPC after spawn (both inside
    /// the NPC model and parented externally under Workspace, with the weld on
    /// either the root or the new part) must register those parts in the NPC's
    /// physics skip set so they do not duplicate in general physics and jitter
    /// or stall the NPC.
    #[test]
    fn late_welded_colliding_parts_inside_and_outside_npc_walk_cleanly() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(200, 1, 200)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace

            local m = Instance.new("Model")
            m.Name = "WeldedNpc"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(5000, 504.5, 5050)
            root.Parent = m
            local h = Instance.new("Humanoid")
            h.HipHeight = 2.0
            h.WalkSpeed = 16
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            root:SetNetworkOwner(nil)
            _G.wn = { m = m, root = root, h = h }
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        // Let npc_scan register the NPC and settle it on the floor first.
        tick(&mut game, 60);

        // Now weld colliding parts both inside the NPC model and in workspace.
        let attach = r#"
            local wn = _G.wn
            local root = wn.root

            local inside_part = Instance.new("Part")
            inside_part.Name = "InsideHitbox"
            inside_part.Size = Vector3.new(2, 2, 2)
            inside_part.Massless = true
            inside_part.CanCollide = true
            inside_part.CFrame = root.CFrame
            inside_part.Parent = wn.m
            local w_in = Instance.new("WeldConstraint")
            w_in.Part0 = root
            w_in.Part1 = inside_part
            w_in.Parent = inside_part

            local out_root_part = Instance.new("Part")
            out_root_part.Name = "OutsideWeldOnRoot"
            out_root_part.Size = Vector3.new(2, 2, 2)
            out_root_part.Massless = true
            out_root_part.CanCollide = true
            out_root_part.CFrame = root.CFrame * CFrame.new(0, 0, -0.35)
            out_root_part.Parent = workspace
            local w_or = Instance.new("Weld")
            w_or.Part0 = root
            w_or.Part1 = out_root_part
            w_or.C0 = CFrame.new(0, 0, -0.35)
            w_or.Parent = root

            local out_part = Instance.new("Part")
            out_part.Name = "OutsideConstraintOnPart"
            out_part.Size = Vector3.new(2, 2, 2)
            out_part.Massless = true
            out_part.CanCollide = true
            out_part.CFrame = root.CFrame * CFrame.new(0, 0.5, 0.35)
            out_part.Parent = workspace
            local w_op = Instance.new("WeldConstraint")
            w_op.Part0 = root
            w_op.Part1 = out_part
            w_op.Parent = out_part

            wn.inside_part = inside_part
            wn.out_root_part = out_root_part
            wn.out_part = out_part
            wn.z0 = root.Position.Z
            wn.last_z = wn.z0
            wn.back = 0
            game:GetService("RunService").Heartbeat:Connect(function()
                wn.h:Move(Vector3.new(0, 0, -1))
                local z = root.Position.Z
                if z > wn.last_z + 0.01 then
                    wn.back += 1
                end
                wn.last_z = z
            end)
        "#;
        assert_eq!(game.run_luau(Side::Server, attach), None);
        tick(&mut game, 60);

        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local wn = _G.wn
                    local dist = wn.z0 - wn.root.Position.Z
                    assert(wn.back == 0, string.format("NPC stepped backward %d times", wn.back))
                    assert(dist > 14.0 and dist < 18.0,
                        string.format("expected ~16 studs at WalkSpeed=16, got dist=%.2f vz=%.2f",
                            dist, wn.root.AssemblyLinearVelocity.Z))
                    for _, p in { wn.inside_part, wn.out_root_part, wn.out_part } do
                        local d = (p.Position - wn.root.Position).Magnitude
                        assert(d < 1.0, string.format("%s did not follow NPC root: dist=%.2f", p.Name, d))
                    end
                "#
            ),
            None
        );
    }

    /// Studio physics replication
    /// gates physics replication on whether the client has the assembly's
    /// `AssemblyRootPart`. Welding a high-`RootPriority` part inside a
    /// server-only `Camera` (Chrono's `CFrameLock` / `NATIVE_WITH_LOCK` trick)
    /// must suppress native server->client physics CFrame updates for both
    /// NPCs and loose parts until the locker is removed.
    #[test]
    fn camera_hidden_assembly_root_suppresses_physics_cframe_replication() {
        let mut game = Game::new(None);
        game.start_play_joined();
        assert!(game.is_playing());
        let ctx = egui::Context::default();
        let tick = |game: &mut Game, n: usize| {
            for _ in 0..n {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
        };
        tick(&mut game, 30);

        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(200, 1, 200)
            floor.CFrame = CFrame.new(5000, 500, 5000)
            floor.Parent = workspace

            local function attach_locker(part)
                local cam = Instance.new("Camera")
                cam.Name = "__CHRONO_LOCKER"
                cam.Parent = part
                local locker = Instance.new("Part")
                locker.Name = "__CHRONO_LOCKER_PART"
                locker.Size = Vector3.zero
                locker.CanCollide = false
                locker.CanTouch = false
                locker.CanQuery = false
                locker.Massless = false
                locker.RootPriority = 126
                locker.CustomPhysicalProperties = PhysicalProperties.new(0.0001, 0, 0, 0, 0)
                locker.CFrame = part.CFrame
                locker.Parent = cam
                local w = Instance.new("Weld")
                w.Part0 = locker
                w.Part1 = part
                w.Parent = cam
                return cam, locker
            end

            -- 1. Server NPC with Camera-hidden AssemblyRootPart
            local m = Instance.new("Model")
            m.Name = "LockedNpc"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(5000, 504.5, 5050)
            root.Parent = m
            local h = Instance.new("Humanoid")
            h.HipHeight = 2.0
            h.WalkSpeed = 16
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            root:SetNetworkOwner(nil)

            -- 2. Loose falling part with Camera-hidden AssemblyRootPart
            local box = Instance.new("Part")
            box.Name = "LockedBox"
            box.Size = Vector3.new(2, 2, 2)
            box.CFrame = CFrame.new(5020, 550, 5050)
            box.Parent = workspace
            box:SetNetworkOwner(nil)

            local npc_cam, npc_locker = attach_locker(root)
            local box_cam, box_locker = attach_locker(box)
            assert(root.AssemblyRootPart == npc_locker, "expected NPC AssemblyRootPart to be locker")
            assert(box.AssemblyRootPart == box_locker, "expected Box AssemblyRootPart to be locker")

            _G.lk = { root = root, h = h, box = box, npc_cam = npc_cam, box_cam = box_cam }
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        // Let initial creation replicate to client, then record client baseline.
        tick(&mut game, 5);
        assert_eq!(
            game.run_luau(Side::Client, r#"
                local npc_root = workspace:WaitForChild("LockedNpc"):WaitForChild("HumanoidRootPart")
                local box = workspace:WaitForChild("LockedBox")
                assert(npc_root:FindFirstChild("__CHRONO_LOCKER") == nil, "Camera must not replicate to client")
                _G.lk_c = { npc_root = npc_root, box = box, npc_z0 = npc_root.Position.Z, box_y0 = box.Position.Y }
            "#),
            None
        );
        // Walk the server NPC and let the loose box fall for 0.75 s (45 frames).
        assert_eq!(
            game.run_luau(Side::Server, r#"
                _G.lk.npc_z0 = _G.lk.root.Position.Z
                _G.lk.box_y0 = _G.lk.box.Position.Y
                _G.lk.conn = game:GetService("RunService").Heartbeat:Connect(function()
                    _G.lk.h:Move(Vector3.new(0, 0, -1))
                end)
            "#),
            None
        );
        tick(&mut game, 45);

        // Server moved significantly; client native physics CFrames stayed suppressed!
        assert_eq!(
            game.run_luau(Side::Server, r#"
                local l = _G.lk
                assert(l.npc_z0 - l.root.Position.Z > 8.0, "server NPC did not walk: " .. tostring(l.npc_z0 - l.root.Position.Z))
                assert(l.box_y0 - l.box.Position.Y > 8.0, "server box did not fall: " .. tostring(l.box_y0 - l.box.Position.Y))
            "#),
            None
        );
        assert_eq!(
            game.run_luau(Side::Client, r#"
                local c = _G.lk_c
                assert(math.abs(c.npc_root.Position.Z - c.npc_z0) < 1e-3,
                    string.format("expected locked NPC client Z suppressed at %.3f, got %.3f", c.npc_z0, c.npc_root.Position.Z))
                assert(math.abs(c.box.Position.Y - c.box_y0) < 1e-3,
                    string.format("expected locked Box client Y suppressed at %.3f, got %.3f", c.box_y0, c.box.Position.Y))
            "#),
            None
        );

        // Unlock by destroying the server-only Cameras -> native physics replication resumes.
        assert_eq!(
            game.run_luau(Side::Server, r#"
                _G.lk.npc_cam:Destroy()
                _G.lk.box_cam:Destroy()
            "#),
            None
        );
        tick(&mut game, 20);
        assert_eq!(
            game.run_luau(Side::Client, r#"
                local c = _G.lk_c
                assert(c.npc_z0 - c.npc_root.Position.Z > 10.0,
                    string.format("expected unlocked NPC client Z to resume replicating, delta=%.3f", c.npc_z0 - c.npc_root.Position.Z))
                assert(c.box_y0 - c.box.Position.Y > 10.0,
                    string.format("expected unlocked Box client Y to resume replicating, delta=%.3f", c.box_y0 - c.box.Position.Y))
            "#),
            None
        );
    }

    #[test]
    fn raising_hip_height_above_two_settles_stably_without_bouncing() {
        let mut game = Game::new(None);
        game.start_play(RunMode::Run, &mut (), false, None);
        assert!(game.is_playing());
        let setup = r#"
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Size = Vector3.new(100, 1, 100)
            floor.CFrame = CFrame.new(6000, 500, 6000)
            floor.Parent = workspace

            local m = Instance.new("Model")
            m.Name = "TallRig"
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Size = Vector3.new(2, 2, 1)
            root.CFrame = CFrame.new(6000, 503.5, 6000)
            root.Parent = m
            local h = Instance.new("Humanoid")
            h.RigType = Enum.HumanoidRigType.R15
            h.HipHeight = 2.0
            h.Parent = m
            m.PrimaryPart = root
            m.Parent = workspace
            _G.tall = { h = h, root = root }
        "#;
        assert_eq!(game.run_luau(Side::Server, setup), None);
        let ctx = egui::Context::default();
        for _ in 0..30 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        // Raise HipHeight from 2.0 to 6.0 at runtime: floor ray length must
        // track live HipHeight so the rig settles at floor.top (500.5) + 1.0 + 6.0 = 507.5
        // instead of losing the floor and bouncing forever.
        assert_eq!(game.run_luau(Side::Server, "_G.tall.h.HipHeight = 6.0"), None);
        for _ in 0..90 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local y_min, y_max = math.huge, -math.huge
                    _G.tall_samples = { min = y_min, max = y_max }
                "#
            ),
            None
        );
        for _ in 0..60 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            assert_eq!(
                game.run_luau(
                    Side::Server,
                    r#"
                        local y = _G.tall.root.Position.Y
                        if y < _G.tall_samples.min then _G.tall_samples.min = y end
                        if y > _G.tall_samples.max then _G.tall_samples.max = y end
                    "#
                ),
                None
            );
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local s = _G.tall_samples
                    local span = s.max - s.min
                    assert(span < 0.25, string.format("rig bounced with HipHeight=6: min=%.3f max=%.3f span=%.3f", s.min, s.max, span))
                    assert(math.abs(s.min - 507.5) < 0.35, string.format("expected rest Y ~507.5, got min=%.3f max=%.3f", s.min, s.max))
                "#
            ),
            None
        );
    }

    #[test]
    fn starter_player_character_break_joints_on_death_false_ragdolls_upgraded_r15() {
        let mut game = Game::new(None);
        let root = game.doc.dom.root_ref();
        let sp = game
            .doc
            .find_child(root, "StarterPlayer")
            .expect("StarterPlayer");
        game.doc
            .dom
            .get_by_ref_mut(sp)
            .unwrap()
            .properties
            .insert(rbx_dom_weak::ustr("CharacterBreakJointsOnDeath"), rbx_dom_weak::types::Variant::Bool(false));
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_joined();
        assert!(game.is_playing());
        let ctx = egui::Context::default();
        for _ in 0..90 {
            if game.play_has_character() {
                break;
            }
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert!(game.play_has_character());
        // Spawned Humanoid must inherit StarterPlayer.CharacterBreakJointsOnDeath = false,
        // and killing it must disable AnimationConstraints while keeping BallSocketConstraints enabled.
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local p = game.Players:GetPlayers()[1]
                    local ch = p.Character
                    local h = ch:FindFirstChildOfClass("Humanoid")
                    assert(h.BreakJointsOnDeath == false, "expected BreakJointsOnDeath == false, got " .. tostring(h.BreakJointsOnDeath))
                    h.Health = 0
                "#
            ),
            None
        );
        for _ in 0..10 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local p = game.Players:GetPlayers()[1]
                    local ch = p.Character
                    local anim_count, bs_count = 0, 0
                    for _, d in ipairs(ch:GetDescendants()) do
                        if d:IsA("AnimationConstraint") then
                            anim_count += 1
                            assert(d.Enabled == false, "AnimationConstraint " .. d.Name .. " must be disabled on death ragdoll")
                        elseif d:IsA("BallSocketConstraint") then
                            bs_count += 1
                            assert(d.Enabled == true, "BallSocketConstraint " .. d.Name .. " must stay enabled when BreakJointsOnDeath=false")
                        end
                    end
                    assert(anim_count > 0, "expected upgraded AnimationConstraints on R15 character")
                    assert(bs_count > 0, "expected BallSocketConstraints on R15 character")
                "#
            ),
            None
        );
    }

    #[test]
    fn layered_clothing_accessory_keeps_can_collide_false_on_death_ragdoll() {
        let mut game = Game::new(None);
        let root = game.doc.dom.root_ref();
        let sp = game
            .doc
            .find_child(root, "StarterPlayer")
            .expect("StarterPlayer");
        game.doc
            .dom
            .get_by_ref_mut(sp)
            .unwrap()
            .properties
            .insert(
                rbx_dom_weak::ustr("CharacterBreakJointsOnDeath"),
                rbx_dom_weak::types::Variant::Bool(false),
            );
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_joined();
        assert!(game.is_playing());
        let ctx = egui::Context::default();
        for _ in 0..90 {
            if game.play_has_character() {
                break;
            }
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert!(game.play_has_character());
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local p = game.Players:GetPlayers()[1]
                    local ch = p.Character
                    local torso = ch:WaitForChild("UpperTorso")
                    local bodyAtt = torso:FindFirstChildOfClass("Attachment") or Instance.new("Attachment", torso)

                    local acc = Instance.new("Accessory")
                    acc.Name = "Outline3DClothing"
                    local handle = Instance.new("MeshPart")
                    handle.Name = "Handle"
                    handle.Size = Vector3.new(4, 5, 2)
                    handle.CanCollide = false
                    handle.CFrame = torso.CFrame
                    handle.Parent = acc
                    local wl = Instance.new("WrapLayer")
                    wl.Parent = handle
                    local hatAtt = Instance.new("Attachment")
                    hatAtt.Name = bodyAtt.Name
                    hatAtt.Parent = handle
                    local rc = Instance.new("RigidConstraint")
                    rc.Name = "AccessoryRigidConstraint"
                    rc.Attachment0 = hatAtt
                    rc.Attachment1 = bodyAtt
                    rc.Parent = handle
                    acc.Parent = ch

                    ch.HumanoidRootPart.CanCollide = false
                    local h = ch:FindFirstChildOfClass("Humanoid")
                    h.Health = 0
                "#
            ),
            None
        );
        for _ in 0..20 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                    local p = game.Players:GetPlayers()[1]
                    local ch = p.Character
                    local handle = ch.Outline3DClothing.Handle
                    assert(handle.CanCollide == false, "3D clothing Accessory Handle must stay CanCollide=false on death ragdoll")
                    assert(ch.UpperTorso.CanCollide == true, "UpperTorso must collide on death ragdoll")
                    assert(ch.LeftUpperArm.CanCollide == true, "LeftUpperArm must collide on death ragdoll")
                    assert(ch.HumanoidRootPart.CanCollide == false, "HumanoidRootPart must keep its own CanCollide when BreakJointsOnDeath=false")
                "#
            ),
            None
        );
    }

    fn step(g: &mut Game, n: usize) {
        let ctx = egui::Context::default();
        for _ in 0..n {
            g.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
    }

    fn run(g: &mut Game, side: Side, code: &str) {
        assert_eq!(g.run_luau(side, code), None, "{code}");
    }

    fn seated_npc() -> Game {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_joined();
        assert!(game.is_playing());
        for _ in 0..90 {
            if game.play_has_character() {
                break;
            }
            step(&mut game, 1);
        }
        assert!(game.play_has_character());

        // Spawn seat + two NPCs, connect server Seated listener, and call Seat:Sit in the same frame.
        run(&mut game, Side::Server, r#"
            local ch = game.Players:GetPlayers()[1].Character
            local seat = Instance.new("Seat")
            seat.Name = "NpcTestSeat"
            seat.Anchored = true
            seat.Size = Vector3.new(2, 1, 2)
            seat.CFrame = CFrame.new(12, 2, 0)
            seat.Parent = workspace

            local function cloneNpc(name, pos)
                local was = ch.Archivable
                ch.Archivable = true
                local m = ch:Clone()
                ch.Archivable = was
                m.Name = name
                for _, d in ipairs(m:GetDescendants()) do
                    if d:IsA("LuaSourceContainer") then d:Destroy() end
                end
                m:PivotTo(CFrame.new(pos))
                m.Parent = workspace
                return m
            end

            local npc1 = cloneNpc("Npc1", Vector3.new(20, 5, 0))
            cloneNpc("Npc2", Vector3.new(25, 5, 0))
            _G.srvSeated = {}
            npc1:FindFirstChildOfClass("Humanoid").Seated:Connect(function(on, part)
                table.insert(_G.srvSeated, { on = on, part = part })
            end)
            seat:Sit(npc1:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 5);

        run(&mut game, Side::Server, r#"
            assert(workspace.NpcTestSeat.Occupant == workspace.Npc1:FindFirstChildOfClass("Humanoid"))
        "#);
        game
    }

    fn check_seat_reuse(action: &str) {
        let mut game = seated_npc();
        run(&mut game, Side::Server, action);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == nil, "old occupant retained")
            assert(not seat:FindFirstChild("SeatWeld"), "orphaned weld")
            seat:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == workspace.Npc2:FindFirstChildOfClass("Humanoid"))
            assert(seat.SeatWeld.Part1 == workspace.Npc2.HumanoidRootPart)
        "#);
    }

    #[test]
    fn npc_seat_destroy_humanoid_leaves_root_but_frees_seat() {
        check_seat_reuse(r#"workspace.Npc1:FindFirstChildOfClass("Humanoid"):Destroy()"#);
    }

    #[test]
    fn npc_seat_detach_humanoid_frees_seat() {
        check_seat_reuse(r#"workspace.Npc1:FindFirstChildOfClass("Humanoid").Parent = nil"#);
    }

    #[test]
    fn npc_seat_disconnected_weld_frees_seat() {
        check_seat_reuse("workspace.NpcTestSeat.SeatWeld.Part1 = nil");
    }

    #[test]
    fn npc_seat_destroy_seat_clears_humanoid() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, "workspace.NpcTestSeat:Destroy()");
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local h = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(h.SeatPart == nil and not h.Sit)
        "#);
    }

    #[test]
    fn npc_seat_lost_weld_while_state_machine_paused() {
        check_seat_reuse(r#"
            workspace.Npc1:FindFirstChildOfClass("Humanoid").EvaluateStateMachine = false
            workspace.NpcTestSeat.SeatWeld:Destroy()
        "#);
    }

    #[test]
    fn npc_seat_weld_swap_while_old_rig_leaves_workspace() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local w = seat.SeatWeld:Clone()
            seat.SeatWeld:Destroy()
            w.Part1 = workspace.Npc2.HumanoidRootPart
            w.Parent = seat
            workspace.Npc1.Parent = game.ServerStorage
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local old = game.ServerStorage.Npc1:FindFirstChildOfClass("Humanoid")
            assert(not old.Sit and old.SeatPart == nil, "old occupant still seated")
            assert(seat.Occupant == workspace.Npc2:FindFirstChildOfClass("Humanoid"))
            assert(seat.SeatWeld.Part1 == workspace.Npc2.HumanoidRootPart)
        "#);
    }

    #[test]
    fn npc_seat_spawn_rejects_second_occupant_and_replicates_events() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h1 and h1.SeatPart == seat and h1.Sit, "npc1 must be seated")
            assert(seat:FindFirstChild("SeatWeld") ~= nil, "SeatWeld must exist")
            assert(#_G.srvSeated == 1 and _G.srvSeated[1].on == true and _G.srvSeated[1].part == seat,
                "server Seated must fire (true, seat), got " .. tostring(_G.srvSeated[1] and _G.srvSeated[1].part))
            -- Occupied seat rejects second Seat:Sit.
            seat:Sit(h2)
        "#);
        run(&mut game, Side::Client, r#"
            _G.cliSeated = {}
            workspace:WaitForChild("Npc1"):FindFirstChildOfClass("Humanoid").Seated:Connect(function(on, part)
                table.insert(_G.cliSeated, { on = on, part = part })
            end)
        "#);
        step(&mut game, 5);

        // Unseat via Sit = false -> Seated(false, nil) on server & client.
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h1, "occupied seat must reject second Seat:Sit")
            h1.Sit = false
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == nil and h1.SeatPart == nil and seat:FindFirstChild("SeatWeld") == nil,
                "Sit = false must clear seat")
            assert(#_G.srvSeated == 2 and _G.srvSeated[2].on == false and _G.srvSeated[2].part == nil,
                "server Seated must fire (false, nil) on exit")
            -- Re-seat h1 to verify client Seated(true, clientSeat) as well.
            seat:Sit(h1)
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Client, r#"
            local seat = workspace:FindFirstChild("NpcTestSeat")
            assert(#_G.cliSeated >= 2 and _G.cliSeated[1].on == false and _G.cliSeated[1].part == nil,
                "client Seated must fire (false, nil) on exit")
            assert(_G.cliSeated[2].on == true and _G.cliSeated[2].part == seat,
                "client Seated must fire (true, clientSeat), got " .. tostring(_G.cliSeated[2].part))
        "#);
    }

    #[test]
    fn npc_seat_rejects_later_player_request() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, r#"
            local player = game.Players:GetPlayers()[1].Character:FindFirstChildOfClass("Humanoid")
            _G.originalWeld = workspace.NpcTestSeat.SeatWeld
            workspace.NpcTestSeat:Sit(player)
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local player = game.Players:GetPlayers()[1].Character:FindFirstChildOfClass("Humanoid")
            local npc = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local seat = workspace.NpcTestSeat
            assert(not player.Sit and player.SeatPart == nil, "player stole occupied seat")
            assert(seat.Occupant == npc and npc.SeatPart == seat and npc.Sit)
            assert(_G.originalWeld.Parent == seat and _G.originalWeld.Part1 == npc.Parent.HumanoidRootPart)
            for _, child in seat:GetChildren() do
                if child.Name == "SeatWeld" and child:IsA("Weld") then
                    assert(child == _G.originalWeld, "unexpected second weld")
                end
            end
        "#);
    }

    #[test]
    fn npc_seat_request_respects_pending_script_weld_but_not_folder() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            Instance.new("Folder", seat).Name = "SeatWeld"
            local w = Instance.new("Weld")
            w.Name = "SeatWeld"
            w.Part0 = seat
            w.Part1 = workspace.Npc1.HumanoidRootPart
            w.Parent = seat
            assert(seat.Occupant == nil)
            seat:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == workspace.Npc1:FindFirstChildOfClass("Humanoid"))
            assert(workspace.Npc2:FindFirstChildOfClass("Humanoid").SeatPart == nil)
            seat.Occupant.Sit = false
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.SeatWeld:IsA("Folder"))
            seat:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            assert(workspace.NpcTestSeat.Occupant == workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
    }

    #[test]
    fn npc_seat_pose_uses_the_weld_not_a_namesake_folder() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            Instance.new("Folder", seat).Name = "SeatWeld"
            local w = Instance.new("Weld")
            w.Name = "SeatWeld"
            w.Part0 = seat
            w.Part1 = workspace.Npc1.HumanoidRootPart
            w.C0 = CFrame.new(0, 6, 0)
            w.C1 = CFrame.new(0, 1, 0)
            w.Parent = seat
            _G.hold = w
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local w = _G.hold
            assert(seat.Occupant == workspace.Npc1:FindFirstChildOfClass("Humanoid"))
            local expected = seat.CFrame * w.C0 * w.C1:Inverse()
            local distance = (w.Part1.Position - expected.Position).Magnitude
            assert(distance < 0.01, "root off by " .. distance .. " studs")
        "#);
    }

    #[test]
    fn npc_seat_weld_swap_and_jump() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local w = seat.SeatWeld:Clone()
            seat.SeatWeld:Destroy()
            w.Part1 = workspace.Npc2.HumanoidRootPart
            w.Parent = seat
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h2 and h2.SeatPart == seat and h2.Sit, "Npc2 must own swapped seat")
            assert(h1.SeatPart == nil and not h1.Sit, "Npc1 must be unseated after same-frame SeatWeld swap")
            h2.Jump = true
        "#);
        step(&mut game, 5);

        run(&mut game, Side::Server, r#"
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(workspace.NpcTestSeat.Occupant == nil and h2.SeatPart == nil, "Jump = true must unseat Npc2")
        "#);
    }

    fn empty_seat() -> Game {
        let mut game = seated_npc();
        run(&mut game, Side::Server, "workspace.NpcTestSeat.Occupant.Sit = false");
        step(&mut game, 5);
        game
    }

    #[test]
    fn npc_seat_competing_requests_follow_call_order() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            seat:Sit(h2)
            seat:Sit(h1)
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h2, "first competing Seat:Sit (h2) must win")
            h2.Sit = false
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            seat:Sit(h1)
            seat:Sit(h2)
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h1, "first competing Seat:Sit (h1) must win")
        "#);
    }

    #[test]
    fn npc_seat_replaces_player_weld() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local ph = game.Players:GetPlayers()[1].Character:FindFirstChildOfClass("Humanoid")
            seat:Sit(ph)
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local ph = game.Players:GetPlayers()[1].Character:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == ph and ph.SeatPart == seat and ph.Sit, "player must be seated before swap")
            local w = seat.SeatWeld:Clone()
            seat.SeatWeld:Destroy()
            w.Part1 = workspace.Npc2.HumanoidRootPart
            w.Parent = seat
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local ph = game.Players:GetPlayers()[1].Character:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            local sw = seat:FindFirstChild("SeatWeld")
            assert(seat.Occupant == h2 and h2.SeatPart == seat and h2.Sit, "Npc2 must own seat after player->NPC swap")
            assert(sw ~= nil and sw.Part1 == workspace.Npc2.HumanoidRootPart, "Npc2 SeatWeld must remain intact")
            assert(ph.SeatPart == nil and not ph.Sit, "player must clear SeatPart and Sit after player->NPC SeatWeld swap")
        "#);
    }

    #[test]
    fn npc_seat_disabled_and_destroy_model() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            seat.Disabled = true
            seat:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == workspace.Npc2:FindFirstChildOfClass("Humanoid"),
                "Seat:Sit must work on Disabled seat")
            workspace.Npc2:Destroy()
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == nil and seat:FindFirstChild("SeatWeld") == nil,
                "Destroy() must clear Occupant and SeatWeld")
        "#);
    }

    #[test]
    fn npc_seat_anchored_request_does_not_linger() {
        let mut game = empty_seat();
        run(&mut game, Side::Server, r#"
            workspace.Npc1.HumanoidRootPart.Anchored = true
        "#);
        step(&mut game, 3);
        run(&mut game, Side::Server, r#"
            workspace.NpcTestSeat:Sit(workspace.Npc1:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 3);
        run(&mut game, Side::Server, r#"
            workspace.Npc1.HumanoidRootPart.Anchored = false
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            assert(seat.Occupant == nil, "stale Seat:Sit on anchored NPC must not linger")
        "#);
    }

    #[test]
    fn npc_seat_death_cleanup() {
        let mut game = seated_npc();
        run(&mut game, Side::Server, r#"
            workspace.Npc1:FindFirstChildOfClass("Humanoid").Health = 0
        "#);
        step(&mut game, 5);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == nil and seat:FindFirstChild("SeatWeld") == nil
                and h1.SeatPart == nil and not h1.Sit,
                "death while seated must clear Occupant, SeatWeld, SeatPart, and Sit")
        "#);
    }

    #[test]
    fn npc_seat_jump_unseat_after_coyote() {
        let mut game = seated_npc();
        // Sit longer than COYOTE_S (0.13s = ~8 ticks at 60 Hz).
        step(&mut game, 30);
        run(&mut game, Side::Server, r#"
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(h1:GetState() == Enum.HumanoidStateType.Seated,
                "expected Seated before jump, got " .. tostring(h1:GetState()))
            h1.Jump = true
        "#);
        step(&mut game, 1);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(h1:GetState() == Enum.HumanoidStateType.Jumping,
                "expected Jumping after jump-unseat past COYOTE_S, got " .. tostring(h1:GetState()))
            assert(seat.Occupant == nil and h1.SeatPart == nil and not h1.Sit
                and seat:FindFirstChild("SeatWeld") == nil,
                "jump-unseat must clear Occupant, SeatPart, Sit, and SeatWeld")
        "#);
    }

    #[test]
    fn npc_seat_follows_moving_anchored_seat_and_unanchored_seat() {
        let mut game = seated_npc();
        // Part A: anchored seat moved in RunService.Stepped must carry the seated NPC
        // on the very same frame (zero-frame lag via resync_npc_seats).
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            _G.stepConn = game:GetService("RunService").Stepped:Connect(function()
                seat.CFrame = seat.CFrame + Vector3.new(2, 0, 0)
            end)
        "#);
        for i in 1..=4 {
            step(&mut game, 1);
            run(&mut game, Side::Server, &format!(r#"
                local seat = workspace.NpcTestSeat
                local w = seat:FindFirstChild("SeatWeld")
                assert(w ~= nil, "SeatWeld missing on step {i}")
                local expected = seat.CFrame * w.C0 * w.C1:Inverse()
                local dist = (workspace.Npc1.HumanoidRootPart.Position - expected.Position).Magnitude
                assert(dist < 0.02, string.format("moving anchored seat lag on step {i}: %.4f studs", dist))
            "#));
        }
        run(&mut game, Side::Server, "_G.stepConn:Disconnect()");

        // Part B: unanchored Seat spawned and given velocity on the same frame as Seat:Sit
        // must attach a live FixedJoint after physics.sync and carry Npc2 with it.
        run(&mut game, Side::Server, r#"
            local seat2 = Instance.new("Seat")
            seat2.Name = "DynamicSeat"
            seat2.Anchored = false
            seat2.Size = Vector3.new(4, 1, 4)
            seat2.CFrame = CFrame.new(30, 15, 0)
            seat2.Parent = workspace
            seat2.AssemblyLinearVelocity = Vector3.new(12, 0, 0)
            _G.dynStart = seat2.Position
            seat2:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 20);
        run(&mut game, Side::Server, r#"
            local seat2 = workspace.DynamicSeat
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            local w = seat2:FindFirstChild("SeatWeld")
            assert(seat2.Occupant == h2 and h2.SeatPart == seat2 and w ~= nil,
                "Npc2 must stay seated on dynamic Seat")
            local moved = (seat2.Position - _G.dynStart).Magnitude
            assert(moved > 2.0, string.format("dynamic Seat must move, moved=%.3f", moved))
            local expected = seat2.CFrame * w.C0 * w.C1:Inverse()
            local dist = (workspace.Npc2.HumanoidRootPart.Position - expected.Position).Magnitude
            assert(dist < 0.25, string.format("Npc2 drifted from dynamic Seat: %.3f studs", dist))
        "#);
    }

    #[test]
    fn npc_seat_same_frame_unseat_handoff_and_switch() {
        let mut game = seated_npc();
        // Run inside Heartbeat so property writes (Sit = false / Jump = true) and
        // Seat:Sit requests land in the exact same npc_pre step.
        // Case 1: same-frame handoff (npc1 unseats, npc2 takes the same seat).
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            game:GetService("RunService").Heartbeat:Once(function()
                h1.Sit = false
                seat:Sit(h2)
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h2 and h2.SeatPart == seat and h2.Sit,
                "same-frame handoff must seat Npc2")
            assert(seat.SeatWeld.Part1 == workspace.Npc2.HumanoidRootPart,
                "SeatWeld must point to Npc2")
            assert(h1.SeatPart == nil and not h1.Sit, "Npc1 must be unseated after handoff")

            -- Case 2: same-frame seat switch (npc2 unseats from seat and sits on seat2).
            local seat2 = Instance.new("Seat")
            seat2.Name = "NpcTestSeat2"
            seat2.Anchored = true
            seat2.Size = Vector3.new(2, 1, 2)
            seat2.CFrame = CFrame.new(18, 2, 0)
            seat2.Parent = workspace
            game:GetService("RunService").Heartbeat:Once(function()
                h2.Sit = false
                seat2:Sit(h2)
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local seat2 = workspace.NpcTestSeat2
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == nil and seat:FindFirstChild("SeatWeld") == nil,
                "old seat must be vacant after same-frame seat switch")
            assert(seat2.Occupant == h2 and h2.SeatPart == seat2 and h2.Sit,
                "Npc2 must occupy new seat after same-frame seat switch")
            assert(seat2.SeatWeld.Part1 == workspace.Npc2.HumanoidRootPart,
                "new SeatWeld must point to Npc2")
        "#);

        // Case 3: same-frame jump-unseat handoff past COYOTE_S: npc2 must jump while npc1 takes seat2.
        step(&mut game, 30);
        run(&mut game, Side::Server, r#"
            local seat2 = workspace.NpcTestSeat2
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            game:GetService("RunService").Heartbeat:Once(function()
                h2.Jump = true
                seat2:Sit(h1)
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat2 = workspace.NpcTestSeat2
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(h2:GetState() == Enum.HumanoidStateType.Jumping,
                "Npc2 must jump on same-frame jump handoff, got " .. tostring(h2:GetState()))
            assert(seat2.Occupant == h1 and h1.SeatPart == seat2,
                "Npc1 must take seat2 on same-frame jump handoff")
        "#);
    }

    #[test]
    fn npc_seat_leave_via_change_state_platform_stand_and_disable() {
        let mut game = seated_npc();
        // 1. ChangeState away from Seated releases seat in the same frame before StateChanged fires.
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            _G.sawCleanOnLeave = false
            _G.csConn = h1.StateChanged:Connect(function(old, new)
                if old == Enum.HumanoidStateType.Seated and new == Enum.HumanoidStateType.Running then
                    assert(seat.Occupant == nil, "Occupant still set in StateChanged")
                    assert(h1.SeatPart == nil, "SeatPart still set in StateChanged")
                    assert(seat:FindFirstChild("SeatWeld") == nil, "SeatWeld still exists in StateChanged")
                    _G.sawCleanOnLeave = true
                end
            end)
            game:GetService("RunService").Heartbeat:Once(function()
                h1:ChangeState(Enum.HumanoidStateType.Running)
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            _G.csConn:Disconnect()
            assert(_G.sawCleanOnLeave, "expected StateChanged(Seated, Running) with clean seat state")
            assert(seat.Occupant == nil and h1.SeatPart == nil and not h1.Sit
                and seat:FindFirstChild("SeatWeld") == nil,
                "ChangeState must clear seat in the same frame")

            -- Re-seat for PlatformStand test.
            seat:Sit(h1)
        "#);
        step(&mut game, 3);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h1 and h1:GetState() == Enum.HumanoidStateType.Seated)
            _G.sawCleanPlatform = false
            _G.psConn = h1.StateChanged:Connect(function(old, new)
                if old == Enum.HumanoidStateType.Seated and new == Enum.HumanoidStateType.PlatformStanding then
                    assert(seat.Occupant == nil, "Occupant still set on PlatformStand")
                    assert(h1.SeatPart == nil, "SeatPart still set on PlatformStand")
                    assert(seat:FindFirstChild("SeatWeld") == nil, "SeatWeld still exists on PlatformStand")
                    _G.sawCleanPlatform = true
                end
            end)
            h1.PlatformStand = true
        "#);
        step(&mut game, 1);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            _G.psConn:Disconnect()
            assert(_G.sawCleanPlatform, "expected StateChanged(Seated, PlatformStanding) with clean seat state")
            assert(h1:GetState() == Enum.HumanoidStateType.PlatformStanding,
                "expected PlatformStanding, got " .. tostring(h1:GetState()))
            assert(seat.Occupant == nil and h1.SeatPart == nil and not h1.Sit
                and seat:FindFirstChild("SeatWeld") == nil,
                "PlatformStand must clear seat in 1 frame")

            -- Re-seat for SetStateEnabled(Seated, false) test.
            h1.PlatformStand = false
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            workspace.NpcTestSeat:Sit(workspace.Npc1:FindFirstChildOfClass("Humanoid"))
        "#);
        step(&mut game, 3);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(seat.Occupant == h1 and h1:GetState() == Enum.HumanoidStateType.Seated)
            game:GetService("RunService").Heartbeat:Once(function()
                h1:SetStateEnabled(Enum.HumanoidStateType.Seated, false)
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            assert(h1:GetState() ~= Enum.HumanoidStateType.Seated,
                "SetStateEnabled(Seated, false) must leave Seated")
            assert(seat.Occupant == nil and h1.SeatPart == nil and not h1.Sit
                and seat:FindFirstChild("SeatWeld") == nil,
                "SetStateEnabled(Seated, false) must clear seat in the same frame")
        "#);
    }

    #[test]
    fn npc_seat_disabled_weld_and_paused_state_machine_refresh() {
        let mut game = seated_npc();
        // While EvaluateStateMachine = false, moving an anchored seat still refreshes
        // the seated NPC's physics target.
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            h1.EvaluateStateMachine = false
            seat.CFrame = seat.CFrame + Vector3.new(0, 0, 6)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local w = seat:FindFirstChild("SeatWeld")
            assert(seat.Occupant == h1 and w ~= nil, "paused state machine must keep existing hold")
            local expected = seat.CFrame * w.C0 * w.C1:Inverse()
            local dist = (workspace.Npc1.HumanoidRootPart.Position - expected.Position).Magnitude
            assert(dist < 0.02, string.format("paused state machine seat pose off by %.4f studs", dist))

            -- Disabling SeatWeld must release Npc1 and allow Npc2 to sit on the same frame.
            h1.EvaluateStateMachine = true
            game:GetService("RunService").Heartbeat:Once(function()
                w.Enabled = false
                seat:Sit(workspace.Npc2:FindFirstChildOfClass("Humanoid"))
            end)
        "#);
        step(&mut game, 2);
        run(&mut game, Side::Server, r#"
            local seat = workspace.NpcTestSeat
            local h1 = workspace.Npc1:FindFirstChildOfClass("Humanoid")
            local h2 = workspace.Npc2:FindFirstChildOfClass("Humanoid")
            assert(h1.SeatPart == nil and not h1.Sit, "disabled SeatWeld must release Npc1")
            assert(seat.Occupant == h2 and h2.SeatPart == seat,
                "disabled SeatWeld must not block Npc2 from sitting")
        "#);
    }
}
