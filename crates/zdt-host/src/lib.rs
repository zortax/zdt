//! The machine a session's files are on.
//!
//! A session's buffers, splits and undo history live in the editor. Everything that touches the
//! filesystem and the processes of the machine the files are on goes through [`Machine`]: reading
//! and writing files, listing and watching directories, walking and grepping, the repository,
//! language servers, terminals and the agent daemon.
//!
//! [`Machine::Local`] runs each operation in this process, on a blocking worker, through the same
//! functions the editor called before this crate existed. [`Machine::Remote`] sends the same
//! request over one multiplexed connection to a daemon that runs [`Local`] at the far end.
//!
//! Nothing here names the interface. The daemon links this crate without a window.

pub mod agent;
pub mod bytes;
pub mod deploy;
pub mod error;
pub mod local;
pub mod machine;
pub mod mux;
pub mod ops;
pub mod process;
pub mod remote;
pub mod request;
pub mod serve;
pub mod ssh;
pub mod watch;
pub mod wire;

pub use crate::bytes::Bytes;
pub use crate::error::{HostError, IoKind};
pub use crate::local::Local;
pub use crate::machine::Machine;
pub use crate::process::{Exec, Stdio};
pub use crate::remote::Remote;
pub use crate::request::{
    GitRequest, GitResponse, Output, ReadFile, Request, Resolved, Response, Stamp, Stat,
    TerminalSpec, TreeTarget, TreeVerb,
};
pub use crate::watch::{WatchHandle, Watching};

/// Which conversation the wire speaks. Bumped when a message changes shape incompatibly.
pub const PROTOCOL: u32 = 1;

/// The target this build runs on, as a release names it.
#[must_use]
pub fn triple() -> String {
    let os = match std::env::consts::OS {
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        other => other,
    };
    format!("{}-{os}", std::env::consts::ARCH)
}
