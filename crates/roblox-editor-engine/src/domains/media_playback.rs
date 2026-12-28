use super::*;

// ----------------------------------------------------------------- players

pub(super) fn ensure_player(lua: &Lua, r: Ref) -> mlua::Result<()> {
    let settled = media(lua)?.players.get(&r).map(|p| (p.pcm.is_some() || p.loading.is_some(), p.failed));
    match settled {
        None => {
            media(lua)?.players.insert(r, PlayerState::default());
            // A player from a file or a Clone: its asset loads now (once in
            // the DataModel).
            asset_changed(lua, r)?;
        }
        // Outside the DataModel (a fresh Clone read before it was
        // parented, or one that came in): it loads once it gets there, a
        // cached asset too ready from a later frame, and AutoPlay plays from
        // then (REE audio_player "autoplay in: ready false playing true len
        // 0").
        Some((false, false)) if in_dm(world(lua)?.d(), r) => {
            let defer = !asset_held(lua, r)?;
            asset_changed_opts(lua, r, defer)?;
            let started = media(lua)?.players.get(&r).is_some_and(|p| p.loading.is_some() && !p.playing && !p.from_server);
            if started && pb(world(lua)?.d(), r, "AutoPlay", false) {
                set_playing(lua, r, true)?;
            }
        }
        // Out of the DataModel its asset unloads, though it plays on (REE
        // audio_player "played then out: ready false playing true len 0").
        Some((true, _)) if !in_dm(world(lua)?.d(), r) => {
            let had = media(lua)?.players.get_mut(&r).is_some_and(|p| {
                p.loading = None;
                p.pcm.take().is_some()
            });
            if had {
                store_prop(lua, r, "IsReady", Variant::Bool(false))?;
                store_prop(lua, r, "TimeLength", Variant::Float64(0.0))?;
            }
        }
        Some(_) => {}
    }
    Ok(())
}

/// Whether another instance in the DataModel holds `r`'s asset: a Sound
/// with it as its SoundId or an AudioPlayer that has it or is loading it.
/// Then `r` is ready as it comes in (REE audio_player "with a Sound holding
/// it: ready true playing false len 10"); else its load takes a frame.
fn asset_held(lua: &Lua, r: Ref) -> mlua::Result<bool> {
    let w = world(lua)?;
    let d = w.d();
    let a = pstr(d, r, "Asset");
    let id = if a.is_empty() { pstr(d, r, "AudioContent") } else { a };
    if id.trim().is_empty() {
        return Ok(false);
    }
    let m = media(lua)?;
    let live = |o: Ref| o != r && d.exists(o) && in_dm(d, o);
    Ok(m.players.iter().any(|(&o, p)| (p.pcm.is_some() || p.loading.is_some()) && p.asset == id && live(o))
        || m.sound_assets.iter().any(|(&s, a)| *a == id && live(s)))
}

fn asset_changed(lua: &Lua, r: Ref) -> mlua::Result<()> {
    asset_changed_opts(lua, r, false)
}

pub(super) fn asset_changed_opts(lua: &Lua, r: Ref, force_defer: bool) -> mlua::Result<()> {
    let (id, auto_load, inside) = {
        let w = world(lua)?;
        let d = w.d();
        let a = pstr(d, r, "Asset");
        let id = if a.is_empty() { pstr(d, r, "AudioContent") } else { a };
        (id, pb(d, r, "AutoLoad", true), in_dm(d, r))
    };
    let (changed, is_playing) = {
        let mut m = media(lua)?;
        let p = m.players.entry(r).or_default();
        let playing = p.playing;
        if p.asset == id && (p.pcm.is_some() || p.loading.is_some() || p.failed) {
            (false, playing)
        } else {
            let had = p.pcm.is_some();
            p.asset = id.clone();
            p.pcm = None;
            p.loading = None;
            p.failed = false;
            (had, playing)
        }
    };
    if changed {
        store_prop(lua, r, "IsReady", Variant::Bool(false))?;
        store_prop(lua, r, "TimeLength", Variant::Float64(0.0))?;
    }
    if id.trim().is_empty() || !inside || (!auto_load && !is_playing) {
        return Ok(());
    }
    let got = match start_load(&id, false) {
        Got::Ready(p) if force_defer => Got::Pending(Load::NextFrame(p)),
        other => other,
    };
    finish_load(lua, r, got)
}

