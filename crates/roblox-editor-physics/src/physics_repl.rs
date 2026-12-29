//! The receiver's side of a body that another peer steps: what came over the
//! network is shown a little later than it arrived, evenly, on the way
//! between two samples.
use super::*;

/// One replicated state of an assembly: the sender's stamp (its clock, s), pose, v, ω.
#[derive(Clone, Copy)]
pub struct Sample {
    t: f64,
    pose: rp::Pose,
    v: Vec3,
    w: Vec3,
}

impl Sample {
    /// The root part at `t` on the sender's clock, with the velocity there.
    pub fn new(t: f64, at: &Xform, v: Vec3, w: Vec3) -> Self {
        Self { t, pose: pose(at), v, w }
    }
}

/// The receiver's per-primitive interpolation state (prim, ctor Studio), with
/// the sender and the wire in front of it. Read (Windows 0.744), CHAR-NOTES round CHAR-5:
/// * a packet's sample goes in Studio (clock offset, `offset`) and
///   Studio (`interval`, the ring of ≤ 10 samples, the trim);
/// * once a frame the interpolator Studio
///   takes the target time Studio, the sample index Studio and the
///   pose Studio (Hermite Studio, velocity Studio) and writes
///   it with Primitive::setPV Studio.
/// **Fitted** (the network, not in the binary): the sender's period and the wire's transit
/// (`repl_net`), to Lab B's server copy (`probes/studio/runs-T11B/r1`).
pub struct Repl {
    wire: std::collections::VecDeque<(f64, Sample)>,
    pub(super) buf: std::collections::VecDeque<Sample>,
    /// The record before the first sample (buffer: the copy's PV when the first
    /// sample came, at that frame's target time; Studio tail, count == 1).
    first: Option<Sample>,
    /// I: mean stamp gap (f32, 0.1 at construction).
    pub(super) interval: f32,
    /// I: mean (arrival − stamp), 0 until the first packet.
    pub(super) offset: f64,
    /// buffer /: the last frame's time and target time.
    prev_now: f64,
    pub(super) prev_target: f64,
    /// The pose / v / ω written last (buffer.., held while the target does not move).
    out: Option<(rp::Pose, Vec3, Vec3)>,
    frames: u64,
    /// (index, alpha, gap) of the last interpolation (ROBLOX_EDITOR_REPL_DEBUG).
    pub(super) dbg: (usize, f32, f32),
}

impl Default for Repl {
    fn default() -> Self {
        Repl {
            wire: Default::default(),
            buf: Default::default(),
            first: None,
            interval: 0.1, // Studio: param_1[4] = 0x3dcccccd
            offset: 0.0,
            prev_now: 0.0,
            prev_target: 0.0,
            out: None,
            frames: 0,
            dbg: (0, 0.0, 0.0),
        }
    }
}

/// `ROBLOX_EDITOR_REPL`: `interp` (default: `Repl`), anything else: CHAR-4's fixed delay
/// (`ROBLOX_EDITOR_REPL_DELAY`, default 0 = the owner's frame-start state every frame).
pub(super) fn repl_mode() -> &'static str {
    static M: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    M.get_or_init(|| std::env::var("ROBLOX_EDITOR_REPL").unwrap_or_else(|_| "interp".into()))
}

