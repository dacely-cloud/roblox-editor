//! Host character state lives in the solver, separately from the document.
//! Carry changes to the guest's ordinary client phase before Heartbeat.
//! The same phase handles enum arguments, seat cameras and prediction overlays.
use super::*;
use roblox_editor_engine::runtime::{PlayHumanoidEvent, PlayNpcEvent};
use serde::{Deserialize, Serialize};

use rustc_hash::FxHashMap;
use roblox_editor_physics::physics::live;
use std::hash::BuildHasher;

type Spin = (Vec3, Vec3); // angular velocity, world center of mass

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Frame {
    states: Vec<(Ref, Option<State>)>,
    velocities: Vec<(Ref, Option<Vec3>)>,
    spins: Vec<(Ref, Option<Spin>)>,
    events: Vec<PlayHumanoidEvent>,
    npc_events: Vec<PlayNpcEvent>,
    contacts: Vec<PlayTouch>,
}

/// A value of parts, None once it came to rest.
type Told<T> = Vec<(Ref, Option<T>)>;

impl Frame {
    /// The lists that cross the line packed (play_wire_motion.rs).
    pub(super) fn take_motion(&mut self) -> (Told<Vec3>, Told<Spin>) {
        (std::mem::take(&mut self.velocities), std::mem::take(&mut self.spins))
    }

    pub(super) fn put_motion(&mut self, velocities: Told<Vec3>, spins: Told<Spin>) {
        (self.velocities, self.spins) = (velocities, spins);
    }
}

// Diff the already-filtered client mirror. Roots, limbs and loose parts
// share the same lookup in AssemblyLinearVelocity. Sleeping parts leave
// the map entirely, so a removal must also clear the last moving value.
fn changes<T: Copy + PartialEq, S: BuildHasher, U>(
    previous: &mut HashMap<Ref, T, S>,
    current: &HashMap<Ref, T, S>,
    encode: impl Fn(T) -> Option<U>,
) -> Vec<(Ref, Option<U>)> {
    let mut out = Vec::new();
    for (&id, &value) in current {
        if previous.insert(id, value) != Some(value) {
            out.push((id, encode(value)));
        }
    }
    // After the insertions previous is a superset, including when two
    // different parts streamed in and out on the same frame.
    if previous.len() != current.len() {
        previous.retain(|id, _| {
            let keep = current.contains_key(id);
            if !keep {
                out.push((*id, None));
            }
            keep
        });
    }
    out
}

impl Frame {
    /// What it tells of one part's velocity (None: nothing new; zero: it
    /// came to rest), and of its assembly's spin and centre of mass.
    pub(super) fn velocity(&self, part: Ref) -> Option<Vec3> {
        self.velocities.iter().rev().find(|(r, _)| *r == part).map(|(_, v)| v.unwrap_or(Vec3::ZERO))
    }

    pub(super) fn spin(&self, part: Ref) -> Option<(Vec3, Vec3)> {
        self.spins.iter().rev().find(|(r, _)| *r == part).and_then(|(_, w)| *w)
    }
}

#[derive(Default)]
pub(super) struct Host {
    spins: FxHashMap<Ref, Spin>,
    states: HashMap<Ref, &'static str>,
    velocities: FxHashMap<Ref, Vec3>,
}

impl Host {
    pub(super) fn capture(&mut self, s: &mut PlaySession) -> Option<Box<Frame>> {
        let w = s.client.as_mut()?.world.as_mut()?;
        let peer = w.play_peer.as_mut()?;
        let states = changes(&mut self.states, &w.humanoid_states, State::from_name);
        let velocities = changes(&mut self.velocities, &w.velocities, Some);
        let spins = live::with_stats(s.other_doc.as_ref()?.id, |st| {
            changes(&mut self.spins, &st.spin, Some)
        })
        .unwrap_or_default();
        if velocities.is_empty()
            && spins.is_empty()
            && states.is_empty()
            && peer.hum_events.is_empty()
            && peer.touches.is_empty()
            && peer.npc_events.is_empty()
        {
            return None;
        }
        Some(Box::new(Frame {
            states,
            velocities,
            spins,
            events: std::mem::take(&mut peer.hum_events),
            npc_events: std::mem::take(&mut peer.npc_events),
            contacts: std::mem::take(&mut peer.touches),
        }))
    }
}

