use super::*;

// ------------------------------------------------------------------ wiring

pub(super) fn pin_list(lua: &Lua, r: Ref, class: &str, input: bool) -> mlua::Result<MultiValue> {
    let (i, o) = pins(class);
    let t = lua.create_sequence_from(if input { i } else { o }.iter().copied())?;
    Ok(one(Value::Table(t)))
}

pub(super) fn set_wire_prop(lua: &Lua, r: Ref, key: &str, value: &Value) -> mlua::Result<()> {
    let v = match key {
        "SourceInstance" | "TargetInstance" => match value {
            Value::Nil => Variant::Ref(Ref::none()),
            v => match opt_inst(v) {
                Some(x) => {
                    let ok_cls = world(lua)
                        .ok()
                        .map(|w| class_of(w.d(), x))
                        .is_some_and(|c| WIRABLE.contains(&c.as_str()));
                    if ok_cls {
                        Variant::Ref(x)
                    } else {
                        Variant::Ref(Ref::none())
                    }
                }
                None => {
                    return Err(rt_err(format!(
                        "Unable to assign property {key}. Instance expected, got {}",
                        crate::cmeta::type_name(value)
                    )))
                }
            },
        },
        _ => match value {
            Value::String(s) => Variant::String(s.to_str()?.to_string()),
            Value::Number(n) => Variant::String(n.to_string()),
            Value::Integer(n) => Variant::String(n.to_string()),
            v => {
                return Err(rt_err(format!(
                    "Unable to assign property {key}. string expected, got {}",
                    v.type_name()
                )))
            }
        },
    };
    let old = world(lua)?.d().prop(r, key);
    let same = match (&old, &v) {
        (Some(Variant::Ref(a)), Variant::Ref(b)) => a == b,
        (None, Variant::Ref(b)) => b.is_none(),
        (Some(Variant::String(a)), Variant::String(b)) => a == b,
        _ => false,
    };
    let before_ends = wire_ends(world(lua)?.d(), r);
    {
        let mut w = world(lua)?;
        if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
            i.properties.insert(rbx_dom_weak::ustr(key), v);
        }
        w.dm().mark_prop(r, rbx_dom_weak::ustr(key));
        w.record(RepOp::Prop(r, rbx_dom_weak::ustr(key)));
    }
    if !same {
        // Adapted from `roblox-engine-emulator` (`src/services/audio.rs::rewired`):
        // fire Changed("Connected") around disconnection and nil-end transitions.
        let (old_on_src, old_on_tgt, old_conn) = media(lua)?
            .wires
            .get(&r)
            .map(|rec| (rec.on_source, rec.on_target, rec.connected))
            .unwrap_or((false, false, false));
        let wire_in = in_dm(world(lua)?.d(), r);
        if wire_in {
            if old_on_src != old_on_tgt || (before_ends.0.is_none() && before_ends.2.is_none()) {
                let mut w = world(lua)?;
                w.fire(r, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
                w.fire(r, "Changed:Connected", vec![]);
            }
            validate(lua, r, true)?;
            sync_wire_rewired(lua, r, old_conn)?;
        } else {
            validate(lua, r, false)?;
            media(lua)?.later_connected.push(r);
        }
        let mut w = world(lua)?;
        w.fire(r, "Changed", vec![Value::String(lua.create_string(key)?)]);
        w.fire(r, &format!("Changed:{key}"), vec![]);
    }
    Ok(())
}

pub(super) fn wire_ends(d: &Document, w: Ref) -> (Option<Ref>, String, Option<Ref>, String) {
    let (s, t) = wire_refs(d, w);
    (s, wire_pin(d, w, roblox_editor_core::ukey!("SourceName"), "Output").into_owned(), t, wire_pin(d, w, roblox_editor_core::ukey!("TargetName"), "Input").into_owned())
}

// `wire_ends` without copies: every wire is looked at several times a frame
// (a large game's audio graph: 2 % of its gameplay thread copying names).

/// A wire's SourceInstance and TargetInstance (`pref`).
pub(super) fn wire_refs(d: &Document, w: Ref) -> (Option<Ref>, Option<Ref>) {
    let end = |k: rbx_dom_weak::Ustr| match d.prop_key(w, k) {
        Some(Variant::Ref(x)) if !x.is_none() && d.exists(x) => Some(x),
        _ => None,
    };
    (end(roblox_editor_core::ukey!("SourceInstance")), end(roblox_editor_core::ukey!("TargetInstance")))
}

