//! Frame-time driven viewport quality: Studio's automatic graphics level as
//! observed on Windows, mapped to this renderer's passes.

use crate::drawing_time::Span;

const MAX_LEVEL: u8 = 21;
const START_LEVEL: u8 = 5;
const HISTORY: usize = 32;
// The Windows stepped profile is 34 ms through level 13, then
// ramps to the 19 ms endpoint at level 16.
const TARGET_MS: [f32; 21] = [
    34., 34., 34., 34., 34., 34., 34., 34., 34., 34., 34., 34., 34., 29., 24., 19., 19., 19., 19.,
    19., 19.,
];
const DRAW_DISTANCE: [f32; 21] = [
    500., 800., 1200., 1600., 1600., 1600., 1600., 1600., 1600., 1600., 1600., 1600., 2200., 3000.,
    4000., 6000., 10000., 100000., 100000., 100000., 100000.,
];
const SPRITE_QUALITY: [u8; 21] = [
    0, 0, 0, 0, 0, 0, 1, 2, 3, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17,
];

#[derive(Clone, Copy, Debug)]
pub struct Profile(u8);

impl Profile {
    /// Fixed native and browser preview profile. Capability checks still
    /// apply when the GPU allocates the actual targets.
    pub fn highest() -> Self {
        Self(MAX_LEVEL)
    }

    /// The profile of quality level `level` (1..=21).
    pub fn at(level: u8) -> Self {
        Self(level.clamp(1, MAX_LEVEL))
    }
    pub fn level(self) -> u8 {
        self.0
    }
    pub fn distance(self) -> f32 {
        DRAW_DISTANCE[usize::from(self.0 - 1)]
    }
    /// Small-part screen-size cull radius in viewport pixels.
    /// Studio 0.748: `max(0.05, low + (high - low) * min(level / 21, 1)) / 1080`
    /// where `0.05` is the floor clamp, `1.0` is the
    /// high-level pixel cutoff, and `low = 8.0` is the desktop profile override
    /// (`4.0` built-in default).
    pub fn lod_radius_pixels(self, height: u32) -> f32 {
        let cutoff = (8.0 + (1.0 - 8.0) * f32::from(self.0) / f32::from(MAX_LEVEL)).max(0.05);
        0.5 * cutoff * height as f32 / 1080.0
    }
    /// Small-caster cull radius in shadow-map texels: a caster whose
    /// bounding radius covers fewer texels of a sun cascade's tile is not
    /// drawn into it. [verified: Studio 0.748
    /// `FrameRateManager::getCullPixelsOverTargetHeightShadowMap(chart)` =
    /// `max(0.05, 8 + (2 - 8) * level / 21) / chart`, built-in
    /// CullPixelsShadowMapLow 8 and High 2, called with the cascade's
    /// atlas chart size by `ShadowCascadeDispatchView::reset`]; halved
    /// into a radius as lod_radius_pixels does (an estimate, as there).
    pub fn shadow_cull_texels(self) -> f32 {
        0.5 * (8.0 + (2.0 - 8.0) * f32::from(self.0) / f32::from(MAX_LEVEL)).max(0.05)
    }
    pub fn detail(self) -> f32 {
        match self.0 {
            1..=6 => 0.0,
            7..=14 => 1.0,
            _ => 2.0,
        }
    }
    pub fn samples(self) -> u32 {
        match self.0 {
            1..=16 => 1,
            17 => 2,
            _ => 4,
        }
    }
    pub fn ssao(self) -> bool {
        self.0 >= 20
    }
    pub fn shadow_tile_divisor(self) -> u32 {
        #[cfg(target_arch = "wasm32")]
        {
            return match self.0 {
                1..=3 => 0,
                4..=13 => 2,
                _ => 1,
            };
        }
        #[cfg(not(target_arch = "wasm32"))]
        match self.0 {
            1..=3 => 0,
            4..=5 => 4,
            6..=13 => 2,
            _ => 1,
        }
    }
    /// Side of the website player's 3D picture as a share of the screen's, with
    /// `ratio` pixels to a point: half on the lowest levels, but never less
    /// than one and a half pixels to a point (one on level 1), so that small
    /// text on signs stays readable. Our own rule, not Studio's: the picture's
    /// memory and its filling are what a phone has least of.
    pub fn page_picture(self, ratio: f32) -> f32 {
        if self.0 > HALF_PICTURE_LEVEL {
            return 1.0;
        }
        let least = if self.0 == 1 { 1.0 } else { 1.5 };
        (least / ratio.max(1.0)).clamp(0.5, 1.0)
    }
    pub fn grass(self) -> usize {
        // (weak-GPU mode: off below level 4, where sun shadows start)
        if self.0 <= 3 && roblox_editor_core::roblox_editor_settings::weak_gpu() {
            2
        } else if cfg!(target_arch = "wasm32") {
            // Keep grass density constant across automatic levels on wasm32 so
            // stepping across L6 <-> L7 never tears down and rebuilds every
            // grass chunk on the main thread (which caused ~10s oscillation
            // spikes and visible grass popping on terrain places like Castle).
            if roblox_editor_core::roblox_editor_settings::mobile_ui() { 1 } else { 0 }
        } else if self.0 <= 6 {
            1
        } else {
            0
        }
    }
    pub fn bloom(self) -> bool {
        self.0 >= 6
    }
    /// Studio post-FX quality tier:
    /// L1..7 = 0, L8..11 = 1, L12..15 = 2, L16..21 = 3.
    pub fn post_fx_tier(self) -> u8 {
        match self.0 {
            1..=7 => 0,
            8..=11 => 1,
            12..=15 => 2,
            _ => 3,
        }
    }
    pub fn clouds(self) -> bool {
        self.0 >= Self::clouds_min_level(cfg!(any(target_os = "ios", target_os = "android")))
    }