pub(super) fn finish_load(lua: &Lua, r: Ref, got: Got) -> mlua::Result<()> {
    match got {
        Got::Ready(pcm) => {
            let len = pcm.len_secs();
            let autoplay = {
                let mut m = media(lua)?;
                let Some(p) = m.players.get_mut(&r) else { return Ok(()) };
                p.pcm = Some(pcm);
                p.loading = None;
                !p.playing && !p.from_server
            };
            store_prop(lua, r, "IsReady", Variant::Bool(true))?;
            store_prop(lua, r, "TimeLength", Variant::Float64(len))?;
            let auto = autoplay && pb(world(lua)?.d(), r, "AutoPlay", false);
            if auto {
                set_playing(lua, r, true)?;
            }
        }
        Got::Pending(l) => {
            if let Some(p) = media(lua)?.players.get_mut(&r) {
                p.loading = Some(l);
            }
        }
        Got::Failed(e) => {
            let id = {
                let mut m = media(lua)?;
                let Some(p) = m.players.get_mut(&r) else { return Ok(()) };
                p.failed = true;
                p.loading = None;
                p.asset.clone()
            };
            world(lua)?.output.push((Level::Warn, format!("Failed to load sound {id}: {e}")));
        }
    }
    Ok(())
}

pub(super) fn set_playing(lua: &Lua, r: Ref, on: bool) -> mlua::Result<()> {
    let was_playing = {
        let mut m = media(lua)?;
        let p = m.players.entry(r).or_default();
        let prev = p.playing;
        p.playing = on;
        if on && p.reset_next {
            p.reset_next = false;
        }
        prev
    };
    if on {
        // Starting at or past the end goes back to the start; starting below
        // PlaybackRegion.Min is snapped on the next mixer step (Studio keeps
        // TimePosition unchanged synchronously inside Play()).
        let (start, end) = {
            let w = world(lua)?;
            let m = media(lua)?;
            region(w.d(), r, m.players.get(&r).and_then(|p| p.pcm.as_ref()).map(|p| p.len_secs()))
        };
        if let Some(p) = media(lua)?.players.get_mut(&r) {
            if p.pcm.is_some() && p.pos >= end {
                p.pos = start;
            }
        }
        let need_load = media(lua)?
            .players
            .get(&r)
            .is_some_and(|p| p.pcm.is_none() && p.loading.is_none() && !p.failed);
        if need_load {
            asset_changed_opts(lua, r, true)?;
        }
    }
    if was_playing == on {
        return Ok(());
    }
    let mut w = world(lua)?;
    if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
        i.properties.insert(ustr("IsPlaying"), Variant::Bool(on));
    }
    w.dm().mark_prop(r, ustr("IsPlaying"));
    w.record(RepOp::Prop(r, "IsPlaying".into()));
    let name = Value::String(lua.create_string("IsPlaying")?);
    w.fire(r, "Changed", vec![name]);
    w.fire(r, "Changed:IsPlaying", vec![]);
    Ok(())
}

