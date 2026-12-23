use super::*;

// ------------------------------------------------------ emitters/listeners

/// The property a curve lives in (BinaryString, as Studio saves it).
fn curve_prop(angle: bool) -> &'static str {
    if angle { "AngleAttenuation" } else { "DistanceAttenuation" }
}

/// Studio's encoding (measured from a saved place): a 0 byte, then
/// (key, value) pairs as little-endian f32. Empty curve = the 0 byte alone.
pub fn encode_curve(pts: &[(f32, f32)]) -> Vec<u8> {
    let mut b = Vec::with_capacity(1 + pts.len() * 8);
    b.push(0);
    for (k, v) in pts {
        b.extend_from_slice(&k.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

pub fn decode_curve(b: &[u8]) -> Vec<(f32, f32)> {
    let mut pts: Vec<(f32, f32)> = b
        .get(1..)
        .unwrap_or(&[])
        .chunks_exact(8)
        .map(|c| (f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]])))
        .filter(|(k, v)| k.is_finite() && v.is_finite())
        .collect();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    pts
}

/// An emitter's / listener's curve, from the instance (set by a script or
/// loaded from a file).
pub(super) fn curve(d: &Document, r: Ref, angle: bool) -> Vec<(f32, f32)> {
    match d.prop(r, curve_prop(angle)) {
        Some(Variant::BinaryString(b)) => decode_curve(AsRef::<[u8]>::as_ref(&b)),
        Some(Variant::String(s)) => decode_curve(s.as_bytes()),
        _ => Vec::new(),
    }
}

pub(super) fn get_curve(lua: &Lua, r: Ref, angle: bool) -> mlua::Result<MultiValue> {
    let pts = curve(world(lua)?.d(), r, angle);
    let t = lua.create_table()?;
    for (k, v) in pts {
        t.raw_set(k as f64, v as f64)?;
    }
    Ok(one(Value::Table(t)))
}

pub(super) fn set_curve(lua: &Lua, r: Ref, class: &str, name: &str, args: &MultiValue) -> mlua::Result<MultiValue> {
    let angle = name == "SetAngleAttenuation";
    // (at most 400 entries in either curve, counted as given: REE
    // audio_attenuation "size 401 false false")
    const MAX_POINTS: usize = 400;
    // Anything not a table (nil, a number, nothing) sets no points: the
    // curve clears without an error (REE audio_attenuation "set nil ok(0)",
    // then "get is a copy ok(1) #0").
    let t = match arg(args, 1) {
        Value::Table(t) => t,
        _ => lua.create_table()?,
    };
    let parse_num = |v: &Value| -> Option<f64> {
        match v {
            Value::Number(n) => Some(*n),
            Value::Integer(i) => Some(*i as f64),
            Value::String(s) => s.to_str().ok().and_then(|t| t.trim().parse::<f64>().ok()),
            _ => None,
        }
    };
    // (written key, clamped key, value)
    let mut given: Vec<(f64, f32, f32)> = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let k = parse_num(&k).ok_or_else(|| rt_err(format!("{class}:{name}: numeric key expected.")))?;
        let v = parse_num(&v).ok_or_else(|| rt_err(format!("{class}:{name}: numeric value expected.")))?;
        let key = if k.is_nan() {
            0.0f32
        } else if angle {
            (k as f32).clamp(0.0, 180.0)
        } else if k.is_infinite() {
            if k.is_sign_positive() { f32::MAX } else { 0.0 }
        } else {
            (k as f32).clamp(0.0, f32::MAX)
        };
        let v = if v.is_nan() { 0.0f32 } else { (v as f32).clamp(0.0, 1.0) };
        given.push((if k.is_nan() { 0.0 } else { k }, key, v));
    }
    if given.len() > MAX_POINTS {
        return Err(rt_err(format!("{class}:{name} called with too many points")));
    }
    // Keys clamped together keep the value of the largest written one (REE
    // audio_attenuation "three past 180 180=0.2", "two negatives 0=0.2").
    given.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(given.len());
    for (_, k, v) in given {
        match pts.iter_mut().find(|p| p.0 == k) {
            Some(p) => p.1 = v,
            None => pts.push((k, v)),
        }
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Into the instance (saved with the place, replicated), without a
    // Changed signal: the property is RobloxSecurity.
    let name = curve_prop(angle);
    let mut w = world(lua)?;
    if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
        i.properties.insert(ustr(name), Variant::BinaryString(encode_curve(&pts).into()));
    }
    w.dm().mark_prop(r, ustr(name));
    w.record(RepOp::Prop(r, name.to_string()));
    Ok(MultiValue::new())
}