    /// Minimum quality level at which volumetric `Terrain.Clouds` render.
    /// Desktop matches Studio (`> 10`, i.e. L11+). Native mobile caps
    /// Automatic quality at L10 (`max_auto_level`), so mobile enables clouds
    /// from L7+ while keeping struggling/low-end devices at L1..6 cloud-free.
    fn clouds_min_level(mobile_native: bool) -> u8 {
        if mobile_native { 7 } else { 11 }
    }
    /// DepthOfField and SunRays from level 16: read from Studio 0.748 (postfx.rs). An old staff
    /// post says 8 for SunRays (devforum.roblox.com/t/post-processing-effects/25023).
    pub fn depth_of_field(self) -> bool {
        self.post_fx_tier() >= 3
    }
    pub fn sun_rays(self) -> bool {
        self.post_fx_tier() >= 3
    }
    pub fn particle_budget(self) -> usize {
        let sprite = usize::from(SPRITE_QUALITY[usize::from(self.0 - 1)]);
        roblox_editor_core::mech::FX_PARTICLES_MAX * (sprite + 3) / 20
    }
    /// Maximum summed viewport-clipped particle quad area per frame (`1.0` =
    /// one full screen of blended fragment overdraw). Prevents fill-rate
    /// collapse when the camera moves inside or very close to dense particle
    /// clouds (e.g. stacked `Fire` or high-rate `ParticleEmitter` balls)
    /// while leaving normal scenes untouched.
    pub fn particle_overdraw_budget(self) -> f32 {
        let small = cfg!(any(target_os = "ios", target_os = "android"))
            || (cfg!(target_arch = "wasm32") && roblox_editor_core::roblox_editor_settings::mobile_ui())
            || roblox_editor_core::roblox_editor_settings::weak_gpu();
        let full = |level: u8| {
            20.0 + if small { 60.0 } else { 100.0 } * f32::from(SPRITE_QUALITY[usize::from(level - 1)]) / 17.0
        };
        // Below level 10 the same factor from level to level: overlapping particles are most of
        // what an ultimate costs on a slow chip, and the passes a level switches off do not touch
        // them. From 10 up nothing is to be missing that is seen.
        const WHOLE: u8 = 10;
        if self.0 >= WHOLE {
            return full(self.0);
        }
        let least = roblox_editor_core::mech::FX_OVERDRAW_LOW;
        least * (full(WHOLE) / least).powf(f32::from(self.0.saturating_sub(3)) / f32::from(WHOLE - 3))
    }
}

/// Particle screen-area overdraw budget when manual quality mode is active
/// (`FrameIn::quality == None`).
pub fn default_particle_overdraw_budget() -> f32 {
    if cfg!(any(target_os = "ios", target_os = "android"))
        || (cfg!(target_arch = "wasm32") && roblox_editor_core::roblox_editor_settings::mobile_ui())
    {
        96.0
    } else if roblox_editor_core::roblox_editor_settings::weak_gpu() {
        96.0
    } else {
        128.0
    }
}

struct History {
    data: [f32; HISTORY],
    count: usize,
    next: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            data: [0.0; HISTORY],
            count: 0,
            next: 0,
        }
    }
}

impl History {
    fn push(&mut self, value: f32) {
        self.data[self.next] = value;
        self.next = (self.next + 1) % HISTORY;
        self.count = (self.count + 1).min(HISTORY);
    }

    fn mean(&self) -> f32 {
        self.data[..self.count].iter().sum::<f32>() / self.count as f32
    }

    /// The mean of the newest few: what holds now, after a sudden change.
    fn newest(&self) -> f32 {
        let count = self.count.min(HISTORY / 4);
        (1..=count).map(|back| self.data[(self.next + HISTORY - back) % HISTORY]).sum::<f32>() / count.max(1) as f32
    }

    fn variance(&self) -> f32 {
        let average = self.mean();
        self.data[..self.count]
            .iter()
            .map(|value| (value - average).powi(2))
            .sum::<f32>()
            / self.count.saturating_sub(1).max(1) as f32
    }
}

pub struct Automatic {
    level: u8,
    times: History,
    averages: History,
    render_times: History,
    /// The most the drawing can have taken; `render_times` holds the least.
    longest_times: History,
    up_delay: u16,
    down_delay: u16,
    over_budget: u8,
    backoff: u16,
    last_up: bool,
    step_hill: [f32; 21],
    gpu_key: Option<String>,
    /// The website player's rules (`for_page`).
    page: Option<Page>,
    last_step: Option<Step>,
}

/// One change of level and what the last frames took.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub from: u8,
    pub to: u8,
    pub frame_ms: f32,
    pub drawing_ms: f32,
}

/// The website player starts at its highest level: most devices can draw it,
/// and nobody should see a game begin without its glow. Crossing a level that
/// changes the samples or adds the ambient occlusion makes every target anew,
/// so the way down crosses each once, and a try to go up that failed makes the
/// next one wait much longer.
#[derive(Clone, Copy)]
struct Page {
    /// Milliseconds since the game began to be drawn.
    age_ms: f32,
    /// How long the drawing has been late without a break.
    late_ms: f32,
    /// On-time milliseconds since the last lasting lateness or change of level.
    calm_ms: f32,
    /// The slowest drawing (an average) of the last minutes at about this
    /// level, and how long ago. The level rises only if that fits too: else
    /// the picture would go up in each calm minute and down in each fight.
    slowest: [f32; 2],
    /// The quickest average of the last moments and their length so far: a
    /// single hiccup is over before they are, so it is never the slowest.
    lasting: [f32; 2],
    /// How long `slowest` counts and the level waits before it rises: short,
    /// so that one heavy moment is soon forgotten, and longer after each climb
    /// that did not last.
    memory_ms: f32,
    /// Milliseconds since the last climb.
    climbed_ms: f32,
    /// How often a climb over each costly level did not last (by level).
    failed: [u8; 22],
    /// How many times longer the drawing took above each costly level than
    /// just below it, when it was last left.
    dearer: [f32; 22],
    /// The levels just left (from, to) and what the drawing took before, until
    /// enough frames are there to compare.
    comparing: Option<(u8, u8, f32)>,
    /// The screen's pixels to a point.
    ratio: f32,
    /// How much of the drawing goes with the picture's pixels: more than at
    /// first thought once a smaller picture has shown it.
    pixels: f32,
}

