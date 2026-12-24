//! The legacy solver (`ROBLOX_EDITOR_SOLVER=studio`): what Studio 0.747 runs while
//! `workspace.NextGenerationPhysicsSolver` = Default. Every island goes to
//! "Solve Batch" Studio (0.744 addresses): rows from connector vtbl[10]
//! (contacts Studio: rows.rs `contact_rows_dual`; joints: JOINT, slot 10),
//! two lanes per row solved side by side in f64 (velocity v, position p),
//! projected Gauss–Seidel over the PGS rows and one sparse-LDL correction of the
//! bilateral rows. Spec: solver/DUAL.md (cited §n below), the contact rows
//! solver/DUALROWS.md.
//!
//! Layout as Studio's working set X (DUAL §0.2): bodies by island-local index
//! (sim bodies first, then non-sim), the body record (§0.4), the inverse-mass
//! record with both lanes (§0.5), u = the solve's correction (§0.6, interleaved
//! lanes). Not Studio's: what a sweep reads of a row lies in one record (`PgsRow`,
//! `BilateralRow`) instead of one array per field, and a connector's bodies stay in
//! registers while its rows act on them (lanes.rs `Held`).
//! One `DualBatch` per solver, cleared per island, never dropped: no allocation
//! per tick once warm.

use glam::{Mat3, Vec3, Vec4};

use super::body::NONE;
use super::lanes::{Held, Pair, Side};
use super::linsys::LdlRow;
use super::rows::DualRow;

/// Position-lane mass exponent (DUAL §0.5, cfg).
pub(super) const POSITION_MASS_EXPONENT: f32 = 0.3;

/// The per-batch config (cfg = batch; ctor Studio, rescaled for the
/// batch's level by Studio). Fields used by the legacy path, with source.
#[derive(Debug, Clone, Copy)]
pub struct LevelCfg {
    /// Level L and dt = (f32)L · h (DUAL §0.1 T / Studio; DUALROWS §1.3).
    pub level: u8,
    pub dt: f32,
    /// cfg+0 = 20 + round(L−1)·min(SimAdaptiveExtraIterations (live 6), 20)
    /// (DUAL §3.6, Studio; base = .data int Studio = 20).
    pub sweeps: u32,
    /// cfg+4 = cfg+0 − 2.
    pub sweeps_pre: u32,
    /// cfg restitution threshold 1.0 stud/s (DUALROWS §1.3).
    pub rest_threshold: f32,
    /// cfg slop max 0.05, slop min 1e-4, spin scale 0.05.
    pub slop_max: f32,
    pub slop_min: f32,
    pub slop_spin: f32,
    /// cfg = 1 − powf(0.3, 240·dt) (Studio; .rdata Studio).
    pub depen: f32,
    /// cfg slip range top 20, slide/stick switch 1.0.
    pub slip_top: f32,
    pub slip_switch: f32,
    /// cfg static, kinetic friction scale (1.0, 1.0).
    pub mu_static: f32,
    pub mu_kinetic: f32,
    /// cfg c_v = 0.999 (0x3f7fbe77), cfg c_p = 0.95 (0x3f733333): the
    /// contact block's compliance (DebugSimAdaptiveIncreaseCollisionStiffness live false).
    pub c_v: f32,
    pub c_p: f32,
    /// cfg p-lane angular factor 0.05 (DUAL §0.5).
    pub ang_factor: f32,
    /// cfg warm start (ctor 1), cfg store λ (ctor 1).
    pub warm: bool,
    pub store: bool,
    /// cfg angular damping rate −logf(0.95).
    pub ang_damp: f32,
    /// cfg SOR on, cfg SOR on for the p lane (ctor 1 / 1; DUAL §2.2 step 3).
    pub sor: bool,
    pub sor_p: bool,
    /// cfg / compliance 1e-5 / 1e-3 (DUAL §3.2).
    pub comp_v: f32,
    pub comp_p: f32,
    /// cfg = Workspace.Gravity (STEP §0.2 [STEP2]; DUALROWS §2 step 9 reads it
    /// in the sticking slop — STEP Open 10 / DUALROWS Open 1).
    pub gravity: f32,
}

impl LevelCfg {
    pub fn new(level: u8, h: f32, gravity: f32) -> Self {
        let dt = level as f32 * h;
        // Studio: x = dt × 240 (.rdata Studio), cfg = 1 − powf(0.3, x).
        let x = dt * 240.0;
        let extra = 6u32.min(20); // FInt SimAdaptiveExtraIterations, live 6 (DUAL §7)
        let sweeps = 20 + ((x - 1.0).round().max(0.0) as u32) * extra;
        LevelCfg {
            level,
            dt,
            sweeps,
            sweeps_pre: sweeps - 2,
            rest_threshold: 1.0,
            slop_max: 0.05,
            slop_min: 1e-4,
            slop_spin: 0.05,
            depen: 1.0 - 0.3f32.powf(x),
            slip_top: 20.0,
            slip_switch: 1.0,
            mu_static: 1.0,
            mu_kinetic: 1.0,
            c_v: f32::from_bits(0x3f7fbe77),
            c_p: f32::from_bits(0x3f733333),
            ang_factor: 0.05,
            warm: true,
            store: true,
            ang_damp: -(0.95f32.ln()),
            sor: true,
            sor_p: true,
            comp_v: 1e-5,
            comp_p: 1e-3,
            gravity,
        }
    }
}

