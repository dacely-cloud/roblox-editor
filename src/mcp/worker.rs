//! A dedicated offline editor accepts one caller across an inherited local
//! socket pair. No MCP listener, session publication or window discovery.

use super::server::{self, Job, Shared, ToolResult};
use serde_json::Value;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, LazyLock, Mutex};

const TOOLS: &str = include_str!("worker-tools.txt");
const MAX_REQUEST: u64 = (4 << 20) + 4096;
const MAX_REPLY: usize = 16 << 20;

pub(super) fn requested() -> bool {
    static REQUESTED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var_os("ROBLOX_EDITOR_NEXA_EDITOR").is_some_and(|value| value == "1")
    });
    *REQUESTED
}

fn allowed(name: &str) -> bool {
    TOOLS.lines().any(|entry| entry == name)
}

pub(super) fn start(ctx: &egui::Context) -> mpsc::Receiver<Job> {
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Mutex::new(Shared {
        ctx: Some(ctx.clone()),
        ..Default::default()
    }));
    std::thread::Builder::new()
        .name("offline-editor".into())
        .spawn(move || {
            let result = serve(tx, shared);
            // This process exists solely for this pipe. No requests survive
            // its owner, even when the editor is in Play.
            std::process::exit(if result.is_ok() { 0 } else { 1 });
        })
        .expect("start offline editor pipe");
    rx
}

fn serve(tx: mpsc::Sender<Job>, shared: Arc<Mutex<Shared>>) -> io::Result<()> {
    let mut stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    if !stream.peer_addr()?.is_unnamed() || !stream.local_addr()?.is_unnamed() {
        return Err(io::Error::other("expected a private socket pair"));
    }
    let mut reader = BufReader::new(stream.try_clone()?);
    stream.write_all(b"NEXA_EDITOR_READY\n")?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader
            .by_ref()
            .take(MAX_REQUEST)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            return Err(io::Error::other("invalid editor request"));
        }
        let request: Value = serde_json::from_slice(&line)?;
        let mut call = |name: &str, args: Value| {
            if !allowed(name) {
                return ToolResult::error("This method requires an online editor.");
            }
            server::call_editor(&tx, &shared, name, args, "Nexa")
        };
        let reply = server::handle_message(&request, &Value::Null, &mut call);
        let Some(mut response) = reply.response else {
            continue;
        };
        if request["method"] == "tools/list" {
            if let Some(tools) = response["result"]["tools"].as_array_mut() {
                tools.retain(|item| item["name"].as_str().is_some_and(allowed));
            }
        } else if request["method"] == "initialize" && response["result"].is_object() {
            response["result"]["instructions"] =
                Value::from("This editor is private to the offline VM task. Save a local file before closing it.");
        }
        let encoded = serde_json::to_vec(&response)?;
        if encoded.len() > MAX_REPLY {
            return Err(io::Error::other("editor response too large"));
        }
        stream.write_all(&encoded)?;
        stream.write_all(b"\n")?;
    }
}