impl Page {
    /// What a level's drawing takes, as a share of the highest level's.
    fn share(&self, level: u8) -> f32 {
        let picture = Profile(level).page_picture(self.ratio).powi(2);
        (1.0 - self.pixels + self.pixels * picture) * drawing_share(level)
    }

    /// Learns from a step between two sizes of the picture that made the
    /// drawing `quicker` times as long.
    fn learn_pixels(&mut self, from: u8, to: u8, quicker: f32) {
        let picture = |level: u8| Profile(level).page_picture(self.ratio).powi(2);
        let smaller = picture(to) / picture(from);
        if smaller < 1.0 {
            let alone = quicker * drawing_share(from) / drawing_share(to);
            self.pixels = ((1.0 - alone) / (1.0 - smaller)).clamp(self.pixels, 1.0);
        }
    }
}

/// A page's first moments count for nothing: files and shaders still arrive (an estimate).
const PAGE_START_MS: f32 = 4_000.0;
/// Only what lasts this long says how fast the device is; a file that loads
/// or another tab costs a few frames (an estimate).
const PAGE_LASTING_MS: f32 = 3_000.0;
/// How long a page remembers its slowest drawing and stays quick before it
/// goes up: at first, and after a climb that did not last (estimates: the longer
/// one outlasts the pause between two fights in most games).
const PAGE_MEMORY_MS: [f32; 2] = [15_000.0, 180_000.0];
/// A climb has failed when the level falls again within this time (an estimate).
const PAGE_TRIED_MS: f32 = 180_000.0;
/// Samples or occlusion alone make no picture take longer than this many
/// times: beyond it, the game itself drew less since (an estimate).
const DEARER_MAX: f32 = 2.0;

/// The levels where the targets are made anew: ambient occlusion from 20,
/// four samples below it. Under the lower one there is a single sample.
const COSTLY: [u8; 2] = [17, 20];

/// The highest level whose picture the website draws at half the screen's size
/// (`Profile::page_picture`).
const HALF_PICTURE_LEVEL: u8 = 3;
/// Where a phone's page starts: the best of the light levels.
const TOUCH_START_LEVEL: u8 = HALF_PICTURE_LEVEL;
/// How much of the drawing goes with the picture's pixels, until the page has seen it (an estimate).
const PIXEL_SHARE: f32 = 0.7;

/// The same without the picture's size (an
/// estimate: a quarter for each costly level, a twentieth for the others). It
/// only picks where a slow page lands; what is measured there decides the rest.
fn drawing_share(level: u8) -> f32 {
    COSTLY.iter().filter(|&&at| level < at).fold(0.95f32.powi(i32::from(MAX_LEVEL - level)), |share, _| share * 0.75)
}

const AUTO_QUALITY_KEY: &str = "auto_quality_level";

fn max_auto_level() -> u8 {
    if cfg!(target_arch = "wasm32") {
        if roblox_editor_core::roblox_editor_settings::mobile_ui() { 3 } else { 13 }
    } else if cfg!(any(target_os = "ios", target_os = "android")) {
        10
    } else {
        MAX_LEVEL
    }
}

/// Weak-GPU mode's first level: the lowest, with HBAO, sun and light
/// shadows, clouds, depth of field, bloom and the scene probe off, and
/// (weak GPUs only) no grass, so the first frames stay far below a Windows
/// TDR (2 s) on an HD 4600 or WARP. Automatic raises it as frame times allow.
const WEAK_START_LEVEL: u8 = 1;

impl Default for Automatic {
    fn default() -> Self {
        Self {
            level: if roblox_editor_core::roblox_editor_settings::weak_gpu() { WEAK_START_LEVEL } else { START_LEVEL },
            times: History::default(),
            averages: History::default(),
            render_times: History::default(),
            longest_times: History::default(),
            up_delay: 100,
            down_delay: 100,
            over_budget: 0,
            backoff: 1,
            last_up: false,
            step_hill: [1.0; 21],
            gpu_key: None,
            page: None,
            last_step: None,
        }
    }
}

impl Automatic {
    /// Creates an automatic quality ladder keyed to `gpu_name`, restoring the
    /// last settled level for that GPU if saved in `roblox_editor_settings`.
    pub fn for_gpu(gpu_name: &str) -> Self {
        let mut me = Self::default();
        if gpu_name.is_empty() {
            return me;
        }
        let max_level = max_auto_level();
        if let Some(saved) = roblox_editor_core::roblox_editor_settings::saved_value(AUTO_QUALITY_KEY) {
            let saved_gpu = saved.get("gpu").and_then(|v| v.as_str());
            let saved_level = saved.get("level").and_then(|v| v.as_u64()).and_then(|v| u8::try_from(v).ok());
            if saved_gpu == Some(gpu_name) {
                if let Some(level) = saved_level.filter(|l| (1..=MAX_LEVEL).contains(l)) {
                    me.level = level.clamp(1, max_level);
                }
            }
        }
        me.gpu_key = Some(gpu_name.to_owned());
        me
    }

    /// The website player's automatic quality. A phone or tablet (`touch`) starts
    /// light and climbs as far as it is quick: from the top, its first seconds
    /// would be its slowest, with the most memory taken while the game still loads.
    pub fn for_page(touch: bool) -> Self {
        Self { level: if touch { TOUCH_START_LEVEL } else { MAX_LEVEL }, page: Some(Page { age_ms: 0.0, late_ms: 0.0, calm_ms: 0.0, slowest: [0.0; 2], lasting: [f32::INFINITY, 0.0], memory_ms: PAGE_MEMORY_MS[0], climbed_ms: f32::INFINITY, failed: [0; 22], dearer: [1.0; 22], comparing: None, ratio: 1.0, pixels: PIXEL_SHARE }), ..Self::default() }
    }

