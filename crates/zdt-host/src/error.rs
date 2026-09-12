//! What went wrong on the machine.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The kinds of failure a caller branches on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum IoKind {
    /// There is nothing at the path.
    NotFound,
    /// There is already something at the path.
    AlreadyExists,
    /// The machine refused.
    PermissionDenied,
    /// Anything else.
    Other,
}

impl From<std::io::ErrorKind> for IoKind {
    fn from(kind: std::io::ErrorKind) -> Self {
        match kind {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            _ => Self::Other,
        }
    }
}

/// What went wrong.
///
/// Serialisable, so the same value crosses a connection. The text reads as a sentence, because
/// every caller shows it as one.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, thiserror::Error)]
pub enum HostError {
    /// The filesystem or a process refused.
    #[error("{path}: {message}")]
    Io {
        /// Which path.
        path: PathBuf,
        /// Which kind, for a caller that branches.
        kind: IoKind,
        /// What the system said.
        message: String,
    },
    /// The file is not text the editor can show.
    #[error("{0}: not text")]
    NotText(PathBuf),
    /// Git said no.
    #[error("{0}")]
    Git(String),
    /// The machine will not do it, and why.
    #[error("{0}")]
    Refused(String),
    /// The connection to the machine is gone.
    #[error("{0} is not connected")]
    Disconnected(String),
}

impl HostError {
    /// An error `error` raised about `path`.
    #[must_use]
    pub fn io(path: &std::path::Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            kind: error.kind().into(),
            message: error.to_string(),
        }
    }

    /// Whether there was nothing at the path.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::Io {
                kind: IoKind::NotFound,
                ..
            }
        )
    }

    /// Whether there was already something at the path.
    #[must_use]
    pub fn already_exists(&self) -> bool {
        matches!(
            self,
            Self::Io {
                kind: IoKind::AlreadyExists,
                ..
            }
        )
    }
}

impl From<zdt_git::Error> for HostError {
    fn from(error: zdt_git::Error) -> Self {
        Self::Git(error.to_string())
    }
}

impl From<zdt_core::fs::FileError> for HostError {
    fn from(error: zdt_core::fs::FileError) -> Self {
        match error {
            zdt_core::fs::FileError::Io { path, source } => Self::io(&path, &source),
            zdt_core::fs::FileError::NotText { path } => Self::NotText(path),
        }
    }
}