/// A wire's SourceName / TargetName (`def` unless a string), borrowed when stored.
fn wire_pin<'a>(d: &'a Document, w: Ref, key: rbx_dom_weak::Ustr, def: &'static str) -> std::borrow::Cow<'a, str> {
    match d.dom.get_by_ref(w).and_then(|i| i.properties.get(&key)) {
        Some(Variant::String(s)) => std::borrow::Cow::Borrowed(s.as_str()),
        Some(_) => std::borrow::Cow::Borrowed(def),
        None => match d.prop_key(w, key) {
            Some(Variant::String(s)) => std::borrow::Cow::Owned(s),
            _ => std::borrow::Cow::Borrowed(def),
        },
    }
}

/// Whether the wire's four properties are still `seen`.
pub(super) fn ends_are(d: &Document, w: Ref, seen: &(Option<Ref>, String, Option<Ref>, String)) -> bool {
    let (s, t) = wire_refs(d, w);
    s == seen.0
        && t == seen.2
        && wire_pin(d, w, roblox_editor_core::ukey!("SourceName"), "Output") == seen.1.as_str()
        && wire_pin(d, w, roblox_editor_core::ukey!("TargetName"), "Input") == seen.3.as_str()
}

/// Decides whether a wire may connect (Studio checks this when one of its
/// four properties is set). `loud`: the checks against the connected graph
/// run and errors print (a property write); quiet = discovered wire.
pub(super) fn validate(lua: &Lua, wire: Ref, loud: bool) -> mlua::Result<()> {
    let (msg, valid, on_source, on_target) = {
        let w = world(lua)?;
        let d = w.d();
        let (s, sn, t, tn) = wire_ends(d, wire);
        let wire_in = in_dm(d, wire);
        let check_end = |inst: Option<Ref>, pin: &str, is_source: bool| -> (bool, bool) {
            let Some(r) = inst else { return (false, true) };
            let cls = class_of(d, r);
            if !WIRABLE.contains(&cls.as_str()) {
                return (false, false);
            }
            let (ins, outs) = pins(&cls);
            let list = if is_source { outs } else { ins };
            if list.contains(&pin) {
                (in_dm(d, r), true)
            } else {
                (false, false)
            }
        };
        let (s_in, s_ok) = check_end(s, &sn, true);
        let (t_in, t_ok) = check_end(t, &tn, false);
        match (s, t) {
            (Some(s), Some(t)) => {
                let (sc, tc) = (class_of(d, s), class_of(d, t));
                let (_, souts) = pins(&sc);
                let (tins, _) = pins(&tc);
                if !WIRABLE.contains(&sc.as_str()) || !WIRABLE.contains(&tc.as_str()) {
                    (None, false, false, false)
                } else if !souts.contains(&sn.as_str()) {
                    let m = (wire_in && loud).then(|| {
                        format!("Invalid Wire Connection: \"{}\" has no \"{sn}\" output pin.", name_of(d, s))
                    });
                    (m, false, false, false)
                } else if !tins.contains(&tn.as_str()) {
                    let m = (wire_in && loud).then(|| {
                        format!("Invalid Wire Connection: \"{}\" has no \"{tn}\" input pin.", name_of(d, t))
                    });
                    (m, false, false, false)
                } else if !loud {
                    (None, true, wire_in && s_in, wire_in && t_in)
                } else if s == t || reaches(lua, d, t, s)? {
                    let m = (wire_in && loud).then(|| {
                        format!(
                            "Invalid Wire Connection: Connecting \"{}\" to \"{}\" would create a loop.",
                            name_of(d, s),
                            name_of(d, t)
                        )
                    });
                    (m, false, false, false)
                } else if duplicate(lua, d, wire, s, &sn, t, &tn)? {
                    let m = (wire_in && loud).then(|| {
                        format!(
                            "Invalid Wire Connection: \"{}\"'s \"{sn}\" pin is already connected to \"{}\"'s \"{tn}\" pin.",
                            name_of(d, s),
                            name_of(d, t)
                        )
                    });
                    (m, false, false, false)
                } else {
                    (None, true, wire_in && s_in, wire_in && t_in)
                }
            }
            _ => {
                // Adapted from `roblox-engine-emulator` (`src/services/audio.rs::status`):
                // a half-connected wire in the DataModel with one valid in-DM end and the
                // other end nil is listed in GetConnectedWires on its valid end.
                let ok = wire_in && s_ok && t_ok;
                (None, false, ok && s_in, ok && t_in)
            }
        }
    };
    if let Some(m) = msg {
        world(lua)?.output.push((Level::Error, m));
    }
    let seen = wire_ends(world(lua)?.d(), wire);
    let mut m = media(lua)?;
    if !m.wires.contains_key(&wire) {
        m.wire_order.push(wire);
    }
    let old_refs = m
        .wires
        .get(&wire)
        .and_then(|rec| rec.seen.as_ref())
        .map(|s| (s.0, s.2));
    let new_refs = (seen.0, seen.2);
    if old_refs != Some(new_refs) {
        if let Some((os, ot)) = old_refs {
            unindex_wire_endpoints(&mut m.endpoint_wires, wire, os, ot);
        }
        index_wire_endpoints(&mut m.endpoint_wires, wire, new_refs.0, new_refs.1);
    }
    let rec = m.wires.entry(wire).or_default();
    rec.valid = valid;
    rec.on_source = on_source;
    rec.on_target = on_target;
    rec.seen = Some(seen);
    m.graph_rev += 1;
    Ok(())
}

