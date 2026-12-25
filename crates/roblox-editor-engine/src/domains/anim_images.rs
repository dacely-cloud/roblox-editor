//! AnimationPlayer and AnimationClipProvider's AnimatedImage functions:
//! frame-based 2D animations on an ImageLabel (Studio beta,
//! create.roblox.com/docs/ui/animated-images and the two classes' reference).
//! The content's formats are core's (`anim_image`).
//!
//! Each world plays on its own ("Playback isn't synchronized between the
//! server and clients"). What a label shows is kept beside the document, as a
//! video's frame is: the label's own Image stays as it was set. The active
//! clip a script or the Properties window picked is the instance's `Track`,
//! which saves and replicates (estimate: the one string the class has for it).
//! Setting a clip starts it from its beginning (estimate).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mlua::{Lua, MultiValue, Table, Value};
use rbx_dom_weak::types::{Ref, Variant};

use crate::runtime::*;
use roblox_editor_core::anim_image::{self, Clip, Frame};

pub struct Loaded {
    pub size: [u32; 2],
    pub frames: Vec<Frame>,
    pub clips: Vec<Clip>,
    /// Image ids of the sheets.
    pub sheets: Vec<String>,
}

#[derive(Clone)]
pub enum Content {
    Loading,
    Ready(Arc<Loaded>),
    Failed(Arc<str>),
}

/// Contents by uri, for every world of the process.
static CONTENT: Mutex<Option<HashMap<String, Content>>> = Mutex::new(None);

fn keep(uri: &str, made: Result<anim_image::AnimatedImage, String>) -> Content {
    let content = match made {
        Ok(a) => {
            let sheets = a
                .sheets
                .into_iter()
                .enumerate()
                .map(|(i, png)| {
                    use std::hash::{Hash, Hasher};
                    let mut h = rustc_hash::FxHasher::default();
                    uri.hash(&mut h);
                    let id = format!("rbxtemp://roblox-editor/animated/{:016x}/{i}", h.finish());
                    roblox_editor_core::assets::register_generated(&id, png);
                    id
                })
                .collect();
            Content::Ready(Arc::new(Loaded { size: a.size, frames: a.frames, clips: a.clips, sheets }))
        }
        Err(e) => Content::Failed(e.into()),
    };
    if let Ok(mut g) = CONTENT.lock() {
        g.get_or_insert_with(HashMap::new).insert(uri.to_string(), content.clone());
    }
    content
}

/// The animation at `uri`; loads and decodes it off the frame.
pub fn content(uri: &str) -> Content {
    {
        let Ok(mut g) = CONTENT.lock() else { return Content::Loading };
        let map = g.get_or_insert_with(HashMap::new);
        if let Some(c) = map.get(uri) {
            return c.clone();
        }
        #[cfg(not(target_arch = "wasm32"))]
        map.insert(uri.to_string(), Content::Loading);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let uri = uri.to_string();
        crate::runtime::domains::spawn_io(move || {
            let made = roblox_editor_core::assets::script_content_blocking(&uri).and_then(|b| anim_image::decode(&b));
            keep(&uri, made);
        });
        Content::Loading
    }
    #[cfg(target_arch = "wasm32")]
    {
        use roblox_editor_core::assets::{asset_ref, public_prefetch, script_content_blocking, Fetch};
        let bytes = match asset_ref(uri) {
            Some(a) => match public_prefetch(a.id) {
                Fetch::Ready(b) => Ok(b),
                Fetch::Pending => return Content::Loading,
                _ => Err(format!("{uri} did not load")),
            },
            None => script_content_blocking(uri),
        };
        keep(uri, bytes.and_then(|b| anim_image::decode(&b)))
    }
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Play {
    /// Not played yet, stopped, or finished: Play starts over.
    #[default]
    Stopped,
    Paused,
    Playing,
}

#[derive(Default)]
struct Player {
    uri: String,
    /// The content arrived and AutoPlay was looked at.
    ready: bool,
    /// Play or Stop came before the content did.
    asked: bool,
    play: Play,
    time: f64,
    /// The clip `time` is in.
    clip: Option<String>,
    label: Option<Ref>,
}

#[derive(Default)]
pub struct Images {
    players: HashMap<Ref, Player>,
    /// Clips AddAnimatedImageClipAsync made in this world, by content.
    made: HashMap<String, Vec<Clip>>,
    /// Contents that failed, reported once.
    told: std::collections::HashSet<String>,
}

/// What a label shows instead of its Image.
#[derive(Clone, PartialEq, Debug)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct Shown {
    pub uri: String,
    pub offset: [f32; 2],
    pub size: [f32; 2],
}

