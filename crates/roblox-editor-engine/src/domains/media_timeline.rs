use super::*;

// -------------------------------------------------------------------- step

pub(super) const MAX_STEP_FRAMES: usize = dsp::RATE as usize / 4;

pub fn step(lua: &Lua, dt: f64) -> mlua::Result<()> {
    if lua.app_data_ref::<Media>().is_none() {
        return Ok(());
    }
    begin_frame_decodes();
    let edit = world(lua)?.mode == RunMode::Edit;
    if !edit {
        listener::step(lua)?;
    }
    if edit {
        // Edit mode does not play place audio or eagerly decode every Sound
        // in the place; only step explicit plugin-created audio objects.
        let idle = {
            let m = media(lua)?;
            m.actions.is_empty()
                && m.wire_order.is_empty()
                && m.players.is_empty()
                && m.sound_loads.is_empty()
                && m.loudness_loads.is_empty()
                && m.nodes.is_empty()
                && m.sounds.is_empty()
        };
        if idle {
            return Ok(());
        }
    } else {
        // Scripts' own wires / players register as they're touched; a full scan
        // (files, Clone, replication) runs 4× a second.
        let due = {
            let now = world(lua)?.time;
            now - media(lua)?.scanned_at >= 0.25
        };
        if due {
            let _scope = roblox_editor_core::bench::scope("media_refresh");
            refresh(lua, true)?;
        }
    }
    // Drain deferred Wire Connected / WiringChanged events from previous frame's moves/writes.
    let (later_conn, later_apart) = {
        let mut m = media(lua)?;
        (std::mem::take(&mut m.later_connected), std::mem::take(&mut m.later_apart))
    };
    for wr in later_conn {
        if world(lua)?.d().exists(wr) {
            let mut w = world(lua)?;
            w.fire(wr, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
            w.fire(wr, "Changed:Connected", vec![]);
        }
    }
    for (node, pin, wr, other) in later_apart {
        if world(lua)?.d().exists(node) && world(lua)?.d().exists(wr) {
            let wv = inst_value(lua, wr)?;
            let ov = inst_value(lua, other)?;
            let pv = Value::String(lua.create_string(&pin)?);
            world(lua)?.fire(node, "WiringChanged", vec![Value::Boolean(false), pv, wv, ov]);
        }
    }
    // Scheduled Play / Stop (atTime on the mixer clock).
    let due: Vec<Action> = if media(lua)?.actions.is_empty() {
        Vec::new()
    } else {
        let t = mixer_now(lua)?;
        let mut m = media(lua)?;
        let (due, keep): (Vec<Action>, Vec<Action>) = std::mem::take(&mut m.actions).into_iter().partition(|a| a.at <= t);
        m.actions = keep;
        due
    };
    for a in due {
        set_playing(lua, a.target, a.play)?;
    }
    // Wires: Connected may change with ancestry. One pass over the document
    // finds the wires whose four properties moved since `validate` last
    // saw them and those whose Connected no longer holds (or that have no
    // record yet); only those go through `validate` / `sync_wire`, in wire
    // order, as every wire did. (Neither changes the document or another
    // wire's record, so reading them all first reads what each would have.)
    if !media(lua)?.wire_order.is_empty() {
        let wires = media(lua)?.wire_order.clone();
        let (exists, todo) = {
            let w = world(lua)?;
            let d = w.d();
            let m = media(lua)?;
            let mut dm: rustc_hash::FxHashMap<Ref, bool> = Default::default();
            let mut in_dm_once = |r: Ref| *dm.entry(r).or_insert_with(|| in_dm(d, r));
            let mut exists = Vec::with_capacity(wires.len());
            let mut todo: Vec<(Ref, bool)> = Vec::new();
            for wr in wires {
                if !d.exists(wr) {
                    continue;
                }
                exists.push(wr);
                let Some(rec) = m.wires.get(&wr) else {
                    todo.push((wr, false));
                    continue;
                };
                if rec.seen.as_ref().is_none_or(|seen| !ends_are(d, wr, seen)) {
                    todo.push((wr, true));
                    continue;
                }
                // (`connected_now`)
                let now = rec.valid
                    && match wire_refs(d, wr) {
                        (Some(s), Some(t)) => in_dm_once(wr) && in_dm_once(s) && in_dm_once(t),
                        _ => false,
                    };
                if now != rec.connected {
                    todo.push((wr, false));
                }
            }
            (exists, todo)
        };
        for (wr, stale) in todo {
            if stale {
                validate(lua, wr, false)?;
            }
            sync_wire(lua, wr)?;
        }
        {
            // Forget destroyed wires (after their last WiringChanged).
            let mut m = media(lua)?;
            if exists.len() != m.wire_count {
                // (one left the document: `render`'s map drops it)
                m.wire_count = exists.len();
                m.graph_rev += 1;
            }
            if exists.len() != m.wire_order.len() {
                let keep: HashSet<Ref> = exists.iter().copied().collect();
                let gone: Vec<Ref> = m.wire_order.iter().filter(|w| !keep.contains(w)).copied().collect();
                for g in gone {
                    if m.wires.get(&g).is_some_and(|w| !w.connected) {
                        if let Some(rec) = m.wires.remove(&g) {
                            if let Some(seen) = rec.seen {
                                wiring::unindex_wire_endpoints(&mut m.endpoint_wires, g, seen.0, seen.2);
                            }
                        }
                        m.wire_order.retain(|w| *w != g);
                        m.graph_rev += 1;
                    }
                }
            }
        }
    }
    let (nodes, lists) = {
        let m = media(lua)?;
        (m.nodes.clone(), m.lists.clone())
    };
    // Players found in the DataModel load their assets; pending loads poll.
    if !lists.players.is_empty() {
        let _scope = roblox_editor_core::bench::scope("media_ensure_players");
        roblox_editor_core::bench::add("count: media_players", lists.players.len() as f64, 1);
        let needs_ensure: Vec<Ref> = {
            let w = world(lua)?;
            let d = w.d();
            let m = media(lua)?;
            lists
                .players
                .iter()
                .copied()
                .filter(|r| match m.players.get(r) {
                    None => true,
                    Some(p) => {
                        let active = p.pcm.is_some() || p.loading.is_some();
                        if !active && p.failed {
                            false
                        } else if !active {
                            in_dm(d, *r)
                        } else {
                            !in_dm(d, *r)
                        }
                    }
                })
                .collect()
        };
        for r in needs_ensure {
            ensure_player(lua, r)?;
        }
    }
    let pending: Vec<(Ref, String, Load)> = {
        let mut m = media(lua)?;
        m.players
            .iter_mut()
            .filter_map(|(r, p)| p.loading.take().map(|l| (*r, p.asset.clone(), l)))
            .collect()
    };
    {
        let _scope = roblox_editor_core::bench::scope("media_player_loads");
        for (r, id, l) in pending {
            let got = poll_load(&id, l);
            finish_load(lua, r, got)?;
        }
    }
    {
        let _scope = roblox_editor_core::bench::scope("media_sound_loads");
        sound_loads(lua)?;
    }
    let frame_audio = {
        let _scope = roblox_editor_core::bench::scope("media_misc");
        misc::prepare_videos(lua)?
    };

    // Render the graph for this frame. The side that plays it (an audible client,
    // or a session with no peer) runs on the device's clock like Studio's mixer
    // thread (audio::graph_demand); otherwise by game time.
    let device = {
        let w = world(lua)?;
        (w.side == Side::Client || !w.has_peer)
            && lua.app_data_ref::<MutedOutput>().is_none()
            && !w.input.audio_muted
            && w.play_peer.is_none()
            && (frame_audio || lists.has_output())
    };
    let demand = if device { crate::audio::graph_demand() } else { None };
    let (drop, n) = match demand {
        Some((drop, keep)) => (drop, drop + keep),
        None => {
            let mut m = media(lua)?;
            let exact = dt * dsp::RATE as f64 + m.carry;
            let n = exact.floor().max(0.0);
            m.carry = exact - n;
            (0, (n as usize).min(MAX_STEP_FRAMES))
        }
    };
    if n > 0 {
        let _scope = roblox_editor_core::bench::scope("media_render");
        let output = demand.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        let output = output || (device && crate::audio::export::active());
        render(lua, &nodes, &lists, n, drop, output, frame_audio)?;
    }
    misc::advance_videos(lua, dt)?;
    // Players advance by exactly what was rendered, so TimePosition, Ended
    // and the audio agree.
    advance_players(lua, n as f64 / dsp::RATE as f64)?;
    Ok(())
}

/// Length of the current, ready SoundId. A pending, empty or failed asset
/// has no length, including while Play is queued.
pub fn sound_length(lua: &Lua, r: Ref) -> mlua::Result<Option<f64>> {
    if media(lua)?.sound_loads.contains_key(&r) {
        return Ok(None);
    }
    Ok(world(lua)?.input.sound_len.get(&r).copied())
}

/// Register a single `Sound` with media on demand: in `RunMode::Edit` when a
/// Sound is created, reparented, edited, or played (Edit loads only touched
/// Sounds, no scan of the whole place), and in Play when a Sound enters or
/// leaves the DataModel. Studio (0.748, Edit, Client and Server alike):
/// `template:Clone()` reads IsLoaded false / TimeLength 0 until parented, then
/// true and its length on the very next line when the asset is already
/// loaded; a Sound under a Model that gets parented too; unparented again it
/// reads false / 0. In Play this used to wait for the 4 Hz media scan, so the
/// common one-shot `s.Parent = part; s:Play(); task.delay(s.TimeLength,
/// s.Destroy)` read 0 and destroyed the sound the next frame, never heard.
pub fn touch_sound(lua: &Lua, r: Ref) -> mlua::Result<()> {
    if lua.app_data_ref::<Media>().is_none() {
        return Ok(());
    }
    let (inside, id) = {
        let w = world(lua)?;
        let d = w.d();
        if d.class_of(r).as_deref() != Some("Sound") {
            return Ok(());
        }
        (in_dm(d, r), sound_asset(d, r))
    };
    if !inside {
        return clear_sound_asset(lua, r);
    }
    let (same, ready, queued) = {
        let m = media(lua)?;
        (
            m.sound_assets.get(&r) == Some(&id),
            world(lua)?.input.sound_len.contains_key(&r),
            m.sound_loads.contains_key(&r),
        )
    };
    if same && ready {
        return Ok(());
    }
    if same && queued {
        // Queued by a scan (or still fetching / probing) while another
        // Sound already has the asset duration cached: ready now.
        if let Some(secs) = sound_len_cached(&id) {
            media(lua)?.sound_loads.remove(&r);
            return finish_sound_load(lua, r, id, GotLen::Ready(secs));
        }
        return Ok(());
    }
    let got = sound::initial_length(&id);
    update_sound_asset(lua, r, id, got)
}

/// Drops media's loaded state for an unparented or removed `Sound`.
pub fn clear_sound_asset(lua: &Lua, r: Ref) -> mlua::Result<()> {
    if let Some(mut m) = lua.app_data_mut::<Media>() {
        m.sound_assets.remove(&r);
        m.sound_loads.remove(&r);
    }
    world(lua)?.input.sound_len.remove(&r);
    Ok(())
}

pub(super) fn update_sound_asset(lua: &Lua, r: Ref, id: String, got: Option<GotLen>) -> mlua::Result<()> {
    {
        let mut m = media(lua)?;
        if m.sound_assets.get(&r) == Some(&id) {
            return Ok(());
        }
        m.sound_assets.insert(r, id.clone());
        m.sound_loads.remove(&r);
    }
    world(lua)?.input.sound_len.remove(&r);
    if !id.trim().is_empty() {
        if let Some(got) = got {
            finish_sound_load(lua, r, id, got)?;
        } else {
            media(lua)?.sound_loads.insert(r, (id, None));
        }
    }
    Ok(())
}

pub(super) fn sound_asset(d: &Document, r: Ref) -> String {
    let sid = pstr(d, r, "SoundId");
    if sid.is_empty() { pstr(d, r, "AudioContent") } else { sid }
}

fn sound_loads(lua: &Lua) -> mlua::Result<()> {
    let cur_rev = roblox_editor_core::assets::prefetch_rev();
    let (items, loud_items) = {
        let mut m = media(lua)?;
        if m.sound_loads.is_empty() && m.loudness_loads.is_empty() {
            m.sound_prefetch_rev = cur_rev;
            return Ok(());
        }
        let poll_fetches = cur_rev != m.sound_prefetch_rev;
        if poll_fetches {
            m.sound_prefetch_rev = cur_rev;
        }
        let items: Vec<(Ref, String, Option<SoundLoad>)> = if poll_fetches {
            m.sound_loads.drain().map(|(r, (id, l))| (r, id, l)).collect()
        } else {
            // Only drain new starts (`None`) and in-flight probes (`SoundLoad::Probe`);
            // leave `SoundLoad::Fetch` untouched until a background download completes.
            let mut take_keys: Vec<Ref> = Vec::new();
            for (&r, (_, l)) in &m.sound_loads {
                if !matches!(l, Some(SoundLoad::Fetch(..))) {
                    take_keys.push(r);
                }
            }
            let mut out = Vec::with_capacity(take_keys.len());
            for r in take_keys {
                if let Some((id, l)) = m.sound_loads.remove(&r) {
                    out.push((r, id, l));
                }
            }
            out
        };
        let loud_items: Vec<(String, Option<Load>)> = if poll_fetches {
            m.loudness_loads.drain().collect()
        } else {
            let mut take_keys: Vec<String> = Vec::new();
            for (id, l) in &m.loudness_loads {
                if !matches!(l, Some(Load::Fetch(..))) {
                    take_keys.push(id.clone());
                }
            }
            let mut out = Vec::with_capacity(take_keys.len());
            for id in take_keys {
                if let Some(l) = m.loudness_loads.remove(&id) {
                    out.push((id, l));
                }
            }
            out
        };
        (items, loud_items)
    };
    for (r, id, l) in items {
        if sound_asset(world(lua)?.d(), r) != id {
            continue;
        }
        let got = match l {
            Some(l) => poll_sound_len(&id, l),
            None => start_sound_len(&id, false),
        };
        finish_sound_load(lua, r, id, got)?;
    }
    for (id, l) in loud_items {
        let got = match l {
            Some(l) => poll_load(&id, l),
            None => start_load(&id, false),
        };
        if let Got::Pending(load) = got {
            media(lua)?.loudness_loads.insert(id, Some(load));
        }
    }
    Ok(())
}

fn finish_sound_load(lua: &Lua, r: Ref, id: String, got: GotLen) -> mlua::Result<()> {
    match got {
        GotLen::Ready(secs) => {
            let v = Value::String(lua.create_string(&id)?);
            let mut w = world(lua)?;
            w.input.sound_len.insert(r, secs);
            w.fire(r, "Loaded", vec![v]);
        }
        GotLen::Pending(load) => {
            media(lua)?.sound_loads.insert(r, (id, Some(load)));
        }
        GotLen::Failed => {
            world(lua)?.input.sound_len.remove(&r);
        }
    }
    Ok(())
}

fn advance_players(lua: &Lua, dt: f64) -> mlua::Result<()> {
    if media(lua)?.players.is_empty() {
        return Ok(());
    }
    let mut ended = Vec::new();
    let mut looped = Vec::new();
    let mut gone = Vec::new();
    {
        let w = world(lua)?;
        let d = w.d();
        let mut m = media(lua)?;
        for (&r, p) in &mut m.players {
            if !d.exists(r) {
                gone.push(r);
                continue;
            }
            if p.reset_next {
                p.reset_next = false;
                p.pos = 0.0;
            }
            if !p.playing || p.pcm.is_none() || !in_dm(d, r) {
                continue;
            }
            let len = p.pcm.as_ref().map(|x| x.len_secs());
            let play = region(d, r, len);
            if p.pos < play.0 {
                p.pos = play.0;
            }
            let speed = pd(d, r, "PlaybackSpeed", 1.0).max(0.0);
            p.pos += dt * speed;
            if pb(d, r, "Looping", false) {
                let lr = loop_region(d, r, play);
                let span = (lr.1 - lr.0).max(1e-6);
                let mut wraps = 0;
                while p.pos >= lr.1 && wraps < 64 {
                    p.pos -= span;
                    wraps += 1;
                    looped.push(r);
                }
            } else if p.pos >= play.1 {
                p.pos = 0.0;
                p.playing = false;
                p.reset_next = false;
                ended.push(r);
            }
        }
        for r in gone {
            m.players.remove(&r);
        }
    }
    for r in ended {
        // IsPlaying goes false with its Changed, then Ended (REE
        // audio_player "A.Changed IsPlaying", "A.Ended n=0").
        let mut w = world(lua)?;
        if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
            i.properties.insert(ustr("IsPlaying"), Variant::Bool(false));
        }
        w.dm().mark_prop(r, ustr("IsPlaying"));
        w.fire(r, "Changed", vec![Value::String(lua.create_string("IsPlaying")?)]);
        w.fire(r, "Changed:IsPlaying", vec![]);
        w.fire(r, "Ended", vec![]);
    }
    for r in looped {
        world(lua)?.fire(r, "Looped", vec![]);
    }
    Ok(())
}