fn index_wire_endpoints(
    map: &mut rustc_hash::FxHashMap<Ref, Vec<Ref>>,
    wire: Ref,
    src: Option<Ref>,
    tgt: Option<Ref>,
) {
    for end in [src, tgt].into_iter().flatten() {
        let list = map.entry(end).or_default();
        if !list.contains(&wire) {
            list.push(wire);
        }
    }
}

pub(super) fn unindex_wire_endpoints(
    map: &mut rustc_hash::FxHashMap<Ref, Vec<Ref>>,
    wire: Ref,
    src: Option<Ref>,
    tgt: Option<Ref>,
) {
    for end in [src, tgt].into_iter().flatten() {
        if let Some(list) = map.get_mut(&end) {
            if let Some(pos) = list.iter().position(|&w| w == wire) {
                list.swap_remove(pos);
            }
            if list.is_empty() {
                map.remove(&end);
            }
        }
    }
}

/// Connected wires leaving `from` (any pin), judged now (a wire parented
/// this frame counts).
fn out_wires(lua: &Lua, d: &Document, from: Ref) -> mlua::Result<Vec<Ref>> {
    let m = media(lua)?;
    Ok(m.wire_order
        .iter()
        .filter(|w| {
            m.wires.get(w).is_some_and(|r| r.valid)
                && pref(d, **w, "SourceInstance") == Some(from)
                && in_dm(d, **w)
                && in_dm(d, from)
                && pref(d, **w, "TargetInstance").is_some_and(|t| in_dm(d, t))
        })
        .copied()
        .collect())
}

/// Whether `to` is reachable from `from` over connected wires.
fn reaches(lua: &Lua, d: &Document, from: Ref, to: Ref) -> mlua::Result<bool> {
    let mut seen = HashSet::new();
    let mut stack = vec![from];
    while let Some(n) = stack.pop() {
        if n == to {
            return Ok(true);
        }
        if !seen.insert(n) {
            continue;
        }
        for w in out_wires(lua, d, n)? {
            if let Some(t) = pref(d, w, "TargetInstance") {
                stack.push(t);
            }
        }
    }
    Ok(false)
}

