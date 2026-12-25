//! A push, a jump and a belt move a character the same way whatever the picture rate.
//! Each picture is one step of the client, the server keeps its own 1/60 s, as in the
//! website's worker. The distances themselves are ours, not measured in Studio.
use super::*;
use crate::preview::PreviewDocument;
use roblox_editor_core::doc::DocKind;
use std::collections::BTreeMap;

const PLACE: &str = include_str!("picture_rates.rbxlx");

/// What the place's script printed ("RESULT name value") at so many pictures a second.
fn results(rate: f64) -> BTreeMap<String, f64> {
    let picture = 1.0 / rate;
    let mut game = Game::new(None);
    game.fixed_dt = Some(picture as f32);
    PreviewDocument::decode(DocKind::Place, "rates.rbxlx".into(), PLACE.as_bytes().to_vec()).unwrap().install(&mut game);
    let mut sim = Simulation::new(game);
    crate::preview::start(&mut sim.game, DocKind::Place);
    sim.game.play.as_mut().unwrap().map.dedicated_simulation = true;
    let (mut found, mut server_due) = (BTreeMap::new(), 0.0);
    for _ in 0..(60.0 * rate) as usize {
        sim.render(picture as f32);
        sim.step(Side::Client, picture as f32);
        server_due += picture;
        while server_due >= STEP - 1e-6 {
            server_due -= STEP;
            sim.step(Side::Server, STEP as f32);
        }
        for line in sim.game.log.drain(..) {
            let mut words = line.text.split_whitespace().skip_while(|word| *word != "RESULT").skip(1);
            let Some(name) = words.next() else { continue };
            if name == "end" {
                return found;
            }
            found.insert(name.to_owned(), words.next().unwrap().parse().unwrap());
        }
    }
    panic!("the place did not finish at {rate} pictures a second: {found:?}");
}

/// The values of these names are the same at 15 and 144 pictures a second as at 60.
fn same_at_every_rate(names: &[&str]) {
    let usual = results(60.0);
    for rate in [15.0, 144.0] {
        let there = results(rate);
        for name in names {
            let (want, got) = (usual[*name], there[*name]);
            assert!((got - want).abs() <= 0.02 + want * 0.03, "{name} at {rate}: {got}, at 60: {want}");
        }
    }
}

#[test]
fn a_push_on_the_ground_carries_as_far_at_every_picture_rate() {
    same_at_every_rate(&["stand30", "stand100", "walk30", "walk100"]);
}

#[test]
fn a_push_in_the_air_carries_as_far_at_every_picture_rate() {
    same_at_every_rate(&["air30", "air100"]);
}

#[test]
fn a_jump_a_push_up_and_a_belt_are_the_same_at_every_picture_rate() {
    same_at_every_rate(&["jump", "up", "belt"]);
}