/// The body record (0x78 bytes, DUAL §0.4 / STEP §4.1a step 7): ṽ (the free
/// velocity the solve corrects), the start pose, the step-start velocity.
#[derive(Debug, Clone, Copy, Default)]
pub struct BodyRec {
    /// vf, ωf.
    pub vf: Vec3,
    pub wf: Vec3,
    /// R, x (world centre of mass).
    pub r: Mat3,
    pub x: Vec3,
    /// v0, ω0.
    pub v0: Vec3,
    pub w0: Vec3,
}

/// The inverse-mass record (0x90 bytes, DUAL §0.5): both lanes.
#[derive(Debug, Clone, Copy, Default)]
pub struct MassRec {
    /// [0] m⁻¹, [1] m⁻¹p = powf(m⁻¹, 0.3).
    pub im: f32,
    pub im_p: f32,
    /// World inverse inertia (v lane) and k·I⁻¹ (p lane), k = (m⁻¹p/m⁻¹)·0.05.
    pub iw: Mat3,
    pub iw_p: Mat3,
}

/// Connector types (DUAL §2.1: conn.vtbl[1]): 0 ordinary joints, 1 / 2
/// double / triple-axis velocity constraints, 3 Levitation, 4 contacts.
pub mod ctype {
    pub const JOINT: u8 = 0;
    /// Double / Triple-axis linear velocity in magnitude mode (JOINT D3.22 / D3.23).
    pub const DOUBLE_VEL: u8 = 1;
    pub const TRIPLE_VEL: u8 = 2;
    pub const CONTACT: u8 = 4;
}

/// Where a connector's result goes after the solve.
#[derive(Debug, Clone, Copy)]
pub enum ConnSrc {
    /// ContactList index (contact.rs).
    Contact(u32),
    /// JointList index (joints.rs, lane JOINTS).
    Joint(u32),
}

/// A projected row (DUAL §0.2 "PGS set"); a side that does not move has J = Ĵ = W = 0.
#[derive(Debug, Clone, Copy)]
pub struct PgsRow {
    /// Ĵ = s·J, W = M⁻¹Jᵀ; sides A, B.
    jh: [Side; 2],
    w: [Side; 2],
    lo: Pair,
    hi: Pair,
    /// s·rhs.
    rhs: Pair,
    pub lambda: Pair,
    /// The compliance's damping 1/(ε + 1) (§3.2).
    d: Pair,
    /// s = rcp(A_ii)·ω (0 for a row without mass).
    s: [f32; 2],
    pub omega: [f32; 2],
}

/// A bilateral row (DUAL §0.2 "LDL set"), sides as in `PgsRow`.
#[derive(Debug, Clone, Copy)]
pub struct BilateralRow {
    shape: LdlRow,
    /// Ĵ = s·J, s·rhs, s·ε (§4.2).
    jh: [Side; 2],
    srhs: Pair,
    seps: Pair,
    pub lambda: Pair,
}

#[derive(Default)]
struct LdlSet {
    rows: Vec<BilateralRow>,
    /// ε pair (§4.1), rhs pair, A_ii pair per row.
    eps: Vec<[f32; 2]>,
    rhs: Vec<[f32; 2]>,
    diag: Vec<[f32; 2]>,
    /// Residual / correction Δλ (§4.3).
    r: Vec<Pair>,
    /// Per LDL connector (in solve order): first LDL row, row count, body pair.
    conn_first: Vec<u32>,
    conn_rows: Vec<u8>,
    conn_pair: Vec<[u32; 2]>,
}

impl LdlSet {
    fn clear(&mut self) {
        self.rows.clear();
        self.eps.clear();
        self.rhs.clear();
        self.diag.clear();
        self.r.clear();
        self.conn_first.clear();
        self.conn_rows.clear();
        self.conn_pair.clear();
    }

    /// Each connector's body pair and rows.
    fn conns(&self) -> impl Iterator<Item = ([u32; 2], std::ops::Range<usize>)> + '_ {
        self.conn_pair.iter().zip(&self.conn_first).zip(&self.conn_rows).map(|((p, f), n)| (*p, *f as usize..*f as usize + *n as usize))
    }
}

/// A connector's projected rows, in solve order.
#[derive(Debug, Clone, Copy)]
struct PgsConn {
    ty: u8,
    rows: u8,
    first: u32,
    pair: [u32; 2],
}

impl PgsConn {
    fn range(&self) -> std::ops::Range<usize> {
        self.first as usize..self.first as usize + self.rows as usize
    }
}

