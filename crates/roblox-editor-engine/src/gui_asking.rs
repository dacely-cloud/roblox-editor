//! What of Roblox's own stands on the player's screen and is for the person
//! alone. Whoever plays on their behalf (play_control.rs of the player) holds
//! its keys and clicks back while a question is open, and never presses
//! anything of Roblox's.

use egui::Pos2;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::ustr;
use roblox_editor_core::doc::{is_a, Document};

use super::input::{interactive_at, passed_buttons, reached};
use super::{boolp, point_in_hit, text_prop, Gui};

/// Set by the function that opens every such window (domains/core_window.luau).
const ASKS: &str = "AsksThePerson";
/// How many of a window's lines are told.
const LINES: usize = 4;

/// The words of the open window in which Roblox asks the person something, or
/// None when there is certainly none. A window that does not say what it is
/// counts when a button of it keeps the mouse (`Modal`). A document without
/// CoreGui cannot tell and counts as asking.
pub fn asking(d: &Document) -> Option<String> {
    let Some(core) = d.find_child(d.dom.root_ref(), "CoreGui") else {
        return Some(String::new());
    };
    let screens = d.dom.get_by_ref(core)?.children();
    let open = screens.iter().copied().find(|&screen| boolp(d, screen, "Enabled", true) && (declared(d, screen) || keeps_mouse(d, screen)))?;
    let mut words = Vec::new();
    read(d, open, &mut words);
    Some(words.join(" "))
}

fn declared(d: &Document, screen: Ref) -> bool {
    let attributes = d.dom.get_by_ref(screen).and_then(|node| node.properties.get(&ustr("Attributes")));
    matches!(attributes, Some(Variant::Attributes(all)) if all.get(ASKS).is_some())
}

/// The shown GUI objects directly in `parent`.
fn shown(d: &Document, parent: Ref) -> impl Iterator<Item = Ref> + '_ {
    let children = d.dom.get_by_ref(parent).map_or(&[][..], |node| node.children());
    children.iter().copied().filter(|&child| {
        d.class_of(child).is_some_and(|class| is_a(&class, "GuiObject")) && boolp(d, child, "Visible", true)
    })
}

fn keeps_mouse(d: &Document, parent: Ref) -> bool {
    shown(d, parent).any(|item| boolp(d, item, "Modal", false) || keeps_mouse(d, item))
}

fn read(d: &Document, parent: Ref, words: &mut Vec<String>) {
    for item in shown(d, parent) {
        if words.len() == LINES {
            return;
        }
        let text = text_prop(d, item, "Text");
        if d.class_of(item).is_some_and(|class| class == "TextLabel") && !text.trim().is_empty() {
            words.push(text);
        }
        read(d, item, words);
    }
}

impl Gui {
    /// Whether a press at `p` would reach something of Roblox's own: a button or
    /// text box, or with none there, a panel that keeps it from the world. A
    /// plain panel over a button of the game, such as the chat's, lets it
    /// through as it does for a person.
    pub fn core_gui_at(&self, d: &Document, p: Pos2) -> bool {
        let p = self.pointer_map.map_or(p, |map| map * p);
        let Some(core) = d.find_child(d.dom.root_ref(), "CoreGui") else {
            return true;
        };
        let under = reached(self.hits.iter().filter(|hit| point_in_hit(hit, p)).cloned().collect());
        let first = match interactive_at(&under) {
            Some(top) => Some(&under[top]),
            None => under.iter().rfind(|hit| hit.sink || hit.scrolling || hit.drag),
        };
        first.map(|hit| hit.r).into_iter().chain(passed_buttons(&under)).any(|hit| d.is_ancestor(core, hit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::Hit;
    use egui::{pos2, Rect};
    use rbx_dom_weak::InstanceBuilder;

    fn screen(d: &mut Document) -> Ref {
        let core = d.dom.insert(d.dom.root_ref(), InstanceBuilder::new("CoreGui").with_name("CoreGui"));
        d.dom.insert(core, InstanceBuilder::new("ScreenGui").with_name("Later"))
    }

    #[test]
    fn a_window_that_does_not_say_what_it_is_counts_when_it_keeps_the_mouse() {
        let mut d = Document::new_place();
        let screen = screen(&mut d);
        let frame = d.dom.insert(screen, InstanceBuilder::new("Frame"));
        d.dom.insert(frame, InstanceBuilder::new("TextLabel").with_property("Text", "Sure?"));
        assert_eq!(asking(&d), None);
        let button = d.dom.insert(frame, InstanceBuilder::new("TextButton").with_property("Modal", true));
        assert_eq!(asking(&d).as_deref(), Some("Sure?"));
        d.set_prop_live(button, ustr("Visible"), Variant::Bool(false));
        assert_eq!(asking(&d), None);
    }

    #[test]
    fn a_document_that_cannot_tell_counts_as_asking() {
        let mut d = Document::new_place();
        if let Some(core) = d.find_child(d.dom.root_ref(), "CoreGui") {
            d.dom.destroy(core);
        }
        assert_eq!(asking(&d).as_deref(), Some(""));
    }

    #[test]
    fn a_press_is_roblox_s_when_a_button_or_nothing_but_a_panel_of_it_takes_it() {
        let mut d = Document::new_place();
        let screen = screen(&mut d);
        let own = d.dom.insert(screen, InstanceBuilder::new("TextButton"));
        let panel = d.dom.insert(screen, InstanceBuilder::new("Frame"));
        let game = d.dom.insert(d.dom.root_ref(), InstanceBuilder::new("TextButton"));
        let hit = |r: Ref, button: bool, sink: bool| Hit {
            r,
            quad: [pos2(0.0, 0.0), pos2(9.0, 0.0), pos2(9.0, 9.0), pos2(0.0, 9.0)],
            clip: None,
            corner: [0.0; 4],
            local_rect: Rect::NOTHING,
            inv_aff: None,
            button,
            textbox: false,
            sink,
            scrolling: false,
            scroll_left: false,
            scroll_thickness: 0.0,
            page_layout: None,
            drag: false,
            painted: true,
            input_sink: None,
        };
        let covered = |hits: Vec<Hit>| Gui { hits, ..Default::default() }.core_gui_at(&d, pos2(5.0, 5.0));
        assert!(!covered(vec![]));
        assert!(!covered(vec![hit(game, true, true)]));
        assert!(!covered(vec![hit(game, true, true), hit(panel, false, true)]));
        assert!(!covered(vec![hit(panel, false, false)]));
        assert!(covered(vec![hit(panel, false, true)]));
        assert!(covered(vec![hit(game, true, true), hit(own, true, true)]));
        assert!(covered(vec![hit(own, true, true), hit(game, true, false)]));
    }
}