fn show(label: Ref, shown: Option<Shown>) {
    let mut sh = crate::gui::published();
    if sh.sprites.get(&label) == shown.as_ref() {
        return;
    }
    match shown {
        Some(s) => sh.sprites.insert(label, s),
        None => sh.sprites.remove(&label),
    };
    sh.sprites_rev = sh.sprites_rev.wrapping_add(1);
}

fn is_player(d: &roblox_editor_core::doc::Document, r: Ref) -> bool {
    d.dom.get_by_ref(r).is_some_and(|i| i.class == "AnimationPlayer")
}

/// What `label` shows now (gui_walk.rs): its AnimationPlayer's frame. Where
/// nothing runs, in the editor, that is the clip's first.
pub fn shown(d: &roblox_editor_core::doc::Document, label: Ref) -> Option<Shown> {
    let player = d.dom.get_by_ref(label)?.children().iter().copied().find(|c| is_player(d, *c))?;
    if let Some(s) = crate::gui::published().sprites.get(&label) {
        return Some(s.clone());
    }
    if roblox_editor_core::assets::scripts_running() || !flag(d, player, "Enabled") {
        return None;
    }
    let Content::Ready(a) = content(&uri_of(d, player)?) else { return None };
    let clip = a.clips.iter().find(|c| Some(&c.name) == track_of(d, player).as_ref()).or(a.clips.first())?;
    Some(frame(&a, clip.frames.first()?.0))
}

fn frame(a: &Loaded, index: usize) -> Shown {
    let f = &a.frames[index];
    Shown { uri: a.sheets[f.sheet].clone(), offset: f.offset, size: a.size.map(|v| v as f32) }
}

fn uri_of(d: &roblox_editor_core::doc::Document, r: Ref) -> Option<String> {
    match d.prop(r, "AnimationContent") {
        Some(Variant::Content(c)) => c.as_uri().map(str::to_string),
        _ => None,
    }
    .filter(|u| !u.is_empty())
}

fn flag(d: &roblox_editor_core::doc::Document, r: Ref, key: &str) -> bool {
    !matches!(d.prop(r, key), Some(Variant::Bool(false)))
}

fn speed(d: &roblox_editor_core::doc::Document, r: Ref) -> f64 {
    match d.prop(r, "Speed") {
        Some(Variant::Float32(v)) if v.is_finite() => v as f64,
        _ => 1.0,
    }
}