fn duplicate(lua: &Lua, d: &Document, wire: Ref, s: Ref, sn: &str, t: Ref, tn: &str) -> mlua::Result<bool> {
    for w in out_wires(lua, d, s)? {
        if w == wire {
            continue;
        }
        let (_, wsn, wt, wtn) = wire_ends(d, w);
        if wt == Some(t) && wsn == sn && wtn == tn {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn connected_now(lua: &Lua, wire: Ref) -> mlua::Result<bool> {
    let valid = media(lua)?.wires.get(&wire).is_some_and(|w| w.valid);
    if !valid {
        return Ok(false);
    }
    let w = world(lua)?;
    let d = w.d();
    let (s, t) = wire_refs(d, wire);
    Ok(match (s, t) {
        (Some(s), Some(t)) => in_dm(d, wire) && in_dm(d, s) && in_dm(d, t),
        _ => false,
    })
}

/// Brings a wire's Connected and pin-listing state up to date, firing WiringChanged on a change.
pub(super) fn sync_wire(lua: &Lua, wire: Ref) -> mlua::Result<()> {
    let (now, new_ends, on_src, on_tgt) = {
        let w = world(lua)?;
        let d = w.d();
        let (s, sn, t, tn) = wire_ends(d, wire);
        let wire_in = in_dm(d, wire);
        let valid = media(lua)?.wires.get(&wire).is_some_and(|r| r.valid);
        let check_end = |inst: Option<Ref>, pin: &str, is_source: bool| -> (bool, bool) {
            let Some(r) = inst else { return (false, true) };
            let cls = class_of(d, r);
            if !WIRABLE.contains(&cls.as_str()) {
                return (false, false);
            }
            let (ins, outs) = pins(&cls);
            let list = if is_source { outs } else { ins };
            if list.contains(&pin) { (in_dm(d, r), true) } else { (false, false) }
        };
        let (s_in, s_ok) = check_end(s, &sn, true);
        let (t_in, t_ok) = check_end(t, &tn, false);
        let (on_s, on_t) = match (s, t) {
            (Some(_), Some(_)) => if valid && wire_in { (s_in, t_in) } else { (false, false) },
            _ => {
                let ok = wire_in && s_ok && t_ok;
                (ok && s_in, ok && t_in)
            }
        };
        let now = valid && on_s && on_t;
        let ends = if now { s.zip(t).map(|(s, t)| (s, sn, t, tn)) } else { None };
        (now, ends, on_s, on_t)
    };
    let (prev_conn, prev_ends) = {
        let mut m = media(lua)?;
        let rec = m.wires.entry(wire).or_default();
        rec.on_source = on_src;
        rec.on_target = on_tgt;
        (rec.connected, rec.ends.clone())
    };
    if prev_conn == now && prev_ends == new_ends {
        return Ok(());
    }
    {
        let mut m = media(lua)?;
        m.graph_rev += 1;
        let rec = m.wires.entry(wire).or_default();
        rec.connected = now;
        rec.ends = new_ends.clone();
    }
    let wv = inst_value(lua, wire)?;
    // If previously connected (either disconnecting or reconnecting to different ends), fire disconnect on old ends.
    if prev_conn {
        if let Some((s, sn, t, tn)) = prev_ends {
            let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
            let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
            let mut w = world(lua)?;
            w.fire(s, "WiringChanged", vec![Value::Boolean(false), snv, wv.clone(), tv]);
            w.fire(t, "WiringChanged", vec![Value::Boolean(false), tnv, wv.clone(), sv]);
            if !now {
                w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
                w.fire(wire, "Changed:Connected", vec![]);
            }
        }
    }
    if now {
        if let Some((s, sn, t, tn)) = new_ends {
            let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
            let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
            let mut w = world(lua)?;
            w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
            w.fire(wire, "Changed:Connected", vec![]);
            w.fire(s, "WiringChanged", vec![Value::Boolean(true), snv, wv.clone(), tv]);
            w.fire(t, "WiringChanged", vec![Value::Boolean(true), tnv, wv, sv]);
        }
    }
    Ok(())
}

fn sync_wire_rewired(lua: &Lua, wire: Ref, _old_conn: bool) -> mlua::Result<()> {
    let (now, new_ends, on_src, on_tgt, wire_in, nil_end) = {
        let w = world(lua)?;
        let d = w.d();
        let (s, sn, t, tn) = wire_ends(d, wire);
        let wire_in = in_dm(d, wire);
        let valid = media(lua)?.wires.get(&wire).is_some_and(|r| r.valid);
        let check_end = |inst: Option<Ref>, pin: &str, is_source: bool| -> (bool, bool) {
            let Some(r) = inst else { return (false, true) };
            let cls = class_of(d, r);
            if !WIRABLE.contains(&cls.as_str()) {
                return (false, false);
            }
            let (ins, outs) = pins(&cls);
            let list = if is_source { outs } else { ins };
            if list.contains(&pin) { (in_dm(d, r), true) } else { (false, false) }
        };
        let (s_in, s_ok) = check_end(s, &sn, true);
        let (t_in, t_ok) = check_end(t, &tn, false);
        let (on_s, on_t) = match (s, t) {
            (Some(_), Some(_)) => if valid && wire_in { (s_in, t_in) } else { (false, false) },
            _ => {
                let ok = wire_in && s_ok && t_ok;
                (ok && s_in, ok && t_in)
            }
        };
        let now = valid && on_s && on_t;
        let ends = if now { s.zip(t).map(|(s, t)| (s, sn, t, tn)) } else { None };
        (now, ends, on_s, on_t, wire_in, s.is_none() || t.is_none())
    };
    let (prev_conn, prev_ends) = {
        let mut m = media(lua)?;
        let rec = m.wires.entry(wire).or_default();
        rec.on_source = on_src;
        rec.on_target = on_tgt;
        (rec.connected, rec.ends.clone())
    };
    {
        let mut m = media(lua)?;
        m.graph_rev += 1;
        let rec = m.wires.entry(wire).or_default();
        rec.connected = now;
        rec.ends = new_ends.clone();
    }
    let wv = inst_value(lua, wire)?;
    if prev_conn {
        if let Some((s, sn, t, tn)) = prev_ends {
            let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
            let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
            let mut w = world(lua)?;
            w.fire(s, "WiringChanged", vec![Value::Boolean(false), snv, wv.clone(), tv]);
            w.fire(t, "WiringChanged", vec![Value::Boolean(false), tnv, wv.clone(), sv]);
            w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
            w.fire(wire, "Changed:Connected", vec![]);
        }
    }
    if now {
        if let Some((s, sn, t, tn)) = new_ends {
            let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
            let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
            let mut w = world(lua)?;
            w.fire(s, "WiringChanged", vec![Value::Boolean(true), snv, wv.clone(), tv]);
            w.fire(t, "WiringChanged", vec![Value::Boolean(true), tnv, wv, sv]);
            w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
            w.fire(wire, "Changed:Connected", vec![]);
        }
    }
    if wire_in && nil_end {
        let mut w = world(lua)?;
        w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
        w.fire(wire, "Changed:Connected", vec![]);
    }
    Ok(())
}

/// Called from `set_parent_opts` when a subtree enters or leaves the DataModel (`audio_wires`).
pub fn on_parent_changed(
    lua: &Lua,
    _root: Ref,
    old_in_dm: bool,
    new_in_dm: bool,
    descendants: &[Ref],
) -> mlua::Result<()> {
    let Some(m_ref) = lua.app_data_ref::<Media>() else {
        return Ok(());
    };
    // Fast path: check in one pass whether any descendant is a Wire or a
    // tracked Wire endpoint. Skips all HashSet/Vec allocations and wire scans
    // for the 99.9%+ of reparents (e.g. streamed BaseParts/MeshParts).
    let (moved_wires, has_endpoint) = {
        let w = world(lua)?;
        let d = w.d();
        let mut mw = Vec::new();
        let mut hit_ep = false;
        let has_eps = !m_ref.endpoint_wires.is_empty();
        for &x in descendants {
            if d.dom.get_by_ref(x).is_some_and(|i| i.class == "Wire") {
                mw.push(x);
            }
            if has_eps && !hit_ep && m_ref.endpoint_wires.contains_key(&x) {
                hit_ep = true;
            }
        }
        (mw, hit_ep)
    };
    drop(m_ref);
    if moved_wires.is_empty() && !has_endpoint {
        return Ok(());
    }
    // 1. Wires inside the moved subtree.
    for &wire in &moved_wires {
        let old_rec = media(lua)?.wires.get(&wire).cloned().unwrap_or_default();
        let wv = inst_value(lua, wire)?;
        if !old_in_dm && new_in_dm {
            validate(lua, wire, true)?;
            let (now, new_ends, on_src, on_tgt, no_ends, nil_end) = {
                let w = world(lua)?;
                let d = w.d();
                let (s, sn, t, tn) = wire_ends(d, wire);
                let rec = media(lua)?.wires.get(&wire).cloned().unwrap_or_default();
                let now = rec.valid && rec.on_source && rec.on_target;
                let ends = if now { s.zip(t).map(|(s, t)| (s, sn, t, tn)) } else { None };
                (now, ends, rec.on_source, rec.on_target, s.is_none() && t.is_none(), s.is_none() || t.is_none())
            };
            {
                let mut m = media(lua)?;
                let rec = m.wires.entry(wire).or_default();
                rec.connected = now;
                rec.ends = new_ends.clone();
                m.graph_rev += 1;
            }
            if on_src || on_tgt || no_ends {
                let mut w = world(lua)?;
                w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
                w.fire(wire, "Changed:Connected", vec![]);
            }
            if now {
                if let Some((s, sn, t, tn)) = new_ends {
                    let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
                    let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
                    let mut w = world(lua)?;
                    w.fire(s, "WiringChanged", vec![Value::Boolean(true), snv, wv.clone(), tv]);
                    w.fire(t, "WiringChanged", vec![Value::Boolean(true), tnv, wv, sv]);
                    w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
                    w.fire(wire, "Changed:Connected", vec![]);
                }
            }
            if nil_end {
                let mut w = world(lua)?;
                w.fire(wire, "Changed", vec![Value::String(lua.create_string("Connected")?)]);
                w.fire(wire, "Changed:Connected", vec![]);
            }
        } else if old_in_dm && !new_in_dm {
            if old_rec.connected {
                if let Some((s, sn, t, tn)) = old_rec.ends {
                    let (s_in, t_in) = {
                        let w = world(lua)?;
                        let d = w.d();
                        (in_dm(d, s), in_dm(d, t))
                    };
                    let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
                    let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
                    let mut w = world(lua)?;
                    if s_in {
                        w.fire(s, "WiringChanged", vec![Value::Boolean(false), snv, wv.clone(), tv]);
                    }
                    if t_in {
                        w.fire(t, "WiringChanged", vec![Value::Boolean(false), tnv, wv, sv]);
                    }
                }
            }
            let mut m = media(lua)?;
            let rec = m.wires.entry(wire).or_default();
            rec.connected = false;
            rec.on_source = false;
            rec.on_target = false;
            rec.ends = None;
            m.later_connected.push(wire);
            m.graph_rev += 1;
        }
    }
    // 2. Other in-DM wires whose source or target moved into or out of the DataModel.
    let other_wires: Vec<Ref> = if !has_endpoint {
        Vec::new()
    } else {
        let m = media(lua)?;
        let w = world(lua)?;
        let d = w.d();
        let mut touched: rustc_hash::FxHashSet<Ref> = Default::default();
        for &x in descendants {
            if let Some(ws) = m.endpoint_wires.get(&x) {
                for &wr in ws {
                    if !moved_wires.contains(&wr) && d.exists(wr) && in_dm(d, wr) {
                        touched.insert(wr);
                    }
                }
            }
        }
        if touched.len() <= 1 {
            touched.into_iter().collect()
        } else {
            m.wire_order
                .iter()
                .copied()
                .filter(|wr| touched.contains(wr))
                .collect()
        }
    };
    if other_wires.is_empty() {
        return Ok(());
    }
    let desc_set: HashSet<Ref> = descendants.iter().copied().collect();
    for wire in other_wires {
        let (s, sn, t, tn) = wire_ends(world(lua)?.d(), wire);
        let s_moved = s.is_some_and(|n| desc_set.contains(&n));
        let t_moved = t.is_some_and(|n| desc_set.contains(&n));
        if !s_moved && !t_moved {
            continue;
        }
        let old_rec = media(lua)?.wires.get(&wire).cloned().unwrap_or_default();
        if old_in_dm && !new_in_dm {
            if old_rec.connected {
                let wv = inst_value(lua, wire)?;
                if let Some((os, osn, ot, otn)) = old_rec.ends {
                    let (sv, tv) = (inst_value(lua, os)?, inst_value(lua, ot)?);
                    if s_moved {
                        let snv = Value::String(lua.create_string(&osn)?);
                        world(lua)?.fire(os, "WiringChanged", vec![Value::Boolean(false), snv, wv.clone(), tv.clone()]);
                        if !t_moved {
                            media(lua)?.later_apart.push((ot, otn.clone(), wire, os));
                        }
                    }
                    if t_moved {
                        let tnv = Value::String(lua.create_string(&otn)?);
                        world(lua)?.fire(ot, "WiringChanged", vec![Value::Boolean(false), tnv, wv, sv]);
                        if !s_moved {
                            media(lua)?.later_apart.push((os, osn, wire, ot));
                        }
                    }
                }
            }
            let mut m = media(lua)?;
            let rec = m.wires.entry(wire).or_default();
            rec.connected = false;
            if s_moved { rec.on_source = false; }
            if t_moved { rec.on_target = false; }
            rec.ends = None;
            m.graph_rev += 1;
        } else if !old_in_dm && new_in_dm {
            validate(lua, wire, false)?;
            let now = media(lua)?.wires.get(&wire).is_some_and(|r| r.valid && r.on_source && r.on_target);
            let new_ends = if now { s.zip(t).map(|(s, t)| (s, sn, t, tn)) } else { None };
            {
                let mut m = media(lua)?;
                let rec = m.wires.entry(wire).or_default();
                rec.connected = now;
                rec.ends = new_ends.clone();
                m.graph_rev += 1;
            }
            if now && !old_rec.connected {
                if let Some((s, sn, t, tn)) = new_ends {
                    let wv = inst_value(lua, wire)?;
                    let (sv, tv) = (inst_value(lua, s)?, inst_value(lua, t)?);
                    let (snv, tnv) = (Value::String(lua.create_string(&sn)?), Value::String(lua.create_string(&tn)?));
                    let mut w = world(lua)?;
                    w.fire(s, "WiringChanged", vec![Value::Boolean(true), snv, wv.clone(), tv]);
                    w.fire(t, "WiringChanged", vec![Value::Boolean(true), tnv, wv, sv]);
                }
            }
        }
    }
    Ok(())
}

/// Finds wires and audio nodes in the DataModel (at most once per frame
/// unless `force`): wires made by Clone or loaded from a file are only seen
/// this way.
pub(super) fn refresh(lua: &Lua, force: bool) -> mlua::Result<()> {
    let now = world(lua)?.time;
    {
        let m = media(lua)?;
        if !force && m.scanned_at == now {
            return Ok(());
        }
    }
    // Only what changed in the DataModel since the last scan is visited
    // (doc::ClassIndex): walking every instance each time cost tens of ms a
    // scan in big places, on the server and the client at once.
    let mut index = media(lua)?
        .index
        .take()
        .unwrap_or_else(|| roblox_editor_core::doc::ClassIndex::new(roblox_editor_core::doc::Reader::Media));
    // (the same membership as at the last scan: the same lists, kept)
    let sound_id_key = roblox_editor_core::ukey!("SoundId");
    let audio_content_key = roblox_editor_core::ukey!("AudioContent");
    let watch_keys = [sound_id_key, audio_content_key];
    let (wires, nodes, sounds, destroyed, dirty_sounds) = {
        let mut w = world(lua)?;
        let d = w.dm();
        let (changed, destroyed, dirty) = index.update_watching_prop(
            d,
            |c| c == "Wire" || WIRABLE.contains(&c) || matches!(c, "Sound" | "VideoFrame"),
            &watch_keys,
        );
        let mut m = media(lua)?;
        let mut sounds = std::mem::take(&mut m.sounds);
        if changed {
            let mut wires = Vec::new();
            let mut nodes = Vec::new();
            sounds.clear();
            for r in index.list() {
                let Some(i) = d.dom.get_by_ref(*r) else { continue };
                let c = i.class.as_str();
                if c == "Wire" {
                    wires.push(*r);
                } else if c == "Sound" {
                    sounds.push(*r);
                } else {
                    nodes.push((*r, c.to_string()));
                }
            }
            (Some(wires), Some(nodes), sounds, destroyed, dirty)
        } else {
            (None, None, sounds, destroyed, dirty)
        }
    };
    if destroyed {
        let w = world(lua)?;
        let d = w.d();
        media(lua)?.sound_assets.retain(|r, _| d.exists(*r));
    }
    // Sounds whose SoundId differs from the one last seen (most don't: the
    // stored id is compared in place, without a copy). On incremental scans,
    // only check Sounds touched by a Tree or SoundId mark instead of walking
    // every Sound in the place four times a second.
    let changed: Vec<(Ref, String)> = {
        let w = world(lua)?;
        let d = w.d();
        let m = media(lua)?;
        let candidates: &[Ref] = match dirty_sounds.as_deref() {
            Some(list) => list,
            None => &sounds,
        };
        let mut out = Vec::new();
        for &r in candidates {
            if dirty_sounds.is_some()
                && !d.dom.get_by_ref(r).is_some_and(|i| i.class == "Sound")
            {
                continue;
            }
            if !in_dm(d, r) {
                continue;
            }
            let seen = m.sound_assets.get(&r).map(String::as_str);
            let read_str = |key| {
                d.dom.get_by_ref(r).and_then(|i| match i.properties.get(&key)? {
                    Variant::String(s) => Some(s.as_str()),
                    Variant::ContentId(c) => Some(c.as_str()),
                    Variant::Content(c) => Some(c.as_uri().unwrap_or("")),
                    _ => None,
                })
            };
            let stored = read_str(sound_id_key)
                .filter(|s| !s.is_empty())
                .or_else(|| read_str(audio_content_key).filter(|s| !s.is_empty()))
                .or_else(|| read_str(sound_id_key))
                .or_else(|| read_str(audio_content_key));
            match stored {
                Some(id) if seen == Some(id) => {}
                Some(id) => out.push((r, id.to_string())),
                None => {
                    let id = timeline::sound_asset(d, r);
                    if seen != Some(id.as_str()) {
                        out.push((r, id));
                    }
                }
            }
        }
        out
    };
    for (r, id) in changed {
        let got = sound::resident_length(&id);
        update_sound_asset(lua, r, id, got)?;
    }
    let fresh: Vec<Ref> = {
        let mut m = media(lua)?;
        m.index = Some(index);
        m.scanned_at = now;
        if let Some(nodes) = nodes {
            m.lists = Arc::new(NodeLists::of(&nodes));
            m.nodes = nodes.into();
        }
        if let Some(wires) = wires {
            m.indexed_wires = wires;
        }
        m.sounds = sounds;
        let mut to_check: Vec<Ref> = Vec::new();
        let d = world(lua)?;
        let doc = d.d();
        for &w in &m.indexed_wires {
            let needs = match m.wires.get(&w) {
                None => true,
                Some(rec) => {
                    let (s, sn, t, tn) = wire_ends(doc, w);
                    let s_in = s.is_some_and(|x| in_dm(doc, x));
                    let t_in = t.is_some_and(|x| in_dm(doc, x));
                    let want_half = (s.is_none() && t_in && !rec.on_target)
                        || (t.is_none() && s_in && !rec.on_source);
                    want_half || rec.seen.as_ref() != Some(&(s, sn, t, tn))
                }
            };
            if needs {
                to_check.push(w);
            }
        }
        to_check
    };
    for w in fresh {
        validate(lua, w, false)?;
    }
    Ok(())
}

/// The instance on the far end of the first connected wire into `pin`.
pub(super) fn wired_source(lua: &Lua, node: Ref, pin: &str) -> mlua::Result<Option<Ref>> {
    let order = media(lua)?.wire_order.clone();
    for w in order {
        if !connected_now(lua, w)? {
            continue;
        }
        let wd = world(lua)?;
        let (s, _, t, tn) = wire_ends(wd.d(), w);
        if t == Some(node) && tn == pin {
            return Ok(s);
        }
    }
    Ok(None)
}

pub(super) fn connected_wires(lua: &Lua, this: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    let pin = match arg(args, 1) {
        Value::String(s) => s.to_str()?.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Integer(n) => n.to_string(),
        v => {
            return Err(rt_err(format!(
                "Argument 1 missing or nil"
            )))
        }
    };
    refresh(lua, false)?;
    let order = media(lua)?.wire_order.clone();
    let mut out = Vec::new();
    let wd = world(lua)?;
    let d = wd.d();
    let this_class = class_of(d, this);
    let (tins, touts) = pins(&this_class);
    let is_in_pin = tins.contains(&pin.as_str());
    let is_out_pin = touts.contains(&pin.as_str());
    if in_dm(d, this) && (is_in_pin || is_out_pin) {
        let mut cand = Vec::new();
        for w in order {
            if !in_dm(d, w) {
                continue;
            }
            let (s, sn, t, tn) = wire_ends(d, w);
            if is_out_pin && s == Some(this) && sn == pin {
                cand.push((w, true));
            } else if is_in_pin && t == Some(this) && tn == pin {
                cand.push((w, false));
            }
        }
        drop(wd);
        let m = media(lua)?;
        for (w, as_source) in cand {
            let listed = m.wires.get(&w).is_some_and(|rec| if as_source { rec.on_source } else { rec.on_target });
            if listed {
                out.push(w);
            }
        }
    } else {
        drop(wd);
    }
    Ok(one(Value::Table(list(lua, out)?)))
}