struct Ctx<'a> {
    lua: &'a Lua,
    n: usize,
    /// (target, pin) → [(source, source pin)] over connected wires.
    inputs: Arc<Inputs>,
    /// Each node's class (`NodeLists::at` into the frame's node list).
    nodes: &'a [(Ref, String)],
    at: &'a rustc_hash::FxHashMap<Ref, usize>,
    memo: HashMap<(Ref, String), Option<Buf>>,
    visiting: HashSet<Ref>,
    emitters: &'a [Ref],
    frames: HashMap<Ref, Option<Xform>>,
    /// This block's frames from each AudioStreamWriter (take_writer_blocks).
    streams: HashMap<Ref, Buf>,
}

/// Renders `n` frames of the graph. With `device`, the AudioDeviceOutputs'
/// sum (silence when nothing plays) goes to the device minus the first `drop`
/// frames (time it already played as silence, see audio::graph_demand).
fn render(lua: &Lua, nodes: &[(Ref, String)], lists: &NodeLists, n: usize, drop: usize, device: bool, frame_audio: bool) -> mlua::Result<()> {
    let client = world(lua)?.side == Side::Client;
    // Writers drain at the graph's rate whether or not anything listens.
    let streams = take_writer_blocks(lua, n)?;
    let sinks: Vec<(Ref, SinkKind)> = lists
        .sinks
        .iter()
        .copied()
        .filter(|(_, kind)| *kind != SinkKind::Analyzer || client)
        .collect();
    if sinks.is_empty() {
        if device && frame_audio {
            let mut inter = vec![0.0; (n - drop) * 2];
            misc::mix_video_frames(lua, drop, &mut inter)?;
            crate::audio::graph_output(&inter);
        }
        return Ok(());
    }
    // (the map made from the wires is kept until one of them changes:
    // `Media::graph_rev`)
    let kept = {
        let m = media(lua)?;
        m.inputs.as_ref().filter(|(rev, _)| *rev == m.graph_rev).map(|(_, i)| i.clone())
    };
    let inputs = match kept {
        Some(i) => i,
        None => {
            let mut inputs: Inputs = HashMap::new();
            let order = media(lua)?.wire_order.clone();
            for wr in order {
                if !media(lua)?.wires.get(&wr).is_some_and(|w| w.connected) {
                    continue;
                }
                let (s, sn, t, tn) = wire_ends(world(lua)?.d(), wr);
                if let (Some(s), Some(t)) = (s, t) {
                    inputs.entry((t, tn)).or_default().push((s, sn));
                }
            }
            let inputs = Arc::new(inputs);
            let mut m = media(lua)?;
            m.inputs = Some((m.graph_rev, inputs.clone()));
            inputs
        }
    };
    {
        // Forget pans and effect tails of nodes that are gone.
        let w = world(lua)?;
        let d = w.d();
        let mut m = media(lua)?;
        m.pans.retain(|(e, l), _| d.exists(*e) && d.exists(*l));
        m.fx_tail.retain(|r, _| d.exists(*r));
        if let Some(a) = m.acoustics.as_mut() {
            acoustics::retain(a, d);
        }
    }
    let mut ctx = Ctx {
        lua,
        n,
        inputs,
        nodes,
        at: &lists.at,
        memo: HashMap::new(),
        visiting: HashSet::new(),
        emitters: &lists.emitters,
        frames: HashMap::new(),
        streams,
    };
    let (side_out, me) = {
        let w = world(lua)?;
        let local = (w.side == Side::Client || !w.has_peer)
            && lua.app_data_ref::<MutedOutput>().is_none()
            && !w.input.audio_muted
            && w.play_peer.is_none();
        (local, local_player(&w))
    };
    // Every AudioDeviceOutput heard here, summed into one block.
    let mut speakers: Option<Buf> = None;
    for (r, kind) in sinks {
        let input = in_mix(&mut ctx, r, "Input")?;
        match kind {
            SinkKind::StreamReader => {
                let Some(b) = input else { continue };
                let (chans, cap) = {
                    let w = world(lua)?;
                    (stream_chans(w.d(), r), stream_capacity(w.d(), r))
                };
                let b = dsp::convert(&b, chans);
                let mut m = media(lua)?;
                let q = m.readers.entry(r).or_default();
                if q.len() != chans {
                    *q = vec![VecDeque::new(); chans];
                }
                for (ring, ch) in q.iter_mut().zip(&b) {
                    ring.extend(ch.iter().copied());
                    let extra = ring.len().saturating_sub(cap);
                    ring.drain(..extra);
                }
            }
            SinkKind::Analyzer => {
                let win = dsp::window_samples(pe(world(lua)?.d(), r, "WindowSize", 1));
                let mut m = media(lua)?;
                let a = m.analyzers.entry(r).or_default();
                match input {
                    Some(b) => {
                        if a.ring.len() != b.len() {
                            a.ring = vec![Vec::new(); b.len()];
                        }
                        for (ring, ch) in a.ring.iter_mut().zip(&b) {
                            ring.extend_from_slice(ch);
                            let extra = ring.len().saturating_sub(4096);
                            if extra > 0 {
                                ring.drain(..extra);
                            }
                        }
                        let (rms, peak) = dsp::levels(&a.ring, win);
                        a.rms = rms;
                        a.peak = peak;
                        a.active = true;
                    }
                    None => {
                        a.ring.clear();
                        a.rms = 0.0;
                        a.peak = 0.0;
                        a.active = false;
                    }
                }
            }
            SinkKind::DeviceOutput => {
                if let Some(b) = input {
                    // AudioDeviceOutput: on this machine's speakers when its Player is
                    // unset or the local player.
                    let player = pref(world(lua)?.d(), r, "Player");
                    if side_out && (player.is_none() || player == me) {
                        let mut st = dsp::convert(&b, 2);
                        // (A stream writer's block may be shorter than the frame.)
                        for c in st.iter_mut() {
                            c.resize(n, 0.0);
                        }
                        match &mut speakers {
                            Some(sum) => {
                                for (o, i) in sum.iter_mut().zip(&st) {
                                    for (a, b) in o.iter_mut().zip(i) {
                                        *a += b;
                                    }
                                }
                            }
                            None => speakers = Some(st),
                        }
                    }
                }
            }
        }
    }
    if side_out && (device || speakers.is_some()) {
        let mut inter = Vec::with_capacity((n - drop) * 2);
        if let Some(st) = speakers {
            for i in drop..n {
                inter.push(st[0][i]);
                inter.push(st[1][i]);
            }
        } else {
            inter.resize((n - drop) * 2, 0.0);
        }
        if device && frame_audio {
            misc::mix_video_frames(lua, drop, &mut inter)?;
        }
        crate::audio::graph_output(&inter);
    }
    Ok(())
}

