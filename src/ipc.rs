// SPDX-License-Identifier: GPL-2.0-or-later
//! IPC over a Unix socket (JSON lines) between the daemon and the CLI /
//! status bar clients.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::net::UnixListener;

use crate::daemon::Shared;
use crate::state::Snapshot;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Cmd {
    Toggle,
    Show,
    Hide,
    Quit,
    Status,
    Subscribe,
    Move { mv: String },
    Resign,
    Abort,
    Draw { accept: bool },
    Takeback { accept: bool },
    ClaimVictory,
    Seek { time: f32, increment: u32, rated: bool, color: String, variant: String, days: Option<u32> },
    CancelSeek,
    Ai { level: u8, time: f32, increment: u32, color: String, variant: String },
    Challenge { user: String, time: f32, increment: u32, rated: bool, color: String, variant: String },
    Accept { id: Option<String> },
    Decline { id: Option<String> },
    Switch { id: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub message: Option<String>,
}

impl Reply {
    pub fn ok(msg: impl Into<String>) -> Reply {
        Reply { ok: true, message: Some(msg.into()) }
    }
    pub fn err(msg: impl Into<String>) -> Reply {
        Reply { ok: false, message: Some(msg.into()) }
    }
}

pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    use std::os::unix::fs::PermissionsExt;
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let dir = std::env::temp_dir().join(format!("chesswm-{user}"));
    let _ = std::fs::create_dir_all(&dir);
    // The socket accepts commands (moves, resign…): keep it private.
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    dir
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("chesswm.sock")
}

fn connect() -> Result<UnixStream> {
    let path = socket_path();
    UnixStream::connect(&path).with_context(|| format!("o daemon não está rodando ({}). Inicie com `chesswm daemon`", path.display()))
}

fn send_line(stream: &mut UnixStream, cmd: &Cmd) -> Result<()> {
    let mut line = serde_json::to_string(cmd)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    Ok(())
}

/// Sends a command and waits for the reply.
pub fn request(cmd: &Cmd) -> Result<Reply> {
    let mut stream = connect()?;
    stream.set_read_timeout(Some(Duration::from_secs(40)))?;
    send_line(&mut stream, cmd)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.trim().is_empty() {
        return Err(anyhow!("o daemon fechou a conexão"));
    }
    Ok(serde_json::from_str(&line)?)
}

pub fn status() -> Result<Snapshot> {
    let mut stream = connect()?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    send_line(&mut stream, &Cmd::Status)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

/// Subscribes to state changes: yields one snapshot per change.
pub fn subscribe() -> Result<impl Iterator<Item = Result<Snapshot>>> {
    let mut stream = connect()?;
    send_line(&mut stream, &Cmd::Subscribe)?;
    Ok(BufReader::new(stream).lines().map(|l| Ok(serde_json::from_str::<Snapshot>(&l?)?)))
}

/// Returns true if a daemon answers on the socket.
pub fn daemon_running() -> bool {
    status().is_ok()
}

// ---------------------------------------------------------------------------
// Server

pub async fn serve(shared: Arc<Shared>) -> Result<()> {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("não foi possível criar {}", path.display()))?;
    loop {
        let (stream, _) = listener.accept().await?;
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_client(shared, stream).await {
                crate::log!("ipc: {e:#}");
            }
        });
    }
}

async fn handle_client(shared: Arc<Shared>, stream: tokio::net::UnixStream) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = TokioBufReader::new(read).lines();
    let Some(line) = lines.next_line().await? else { return Ok(()) };
    let cmd: Cmd = match serde_json::from_str(&line) {
        Ok(c) => c,
        Err(e) => {
            let reply = serde_json::to_string(&Reply::err(format!("comando inválido: {e}")))?;
            write.write_all(format!("{reply}\n").as_bytes()).await?;
            return Ok(());
        }
    };
    match cmd {
        Cmd::Status => {
            let snap = serde_json::to_string(&shared.snapshot())?;
            write.write_all(format!("{snap}\n").as_bytes()).await?;
        }
        Cmd::Subscribe => {
            let mut rx = shared.subscribe();
            loop {
                let snap = serde_json::to_string(&shared.snapshot())?;
                if write.write_all(format!("{snap}\n").as_bytes()).await.is_err() {
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }
        other => {
            let reply = shared.execute(other).await;
            let reply = serde_json::to_string(&reply)?;
            write.write_all(format!("{reply}\n").as_bytes()).await?;
        }
    }
    Ok(())
}
