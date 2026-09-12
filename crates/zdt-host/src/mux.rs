//! What the control channel says.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zdt_core::search::files::Walk;
use zdt_core::search::grep::Query;

use crate::error::HostError;
use crate::process::Exec;
use crate::request::{Exit, Request, Resize, Response, TerminalSpec};

/// One control message.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Control {
    /// Always first from the editor.
    Hello { version: u32, editor: String },
    /// The daemon's answer to a hello it can speak with.
    Welcome { version: u32, triple: String },
    /// The daemon's answer to one it cannot.
    Refused { reason: String },
    /// A question, waiting for its answer under the same id.
    Request { id: u64, body: Request },
    /// The answer.
    Response {
        id: u64,
        body: Result<Response, HostError>,
    },
    /// Asks for a channel of `kind`.
    Open { id: u64, kind: OpenKind },
    /// The channel is there.
    Opened { id: u64, channel: u32 },
    /// The channel could not be made.
    Failed { id: u64, error: HostError },
    /// A terminal's grid changed size.
    Resize { channel: u32, size: Resize },
    /// The program behind a terminal ended. Sent before the channel is closed.
    Exited { channel: u32, exit: Exit },
    /// Nothing more from this side. The channel is freed once both sides have said so.
    Close { channel: u32 },
}

/// What a channel is opened for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum OpenKind {
    /// A program behind a pseudo terminal. Bytes both ways.
    Terminal(TerminalSpec),
    /// A program with its stdio piped. Bytes both ways; a close from the editor ends its input.
    Process(Exec),
    /// The agent daemon's socket. Bytes both ways.
    Agent,
    /// A watch on a project. [`crate::watch::WatchEvent`]s as JSON, one per frame.
    Watch {
        root: PathBuf,
        dot_git: Option<PathBuf>,
    },
    /// A search. Batches of hits as JSON, one per frame; closed when it ends.
    Grep { root: PathBuf, query: Query },
    /// A walk. Batches of relative paths as JSON, one per frame; closed when it ends.
    Walk { root: PathBuf, options: Walk },
}
