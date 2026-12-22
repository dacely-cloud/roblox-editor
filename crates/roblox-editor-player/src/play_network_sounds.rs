//! Sounds between a host and its guests. Each hears the game in its own
//! process: the server's Play, Stop, Pause, Resume and TimePosition writes go
//! to the guest's copy, and a guest's own on a server Sound go back as local
//! Play's client does it (`Game::game_requests`).
use super::super::guest_character::Transport;
use super::super::*;
use roblox_editor_engine::runtime::ext::SoundCmd;

/// What goes with a publication: the orders of this step, and for a guest that
/// joins the sounds that play already. Refs become the replica's.
pub(super) fn publish(s: &mut PlaySession, joined: bool) -> Vec<(Ref, Transport)> {
    let mut orders = std::mem::take(&mut s.game.sound_orders);
    if !joined {
        orders = s
            .server
            .as_ref()
            .and_then(|x| x.world.as_ref())
            .map(|w| {
                let at = |r| w.input.sound_pos.get(r).copied().unwrap_or(0.0);
                w.input.sound_playing.iter().map(|r| (*r, Transport::Run(SoundCmd::Resume, at(r)))).collect()
            })
            .unwrap_or_default();
        orders.sort_unstable_by_key(|(r, _)| rbx_dom_weak::ref_order(*r));
    }
    orders.into_iter().filter_map(|(r, t)| Some((*s.map.s2c.get(&r)?, t))).collect()
}

/// IsPlaying of the sounds a frame starts or ends, for the handlers of what
/// the frame changes (in local Play it is set before the client hears of it).
pub(super) fn announce(s: &mut PlaySession, orders: &[(Ref, Transport)]) {
    let Some(w) = s.client.as_mut().and_then(|c| c.world.as_mut()) else { return };
    for (r, order) in orders {
        let Some((&c, playing)) = s.map.s2c.get(r).zip(order.playing()) else { continue };
        if playing {
            w.input.sound_playing.insert(c);
        } else {
            w.input.sound_playing.remove(&c);
        }
    }
}
