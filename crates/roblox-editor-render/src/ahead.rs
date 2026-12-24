//! Pipelines made without stopping the browser.
//!
//! A browser compiles a pipeline in its graphics process, and `create_render_pipeline`
//! makes that process, the page and the picture wait for it. The website's player offers
//! `window.__rswAhead` (web/preview/worker.js `pipelinesAhead`): what is made between its
//! `begin` and `end` compiles beside the picture. [`make`] hands such a pipeline back at
//! once. One that is drawn with before it is ready is either waited for, as ever, or its
//! draws are left out of the picture ([`soft`]).
//!
//! Everywhere else pipelines are made the usual way and are always ready.

use std::sync::atomic::{AtomicBool, Ordering};

static WAIT: AtomicBool = AtomicBool::new(false);

/// Every pipeline asked for up to one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ticket(u32);

impl Ticket {
    /// Whether all of them can be drawn with.
    pub fn ready(self) -> bool {
        self.0 == 0 || page::ready(self.0)
    }
}

/// Runs `make`, whose pipelines may still be compiling when it returns. Drawing with one waits.
pub fn make<T>(make: impl FnOnce() -> T) -> T {
    page::run(false, make)
}

/// As [`make`], but what is drawn with a pipeline that is not ready stays out of that picture.
/// Never for a pass whose result is kept for later pictures.
pub fn soft<T>(make: impl FnOnce() -> T) -> T {
    if WAIT.load(Ordering::Relaxed) {
        return make();
    }
    page::run(true, make)
}

/// Whether [`soft`] waits all the same, for a picture that must show everything.
pub(crate) fn wait(wait: bool) {
    WAIT.store(wait, Ordering::Relaxed);
}

/// Everything asked for so far.
pub fn asked() -> Ticket {
    Ticket(page::asked())
}

/// How often draws were left out of a picture so far. A picture during which this grew is incomplete.
pub fn skipped() -> u32 {
    page::skipped()
}

/// Counts something the caller itself leaves out of this picture until its pipelines are ready.
pub fn leave_out() {
    page::leave_out();
}

/// What the browser had against a shader that compiled beside the picture.
pub fn fault() -> Option<String> {
    page::fault().filter(|text| !text.is_empty())
}

#[cfg(not(target_arch = "wasm32"))]
mod page {
    pub(super) fn run<T>(_soft: bool, make: impl FnOnce() -> T) -> T {
        make()
    }

    pub(super) fn ready(_ticket: u32) -> bool {
        true
    }

    pub(super) fn asked() -> u32 {
        0
    }

    pub(super) fn skipped() -> u32 {
        0
    }

    pub(super) fn leave_out() {}

    pub(super) fn fault() -> Option<String> {
        None
    }
}

#[cfg(target_arch = "wasm32")]
mod page {
    use js_sys::{Function, Reflect};
    use wasm_bindgen::{JsCast as _, JsValue};

    struct Page {
        begin: Function,
        end: Function,
        ready: Function,
        asked: Function,
        skipped: Function,
        leave_out: Function,
        fault: Function,
    }

    impl Page {
        fn find() -> Option<Page> {
            let page = Reflect::get(&js_sys::global(), &"__rswAhead".into()).ok()?;
            let function = |name: &str| Reflect::get(&page, &name.into()).ok()?.dyn_into().ok();
            Some(Page {
                begin: function("begin")?,
                end: function("end")?,
                ready: function("ready")?,
                asked: function("asked")?,
                skipped: function("skipped")?,
                leave_out: function("leaveOut")?,
                fault: function("fault")?,
            })
        }
    }

    thread_local! {
        static PAGE: Option<Page> = Page::find();
    }

    fn number(ask: impl FnOnce(&Page) -> Result<JsValue, JsValue>) -> u32 {
        PAGE.with(|page| {
            let answer = page.as_ref().and_then(|page| ask(page).ok());
            answer.and_then(|value| value.as_f64()).unwrap_or(0.0) as u32
        })
    }

    pub(super) fn run<T>(soft: bool, make: impl FnOnce() -> T) -> T {
        PAGE.with(|page| {
            let Some(page) = page else { return make() };
            // (one inside another belongs to the outer one)
            let began = page.begin.call1(&JsValue::NULL, &soft.into()).is_ok_and(|v| v.is_truthy());
            let made = make();
            if began {
                let _ = page.end.call0(&JsValue::NULL);
            }
            made
        })
    }

    pub(super) fn ready(ticket: u32) -> bool {
        PAGE.with(|page| {
            page.as_ref().is_none_or(|page| {
                page.ready.call1(&JsValue::NULL, &ticket.into()).is_ok_and(|v| v.is_truthy())
            })
        })
    }

    pub(super) fn asked() -> u32 {
        number(|page| page.asked.call0(&JsValue::NULL))
    }

    pub(super) fn skipped() -> u32 {
        number(|page| page.skipped.call0(&JsValue::NULL))
    }

    pub(super) fn leave_out() {
        number(|page| page.leave_out.call0(&JsValue::NULL));
    }

    pub(super) fn fault() -> Option<String> {
        PAGE.with(|page| page.as_ref().and_then(|page| page.fault.call0(&JsValue::NULL).ok()?.as_string()))
    }
}