/// One batch's working set (DUAL §0.2).
#[derive(Default)]
pub struct DualBatch {
    // -- bodies, island-local --
    pub rec: Vec<BodyRec>,
    pub mass: Vec<MassRec>,
    /// X: 1.0 sim body, 0.0 non-sim.
    pub scale: Vec<f32>,
    /// X u (§0.6).
    u: Vec<Side>,
    /// Condition-number output per body (STEP §3.3a, written by the LDL
    /// correction; NaN = not written this solve).
    pub cond: Vec<f32>,
    pub n_sim: usize,
    // -- connectors as built (unsorted staging) --
    c_type: Vec<u8>,
    c_key: Vec<u64>,
    c_pair: Vec<[u32; 2]>,
    c_rows: Vec<u8>,
    c_mask: Vec<u8>,
    c_floor: Vec<[f32; 2]>,
    c_src: Vec<ConnSrc>,
    c_stage: Vec<u32>,
    stage: Vec<DualRow>,
    /// Connector indices in solve order: type, then key (DUAL §1 step 5).
    order: Vec<u32>,
    /// Per connector (staging index): first PGS row (X), first LDL row (X).
    c_pgs: Vec<u32>,
    c_ldl: Vec<u32>,
    // -- PGS set (X..) --
    pgs_conn: Vec<PgsConn>,
    pgs: Vec<PgsRow>,
    /// J per PGS row.
    j: Vec<[Side; 2]>,
    ldl: LdlSet,
    /// The direct solve of the LDL set (linsys.rs, lane JOINTS); kept between ticks
    /// for its cached symbolic structure (DUAL §6.4).
    ldl_solver: crate::solver::linsys::DualLdl,
    wound: WoundUp,
}

/// J (lane-interleaved, §0.3) from a scratch row's two Jacobians; 0 for a static side.
#[inline]
fn pack_j(r: &DualRow, pair: [u32; 2]) -> [Side; 2] {
    let side = |s: usize| std::array::from_fn(|a| Vec4::new(r.jv[2 * s][a], r.jp[2 * s][a], r.jv[2 * s + 1][a], r.jp[2 * s + 1][a]));
    [0, 1].map(|s| if pair[s] == NONE { Side::default() } else { side(s) })
}

/// W = M⁻¹Jᵀ per lane for one side, × the body's scale (§3 step 3).
#[inline]
fn side_w(j: &Side, m: &MassRec, s: f32) -> Side {
    let ang_v = m.iw * Vec3::new(j[0].z, j[1].z, j[2].z);
    let ang_p = m.iw_p * Vec3::new(j[0].w, j[1].w, j[2].w);
    std::array::from_fn(|a| Vec4::new(m.im * j[a].x, m.im_p * j[a].y, ang_v[a], ang_p[a]) * s)
}

/// The refined reciprocal of the scaling kernels:
/// r = rcpps(a), r = (2 − r·a)·r; ±∞ input → ±0. (rcpps's table is the CPU's:
/// an exact 1/a stands in, one Newton step later the difference is ≤ 1 ulp.)
#[inline]
fn rcp(a: f32) -> f32 {
    if a.is_infinite() {
        return 0.0f32.copysign(a);
    }
    let r = 1.0 / a;
    let r2 = (2.0 - r * a) * r;
    if r2.is_finite() { r2 } else { r }
}

/// Ĵ = s·J, per lane.
#[inline(always)]
fn scaled(j: &[Side; 2], s: [f32; 2]) -> [Side; 2] {
    let s = Vec4::new(s[0], s[1], s[0], s[1]);
    j.map(|j| j.map(|j| s * j))
}

/// What `weaken_wound_up_groups` works with, kept between solves for its memory.
#[derive(Default)]
struct WoundUp {
    /// Per body: the lowest body that joints connect it to, and whether it has a joint.
    group: Vec<u32>,
    jointed: Vec<bool>,
    /// Per connector (PGS, then LDL ones): the group whose own impulses its rows are.
    inside: Vec<Option<usize>>,
    /// u of the groups' own impulses alone.
    own: Vec<Side>,
    /// f = ½·a²·quad − a·slope + the rest, a the size of a group's own impulses.
    quad: Vec<[f64; 2]>,
    slope: Vec<[f64; 2]>,
    size: Vec<[f64; 2]>,
}

impl DualBatch {
    pub fn clear(&mut self) {
        self.rec.clear();
        self.mass.clear();
        self.scale.clear();
        self.u.clear();
        self.cond.clear();
        self.n_sim = 0;
        self.c_type.clear();
        self.c_key.clear();
        self.c_pair.clear();
        self.c_rows.clear();
        self.c_mask.clear();
        self.c_floor.clear();
        self.c_src.clear();
        self.c_stage.clear();
        self.stage.clear();
        self.order.clear();
        self.c_pgs.clear();
        self.c_ldl.clear();
        self.pgs_conn.clear();
        self.pgs.clear();
        self.j.clear();
        self.ldl.clear();
    }

    /// Adds a body (Studio: sim bodies first, then non-sim); returns its
    /// island-local index. u starts at 0.
    pub fn add_body(&mut self, rec: BodyRec, mass: MassRec, sim: bool) -> u32 {
        if sim {
            self.n_sim += 1;
        }
        self.rec.push(rec);
        self.mass.push(mass);
        self.scale.push(if sim { 1.0 } else { 0.0 });
        self.u.push(Side::default());
        self.cond.push(f32::NAN);
        (self.rec.len() - 1) as u32
    }

    /// The solve's correction of body i: [v.x, p.x, ω.x, θ.x, v.y, …] (§0.6).
    pub fn change(&self, i: usize) -> [f32; 12] {
        let u = self.u[i].map(|v| v.to_array());
        std::array::from_fn(|k| u[k / 4][k % 4])
    }

