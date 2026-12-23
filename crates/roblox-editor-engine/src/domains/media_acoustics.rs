use super::*;
use crate::acoustics::{Ask, Features, Field, Heard, Room, Wall};

// --------------------------------------------------- acoustic simulation

/// The world as sound meets it (`runtime_ext::sound_wall`).
struct Scene<'a>(&'a Lua);

impl crate::acoustics::Space for Scene<'_> {
    fn wall(&mut self, from: glam::Vec3, dir: glam::Vec3, len: f32, through: bool) -> Option<Wall> {
        crate::runtime::ext::sound_wall(self.0, from, dir, len, through).ok().flatten()
    }
}

/// What a client keeps of the simulation while it is on.
#[derive(Default)]
pub(super) struct State {
    graph: Field<(Ref, Ref), Ref>,
    sounds: Field<u64, ()>,
    /// (emitter, listener) -> the filter its bands pass and their last gains.
    bands: HashMap<(Ref, Ref), (dsp::Split, [f32; 3])>,
    rooms: HashMap<Ref, dsp::RoomVerb>,
}

/// Whether the place simulates acoustics, and SoundService's parts of it.
/// All three switches must be on: the service's, the emitter's and the
/// listener's (DevForum 4307121).
fn service(d: &Document) -> Option<Features> {
    let s = d.find_child(d.dom.root_ref(), "SoundService")?;
    pb(d, s, "AcousticSimulationEnabled", false).then(|| Features {
        occlusion: pb(d, s, "OcclusionEnabled", true),
        diffraction: pb(d, s, "DiffractionEnabled", true),
        reverb: pb(d, s, "ReverbEnabled", true),
    })
}

/// Whether the place simulates acoustics at all.
pub fn simulating(d: &Document) -> bool {
    service(d).is_some()
}

/// Whether the place simulates what the world does to this `Sound`.
pub fn simulates(d: &Document, sound: Ref) -> bool {
    simulating(d) && pb(d, sound, "AcousticSimulationEnabled", true)
}

/// An AudioEmitter's or AudioListener's own choice (Enum.SimulationMode:
/// Default follows the service).
fn own(d: &Document, r: Ref, on: Features) -> Features {
    if !pb(d, r, "AcousticSimulationEnabled", true) {
        return Features { occlusion: false, diffraction: false, reverb: false };
    }
    let pick = |k: &str, service: bool| match pe(d, r, k, 0) {
        1 => true,
        2 => false,
        _ => service,
    };
    Features {
        occlusion: pick("OcclusionEnabled", on.occlusion),
        diffraction: pick("DiffractionEnabled", on.diffraction),
        reverb: pick("ReverbEnabled", on.reverb),
    }
}

/// One emitter a listener may hear.
pub(super) struct Pair {
    pub emitter: Ref,
    pub at: glam::Vec3,
    pub audibility: f32,
}

/// Works out what `listener` hears of `pairs` in this block; false when the
/// simulation does not apply.
pub(super) fn step_listener(lua: &Lua, listener: Ref, ear: glam::Vec3, pairs: &[Pair], dt: f32) -> mlua::Result<bool> {
    let asks: Option<Vec<Ask<(Ref, Ref)>>> = {
        let w = world(lua)?;
        let d = w.d();
        service(d).map(|s| (own(d, listener, s), s)).filter(|(l, _)| l.any()).map(|(l, s)| {
            pairs
                .iter()
                .filter(|p| p.audibility > 0.0)
                .map(|p| {
                    let e = own(d, p.emitter, s);
                    Ask {
                        key: (p.emitter, listener),
                        ear,
                        emitter: p.at,
                        gain: mix::range_gain(d, p.emitter, listener, ear.distance(p.at)),
                        level: p.audibility,
                        on: Features {
                            occlusion: l.occlusion && e.occlusion,
                            diffraction: l.diffraction && e.diffraction,
                            reverb: l.reverb && e.reverb,
                        },
                    }
                })
                .collect()
        })
    };
    let Some(asks) = asks else {
        // (this listener's own choice leaves the others' simulation alone)
        let off = service(world(lua)?.d()).is_none();
        if off {
            media(lua)?.acoustics = None;
        }
        return Ok(false);
    };
    let _scope = roblox_editor_core::bench::scope("acoustics");
    let mut state = media(lua)?.acoustics.take().unwrap_or_default();
    let curve = |(em, li): (Ref, Ref), dist: f32| world(lua).map_or(0.0, |w| mix::range_gain(w.d(), em, li, dist));
    state.graph.step(&mut Scene(lua), dt, listener, &asks, &curve);
    roblox_editor_core::bench::add("count: acoustic_rays", state.graph.casts as f64, 1);
    media(lua)?.acoustics = Some(state);
    Ok(true)
}

