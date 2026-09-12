//! This machine.

use std::path::Path;
use std::sync::Arc;

use zdt_core::search::files::Walk;
use zdt_core::search::grep::{Cancel, Hit, Query};

use crate::error::HostError;
use crate::ops;
use crate::request::{GitRequest, Request, Response};

/// How many paths a walk hands over at a time.
pub const WALK_BATCH: usize = 4096;

/// How many batches a stream holds before its producer waits.
pub const STREAM_DEPTH: usize = 64;

/// Runs `work` off the calling thread and answers its result.
///
/// On the runtime's blocking pool when there is a runtime, and on a thread of its own when there
/// is none: a test harness has no runtime, and the work is the same either way.
pub async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.spawn_blocking(work).await.ok(),
        Err(_) => {
            let (answer, waiting) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let _ = answer.send(work());
            });
            waiting.await.ok()
        }
    }
}

/// Runs `work` off the calling thread, with nothing to wait for.
pub fn detach(work: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => drop(handle.spawn_blocking(work)),
        Err(_) => drop(std::thread::spawn(work)),
    }
}

/// This machine, as something a session works on.
///
/// Cloning one is cloning a handle. Nothing in it belongs to a thread: every operation runs on a
/// blocking worker, and the one thing kept between operations sits behind a lock.
#[derive(Clone, Default)]
pub struct Local {
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    ignores: ops::list::IgnoreCache,
}

impl Local {
    /// This machine.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers `request`, on a blocking worker.
    ///
    /// The one implementation of every unary operation: the editor calls it in-process, and the
    /// daemon calls it for an editor at the far end of a connection.
    pub async fn serve(&self, request: Request) -> Result<Response, HostError> {
        let local = self.clone();
        off_thread(move || local.serve_now(request))
            .await
            .unwrap_or_else(|| Err(HostError::Refused("the worker died".to_owned())))
    }

    /// The same, on the calling thread.
    ///
    /// For a caller that is already on a worker.
    pub fn serve_now(&self, request: Request) -> Result<Response, HostError> {
        use Request as R;
        use Response as A;
        Ok(match request {
            R::Resolve { dir } => A::Resolved(ops::resolve::resolve(&dir)?),
            R::Read { path, limit } => A::File(ops::files::read(&path, limit)?),
            R::Write { path, bytes } => {
                ops::files::write(&path, &bytes)?;
                A::Done
            }
            R::Stat { path } => A::Stat(ops::files::stat(&path)?),
            R::Stamp { path } => A::Stamp(ops::files::stamp(&path)),
            R::Create { path, directory } => A::Path(ops::files::create(&path, directory)?),
            R::Remove { path } => {
                ops::files::remove(&path)?;
                A::Done
            }
            R::Rename { from, to } => {
                ops::files::rename(&from, &to)?;
                A::Done
            }
            R::Copy { from, to } => {
                ops::files::copy(&from, &to)?;
                A::Done
            }
            R::FreeName { path } => A::Path(ops::files::free_name(&path)),
            R::MakeDirs { path } => {
                ops::files::make_dirs(&path)?;
                A::Done
            }
            R::List {
                root,
                dir,
                filter,
                fresh,
            } => A::Entries(self.state.ignores.list(&root, &dir, filter, fresh)),
            R::ListMany { root, dirs, filter } => {
                A::Listings(self.state.ignores.list_many(&root, &dirs, filter))
            }
            R::Scan {
                places,
                depth,
                hidden,
            } => A::Paths(ops::list::scan(&places, depth, hidden)),
            R::RootFor {
                path,
                project_root,
                markers,
            } => A::Root(zdt_core::project::root_for(&path, &project_root, &markers)),
            R::Git(request) => A::Git(self.git_now(request)?),
            R::Run { argv, cwd } => A::Output(ops::run::run(&argv, &cwd)?),
            R::WatchSync { .. } => {
                return Err(HostError::Refused(
                    "a local watch is synced through its handle".to_owned(),
                ));
            }
        })
    }

    /// Answers a repository request on the calling thread.
    pub fn git_now(&self, request: GitRequest) -> Result<crate::request::GitResponse, HostError> {
        ops::git::serve(request)
    }

    /// Searches `root` for `query`, handing batches of hits down the channel as they are found.
    ///
    /// The search runs on a blocking worker and its walk threads block on a full channel, which
    /// is what keeps a search over a large project from filling memory ahead of the reader.
    pub fn grep(
        &self,
        root: &Path,
        query: Query,
        cancel: Cancel,
    ) -> tokio::sync::mpsc::Receiver<Vec<Hit>> {
        let (sender, receiver) = tokio::sync::mpsc::channel(STREAM_DEPTH);
        let root = root.to_path_buf();
        detach(move || {
            let outcome = zdt_core::search::grep::search(&root, &query, &cancel, |batch| {
                // A closed channel means nobody is listening any more, which the cancel token
                // is about to say too.
                if sender.blocking_send(batch).is_err() {
                    cancel.stop();
                }
            });
            if let Err(error) = outcome {
                tracing::warn!("grep: {error}");
            }
        });
        receiver
    }

    /// Walks `root`, handing batches of relative paths down the channel.
    pub fn walk(&self, root: &Path, options: Walk) -> tokio::sync::mpsc::Receiver<Vec<String>> {
        let (sender, receiver) = tokio::sync::mpsc::channel(STREAM_DEPTH);
        let root = root.to_path_buf();
        detach(move || {
            let found = zdt_core::search::files::walk(&root, options);
            for batch in found.chunks(WALK_BATCH) {
                if sender.blocking_send(batch.to_vec()).is_err() {
                    return;
                }
            }
        });
        receiver
    }
}