    #[inline]
    pub fn body(&self, i: u32) -> BodyRec {
        if i == NONE { BodyRec { r: Mat3::IDENTITY, ..Default::default() } } else { self.rec[i as usize] }
    }

    /// Scratch rows for one connector, pre-filled as Studio step 1 does
    /// (lo = −∞, hi = +∞, λ / ω from `kept` = (λ_v, λ_p, s_v, s_p) per row when
    /// warm starting, else 0 / 1.0). The builder fills them (slot 10), then calls
    /// `commit`.
    pub fn begin(&mut self, kept: &[(f64, f64, f32, f32)], cfg: &LevelCfg) -> &mut [DualRow] {
        let at = self.stage.len();
        for k in kept {
            let mut r = DualRow::default();
            r.lo = [f32::NEG_INFINITY; 2];
            r.hi = [f32::INFINITY; 2];
            if cfg.warm {
                // R.λ = (dt·K.λ_v, dt·K.λ_p) (f64), R.ω = (K.s_v, K.s_p).
                r.lambda = [cfg.dt as f64 * k.0, cfg.dt as f64 * k.1];
                r.omega = [k.2, k.3];
            } else {
                r.lambda = [0.0; 2];
                r.omega = [1.0; 2];
            }
            self.stage.push(r);
        }
        &mut self.stage[at..]
    }

    /// Commits the connector whose rows `begin` returned: type, sort key, body
    /// pair (island-local, NONE = static), bilateral mask (conn, bit r = row r
    /// goes to the LDL set), compliance floors (conn,), result target.
    #[allow(clippy::too_many_arguments)]
    pub fn commit(&mut self, ty: u8, key: u64, pair: [u32; 2], rows: u8, mask: u8, floor: [f32; 2], src: ConnSrc) {
        self.c_type.push(ty);
        self.c_key.push(key);
        self.c_pair.push(pair);
        self.c_rows.push(rows);
        self.c_mask.push(mask);
        self.c_floor.push(floor);
        self.c_src.push(src);
        self.c_stage.push((self.stage.len() - rows as usize) as u32);
        if crate::solver::step::row_trace() {
            for r in &self.stage[self.stage.len() - rows as usize..] {
                eprintln!("row ty {ty} key {key} mask {mask} rhs {:?} lo {:?} hi {:?} jv {:?} jp {:?}", r.rhs, r.lo, r.hi, r.jv, r.jp);
            }
        }
    }

    pub fn conn_count(&self) -> usize {
        self.c_type.len()
    }

    /// Rows this batch holds (PGS + LDL), after `prepare`.
    pub fn row_count(&self) -> usize {
        self.pgs.len() + self.ldl.rows.len()
    }