/// The network in front of the interpolator: (send period, transit) in seconds, for the
/// server's copy of a client-owned body (`to_server`) or the client's copy of a
/// server-owned one. **Fitted** (the binary does not fix the network) to the T11 rows of
/// the full contact place (CHAR-NOTES round CHAR-5 §1): a sample every frame, no transit
/// either way, passes all six; any transit (0.0167 s one way or the other, 0.05, 0.21) fails
/// T11_push's root speed. Lab B's server copy trails its owner by 0.38 → 0.30 s, which the
/// read structure reproduces only with a 0.21 s transit (`0.0333,0.2083,0`, 1 of 6 rows):
/// the two recordings are not reconciled. `ROBLOX_EDITOR_REPL_NET=period,to_server,to_client`.
fn repl_net(to_server: bool) -> (f64, f64) {
    static N: std::sync::OnceLock<(f64, f64, f64)> = std::sync::OnceLock::new();
    let n = *N.get_or_init(|| {
        std::env::var("ROBLOX_EDITOR_REPL_NET")
            .ok()
            .and_then(|v| {
                let mut it = v.split(',').map(|x| x.trim().parse::<f64>().ok());
                Some((it.next()??, it.next()??, it.next()??))
            })
            .unwrap_or((1.0 / 60.0, 0.0, 0.0))
    });
    (n.0, if to_server { n.1 } else { n.2 })
}

impl Repl {
    // Live constants (Windows 0.744; StudioAppSettings of in a hidden Studio for the D-flags).
    /// DFIntTargetTimeDelayFacctorTenths (default 10 at Studio, live 20) / 10.0.
    const K: f32 = 2.0;
    /// DFIntInterpolationAwareTargetTimeLerpHundredth 13 / 100.0.
    const LERP: f32 = 0.13;
    /// DFIntMaxAverageFrameDelayExceedFactor 3.
    const EXCEED: f32 = 3.0;
    /// DFIntInterpolationMaxDelayMSec 500 / 1000.0.
    const MAX_GAP: f32 = 0.5;
    /// The ring's capacity (Studio = 10) and NumFramesToKeepAfterInterpolation (1).
    const CAP: usize = 10;
    const KEEP: usize = 1;

    /// Studio (InterpolationAwareTargetTime on): the time the copy is shown at.
    fn target(&self, now: f64) -> f64 {
        let iv = self.interval as f64;
        let lag = if iv >= 1e-6 { (Self::K * self.interval) as f64 } else { 0.0 };
        let raw = now - self.offset - lag;
        if self.prev_target != 0.0 && self.prev_now != 0.0 {
            let a = Self::LERP as f64;
            let t = (((now - self.prev_now) as f32) as f64 + self.prev_target) * (1.0 - a) + a * raw;
            if let Some(n) = self.buf.back() {
                if t > n.t {
                    return n.t;
                }
            }
            if self.prev_target <= t {
                return t;
            }
            return self.prev_target;
        }
        raw
    }

    /// Studio: the first sample whose stamp is not before `t` (len when none).
    fn index(&self, t: f64) -> usize {
        self.buf.iter().position(|s| !(s.t < t)).unwrap_or(self.buf.len())
    }

    /// One frame: send the owner's state, take what arrived, write the copy's state.
    /// `owner` is the owner's frame-start state, `shown` the copy's current one.
    pub(super) fn frame(&mut self, now: f64, to_server: bool, owner: (rp::Pose, Vec3, Vec3), shown: (rp::Pose, Vec3, Vec3)) -> Option<(rp::Pose, Vec3, Vec3)> {
        self.frame_net(now, repl_net(to_server), owner, shown)
    }

    /// `frame` with the network given: (send period, transit) in seconds.
    pub(super) fn frame_net(&mut self, now: f64, net: (f64, f64), owner: (rp::Pose, Vec3, Vec3), shown: (rp::Pose, Vec3, Vec3)) -> Option<(rp::Pose, Vec3, Vec3)> {
        let (period, transit) = net;
        let every = ((period * 60.0).round() as u64).max(1);
        if self.frames % every == 0 {
            self.wire.push_back((now + transit, Sample { t: now, pose: owner.0, v: owner.1, w: owner.2 }));
        }
        self.frames += 1;
        while self.wire.front().is_some_and(|(at, _)| *at <= now + 1e-9) {
            let (_, s) = self.wire.pop_front().unwrap();
            self.receive(now, s, shown);
        }
        self.show(now)
    }