/// World frame an emitter / listener sounds from (PositionType Parent or
/// Instance → PositionInstance): a part, attachment, camera or model.
/// `by_parent`: the parent's frame whatever PositionType says, as
/// GetAudibilityFor reads it (REE audio_attenuation "instance spot next
/// frame 0.4", "instance nil next frame 0.4").
pub(super) fn node_frame(lua: &Lua, r: Ref, by_parent: bool) -> mlua::Result<Option<Xform>> {
    let target = {
        let w = world(lua)?;
        let d = w.d();
        if !in_dm(d, r) {
            return Ok(None);
        }
        if !by_parent && pe(d, r, "PositionType", 0) == 1 {
            pref(d, r, "PositionInstance")
        } else {
            d.dom.get_by_ref(r).map(|i| i.parent()).filter(|p| !p.is_none())
        }
    };
    let Some(t) = target else { return Ok(None) };
    let class = class_of(world(lua)?.d(), t);
    let is = |b: &str| roblox_editor_core::doc::is_a(&class, b);
    Ok(if is("BasePart") {
        Some(part_xform(lua, t)?)
    } else if class == "Attachment" {
        let (local, part) = attachment_frames(lua, t)?;
        Some(compose(&part, &local))
    } else if class == "Camera" {
        match world(lua)?.d().prop(t, "CFrame") {
            Some(Variant::CFrame(cf)) => Some(Xform::from_cframe(&cf)),
            _ => None,
        }
    } else if is("Model") {
        let w = world(lua)?;
        Some(model_pivot(&w, t))
    } else {
        None
    })
}

/// AudioEmitter / AudioListener:GetWorldCFrame() -> CFrame?: where it is
/// heard from or hears (PositionType's frame), nil without a place.
pub(super) fn world_cframe(lua: &Lua, this: Ref) -> mlua::Result<MultiValue> {
    Ok(one(match node_frame(lua, this, false)? {
        Some(x) => mlua::IntoLua::into_lua(crate::ltypes::LCFrame(x), lua)?,
        None => Value::Nil,
    }))
}

fn look(x: &Xform) -> glam::Vec3 {
    -x.rot.z_axis
}

fn angle_between(a: glam::Vec3, b: glam::Vec3) -> f32 {
    let (a, b) = (a.normalize_or_zero(), b.normalize_or_zero());
    if a == glam::Vec3::ZERO || b == glam::Vec3::ZERO {
        return 0.0;
    }
    a.dot(b).clamp(-1.0, 1.0).acos().to_degrees()
}

/// GetAudibilityFor's emitter / listener frames as the frame's audio step
/// sees them: the first read after a physics step takes them and they hold
/// until the next Stepped (`audio_new_step`) — REE audio_attenuation "[0]
/// moved to 20, same frame 0.4", "phases write 40 0.2 | heartbeat 0.2 |
/// render 0.2 | stepped 0.1".
#[derive(Default)]
pub struct AudioFrames(rustc_hash::FxHashMap<Ref, Option<Xform>>);

/// A physics step begins: the audio frames are read again.
pub fn audio_new_step(lua: &Lua) {
    if let Some(mut f) = lua.app_data_mut::<AudioFrames>() {
        f.0.clear();
    }
}