    /// The screen's pixels to a point, which decide how large the lowest
    /// levels' picture is.
    pub fn set_page_ratio(&mut self, ratio: f32) {
        if let Some(page) = &mut self.page {
            page.ratio = ratio;
        }
    }

    /// The last change of level, once.
    pub fn take_step(&mut self) -> Option<Step> {
        self.last_step.take()
    }

    /// Several GPU completions can arrive together. The per-frame estimate
    /// then looks cheap even though the browser had to skip submissions.
    /// Require a fresh history before raising quality. Downshifts still use
    /// the measured drawing time, so a single skip can't lower the level.
    pub fn page_gpu_behind(&mut self) {
        if self.page.is_some() {
            self.up_delay = self.up_delay.max(HISTORY as u16 + 1);
        }
    }

    /// Do not size a new picture for a quiet scene that has just ended.
    fn drawing_before_climb(&self) -> f32 {
        let recent = self.longest_times.mean();
        self.page.as_ref().map_or(recent, |page| page.slowest[0].max(recent).max(self.longest_times.newest()))
    }

    /// Where one step leads, or None when there is none that way now.
    fn next_level(&self, up: bool) -> Option<u8> {
        let Some(page) = &self.page else {
            return if up { (self.level < max_auto_level()).then(|| self.level + 1) } else { (self.level > 1).then(|| self.level - 1) };
        };
        if !up {
            // (levels between two costly ones draw nearly the same)
            let below = COSTLY.iter().rev().find(|&&at| self.level >= at).map_or(self.level, |at| *at) - 1;
            // Straight to the highest level that should fit: a picture that is
            // ten times too slow is not looked at on every level in between.
            let now = self.times.newest() / page.share(self.level);
            return (1..=below).rev().find(|&level| level == 1 || now * page.share(level) <= TARGET_MS[usize::from(level - 1)]);
        }
        let next = self.level + 1;
        if next > MAX_LEVEL || page.late_ms > 0.0 || page.calm_ms < page.memory_ms {
            return None;
        }
        // A new load can start just before a climb. The completed intervals
        // still describe the old scene, especially on a dense screen where
        // the next level also switches to the full-size picture.
        let slowest = self.drawing_before_climb();
        let now = slowest / page.share(self.level);
        // Straight to the highest level that should fit, without one that did
        // not last twice.
        let costly = |level: u8| COSTLY.into_iter().filter(move |&at| self.level < at && level >= at);
        let highest = (next..=MAX_LEVEL).rev().find(|&level| {
            let above = costly(level).map(|at| page.dearer[usize::from(at)]).fold(1.0, f32::max) * slowest;
            costly(level).all(|at| page.failed[usize::from(at)] < 2)
                && above.max(now * page.share(level)) < TARGET_MS[usize::from(level - 1)] * 0.8
        });
        // (one level costs a little more, whatever the estimate says, unless its picture is larger)
        let picture = |level: u8| Profile(level).page_picture(page.ratio);
        highest.or_else(|| (!COSTLY.contains(&next) && picture(next) == picture(self.level)).then_some(next))
    }

    pub fn profile(&self) -> Profile {
        static FIXED: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
        let fixed = FIXED.get_or_init(|| {
            std::env::var("ROBLOX_EDITOR_AUTO_QUALITY_LEVEL")
                .ok()?
                .parse::<u8>()
                .ok()
                .filter(|level| (1..=MAX_LEVEL).contains(level))
        });
        Profile(fixed.unwrap_or(self.level))
    }

