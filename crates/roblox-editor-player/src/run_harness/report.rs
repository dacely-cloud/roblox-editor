//! Bounded playtest diagnostics and the terminal result of a harness run.
use super::{RunHarness, EXIT_CODE};
use crate::game::Game;
use roblox_editor_core::log::Level;
use roblox_editor_engine::runtime::STACK_MARK;

impl RunHarness {
    /// The end of a harness run (shots taken, --bench measured, --seconds
    /// reached, EndTest): writes --log and --result, sets the exit code
    /// (--fail-on-error) and closes. Without --result / --fail-on-error /
    /// --no-ui it only closes, as runs always did.
    pub fn finish_run(
        &mut self,
        game: &Game,
        ctx: &egui::Context,
        reason: &str,
        extras: impl IntoIterator<Item = (&'static str, serde_json::Value)>,
    ) {
        if self.finished {
            return;
        }
        self.finished = true;
        let errors = game.log.iter().filter(|l| l.level == Level::Error).count();
        let warnings = game.log.iter().filter(|l| l.level == Level::Warn).count();
        let crash = game.play_failure.as_ref().filter(|_| self.playtest_only);
        let reason = if crash.is_some() { "playtest-crashed" } else { reason };
        let code = if let Some(what) = crash {
            eprintln!("--playtest-only: {what}");
            3
        } else if reason == "playtest-failed" {
            eprintln!("--playtest-only: Play did not start");
            1
        } else if self.fail_on_error && errors > 0 {
            eprintln!("--fail-on-error: {errors} error line(s) in the Output");
            1
        } else {
            0
        };
        EXIT_CODE.store(code, std::sync::atomic::Ordering::Relaxed);
        if reason != "shots" && reason != "bench" {
            if let Some(out) = &self.log_out {
                let text: String = game
                    .log
                    .iter()
                    .map(|l| format!("{:?}: {}\n", l.level, l.text.replace(STACK_MARK, "")))
                    .chain(self.shot_lines.iter().map(|l| format!("{l}\n")))
                    .collect();
                if let Err(e) = std::fs::write(out, text) {
                    eprintln!("log: can't write {}: {e}", out.display());
                }
            }
        }
        if let Some(out) = self.result.clone() {
            let mut body = self.result_json(game, reason, errors, warnings, code);
            if let Some(motion) = roblox_editor_engine::runtime::motion::finish() {
                body["motion"] = motion;
            }
            if let Some(costs) = self.scripts.report() {
                body["script_costs"] = costs;
            }
            let process = body
                .as_object_mut()
                .unwrap()
                .shift_remove("process")
                .unwrap();
            let output = body
                .as_object_mut()
                .unwrap()
                .shift_remove("output")
                .unwrap();
            for (key, value) in extras {
                body[key] = value;
            }
            // Diagnostics only. A game can influence which IDs were missing,
            // so never treat this list as authorization to fetch those assets.
            let misses: Vec<String> =
                std::iter::from_fn(roblox_editor_core::studio_vfs::next_preview_miss)
                    .map(|id| id.to_string())
                    .collect();
            if !misses.is_empty() {
                body["missing_asset_ids"] = serde_json::json!(misses);
            }
            body["process"] = process;
            body["output"] = output;
            if let Err(e) = std::fs::write(
                &out,
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ) {
                eprintln!("--result: can't write {}: {e}", out.display());
            }
        }
        roblox_editor_core::telemetry::flush();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn result_json(
        &self,
        game: &Game,
        reason: &str,
        errors: usize,
        warnings: usize,
        code: i32,
    ) -> serde_json::Value {
        let output: Vec<serde_json::Value> = game
            .log
            .iter()
            .map(|l| {
                let level = match l.level {
                    Level::Info => "info",
                    Level::Warn => "warning",
                    Level::Error => "error",
                    Level::System => "system",
                };
                serde_json::json!({"level": level, "text": l.text.replace(STACK_MARK, "")})
            })
            .collect();
        let mut ms: Vec<f32> = self.run_frames.iter().map(|f| f.0).collect();
        let work: f32 =
            self.run_frames.iter().map(|f| f.1).sum::<f32>() / self.run_frames.len().max(1) as f32;
        ms.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f32| {
            ms.get(((ms.len() as f32 * p) as usize).min(ms.len().saturating_sub(1)))
                .copied()
                .unwrap_or(0.0)
        };
        let mean = ms.iter().sum::<f32>() / ms.len().max(1) as f32;
        let shots: Vec<String> = self
            .shot_lines
            .iter()
            .filter_map(|l| l.strip_prefix("[shot] ").map(str::to_string))
            .collect();
        let value = self
            .end_value
            .as_deref()
            .map(|v| serde_json::from_str(v).unwrap_or(serde_json::Value::Null));
        let (cpu_s, peak_rss_mb) = process_usage();
        let mut report = serde_json::json!({
            "ended": reason,
            "exit_code": code,
            "state": if self.play_started.is_some() { "play" } else { "edit" },
            "no_ui": self.no_ui,
            "end_test_value": value,
            "default_scripts": game.script_origin.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|o| o.to_json()),
            "seconds": self.now(),
            "errors": errors,
            "warnings": warnings,
            "frames": {
                "count": ms.len(),
                "mean_ms": mean,
                "p50_ms": pct(0.5),
                "p99_ms": pct(0.99),
                "max_ms": ms.last().copied().unwrap_or(0.0),
                "mean_work_ms": work,
                "fixed_dt": game.fixed_dt,
            },
            "shots": shots,
            "process": {"cpu_s": cpu_s, "peak_rss_mb": peak_rss_mb, "rss_mb": current_rss_mb()},
            "output": output,
        });
        if reason == "video" {
            report["sound"] = crate::offscreen::video::heard().into();
            let missing = crate::offscreen::video::missing();
            report["unloaded"] = (!missing.is_empty()).into();
            report["missing"] = missing.into();
            report["closeups"] = crate::offscreen::closeup::of_video().into();
            report["movement"] = crate::offscreen::movement::found();
        }
        report
    }
}

/// This process's resident memory now (MB; NaN where not supported).
fn current_rss_mb() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let pages = std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<f64>().ok());
        // SAFETY: sysconf only reads a system constant.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64;
        pages.map_or(f64::NAN, |p| p * page / (1024.0 * 1024.0))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: a zeroed counters struct with its size set, as the API asks.
        let mut m: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) } != 0 {
            m.WorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            f64::NAN
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        f64::NAN
    }
}

/// This process's CPU time (user + system, s) and peak resident memory (MB).
fn process_usage() -> (f64, f64) {
    #[cfg(unix)]
    {
        // SAFETY: getrusage fills the struct we pass.
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
        let cpu = ru.ru_utime.tv_sec as f64
            + ru.ru_utime.tv_usec as f64 * 1e-6
            + ru.ru_stime.tv_sec as f64
            + ru.ru_stime.tv_usec as f64 * 1e-6;
        // (Linux reports kilobytes)
        (cpu, ru.ru_maxrss as f64 / 1024.0)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let z = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (z, z, z, z);
        let secs = |f: FILETIME| {
            (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 * 1e-7
        };
        // SAFETY: the current process's pseudo-handle and four FILETIME out-pointers.
        let cpu = if unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        } != 0
        {
            secs(kernel) + secs(user)
        } else {
            f64::NAN
        };
        // SAFETY: a zeroed counters struct with its size set, as the API asks.
        let mut m: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let peak = if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) } != 0 {
            m.PeakWorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            f64::NAN
        };
        (cpu, peak)
    }
    // Not supported here: NaN, null in --result.
    #[cfg(not(any(unix, windows)))]
    {
        (f64::NAN, f64::NAN)
    }
}