fn local_player(w: &World) -> Option<Ref> {
    let d = w.d();
    // The first Players in tree order: normally a child of the DataModel
    // (its service), looked for there before walking everything else.
    let is_players = |r: &Ref| d.dom.get_by_ref(*r).is_some_and(|i| i.class.as_str() == "Players");
    let root = d.dom.root_ref();
    let players = Some(root)
        .filter(is_players)
        .or_else(|| d.dom.get_by_ref(root).and_then(|i| i.children().iter().copied().find(is_players)))
        .or_else(|| d.dom.descendants().find(|i| i.class.as_str() == "Players").map(|i| i.referent()))?;
    match d.prop(players, "LocalPlayer") {
        Some(Variant::Ref(r)) if !r.is_none() => Some(r),
        _ => None,
    }
}

fn in_mix(ctx: &mut Ctx, node: Ref, pin: &str) -> mlua::Result<Option<Buf>> {
    let srcs = ctx.inputs.get(&(node, pin.to_string())).cloned().unwrap_or_default();
    let mut bufs = Vec::new();
    for (s, sn) in srcs {
        if let Some(b) = output(ctx, s, &sn)? {
            bufs.push(b);
        }
    }
    Ok(dsp::mix(bufs.iter()))
}

fn output(ctx: &mut Ctx, node: Ref, pin: &str) -> mlua::Result<Option<Buf>> {
    let key = (node, pin.to_string());
    if let Some(b) = ctx.memo.get(&key) {
        return Ok(b.clone());
    }
    if !ctx.visiting.insert(node) {
        return Ok(None);
    }
    let lua = ctx.lua;
    let n = ctx.n;
    let (nodes, at) = (ctx.nodes, ctx.at);
    let class: std::borrow::Cow<str> = match at.get(&node) {
        Some(&i) => std::borrow::Cow::Borrowed(nodes[i].1.as_str()),
        None => std::borrow::Cow::Owned(class_of(world(lua)?.d(), node)),
    };
    let out = match class.as_ref() {
        "AudioPlayer" => {
            let w = world(lua)?;
            let m = media(lua)?;
            m.players.get(&node).and_then(|p| render_player(w.d(), node, p, n))
        }
        "AudioChannelMixer" => {
            let layout = dsp::layout(pe(world(lua)?.d(), node, "Layout", 1));
            let base = in_mix(ctx, node, "Input")?.map(|b| dsp::convert(&b, layout.len()));
            let mut any = base.is_some();
            let mut out = base.unwrap_or_else(|| dsp::silence(layout.len(), n));
            for pin in dsp::CHANNEL_PINS {
                let ch = dsp::pin_channel(pin).unwrap();
                if let Some(b) = in_mix(ctx, node, pin)? {
                    any = true;
                    if let Some(i) = layout.iter().position(|c| *c == ch) {
                        let mono = dsp::convert(&b, 1);
                        for (o, s) in out[i].iter_mut().zip(&mono[0]) {
                            *o += s;
                        }
                    }
                }
            }
            any.then_some(out)
        }
        "AudioChannelSplitter" => {
            let layout = dsp::layout(pe(world(lua)?.d(), node, "Layout", 1));
            in_mix(ctx, node, "Input")?.map(|b| {
                let conv = dsp::convert(&b, layout.len());
                if pin == "Output" {
                    conv
                } else {
                    let ch = dsp::pin_channel(pin);
                    match ch.and_then(|ch| layout.iter().position(|c| *c == ch)) {
                        Some(i) => vec![conv[i].clone()],
                        None => dsp::silence(1, n),
                    }
                }
            })
        }
        "AudioListener" => render_listener(ctx, node)?,
        "AudioWindSynthesizer" => {
            let (on, vol, profile) = {
                let w = world(lua)?;
                let d = w.d();
                (pb(d, node, "Enabled", true), pf(d, node, "Volume", 1.0), pe(d, node, "Profile", 0))
            };
            if on {
                let speed = {
                    let w = world(lua)?;
                    let d = w.d();
                    let ws = d.dom.descendants().find(|i| i.class.as_str() == "Workspace").map(|i| i.referent());
                    match ws.and_then(|ws| d.prop(ws, "GlobalWind")) {
                        Some(Variant::Vector3(v)) => (v.x * v.x + v.y * v.y + v.z * v.z).sqrt(),
                        _ => 0.0,
                    }
                };
                let mut m = media(lua)?;
                Some(m.wind.entry(node).or_default().render(n, speed, profile, vol))
            } else {
                None
            }
        }
        // No device / backend here (as Studio offline): nothing comes out.
        "AudioDeviceInput" | "AudioTextToSpeech" => None,
        // What Write() buffered, this block's share (see "stream pair").
        "AudioStreamWriter" => ctx.streams.get(&node).cloned(),
        // A VideoPlayer's soundtrack (Opus, media_video.rs) at its TimePosition.
        "VideoPlayer" => {
            let got = { let m = media(lua)?; misc::video_audio(&m, node) };
            match got {
                Some((pcm, pos)) => {
                    let w = world(lua)?;
                    let d = w.d();
                    let speed = pf(d, node, "PlaybackSpeed", 1.0).max(0.0) as f64;
                    let vol = pf(d, node, "Volume", 1.0);
                    Some(render_pcm(&pcm, pos, speed, vol, n))
                }
                None => None,
            }
        }
        c => {
            let side = if c == "AudioCompressor" { in_mix(ctx, node, "Sidechain")? } else { None };
            let has_tail = matches!(c, "AudioReverb" | "AudioEcho");
            match in_mix(ctx, node, "Input")? {
                Some(mut b) => {
                    let w = world(lua)?;
                    let mut m = media(lua)?;
                    if !m.fx.contains_key(&node) {
                        if let Some(fx) = dsp::Fx::new(c) {
                            m.fx.insert(node, fx);
                        }
                    }
                    let ch = b.len();
                    if let Some(fx) = m.fx.get_mut(&node) {
                        let p = NodeParams { d: w.d(), r: node, class: c };
                        fx.process(&p, &mut b, side.as_ref());
                    }
                    if has_tail {
                        let active = b
                            .iter()
                            .flat_map(|ch| ch.iter())
                            .any(|s| s.abs() > 1e-6);
                        if active {
                            m.fx_tail.insert(node, ch);
                        } else {
                            m.fx_tail.remove(&node);
                        }
                    }
                    Some(b)
                }
                None if has_tail => {
                    let tail_ch = media(lua)?.fx_tail.get(&node).copied();
                    if let Some(ch) = tail_ch {
                        let w = world(lua)?;
                        let mut m = media(lua)?;
                        let mut b = dsp::silence(ch, n);
                        if let Some(fx) = m.fx.get_mut(&node) {
                            let p = NodeParams { d: w.d(), r: node, class: c };
                            fx.process(&p, &mut b, side.as_ref());
                        }
                        let active = b
                            .iter()
                            .flat_map(|ch| ch.iter())
                            .any(|s| s.abs() > 1e-6);
                        if active {
                            Some(b)
                        } else {
                            m.fx_tail.remove(&node);
                            None
                        }
                    } else {
                        None
                    }
                }
                None => None,
            }
        }
    };
    ctx.visiting.remove(&node);
    ctx.memo.insert(key, out.clone());
    Ok(out)
}

