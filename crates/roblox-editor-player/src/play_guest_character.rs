//! A classic guest steps its own character, as a Roblox client does: the
//! server hands it the character ([`Grant`]), the guest runs the controller
//! and the body with the code local Play's client half runs (`step_play`
//! with `PreviewClocks::side` = Client) and sends what came of it ([`Frame`]).
//! The host's copy is held still and follows those frames. What the guest
//! asks of the server goes in [`Request`]s, which the host checks. A server
//! script's own write (a CFrame, a velocity, MoveTo, ChangeState) goes back
//! in the next grant.
use super::*;
use roblox_editor_engine::runtime::PlayHumanoidEvent;
use roblox_editor_engine::runtime::ext::SoundCmd;
use roblox_editor_physics::physics::{hum_body::HumPush, live};
use roblox_editor_engine::runtime::domains::{players_chat::{self, Outgoing}, world::{self, drag::Hand}};
use serde::{Deserialize, Serialize};

use super::drag_input::{Cursor, DragStep};

/// Touch edges one frame may carry, and clicks, chat lines and button
/// presses one update may (estimate: far above what a hand or a body makes).
const MAX_TOUCHES: usize = 4096;
const MAX_LIMBS: usize = 512;
/// How far from its root part a player may say a limb is, in lengths of that
/// part's longest side (2 studs on a body of the usual size).
const LIMB_REACH: f32 = 10.0;
/// What a limb's told speed may have beyond what its places show, in studs a
/// second (estimate: the speed of a jump).
const LIMB_ROOM: f32 = 50.0;
/// The world's steps in a second: a blow in the last one of a frame shows in
/// the limb's place for no longer than that. Its spin may be a turn in each:
/// places do not show whole turns, and a hand that hits the ground at 700
/// studs a second spins at 1030 radians a second.
const LIMB_STEPS: f32 = 240.0;
const MAX_TEXT: usize = 4096;
/// How far a seat a guest asks for may be from its root, past the seat's own
/// size: a limb's reach and the way made during the round trip (estimate).
const SEAT_REACH: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) struct Motion {
    pose: Xform,
    linear: Vec3,
    angular: Vec3,
}

impl Motion {
    fn valid(&self) -> bool {
        let rot = self.pose.rot;
        self.linear.is_finite()
            && self.angular.is_finite()
            && self.pose.pos.is_finite()
            && rot.is_finite()
            && (rot.determinant() - 1.).abs() < 0.01
            && (rot.transpose() * rot).abs_diff_eq(Mat3::IDENTITY, 0.01)
    }

    fn read(physics: &Physics, model: Ref) -> Option<Self> {
        // (In the Physics and Ragdoll states the parts are bodies of their own:
        // the place is the root part's, and so is the velocity.)
        let (pose, root, angular) = physics.humanoid_root(model)?;
        Some(Self { pose, linear: physics.humanoid_com_velocity(model).unwrap_or(root), angular })
    }

    fn of_part(physics: &Physics, part: Ref) -> Option<Self> {
        let (pose, linear, angular) = physics.remote_root_state(part)?;
        Some(Self { pose, linear, angular })
    }

    /// No faster than the way from `was` shows, with room for a blow: the
    /// server's bodies meet it at that speed.
    fn held_to(mut self, was: Vec3) -> Self {
        self.linear = self.linear.clamp_length_max((self.pose.pos - was).length() * LIMB_STEPS + LIMB_ROOM);
        self.angular = self.angular.clamp_length_max(std::f32::consts::TAU * LIMB_STEPS);
        self
    }

    fn near(&self, other: &Self) -> bool {
        self.pose.pos.abs_diff_eq(other.pose.pos, 2e-4)
            && self.pose.rot.abs_diff_eq(other.pose.rot, 2e-4)
            && self.linear.abs_diff_eq(other.linear, 1e-3)
            && self.angular.abs_diff_eq(other.angular, 1e-3)
    }

    /// Puts the assembly of `part` there.
    fn put(&self, physics: &mut Physics, part: Ref) {
        physics.apply_remote_pose(part, &self.pose.orthonormalized());
        physics.set_velocity(part, self.linear);
        physics.set_spin(part, self.angular, false);
    }
}

/// What a server script asked of a character its player steps.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) enum Order {
    Walk(Vec3),
    State(String),
    StateEnabled(String, bool),
    Jump,
    /// The player owns the assemblies of the seat its character sits in
    /// (the first field) and steps them with it, from here. Again after a
    /// server script's write to one of them. No seat: the server does.
    Ride(Option<Ref>, Vec<(Ref, Motion)>),
}

/// What the server did to the speed of a character that a guest steps.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
enum Speed {
    /// A script wrote it: it replaces the guest's.
    Set(Vec3),
    /// Pushes: they join the speed the guest has when it hears of them, which
    /// the server does not know yet.
    Add(Vec3),
}

/// Who steps the player's character, and the server's own writes to it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) struct Grant {
    /// Rises with every server write; a frame says which it has seen.
    epoch: u32,
    /// The character the guest steps. None: the server does.
    model: Option<Ref>,
    pose: Option<Xform>,
    linear: Option<Speed>,
    angular: Option<Vec3>,
    /// Limbs that are bodies of their own (Physics, Ragdoll): what was asked
    /// of each, in the order of the calls, added up (`Turn::told`).
    limbs: Vec<(Ref, Turn)>,
    orders: Vec<Order>,
}

/// A server script's push of one limb.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
enum Turn {
    Velocity(Vec3),
    /// Added to the speed it has when the player hears of it.
    Push(Vec3),
    Spin(Vec3),
    /// Added to the spin it has.
    Twist(Vec3),
}

impl Turn {
    fn sets(self) -> bool {
        matches!(self, Turn::Velocity(_) | Turn::Spin(_))
    }

    fn spins(self) -> bool {
        matches!(self, Turn::Spin(_) | Turn::Twist(_))
    }

    /// Puts one more call of a server script to what `limbs` says already. A
    /// loop that pushes a limb a thousand times sends one push. Limbs can be
    /// one body: nothing moves past a speed that was set in between.
    fn told(limbs: &mut Vec<(Ref, Turn)>, part: Ref, turn: Turn) {
        if turn.sets() {
            limbs.retain(|(r, before)| *r != part || before.spins() != turn.spins());
        } else {
            let alike = limbs.iter_mut().rev().filter(|(_, before)| before.spins() == turn.spins());
            for (r, before) in alike {
                if *r == part {
                    let (Turn::Velocity(has) | Turn::Push(has) | Turn::Spin(has) | Turn::Twist(has)) = before;
                    let (Turn::Velocity(more) | Turn::Push(more) | Turn::Spin(more) | Turn::Twist(more)) = turn;
                    *has += more;
                    return;
                }
                if before.sets() {
                    break;
                }
            }
        }
        limbs.push((part, turn));
    }
}

/// One guest step of its character. Refs are the replica's.
#[derive(Serialize, Deserialize)]
pub(crate) struct Frame {
    epoch: u32,
    /// The guest's clock at its step before this one, and at this one.
    clock: [f64; 2],
    /// None while a seat carries it: the seat is where it is.
    motion: Option<Motion>,
    /// The assemblies of `Order::Ride`, in its order.
    ride: Vec<Motion>,
    /// Its limbs whose joints the server let go (`Rig::loose`): bodies of
    /// their own, on both sides.
    limbs: Vec<(Ref, Motion)>,
    state: State,
    floor: u32,
    events: Vec<PlayHumanoidEvent>,
    /// (its part, the other, began)
    touches: Vec<(Ref, Ref, bool)>,
    /// What it drives its body with against something the host steps (an NPC,
    /// a loose part that is not its own, another player): the host's copy
    /// pushes that there. Stays until a frame without it.
    push: Option<Box<HumPush>>,
}

