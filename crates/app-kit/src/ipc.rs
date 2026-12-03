//! Safe, pure-Rust single-instance IPC over authenticated loopback TCP sockets.
//!
//! When a second process starts (e.g. double-clicking a file or invoking a context menu), it
//! forwards file paths to the already-running instance in milliseconds and exits cleanly.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const INSTANCE_FILE: &str = "instance.json";
const IPC_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct InstanceInfo {
    port: u16,
    token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ForwardRequest {
    token: String,
    files: Vec<PathBuf>,
}

/// Default per-user rendezvous file path `<config_dir>/<app_slug>/instance.json`.
#[must_use]
pub fn default_instance_path(app_slug: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(app_slug).join(INSTANCE_FILE))
}

fn generate_token() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u128(nanos);
    h1.write_u32(pid);
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(h1.finish());
    h2.write_u32(pid.rotate_left(13));
    format!("{:016x}{:016x}", h1.finish(), h2.finish())
}

/// Attempts to forward `files` (or a focus ping when empty) to an already-running instance of `app_slug`.
#[must_use]
pub fn try_forward_to_running(app_slug: &str, files: &[PathBuf]) -> bool {
    let Some(path) = default_instance_path(app_slug) else {
        return false;
    };
    try_forward_at(&path, files)
}

/// Same as [`try_forward_to_running`] using an explicit rendezvous file path (handy for tests).
#[must_use]
pub fn try_forward_at(instance_path: &Path, files: &[PathBuf]) -> bool {
    let Ok(bytes) = std::fs::read(instance_path) else {
        return false;
    };
    let Ok(info) = serde_json::from_slice::<InstanceInfo>(&bytes) else {
        return false;
    };
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), info.port);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, IPC_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));

    let req = ForwardRequest { token: info.token, files: files.to_vec() };
    let Ok(mut payload) = serde_json::to_string(&req) else {
        return false;
    };
    payload.push('\n');
    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let mut ack = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut ack).is_ok() && ack.trim() == "OK"
}

/// Background authenticated loopback listener receiving forwarded file open requests.
pub struct SingleInstanceServer {
    instance_path: PathBuf,
    stop: Arc<AtomicBool>,
    rx: Receiver<Vec<PathBuf>>,
}

impl SingleInstanceServer {
    /// Starts listening on an ephemeral loopback port and publishes `instance.json` for `app_slug`.
    pub fn start(app_slug: &str) -> Option<Self> {
        let path = default_instance_path(app_slug)?;
        Self::start_at(path)
    }

    /// Starts listening using an explicit rendezvous path.
    pub fn start_at(instance_path: PathBuf) -> Option<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        let _ = listener.set_nonblocking(true);

        let token = generate_token();
        if let Some(parent) = instance_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let info = InstanceInfo { port, token: token.clone() };
        let json = serde_json::to_vec(&info).ok()?;
        std::fs::write(&instance_path, json).ok()?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();

        std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => handle_client(stream, &token, &tx),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    Err(_) => break,
                }
            }
        });

        Some(Self { instance_path, stop, rx })
    }

    /// Drains all forwarded file batches received since the previous frame.
    pub fn drain_requests(&self) -> Vec<Vec<PathBuf>> {
        let mut out = Vec::new();
        while let Ok(batch) = self.rx.try_recv() {
            out.push(batch);
        }
        out
    }
}

impl Drop for SingleInstanceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::fs::remove_file(&self.instance_path);
    }
}

fn handle_client(mut stream: TcpStream, expected_token: &str, tx: &mpsc::Sender<Vec<PathBuf>>) {
    let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));
    let mut line = String::new();
    let mut reader = BufReader::new(&stream);
    if reader.read_line(&mut line).is_err() || line.len() > MAX_IPC_LINE_BYTES {
        return;
    }
    let Ok(req) = serde_json::from_str::<ForwardRequest>(line.trim()) else {
        return;
    };
    if req.token != expected_token {
        return;
    }
    let _ = tx.send(req.files);
    let _ = stream.write_all(b"OK\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_paths_to_running_server_and_validates_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("instance.json");
        let server = SingleInstanceServer::start_at(path.clone()).expect("server");
        let sent = vec![PathBuf::from("demo.txt")];
        assert!(try_forward_at(&path, &sent));

        let mut received = Vec::new();
        for _ in 0..20 {
            received = server.drain_requests();
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(received, vec![sent]);
    }
}