#[derive(Default)]
pub(super) struct Guest {
    spins: Vec<(Ref, Option<Spin>)>,
    velocities: FxHashMap<Ref, Vec3>,
    states: HashMap<Ref, &'static str>,
    events: Vec<HumPhaseEvents>,
    npc_events: Vec<npc::NpcEvent>,
    contacts: Vec<PlayTouch>,
    /// Velocities and spins since the last step, for the mirror's bodies.
    moved: Vec<(Ref, Vec3)>,
    turned: Vec<(Ref, Vec3)>,
}

impl Guest {
    /// The mirror's bodies move as the host's do: what stands on one is
    /// carried by it. (Not the character stepped here, nor what this client
    /// steps.)
    pub(super) fn move_bodies(&mut self, s: &mut PlaySession) {
        let own = |r: &Ref| s.physics.character_of(*r).is_some() || s.physics.link_owns(*r) || s.physics.owned().contains(r);
        let mine: Vec<bool> = self.moved.iter().chain(&self.turned).map(|(r, _)| own(r)).collect();
        let (moved, turned) = mine.split_at(self.moved.len());
        for ((r, v), _) in self.moved.drain(..).zip(moved).filter(|(_, own)| !**own) {
            s.physics.set_velocity(r, v);
        }
        for ((r, w), _) in self.turned.drain(..).zip(turned).filter(|(_, own)| !**own) {
            s.physics.set_spin(r, w, false);
        }
    }

    /// The velocities the host last told, of what moves.
    pub(super) fn motion(&self) -> &FxHashMap<Ref, Vec3> {
        &self.velocities
    }

    pub(super) fn receive(&mut self, frame: Frame, own: Option<Ref>) {
        self.moved.extend(frame.velocities.iter().map(|(r, v)| (*r, v.unwrap_or(Vec3::ZERO))));
        self.turned.extend(frame.spins.iter().map(|(r, w)| (*r, w.map_or(Vec3::ZERO, |w| w.0))));
        for (id, value) in frame.velocities {
            if let Some(v) = value {
                self.velocities.insert(id, v);
            } else {
                self.velocities.remove(&id);
            }
        }
        for (id, value) in frame.states {
            if let Some(state) = value {
                self.states.insert(id, state.enum_name());
            } else {
                self.states.remove(&id);
            }
        }
        // Multiple host ticks can arrive in a display frame. Keep every
        // transition in order, even if the final state matches the first.
        self.spins.extend(frame.spins);
        self.contacts.extend(frame.contacts);
        self.npc_events
            .extend(frame.npc_events.into_iter().map(|event| match event {
                PlayNpcEvent::State(id, old, new) => npc::NpcEvent::State(id, old, new),
                PlayNpcEvent::Move(id, State::Running, speed) => npc::NpcEvent::Running(id, speed),
                PlayNpcEvent::Move(id, state, speed) => {
                    npc::NpcEvent::Move(id, state.enum_name(), speed)
                }
            }));
        for event in frame.events {
            let seat = event.seat.and_then(|(_, part)| part);
            self.events.push(HumPhaseEvents {
                client_idx: if Some(event.humanoid) == own {
                    0
                } else {
                    usize::MAX
                },
                state_changes: event.changes,
                seat_change: event.seat.map(|(active, seat)| SeatChange { active, seat }),
                move_event: event
                    .movement
                    .map(|(state, speed)| (state.enum_name(), speed)),
                running_speed: event.running,
                humanoid_server: Some(event.humanoid),
                seat_server: seat,
                told: (0, false),
            });
        }
    }