    /// "Init Batch Solve" Studio steps 4–10 (DUAL §2): sort the connectors
    /// (§1 step 5), split rows into PGS / LDL sets (§2.1), scatter them (§2.2
    /// step 4), W and A_ii (step 9), LDL ε (step 10), and the rows' scaling (§3.3, §4.2).
    pub fn prepare(&mut self, cfg: &LevelCfg) {
        let n = self.c_type.len();
        self.order.extend(0..n as u32);
        // Partition by type (groups 0..4, stable), each group by key ascending
        //.
        let (ty, key) = (&self.c_type, &self.c_key);
        self.order.sort_unstable_by_key(|&c| (ty[c as usize], key[c as usize]));
        self.c_pgs.resize(n, 0);
        self.c_ldl.resize(n, 0);
        for oi in 0..n {
            let c = self.order[oi] as usize;
            let (ty, pair, rows, mask) = (self.c_type[c], self.c_pair[c], self.c_rows[c] as usize, self.c_mask[c]);
            // §2.1: type 0 with cfg+8 = 0 (stepWorld passes 0): bilateral rows (bit r
            // of conn) → LDL, the rest → PGS; types 1–4: all rows → PGS.
            let mask = if ty == ctype::JOINT { mask } else { 0 };
            self.c_pgs[c] = self.pgs.len() as u32;
            self.c_ldl[c] = self.ldl.rows.len() as u32;
            let n_pgs = (0..rows).filter(|r| mask & (1 << r) == 0).count();
            if n_pgs > 0 {
                self.pgs_conn.push(PgsConn { ty, rows: n_pgs as u8, first: self.pgs.len() as u32, pair });
            }
            let n_ldl = rows - n_pgs;
            if n_ldl > 0 {
                self.ldl.conn_first.push(self.ldl.rows.len() as u32);
                self.ldl.conn_rows.push(n_ldl as u8);
                self.ldl.conn_pair.push(pair);
            }
            // §3.2 damping per connector (groups 0..3): ε = max(cfg, floor) per lane,
            // d = (f64)(1/(ε + 1)) (f32 divide, then widen).
            let fl = self.c_floor[c];
            let ev = if cfg.comp_v < fl[0] { fl[0] } else { cfg.comp_v };
            let ep = if cfg.comp_p < fl[1] { fl[1] } else { cfg.comp_p };
            let d = Pair([(1.0 / (ev + 1.0)) as f64, (1.0 / (ep + 1.0)) as f64]);
            let first = self.c_stage[c] as usize;
            for r in 0..rows {
                let row = &self.stage[first + r];
                let j = pack_j(row, pair);
                // Step 9: W = M⁻¹Jᵀ per lane, A_ii = J·W, W × scale.
                let (w, diag) = Self::w_of(&j, pair, &self.mass, &self.scale);
                if mask & (1 << r) != 0 {
                    // Studio step 4, bilateral: X ← λ, X ← rhs, X ← J.
                    self.ldl.rows.push(BilateralRow { shape: LdlRow { j, w }, jh: j, srhs: Pair::ZERO, seps: Pair::ZERO, lambda: Pair(row.lambda) });
                    self.ldl.rhs.push(row.rhs);
                    self.ldl.diag.push(diag);
                } else {
                    // Studio step 3: ω (X): SOR off → both lanes 1.0; SOR on but not
                    // for p → p lane 1.0; else both keep the kept values.
                    let omega = match (cfg.sor, cfg.sor_p) {
                        (false, _) => [1.0, 1.0],
                        (true, false) => [row.omega[0], 1.0],
                        (true, true) => row.omega,
                    };
                    // Studio applyDiagonalPreconditioner, per PGS row per lane:
                    // s = rcp(A_ii)·ω; Ĵ = s·J (f32); rhs = (f64)s·rhs (λ not rescaled).
                    let s = [rcp(diag[0]) * omega[0], rcp(diag[1]) * omega[1]];
                    let wide = |x: [f32; 2]| Pair(x.map(f64::from));
                    self.pgs.push(PgsRow { jh: scaled(&j, s), w, lo: wide(row.lo), hi: wide(row.hi), rhs: wide(row.rhs) * wide(s), lambda: Pair(row.lambda), d, s, omega });
                    self.j.push(j);
                }
            }
        }
        // Step 10, Studio: LDL ε per connector = mean A_ii over its rows ×
        // max(cfg, floor) per lane (§4.1).
        self.ldl.eps.resize(self.ldl.rows.len(), [0.0; 2]);
        for oi in 0..n {
            let c = self.order[oi] as usize;
            if self.c_type[c] != ctype::JOINT || self.c_mask[c] == 0 {
                continue;
            }
            let first = self.c_ldl[c] as usize;
            let k = self.c_mask[c].count_ones() as usize;
            let mut mean = [0.0f32; 2];
            for r in first..first + k {
                mean[0] += self.ldl.diag[r][0];
                mean[1] += self.ldl.diag[r][1];
            }
            let fl = self.c_floor[c];
            let fv = if cfg.comp_v < fl[0] { fl[0] } else { cfg.comp_v };
            let fp = if cfg.comp_p < fl[1] { fl[1] } else { cfg.comp_p };
            let e = [mean[0] / k as f32 * fv, mean[1] / k as f32 * fp];
            for r in first..first + k {
                self.ldl.eps[r] = e;
                // Studio LDL row scaling: s = rcp(A_ii + ε); s·rhs, s·J, s·ε (§4.2).
                let (row, diag, rhs) = (&mut self.ldl.rows[r], self.ldl.diag[r], self.ldl.rhs[r]);
                let s = [rcp(diag[0] + e[0]), rcp(diag[1] + e[1])];
                row.jh = scaled(&row.shape.j, s);
                row.srhs = Pair([0, 1].map(|l| s[l] as f64 * rhs[l] as f64));
                row.seps = Pair([0, 1].map(|l| s[l] as f64 * e[l] as f64));
            }
        }
    }

    #[inline]
    fn w_of(j: &[Side; 2], pair: [u32; 2], mass: &[MassRec], scale: &[f32]) -> ([Side; 2], [f32; 2]) {
        let w = [0, 1].map(|s| if pair[s] == NONE { Side::default() } else { side_w(&j[s], &mass[pair[s] as usize], scale[pair[s] as usize]) });
        // A_ii = J·W per lane (the unscaled W: equal, scale is 1 for sim bodies and
        // the non-sim mass record is zero).
        let mut dg = [0.0f32; 2];
        for (j, w) in j.as_flattened().iter().zip(w.as_flattened()) {
            let t = *j * *w;
            dg = [dg[0] + t.x + t.z, dg[1] + t.y + t.w];
        }
        (w, dg)
    }