fn frame_cached(ctx: &mut Ctx, r: Ref) -> mlua::Result<Option<Xform>> {
    if let Some(f) = ctx.frames.get(&r) {
        return Ok(*f);
    }
    let f = node_frame(ctx.lua, r, false)?;
    ctx.frames.insert(r, f);
    Ok(f)
}

/// What a listener hears: every emitter's input, attenuated
/// (GetAudibilityFor) and panned to stereo around the listener. A change of
/// gain or pan (the emitter or listener moved) glides across the block, as
/// Studio's mixer settles a jump within one block instead of stepping
/// (which clicks on every frame of a moving source).
fn render_listener(ctx: &mut Ctx, li: Ref) -> mlua::Result<Option<Buf>> {
    let lua = ctx.lua;
    let Some(fl) = frame_cached(ctx, li)? else { return Ok(None) };
    let mut out: Option<Buf> = None;
    let mut pairs = Vec::with_capacity(ctx.emitters.len());
    for &emitter in ctx.emitters {
        let audibility = audibility(lua, emitter, li)?;
        let Some(fe) = frame_cached(ctx, emitter)? else { continue };
        let at = mix::source_pos(world(lua)?.d(), emitter, &fe, fl.pos);
        pairs.push(acoustics::Pair { emitter, at, audibility });
    }
    let simulated = acoustics::step_listener(lua, li, fl.pos, &pairs, ctx.n as f32 / dsp::RATE)?;
    let mut send = if simulated { vec![0.0; ctx.n] } else { Vec::new() };
    for p in pairs {
        let (em, a) = (p.emitter, p.audibility);
        let heard = if simulated { acoustics::heard(lua, em, li)? } else { None };
        let target = if a > 0.0 {
            let to = p.at - fl.pos;
            // (the way in: around a corner the sound comes from the corner)
            let to = heard.map_or(to, |h| h.toward * to.length());
            let (pl, pr) = dsp::pan((fl.rot.transpose() * to).x, to.length());
            (a * pl, a * pr)
        } else {
            (0.0, 0.0)
        };
        let from = media(lua)?.pans.get(&(em, li)).copied();
        if target == (0.0, 0.0) && from.is_none_or(|f| f == (0.0, 0.0)) {
            media(lua)?.pans.remove(&(em, li));
            continue;
        }
        let Some(x) = in_mix(ctx, em, "Input")? else {
            media(lua)?.pans.remove(&(em, li));
            continue;
        };
        // A source that just started begins at its gain; one already heard glides.
        let from = from.unwrap_or(target);
        media(lua)?.pans.insert((em, li), target);
        let mut mono = dsp::convert(&x, 1).swap_remove(0);
        if let Some(h) = heard {
            if h.send > 0.0 {
                for (o, s) in send.iter_mut().zip(&mono) {
                    *o += s * h.send;
                }
            }
            acoustics::filter(lua, em, li, h.bands, &mut mono)?;
        }
        let o = out.get_or_insert_with(|| dsp::silence(2, ctx.n));
        let n = mono.len().max(1) as f32;
        for (i, s) in mono.iter().enumerate() {
            let k = (i + 1) as f32 / n;
            o[0][i] += s * (from.0 + (target.0 - from.0) * k);
            o[1][i] += s * (from.1 + (target.1 - from.1) * k);
        }
    }
    if simulated {
        acoustics::reverberate(lua, li, &send, &mut out)?;
    }
    Ok(out)
}
