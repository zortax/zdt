//! Reaching a machine over ssh.
//!
//! The system's own `ssh`, as a child with the conversation on its stdio. Nothing here knows a
//! key or a password: `~/.ssh/config`, the agent and every jump host are ssh's business, and an
//! editor that reimplemented them would get each of them a little wrong.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncBufReadExt as _;

use crate::error::HostError;

/// How many lines of what ssh complained are kept for a message about it.
const COMPLAINTS: usize = 20;

/// How to reach a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    /// The program that is ssh. Empty means `ssh` off the search path.
    ///
    /// `ZDT_SSH` in the editor's environment names another, which is how a wrapper or a stand-in
    /// for a test is put in its place.
    pub program: String,
    /// The ssh target: `box`, `user@box`, or an alias from `~/.ssh/config`.
    pub target: String,
    /// Extra arguments for ssh, before the target.
    pub options: Vec<String>,
    /// How long to wait for the connection, in seconds. Zero leaves it to ssh.
    pub connect_timeout: u64,
}

impl Target {
    /// An ssh command for this target, with nothing to run yet.
    fn command(&self) -> tokio::process::Command {
        let program = if self.program.is_empty() {
            "ssh"
        } else {
            &self.program
        };
        let mut command = tokio::process::Command::new(program);
        // No terminal, so a password prompt would hang: ssh is told to fail instead, and the
        // failure says to set key authentication up.
        command
            .arg("-T")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg("LogLevel=ERROR");
        if self.connect_timeout > 0 {
            command
                .arg("-o")
                .arg(format!("ConnectTimeout={}", self.connect_timeout));
        }
        command.args(&self.options);
        command.arg(&self.target);
        command.kill_on_drop(true);
        command
    }
}

/// The last lines a child complained, kept for a message when it fails.
#[derive(Clone, Default)]
pub struct Complaints {
    lines: Arc<Mutex<std::collections::VecDeque<String>>>,
}

impl Complaints {
    /// Reads `stderr` to its end, keeping the last few lines.
    async fn drain(&self, stderr: tokio::process::ChildStderr) {
        let mut lines = tokio::io::BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!("ssh: {line}");
            let mut held = self
                .lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.len() == COMPLAINTS {
                held.pop_front();
            }
            held.push_back(line);
        }
    }

    /// What was complained, as one text.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A program running at the far end, with its stdio here.
pub struct Child {
    child: tokio::process::Child,
    io: Option<(tokio::process::ChildStdout, tokio::process::ChildStdin)>,
    /// What it complained, so far.
    pub complaints: Complaints,
}

impl Child {
    /// Takes the program's stdio: what it wrote, and what it reads. Once.
    pub fn take_io(&mut self) -> Option<(tokio::process::ChildStdout, tokio::process::ChildStdin)> {
        self.io.take()
    }

    /// Waits for the program to end.
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.io.take();
        self.child.wait().await
    }

    /// Ends the program.
    pub fn kill(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Starts `script` on `target` with its stdio piped here.
pub fn spawn(target: &Target, script: &str) -> Result<Child, HostError> {
    let mut command = target.command();
    command
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| HostError::io(Path::new("ssh"), &error))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| HostError::Refused("ssh has no output".to_owned()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| HostError::Refused("ssh takes no input".to_owned()))?;
    let complaints = Complaints::default();
    if let Some(stderr) = child.stderr.take() {
        let complaints = complaints.clone();
        tokio::spawn(async move { complaints.drain(stderr).await });
    }
    Ok(Child {
        child,
        io: Some((stdout, stdin)),
        complaints,
    })
}

/// Runs `script` on `target` to its end, feeding it `input`, and answers what it wrote.
pub async fn run(target: &Target, script: &str, input: &[u8]) -> Result<String, HostError> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut child = spawn(target, script)?;
    let complaints = child.complaints.clone();
    let Some((mut stdout, mut stdin)) = child.take_io() else {
        return Err(HostError::Refused("ssh has no stdio".to_owned()));
    };
    let feeding = async move {
        let _ = stdin.write_all(input).await;
        let _ = stdin.shutdown().await;
    };
    let reading = async move {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out).await;
        out
    };
    let ((), out) = tokio::join!(feeding, reading);
    let status = child
        .wait()
        .await
        .map_err(|error| HostError::io(Path::new("ssh"), &error))?;
    if status.success() {
        Ok(out)
    } else {
        Err(HostError::Refused(failure(&complaints, status)))
    }
}

/// What to tell a person about a script that failed.
#[must_use]
pub fn failure(complaints: &Complaints, status: std::process::ExitStatus) -> String {
    let said = complaints.text();
    let said = said.trim();
    if said.is_empty() {
        format!("ssh ended with {status}")
    } else if said.contains("Permission denied") || said.contains("publickey") {
        format!("{said}\nssh has no terminal here: set key authentication up for this machine")
    } else {
        said.to_owned()
    }
}

/// A duration for a wait, from the seconds in the configuration.
#[must_use]
pub fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}