    /// A sample arrived. `shown` is where the copy is now: the first sample is
    /// reached from there.
    pub fn receive(&mut self, now: f64, s: Sample, shown: (rp::Pose, Vec3, Vec3)) {
        // Studio: offset = first (arrival − stamp), then += 0.1·(new − offset).
        let o = now - s.t;
        self.offset = if self.offset != 0.0 { (o - self.offset) * 0.1 + self.offset } else { o };
        // Studio: a sample later than the newest feeds the mean gap.
        if let Some(n) = self.buf.back() {
            let gap = s.t - n.t;
            if gap < 0.0 {
                return;
            }
            if gap <= 1e-6 {
                *self.buf.back_mut().unwrap() = Sample { t: n.t, ..s };
                return;
            }
            self.interval = (gap as f32).min(Self::MAX_GAP) * 0.1 + self.interval * 0.9;
        }
        if self.buf.len() == Self::CAP {
            self.buf.pop_front();
        }
        // Samples more than KEEP before the last target time go.
        let mut i = self.index(self.prev_target);
        while i > Self::KEEP && !self.buf.is_empty() {
            self.buf.pop_front();
            i -= 1;
        }
        self.buf.push_back(s);
        if self.buf.len() == 1 {
            self.prev_target = self.target(now);
            self.first = Some(Sample { t: self.prev_target, pose: shown.0, v: shown.1, w: shown.2 });
        }
    }

    /// `receive` for a copy in a document, at `shown`.
    pub fn receive_at(&mut self, now: f64, s: Sample, shown: &Xform) {
        // (The way to the first sample is made at rest: with its velocity the
        // curve over that long a gap would swing back first.)
        let s = if self.buf.is_empty() { Sample { v: Vec3::ZERO, w: Vec3::ZERO, ..s } } else { s };
        self.receive(now, s, (pose(shown), Vec3::ZERO, Vec3::ZERO));
    }

    /// `show` for a copy in a document.
    pub fn shown(&mut self, now: f64) -> Option<Xform> {
        self.show(now).map(|(p, _, _)| xform(&p))
    }

    /// The sender says that the body did not move from the newest sample until
    /// `t`: nothing was sent meanwhile, and the way to the next sample starts
    /// there and not when the body came to rest.
    pub fn rest(&mut self, now: f64, t: f64) {
        let Some(n) = self.buf.back().copied().filter(|n| n.t < t) else { return };
        if self.buf.len() == Self::CAP {
            self.buf.pop_front();
        }
        self.buf.push_back(Sample { t, pose: n.pose, v: Vec3::ZERO, w: Vec3::ZERO });
        if self.prev_target >= n.t {
            // (The copy got there and waited: its clock goes on as if the
            // same place had kept arriving.)
            let raw = now - self.offset - f64::from(Self::K * self.interval);
            // Settled copies can skip show(). Advance both clocks together
            // so target() does not add the time at rest a second time.
            self.prev_now = now;
            self.prev_target = raw.clamp(n.t, t);
            self.out = None;
        }
    }

    /// Forgets the way so far (the body was put elsewhere); what was learnt of
    /// the sender and the line stays.
    pub fn clear(&mut self) {
        *self = Repl { interval: self.interval, ..Default::default() };
    }

    /// Whether a sample stamped `t`, arriving now, comes from the clock the
    /// ones before it came from.
    pub fn same_clock(&self, now: f64, t: f64) -> bool {
        self.buf.is_empty() || (now - t - self.offset).abs() < 1.0
    }

    /// The newest sample's stamp.
    pub fn newest(&self) -> Option<f64> {
        self.buf.back().map(|s| s.t)
    }

    /// How many samples it holds (at most `CAP`).
    pub fn held(&self) -> usize {
        self.buf.len()
    }

    /// Whether the copy is where the newest sample has it.
    pub fn settled(&self) -> bool {
        self.buf.back().is_none_or(|n| self.prev_target >= n.t)
    }