fn step_frame(lua: &Lua, r: Ref) -> mlua::Result<Option<Xform>> {
    // (out of the DataModel answers at once: "emitter in a parentless part 0")
    if !in_dm(world(lua)?.d(), r) {
        return Ok(None);
    }
    if let Some(f) = lua.app_data_ref::<AudioFrames>().and_then(|f| f.0.get(&r).cloned()) {
        return Ok(f);
    }
    let f = node_frame(lua, r, true)?;
    if lua.app_data_ref::<AudioFrames>().is_none() {
        lua.set_app_data(AudioFrames::default());
    }
    if let Some(mut c) = lua.app_data_mut::<AudioFrames>() {
        c.0.insert(r, f.clone());
    }
    Ok(f)
}

/// Where an emitter with this frame is heard from at `ear`: with
/// SoundService.VolumetricAudio, the nearest point of the part it is on.
pub(super) fn source_pos(d: &Document, em: Ref, frame: &Xform, ear: glam::Vec3) -> glam::Vec3 {
    if !crate::audio_scene::volumetric(d) {
        return frame.pos;
    }
    let on = if pe(d, em, "PositionType", 0) == 1 { pref(d, em, "PositionInstance") } else { d.dom.get_by_ref(em).map(|i| i.parent()) };
    match on {
        Some(p) if roblox_editor_core::doc::is_a(&class_of(d, p), "BasePart") => crate::audio_scene::nearest_in(d, p, frame, ear),
        _ => frame.pos,
    }
}

/// The gain of both distance curves at `dist`.
pub(super) fn range_gain(d: &Document, em: Ref, li: Ref, dist: f32) -> f32 {
    let mode = pe(d, em, "DistanceAttenuationMode", 0);
    let bounds = prange(d, em, "DistanceAttenuationBounds", (4.0, 10000.0));
    let heard = curve(d, li, false);
    let ear = if heard.is_empty() { 1.0 } else { dsp::interp(&heard, dist) };
    dsp::distance_gain(mode, &curve(d, em, false), bounds, dist) * ear
}

/// GetAudibilityFor: emitter distance·angle curves × listener distance·angle
/// curves (empty listener curves are 1), 0 across interaction groups or
/// when either has no position.
pub(super) fn audibility(lua: &Lua, em: Ref, li: Ref) -> mlua::Result<f32> {
    let (ge, gl) = {
        let w = world(lua)?;
        (pstr(w.d(), em, "AudioInteractionGroup"), pstr(w.d(), li, "AudioInteractionGroup"))
    };
    if ge != gl {
        return Ok(0.0);
    }
    let (Some(fe), Some(fl)) = (step_frame(lua, em)?, step_frame(lua, li)?) else {
        return Ok(0.0);
    };
    let w = world(lua)?;
    let delta = fl.pos - source_pos(w.d(), em, &fe, fl.pos);
    let dist = delta.length();
    let curve = |r: Ref, a: bool| curve(w.d(), r, a);
    let range = range_gain(w.d(), em, li, dist);
    let ea = { let c = curve(em, true); if c.is_empty() { 1.0 } else { dsp::interp(&c, angle_between(look(&fe), delta)) } };
    let la = { let c = curve(li, true); if c.is_empty() { 1.0 } else { dsp::interp(&c, angle_between(look(&fl), -delta)) } };
    Ok(range * ea * la)
}