pub(super) fn heard(lua: &Lua, emitter: Ref, listener: Ref) -> mlua::Result<Option<Heard>> {
    Ok(media(lua)?.acoustics.as_ref().and_then(|a| a.graph.heard((emitter, listener))))
}

/// Filters a mono block by what the way did to it, gliding across the block.
pub(super) fn filter(lua: &Lua, emitter: Ref, listener: Ref, bands: [f32; 3], x: &mut [f32]) -> mlua::Result<()> {
    if let Some(a) = media(lua)?.acoustics.as_mut() {
        let (split, last) = a.bands.entry((emitter, listener)).or_insert_with(|| (Default::default(), bands));
        split.run(x, *last, bands);
        *last = bands;
    }
    Ok(())
}

/// Adds the listener's room to what it hears.
pub(super) fn reverberate(lua: &Lua, listener: Ref, send: &[f32], out: &mut Option<Buf>) -> mlua::Result<()> {
    let mut m = media(lua)?;
    let Some(a) = m.acoustics.as_mut() else { return Ok(()) };
    let room = a.graph.room(listener);
    let verb = a.rooms.entry(listener).or_default();
    if verb.idle(&room, send) {
        return Ok(());
    }
    let o = out.get_or_insert_with(|| dsp::silence(2, send.len()));
    let (l, r) = o.split_at_mut(1);
    verb.process(send, &room, &mut l[0], &mut r[0]);
    Ok(())
}

/// Forgets emitters and listeners that are gone.
pub(super) fn retain(a: &mut State, d: &Document) {
    a.bands.retain(|(e, l), _| d.exists(*e) && d.exists(*l));
    a.rooms.retain(|l, _| d.exists(*l));
}

/// A playing 3D `Sound` (key: the caller's).
pub struct SoundAt {
    pub key: u64,
    pub sound: Ref,
    pub at: glam::Vec3,
    /// The gain of its roll-off here.
    pub gain: f32,
}

/// `Sound`s through the same simulation (the "Sounds Use Wiring" beta,
/// DevForum 5003368: Sound.AcousticSimulationEnabled takes one out). None
/// while the place does not simulate. `curve(sound, distance)` is its
/// roll-off.
pub fn step_sounds(
    lua: &Lua,
    dt: f32,
    ear: glam::Vec3,
    sounds: &[SoundAt],
    curve: &dyn Fn(&Document, Ref, f32) -> f32,
) -> mlua::Result<Option<(HashMap<u64, Heard>, Room)>> {
    if lua.app_data_ref::<Media>().is_none() {
        return Ok(None);
    }
    let (on, own): (Option<Features>, Vec<bool>) = {
        let w = world(lua)?;
        let d = w.d();
        let on = service(d);
        (on, if on.is_some() { sounds.iter().map(|s| pb(d, s.sound, "AcousticSimulationEnabled", true)).collect() } else { Vec::new() })
    };
    let Some(on) = on else {
        return Ok(None);
    };
    let asks: Vec<Ask<u64>> = sounds
        .iter()
        .zip(own)
        .filter(|(s, own)| *own && s.gain > 0.0)
        .map(|(s, _)| Ask { key: s.key, ear, emitter: s.at, gain: s.gain, level: s.gain, on })
        .collect();
    let refs: HashMap<u64, Ref> = sounds.iter().map(|s| (s.key, s.sound)).collect();
    let _scope = roblox_editor_core::bench::scope("acoustics");
    let mut state = media(lua)?.acoustics.take().unwrap_or_default();
    let of = |key: u64, dist: f32| match (refs.get(&key), world(lua)) {
        (Some(r), Ok(w)) => curve(w.d(), *r, dist),
        _ => 0.0,
    };
    state.sounds.step(&mut Scene(lua), dt, (), &asks, &of);
    roblox_editor_core::bench::add("count: acoustic_rays", state.sounds.casts as f64, 1);
    let heard = asks.iter().filter_map(|a| Some((a.key, state.sounds.heard(a.key)?))).collect();
    let room = state.sounds.room(());
    media(lua)?.acoustics = Some(state);
    Ok(Some((heard, room)))
}