fn track_of(d: &roblox_editor_core::doc::Document, r: Ref) -> Option<String> {
    match d.prop(r, "Track") {
        Some(Variant::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

fn images(lua: &Lua) -> mlua::AppDataRefMut<'_, Images> {
    if lua.app_data_ref::<Images>().is_none() {
        lua.set_app_data(Images::default());
    }
    lua.app_data_mut::<Images>().expect("just set")
}

/// The content's clips as this world has them: made ones replace those of the
/// same name and follow the others.
fn clips(a: &Loaded, made: Option<&Vec<Clip>>) -> Vec<Clip> {
    let mut all = a.clips.clone();
    for m in made.into_iter().flatten() {
        match all.iter_mut().find(|c| c.name == m.name) {
            Some(c) => *c = m.clone(),
            None => all.push(m.clone()),
        }
    }
    all
}

/// The active clip: the one asked for, or the content's first.
fn active(a: &Loaded, made: Option<&Vec<Clip>>, name: Option<&str>) -> Option<Clip> {
    let all = clips(a, made);
    all.iter().find(|c| Some(c.name.as_str()) == name).or(all.first()).cloned()
}

fn start_of(clip: &Clip, speed: f64) -> f64 {
    if speed < 0.0 { clip.length() } else { 0.0 }
}

/// Where the time goes in `dt` seconds, and whether the clip ended.
fn advance(time: f64, dt: f64, speed: f64, length: f64, looped: bool) -> (f64, bool) {
    let next = time + dt * speed;
    if length <= 0.0 || (0.0..length).contains(&next) {
        return (next.max(0.0), false);
    }
    if looped {
        return (next.rem_euclid(length), false);
    }
    let over = if speed < 0.0 { next < 0.0 } else { true };
    (next.clamp(0.0, length), over)
}

/// Runs the players for one frame.
pub fn step(lua: &Lua, players: &[Ref], dt: f64) -> mlua::Result<()> {
    if players.is_empty() && lua.app_data_ref::<Images>().is_none_or(|i| i.players.is_empty()) {
        return Ok(());
    }
    let _s = roblox_editor_core::bench::scope("animated_images");
    let gone: Vec<Player> = {
        let mut st = images(lua);
        let ids: Vec<Ref> = st.players.keys().copied().filter(|r| !players.contains(r)).collect();
        ids.iter().filter_map(|r| st.players.remove(r)).collect()
    };
    for p in gone {
        if let Some(l) = p.label {
            show(l, None);
        }
    }
    for &r in players {
        if refresh(lua, r, dt)? {
            world(lua)?.fire(r, "Ended", vec![]);
        }
    }
    Ok(())
}

/// Brings one player up to date and moves it on by `dt`; true when it ended.
fn refresh(lua: &Lua, r: Ref, dt: f64) -> mlua::Result<bool> {
    let (uri, track, on, looped, auto, speed, label) = {
        let w = world(lua)?;
        // (a play test's server has the same labels, but no one looks at it)
        let seen = w.side == Side::Client || w.mode != RunMode::Play;
        let d = w.d();
        let label = d.dom.get_by_ref(r).map(|i| i.parent());
        (
            uri_of(d, r).unwrap_or_default(),
            track_of(d, r),
            flag(d, r, "Enabled"),
            flag(d, r, "Loop"),
            flag(d, r, "AutoPlay"),
            speed(d, r),
            label.filter(|l| seen && d.dom.get_by_ref(*l).is_some_and(|i| i.class == "ImageLabel")),
        )
    };
    let mut st = images(lua);
    let Images { players, told, .. } = &mut *st;
    let p = players.entry(r).or_default();
    if p.uri != uri {
        let (asked, play) = if p.uri.is_empty() { (p.asked, p.play) } else { (false, Play::Stopped) };
        *p = Player { uri: uri.clone(), label: p.label, asked, play, ..Default::default() };
    }
    if p.label != label {
        if let Some(l) = p.label {
            show(l, None);
        }
        p.label = label;
    }
    let a = match uri.is_empty() {
        true => None,
        false => match content(&uri) {
            Content::Ready(a) => Some(a),
            Content::Loading => None,
            Content::Failed(e) => {
                if told.insert(uri.clone()) {
                    let text = format!("AnimationPlayer: {uri} failed to load: {e}");
                    drop(st);
                    world(lua)?.output.push((Level::Warn, text));
                    st = images(lua);
                }
                None
            }
        },
    };
    let Images { players, made, .. } = &mut *st;
    let Some(p) = players.get_mut(&r) else { return Ok(false) };
    let clip = a.as_ref().and_then(|a| active(a, made.get(&uri), track.as_deref()));
    let (Some(a), Some(clip), true) = (a, clip, on) else {
        if let Some(l) = p.label {
            show(l, None);
        }
        return Ok(false);
    };
    let mut fresh = false;
    if !p.ready {
        p.ready = true;
        fresh = true;
        if !p.asked && auto {
            p.play = Play::Playing;
        }
    }
    if p.clip.as_deref() != Some(clip.name.as_str()) {
        p.clip = Some(clip.name.clone());
        p.time = start_of(&clip, speed);
        fresh = true;
    }
    let mut ended = false;
    if p.play == Play::Playing && !fresh {
        (p.time, ended) = advance(p.time, dt, speed, clip.length(), looped);
        if ended {
            p.play = Play::Stopped;
        }
    }
    if let (Some(l), Some(f)) = (p.label, clip.frames.get(clip.at(p.time))) {
        show(l, Some(frame(&a, f.0)));
    }
    Ok(ended)
}

/// The player's content, if it is here, and its active clip.
fn now(lua: &Lua, r: Ref) -> mlua::Result<Option<Clip>> {
    let (uri, track) = {
        let w = world(lua)?;
        (uri_of(w.d(), r), track_of(w.d(), r))
    };
    let Some(uri) = uri else { return Ok(None) };
    let Content::Ready(a) = content(&uri) else { return Ok(None) };
    Ok(active(&a, images(lua).made.get(&uri), track.as_deref()))
}

pub fn prop_get(lua: &Lua, r: Ref, key: &str) -> mlua::Result<Option<Value>> {
    let st = images(lua);
    let p = st.players.get(&r);
    Ok(Some(match key {
        "IsPlaying" => Value::Boolean(p.is_some_and(|p| p.play == Play::Playing)),
        "TimePosition" => Value::Number(p.map_or(0.0, |p| p.time)),
        "CurrentFrame" => {
            let time = p.map_or(0.0, |p| p.time);
            drop(st);
            // (1 without a clip: the API dump's default)
            Value::Number(now(lua, r)?.map_or(1, |c| c.at(time) + 1) as f64)
        }
        _ => return Ok(None),
    }))
}

fn seek(lua: &Lua, r: Ref, time: f64) -> mlua::Result<()> {
    refresh(lua, r, 0.0)?;
    let clip = now(lua, r)?;
    let mut st = images(lua);
    let p = st.players.entry(r).or_default();
    if let Some(c) = clip {
        p.time = time.clamp(0.0, c.length());
        p.clip = Some(c.name);
    }
    drop(st);
    refresh(lua, r, 0.0).map(|_| ())
}

pub fn set_time(lua: &Lua, r: Ref, value: &Value) -> mlua::Result<()> {
    let t = num(value).ok_or_else(|| {
        rt_err(format!("Unable to assign property TimePosition. double expected, got {}", value.type_name()))
    })?;
    seek(lua, r, if t.is_finite() { t } else { 0.0 })
}

pub fn call(lua: &Lua, name: &str, r: Ref, args: &MultiValue) -> mlua::Result<MultiValue> {
    match name {
        "Play" | "Pause" | "Stop" => {
            // (a content set in this same frame is looked at first)
            refresh(lua, r, 0.0)?;
            let start = now(lua, r)?.map(|c| Ok::<_, mlua::Error>(start_of(&c, speed(world(lua)?.d(), r)))).transpose()?;
            let mut st = images(lua);
            let p = st.players.entry(r).or_default();
            p.asked = true;
            let was = p.play;
            match name {
                "Play" => {
                    if was == Play::Stopped {
                        p.time = start.unwrap_or(0.0);
                    }
                    p.play = Play::Playing;
                }
                "Pause" if was == Play::Playing => p.play = Play::Paused,
                "Pause" => {}
                _ => p.play = Play::Stopped,
            }
            drop(st);
            refresh(lua, r, 0.0)?;
            if name == "Stop" && was != Play::Stopped {
                world(lua)?.fire(r, "Stopped", vec![]);
            }
            Ok(MultiValue::new())
        }
        "GetParameter" => Ok(MultiValue::from_iter([match parameter(args)?.as_str() {
            "Clip" => {
                let name = match now(lua, r)? {
                    Some(c) => Some(c.name),
                    None => track_of(world(lua)?.d(), r),
                };
                match name {
                    Some(n) => Value::String(lua.create_string(n)?),
                    None => Value::Nil,
                }
            }
            "CurrentFrame" => prop_get(lua, r, "CurrentFrame")?.unwrap_or(Value::Nil),
            _ => Value::Nil,
        }])),
        _ => {
            let value = args.get(2).cloned().unwrap_or(Value::Nil);
            match (parameter(args)?.as_str(), &value) {
                ("Clip", Value::Nil) => store_prop(lua, r, "Track", Variant::String(String::new()))?,
                ("Clip", Value::String(s)) => {
                    store_prop(lua, r, "Track", Variant::String(s.to_string_lossy()))?;
                }
                ("CurrentFrame", Value::Nil) => {}
                ("CurrentFrame", v) if num(v).is_some() => {
                    let index = (num(v).unwrap_or(1.0).max(1.0) as usize) - 1;
                    if let Some(c) = now(lua, r)? {
                        seek(lua, r, c.start(index.min(c.frames.len().saturating_sub(1))))?;
                    }
                }
                ("Clip" | "CurrentFrame", v) => {
                    return Err(rt_err(format!("Unable to set parameter {} to a {}", parameter(args)?, v.type_name())));
                }
                _ => {}
            }
            refresh(lua, r, 0.0)?;
            Ok(MultiValue::new())
        }
    }
}

fn parameter(args: &MultiValue) -> mlua::Result<String> {
    match args.get(1) {
        Some(Value::String(s)) => Ok(s.to_string_lossy()),
        None | Some(Value::Nil) => Err(rt_err("Argument 1 missing or nil")),
        Some(v) => Err(rt_err(format!("Unable to cast {} to string", v.type_name()))),
    }
}

/// The functions anim_lib.luau's AnimationClipProvider uses.
pub fn install(lua: &Lua) -> mlua::Result<()> {
    // clips(uri): nil while it loads, or an error's text, or
    // {{Name, Frames = {{FrameName, Duration}}}}.
    lua.globals().set(
        "__rs_anim_image_clips",
        lua.create_function(|lua, uri: String| {
            let a = match content(&uri) {
                Content::Loading => return Ok(Value::Nil),
                Content::Failed(e) => return Ok(Value::String(lua.create_string(&*e)?)),
                Content::Ready(a) => a,
            };
            let all = clips(&a, images(lua).made.get(&uri));
            let out = lua.create_table()?;
            for c in all {
                let frames = lua.create_table()?;
                for (i, seconds) in &c.frames {
                    let f = lua.create_table()?;
                    f.set("FrameName", a.frames[*i].name.as_str())?;
                    // (a frame's 0.1 s reads 0.1, not a float's 0.10000000149)
                    f.set("Duration", (*seconds as f64 * 1e6).round() / 1e6)?;
                    frames.push(f)?;
                }
                let t = lua.create_table()?;
                t.set("Name", c.name)?;
                t.set("Frames", frames)?;
                out.push(t)?;
            }
            Ok(Value::Table(out))
        })?,
    )?;
    lua.globals().set(
        "__rs_anim_image_add",
        lua.create_function(|lua, (uri, name, frames): (String, String, Table)| {
            let Content::Ready(a) = content(&uri) else { return Err(rt_err("the animated image is not loaded")) };
            let mut made = Vec::new();
            for f in frames.sequence_values::<Table>() {
                let f = f?;
                let (frame, seconds): (String, f64) = (f.get("FrameName")?, f.get("Duration")?);
                let i = a.frames.iter().position(|x| x.name == frame);
                let i = i.ok_or_else(|| rt_err(format!("AddAnimatedImageClipAsync: there is no frame \"{frame}\"")))?;
                if !(seconds.is_finite() && seconds > 0.0) {
                    return Err(rt_err("AddAnimatedImageClipAsync: Duration must be more than 0"));
                }
                made.push((i, seconds as f32));
            }
            if made.is_empty() {
                return Err(rt_err("AddAnimatedImageClipAsync: a clip needs at least one frame"));
            }
            let mut st = images(lua);
            let of = st.made.entry(uri).or_default();
            of.retain(|c| c.name != name);
            of.push(Clip { name, frames: made });
            Ok(())
        })?,
    )?;
    lua.globals().set(
        "__rs_anim_image_index",
        lua.create_function(|lua, (uri, name, time): (String, String, f64)| {
            let Content::Ready(a) = content(&uri) else { return Ok(None) };
            let all = clips(&a, images(lua).made.get(&uri));
            Ok(all.iter().find(|c| c.name == name).map(|c| c.at(time) + 1))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "anim_images_tests.rs"]
mod tests;