    /// "PGS Solve" Studio (DUAL §3) and the finish of "Finalize" Studio
    /// (§4.3): scaling, warm start, cfg+4+1 sweeps, the LDL correction, the last
    /// sweep. Leaves λ in the row state and the correction in `u`.
    pub fn solve(&mut self, cfg: &LevelCfg) {
        if self.row_count() == 0 {
            return;
        }
        // 5: warm start: u += λ·W (PGS rows Studio, LDL rows Studio), both lanes.
        let nl = self.ldl.rows.len();
        let mut held = Held::take(&self.u, [NONE; 2]);
        for c in &self.pgs_conn {
            held.turn_to(&mut self.u, c.pair);
            for row in &self.pgs[c.range()] {
                held.push(row.lambda, &row.w);
            }
        }
        for (pair, rows) in self.ldl.conns() {
            held.turn_to(&mut self.u, pair);
            for row in &self.ldl.rows[rows] {
                held.push(row.lambda, &row.shape.w);
            }
        }
        held.put(&mut self.u);
        if nl > 0 {
            self.weaken_wound_up_groups();
        }
        if crate::solver::step::pose_trace() {
            for b in 0..self.u.len() {
                let u = self.change(b);
                eprintln!("u warm body {b} dth [{:e} {:e} {:e}] dw [{:e} {:e} {:e}]", u[3], u[7], u[11], u[2], u[6], u[10]);
            }
        }
        // 6: cfg+4 + 1 sweeps (bilateral GS in all but the last), no early exit (§3.6).
        let pre = cfg.sweeps_pre;
        for it in 0..=pre {
            self.sweep(it < pre);
        }
        if crate::solver::step::pose_trace() {
            for b in 0..self.u.len() {
                let u = self.change(b);
                eprintln!("u sweeps body {b} dth [{:e} {:e} {:e}] dw [{:e} {:e} {:e}]", u[3], u[7], u[11], u[2], u[6], u[10]);
            }
        }
        // 7 / §4.3: residual r = rhs − J·u − ε·λ per LDL row, r ← K⁻¹r
        // (applyInverseLDL Studio, JOINTS), λ += r, u += r·W.
        if nl > 0 {
            let mut r = std::mem::take(&mut self.ldl.r);
            let mut held = Held::take(&self.u, [NONE; 2]);
            for (pair, rows) in self.ldl.conns() {
                held.turn_to(&mut self.u, pair);
                for i in rows {
                    let row = &self.ldl.rows[i];
                    let wide = |x: [f32; 2]| Pair(x.map(f64::from));
                    r.push(wide(self.ldl.rhs[i]) - held.dot(&row.shape.j) - wide(self.ldl.eps[i]) * row.lambda);
                }
            }
            let LdlSet { rows, eps, conn_first, conn_rows, conn_pair, .. } = &self.ldl;
            self.ldl_solver.correct(|i| &rows[i].shape, eps, conn_first, conn_rows, conn_pair, self.n_sim as u32, &mut r, &mut self.cond);
            for ((pair, first), n) in conn_pair.iter().zip(conn_first).zip(conn_rows) {
                held.turn_to(&mut self.u, *pair);
                for i in *first as usize..*first as usize + *n as usize {
                    held.push(r[i], &rows[i].shape.w);
                }
            }
            held.put(&mut self.u);
            for (row, r) in self.ldl.rows.iter_mut().zip(&r) {
                row.lambda = row.lambda + *r;
            }
            self.ldl.r = r;
        }
        if crate::solver::step::pose_trace() {
            for b in 0..self.u.len() {
                let u = self.change(b);
                eprintln!("u ldl body {b} dth [{:e} {:e} {:e}] dw [{:e} {:e} {:e}]", u[3], u[7], u[11], u[2], u[6], u[10]);
            }
        }
        // §4.3 step 5: it = cfg+4+1 .. cfg+0 − 1, full sweeps incl. Studio.
        for _ in pre + 1..cfg.sweeps {
            self.sweep(true);
        }
    }

    /// Not Studio's (its handling of this case is not published): keeps last step's impulses from
    /// putting energy into jointed bodies. Joints and the contacts between the bodies they join (a
    /// limp character's thigh against its own root part) press against each other, and their kept
    /// impulses wind up. When one of them ends or turns, the rest of the balance alone is a push
    /// the sweeps do not take back whole: a rig of kinetic energy 112 started a step at 6·10⁷, was
    /// left with 2·10⁴ after it and flew 30 studs up.
    ///
    /// The sweeps bring f(λ) = ½·λᵀ(A + ε)λ − λᵀ·rhs down. Per lane and group of bodies that
    /// joints connect, f is a parabola in the size of the impulses inside the group and between it
    /// and what does not move (a limb is also caught between the torso and the floor), with
    /// everything else as it is: where dropping them gives a lower f than keeping them, they are
    /// scaled to its lowest point (0 ≤ a < ½; a scaled λ keeps its bounds and friction cones).
    /// Any other start stays as it is, and so do all other contacts: they carry a stack that has
    /// just landed.
    fn weaken_wound_up_groups(&mut self) {
        let mut wound = std::mem::take(&mut self.wound);
        self.weaken_wound_up(&mut wound);
        self.wound = wound;
    }