    /// Feed the interval between consecutive rendered frames in milliseconds.
    /// An edit viewport can sleep until input arrives, so idle gaps must not
    /// become render-pressure samples.
    pub fn observe(&mut self, ms: f32, drawing: Option<Span>) {
        if !ms.is_finite() || !(0.1..=500.0).contains(&ms) {
            self.times = History::default();
            self.averages = History::default();
            self.render_times = History::default();
            self.longest_times = History::default();
            self.over_budget = 0;
            return;
        }
        if let Some(page) = &mut self.page {
            page.age_ms += ms;
            page.climbed_ms += ms;
            if page.age_ms < PAGE_START_MS {
                return;
            }
        }
        self.times.push(ms);
        let drawing = drawing.unwrap_or(ms.into());
        self.render_times.push(drawing.least);
        self.longest_times.push(drawing.most);
        self.up_delay = self.up_delay.saturating_sub(1);
        self.down_delay = self.down_delay.saturating_sub(1);

        let average = self.times.mean();
        self.averages.push(average);
        let row = usize::from(self.level - 1);
        let render_average = self.render_times.mean();
        let render_bound = render_average > average * 0.625;
        if let Some(page) = &mut self.page {
            let longest = self.longest_times.mean();
            let [quickest, length] = page.lasting;
            page.lasting = [quickest.min(longest), length + ms];
            if page.lasting[1] >= PAGE_LASTING_MS {
                let [slowest, ago] = page.slowest;
                let [lasted, length] = std::mem::replace(&mut page.lasting, [f32::INFINITY, 0.0]);
                page.slowest = if ago > page.memory_ms {
                    [lasted, 0.0]
                } else if lasted >= slowest * 0.9 {
                    [lasted.max(slowest), 0.0]
                } else {
                    [slowest, ago + length]
                };
            }
            let late = average > TARGET_MS[row] + 2.0 && render_bound;
            page.late_ms = if late { page.late_ms + ms } else { 0.0 };
            if page.late_ms >= PAGE_LASTING_MS {
                page.calm_ms = 0.0;
            } else if !late {
                page.calm_ms += ms;
            }
            if let Some((from, to, above)) = page.comparing.filter(|_| self.times.count == HISTORY) {
                let dearer = (above / render_average.max(0.1)).clamp(1.0, DEARER_MAX);
                COSTLY.into_iter().filter(|at| from >= *at && to < *at).for_each(|at| page.dearer[usize::from(at)] = dearer);
                page.learn_pixels(from, to, render_average / above.max(0.1));
                page.comparing = None;
            }
        }
        let fast_drop_ms = if cfg!(any(target_os = "ios", target_os = "android")) { 38.0 } else { 60.0 };
        let lasting = self.page.as_ref().is_none_or(|page| page.late_ms >= PAGE_LASTING_MS);
        if lasting && self.level > 1 && average > fast_drop_ms && render_bound {
            self.over_budget = self.over_budget.saturating_add(1);
            if self.over_budget == 5 {
                self.step(false, true);
                return;
            }
        } else {
            self.over_budget = 0;
        }
        if self.times.count < HISTORY
            || (self.down_delay != 0 && self.up_delay != 0)
            || self.averages.variance() > 5.0
        {
            return;
        }
        let target_ms = if cfg!(any(target_os = "ios", target_os = "android")) {
            TARGET_MS[row].min(20.0)
        } else {
            TARGET_MS[row]
        };
        let next_target_ms = if cfg!(any(target_os = "ios", target_os = "android")) {
            TARGET_MS[(row + 1).min(MAX_LEVEL as usize - 1)].min(20.0)
        } else {
            TARGET_MS[(row + 1).min(MAX_LEVEL as usize - 1)]
        };
        if self.down_delay == 0
            && lasting
            && self.level > 1
            && average > target_ms + 2.0
            && render_bound
        {
            self.step(false, false);
        } else if self.up_delay == 0
            && self.next_level(true).is_some()
            && self.drawing_before_climb() < (next_target_ms * 0.8 - self.step_hill[row + 1]).max(if cfg!(any(target_os = "ios", target_os = "android")) { 14.5 } else { 17.5 })
        {
            self.step(true, false);
        }
    }

