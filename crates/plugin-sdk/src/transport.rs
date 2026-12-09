//! Non-blocking sidecar worker process transport (line-delimited JSON-RPC over child `stdin`/`stdout`).
//!
//! Why `stdin`/`stdout` JSON-RPC + atomic `.csrf` shared surface files?
//! - Zero socket/firewall/ACL races on Windows;
//! - OS-guaranteed orphan cleanup: if the host exits, worker `stdin` hits EOF immediately;
//! - 100% pure Rust `#![forbid(unsafe_code)]` with sub-millisecond message roundtrips.

use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use web_time::{Duration, Instant};

use crate::protocol::{HostRequest, WorkerEvent};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Host-side handle to one running plugin sidecar worker process.
pub struct HostWorkerClient {
    plugin_id: String,
    child: Child,
    stdin: BufWriter<ChildStdin>,
    rx: Receiver<WorkerEvent>,
    pid: u32,
    last_activity: Instant,
    closed: bool,
}

impl HostWorkerClient {
    /// Spawns `executable --plugin-worker` without flashing a console window on Windows.
    pub fn spawn(plugin_id: impl Into<String>, executable: &Path) -> io::Result<Self> {
        let mut cmd = Command::new(executable);
        cmd.arg("--plugin-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn()?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("failed to capture worker stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("failed to capture worker stdout"))?;

        let (tx, rx) = mpsc::channel::<WorkerEvent>();
        let plugin_id = plugin_id.into();
        let thread_name = format!("craft-worker-rx-{plugin_id}");
        let _ = thread::Builder::new().name(thread_name).spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(evt) = serde_json::from_str::<WorkerEvent>(trimmed)
                    && tx.send(evt).is_err()
                {
                    break;
                }
            }
        });

        Ok(Self {
            plugin_id,
            child,
            stdin: BufWriter::new(stdin),
            rx,
            pid,
            last_activity: Instant::now(),
            closed: false,
        })
    }

    #[must_use]
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    #[must_use]
    pub fn idle_elapsed(&self) -> Duration {
        self.last_activity.elapsed()
    }

    /// Sends one JSON-RPC request line to the worker process.
    pub fn send(&mut self, req: &HostRequest) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "plugin worker already closed",
            ));
        }
        let line = serde_json::to_string(req)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.stdin.write_all(line.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        self.last_activity = Instant::now();
        Ok(())
    }

    /// Non-blocking drain of all worker events received since the previous frame.
    pub fn drain_events(&mut self) -> Vec<WorkerEvent> {
        let mut out = Vec::new();
        while let Ok(evt) = self.rx.try_recv() {
            self.last_activity = Instant::now();
            out.push(evt);
        }
        out
    }

    /// Returns true if the child process is still alive.
    pub fn is_alive(&mut self) -> bool {
        if self.closed {
            return false;
        }
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                self.closed = true;
                false
            }
        }
    }

    /// Gracefully requests shutdown and terminates the child process if needed.
    pub fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        let _ = self.send(&HostRequest::Shutdown);
        self.closed = true;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for HostWorkerClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Trait implemented by every Craft dual-mode plugin binary when launched with `--plugin-worker`.
pub trait PluginWorkerHandler {
    /// Emitted once immediately upon startup before entering the request loop.
    fn ready_event(&self) -> WorkerEvent;

    /// Handles one incoming [`HostRequest`] and appends zero or more [`WorkerEvent`]s to `emit`.
    /// Return `false` to exit the worker cleanly.
    fn handle(&mut self, req: HostRequest, emit: &mut Vec<WorkerEvent>) -> bool;
}

/// Runs the canonical stdio JSON-RPC loop for a `--plugin-worker` process.
pub fn run_worker_stdio_loop(handler: &mut impl PluginWorkerHandler) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    write_event(&mut out, &handler.ready_event())?;

    let mut events = Vec::new();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<HostRequest>(trimmed) else {
            continue;
        };
        events.clear();
        let keep_going = handler.handle(req, &mut events);
        for evt in &events {
            write_event(&mut out, evt)?;
        }
        if !keep_going {
            break;
        }
    }
    Ok(())
}

fn write_event(out: &mut impl Write, evt: &WorkerEvent) -> io::Result<()> {
    let line =
        serde_json::to_string(evt).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}