    fn weaken_wound_up(&mut self, wound: &mut WoundUp) {
        let WoundUp { group, jointed, inside, own, quad, slope, size } = wound;
        // The groups: each body's is the lowest of its bodies.
        group.clear();
        group.extend(0..self.u.len() as u32);
        let find = |group: &mut [u32], mut b: u32| {
            while group[b as usize] != b {
                group[b as usize] = group[group[b as usize] as usize];
                b = group[b as usize];
            }
            b
        };
        let moves = |b: u32| b != NONE && self.scale[b as usize] != 0.0;
        jointed.clear();
        jointed.resize(group.len(), false);
        for &[a, b] in &self.ldl.conn_pair {
            for b in [a, b] {
                if moves(b) {
                    jointed[b as usize] = true;
                }
            }
            if moves(a) && moves(b) {
                let (a, b) = (find(group, a), find(group, b));
                group[a.max(b) as usize] = a.min(b);
            }
        }
        for b in 0..group.len() as u32 {
            group[b as usize] = find(group, b);
        }
        let of = |b: u32| if moves(b) { Some(group[b as usize] as usize).filter(|_| jointed[b as usize]) } else { None };
        inside.clear();
        inside.extend(self.pgs_conn.iter().map(|c| c.pair).chain(self.ldl.conn_pair.iter().copied()).map(|[a, b]| match (moves(a), moves(b)) {
            (true, true) => of(a).filter(|_| of(a) == of(b)),
            (true, false) => of(a),
            _ => of(b),
        }));
        let (inside, inside_ldl) = inside.split_at(self.pgs_conn.len());
        // u of the impulses inside the groups alone.
        own.clear();
        own.resize(self.u.len(), Side::default());
        let mut held = Held::take(own, [NONE; 2]);
        for (c, _) in self.pgs_conn.iter().zip(inside).filter(|(_, g)| g.is_some()) {
            held.turn_to(own, c.pair);
            for row in &self.pgs[c.range()] {
                held.push(row.lambda, &row.w);
            }
        }
        for ((pair, rows), _) in self.ldl.conns().zip(inside_ldl).filter(|(_, g)| g.is_some()) {
            held.turn_to(own, pair);
            for row in &self.ldl.rows[rows] {
                held.push(row.lambda, &row.shape.w);
            }
        }
        held.put(own);
        // f = ½·a²·quad − a·slope + the rest, a the size of a group's own impulses.
        for sum in [&mut *quad, &mut *slope] {
            sum.clear();
            sum.resize(self.u.len(), [0.0f64; 2]);
        }
        for (c, g) in self.pgs_conn.iter().zip(inside) {
            let Some(g) = *g else { continue };
            let (of_own, of_all) = (Held::take(own, c.pair), Held::take(&self.u, c.pair));
            for i in c.range() {
                let row = &self.pgs[i];
                let (Pair(own), Pair(all)) = (of_own.dot(&self.j[i]), of_all.dot(&self.j[i]));
                for l in 0..2 {
                    // rhs carries the row's scale s; a row without mass has s = 0.
                    let (x, s) = (row.lambda.0[l], row.s[l]);
                    if s != 0.0 {
                        quad[g][l] += x * own[l];
                        slope[g][l] += x * (row.rhs.0[l] / s as f64 - (all[l] as f32 - own[l] as f32) as f64);
                    }
                }
            }
        }
        for ((pair, rows), g) in self.ldl.conns().zip(inside_ldl) {
            let Some(g) = *g else { continue };
            let (of_own, of_all) = (Held::take(own, pair), Held::take(&self.u, pair));
            for i in rows {
                let row = &self.ldl.rows[i];
                let (Pair(own), Pair(all)) = (of_own.dot(&row.shape.j), of_all.dot(&row.shape.j));
                for l in 0..2 {
                    let x = row.lambda.0[l];
                    quad[g][l] += x * (own[l] + self.ldl.eps[i][l] as f64 * x);
                    slope[g][l] += x * (self.ldl.rhs[i][l] as f64 - (all[l] as f32 - own[l] as f32) as f64);
                }
            }
        }
        size.clear();
        size.extend(quad.iter().zip(&*slope).map(|(q, s)| [0, 1].map(|l| if 0.5 * q[l] > s[l] { (s[l] / q[l]).max(0.0) } else { 1.0 })));
        if size.iter().all(|a| *a == [1.0; 2]) {
            return;
        }
        for (c, g) in self.pgs_conn.iter().zip(inside) {
            if let Some(g) = *g {
                for row in &mut self.pgs[c.range()] {
                    row.lambda = row.lambda * Pair(size[g]);
                }
            }
        }
        for ((first, n), g) in self.ldl.conn_first.iter().zip(&self.ldl.conn_rows).zip(inside_ldl) {
            if let Some(g) = *g {
                for row in &mut self.ldl.rows[*first as usize..][..*n as usize] {
                    row.lambda = row.lambda * Pair(size[g]);
                }
            }
        }
        for (b, (u, own)) in self.u.iter_mut().zip(&*own).enumerate() {
            let less = (Pair(size[group[b] as usize]) - Pair([1.0; 2])).narrow();
            for (u, own) in u.iter_mut().zip(own) {
                *u += less * *own;
            }
        }
    }