    fn step(&mut self, up: bool, fast: bool) {
        let previous = self.level;
        let Some(next) = self.next_level(up) else { return };
        self.last_step = Some(Step { from: previous, to: next, frame_ms: self.times.mean(), drawing_ms: self.render_times.mean() });
        if let Some(page) = &mut self.page {
            page.calm_ms = 0.0;
            page.late_ms = 0.0;
            page.lasting = [f32::INFINITY, 0.0];
            let failed = !up && page.climbed_ms < PAGE_TRIED_MS;
            if up {
                page.slowest[0] *= page.share(next) / page.share(previous);
                page.climbed_ms = 0.0;
            } else {
                page.slowest = [0.0; 2];
                page.memory_ms = PAGE_MEMORY_MS[usize::from(failed)];
                page.climbed_ms = f32::INFINITY;
            }
            for at in COSTLY.into_iter().filter(|at| previous >= *at && next < *at) {
                page.failed[usize::from(at)] = if failed { page.failed[usize::from(at)] + 1 } else { 0 };
            }
            if !up {
                page.comparing = Some((previous, next, self.render_times.mean()));
            }
        }
        if std::env::var_os("ROBLOX_EDITOR_QUALITY_TRACE").is_some() {
            eprintln!(
                "render quality {} -> {next} (frame {:.2} ms, render {:.2} ms, fast={fast})",
                self.level, self.times.mean(), self.render_times.mean(),
            );
        }
        self.level = next;
        self.times = History::default();
        self.averages = History::default();
        self.render_times = History::default();
        self.longest_times = History::default();
        self.over_budget = 0;
        self.down_delay = if cfg!(any(target_os = "ios", target_os = "android")) { 30 } else { 100 };
        self.up_delay = if up { 150 } else { 150 * self.backoff };
        if self.level > 1 {
            if up == self.last_up || self.backoff >= 10 {
                self.backoff = self.backoff.saturating_sub(1).max(1);
            } else {
                if !up {
                    let hill = &mut self.step_hill[usize::from(previous - 1)];
                    *hill = (*hill + if fast { 0.5 } else { 1.0 }).min(8.0);
                }
                self.backoff += 1;
            }
        }
        self.last_up = up;
        if self.level != previous {
            if let Some(gpu) = self.gpu_key.as_deref() {
                roblox_editor_core::roblox_editor_settings::set(
                    AUTO_QUALITY_KEY,
                    Some(serde_json::json!({ "gpu": gpu, "level": self.level })),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays `seconds` on a page whose GPU takes `gpu(level)` ms and whose
    /// scripts take `script` ms, and returns each level with its start.
    fn page(seconds: f32, script: f32, gpu: impl Fn(u8, f32) -> f32) -> Vec<(f32, u8)> {
        let mut automatic = Automatic::for_page(false);
        let mut levels = vec![(0.0, automatic.level)];
        let mut at = 0.0;
        while at < seconds * 1000.0 {
            let drawing = gpu(automatic.level, at / 1000.0);
            let ms = drawing.max(script).max(16.7);
            at += ms;
            automatic.observe(ms, Some(drawing.into()));
            if let Some(step) = automatic.take_step() {
                assert_eq!((step.from, step.to), (levels.last().unwrap().1, automatic.level));
                levels.push((at / 1000.0, automatic.level));
            }
        }
        levels
    }

    #[test]
    fn a_page_on_a_slow_chip_settles_and_stays() {
        // (ms at the highest level; every level below costs 5% less, the
        // samples and the occlusion a quarter each)
        for full in [26.0, 34.0, 45.0, 60.0, 90.0, 130.0] {
            let cost = |level: u8, _| {
                let steps = f32::from(21 - level);
                full * 0.95f32.powf(steps) * if level < 20 { 0.75 } else { 1.0 } * if level < 17 { 0.75 } else { 1.0 }
            };
            let levels = page(360.0, 4.0, cost);
            let (settled, level) = *levels.last().unwrap();
            assert!(settled < 60.0, "{full} ms: {levels:?}");
            assert!(cost(level, 0.0) <= TARGET_MS[usize::from(level) - 1] + 2.0 || level == 1, "{full} ms: {levels:?}");
        }
    }

    /// A minute in which everything takes far too long (a throttled phone, a
    /// place that loads): one step to a level that helps, and back up after it.
    #[test]
    fn a_page_drops_at_once_and_climbs_back() {
        for heavy in [15.0, 60.0] {
            let levels = page(900.0, 4.0, |_, at| if (60.0..60.0 + heavy).contains(&at) { 305.0 } else { 6.0 });
            assert_eq!(levels[1].1, 1, "{levels:?}");
            assert!(levels[1].0 < 75.0, "{levels:?}");
            let reached = |level: u8| levels.iter().skip(1).find(|l| l.1 >= level).map(|l| l.0 - 60.0 - heavy).unwrap();
            assert!(reached(16) < 30.0 && reached(21) < 90.0, "{levels:?}");
            assert_eq!(levels.last().unwrap().1, 21, "{levels:?}");
        }
    }

    /// A calm minute and a fight in turns: the level finds its place instead
    /// of following every fight.
    #[test]
    fn a_page_does_not_jump_between_calm_and_fight() {
        for full in [20.0, 30.0, 45.0, 70.0, 110.0] {
            for each in [15.0, 60.0] {
                let levels = page(900.0, 4.0, |level, at| {
                    let calm = if (at / each) as u32 % 2 == 0 { 0.35 } else { 1.0 };
                    let steps = f32::from(21 - level);
                    full * calm * 0.95f32.powf(steps) * if level < 20 { 0.75 } else { 1.0 } * if level < 17 { 0.75 } else { 1.0 }
                });
                let late = levels.iter().filter(|l| l.0 > 300.0).count();
                assert_eq!(late, 0, "{full} ms, {each} s: {levels:?}");
            }
        }
    }

    /// Heavy minutes far apart are no failed climbs: after each of them the
    /// page is back as soon as after the first.
    #[test]
    fn a_page_comes_back_from_every_heavy_minute() {
        let levels = page(3600.0, 4.0, |_, at| if at % 600.0 > 540.0 { 305.0 } else { 6.0 });
        for end in [600.0, 1200.0, 1800.0, 2400.0, 3000.0] {
            let back = levels.iter().find(|l| l.0 > end && l.1 == 21).unwrap().0 - end;
            assert!(back < 90.0, "{back} s after {end} s: {levels:?}");
        }
    }

    /// An hour in which calm and fight take turns: the page finds one level, or
    /// follows fights that are minutes apart.
    #[test]
    fn a_page_changes_seldom_whatever_the_rhythm() {
        for full in [24.0, 30.0, 45.0, 70.0, 110.0] {
            for calm in [20.0, 45.0, 90.0, 150.0, 240.0] {
                for fight in [10.0, 30.0, 90.0] {
                    let levels = page(3600.0, 4.0, |level, at| {
                        let part = if at % (calm + fight) < calm { 0.35 } else { 1.0 };
                        full * part * drawing_share(level)
                    });
                    let changes = levels.len() - 1;
                    assert!(changes <= if calm > 180.0 { 45 } else { 6 }, "{full} ms, {calm} s calm, {fight} s fight: {changes} {levels:?}");
                }
            }
        }
    }

    /// A phone starts light: a quick one climbs to the top, a slow one never
    /// draws a level that it cannot keep up with.
    #[test]
    fn a_phone_starts_light_and_climbs_as_far_as_it_is_quick() {
        let run = |full: f32| {
            let mut automatic = Automatic::for_page(true);
            automatic.set_page_ratio(3.0);
            assert_eq!(automatic.level, TOUCH_START_LEVEL);
            let (mut at, mut worst) = (0.0, 0.0f32);
            while at < 300_000.0 {
                let level = Profile(automatic.level);
                let picture = level.page_picture(3.0);
                let drawing = full * drawing_share(automatic.level) * (0.3 + 0.7 * picture * picture);
                worst = worst.max(drawing);
                let ms = drawing.max(16.7);
                at += ms;
                automatic.observe(ms, Some(drawing.into()));
            }
            (automatic.level, worst)
        };
        assert_eq!(run(6.0).0, MAX_LEVEL);
        for full in [60.0, 150.0, 400.0] {
            let (level, worst) = run(full);
            assert!(level < MAX_LEVEL && worst < 50.0, "{full} ms: level {level}, slowest picture {worst} ms");
        }
    }

    #[test]
    fn a_page_does_not_climb_into_a_slowdown() {
        // A few seconds of slow pictures begin just before the first climb.
        // The last complete measurement still describes the easy scene.
        for (quick_frames, drawing) in [(900, 30.0), (900, 42.0), (941, 42.0)] {
            let mut automatic = Automatic::for_page(true);
            automatic.set_page_ratio(2.0);
            // With 941 quiet frames only four slow ones are in the sample
            // when the first increase becomes eligible.
            for _ in 0..quick_frames {
                automatic.observe(20.0, Some(4.0.into()));
            }
            assert_eq!(automatic.level, TOUCH_START_LEVEL);
            for _ in 0..55 {
                automatic.observe(drawing, Some(drawing.into()));
                assert_eq!(automatic.level, TOUCH_START_LEVEL, "{drawing} ms");
            }
            // A brief interruption need not cost another full waiting period.
            for _ in 0..120 {
                automatic.observe(20.0, Some(4.0.into()));
            }
            assert!(automatic.level > TOUCH_START_LEVEL);
        }
    }

    #[test]
    fn a_page_waits_for_the_queue_to_recover_before_it_climbs() {
        let mut automatic = Automatic::for_page(true);
        for i in 0..1_100 {
            if i >= 640 && i % (HISTORY / 2) == 0 {
                automatic.page_gpu_behind();
            }
            // Individual completions reported together can look fast.
            automatic.observe(25.0, Some(8.0.into()));
        }
        assert_eq!(automatic.level, TOUCH_START_LEVEL);
        automatic.page_gpu_behind();
        for _ in 0..HISTORY {
            automatic.observe(16.7, Some(5.0.into()));
        }
        assert_eq!(automatic.level, TOUCH_START_LEVEL);
        for _ in 0..HISTORY {
            automatic.observe(16.7, Some(5.0.into()));
        }
        assert!(automatic.level > TOUCH_START_LEVEL);
    }

    #[test]
    fn a_page_forgets_a_hiccup() {
        // Loading at first, then half a second to a second and a half of late
        // pictures (a file, another tab) every twenty seconds.
        let hiccup = |_: u8, at: f32| if at < 3.0 || (at > 10.0 && at % 20.0 < 0.5 + at % 1.0) { 90.0 } else { 6.0 };
        assert_eq!(page(300.0, 0.0, hiccup), [(0.0, 21)]);
        // Nor does one hold down a level that a slow time cost: quick again
        // from the first minute on, it is back up as if nothing had been.
        let slow = |at: f32| at < 60.0;
        let back = |hiccups: bool| page(700.0, 0.0, move |_, at| if slow(at) { 45.0 } else if hiccups && at % 30.0 < 1.0 { 90.0 } else { 6.0 });
        let (plain, with) = (back(false), back(true));
        assert_eq!(with.last().unwrap().1, 21, "{with:?}");
        assert!(with.last().unwrap().0 < plain.last().unwrap().0 + 10.0, "{plain:?} {with:?}");
    }

    #[test]
    fn a_page_keeps_its_level_through_slow_scripts() {
        assert_eq!(page(120.0, 90.0, |_, _| 9.0), [(0.0, 21)]);
    }

    #[test]
    fn a_page_comes_back_soon_from_a_slow_start() {
        let levels = page(900.0, 4.0, |_, at| if at < 12.0 { 40.0 } else { 6.0 });
        let lowest = levels.iter().map(|l| l.1).min().unwrap();
        assert!((10..=19).contains(&lowest), "{levels:?}");
        assert_eq!(levels.last().unwrap().1, 21, "{levels:?}");
        let back = levels.last().unwrap().0 - 12.0;
        assert!((15.0..60.0).contains(&back), "{levels:?}");
    }

    #[test]
    fn a_page_that_is_slow_again_up_there_stops_trying() {
        // (heavy scenes come and go: each time the level above looks good at first)
        let levels = page(3600.0, 4.0, |level, at| if level > 16 && at > 8.0 { 40.0 } else { 6.0 });
        assert!(levels.iter().filter(|l| l.1 > 16).count() <= 4, "{levels:?}");
        assert_eq!(levels.last().unwrap().1, 16, "{levels:?}");
    }

    #[test]
    fn the_lowest_levels_draw_half_a_dense_screen_and_keep_text_readable() {
        for (ratio, share, least) in [(3.0, 0.5, 0.5), (2.0, 0.75, 0.5), (1.5, 1.0, 1.0 / 1.5), (1.0, 1.0, 1.0), (0.8, 1.0, 1.0)] {
            assert_eq!(Profile::at(3).page_picture(ratio), share);
            assert_eq!(Profile::at(2).page_picture(ratio), share);
            assert_eq!(Profile::at(1).page_picture(ratio), least);
            assert_eq!(Profile::at(4).page_picture(ratio), 1.0);
        }
    }

    /// A dense screen on a chip that has room at half the size, but not at the
    /// whole: the picture does not change its size again and again.
    #[test]
    fn a_page_on_a_dense_screen_does_not_change_its_size_in_turns() {
        for (full, ratio) in [60.0, 100.0, 160.0, 300.0].into_iter().flat_map(|full| [(full, 2.0), (full, 3.0)]) {
            for pixels in [0.5, 0.7, 0.9] {
                let mut automatic = Automatic::for_page(false);
                automatic.set_page_ratio(ratio);
                let (mut at, mut sizes) = (0.0, 0);
                while at < 1_800_000.0 {
                    let level = automatic.level;
                    let steps = COSTLY.iter().filter(|&&costly| level < costly).fold(0.95f32.powi(i32::from(21 - level)), |share, _| share * 0.75);
                    let drawing = full * steps * (1.0 - pixels + pixels * Profile(level).page_picture(ratio).powi(2));
                    let ms = drawing.max(16.7);
                    at += ms;
                    automatic.observe(ms, Some(drawing.into()));
                    if let Some(step) = automatic.take_step() {
                        sizes += usize::from(Profile(step.from).page_picture(ratio) != Profile(step.to).page_picture(ratio));
                    }
                }
                assert!(sizes <= 3, "{full} ms, {ratio}, {pixels}: {sizes} changes of size in half an hour");
            }
        }
    }

    /// What a heavy minute seemed to say about the pixels does not hold a quick
    /// device with a dense screen down afterwards.
    #[test]
    fn a_page_on_a_dense_screen_gets_its_whole_picture_back() {
        let mut automatic = Automatic::for_page(false);
        automatic.set_page_ratio(3.0);
        let (mut at, mut lowest) = (0.0, MAX_LEVEL);
        while at < 900_000.0 {
            let drawing: f32 = if (60_000.0..120_000.0).contains(&at) { 305.0 } else { 6.0 };
            let ms = drawing.max(16.7);
            at += ms;
            automatic.observe(ms, Some(drawing.into()));
            lowest = lowest.min(automatic.level);
        }
        assert_eq!((lowest, automatic.level), (1, MAX_LEVEL));
    }

    #[test]
    fn fast_backoff_and_slow_recovery() {
        let mut automatic = Automatic::default();
        for _ in 0..5 {
            automatic.observe(80.0, None);
        }
        assert_eq!(automatic.level, START_LEVEL - 1);
        for _ in 0..149 {
            automatic.observe(16.0, None);
        }
        assert_eq!(automatic.level, START_LEVEL - 1);
        automatic.observe(16.0, None);
        assert_eq!(automatic.level, START_LEVEL);
    }

    #[test]
    fn non_render_work_does_not_trigger_a_normal_downshift() {
        let mut automatic = Automatic::default();
        for _ in 0..100 {
            automatic.observe(50.0, Some(12.0.into()));
        }
        assert_ne!(automatic.level, START_LEVEL - 1);
    }

    #[test]
    fn sustained_non_render_work_does_not_trigger_fast_backoff() {
        let mut automatic = Automatic::default();
        for _ in 0..32 {
            automatic.observe(90.0, Some(14.0.into()));
        }
        assert_eq!(automatic.level, START_LEVEL);
    }

    #[test]
    fn a_long_idle_gap_does_not_lower_quality() {
        let mut automatic = Automatic::default();
        for _ in 0..200 {
            automatic.observe(1000.0, None);
        }
        assert_eq!(automatic.level, START_LEVEL);
    }

    #[test]
    fn highest_profile_enables_the_full_preview_pipeline() {
        let q = Profile::highest();
        assert_eq!((q.level(), q.samples(), q.detail()), (21, 4, 2.0));
        assert_eq!(q.shadow_tile_divisor(), 1);
        assert!(q.ssao() && q.clouds() && q.bloom() && q.depth_of_field() && q.sun_rays());
    }

    #[test]
    fn lower_levels_reduce_draw_distance_and_optional_passes() {
        assert_eq!(Profile(1).distance(), 500.0);
        assert!(!Profile(1).ssao());
        assert!(!Profile(1).clouds());
        assert_eq!(Profile::clouds_min_level(false), 11);
        assert_eq!(Profile::clouds_min_level(true), 7);
        assert!(Profile::clouds_min_level(true) <= 10, "mobile auto quality cap must allow clouds");
        assert_eq!(Profile(21).distance(), 100000.0);
        assert!(Profile(21).ssao());
        assert_eq!(
            Profile(21).particle_budget(),
            roblox_editor_core::mech::FX_PARTICLES_MAX
        );
    }

    #[test]
    fn small_part_cull_cutoff_matches_studio_endpoints() {
        // At 1080p, diameter cutoff interpolates linearly from 8.0 px (L0) to
        // 1.0 px (L21), with radius = half diameter.
        assert!((Profile::at(21).lod_radius_pixels(1080) - 0.5).abs() < 1e-5);
        assert!((Profile::at(8).lod_radius_pixels(1080) - (0.5 * (8.0 - 7.0 * 8.0 / 21.0))).abs() < 1e-5);
        assert!((Profile::at(1).lod_radius_pixels(1080) - (0.5 * (8.0 - 7.0 / 21.0))).abs() < 1e-5);
    }

    #[test]
    fn post_fx_tier_and_cutoffs_match_studio() {
        assert_eq!(Profile::at(1).post_fx_tier(), 0);
        assert_eq!(Profile::at(7).post_fx_tier(), 0);
        assert_eq!(Profile::at(8).post_fx_tier(), 1);
        assert_eq!(Profile::at(11).post_fx_tier(), 1);
        assert_eq!(Profile::at(12).post_fx_tier(), 2);
        assert_eq!(Profile::at(15).post_fx_tier(), 2);
        assert_eq!(Profile::at(16).post_fx_tier(), 3);
        assert_eq!(Profile::at(21).post_fx_tier(), 3);
        assert!(!Profile::at(5).bloom());
        assert!(Profile::at(6).bloom());
        assert!(!Profile::at(15).depth_of_field());
        assert!(Profile::at(16).depth_of_field());
        assert!(!Profile::at(15).sun_rays());
        assert!(Profile::at(16).sun_rays());
    }

    #[test]
    fn particle_overdraw_budget_scales_monotonically_with_quality() {
        let mut prev = Profile::at(1).particle_overdraw_budget();
        assert_eq!(prev, 4.0);
        assert_eq!(Profile::at(3).particle_overdraw_budget(), prev);
        for lvl in 2..=21 {
            let cur = Profile::at(lvl).particle_overdraw_budget();
            assert!(cur >= prev, "L{lvl} overdraw budget {cur} < L{} {prev}", lvl - 1);
            prev = cur;
        }
        assert!(prev <= 160.0, "L21 overdraw budget should stay bounded: {prev}");
        assert!(default_particle_overdraw_budget() >= Profile::at(1).particle_overdraw_budget());
    }

    #[test]
    fn automatic_persists_and_restores_learned_level_per_gpu() {
        roblox_editor_core::roblox_editor_settings::set(AUTO_QUALITY_KEY, None);
        let mut first = Automatic::for_gpu("TestGPU-Alpha");
        assert_eq!(first.level, START_LEVEL);
        // Trigger a fast downshift so the ladder learns START_LEVEL - 1.
        for _ in 0..5 {
            first.observe(80.0, None);
        }
        assert_eq!(first.level, START_LEVEL - 1);

        // Next session on the same GPU starts at the learned level.
        let restored = Automatic::for_gpu("TestGPU-Alpha");
        assert_eq!(restored.level, START_LEVEL - 1);

        // A different GPU ignores the saved level and starts at the default.
        let other = Automatic::for_gpu("TestGPU-Beta");
        assert_eq!(other.level, START_LEVEL);

        // Clean up global in-memory setting.
        roblox_editor_core::roblox_editor_settings::set(AUTO_QUALITY_KEY, None);
    }
}
