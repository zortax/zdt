//! The operations themselves, as blocking functions.
//!
//! Plain functions over the filesystem and the repository of this machine. [`crate::Local`]
//! runs them on a worker, and the daemon runs them for a machine at the far end of a connection.

pub mod files;
pub mod git;
pub mod list;
pub mod resolve;
pub mod run;
