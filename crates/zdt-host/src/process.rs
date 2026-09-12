//! A program with its stdio piped, wherever it runs.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use crate::error::HostError;

/// What to run.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Exec {
    /// The program.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Where to run it.
    pub cwd: PathBuf,
    /// What to add to its environment.
    pub env: BTreeMap<String, String>,
}

/// Runs once the program's conversation has ended: reaps it here, closes the channel there.
pub type Finish = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// A running program's stdio.
///
/// tokio's traits, because both a child's pipes and a channel over a connection speak them.
pub struct Stdio {
    /// What the program writes.
    pub reader: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    /// What the program reads.
    pub writer: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
    /// What to do once the conversation has ended.
    pub finish: Finish,
}

/// Starts `exec` on this machine with its stdio piped.
///
/// The child is killed when the conversation ends, so a server that will not exit on its own
/// does not stay behind.
pub fn spawn_local(exec: &Exec) -> Result<Stdio, HostError> {
    let mut command = tokio::process::Command::new(&exec.program);
    command
        .args(&exec.args)
        .current_dir(&exec.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    for (name, value) in &exec.env {
        command.env(name, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| HostError::io(std::path::Path::new(&exec.program), &error))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| HostError::Refused("the program has no output".to_owned()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| HostError::Refused("the program takes no input".to_owned()))?;
    let finish: Finish = Box::new(move || {
        Box::pin(async move {
            let mut child = child;
            let _ = child.start_kill();
            let _ = child.wait().await;
        })
    });
    Ok(Stdio {
        reader: Box::new(stdout),
        writer: Box::new(stdin),
        finish,
    })
}
