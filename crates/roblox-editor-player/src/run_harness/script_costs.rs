//! What each script of the place costs, for the result of a playtest without pictures.
use roblox_editor_engine::script_profiler::{self, ScriptRow, VmKind};

/// Seconds of Play that do not count: joining, loading and building the world are paid once.
const SETTLE_S: f32 = 2.0;
/// Rows of one side.
const ROWS: usize = 10;
/// Bytes of a script's path in a row: a place may name its instances as it likes.
const PATH_BYTES: usize = 200;

/// The measured part of a run: from `SETTLE_S` after Play's start to the end.
#[derive(Default)]
pub struct ScriptCosts {
    started: bool,
    from: Option<f32>,
    until: f32,
    steps: u32,
    work_ms: f64,
}

impl ScriptCosts {
    /// One frame of Play at `now` seconds, whose predecessor took `work_ms` of work.
    pub fn frame(&mut self, now: f32, work_ms: f32) {
        if !self.started {
            self.started = true;
            script_profiler::set_totals(true);
        }
        if now < SETTLE_S {
            return;
        }
        if self.from.is_none() {
            self.from = Some(now);
            script_profiler::clear_recording();
            return;
        }
        self.until = now;
        self.steps += 1;
        self.work_ms += f64::from(work_ms);
    }

    /// `script_costs` of the result; None when the run ended before it had settled. The machine's
    /// load moves every time in here alike, so a script's share of the step and its rank say more
    /// than its milliseconds.
    pub fn report(&self) -> Option<serde_json::Value> {
        let from = self.from.filter(|_| self.steps > 0 && self.work_ms > 0.0)?;
        let snap = script_profiler::snapshot();
        let side = |vm: VmKind| costs(&snap.scripts, vm, f64::from(self.steps), self.work_ms);
        Some(serde_json::json!({
            "seconds": self.until - from,
            "steps": self.steps,
            "step_ms": self.work_ms / f64::from(self.steps),
            "server": side(VmKind::Server),
            "client": side(VmKind::Client),
        }))
    }
}

/// Whether the place's author can change the script: not the run's own `--luau` chunks, the
/// engine's parts written in Luau, or the scripts Roblox gives every player.
fn of_the_place(path: &str) -> bool {
    let roblox = path.split_once(".PlayerScripts.").is_some_and(|(_, rest)| {
        ["PlayerModule", "PlayerScriptsLoader", "RbxCharacterSounds"].contains(&rest.split('.').next().unwrap_or(rest))
    });
    !roblox && path != "harness" && !path.starts_with("[engine]")
}

/// The scripts of one side, the dearest first, over the `steps` whose work took `work_ms`. A
/// step is a frame of the run, however many steps the world or how many clients it had in it.
/// Parallel Actors add up their threads' times, so shares can come to more than 1.
fn costs(rows: &[ScriptRow], vm: VmKind, steps: f64, work_ms: f64) -> serde_json::Value {
    let mut rows: Vec<&ScriptRow> = rows
        .iter()
        .filter(|r| r.vm == vm && of_the_place(&r.path))
        .collect();
    rows.sort_by(|a, b| {
        b.self_ms
            .total_cmp(&a.self_ms)
            .then_with(|| a.path.cmp(&b.path))
    });
    let total: f64 = rows.iter().map(|r| r.self_ms).sum();
    let list: Vec<serde_json::Value> = rows
        .iter()
        .take(ROWS)
        .map(|r| {
            serde_json::json!({
                "path": short(&r.path),
                "ms": r.self_ms / steps,
                "share": r.self_ms / work_ms,
                "resumes": r.resumes as f64 / steps,
            })
        })
        .collect();
    serde_json::json!({ "ms": total / steps, "share": total / work_ms, "scripts": list })
}

/// Without control characters, cut at a character's end.
fn short(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if out.len() + c.len_utf8() > PATH_BYTES {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(vm: VmKind, path: &str, self_ms: f64) -> ScriptRow {
        ScriptRow {
            self_work: 0,
            vm,
            path: path.into(),
            native: false,
            resumes: 200,
            total_ms: self_ms,
            self_ms,
            avg_ms: 0.0,
            max_ms: 3.0,
            ms_per_frame: 0.0,
            activity_pct: 0.0,
            rate_hz: 0,
            heap_bytes: 0,
            threads: 0,
            samples: 0,
            entries: Vec::new(),
        }
    }

    #[test]
    fn the_dearest_script_of_a_side_comes_first_with_its_share_of_the_step() {
        let long = format!("Workspace.{}\n", "é".repeat(200));
        let rows = [
            row(VmKind::Server, "ServerScriptService.Cheap", 100.0),
            row(VmKind::Client, "Players.Player1.PlayerScripts.Hud", 900.0),
            row(VmKind::Server, "harness", 5000.0),
            row(VmKind::Server, "[engine] dialog", 4000.0),
            row(VmKind::Client, "Players.Player1.PlayerScripts.PlayerModule.CameraModule", 2000.0),
            row(VmKind::Server, "ServerScriptService.Dear", 600.0),
            row(VmKind::Server, &long, 50.0),
        ];
        let side = costs(&rows, VmKind::Server, 100.0, 1200.0);
        assert_eq!(side["ms"], 7.5);
        assert_eq!(side["scripts"][0]["path"], "ServerScriptService.Dear");
        assert_eq!(side["scripts"][0]["ms"], 6.0);
        assert_eq!(side["scripts"][0]["share"], 0.5);
        assert_eq!(side["scripts"][0]["resumes"], 2.0);
        assert_eq!(side["scripts"].as_array().unwrap().len(), 3);
        let cut = side["scripts"][2]["path"].as_str().unwrap();
        assert!(
            cut.len() <= PATH_BYTES && !cut.contains(char::is_control),
            "{cut}"
        );
        let client = costs(&rows, VmKind::Client, 100.0, 1200.0);
        assert_eq!((client["share"].as_f64(), client["scripts"].as_array().unwrap().len()), (Some(0.75), 1));
    }

    #[test]
    fn a_run_that_ends_while_it_settles_reports_nothing() {
        let costs = ScriptCosts {
            started: true,
            ..Default::default()
        };
        assert!(costs.report().is_none());
    }
}