    /// One sweep (Studio step 6): groups in type order, connectors in key
    /// order, every update applied to u at once (Gauss–Seidel).
    fn sweep(&mut self, bilateral: bool) {
        let mut held = Held::take(&self.u, [NONE; 2]);
        for c in &self.pgs_conn {
            held.turn_to(&mut self.u, c.pair);
            let rows = &mut self.pgs[c.range()];
            match c.ty {
                ctype::CONTACT => contact_block(&mut held, rows),
                ctype::JOINT => box_rows(&mut held, rows),
                ctype::DOUBLE_VEL | ctype::TRIPLE_VEL => ball_block(&mut held, rows),
                _ => {
                    // Group 3 (Levitation Studio): not decoded; no such connector is built.
                    crate::todo_spec!("DUAL §3.5 / Open 2: the type-3 kernel (Levitation)");
                }
            }
        }
        if bilateral {
            // Studio (DUAL §4.2): bilateral rows, unclamped GS on (JM⁻¹Jᵀ + ε)λ = rhs:
            // δ = s·rhs − (s·ε)·λ − Ĵ·u; λ += δ; u += (f32)δ·W.
            let LdlSet { rows, conn_first, conn_rows, conn_pair, .. } = &mut self.ldl;
            for ((pair, first), n) in conn_pair.iter().zip(&*conn_first).zip(&*conn_rows) {
                held.turn_to(&mut self.u, *pair);
                for row in &mut rows[*first as usize..][..*n as usize] {
                    let d = row.srhs - row.seps * row.lambda - held.dot(&row.jh);
                    row.lambda = row.lambda + d;
                    held.push(d, &row.shape.w);
                }
            }
        }
        held.put(&mut self.u);
    }

    /// The connectors in solve order with their results, for the write-back
    /// (DUAL §5.4 step 5): (src, its PGS rows, its LDL rows).
    pub fn results(&self) -> impl Iterator<Item = (ConnSrc, &[PgsRow], &[BilateralRow])> + '_ {
        self.order.iter().map(move |&c| {
            let c = c as usize;
            let rows = self.c_rows[c] as usize;
            let mask = if self.c_type[c] == ctype::JOINT { self.c_mask[c] } else { 0 };
            let nl = mask.count_ones() as usize;
            let np = rows - nl;
            let (p, l) = (self.c_pgs[c] as usize, self.c_ldl[c] as usize);
            (self.c_src[c], &self.pgs[p..p + np], &self.ldl.rows[l..l + nl])
        })
    }
}

/// Studio (2 rows) / Studio (3 rows) [J2] (DUAL §3.5): a Jacobi block whose
/// new impulses x_k = d·(rhs − Ĵ·u + λ) (all from the same u) are projected per lane
/// onto the ball of radius row 0's hi: s = min(1, hi / |x|) (rsqrtps; |x|² ≤ 0 → 1),
/// λ_k = (f64)(x_k·s), Δ_k = x_k·s − (f32)λ_k(old), then u += Δ_k·W_k row by row.
#[inline]
fn ball_block(held: &mut Held, rows: &mut [PgsRow]) {
    let Some(first) = rows.first() else { return };
    let hi = first.hi.0.map(|x| x as f32);
    let mut x = [[0.0f32; 2]; 3];
    for (x, row) in x.iter_mut().zip(&*rows) {
        *x = (row.d * (row.rhs - held.dot(&row.jh) + row.lambda)).0.map(|x| x as f32);
    }
    let s: [f32; 2] = std::array::from_fn(|l| {
        let n2: f32 = x[..rows.len()].iter().map(|x| x[l] * x[l]).sum();
        let v = if n2 > 0.0 { hi[l] / n2.sqrt() } else { 1.0 };
        if v < 1.0 { v } else { 1.0 }
    });
    for (x, row) in x.iter().zip(rows) {
        let new = [x[0] * s[0], x[1] * s[1]];
        let change = Pair([0, 1].map(|l| (new[l] - row.lambda.0[l] as f32) as f64));
        row.lambda = Pair(new.map(f64::from));
        held.push(change, &row.w);
    }
}

/// Studio (DUAL §3.4), box rows one after the other, both lanes of each:
/// λ' = clamp(d·(rhs − Ĵ·u + λ), lo, hi); Δ = (f32)(λ' − λ); u += Δ·W.
#[inline]
fn box_rows(held: &mut Held, rows: &mut [PgsRow]) {
    for row in rows {
        let new = (row.d * (row.rhs - held.dot(&row.jh) + row.lambda)).within(row.lo, row.hi);
        let change = new - row.lambda;
        row.lambda = new;
        held.push(change, &row.w);
    }
}

/// Studio (DUAL §3.3, DUALROWS §3): one contact connector, rows n, t1, t2
/// as a Jacobi block; d = row 0's lo pair; normal floor 0, friction box
/// λn'·[lo, hi] from this sweep's λn'; u += Δn·W_0 + Δ1·W_1 + Δ2·W_2 (step 5).
#[inline]
fn contact_block(held: &mut Held, rows: &mut [PgsRow]) {
    let Some([r0, r1, r2]) = rows.first_chunk_mut::<3>() else { return };
    let d = r0.lo;
    let free = |row: &PgsRow| d * (row.rhs - held.dot(&row.jh) + row.lambda);
    let (x0, x1, x2) = (free(r0), free(r1), free(r2));
    let n = x0.each(Pair::ZERO, |x, zero| if x > zero { x } else { zero });
    let new = [n, x1.within(n * r1.lo, n * r1.hi), x2.within(n * r2.lo, n * r2.hi)];
    let d0 = (new[0] - r0.lambda).narrow();
    let d1 = (new[1] - r1.lambda).narrow();
    let d2 = (new[2] - r2.lambda).narrow();
    [r0.lambda, r1.lambda, r2.lambda] = new;
    held.add(|side, i| d0 * r0.w[side][i] + d1 * r1.w[side][i] + d2 * r2.w[side][i]);
}