pub(super) fn audibility_call(lua: &Lua, this: Ref, class: &str, args: &MultiValue) -> mlua::Result<MultiValue> {
    let other_class = if class == "AudioEmitter" { "AudioListener" } else { "AudioEmitter" };
    let o = opt_inst(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
    let oc = class_of(world(lua)?.d(), o);
    if oc != other_class {
        return Err(rt_err(format!("Unable to cast {oc} to {other_class}")));
    }
    let (em, li) = if class == "AudioEmitter" { (this, o) } else { (o, this) };
    Ok(one(Value::Number(audibility(lua, em, li)? as f64)))
}

pub(super) fn interacting(lua: &Lua, this: Ref, emitter: bool) -> mlua::Result<MultiValue> {
    refresh(lua, true)?;
    let want = if emitter { "AudioListener" } else { "AudioEmitter" };
    let others: Vec<Ref> = media(lua)?.nodes.iter().filter(|(_, c)| c == want).map(|(r, _)| *r).collect();
    let mut out = Vec::new();
    for o in others {
        let (em, li) = if emitter { (this, o) } else { (o, this) };
        if audibility(lua, em, li)? > 0.0 {
            out.push(o);
        }
    }
    Ok(one(Value::Table(list(lua, out)?)))
}

// ---------------------------------------------------------------- analyzer

pub(super) fn get_spectrum(lua: &Lua, r: Ref) -> mlua::Result<MultiValue> {
    let (enabled, win) = {
        let w = world(lua)?;
        if w.side == Side::Server {
            return Ok(one(Value::Table(lua.create_table()?)));
        }
        (pb(w.d(), r, "SpectrumEnabled", true), dsp::window_samples(pe(w.d(), r, "WindowSize", 1)))
    };
    let spec = {
        let mut m = media(lua)?;
        let a = m.analyzers.entry(r).or_default();
        if enabled && a.active {
            a.spectrum = dsp::spectrum(&a.ring, win);
        } else if !a.active {
            a.spectrum.clear();
        }
        a.spectrum.clone()
    };
    let t = lua.create_table_with_capacity(spec.len(), 0)?;
    for (i, v) in spec.iter().enumerate() {
        t.raw_set(i + 1, *v as f64)?;
    }
    Ok(one(Value::Table(t)))
}

// ------------------------------------------------------------- stream pair
//
// AudioStreamWriter / AudioStreamReader:
// - Write(audioBuffer) / Read(into) / Peek(into) take an array of Luau
//   buffers, one per channel of Layout, and return the frames moved. Samples
//   are little-endian f32 at 48 kHz (the graph's native rate).
// - The writer's ring buffer is bounded by WindowSize and Write refuses what
//   does not fit; Space() returns the remaining frame capacity. Each rendered
//   block drains up to the block length from every writer in the DataModel,
//   wired or not.
// - The reader accumulates what reaches its Input (dropping oldest frames when
//   full); Read removes frames, Peek observes them non-destructively.

/// Channels of a stream node's Layout (Mono by default).
pub(super) fn stream_chans(d: &Document, r: Ref) -> usize {
    dsp::layout(pe(d, r, "Layout", 0)).len()
}

/// Frames a stream node's ring buffer holds.
pub(super) fn stream_capacity(d: &Document, r: Ref) -> usize {
    dsp::window_samples(pe(d, r, "WindowSize", 0))
}

/// Argument 1: an array of buffers, exactly one per channel of Layout.
fn stream_buffers(args: &MultiValue, who: &str, chans: usize) -> mlua::Result<Vec<mlua::Buffer>> {
    let Value::Table(t) = arg(args, 1) else { return Err(rt_err("Argument 1 missing or nil")) };
    let mut out = Vec::new();
    for v in t.sequence_values::<Value>() {
        match v? {
            Value::Buffer(b) => out.push(b),
            v => return Err(rt_err(format!("{who}: buffer expected, got {}", v.type_name()))),
        }
    }
    if out.len() != chans {
        return Err(rt_err(format!("{who}: expected {chans} buffer(s), one per channel of Layout, got {}", out.len())));
    }
    Ok(out)
}

pub(super) fn stream_write(lua: &Lua, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    let (chans, cap) = {
        let w = world(lua)?;
        (stream_chans(w.d(), r), stream_capacity(w.d(), r))
    };
    let bufs = stream_buffers(args, "AudioStreamWriter:Write", chans)?;
    let data: Vec<Vec<u8>> = bufs.iter().map(|b| b.to_vec()).collect();
    let frames = data.iter().map(|b| b.len() / 4).min().unwrap_or(0);
    let mut m = media(lua)?;
    let q = m.writers.entry(r).or_default();
    if q.len() != chans {
        *q = vec![VecDeque::new(); chans];
    }
    let k = frames.min(cap.saturating_sub(q[0].len()));
    for (c, b) in q.iter_mut().zip(&data) {
        c.extend(b[..k * 4].chunks_exact(4).map(|x| f32::from_le_bytes([x[0], x[1], x[2], x[3]])));
    }
    Ok(one(crate::lua_int(k as i64)))
}

pub(super) fn stream_space(lua: &Lua, r: Ref) -> mlua::Result<MultiValue> {
    let cap = stream_capacity(world(lua)?.d(), r);
    let used = media(lua)?.writers.get(&r).and_then(|q| q.first()).map_or(0, |c| c.len());
    Ok(one(crate::lua_int(cap.saturating_sub(used) as i64)))
}

pub(super) fn stream_read(lua: &Lua, r: Ref, args: &MultiValue, consume: bool) -> mlua::Result<MultiValue> {
    let chans = stream_chans(world(lua)?.d(), r);
    let who = if consume { "AudioStreamReader:Read" } else { "AudioStreamReader:Peek" };
    let bufs = stream_buffers(args, who, chans)?;
    let frames = bufs.iter().map(|b| b.len() / 4).min().unwrap_or(0);
    let block: Buf = {
        let mut m = media(lua)?;
        match m.readers.get_mut(&r) {
            Some(q) if q.len() == chans => {
                let k = frames.min(q[0].len());
                if consume {
                    q.iter_mut().map(|c| c.drain(..k).collect()).collect()
                } else {
                    q.iter().map(|c| c.iter().take(k).copied().collect()).collect()
                }
            }
            _ => Vec::new(),
        }
    };
    for (b, c) in bufs.iter().zip(&block) {
        let bytes: Vec<u8> = c.iter().flat_map(|x| x.to_le_bytes()).collect();
        b.write_bytes(0, &bytes);
    }
    Ok(one(crate::lua_int(block.first().map_or(0, |c| c.len()) as i64)))
}

/// This block's frames from every writer in the DataModel (up to `n` each),
/// taken out of their rings: the engine consumes them whether or not
/// anything is wired to the writer.
pub(super) fn take_writer_blocks(lua: &Lua, n: usize) -> mlua::Result<HashMap<Ref, Buf>> {
    let w = world(lua)?;
    let d = w.d();
    let mut m = media(lua)?;
    m.writers.retain(|r, _| d.exists(*r));
    m.readers.retain(|r, _| d.exists(*r));
    let mut out = HashMap::new();
    for (r, q) in m.writers.iter_mut() {
        let k = q.first().map_or(0, |c| c.len()).min(n);
        if k > 0 && in_dm(d, *r) {
            out.insert(*r, q.iter_mut().map(|c| c.drain(..k).collect()).collect());
        }
    }
    Ok(out)
}

pub(super) fn gain_at(lua: &Lua, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    let f = crate::ltypes::num(&arg(args, 1)).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
    let w = world(lua)?;
    let d = w.d();
    let g = dsp::filter_gain_at(
        pe(d, r, "FilterType", 0),
        pf(d, r, "Frequency", 2000.0),
        pf(d, r, "Q", 0.707),
        pf(d, r, "Gain", 0.0),
        f as f32,
    );
    Ok(one(Value::Number(g as f64)))
}

// ------------------------------------------------------------ device input

pub(super) fn get_access(lua: &Lua, r: Ref) -> mlua::Result<MultiValue> {
    let l = media(lua)?.access.get(&r).cloned().unwrap_or_default();
    Ok(one(Value::Table(lua.create_sequence_from(l)?)))
}

pub(super) fn set_access(lua: &Lua, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    let t = match arg(args, 1) {
        Value::Table(t) => t,
        v => {
            let ty = match v {
                Value::Number(_) | Value::Integer(_) => "double",
                Value::String(_) => "string",
                Value::Boolean(_) => "bool",
                Value::Nil => "nil",
                _ => v.type_name(),
            };
            return Err(rt_err(format!("Unable to cast {ty} to Array")));
        }
    };
    // Studio keeps the numbers (rounded), drops anything else.
    let mut ids: Vec<i64> = Vec::new();
    for v in t.sequence_values::<Value>() {
        if let Some(n) = match v? {
            Value::Number(n) => Some(n.round() as i64),
            Value::Integer(i) => Some(i as i64),
            _ => None,
        } {
            if !ids.contains(&n) {
                ids.push(n);
            }
        }
    }
    media(lua)?.access.insert(r, ids);
    Ok(MultiValue::new())
}
