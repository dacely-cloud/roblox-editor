use super::*;
use crate::runtime::{destroy_inst, ext::create_any, set_parent, store_prop};
use rbx_dom_weak::types::{Enum, Variant};

// ------------------------------------------- SoundService's default listener

/// What `SoundService.DefaultListenerLocation` had the engine make.
pub(super) struct DefaultListener {
    location: u32,
    /// The camera or the character's PrimaryPart it stands on.
    on: Ref,
    /// Listener (or the Attachment it is in), then output.
    made: [Ref; 2],
    /// The Attachment that faces where the camera does.
    turned: Option<Ref>,
}

const CHARACTER: u32 = 2;
const CAMERA: u32 = 3;

/// Enum.ListenerLocation with `Default` resolved: the camera when
/// VoiceChatService sets up default voice through the audio API.
fn wanted(w: &World) -> Option<(u32, Ref)> {
    let d = w.d();
    let root = d.dom.root_ref();
    let location = match pe(d, d.find_child(root, "SoundService")?, "DefaultListenerLocation", 0) {
        0 => {
            let voice = d.find_child(root, "VoiceChatService")?;
            let on = pb(d, voice, "EnableDefaultVoice", true) && pe(d, voice, "UseAudioApi", 0) == 2;
            on.then_some(CAMERA)?
        }
        l => l,
    };
    let on = match location {
        CHARACTER => {
            let c = w.local_character()?;
            pref(d, c, "PrimaryPart").or_else(|| d.find_child(c, "HumanoidRootPart"))?
        }
        CAMERA => pref(d, d.workspace()?, "CurrentCamera")?,
        _ => return None,
    };
    Some((location, on))
}

/// Keeps the default AudioListener where the place wants it (client).
pub(super) fn step(lua: &Lua) -> mlua::Result<()> {
    let (want, stands) = {
        let w = world(lua)?;
        if w.side != Side::Client && w.has_peer {
            return Ok(());
        }
        let m = media(lua)?;
        let now = m.listener.as_ref().filter(|l| w.d().exists(l.made[0]) && w.d().exists(l.made[1]));
        (wanted(&w), now.map(|l| (l.location, l.on)))
    };
    let had = media(lua)?.listener.as_ref().map(|l| (l.location, l.on));
    // (one a script destroyed stays gone until the place asks for another)
    if want != had {
        let old = media(lua)?.listener.take();
        if let Some(old) = old {
            for r in old.made {
                if world(lua)?.d().exists(r) {
                    destroy_inst(lua, r)?;
                }
            }
        }
        if let Some((location, on)) = want {
            let made = make(lua, location, on)?;
            media(lua)?.listener = Some(made);
        }
    } else if stands.is_none() {
        return Ok(());
    }
    let turned = media(lua)?.listener.as_ref().and_then(|l| l.turned.zip(Some(l.on)));
    if let Some((attachment, on)) = turned {
        let local = {
            let w = world(lua)?;
            let d = w.d();
            let camera = d.workspace().and_then(|ws| pref(d, ws, "CurrentCamera")).and_then(|c| roblox_editor_core::doc::xform_of(d, c));
            let part = roblox_editor_core::doc::xform_of(d, on);
            camera.zip(part).map(|(c, p)| Xform { pos: glam::Vec3::ZERO, rot: p.rot.transpose() * c.rot })
        };
        if let Some(x) = local {
            store_prop(lua, attachment, "CFrame", Variant::CFrame(x.to_cframe()))?;
        }
    }
    Ok(())
}

fn make(lua: &Lua, location: u32, on: Ref) -> mlua::Result<DefaultListener> {
    let listener = create_any(lua, "AudioListener")?;
    let holder = if location == CHARACTER {
        let a = create_any(lua, "Attachment")?;
        set_parent(lua, listener, a)?;
        a
    } else {
        listener
    };
    set_parent(lua, holder, on)?;
    let output = create_any(lua, "AudioDeviceOutput")?;
    let service = {
        let w = world(lua)?;
        let d = w.d();
        d.find_child(d.dom.root_ref(), "SoundService").unwrap_or_else(|| d.dom.root_ref())
    };
    set_parent(lua, output, service)?;
    let wire = create_any(lua, "Wire")?;
    store_prop(lua, wire, "SourceInstance", Variant::Ref(listener))?;
    store_prop(lua, wire, "TargetInstance", Variant::Ref(output))?;
    set_parent(lua, wire, listener)?;
    refresh(lua, true)?;
    Ok(DefaultListener { location, on, made: [holder, output], turned: (location == CHARACTER).then_some(holder) })
}

// ------------------------------------------------ the listener of `Sound`s

/// SoundService:SetListener is a write of ListenerType, ListenerCFrame and
/// ListenerObject.
pub fn set_sound_listener(lua: &Lua, mode: u32, cf: Option<Xform>, object: Option<Ref>) -> mlua::Result<()> {
    let service = {
        let w = world(lua)?;
        let d = w.d();
        d.find_child(d.dom.root_ref(), "SoundService")
    };
    let Some(s) = service else { return Ok(()) };
    store_prop(lua, s, "ListenerType", Variant::Enum(Enum::from_u32(mode)))?;
    if let Some(x) = cf {
        store_prop(lua, s, "ListenerCFrame", Variant::CFrame(x.to_cframe()))?;
    }
    if let Some(r) = object {
        store_prop(lua, s, "ListenerObject", Variant::Ref(r))?;
    }
    Ok(())
}