#[cfg(test)]
impl Frame {
    /// Says that these parts are loose limbs, so far from the root part (or
    /// where they are) and so fast.
    pub(super) fn lie(&mut self, parts: &[(Ref, Option<f32>, f32)]) {
        let Some(motion) = self.motion else { return };
        for &(part, off, speed) in parts {
            let is = self.limbs.iter().find(|(r, _)| *r == part).map_or(motion.pose, |(_, m)| m.pose);
            self.limbs.retain(|(r, _)| *r != part);
            let pose = off.map_or(is, |off| Xform { pos: motion.pose.pos + Vec3::X * off, ..motion.pose });
            self.limbs.push((part, Motion { pose, linear: Vec3::X * speed, angular: Vec3::Y * speed }));
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) enum Request {
    Sit(Ref),
    /// It got up from this seat. The server may have put it on another since.
    Stand(Ref),
    /// Where its body was then, under which epoch.
    Died(u32, Option<Motion>),
    /// Its character reached a MoveTo's goal.
    Walked,
    /// The menu's Reset Character.
    Reset,
    MoveDirection(Vec3),
    Jump(bool),
    SitProperty(bool),
    /// A VehicleSeat's ThrottleFloat and SteerFloat.
    Drive(Ref, [f32; 2]),
    /// EquipTool / UnequipTools; true: by the tool's Parent.
    Equip(Option<Ref>, bool),
    /// A ClickDetector's event.
    Click(Ref, ClickEvent),
    Chat(String),
    /// TextChannel:SendAsync's message (its channel the replica's).
    TextChat(Outgoing),
    /// A GuiButton under its PlayerGui: MouseButton1Down with its position,
    /// MouseButton1Click without.
    Button(Ref, Option<[f64; 2]>),
    /// Its own Player:Kick.
    Kick(String),
    /// A DragDetector's drag, by this finger or by the cursor.
    Drag(Option<u32>, DragStep),
    /// Its own Play, Stop, Pause, Resume or seek of a server Sound.
    Sound(Ref, Transport),
    /// Player.Idled, with the seconds since its last input.
    Idled(f64),
}

/// A text chat message the server lets the guest hear, and who sent it.
#[derive(Serialize, Deserialize)]
pub(crate) struct Said {
    sender: i64,
    message: Outgoing,
}

/// What was done with a Sound (play_network_sounds.rs).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) enum Transport {
    /// The command, and the TimePosition the Sound had with it.
    Run(SoundCmd, f64),
    Seek(f64),
}

impl Transport {
    pub(crate) fn valid(self) -> bool {
        match self {
            Transport::Run(cmd, at) => cmd != SoundCmd::PlayLocal && at.is_finite(),
            Transport::Seek(at) => at.is_finite(),
        }
    }

    pub(super) fn playing(self) -> Option<bool> {
        match self {
            Transport::Run(cmd, _) => Some(matches!(cmd, SoundCmd::Play | SoundCmd::Resume)),
            Transport::Seek(_) => None,
        }
    }
}

impl Request {
    /// A property of its Humanoid the owner's server takes from it
    /// (`replicate_owner_props`). (GameplayPaused is the host's own work:
    /// it streams the replica.)
    pub(super) fn owner_prop(name: &str, value: &Variant) -> Option<Self> {
        match (name, value) {
            ("MoveDirection", Variant::Vector3(v)) => Some(Self::MoveDirection(Vec3::new(v.x, v.y, v.z))),
            ("Jump", Variant::Bool(on)) => Some(Self::Jump(*on)),
            ("Sit", Variant::Bool(on)) => Some(Self::SitProperty(*on)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) enum ClickEvent {
    Click,
    RightClick,
    HoverEnter,
    HoverLeave,
}

impl ClickEvent {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Click, "MouseClick"),
        (Self::RightClick, "RightMouseClick"),
        (Self::HoverEnter, "MouseHoverEnter"),
        (Self::HoverLeave, "MouseHoverLeave"),
    ];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(e, _)| *e)
    }

    fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }
}

fn valid_cursor(at: &Cursor) -> bool {
    let still = Motion { pose: at.view, linear: at.origin, angular: at.dir };
    still.valid()
}

// ------------------------------------------------------------------ host

/// The host's side of a character its player steps (`Character::remote`).
pub(crate) struct Remote {
    epoch: u32,
    /// The first epoch whose frames know where the server last put the body.
    /// A velocity write does not raise it: poses keep coming in under a
    /// script that writes one every frame.
    pose_epoch: u32,
    /// Frames before it belong to an earlier grant.
    first: u32,
    inbox: Vec<Frame>,
    /// The velocities the body was left with, to tell a server's write.
    left: Option<(Vec3, Vec3)>,
    /// A script wrote the body's speed since then.
    pub(super) speed_written: bool,
    states_off: HashSet<String>,
    write: Option<Grant>,
    ride: Option<Ride>,
    limbs: Vec<Limb>,
    /// Those that are bodies of their own in this world too, held as the ride is.
    held_limbs: Vec<Ref>,
    /// How often a limb's speed was held back (`Motion::held_to`).
    #[cfg(test)]
    pub(super) limbs_slowed: usize,
    /// And how many of its words were taken.
    #[cfg(test)]
    pub(super) limbs_told: usize,
    push: Option<Box<HumPush>>,
    /// What the body goes back to after the step it pushes in.
    put_back: Option<Motion>,
    stand: bool,
    /// The player's clock at the pose the body has (`Frame::clock`).
    clock: Option<[f64; 2]>,
    pub(crate) floor: u32,
    events: Vec<HumPhaseEvents>,
    touches: Vec<PlayTouch>,
}

/// Where the player has a limb of its character that is a body of its own.
struct Limb {
    /// The server's part.
    part: Ref,
    /// In the root part's frame: a script that puts the body elsewhere takes
    /// it along.
    at: Xform,
    linear: Vec3,
    angular: Vec3,
}

/// The assemblies a seated player steps with its character.
struct Ride {
    seat: Ref,
    /// Roots (server refs), and how this world's step was left with each.
    bodies: Vec<(Ref, Option<Motion>)>,
    /// What `bodies` was made from (`Physics::loose_revision`, the tree's).
    made: (u64, u64),
    /// The first epoch whose frames know where the server last put them.
    epoch: u32,
}

impl Remote {
    fn new(epoch: u32, model: Ref, motion: Option<Motion>, floor: u32) -> Self {
        Self {
            epoch,
            pose_epoch: epoch,
            first: epoch,
            inbox: Vec::new(),
            left: None,
            speed_written: false,
            states_off: HashSet::new(),
            write: Some(Grant {
                epoch,
                model: Some(model),
                pose: motion.map(|m| m.pose),
                linear: motion.map(|m| Speed::Set(m.linear)),
                angular: motion.map(|m| m.angular),
                limbs: Vec::new(),
                orders: Vec::new(),
            }),
            ride: None,
            limbs: Vec::new(),
            held_limbs: Vec::new(),
            #[cfg(test)]
            limbs_slowed: 0,
            #[cfg(test)]
            limbs_told: 0,
            push: None,
            put_back: None,
            stand: false,
            clock: None,
            floor,
            events: Vec::new(),
            touches: Vec::new(),
        }
    }

    /// The roots of the assemblies the player steps with its character.
    pub(super) fn ridden(&self) -> Vec<Ref> {
        self.ride.iter().flat_map(|r| &r.bodies).map(|(r, _)| *r).collect()
    }

    /// The server's write of this step, one epoch for all of it.
    fn write(&mut self, model: Ref) -> &mut Grant {
        if self.write.is_none() {
            self.epoch += 1;
        }
        let epoch = self.epoch;
        self.write.get_or_insert_with(|| Grant {
            epoch,
            model: Some(model),
            pose: None,
            linear: None,
            angular: None,
            limbs: Vec::new(),
            orders: Vec::new(),
        })
    }
}

impl PlaySession {
    /// What server scripts asked of single limbs goes to the player that
    /// steps them, and the rest is returned. Here the character is one body in
    /// every state, which one limb's push must not throw. (The root's own is
    /// told by its velocity: `remote_character_pre`.)
    pub(super) fn tell_limbs(&mut self, doc: &Document, mut asked: Vec<VelocityRequest>) -> Vec<VelocityRequest> {
        let slots = self.client_slots.iter_mut().flatten().filter_map(|slot| slot.character.as_mut().zip(Some(&slot.map)));
        for (ch, map) in self.character.as_mut().zip(Some(&self.map)).into_iter().chain(slots) {
            let (model, root) = (ch.model, ch.rig.root);
            let Some(remote) = ch.remote.as_mut() else { continue };
            // (In the other states only the limbs whose joints were let go.)
            let limp = matches!(ch.state, State::Ragdoll | State::Physics);
            if !limp && remote.limbs.is_empty() {
                continue;
            }
            let apart: HashSet<Ref> = remote.limbs.iter().filter(|_| !limp).map(|l| l.part).collect();
            let limb = |r: Ref| r != root && if limp { doc.is_ancestor(model, r) } else { apart.contains(&r) };
            let pushed = asked.extract_if(.., |q| limb(q.part)).map(|q| (q.part, q.push.map_or(Turn::Velocity(q.velocity), Turn::Push)));
            let turned = live::take_spins_of(doc.id, limb).into_iter().map(|(r, w, add)| (r, if add { Turn::Twist(w) } else { Turn::Spin(w) }));
            let mut told = pushed.chain(turned).filter_map(|(r, turn)| Some((*map.s2c.get(&r)?, turn))).peekable();
            if let Some(wire) = map.s2c.get(&model).filter(|_| told.peek().is_some()) {
                let limbs = &mut remote.write(*wire).limbs;
                told.for_each(|(r, turn)| Turn::told(limbs, r, turn));
            }
        }
        asked
    }
}