/// The server's Play, Pause, Stop or TimePosition of a player on a client:
/// they replicate (create.roblox.com/docs/reference/engine/classes/AudioPlayer
/// "IsPlaying … replicates", Play "Replicates from server to client";
/// VideoPlayer alike). False: another property, stored as it comes.
pub(crate) fn transport_from_server(lua: &Lua, r: Ref, name: &str, value: &Variant) -> mlua::Result<bool> {
    if !matches!(name, "IsPlaying" | "Playing" | "TimePosition") {
        return Ok(false);
    }
    let Some(class) = world(lua)?.d().class_of(r) else { return Ok(false) };
    match (class.as_str(), name, value) {
        ("AudioPlayer", "IsPlaying", Variant::Bool(on)) => {
            ensure_player(lua, r)?;
            set_playing(lua, r, *on)?;
        }
        ("VideoPlayer", "IsPlaying", Variant::Bool(on)) | ("VideoFrame", "Playing", Variant::Bool(on)) => {
            misc::video_call(lua, r, &class, if *on { "Play" } else { "Pause" })?;
        }
        ("AudioPlayer" | "VideoPlayer" | "VideoFrame", "TimePosition", Variant::Float64(at)) => {
            crate::runtime::newindex(lua, r, name, Value::Number(*at))?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// A player that came to a client from the server: it plays if the server's
/// does.
pub(crate) fn player_from_server(lua: &Lua, r: Ref, class: &str) -> mlua::Result<()> {
    if class == "AudioPlayer" {
        media(lua)?.players.entry(r).or_default().from_server = true;
    }
    let key = if class == "VideoFrame" { "Playing" } else { "IsPlaying" };
    let on = Variant::Bool(true);
    if world(lua)?.d().prop(r, key).as_ref() == Some(&on) {
        transport_from_server(lua, r, key, &on)?;
    }
    Ok(())
}

/// PlaybackRegion clamped to the asset.
pub(super) fn region(d: &Document, r: Ref, len: Option<f64>) -> (f64, f64) {
    let len = len.unwrap_or(f64::INFINITY);
    let (a, b) = prange(d, r, "PlaybackRegion", (0.0, 60000.0));
    let (a, b) = ((a as f64).clamp(0.0, len), (b as f64).clamp(0.0, len));
    if b <= a { (0.0, len) } else { (a, b) }
}

pub(super) fn loop_region(d: &Document, r: Ref, play: (f64, f64)) -> (f64, f64) {
    let (a, b) = prange(d, r, "LoopRegion", (0.0, 60000.0));
    let (a, b) = ((a as f64).clamp(play.0, play.1), (b as f64).clamp(play.0, play.1));
    if b <= a { play } else { (a, b) }
}

pub(super) fn player_play(lua: &Lua, r: Ref, play: bool, args: &MultiValue) -> mlua::Result<MultiValue> {
    if args.len() > 1 && !matches!(arg(args, 1), Value::Nil) {
        if world(lua)?.side == Side::Server {
            return Err(rt_err(format!(
                "AudioPlayer:{}(atTime) cannot be used on the server",
                if play { "Play" } else { "Stop" }
            )));
        }
    }
    ensure_player(lua, r)?;
    // A time ahead on the mixer clock takes an action id (one count a
    // session, from 0) and Cancel can take it back; a Play plays from the
    // call all the same, a Stop waits for its time. A time not ahead acts
    // now and takes no id (REE audio_mixer "play ahead true 0 true",
    // "played from the call true true", "play past ok nil true").
    if let Some(at) = crate::ltypes::num(&arg(args, 1)) {
        if at > mixer_now(lua)? {
            if play {
                set_playing(lua, r, true)?;
            }
            let mut m = media(lua)?;
            let id = m.next_action;
            m.next_action += 1;
            m.actions.push(Action { id, target: r, play, at });
            return Ok(one(crate::lua_int(id)));
        }
    }
    set_playing(lua, r, play)?;
    Ok(one(Value::Nil))
}

/// SoundService:GetMixerTime: the mixer's clock in whole 1,024-sample blocks
/// at 48 kHz, less 2^32. It reads the clock os.clock does, so it moves
/// within a frame, with a script's time on the simulated clock (REE
/// audio_mixer "seconds in 0..1e6 true", "by whole blocks true", "moves
/// within a frame true").
pub(super) fn mixer_now(lua: &Lua) -> mlua::Result<f64> {
    const BLOCK: f64 = 1024.0 / 48000.0;
    let secs: f64 = lua.globals().get::<Table>("os")?.get::<Function>("clock")?.call(())?;
    Ok((secs / BLOCK).floor() * BLOCK - 4_294_967_296.0)
}

pub(super) fn cancel(lua: &Lua, args: &MultiValue) -> mlua::Result<MultiValue> {
    let id = crate::ltypes::num(&arg(args, 1)).map(|n| n as i64);
    let mut m = media(lua)?;
    let before = m.actions.len();
    if let Some(id) = id {
        m.actions.retain(|a| a.id != id);
    }
    Ok(one(Value::Boolean(m.actions.len() != before)))
}

/// GetWaveformAsync(timeRange, samples): the asset's samples at evenly spaced
/// times over the range (clamped to the asset), at most 8192 (Studio). Not
/// loaded yet: an empty table.
pub(super) fn waveform(lua: &Lua, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    ensure_player(lua, r)?;
    let range = opt_ud::<crate::ltypes::LNumberRange>(&arg(args, 1))
        .ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
    let n = crate::ltypes::num(&arg(args, 2)).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
    let n = (n.max(0.0) as usize).min(8192);
    let pcm = media(lua)?.players.get(&r).and_then(|p| p.pcm.clone());
    let t = lua.create_table()?;
    if let Some(p) = pcm {
        let len = p.len_secs();
        let a = (range.min as f64).clamp(0.0, len);
        let b = (range.max as f64).clamp(0.0, len);
        for i in 0..n {
            let at = a + (b - a) * i as f64 / n as f64;
            let k = ((at * p.rate as f64) as usize).min(p.chans[0].len().saturating_sub(1));
            let s = p.chans.iter().map(|c| c.get(k).copied().unwrap_or(0.0)).sum::<f32>() / p.chans.len() as f32;
            t.raw_set(i + 1, s as f64)?;
        }
    }
    Ok(one(Value::Table(t)))
}

/// Renders `n` frames of a player from `pos` (loop / region aware).
pub(super) fn render_player(d: &Document, r: Ref, p: &PlayerState, n: usize) -> Option<Buf> {
    if !p.playing {
        return None;
    }
    let pcm = p.pcm.as_ref()?;
    let len = pcm.len_secs();
    let speed = pd(d, r, "PlaybackSpeed", 1.0).max(0.0);
    let vol = pf(d, r, "Volume", 1.0);
    let looping = pb(d, r, "Looping", false);
    let play = region(d, r, Some(len));
    let lr = loop_region(d, r, play);
    let mut out = dsp::silence(pcm.chans.len(), n);
    let mut t = p.pos.max(play.0);
    let step = speed / dsp::RATE as f64;
    let rate = pcm.rate as f64;
    let frames = pcm.chans[0].len();
    for i in 0..n {
        if looping && t >= lr.1 {
            t = lr.0 + (t - lr.1) % (lr.1 - lr.0).max(1e-6);
        } else if !looping && t >= play.1 {
            break;
        }
        let x = t * rate;
        let k = x as usize;
        let f = (x - k as f64) as f32;
        if k + 1 >= frames {
            if k < frames {
                for (c, o) in out.iter_mut().enumerate() {
                    o[i] = pcm.chans[c][k] * vol;
                }
            }
        } else {
            for (c, o) in out.iter_mut().enumerate() {
                let s = &pcm.chans[c];
                o[i] = (s[k] * (1.0 - f) + s[k + 1] * f) * vol;
            }
        }
        t += step;
    }
    Some(out)
}

/// `n` frames of decoded audio from `pos` (linear interpolation; silence past the end).
pub(super) fn render_pcm(pcm: &Pcm, pos: f64, speed: f64, vol: f32, n: usize) -> Buf {
    let mut out = dsp::silence(pcm.chans.len(), n);
    let frames = pcm.chans.first().map_or(0, |c| c.len());
    let step = speed / dsp::RATE as f64;
    for i in 0..n {
        let x = (pos + step * i as f64) * pcm.rate as f64;
        let k = x as usize;
        if k + 1 >= frames {
            break;
        }
        let f = (x - k as f64) as f32;
        for (c, o) in out.iter_mut().enumerate() {
            let s = &pcm.chans[c];
            o[i] = (s[k] * (1.0 - f) + s[k + 1] * f) * vol;
        }
    }
    out
}

/// Sound.PlaybackLoudness: 1000 × the source's RMS around TimePosition
/// (Studio: independent of Volume; 0 when not playing).
pub(super) fn sound_loudness(lua: &Lua, r: Ref) -> mlua::Result<f64> {
    let (playing, pos, id) = {
        let w = world(lua)?;
        (
            w.input.sound_playing.contains(&r),
            w.input.sound_pos.get(&r).copied().unwrap_or(0.0),
            pstr(w.d(), r, "SoundId"),
        )
    };
    if !playing {
        return Ok(0.0);
    }
    let pcm = match pcm_cached(&id) {
        Some(p) => p,
        None => {
            if !id.trim().is_empty() {
                media(lua)?.loudness_loads.entry(id).or_insert(None);
            }
            return Ok(0.0);
        }
    };
    let k = (pos * pcm.rate as f64) as usize;
    let win = 1024usize;
    let a = k.saturating_sub(win);
    let (mut sum, mut cnt) = (0f64, 0usize);
    for c in &pcm.chans {
        for &x in &c[a.min(c.len())..k.min(c.len())] {
            sum += (x as f64) * (x as f64);
            cnt += 1;
        }
    }
    Ok(if cnt == 0 { 0.0 } else { 1000.0 * (sum / cnt as f64).sqrt() })
}