    /// Where the copy is this frame. None: nothing arrived yet.
    pub fn show(&mut self, now: f64) -> Option<(rp::Pose, Vec3, Vec3)> {
        if self.buf.is_empty() {
            return None;
        }
        let t = self.target(now);
        let newest = *self.buf.back().unwrap();
        // Studio: past the newest sample the newest is held; a target that did not
        // move keeps the last output (InterpolationAwareTargetTime).
        let res = if t >= newest.t {
            (newest.pose, newest.v, newest.w)
        } else if t == self.prev_target && self.out.is_some() {
            self.out.unwrap()
        } else {
            let i = self.index(t);
            let mut p = if i == 0 { self.first.unwrap_or(newest) } else { self.buf[i - 1] };
            let mut n = self.buf[i];
            let mut g = (n.t - p.t) as f32;
            // Studio: a gap over 3 mean gaps restarts from one frame back, at rest.
            if self.interval * Self::EXCEED < g {
                p.t = t - 0.0166;
                p.v = Vec3::ZERO;
                p.w = Vec3::ZERO;
                n.v = Vec3::ZERO;
                n.w = Vec3::ZERO;
                g = (n.t - p.t) as f32;
                if i == 0 {
                    self.first = Some(p);
                } else {
                    self.buf[i - 1] = p;
                }
                self.buf[i] = n;
            }
            let a = if g > 1e-6 { ((t - p.t) / g as f64) as f32 } else { 1.0 };
            self.dbg = (i, a, g);
            let (a2, a3) = (a * a, a * a * a);
            let h00 = 2.0 * a3 - 3.0 * a2 + 1.0;
            let h01 = 3.0 * a2 - 2.0 * a3;
            let h10 = a3 - 2.0 * a2 + a;
            let h11 = a3 - a2;
            // Studio: cubic Hermite of the positions with the sample velocities as
            // tangents (× the gap); the rotation here is a slerp by h01 (Studio's own
            // rotation blend through the angular velocities is not ported: the copies T11
            // compares do not turn).
            let pt = gv(p.pose.translation);
            let nt = gv(n.pose.translation);
            let pos = pt * h00 + nt * h01 + (p.v * h10 + n.v * h11) * g;
            let mut pose = n.pose;
            pose.translation = rv(pos);
            pose.rotation = p.pose.rotation.slerp(n.pose.rotation, h01);
            // Studio: v = v_n·s + v_p·(1 − s), s = 3a² − 2a³ (the samples' own
            // velocities, not a pose difference).
            let v = n.v * h01 + p.v * h00;
            let w = n.w * h01 + p.w * h00;
            // Studio: samples before i − 1 go.
            for _ in 0..i.saturating_sub(1) {
                self.buf.pop_front();
            }
            (pose, v, w)
        };
        self.prev_now = now;
        self.prev_target = t;
        self.out = Some(res);
        Some(res)
    }
}

#[test]
fn sleeping_and_continuously_shown_copies_resume_together() {
    let still = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
    let moving = Xform { pos: Vec3::X * 0.8, ..still };
    for fps in [10, 30, 60, 120] {
        let dt = 1.0 / f64::from(fps);
        let mut now = 2.0;
        let mut visible = Repl::default();
        let mut idle = Repl::default();
        for copy in [&mut visible, &mut idle] {
            copy.receive_at(now, Sample::new(now, &still, Vec3::ZERO, Vec3::ZERO), &still);
        }
        // The guest stops asking for pictures of settled assemblies.
        for _ in 0..fps {
            now += dt;
            visible.shown(now).unwrap();
            if !idle.settled() {
                idle.shown(now).unwrap();
            }
        }
        assert!(idle.settled());
        for copy in [&mut visible, &mut idle] {
            copy.rest(now, now - 0.05);
            copy.receive_at(now, Sample::new(now, &moving, Vec3::X * 16.0, Vec3::ZERO), &still);
        }
        for _ in 0..fps {
            now += dt;
            assert_eq!(idle.shown(now), visible.shown(now), "{fps} Hz");
        }
        assert_eq!(idle.shown(now), Some(moving));
    }
}
