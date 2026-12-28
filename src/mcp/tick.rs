use super::*;

impl crate::app::Editor {
    /// The MCP server's frame: settings, listening, calls, pending work.
    pub fn mcp_tick(&mut self, ctx: &egui::Context) {
        if roblox_editor_core::offline::enabled() {
            #[cfg(target_os = "linux")]
            if self.harness.run.no_ui && worker::requested() {
                if self.mcp.worker.is_none() {
                    self.mcp.worker = Some(worker::start(ctx));
                }
                self.sync_mcp_output();
                let jobs = self
                    .mcp
                    .worker
                    .iter()
                    .flat_map(|rx| rx.try_iter())
                    .collect();
                self.run_mcp_jobs(ctx, jobs);
            }
            return;
        }
        let keep = crate::layout_store::enabled(&self.harness);
        self.mcp.init(keep);
        #[cfg(not(target_arch = "wasm32"))]
        self.mcp.sync_server(ctx);
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        {
            let info = self.mcp_session_json(0);
            self.mcp.sync_server_web(ctx, &info);
        }
        self.sync_mcp_output();
        #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
        self.mcp_publish_session();
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        {
            if let Some(w) = &mut self.mcp.web {
                for a in w.drain_auth_requests() {
                    if self.mcp.auth_requests.iter().any(|existing| existing.auth_id == a.auth_id) {
                        continue;
                    }
                    while self.mcp.auth_requests.len() >= MAX_AUTH_REQUESTS {
                        self.mcp.auth_requests.pop_front();
                    }
                    self.mcp.auth_requests.push_back(a);
                }
            }
            while self
                .mcp
                .auth_requests
                .front()
                .is_some_and(|a| a.asked.elapsed() > CONFIRM_TIMEOUT)
            {
                if let Some(a) = self.mcp.auth_requests.pop_front() {
                    if let Some(w) = &self.mcp.web {
                        w.send_auth_decision(&a.auth_id, false);
                    }
                }
            }
        }
        let mut any_transport = false;
        #[cfg(not(target_arch = "wasm32"))]
        {
            any_transport |= self.mcp.server.is_some();
        }
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        {
            any_transport |= self.mcp.web.is_some();
        }
        if !any_transport {
            return;
        }
        let mut jobs: Vec<Job> = Vec::new();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.mcp.server {
            jobs.extend(s.jobs.try_iter());
        }
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        if let Some(w) = &mut self.mcp.web {
            jobs.extend(w.drain_jobs());
        }
        self.run_mcp_jobs(ctx, jobs);
    }

    fn sync_mcp_output(&mut self) {
        self.mcp.output.sync(&self.game.log, self.game.log_drained);
        let rev = (self.game.doc.id, self.game.doc.revision);
        if (self.mcp.doc_rev.0, self.mcp.doc_rev.1) != rev {
            self.mcp.doc_rev = (rev.0, rev.1, Instant::now());
        }
    }

    fn run_mcp_jobs(&mut self, ctx: &egui::Context, jobs: Vec<Job>) {
        for job in jobs {
            let act = self.mcp.log_start(&job);
            if self.harness.run.no_render
                && matches!(job.tool.as_str(), "screenshot" | "inspect_pixel")
            {
                self.mcp_finish(job.reply, act, ToolResult::error(
                    "This editor is running without a renderer. Save the place and use a rendered session for images."
                ));
                continue;
            }
            match self.mcp_gate(&job) {
                Err(e) => self.mcp_finish(job.reply, act, ToolResult::error(e)),
                Ok(true) => {
                    ctx.request_repaint();
                    self.mcp.confirm.push_back((job, act, Instant::now()));
                }
                Ok(false) => self.mcp_run(ctx, job, act),
            }
        }
        // Calls the person didn't answer in time.
        while self
            .mcp
            .confirm
            .front()
            .is_some_and(|(_, _, at)| at.elapsed() > CONFIRM_TIMEOUT)
        {
            let (job, act, _) = self.mcp.confirm.pop_front().unwrap();
            self.mcp_finish(job.reply, act, ToolResult::error("Nobody allowed this call in Roblox editor within 2 minutes (the MCP panel asks the person to allow writes)."));
        }
        let pending = std::mem::take(&mut self.mcp.pending);
        for mut p in pending {
            match self.mcp_poll(&mut p.op, ctx) {
                Some(r) => self.mcp_finish(p.reply, p.act, r),
                None if Instant::now() > p.deadline => {
                    let r = self.mcp_timeout(&p.op);
                    self.mcp_finish(p.reply, p.act, r);
                }
                None => self.mcp.pending.push(p),
            }
        }
        if !self.mcp.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if !self.mcp.confirm.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
        if !self.mcp.auth_requests.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}
