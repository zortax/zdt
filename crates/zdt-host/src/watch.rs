//! Following the files of a project as they change.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use zdt_core::watch::Change;

/// How many changes are held between one read and the next.
///
/// A checkout of a large branch overruns this, which is why overrunning it is remembered: what is
/// lost is *which* files moved, and the answer to that is to read them all.
pub const WAITING: usize = 512;

/// What a watch reports over a connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WatchEvent {
    /// Some paths moved.
    Changes(Vec<Change>),
    /// More moved than could be held, so which ones is not known.
    Flooded,
}

/// A watch on a project, as the editor holds it.
pub struct Watching {
    /// One change at a time, in the order they happened.
    pub changes: tokio::sync::mpsc::Receiver<Change>,
    /// Set when more arrived than could be held.
    pub flooded: Arc<AtomicBool>,
    /// The watch itself. Dropping it stops the watching.
    pub handle: WatchHandle,
}

/// What keeps a watch alive, and asks it to look for new directories.
pub enum WatchHandle {
    /// A watch in this process.
    Local(Arc<zdt_core::watch::Watch>),
    /// A watch at the far end, reached by asking for it by channel.
    Remote {
        remote: crate::remote::Remote,
        channel: u32,
    },
}

impl WatchHandle {
    /// Watches every directory of the project that is not watched yet.
    pub async fn sync(&self) {
        match self {
            Self::Local(watch) => {
                let watch = Arc::clone(watch);
                let _ = crate::local::off_thread(move || watch.sync()).await;
            }
            Self::Remote { remote, channel } => {
                let _ = remote
                    .call(crate::request::Request::WatchSync { channel: *channel })
                    .await;
            }
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        if let Self::Remote { remote, channel } = self {
            remote.close_channel(*channel);
        }
    }
}

/// Watches `root` on this machine, and `dot_git` whole when there is one.
///
/// Only the root to begin with; the caller's first `sync` reaches the rest. A root that cannot be
/// watched answers `None`.
#[must_use]
pub fn watch_local(root: &Path, dot_git: Option<&Path>) -> Option<Watching> {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Change>(WAITING);
    let flooded = Arc::new(AtomicBool::new(false));
    let watch = {
        let flooded = Arc::clone(&flooded);
        zdt_core::watch::Watch::over(root, move |change| {
            if sender.try_send(change).is_err() {
                flooded.store(true, Ordering::Relaxed);
            }
        })?
    };
    if let Some(dot_git) = dot_git {
        watch.whole(dot_git);
    }
    Some(Watching {
        changes: receiver,
        flooded,
        handle: WatchHandle::Local(watch),
    })
}

/// The `.git` directory to watch beside `root`, when the project is in a repository.
#[must_use]
pub fn dot_git_of(root: &Path) -> Option<PathBuf> {
    zdt_git::Repo::open(root).ok().map(|repo| repo.dot_git())
}
