//! Reaching the agent daemon on this machine.
//!
//! The daemon owns every agent thread and outlives the editor. This connects to its socket,
//! starts one when nothing answers, and asks one that speaks an older dialect to stop.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use zdt_agent::protocol::{ClientMsg, ServerMsg};
use zdt_agent::wire;

/// How long a freshly spawned daemon is given before spawning is considered again.
const SPAWN_PATIENCE: Duration = Duration::from_secs(3);

/// The daemon's socket, inside the runtime directory.
#[must_use]
pub fn socket() -> Option<PathBuf> {
    zdt_ipc::client::directory().map(|directory| directory.join("agentd.sock"))
}

/// One try at reaching the daemon on this machine, spawning one when nothing answers.
///
/// The error is what to tell the person while there is no connection.
pub async fn connect_local(
    last_spawn: &mut Option<Instant>,
) -> Result<tokio::net::UnixStream, String> {
    let Some(socket) = socket() else {
        return Err("there is no runtime directory for the daemon's socket".to_owned());
    };
    match tokio::net::UnixStream::connect(&socket).await {
        Ok(stream) => Ok(stream),
        Err(_) => {
            let cooled = last_spawn.is_none_or(|when| when.elapsed() > SPAWN_PATIENCE);
            if cooled {
                *last_spawn = Some(Instant::now());
                return match spawn_daemon() {
                    Ok(program) => Err(format!("starting {program}\u{2026}")),
                    Err(said) => Err(said),
                };
            }
            Err("waiting for the agent daemon".to_owned())
        }
    }
}

/// Asks the running daemon to stop, running turns included.
///
/// Nothing is started: no daemon means nothing to stop.
pub async fn stop_running_daemon() {
    shutdown_with_hello(zdt_agent::VERSION).await;
}

/// Asks a daemon from an older build to stop, in the oldest dialect there was.
///
/// Every version so far takes a matching hello followed by a shutdown, and version 1 is the
/// floor: whatever is running, one of the two hellos a client can speak reaches it.
pub async fn retire_old_daemon() {
    shutdown_with_hello(1).await;
}

async fn shutdown_with_hello(version: u32) {
    let Some(socket) = socket() else {
        return;
    };
    let Ok(stream) = tokio::net::UnixStream::connect(socket).await else {
        return;
    };
    let (mut reading, mut writing) = stream.into_split();
    let hello = ClientMsg::Hello {
        version,
        pid: std::process::id(),
    };
    if wire::write(&mut writing, &hello).await.is_err() {
        return;
    }
    if !matches!(
        wire::read::<ServerMsg>(&mut reading).await,
        Ok(ServerMsg::Welcome { .. })
    ) {
        return;
    }
    let _ = wire::write(&mut writing, &ClientMsg::Shutdown).await;
}

/// Starts `zdt-agentd`, preferring the binary installed beside this one.
///
/// Its output goes to the agent log directory, because a daemon spawned from a windowed editor
/// has no terminal to speak to. Answers what was started, or what to tell the person.
pub fn spawn_daemon() -> Result<String, String> {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("zdt-agentd")))
        .filter(|path| path.is_file());
    let program = sibling.unwrap_or_else(|| PathBuf::from("zdt-agentd"));

    let log = zdt_core::state::State::discover().map(|state| state.agent().join("logs"));
    let output = log.and_then(|directory| {
        std::fs::create_dir_all(&directory).ok()?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("daemon.log"))
            .ok()
    });

    let mut command = std::process::Command::new(&program);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    // Its own process group: a Ctrl+C on the terminal that launched the editor reaches the
    // editor's group whole, and the daemon is meant to outlive the editor.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    match output {
        Some(file) => {
            command.stderr(std::process::Stdio::from(file));
        }
        None => {
            command.stderr(std::process::Stdio::null());
        }
    }
    match command.spawn() {
        Ok(_) => Ok(program.display().to_string()),
        Err(error) => {
            tracing::warn!("cannot start {}: {error}", program.display());
            Err(format!(
                "cannot start {}: {error}; build zdt-agentd and put it beside zdt or on the search path",
                program.display()
            ))
        }
    }
}