/// A peer's grants, across its characters.
#[derive(Default)]
pub(super) struct Host {
    epoch: u32,
    /// The model (server ref) last granted.
    granted: Option<Ref>,
    /// The other players' clocks last told to this one, by their character's root.
    told: rustc_hash::FxHashMap<Ref, f64>,
    pub(super) said: Vec<Said>,
}

impl Host {
    pub(super) fn receive(&mut self, s: &mut PlaySession, frame: Frame) -> Result<(), String> {
        if frame.touches.len() > MAX_TOUCHES || !frame.clock.iter().all(|t| t.is_finite()) || frame.push.as_ref().is_some_and(|p| !p.valid()) || !frame.motion.iter().chain(&frame.ride).chain(frame.limbs.iter().map(|(_, m)| m)).all(Motion::valid) || frame.limbs.len() > MAX_LIMBS {
            return Err("invalid character frame".into());
        }
        // (An earlier grant's, or a character gone since: nothing takes it.)
        if let Some(remote) = s.character.as_mut().and_then(|c| c.remote.as_mut()) {
            if frame.epoch >= remote.first {
                remote.inbox.push(frame);
            }
        }
        Ok(())
    }

    /// Hands the character over to its player once the replica has it, and
    /// takes it back when something else must step it.
    pub(super) fn assign(&mut self, game: &mut Game) {
        let Some(s) = game.play.as_mut() else { return };
        let eligible = s.join_pending.is_none()
            && s.physics.studio.is_some()
            && !s.map.gameplay_paused()
            && !s.character_server_owned(&game.doc)
            && s.character.as_ref().is_some_and(|c| {
                !c.dead && [c.model, c.humanoid, c.rig.root].iter().all(|r| s.map.s2c.contains_key(r))
            });
        let player = s.player;
        let Some(ch) = s.character.as_mut() else { return };
        if eligible == ch.remote.is_some() {
            return;
        }
        if eligible {
            self.epoch += 1;
            let motion = Motion::read(&s.physics, ch.model);
            let model = s.map.s2c[&ch.model];
            ch.remote = Some(Box::new(Remote::new(self.epoch, model, motion, ch.floor_material)));
            if let Some(peer) = s.client.as_mut().and_then(|c| c.world.as_mut()).and_then(|w| w.play_peer.as_mut()) {
                peer.direction = Vec3::ZERO;
            }
        } else if let Some(remote) = ch.remote.take() {
            self.epoch = remote.epoch;
            s.physics.release_remote(ch.rig.root, player);
            for r in remote.ridden().iter().chain(&remote.held_limbs) {
                s.physics.release_remote(*r, player);
            }
            s.game.states_off = remote.states_off;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// The clocks of the other players' characters that moved by a frame of
    /// theirs since the last publication (`Update::clocks`), and of their
    /// limbs that this one tells a place of: a limb that is an assembly of
    /// its own is as old as the body, however often its place is told.
    pub(super) fn clocks(&mut self, s: &PlaySession, changes: &[network::wire::Change]) -> Vec<(Ref, [f64; 2])> {
        let others = s.client_slots.iter().flatten().filter_map(|slot| slot.character.as_ref());
        let others: Vec<(Ref, &[Ref], [f64; 2])> = others
            .filter_map(|c| Some((*s.map.s2c.get(&c.rig.root)?, c.remote.as_ref()?)))
            .filter_map(|(root, remote)| Some((root, &remote.held_limbs[..], remote.clock?)))
            .collect();
        self.told.retain(|r, _| others.iter().any(|(id, ..)| id == r));
        let mut out: Vec<(Ref, [f64; 2])> = others
            .iter()
            .filter(|(r, _, [_, at])| self.told.insert(*r, *at) != Some(*at))
            .map(|(r, _, clock)| (*r, *clock))
            .collect();
        if others.iter().any(|(_, limbs, _)| !limbs.is_empty()) {
            let moved: HashSet<Ref> = changes
                .iter()
                .filter_map(|c| if let network::wire::Change::Moved(id, _) = c { Some(*id) } else { None })
                .collect();
            let limbs = others.iter().flat_map(|(_, limbs, clock)| limbs.iter().map(move |r| (r, *clock)));
            out.extend(limbs.filter_map(|(r, clock)| Some((*s.map.s2c.get(r).filter(|r| moved.contains(r))?, clock))));
        }
        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// This publication's grant. The guest knows its own character better
    /// than the replica does: its poses and floor are not sent back to it.
    pub(super) fn publish(&mut self, s: &mut PlaySession, changes: &mut Vec<network::wire::Change>) -> Option<Grant> {
        let owned = s.character.as_mut().and_then(|c| Some((c.model, c.humanoid, c.remote.as_mut()?)));
        let Some((model, humanoid, remote)) = owned else {
            self.granted.take()?;
            self.epoch += 1;
            return Some(Grant { epoch: self.epoch, model: None, pose: None, linear: None, angular: None, limbs: Vec::new(), orders: Vec::new() });
        };
        self.epoch = remote.epoch;
        let write = remote.write.take();
        if self.granted == Some(model) {
            let c2s = &s.map.c2s;
            let ride: HashSet<Ref> = remote.ride.iter().flat_map(|r| &r.bodies)
                .flat_map(|(r, _)| s.physics.loose_members(*r).unwrap_or_default().iter().copied())
                .collect();
            let limbs: HashSet<Ref> = remote.held_limbs.iter().copied().collect();
            let own = |id: &Ref| c2s.get(id).is_some_and(|r| s.physics.character_of(*r) == Some(model) || ride.contains(r) || limbs.contains(r));
            changes.retain(|c| match c {
                network::wire::Change::Moved(id, _) => !own(id),
                network::wire::Change::Set(id, key, _) if key == "CFrame" => !own(id),
                network::wire::Change::Set(id, key, _) if key == "FloorMaterial" => c2s.get(id) != Some(&humanoid),
                _ => true,
            });
        }
        self.granted = Some(model);
        write
    }

    /// Carries out what the guest asked for, with its slot in front.
    pub(super) fn serve(&mut self, game: &mut Game, request: Request) {
        let Some(s) = game.play.as_ref() else { return };
        if s.authority.server {
            return;
        }
        let server = |r: Ref| s.map.c2s.get(&r).copied().filter(|r| game.doc.exists(*r));
        let character = s.character.as_ref().filter(|c| !c.dead);
        let humanoid = character.map(|c| c.humanoid);
        let owned = character.is_some_and(|c| c.remote.is_some());
        let own_prop = |game: &mut Game, name: &str, v: Variant| {
            if let Some(h) = humanoid.filter(|_| owned) {
                game.with_side(Side::Server, |rt, _, _| {
                    rt.apply_prop_from_client(h, name, v);
                    rt.dispatch();
                });
            }
        };
        match request {
            Request::Sit(seat) => {
                let near = server(seat).filter(|r| usable(&game.doc, *r)).filter(|r| {
                    let at = roblox_editor_render::scene::xform_of(&game.doc, *r);
                    let size = roblox_editor_render::scene::vec3_of(game.doc.prop(*r, "Size")).unwrap_or(Vec3::ONE);
                    at.zip(character.and_then(|c| c.last_root))
                        .is_some_and(|(a, b)| a.pos.distance(b.pos) <= size.length() * 0.5 + SEAT_REACH)
                });
                if let Some(s) = game.play.as_mut().filter(|_| owned) {
                    s.game.sit_on = near.or(s.game.sit_on);
                }
            }
            Request::Stand(seat) => {
                let sits = server(seat).is_some_and(|r| character.is_some_and(|c| c.seat == Some(r)));
                if let Some(r) = game.play.as_mut().filter(|_| sits).and_then(|s| s.character.as_mut()?.remote.as_mut()) {
                    r.stand = true;
                }
            }
            Request::Died(epoch, at) => {
                // (It dies where its player saw it: below
                // FallenPartsDestroyHeight that decides what is left of it.)
                if let Some(m) = at.filter(|m| owned && m.valid()) {
                    game.put_remote_character(epoch, &m);
                    if let Some(h) = humanoid.filter(|_| game.play.as_ref().is_some_and(|s| {
                        let root = s.character.as_ref().and_then(|c| c.last_root);
                        root.is_some_and(|xf| xf.pos.y < s.physics.fallen_height)
                    })) {
                        game.character_fell(h);
                        return;
                    }
                }
                own_prop(game, "Health", Variant::Float32(0.0));
            }
            Request::Reset => {
                if let Some(h) = humanoid {
                    game.with_side(Side::Server, |rt, _, _| rt.set(h, "Health", Value::Number(0.0)));
                }
            }
            Request::Walked => {
                if let Some(h) = humanoid.filter(|_| owned) {
                    game.with_side(Side::Server, |rt, _, _| rt.fire(h, "MoveToFinished", vec![Value::Boolean(true)]));
                }
            }
            Request::MoveDirection(v) if v.is_finite() => {
                let v = v.clamp_length_max(1.0);
                own_prop(game, "MoveDirection", Variant::Vector3(rbx_dom_weak::types::Vector3::new(v.x, v.y, v.z)));
            }
            Request::MoveDirection(_) => {}
            Request::Jump(on) => own_prop(game, "Jump", Variant::Bool(on)),
            Request::SitProperty(on) => own_prop(game, "Sit", Variant::Bool(on)),
            Request::Drive(seat, floats) => {
                let sits = server(seat).filter(|r| character.is_some_and(|c| c.seat == Some(*r)));
                if let Some(seat) = sits.filter(|_| floats.iter().all(|f| f.is_finite())) {
                    game.apply_vehicle_seat(seat, floats.map(|f| f.clamp(-1.0, 1.0)));
                }
            }
            Request::Equip(tool, by_parent) => {
                let tool = match tool {
                    Some(t) => match server(t) {
                        Some(t) => Some(t),
                        None => return,
                    },
                    None => None,
                };
                if let Some(s) = game.play.as_mut().filter(|_| humanoid.is_some()) {
                    let idx = s.active_client;
                    s.server_equips.push((idx, tool, by_parent));
                }
            }
            Request::Click(detector, event) => {
                let reached = server(detector).filter(|r| {
                    game.doc.class_of(*r).is_some_and(|c| c == "ClickDetector")
                        && (event == ClickEvent::HoverLeave || game.detector_in_reach(*r))
                });
                if let Some(d) = reached {
                    let player = s.player;
                    game.with_side(Side::Server, |rt, _, _| {
                        rt.fire(d, event.name(), vec![rt.inst(player)]);
                        rt.dispatch();
                    });
                }
            }
            Request::Chat(text) if text.len() <= MAX_TEXT => {
                let player = s.player;
                game.with_side(Side::Server, |rt, _, _| {
                    if let Ok(text) = rt.lua.create_string(&text) {
                        rt.fire(player, "Chatted", vec![Value::String(text), Value::Nil]);
                        rt.dispatch();
                    }
                });
            }
            Request::Chat(_) => {}
            Request::TextChat(mut message) => {
                let text = [&message.kind, &message.text, &message.raw_text, &message.metadata, &message.id];
                let channel = message.channel.map(server);
                if channel == Some(None) || text.iter().any(|t| t.len() > MAX_TEXT) {
                    return;
                }
                let player = s.player;
                let sender = match game.doc.prop(player, "UserId") {
                    Some(Variant::Int64(u)) => u,
                    _ => 0,
                };
                let heard = game.with_side(Side::Server, |rt, _, _| {
                    let ids = players_chat::server_receive(&rt.lua, player, channel.flatten(), &mut message);
                    rt.dispatch();
                    ids
                });
                if heard.is_some_and(|ids| ids.contains(&sender)) {
                    self.said.push(Said { sender, message });
                }
            }
            Request::Button(button, at) => {
                let (name, args) = match at {
                    Some(at) => ("MouseButton1Down", at.map(GuiArg::Num).to_vec()),
                    None => ("MouseButton1Click", Vec::new()),
                };
                game.fire_server_gui_buttons(vec![GuiEvent::Fire(button, name, args)]);
            }
            Request::Kick(msg) if msg.len() <= MAX_TEXT => {
                let player = s.map.s2c.get(&s.player).copied();
                if let Some(w) = game.play.as_mut().and_then(|s| s.client.as_mut()?.world.as_mut()) {
                    w.kicks.push((player, msg));
                }
            }
            Request::Kick(_) => {}
            Request::Drag(finger, step) => {
                let hand = Hand { player: s.player, finger };
                let step = match step {
                    DragStep::Start { part, hit, normal, at } => {
                        let Some(part) = server(part).filter(|r| hit.is_finite() && normal.is_finite() && valid_cursor(&at) && game.guest_may_drag(*r, hit)) else {
                            return;
                        };
                        DragStep::Start { part, hit, normal, at }
                    }
                    DragStep::Move(at) if !valid_cursor(&at) => return,
                    step => step,
                };
                game.server_drag(hand, step);
            }
            // (As local Play's `game_requests`: the server's Sound and the
            // other clients' follow where the place lets a client's.)
            Request::Sound(sound, order) if order.valid() && !game.client_sounds_stay() => {
                if let Some(sound) = server(sound).filter(|r| game.doc.class_of(*r).is_some_and(|c| c == "Sound")) {
                    game.guest_sound(sound, order);
                }
            }
            Request::Sound(..) => {}
            Request::Idled(seconds) if seconds.is_finite() && seconds >= 0.0 => {
                let player = s.player;
                game.with_side(Side::Server, |rt, _, _| {
                    rt.fire(player, "Idled", vec![Value::Number(seconds)]);
                    rt.dispatch();
                });
            }
            Request::Idled(_) => {}
        }
    }
}

impl Game {
    /// `hum_pre` for a character its player steps: the server scripts'
    /// writes go into the next grant, then the player's newest frame is
    /// where the body is. The body is held still in this world's step, so
    /// nothing is left for after it, but for a seated one: its seat's
    /// assembly carries it, and `hum_post` reads where to.
    pub(super) fn remote_character_pre(&mut self, dt: f32) -> Option<hum_glue::HumFrameOut> {
        let ch = self.play.as_ref()?.character.as_ref()?;
        let (humanoid, model, root) = (ch.humanoid, ch.model, ch.rig.root);
        if [model, root, humanoid].iter().any(|r| !self.doc.exists(*r)) {
            return None;
        }
        self.ensure_hum_body(model, root);
        // (A script's damage, or the guest's own death: `Request::Died`.)
        if self.humanoid_f32(humanoid, "Health", 100.0) <= 0.0 {
            let s = self.play.as_mut()?;
            let idx = s.active_client;
            let ch = s.character.as_mut()?;
            let was = std::mem::replace(&mut ch.state, State::Dead);
            ch.dynamic.hum.state = State::Dead;
            ch.remote.as_mut()?.events.push(HumPhaseEvents {
                client_idx: idx,
                state_changes: vec![(was, State::Dead)],
                seat_change: None,
                move_event: None,
                running_speed: None,
                humanoid_server: Some(humanoid),
                seat_server: None,
                told: (0, false),
            });
            self.hum_state_collide(model, State::Dead);
            self.kill_character();
            return None;
        }
        let stand = {
            let s = self.play.as_mut()?;
            let player = s.player;
            let wire = *s.map.s2c.get(&model)?;
            let put = Self::hum_written_root(&self.doc, s);
            let ch = s.character.as_mut()?;
            let remote = ch.remote.as_mut()?;
            if let Some(xf) = put {
                s.physics.teleport_humanoid(model, &xf);
                ch.last_root = Some(xf);
                remote.write(wire).pose = Some(xf);
                remote.pose_epoch = remote.epoch;
            }
            // (a hold ends with its body: a rebuilt one's velocity is no
            // script's write)
            let now = Motion::read(&s.physics, model);
            let written = std::mem::take(&mut remote.speed_written);
            if let Some((now, (v, w))) = now.zip(remote.left).filter(|_| s.physics.remote_held(root, player)) {
                if !now.linear.abs_diff_eq(v, 1e-3) {
                    let grant = remote.write(wire);
                    grant.linear = Some(match grant.linear {
                        None if !written => Speed::Add(now.linear - v),
                        Some(Speed::Add(before)) if !written => Speed::Add(before + now.linear - v),
                        _ => Speed::Set(now.linear),
                    });
                }
                if !now.angular.abs_diff_eq(w, 1e-3) {
                    remote.write(wire).angular = Some(now.angular);
                }
            }
            let mut orders: Vec<Order> = Vec::new();
            orders.extend(s.game.move_target.take().map(Order::Walk));
            orders.extend(s.game.forced_state.take().map(Order::State));
            if std::mem::take(&mut s.game.jump) {
                orders.push(Order::Jump);
            }
            let changed = s.game.states_off.symmetric_difference(&remote.states_off);
            orders.extend(changed.map(|n| Order::StateEnabled(n.clone(), !s.game.states_off.contains(n))));
            if !orders.is_empty() {
                remote.states_off.clone_from(&s.game.states_off);
                remote.write(wire).orders.extend(orders);
            }
            std::mem::take(&mut remote.stand)
        };
        let seat_change = self.update_seat(humanoid, stand, dt);
        let ride_changed = self.remote_ride();
        let hold = self.play.as_ref()?.character.as_ref()?.seat.and_then(|_| self.character_hold());
        let state = {
            let s = self.play.as_mut()?;
            let (player, idx) = (s.player, s.active_client);
            let ch = s.character.as_mut()?;
            let seated = ch.seat.is_some();
            let remote = ch.remote.as_mut()?;
            let mut motion = None;
            let mut ridden = None;
            let mut limbs = None;
            let was = ch.state;
            let mut clock: Option<[f64; 2]> = None;
            for frame in std::mem::take(&mut remote.inbox) {
                clock = Some([clock.map_or(frame.clock[0], |c| c[0]), frame.clock[1]]);
                ch.state = frame.state;
                remote.floor = frame.floor;
                remote.push = frame.push.map(|mut p| {
                    p.floor_part = p.floor_part.and_then(|r| s.map.c2s.get(&r).copied());
                    p
                });
                if remote.ride.as_ref().is_some_and(|r| frame.epoch >= r.epoch && frame.ride.len() == r.bodies.len()) {
                    ridden = Some(frame.ride);
                }
                if frame.epoch >= remote.pose_epoch {
                    limbs = Some((frame.motion.map(|m| m.pose), frame.limbs));
                    motion = frame.motion.map(|m| (frame.epoch, m)).or(motion);
                }
                let mapped = |r: Ref| s.map.c2s.get(&r).copied().filter(|r| self.doc.exists(*r));
                remote.events.extend(frame.events.into_iter().map(|e| HumPhaseEvents {
                    client_idx: idx,
                    state_changes: e.changes,
                    seat_change: None,
                    move_event: e.movement.map(|(state, speed)| (state.enum_name(), speed)),
                    running_speed: e.running,
                    humanoid_server: Some(humanoid),
                    seat_server: None,
                    told: (0, false),
                }));
                let can = |r: &Ref| !matches!(self.doc.prop(*r, "CanTouch"), Some(Variant::Bool(false)));
                remote.touches.extend(frame.touches.into_iter().filter_map(|(a, b, began)| {
                    let a = mapped(a).filter(|r| s.physics.hums.of_part.get(r) == Some(&model))?;
                    let b = mapped(b)?;
                    (can(&a) && can(&b)).then_some(PlayTouch { a, b, began, character: true })
                }));
            }
            remote.clock = clock.or(remote.clock);
            s.state_log.extend(remote.events.iter().flat_map(|e| &e.state_changes).map(|(_, n)| n.enum_name().to_string()));
            ch.dynamic.hum.state = ch.state;
            if let Some(ride) = remote.ride.as_mut() {
                for (i, (r, left)) in ride.bodies.iter_mut().enumerate() {
                    if let Some(m) = ridden.as_ref().and_then(|r| r.get(i)) {
                        m.put(&mut s.physics, *r);
                    }
                    s.physics.hold_remote(*r, player);
                    *left = Motion::of_part(&s.physics, *r);
                }
            }
            s.physics.anchor_humanoid(model, None);
            s.physics.set_humanoid_ctl(model, None);
            s.physics.seat_humanoid(model, hold);
            if remote.ride.is_some() || ride_changed {
                s.physics.follow_seat(model);
            }
            if seated {
                s.physics.release_remote(root, player);
                remote.left = None;
            } else {
                if let Some((epoch, m)) = motion {
                    s.physics.teleport_humanoid(model, &m.pose.orthonormalized());
                    // (a velocity the guest has not heard of yet stays)
                    if epoch == remote.epoch {
                        s.physics.set_humanoid_velocity(model, Some(m.linear), Some(m.angular));
                    }
                }
                s.physics.hold_remote(root, player);
                remote.left = Motion::read(&s.physics, model).map(|m| (m.linear, m.angular));
            }
            if let Some(root) = s.physics.humanoid_root(model).map(|(at, ..)| at) {
                if let Some((from, limbs)) = limbs {
                    let from = from.map_or(root, |at| at.orthonormalized());
                    remote.limbs = limbs
                        .into_iter()
                        .filter_map(|(id, m)| {
                            let part = *s.map.c2s.get(&id)?;
                            let at = from.to_local(&m.pose.orthonormalized());
                            // (Held, it still is where the last word had it.)
                            let held = m.held_to(s.physics.remote_root_state(part)?.0.pos);
                            #[cfg(test)]
                            {
                                remote.limbs_slowed += usize::from(held != m);
                                remote.limbs_told += 1;
                            }
                            Some(Limb { part, at, linear: held.linear, angular: held.angular })
                        })
                        .collect();
                }
                // Its word counts for limbs whose joints were let go here, as
                // far off as limbs get: this world steps any other itself.
                // (A joint that the player's own script let go is firm here:
                // "Changes a client makes don't replicate to the server, with
                // a few exceptions", create.roblox.com/docs/onboarding/developers,
                // read 2026-12-25; the exceptions it names are the physics of
                // parts the client owns and the input action system.)
                let reach = LIMB_REACH * ch.shape.root_size.max_element();
                let may = |l: &Limb| ch.rig.loose.contains(&l.part) && s.physics.character_of(l.part).is_none() && l.at.pos.length() <= reach;
                remote.limbs.retain(may);
                let held = std::mem::take(&mut remote.held_limbs);
                for l in &remote.limbs {
                    let pose = Xform { pos: root.apply(l.at.pos), rot: root.rot * l.at.rot };
                    Motion { pose, linear: l.linear, angular: l.angular }.put(&mut s.physics, l.part);
                    if s.physics.hold_remote(l.part, player) {
                        remote.held_limbs.push(l.part);
                    }
                }
                for r in held.into_iter().filter(|r| !remote.held_limbs.contains(r)) {
                    s.physics.release_remote(r, player);
                }
            }
            if let Some(change) = &seat_change {
                remote.events.push(HumPhaseEvents {
                    client_idx: idx,
                    state_changes: Vec::new(),
                    seat_change: Some(SeatChange { active: change.active, seat: change.seat }),
                    move_event: None,
                    running_speed: None,
                    humanoid_server: Some(humanoid),
                    seat_server: change.seat,
                    told: (0, false),
                });
            }
            (ch.state != was).then_some((ch.state, seated))
        };
        if let Some((state, _)) = state {
            self.hum_state_collide(model, state);
        }
        self.hum_sync_collide(model);
        self.show_held_limbs();
        let mut out = hum_glue::HumFrameOut { humanoid, ..Default::default() };
        if self.play.as_ref()?.character.as_ref()?.seat.is_some() {
            return Some(out);
        }
        self.hum_pose();
        self.hum_post(&mut out);
        self.push_remote_character(dt);
        None
    }

    /// The limbs held where their player has them are shown in the same step
    /// as the body (`hum_post`): the world would tell of them a step later.
    fn show_held_limbs(&mut self) {
        let Some(s) = self.play.as_mut() else { return };
        let Some(remote) = s.character.as_ref().and_then(|c| c.remote.as_ref()) else { return };
        let place = |r: &Ref| Some((*r, s.physics.remote_root_state(*r)?.0));
        let pose: Vec<(Ref, Xform)> = remote.held_limbs.iter().filter_map(place).collect();
        for limb in &pose {
            s.write_pose_to_all_clients(std::slice::from_ref(limb), limb.0);
        }
        rig::write_pose(&mut self.doc, &pose, None);
    }

    /// A guest's character that meets something this world steps pushes it
    /// here: for the step it moves as it is driven, as the two halves of the
    /// one-process loop meet (`Physics::preview_partition`).
    /// `put_back_remote_characters` after it.
    fn push_remote_character(&mut self, dt: f32) {
        let Some(s) = self.play.as_mut() else { return };
        let Some(ch) = s.character.as_mut() else { return };
        let Some(remote) = ch.remote.as_mut() else { return };
        if let (Some(push), Some(at)) = (&remote.push, Motion::read(&s.physics, ch.model)) {
            s.physics.push_humanoid(ch.model, push, dt);
            remote.put_back = Some(at);
        }
    }

    pub(super) fn put_back_remote_characters(&mut self) {
        let Some(s) = self.play.as_mut() else { return };
        let others = s.client_slots.iter_mut().flatten().filter_map(|slot| slot.character.as_mut());
        for ch in s.character.iter_mut().chain(others) {
            if let Some(at) = ch.remote.as_mut().and_then(|r| r.put_back.take()) {
                s.physics.put_back_humanoid(ch.model, &at.pose, at.linear, at.angular);
            }
        }
    }

    fn put_remote_character(&mut self, epoch: u32, at: &Motion) {
        let Some(s) = self.play.as_mut() else { return };
        let Some(ch) = s.character.as_mut() else { return };
        if ch.seat.is_some() || ch.remote.as_ref().is_none_or(|r| epoch < r.pose_epoch) {
            return;
        }
        let xf = at.pose.orthonormalized();
        s.physics.teleport_humanoid(ch.model, &xf);
        s.physics.set_humanoid_velocity(ch.model, Some(at.linear), Some(at.angular));
        ch.last_root = Some(xf);
        let pose = ch.rig.solve(xf, &ch.dynamic.transforms);
        rig::write_pose(&mut self.doc, &pose, None);
    }

    /// The assemblies of the seat a player sits in are its to step while it
    /// owns them (a driver's car, `NetworkOwners`), as in local Play's client
    /// half; a server script's write to one goes out with a new order. Whether
    /// this step began, moved or ended the ride: the driver's body here is then
    /// still where the last frame left it, and this world may step the seat.
    fn remote_ride(&mut self) -> bool {
        let Some(s) = self.play.as_mut() else { return false };
        let player = s.player;
        let owners = s.server.as_ref().and_then(|x| x.world.as_ref()).map(|w| &w.network_owners);
        let Some(ch) = s.character.as_mut() else { return false };
        let Some(remote) = ch.remote.as_mut() else { return false };
        let Some(&model) = s.map.s2c.get(&ch.model) else { return false };
        let seat = ch.seat.filter(|seat| {
            let root = roblox_editor_engine::runtime::domains::world::part::with_graph(&self.doc, |g| g.ownership_root(&self.doc, *seat));
            player.is_some() && owners.is_some_and(|o| o.owner(root) == player)
        });
        let made = (s.physics.loose_revision().0, self.doc.structure_revision);
        let kept = remote.ride.take();
        let mut bodies: Vec<Ref> = match (&kept, seat) {
            (Some(k), Some(seat)) if k.seat == seat && k.made == made => k.bodies.iter().map(|(r, _)| *r).collect(),
            (_, Some(seat)) => s.physics.unit_roots(&self.doc, seat),
            (_, None) => Vec::new(),
        };
        // (A part the replica lacks cannot be stepped there.)
        if bodies.iter().any(|r| !s.map.s2c.contains_key(r) || Motion::of_part(&s.physics, *r).is_none()) {
            bodies.clear();
        }
        for (r, _) in kept.iter().flat_map(|k| &k.bodies).filter(|(r, _)| !bodies.contains(r)) {
            s.physics.release_remote(*r, player);
        }
        let Some(seat) = seat.filter(|_| !bodies.is_empty()) else {
            if kept.is_some() {
                remote.write(model).orders.push(Order::Ride(None, Vec::new()));
            }
            return kept.is_some();
        };
        let now: Vec<(Ref, Option<Motion>)> = bodies.into_iter().map(|r| (r, Motion::of_part(&s.physics, r))).collect();
        let same = kept.as_ref().filter(|k| {
            k.seat == seat && k.bodies.len() == now.len()
                && k.bodies.iter().zip(&now).all(|((a, left), (b, at))| {
                    a == b && s.physics.remote_held(*a, player) && left.zip(*at).is_some_and(|(left, at)| left.near(&at))
                })
        });
        let changed = same.is_none();
        let epoch = match same {
            Some(k) => k.epoch,
            None => {
                let wire = |r: &Ref| s.map.s2c.get(r).copied();
                let list = now.iter().filter_map(|(r, m)| Some((wire(r)?, (*m)?))).collect();
                let grant = remote.write(model);
                grant.orders.push(Order::Ride(wire(&seat), list));
                grant.epoch
            }
        };
        remote.ride = Some(Ride { seat, bodies: now, made, epoch });
        changed
    }

    /// The guests' touches and Humanoid events of this step, for the server
    /// and the other clients. A guest's own body finds its contacts, so the
    /// pairs this world's solver found for it are dropped.
    pub(super) fn take_remote_phase(&mut self, phase: &mut ServerPhase) {
        let Some(s) = self.play.as_mut() else { return };
        let active = s.character.iter_mut();
        for ch in active.chain(s.client_slots.iter_mut().flatten().filter_map(|slot| slot.character.as_mut())) {
            let Some(remote) = ch.remote.as_mut() else { continue };
            let model = ch.model;
            let of_part = &s.physics.hums.of_part;
            phase.part_touches.retain(|t| t.character || [t.a, t.b].iter().all(|r| of_part.get(r) != Some(&model)));
            phase.part_touches.append(&mut remote.touches);
            phase.hum_events.append(&mut remote.events);
        }
    }
}

// ----------------------------------------------------------------- guest

/// The guest's side (`PlaySession::guest`). Refs are the mirror's, which
/// are the wire's.
#[derive(Default)]
pub(crate) struct Guest {
    epoch: u32,
    model: Option<Ref>,
    /// Died here: the server hears of it before it grants anything else.
    dead: Option<Ref>,
    /// A seat it stood up from whose SeatWeld the host has yet to remove.
    left_seat: Option<Ref>,
    driven: Option<(Ref, [f32; 2])>,
    /// The assemblies it steps with its character (`Order::Ride`), and their seat.
    ride: Vec<Ref>,
    ride_seat: Option<Ref>,
    /// Where the server's order had them, until the step takes it up.
    unplaced: Vec<(Ref, Motion)>,
    writes: Vec<Grant>,
    pub(crate) requests: Vec<Request>,
    /// What the host sent for this frame (`simulation::Guest`).
    pub(super) arrived: Option<ServerPhase>,
    sent: Option<(u32, Option<Motion>, Vec<Motion>, Vec<(Ref, Motion)>, State, u32)>,
    /// The last frame had a push.
    pushed: bool,
    /// This client's clock at its last step.
    clock: f64,
}

impl PlaySession {
    /// What a guest steps beside its character's one body: what it drives, and
    /// the limbs whose joints were let go. The server's word of those is as
    /// old as the line is long, and the body is here.
    pub(super) fn own_beside_character(&mut self, doc: &Document) {
        let Some(g) = self.guest.as_ref() else { return };
        let limbs = self.character.as_ref().filter(|c| !c.dead && !self.physics.is_humanoid_articulated(c.model));
        let limbs = limbs.into_iter().flat_map(|c| &c.rig.loose).copied();
        self.physics.own_in_place(doc, g.ride_seat, limbs);
    }

    /// `Frame::limbs`.
    fn guest_limbs(&self, ch: &Character) -> Vec<(Ref, Motion)> {
        let parts = ch.rig.loose.iter().take(MAX_LIMBS);
        parts.filter_map(|r| Some((*r, Motion::of_part(&self.physics, *r)?))).collect()
    }

    /// Puts the assemblies a guest steps, and it on its seat, where the
    /// server's order had them. After the step's sync: the parts may have come
    /// with the same publication, and a pose from before the order would go
    /// over it. The documents hear it too, since the seat's weld and the next
    /// step read them.
    pub(super) fn place_guest_ride(&mut self, doc: &mut Document) {
        let Some(g) = self.guest.as_mut().filter(|g| !g.unplaced.is_empty()) else { return };
        let physics = &mut self.physics;
        let mut placed: Vec<(Ref, Vec<(Ref, Xform)>)> = Vec::new();
        g.unplaced.retain(|(root, at)| {
            if Motion::of_part(physics, *root).is_none() {
                return true;
            }
            at.put(physics, *root);
            let members = physics.loose_members(*root).unwrap_or_default();
            placed.push((*root, members.iter().filter_map(|r| Some((*r, Motion::of_part(physics, *r)?.pose))).collect()));
            false
        });
        if let Some(ch) = &self.character {
            self.physics.follow_seat(ch.model);
        }
        for (root, pose) in placed {
            rig::write_pose(doc, &pose, None);
            self.write_pose_to_all_clients(&pose, root);
        }
    }
}

impl Guest {
    pub(super) fn receive(&mut self, grant: Grant) {
        self.writes.push(grant);
    }

    /// Takes the character the host granted, or lets it go, and puts the
    /// server's writes on it. Before the frame's render step.
    pub(super) fn prepare(game: &mut Game) -> Result<(), String> {
        let Some(g) = game.play.as_mut().and_then(|s| s.guest.as_mut()) else { return Ok(()) };
        let writes = std::mem::take(&mut g.writes);
        let mut later = Vec::new();
        for write in writes {
            let Some(g) = game.play.as_mut().and_then(|s| s.guest.as_mut()) else { return Ok(()) };
            if !later.is_empty() || write.model.is_some() && write.model == g.dead {
                if !later.is_empty() {
                    later.push(write);
                }
                continue;
            }
            if write.model != g.model {
                g.model = write.model;
                g.sent = None;
                game.release_guest_character();
            }
            let Some(s) = game.play.as_mut() else { return Ok(()) };
            if let Some(model) = write.model {
                if s.physics.studio.is_none() {
                    return Err("the host runs another physics solver".into());
                }
                if s.character.is_none() && !game.adopt_guest_character(model) {
                    // (its parts are still on the way)
                    if let Some(g) = game.play.as_mut().and_then(|s| s.guest.as_mut()) {
                        g.model = None;
                    }
                    later.push(write);
                    continue;
                }
            }
            game.apply_grant(write);
        }
        if let Some(g) = game.play.as_mut().and_then(|s| s.guest.as_mut()) {
            g.writes = later;
            if g.left_seat.is_some_and(|seat| game.doc.find_named(seat, "SeatWeld").is_none()) {
                g.left_seat = None;
            }
        }
        game.follow_guest_tool();
        Ok(())
    }

    /// The host's part of the frame beside the character stepped here.
    pub(super) fn merge(&mut self, phase: &mut ServerPhase, own: Option<(Ref, &Physics)>, ride: &rustc_hash::FxHashSet<Ref>) {
        let Some(host) = self.arrived.as_mut() else { return };
        let mine = |r: &Ref| ride.contains(r) || own.is_some_and(|(_, physics)| physics.character_of(*r).is_some());
        let humanoid = own.map(|(h, _)| h);
        phase.velocities.retain(|r, _| mine(r));
        phase.velocities.extend(host.velocities.iter().filter(|(r, _)| !mine(r)).map(|(r, v)| (*r, *v)));
        phase.state_names.extend(host.state_names.iter().filter(|(h, _)| Some(**h) != humanoid).map(|(h, n)| (*h, *n)));
        phase.npc_events.append(&mut host.npc_events);
        phase.hum_events.extend(host.hum_events.drain(..).filter(|e| humanoid.is_none() || e.humanoid_server != humanoid));
        phase.part_touches.extend(host.part_touches.drain(..).filter(|t| !(t.character && mine(&t.a))));
    }

    /// This step of the character, for the host. None: it knows already.
    pub(super) fn frame(s: &mut PlaySession, mirror: &Document) -> Option<Frame> {
        let touches = std::mem::take(&mut s.preview.to_server);
        let events = std::mem::take(&mut s.preview.client_humanoids);
        let limbs = s.character.as_ref().map(|ch| s.guest_limbs(ch)).unwrap_or_default();
        let guest = s.guest.as_mut()?;
        let clock = [std::mem::replace(&mut guest.clock, s.time), s.time];
        guest.model?;
        let ch = s.character.as_ref()?;
        let motion = Motion::read(&s.physics, ch.model).filter(|_| ch.seat.is_none());
        // (One that is not yet where the server put it is still the server's.)
        let placed = guest.ride.iter().filter(|_| guest.unplaced.is_empty());
        let ride: Vec<Motion> = placed.map_while(|r| Motion::of_part(&s.physics, *r)).collect();
        let now = (guest.epoch, motion, ride.clone(), limbs.clone(), ch.state, ch.floor_material);
        let events: Vec<PlayHumanoidEvent> = events
            .into_iter()
            .filter(|e| !e.state_changes.is_empty() || e.move_event.is_some() || e.running_speed.is_some())
            .map(|e| PlayHumanoidEvent {
                humanoid: ch.humanoid,
                changes: e.state_changes,
                seat: None,
                movement: e.move_event.and_then(|(name, speed)| Some((State::from_name(name)?, speed))),
                running: e.running_speed,
            })
            .collect();
        let touches: Vec<(Ref, Ref, bool)> = touches
            .into_iter()
            .filter(|t| mirror.exists(t.a) && mirror.exists(t.b))
            .map(|t| (t.a, t.b, t.began))
            .take(MAX_TOUCHES)
            .collect();
        let met = s.physics.humanoid_touching(ch.model);
        let loose = |r: Ref| {
            !matches!(mirror.prop(r, "Anchored"), Some(Variant::Bool(true)))
                && mirror.exists(r)
                && s.physics.hums.of_part.get(&r) != Some(&ch.model)
                && !s.physics.link_owns(r)
                && !s.physics.owned().contains(&r)
        };
        let push = s.physics.humanoid_push(ch.model, met.iter().any(|(_, r)| loose(*r)), loose).map(Box::new);
        let pushed = std::mem::replace(&mut guest.pushed, push.is_some());
        if guest.sent.as_ref() == Some(&now) && events.is_empty() && touches.is_empty() && !pushed && push.is_none() {
            return None;
        }
        guest.sent = Some(now);
        Some(Frame { epoch: guest.epoch, clock, motion, ride, limbs, state: ch.state, floor: ch.floor_material, events, touches, push })
    }

    pub(super) fn owns(&self) -> bool {
        self.model.is_some()
    }

    /// The driver's floats, when they changed.
    pub(super) fn drive(&mut self, seat: Ref, floats: [f32; 2]) {
        if self.driven.replace((seat, floats)) != Some((seat, floats)) {
            self.requests.push(Request::Drive(seat, floats));
        }
    }
}

impl PlaySession {
    /// Asks the host, on a guest. False: this process has the server.
    pub(super) fn ask_host(&mut self, request: Request) -> bool {
        match self.guest.as_mut() {
            Some(g) => {
                g.requests.push(request);
                true
            }
            None => false,
        }
    }
}

impl Game {
    /// The front client's own copy and the mirror take a value at once that
    /// the host will send back (a guest is ahead of its server).
    fn set_own(&mut self, r: Ref, name: &str, value: Variant) {
        if let Some(i) = self.doc.dom.get_by_ref_mut(r) {
            i.properties.insert(ustr(name), value.clone());
        }
        self.doc.mark_prop(r, ustr(name));
        self.with_side(Side::Client, |rt, _, map| {
            let value = match value {
                Variant::Ref(r) if r.is_some() => Variant::Ref(map.s2c.get(&r).copied().unwrap_or(Ref::none())),
                v => v,
            };
            if let Some(&c) = map.s2c.get(&r) {
                rt.apply_prop(c, name, value);
            }
        });
    }

    /// The client's copy follows the assemblies stepped with the character:
    /// what it drives, and its loose limbs, which the rig's pose leaves out
    /// (a limp body's are not `owned`, but the character's).
    pub(super) fn show_guest_ride(&mut self, moved: &[(Ref, Xform)]) {
        let Some(s) = self.play.as_ref() else { return };
        let (owned, loose) = (s.physics.owned(), s.character.as_ref().map(|c| &c.rig.loose));
        let own = |r: &Ref| owned.contains(r) || loose.is_some_and(|l| l.contains(r));
        let ops: Vec<RepOp> = moved.iter().filter(|(r, _)| own(r)).map(|(r, _)| RepOp::Moved(*r)).collect();
        if ops.is_empty() {
            return;
        }
        self.with_side(Side::Client, |rt, mirror, map| {
            if let Some(mirror) = mirror {
                replicate::apply_budgeted(mirror, rt, map, ops);
            }
        });
    }

    fn is_guest(&self) -> bool {
        self.play.as_ref().is_some_and(|s| s.guest.is_some())
    }

    /// The guest's character sits: its SeatWeld arrived.
    pub(super) fn guest_sits(&mut self, humanoid: Ref, seat: Ref) {
        if self.is_guest() {
            self.set_own(humanoid, "SeatPart", Variant::Ref(seat));
            self.set_own(humanoid, "Sit", Variant::Bool(true));
        }
    }

    /// It stands up; the host removes the weld. False: this process has
    /// the server, which does it.
    pub(super) fn guest_stands(&mut self, humanoid: Ref, seat: Ref) -> bool {
        let Some(g) = self.play.as_mut().and_then(|s| s.guest.as_mut()) else { return false };
        g.left_seat = Some(seat);
        g.driven = None;
        g.requests.push(Request::Stand(seat));
        self.set_own(humanoid, "SeatPart", Variant::Ref(Ref::none()));
        self.set_own(humanoid, "Sit", Variant::Bool(false));
        true
    }

    /// Whether a guest got up from `seat` and only its old weld still holds it.
    pub(super) fn guest_left_seat(&self, seat: Ref) -> bool {
        self.play.as_ref().and_then(|s| s.guest.as_ref()).is_some_and(|g| g.left_seat == Some(seat))
    }

    /// The tool in the character's hand is the server's to put there: its
    /// parts join the body when the mirror shows it held.
    fn follow_guest_tool(&mut self) {
        let Some(s) = self.play.as_ref() else { return };
        let model = s.character.as_ref().map(|c| c.model);
        let held = model.and_then(|m| {
            let children = self.doc.dom.get_by_ref(m)?.children();
            children.iter().copied().find(|c| self.doc.class_of(*c).is_some_and(|k| doc::is_a(&k, "BackpackItem")))
        });
        if s.game.equipped_tool() == held {
            return;
        }
        self.release_server_tool();
        if let Some(parts) = self.play.as_mut().and_then(|s| s.game.let_go()) {
            if let Some(s) = self.play.as_mut() {
                let loose: Vec<Ref> = parts.into_iter().filter(|r| s.physics.skip.remove(r)).collect();
                s.physics.refresh(loose);
            }
        }
        if let Some(tool) = held {
            self.hold_tool(tool);
        }
    }

    /// A message the server let this client hear.
    pub(super) fn hear(&mut self, said: Said) {
        self.with_side(Side::Client, |rt, _, map| {
            let channel = said.message.channel.map(|c| map.s2c.get(&c).copied());
            if channel != Some(None) {
                players_chat::client_receive(&rt.lua, channel.flatten(), said.sender, &said.message);
                rt.dispatch();
            }
        });
    }

    fn adopt_guest_character(&mut self, model: Ref) -> bool {
        let Some(humanoid) = self.doc.find_child(model, "Humanoid") else { return false };
        let Some(root) = self.doc.find_named(model, "HumanoidRootPart") else { return false };
        let mapped = |s: &PlaySession| [model, humanoid, root].iter().all(|r| s.map.s2c.contains_key(r));
        if !self.play.as_ref().is_some_and(mapped) || !self.doc.workspace().is_some_and(|w| self.doc.is_ancestor(w, model)) {
            return false;
        }
        let rig_type = match doc::enum_u32(self.doc.prop(humanoid, "RigType")) {
            Some(1) => RigType::R15,
            _ => RigType::R6,
        };
        let mut ch = self.character_at(model, humanoid, rig_type, 0.0);
        ch.last_root = roblox_editor_render::scene::xform_of(&self.doc, root);
        ch.floor_material = doc::enum_u32(self.doc.prop(humanoid, "FloorMaterial")).unwrap_or(mech::MATERIAL_AIR);
        self.take_character_parts(ch);
        // (Taken over in the state it was in, e.g. back from the server.)
        let state = self.with_side(Side::Client, |rt, _, map| {
            let h = map.s2c.get(&humanoid)?;
            State::from_name(rt.world_mut()?.humanoid_states.get(h)?)
        });
        self.ensure_hum_body(model, root);
        let Some(s) = self.play.as_mut() else { return false };
        if let (Some(ch), Some(state)) = (s.character.as_mut(), state.flatten().filter(|s| *s != State::Dead)) {
            ch.state = state;
            ch.dynamic.hum.state = state;
        }
        true
    }

    /// The server steps the character again, or nobody does: its parts are
    /// the mirror's like any other's.
    pub(super) fn release_guest_character(&mut self) {
        let Some(s) = self.play.as_mut() else { return };
        s.preview.to_server.clear();
        s.preview.client_humanoids.clear();
        let Some(mut ch) = s.character.take() else { return };
        s.game.move_target = None;
        s.game.forced_state = None;
        if let Some(g) = s.guest.as_mut() {
            g.ride_seat = None;
            g.ride.clear();
            g.unplaced.clear();
        }
        s.own_beside_character(&self.doc);
        s.physics.remove_humanoid(ch.model);
        // (LoadCharacter: the model may have left with the same publication.)
        let mut parts: Vec<Ref> = Vec::new();
        if self.doc.exists(ch.model) {
            parts.extend(self.doc.dom.descendants_of(ch.model).map(|i| i.referent()));
        }
        parts.extend(ch.carried.drain());
        parts.extend(s.physics.skip.iter().copied().filter(|r| !self.doc.exists(*r)));
        parts.retain(|r| s.physics.skip.remove(r));
        s.physics.refresh(parts);
    }

    /// `kill_character` on a guest: the server's Humanoid dies, and what
    /// follows (joints, respawn) is its own.
    pub(super) fn guest_character_died(&mut self) {
        let Some(s) = self.play.as_mut() else { return };
        let Some((g, ch)) = s.guest.as_mut().zip(s.character.as_ref()) else { return };
        let humanoid = ch.humanoid;
        let at = Motion::read(&s.physics, ch.model).filter(|_| ch.seat.is_none());
        g.dead = g.model.take();
        g.requests.push(Request::Died(g.epoch, at));
        self.set_own(humanoid, "Health", Variant::Float32(0.0));
        self.release_guest_character();
    }

    fn apply_grant(&mut self, grant: Grant) {
        let Some(s) = self.play.as_mut() else { return };
        if let Some(g) = s.guest.as_mut() {
            g.epoch = grant.epoch;
        }
        let Some((model, root)) = s.character.as_ref().map(|c| (c.model, c.rig.root)) else { return };
        let linear = grant.linear.map(|speed| match speed {
            Speed::Set(v) => v,
            Speed::Add(v) => Motion::read(&s.physics, model).map_or(v, |now| now.linear + v),
        });
        s.physics.set_humanoid_velocity(model, linear, grant.angular);
        for (r, turn) in grant.limbs {
            // (a limb that left the character since is not its to push)
            if s.physics.character_of(r) != Some(model) && !s.physics.owned().contains(&r) {
                continue;
            }
            match turn {
                Turn::Velocity(v) => s.physics.set_velocity(r, v),
                Turn::Push(v) => {
                    if let Some((has, _)) = s.physics.part_motion(r) {
                        s.physics.set_velocity(r, has + v);
                    }
                }
                Turn::Spin(w) => s.physics.set_spin(r, w, false),
                Turn::Twist(w) => s.physics.set_spin(r, w, true),
            }
        }
        for order in grant.orders {
            match order {
                Order::Ride(seat, bodies) => {
                    if let Some(g) = s.guest.as_mut() {
                        g.ride_seat = seat;
                        g.ride = bodies.iter().map(|(r, _)| *r).collect();
                        g.unplaced = bodies;
                    }
                    s.own_beside_character(&self.doc);
                }
                order => s.game.order(order),
            }
        }
        // As a server's CFrame arrives: the client's copy hears Changed, and
        // the step finds the root moved (`hum_written_root`).
        let moved = grant.pose.filter(|xf| {
            roblox_editor_render::scene::xform_of(&self.doc, root)
                .is_none_or(|at| !at.pos.abs_diff_eq(xf.pos, 1e-4) || !at.rot.abs_diff_eq(xf.rot, 1e-4))
        });
        if let Some(xf) = moved {
            rig::write_pose(&mut self.doc, &[(root, xf)], None);
            self.place_owners_copy(root, xf);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "play_guest_character_tests.rs"]
mod tests;