    pub(super) fn publish_motion(&mut self, doc: u64) {
        live::apply_spin_changes(doc, std::mem::take(&mut self.spins));
    }

    pub(super) fn prepare(&mut self, phase: &mut ServerPhase) {
        phase.state_names = std::mem::take(&mut self.states);
        phase.part_touches = std::mem::take(&mut self.contacts);
        phase.npc_events = std::mem::take(&mut self.npc_events);
        phase.hum_events = std::mem::take(&mut self.events);
        phase.velocities = std::mem::take(&mut self.velocities);
    }

    pub(super) fn recycle(&mut self, mut phase: ServerPhase) {
        self.states = phase.state_names;
        self.velocities = phase.velocities;
        phase.part_touches.clear();
        self.contacts = phase.part_touches;
        phase.npc_events.clear();
        self.npc_events = phase.npc_events;
        phase.hum_events.clear();
        self.events = phase.hum_events;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn velocity_deltas_clear_sleepers_and_replaced_replicas() {
        let mut sent = FxHashMap::default();
        let mut live = FxHashMap::default();
        let (a, b, c) = (Ref::new(), Ref::new(), Ref::new());
        live.insert(a, Vec3::Y);
        live.insert(b, Vec3::X);
        let mut guest = Guest::default();
        let mut apply = |live: &FxHashMap<Ref, Vec3>, n| {
            let velocities = changes(&mut sent, live, Some);
            assert_eq!(velocities.len(), n);
            guest.receive(
                Frame {
                    velocities,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(&guest.velocities, live);
        };
        apply(&live, 2);
        apply(&live, 0);
        live.remove(&a);
        live.insert(c, Vec3::Z);
        apply(&live, 2);
        live.insert(b, -Vec3::X);
        apply(&live, 1);
        live.clear();
        apply(&live, 2);
        apply(&live, 0);
    }

    #[test]
    fn guest_combines_ticks_without_replaying_consumed_transitions() {
        let (own, other) = (Ref::new(), Ref::new());
        let mut guest = Guest::default();
        for (id, old, new) in [
            (other, State::Running, State::Jumping),
            (own, State::Running, State::Jumping),
            (other, State::Jumping, State::Freefall),
        ] {
            guest.receive(
                Frame {
                    states: vec![(id, Some(new))],
                    events: vec![PlayHumanoidEvent {
                        humanoid: id,
                        changes: vec![(old, new)],
                        seat: None,
                        movement: None,
                        running: None,
                    }],
                    ..Default::default()
                },
                Some(own),
            );
        }
        let mut phase = ServerPhase {
            mode: RunMode::Play,
            dt: 0.016,
            realtime: true,
            part_touches: vec![],
            client_only: Default::default(),
            velocities: Default::default(),
            state_names: Default::default(),
            npc_events: vec![],
            hum_events: vec![],
            summaries: vec![],
            server_out: Default::default(),
            sim_frames: None,
        };
        guest.prepare(&mut phase);
        assert_eq!(phase.hum_events.len(), 3);
        assert_eq!(phase.hum_events[0].client_idx, usize::MAX);
        assert_eq!(phase.hum_events[1].client_idx, 0);
        assert_eq!(
            phase.hum_events[2].state_changes,
            [(State::Jumping, State::Freefall)]
        );
        guest.recycle(phase);
        guest.receive(Frame::default(), Some(own));
        assert!(guest.events.is_empty());
        assert_eq!(guest.states[&other], "Freefall");
        assert_eq!(guest.states[&own], "Jumping");
        guest.receive(
            Frame {
                states: vec![(other, None)],
                ..Default::default()
            },
            Some(own),
        );
        assert!(!guest.states.contains_key(&other));
        assert_eq!(guest.states[&own], "Jumping");
    }
}
