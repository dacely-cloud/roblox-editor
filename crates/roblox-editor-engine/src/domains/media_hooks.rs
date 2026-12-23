use super::*;

// ------------------------------------------------------------------ hooks

const fn concat<const N: usize>(parts: &[&[(&'static str, &'static str)]]) -> [(&'static str, &'static str); N] {
    let mut out = [("", ""); N];
    let mut k = 0;
    let mut p = 0;
    while p < parts.len() {
        let mut i = 0;
        while i < parts[p].len() {
            out[k] = parts[p][i];
            k += 1;
            i += 1;
        }
        p += 1;
    }
    out
}

const fn per_wirable<const N: usize>(names: &[&'static str]) -> [(&'static str, &'static str); N] {
    let mut out = [("", ""); N];
    let mut i = 0;
    while i < WIRABLE.len() {
        let mut j = 0;
        while j < names.len() {
            out[i * names.len() + j] = (names[j], WIRABLE[i]);
            j += 1;
        }
        i += 1;
    }
    out
}

const WIRE_FNS: [(&str, &str); 87] = per_wirable(&["GetConnectedWires", "GetInputPins", "GetOutputPins"]);

const OWN_FNS: &[(&str, &str)] = &[
    ("Play", "AudioPlayer"),
    ("Stop", "AudioPlayer"),
    ("Cancel", "AudioPlayer"),
    ("GetWaveformAsync", "AudioPlayer"),
    ("GetAngleAttenuation", "AudioEmitter"),
    ("SetAngleAttenuation", "AudioEmitter"),
    ("GetDistanceAttenuation", "AudioEmitter"),
    ("SetDistanceAttenuation", "AudioEmitter"),
    ("GetAudibilityFor", "AudioEmitter"),
    ("GetInteractingListeners", "AudioEmitter"),
    ("GetAngleAttenuation", "AudioListener"),
    ("SetAngleAttenuation", "AudioListener"),
    ("GetDistanceAttenuation", "AudioListener"),
    ("SetDistanceAttenuation", "AudioListener"),
    ("GetAudibilityFor", "AudioListener"),
    ("GetInteractingEmitters", "AudioListener"),
    ("GetWorldCFrame", "AudioEmitter"),
    ("GetWorldCFrame", "AudioListener"),
    ("GetSpectrum", "AudioAnalyzer"),
    ("GetGainAt", "AudioFilter"),
    ("Write", "AudioStreamWriter"),
    ("Space", "AudioStreamWriter"),
    ("Read", "AudioStreamReader"),
    ("Peek", "AudioStreamReader"),
    ("GetUserIdAccessList", "AudioDeviceInput"),
    ("SetUserIdAccessList", "AudioDeviceInput"),
    ("GetMixerTime", "SoundService"),
    ("SetInputDevice", "SoundService"),
];

const N_METHODS: usize = WIRE_FNS.len() + OWN_FNS.len() + misc::METHODS.len();
const METHODS_ARR: [(&str, &str); N_METHODS] = concat(&[&WIRE_FNS, OWN_FNS, misc::METHODS]);
pub const METHODS: &[(&str, &str)] = &METHODS_ARR;

const WIRING_EVENTS: [(&str, &str); 29] = per_wirable(&["WiringChanged"]);
const PLAYER_EVENTS: &[(&str, &str)] = &[("Ended", "AudioPlayer"), ("Looped", "AudioPlayer")];
const N_EVENTS: usize = WIRING_EVENTS.len() + PLAYER_EVENTS.len() + misc::EVENTS.len();
const EVENTS_ARR: [(&str, &str); N_EVENTS] = concat(&[&WIRING_EVENTS, PLAYER_EVENTS, misc::EVENTS]);
pub const EVENTS: &[(&str, &str)] = &EVENTS_ARR;

pub fn call(lua: &Lua, name: &str, this: Ref, args: &MultiValue) -> Option<mlua::Result<MultiValue>> {
    let class = world(lua).ok().map(|w| class_of(w.d(), this))?;
    if let Some(r) = misc::call(lua, name, this, &class, args) {
        return Some(r);
    }
    let wirable = WIRABLE.contains(&class.as_str());
    let r = match name {
        "GetInputPins" | "GetOutputPins" if wirable => pin_list(lua, this, &class, name == "GetInputPins"),
        "GetConnectedWires" if wirable => connected_wires(lua, this, args),
        "Play" | "Stop" if class == "AudioPlayer" => player_play(lua, this, name == "Play", args),
        "Cancel" if class == "AudioPlayer" => cancel(lua, args),
        "GetWaveformAsync" if class == "AudioPlayer" => waveform(lua, this, args),
        "GetDistanceAttenuation" | "GetAngleAttenuation"
            if matches!(class.as_str(), "AudioEmitter" | "AudioListener") =>
        {
            get_curve(lua, this, name == "GetAngleAttenuation")
        }
        "SetDistanceAttenuation" | "SetAngleAttenuation"
            if matches!(class.as_str(), "AudioEmitter" | "AudioListener") =>
        {
            set_curve(lua, this, &class, name, args)
        }
        "GetAudibilityFor" if matches!(class.as_str(), "AudioEmitter" | "AudioListener") => {
            audibility_call(lua, this, &class, args)
        }
        "GetWorldCFrame" if matches!(class.as_str(), "AudioEmitter" | "AudioListener") => world_cframe(lua, this),
        "GetInteractingListeners" if class == "AudioEmitter" => interacting(lua, this, true),
        "GetInteractingEmitters" if class == "AudioListener" => interacting(lua, this, false),
        "GetSpectrum" if class == "AudioAnalyzer" => get_spectrum(lua, this),
        "GetGainAt" if class == "AudioFilter" => gain_at(lua, this, args),
        "Write" if class == "AudioStreamWriter" => stream_write(lua, this, args),
        "Space" if class == "AudioStreamWriter" => stream_space(lua, this),
        "Read" | "Peek" if class == "AudioStreamReader" => stream_read(lua, this, args, name == "Read"),
        "GetUserIdAccessList" if class == "AudioDeviceInput" => get_access(lua, this),
        "SetUserIdAccessList" if class == "AudioDeviceInput" => set_access(lua, this, args),
        "GetMixerTime" if class == "SoundService" => {
            mixer_now(lua).map(|t| one(Value::Number(t)))
        }
        // Studio (2026-11, game and command bar alike).
        "SetInputDevice" if class == "SoundService" => Err(rt_err(
            "The current thread cannot call 'SetInputDevice' (lacking capability InternalTest)",
        )),
        _ => return None,
    };
    Some(r)
}

pub(super) fn one(v: Value) -> MultiValue {
    let mut m = MultiValue::new();
    m.push_back(v);
    m
}

pub fn prop_get(lua: &Lua, r: Ref, class: &str, key: &str) -> mlua::Result<Option<Value>> {
    if let Some(v) = misc::prop_get(lua, r, class, key)? {
        return Ok(Some(v));
    }
    Ok(match (class, key) {
        ("Wire", "Connected") => {
            refresh(lua, false)?;
            Some(Value::Boolean(connected_now(lua, r)?))
        }
        ("AudioPlayer", "IsPlaying" | "IsReady" | "TimeLength" | "TimePosition") => {
            ensure_player(lua, r)?;
            let m = media(lua)?;
            let p = m.players.get(&r);
            Some(match key {
                "IsPlaying" => Value::Boolean(p.is_some_and(|p| p.playing)),
                "IsReady" => Value::Boolean(p.is_some_and(|p| p.pcm.is_some())),
                "TimeLength" => Value::Number(p.and_then(|p| p.pcm.as_ref()).map_or(0.0, |x| x.len_secs())),
                _ => Value::Number(p.map_or(0.0, |p| p.pos)),
            })
        }
        ("AudioAnalyzer", "RmsLevel" | "PeakLevel") => {
            let m = media(lua)?;
            let a = m.analyzers.get(&r);
            Some(Value::Number(a.map_or(0.0, |a| if key == "RmsLevel" { a.rms } else { a.peak }) as f64))
        }
        ("AudioStreamReader" | "AudioStreamWriter", "SampleRate") => Some(crate::lua_int(dsp::RATE as i64)),
        ("AudioStreamReader" | "AudioStreamWriter", "SampleFormat") => {
            match crate::ltypes::LEnumItem::from_name("AudioSampleFormat", "Float32") {
                Some(i) => Some(crate::ltypes::enum_value(lua, i)?),
                None => None,
            }
        }
        ("Sound", "MaxDistance") => {
            let w = world(lua)?;
            Some(Value::Number(pf(w.d(), r, "RollOffMaxDistance", 10000.0) as f64))
        }
        ("Sound", "isPlaying") => {
            let w = world(lua)?;
            Some(Value::Boolean(w.input.sound_playing.contains(&r)))
        }
        ("Sound", "PlaybackLoudness") => Some(Value::Number(sound_loudness(lua, r)?)),
        ("Sound", "TimeLength") => Some(Value::Number(sound_length(lua, r)?.unwrap_or(0.0))),
        ("AudioSearchParams", "MaxPageSize") => {
            let w = world(lua)?;
            Some(crate::lua_int(match w.d().prop(r, "MaxPageSize") {
                Some(Variant::Int32(i)) => i as i64,
                _ => 0,
            }))
        }
        ("AudioSearchParams", "SortType") => {
            let v = world(lua)?.d().prop(r, "SortType");
            let item = match v {
                Some(Variant::Enum(e)) => crate::ltypes::LEnumItem::from_value("AudioSortType", e.to_u32()),
                _ => None,
            }
            .or_else(|| crate::ltypes::LEnumItem::from_name("AudioSortType", "Relevance"));
            match item {
                Some(i) => Some(crate::ltypes::enum_value(lua, i)?),
                None => None,
            }
        }
        _ => None,
    })
}

pub fn newindex(lua: &Lua, r: Ref, class: &str, key: &str, value: &Value) -> mlua::Result<bool> {
    if misc::newindex(lua, r, class, key, value)? {
        return Ok(true);
    }
    // Studio's clamps.
    if let Some((_, _, lo, hi)) = CLAMPS.iter().find(|(c, p, _, _)| *c == class && *p == key) {
        if let Some(n) = crate::ltypes::num(value) {
            if matches!(class, "VideoFrame" | "Sound" | "SoundGroup") && n.is_nan() {
                return Ok(true);
            }
            let c = if class == "AudioPlayer" && matches!(key, "Volume" | "PlaybackSpeed") && n.is_nan() {
                1.0
            } else {
                (n as f32).clamp(*lo, *hi)
            };
            let Some((canon, dt, ro)) = prop_desc(class, key) else { return Ok(false) };
            if ro {
                return Ok(false);
            }
            let ty = match dt {
                rbx_reflection::DataType::Value(t) => t,
                _ => return Ok(false),
            };
            let v = if ty == VariantType::Float64 { Variant::Float64(c as f64) } else { Variant::Float32(c) };
            store_prop(lua, r, canon, v)?;
            return Ok(true);
        }
    }
    if let Some((_, _, lo, hi)) = RANGE_CLAMPS.iter().find(|(c, p, _, _)| *c == class && *p == key) {
        if let Some(nr) = opt_ud::<crate::ltypes::LNumberRange>(value) {
            let (a, b) = (nr.min.clamp(*lo, *hi), nr.max.clamp(*lo, *hi));
            store_prop(lua, r, key, Variant::NumberRange(rbx_dom_weak::types::NumberRange::new(a, b.max(a))))?;
            return Ok(true);
        }
    }
    match (class, key) {
        ("Wire", "SourceInstance" | "TargetInstance" | "SourceName" | "TargetName") => {
            set_wire_prop(lua, r, key, value)?;
            Ok(true)
        }
        ("AudioPlayer", "Asset" | "AudioContent" | "AssetId") => {
            ensure_player(lua, r)?;
            let Some((canon, dt, _)) = prop_desc(class, key) else { return Ok(false) };
            let existing = world(lua)?.d().prop(r, canon);
            let (ty, en) = match &dt {
                rbx_reflection::DataType::Value(t) => (*t, None),
                _ => return Ok(false),
            };
            let v = lua_to_variant(key, value, ty, en, existing.as_ref())?;
            let uri = match &v {
                Variant::String(s) => s.clone(),
                Variant::ContentId(c) => c.as_str().to_string(),
                Variant::Content(c) => c.as_uri().unwrap_or("").to_string(),
                _ => String::new(),
            };
            {
                let mut w = world(lua)?;
                if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
                    i.properties.insert(ustr("Asset"), Variant::String(uri.clone()));
                    i.properties.insert(ustr("AssetId"), Variant::ContentId(uri.clone().into()));
                    i.properties.insert(
                        ustr("AudioContent"),
                        Variant::Content(if uri.is_empty() {
                            rbx_dom_weak::types::Content::none()
                        } else {
                            rbx_dom_weak::types::Content::from(uri.clone())
                        }),
                    );
                }
                w.dm().mark_prop(r, ustr(canon));
                w.record(RepOp::Prop(r, canon.to_string()));
            }
            {
                let mut m = media(lua)?;
                let p = m.players.entry(r).or_default();
                p.pcm = None;
                p.loading = None;
                p.failed = false;
                p.asset.clear();
            }
            {
                let mut w = world(lua)?;
                if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
                    i.properties.insert(ustr("IsReady"), Variant::Bool(false));
                    i.properties.insert(ustr("TimeLength"), Variant::Float64(0.0));
                }
                for prop in ["IsReady", "TimeLength", "AssetId", "Asset", "AudioContent"] {
                    w.fire(r, "Changed", vec![Value::String(lua.create_string(prop)?)]);
                    w.fire(r, &format!("Changed:{prop}"), vec![]);
                }
            }
            asset_changed_opts(lua, r, true)?;
            Ok(true)
        }
        ("AudioPlayer", "IsPlaying") => {
            ensure_player(lua, r)?;
            let on = matches!(value, Value::Boolean(true));
            set_playing(lua, r, on)?;
            Ok(true)
        }
        ("AudioPlayer", "TimePosition") => {
            ensure_player(lua, r)?;
            if let Some(n) = crate::ltypes::num(value) {
                if n.is_nan() {
                    return Ok(true);
                }
                let old = media(lua)?.players.get_mut(&r).map(|p| {
                    let old = p.pos;
                    p.pos = if p.playing { n.max(0.0) } else { n };
                    p.reset_next = false;
                    old
                });
                // The store below signals against the playhead, not the
                // last value written (REE audio_player: 0 written after a
                // Stop that kept 0.1 fires "A.Changed TimePosition").
                if let Some(old) = old {
                    let mut w = world(lua)?;
                    if let Some(i) = w.dm().dom.get_by_ref_mut(r) {
                        i.properties.insert(ustr("TimePosition"), Variant::Float64(old));
                    }
                }
            }
            Ok(false)
        }
        ("Sound", "MaxDistance") => {
            let Some(n) = crate::ltypes::num(value) else {
                return Err(rt_err(format!(
                    "Unable to assign property MaxDistance. Number expected, got {}",
                    value.type_name()
                )));
            };
            store_prop(lua, r, "RollOffMaxDistance", Variant::Float32(n as f32))?;
            Ok(true)
        }
        ("Sound", "SoundId" | "AudioContent") => {
            let Some((canon, rbx_reflection::DataType::Value(ty), _)) = prop_desc(class, key) else {
                return Ok(false);
            };
            let old = world(lua)?.d().prop(r, canon);
            let new = lua_to_variant(key, value, ty, None, old.as_ref())?;
            if old.as_ref() != Some(&new) {
                store_prop(lua, r, canon, new)?;
                let (inside, id) = {
                    let w = world(lua)?;
                    let a = pstr(w.d(), r, canon);
                    let id = if a.is_empty() {
                        pstr(w.d(), r, if canon == "SoundId" { "AudioContent" } else { "SoundId" })
                    } else {
                        a
                    };
                    (in_dm(w.d(), r), id)
                };
                // Studio (Edit and Play): a Sound outside the DataModel
                // doesn't load; it does once parented (touch_sound).
                if !inside {
                    clear_sound_asset(lua, r)?;
                } else {
                    let got = sound::initial_length(&id);
                    update_sound_asset(lua, r, id, got)?;
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub fn write_acts(class: &str, key: &str) -> bool {
    matches!(
        (class, key),
        ("Wire", "SourceInstance" | "TargetInstance" | "SourceName" | "TargetName")
            | ("AudioPlayer", "Asset" | "AudioContent" | "IsPlaying" | "TimePosition")
            | ("Sound", "SoundId" | "AudioContent" | "MaxDistance")
    ) || CLAMPS.iter().any(|(c, p, _, _)| *c == class && *p == key)
        || misc::write_acts(class, key)
}

pub fn install(lua: &Lua) -> mlua::Result<()> {
    lua.set_app_data(Media::default());
    // *Async members yield on the task scheduler as Studio's do: they run,
    // then the calling thread waits a frame before getting the result.
    for name in ASYNC {
        let n = name.to_string();
        let raw = lua.create_function(move |lua, args: MultiValue| {
            roblox_editor_core::bench::api_timed("call", &n, || checked(lua, call_method(lua, &n, args)))
        })?;
        let f = crate::cmeta::method(lua, name, Some(raw), None, None)?;
        let maker: mlua::Function = lua
            .load(
                "local f = ... return function(...) local r = table.pack(f(...)) task.wait() return table.unpack(r, 1, r.n) end",
            )
            .into_function()?;
        let y: mlua::Function = maker.call(f)?;
        if let Some(mut c) = lua.app_data_mut::<Cache>() {
            c.overrides.insert(name, y);
        }
    }
    Ok(())
}

const ASYNC: &[&str] = &[
    "GetSamplesAtTimesAsync",
    "GetWaveformAsync",
    "CanRecordAsync",
    "GetUnrecordableInstancesAsync",
    "RecordAsync",
    "LoadAsync",
    "IsVoiceEnabledForUserIdAsync",
    "GetChatGroupsAsync",
    "CreateVideoSamplerAsync",
    "SetMockInputAsync",
];
