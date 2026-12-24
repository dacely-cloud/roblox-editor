//! The read lease for one parallel phase. The coordinator moves the real
//! Document here; no thread owns a mutable reference until the barrier.
//! Below is all else a thread-safe member reads: state that can grow with the
//! place is `Lent`, so a phase costs the same however large it is.
use super::*;
use crate::lent::Lent;
use std::sync::Arc;

macro_rules! snapshot_inputs {
    ($($field:ident: $ty:ty),* $(,)?) => {
        pub(super) struct Snapshot { pub doc: Arc<Document>, $($field: $ty,)* }
        impl Snapshot {
            pub fn capture(w: &mut World) -> Self {
                let doc = w.doc.take().expect("host owns document at phase boundary");
                Self { doc: Arc::new(doc), $($field: w.$field.clone(),)* }
            }
            pub fn view(&self, vm: Option<actor_vm::VmId>, seq: u64) -> World {
                let mut w = World::with_document(None, self.mode, self.signal_mode);
                w.read_view = Some(Arc::clone(&self.doc));
                w.vm = vm;
                w.conn_seq = seq;
                $(w.$field.clone_from(&self.$field);)*
                w
            }
        }
    };
}
snapshot_inputs! {
    mode: RunMode, side: Side, time: f64, distributed_game_time: f64, realtime: bool,
    signal_mode: signal_timing::SignalMode, script_timeout: Option<f64>,
    is_studio: bool, display_command_as_4: bool, has_peer: bool, network_ping: f64,
    authority: roblox_editor_core::authority::Effective, sim: SimState,
    topbar_off: bool, topbar_inset: Option<LRect>,
    groups: roblox_editor_core::collision_groups::Shared,
    terrain_edit: Option<(Ref, Arc<roblox_editor_core::terrain::Voxels>)>,
    input: Lent<ext::Inputs>, core_scripts: Lent<roblox_editor_core::core_scripts::Installed>,
    velocities: Lent<rustc_hash::FxHashMap<Ref, Vec3>>,
    moved: Lent<rustc_hash::FxHashSet<Ref>>,
    network_owners: Lent<domains::world::part::NetworkOwners>,
    destroyed: Lent<rustc_hash::FxHashSet<Ref>>, started: Lent<HashSet<Ref>>,
    raw_names: Lent<rustc_hash::FxHashMap<Ref, Vec<u8>>>,
    humanoid_states: Lent<HashMap<Ref, &'static str>>,
    states_disabled: Lent<HashMap<Ref, HashSet<String>>>, desc_rig: Lent<HashMap<Ref, bool>>,
    player_pings: Lent<HashMap<Ref, f32>>, left_players: Lent<HashSet<Ref>>,
    camera_states: Lent<HashMap<Ref, crate::input_stream::CameraState>>,
    persistent_players: Lent<HashMap<Ref, HashSet<Ref>>>,
    keys_down: Lent<HashSet<String>>, core_gui_off: Lent<HashSet<String>>,
    kept_gui_pos: Lent<rustc_hash::FxHashMap<Ref, [f32; 4]>>,
}
