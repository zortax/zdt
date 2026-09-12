//! The machine a session's files are on, as one handle.

use std::path::{Path, PathBuf};
use std::time::Instant;

use zdt_core::search::files::Walk;
use zdt_core::search::grep::{Cancel, Hit, Query};
use zdt_core::tree::{Entry, Filter, Reader};

use crate::error::HostError;
use crate::local::Local;
use crate::process::{Exec, Stdio};
use crate::remote::Remote;
use crate::request::{
    GitRequest, GitResponse, Output, ReadFile, Request, Resolved, Response, Stamp, Stat,
    TerminalSpec,
};
use crate::watch::Watching;

/// A stream that reads and writes, boxed.
pub type Stream = Box<dyn AgentStream>;

/// A connection to an agent daemon, wherever it runs.
pub trait AgentStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}

impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> AgentStream for T {}

/// The machine a session's files are on.
///
/// An enum and never a trait: every method is a plain `async fn`, whose future is `Send` because
/// both arms' are, and a local call is a direct call with nothing between.
#[derive(Clone)]
pub enum Machine {
    /// This machine.
    Local(Local),
    /// One at the far end of a connection.
    Remote(Remote),
}

impl Machine {
    /// This machine.
    #[must_use]
    pub fn local() -> Self {
        Self::Local(Local::new())
    }

    /// Whether the files are on this machine.
    #[must_use]
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    /// What to call the machine, for a message about it. Empty for this one.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Local(_) => String::new(),
            Self::Remote(remote) => remote.name().to_owned(),
        }
    }

    /// Asks, and waits for the answer.
    pub async fn call(&self, request: Request) -> Result<Response, HostError> {
        match self {
            Self::Local(local) => local.serve(request).await,
            Self::Remote(remote) => remote.call(request).await,
        }
    }

    /// The same, from a thread that may block.
    ///
    /// For a worker that is already off the interface thread, such as the one the tree runs on.
    pub fn call_blocking(&self, request: Request) -> Result<Response, HostError> {
        match self {
            Self::Local(local) => local.serve_now(request),
            Self::Remote(remote) => remote.call_blocking(request),
        }
    }

    // ---- Unary operations ------------------------------------------------------------------

    pub async fn resolve(&self, dir: &Path) -> Result<Resolved, HostError> {
        match self
            .call(Request::Resolve {
                dir: dir.to_path_buf(),
            })
            .await?
        {
            Response::Resolved(resolved) => Ok(resolved),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn read(&self, path: &Path, limit: Option<u64>) -> Result<ReadFile, HostError> {
        match self
            .call(Request::Read {
                path: path.to_path_buf(),
                limit,
            })
            .await?
        {
            Response::File(file) => Ok(file),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn write(&self, path: &Path, bytes: Vec<u8>) -> Result<(), HostError> {
        self.done(Request::Write {
            path: path.to_path_buf(),
            bytes: bytes.into(),
        })
        .await
    }

    pub async fn stat(&self, path: &Path) -> Result<Option<Stat>, HostError> {
        match self
            .call(Request::Stat {
                path: path.to_path_buf(),
            })
            .await?
        {
            Response::Stat(stat) => Ok(stat),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn stamp(&self, path: &Path) -> Result<Stamp, HostError> {
        match self
            .call(Request::Stamp {
                path: path.to_path_buf(),
            })
            .await?
        {
            Response::Stamp(stamp) => Ok(stamp),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn create(&self, path: &Path, directory: bool) -> Result<PathBuf, HostError> {
        self.path(Request::Create {
            path: path.to_path_buf(),
            directory,
        })
        .await
    }

    pub async fn remove(&self, path: &Path) -> Result<(), HostError> {
        self.done(Request::Remove {
            path: path.to_path_buf(),
        })
        .await
    }

    pub async fn rename(&self, from: &Path, to: &Path) -> Result<(), HostError> {
        self.done(Request::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })
        .await
    }

    pub async fn copy(&self, from: &Path, to: &Path) -> Result<(), HostError> {
        self.done(Request::Copy {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })
        .await
    }

    pub async fn free_name(&self, path: &Path) -> Result<PathBuf, HostError> {
        self.path(Request::FreeName {
            path: path.to_path_buf(),
        })
        .await
    }

    pub async fn make_dirs(&self, path: &Path) -> Result<(), HostError> {
        self.done(Request::MakeDirs {
            path: path.to_path_buf(),
        })
        .await
    }

    /// What is directly inside `dir`, or nothing when it is not a directory.
    pub async fn list(
        &self,
        root: &Path,
        dir: &Path,
        filter: Filter,
        fresh: bool,
    ) -> Result<Option<Vec<Entry>>, HostError> {
        match self
            .call(Request::List {
                root: root.to_path_buf(),
                dir: dir.to_path_buf(),
                filter,
                fresh,
            })
            .await?
        {
            Response::Entries(entries) => Ok(entries),
            other => Err(unexpected(&other)),
        }
    }

    /// The directories under each of `places`, for the sessionizer.
    pub async fn scan(
        &self,
        places: Vec<PathBuf>,
        depth: usize,
        hidden: bool,
    ) -> Result<Vec<PathBuf>, HostError> {
        match self
            .call(Request::Scan {
                places,
                depth,
                hidden,
            })
            .await?
        {
            Response::Paths(paths) => Ok(paths),
            other => Err(unexpected(&other)),
        }
    }

    /// Where a language server for `path` is rooted.
    pub async fn root_for(
        &self,
        path: &Path,
        project_root: &Path,
        markers: Vec<String>,
    ) -> Result<Option<PathBuf>, HostError> {
        match self
            .call(Request::RootFor {
                path: path.to_path_buf(),
                project_root: project_root.to_path_buf(),
                markers,
            })
            .await?
        {
            Response::Root(root) => Ok(root),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn git(&self, request: GitRequest) -> Result<GitResponse, HostError> {
        match self.call(Request::Git(request)).await? {
            Response::Git(answer) => Ok(answer),
            other => Err(unexpected(&other)),
        }
    }

    /// Runs `argv` in `cwd` and waits for it.
    pub async fn run(&self, argv: Vec<String>, cwd: &Path) -> Result<Output, HostError> {
        match self
            .call(Request::Run {
                argv,
                cwd: cwd.to_path_buf(),
            })
            .await?
        {
            Response::Output(output) => Ok(output),
            other => Err(unexpected(&other)),
        }
    }

    async fn done(&self, request: Request) -> Result<(), HostError> {
        match self.call(request).await? {
            Response::Done => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    async fn path(&self, request: Request) -> Result<PathBuf, HostError> {
        match self.call(request).await? {
            Response::Path(path) => Ok(path),
            other => Err(unexpected(&other)),
        }
    }

    // ---- Streams ---------------------------------------------------------------------------

    /// Watches `root`, and `dot_git` whole when there is one.
    pub async fn watch(&self, root: &Path, dot_git: Option<&Path>) -> Option<Watching> {
        match self {
            Self::Local(_) => crate::watch::watch_local(root, dot_git),
            Self::Remote(remote) => remote.watch(root, dot_git).await.ok(),
        }
    }

    /// Searches `root` for `query`, handing batches of hits over as they are found.
    pub async fn grep(
        &self,
        root: &Path,
        query: Query,
        cancel: Cancel,
    ) -> Result<tokio::sync::mpsc::Receiver<Vec<Hit>>, HostError> {
        match self {
            Self::Local(local) => Ok(local.grep(root, query, cancel)),
            Self::Remote(remote) => remote.grep(root, query, cancel).await,
        }
    }

    /// Walks `root`, handing batches of relative paths over.
    pub async fn walk(
        &self,
        root: &Path,
        options: Walk,
    ) -> Result<tokio::sync::mpsc::Receiver<Vec<String>>, HostError> {
        match self {
            Self::Local(local) => Ok(local.walk(root, options)),
            Self::Remote(remote) => remote.walk(root, options).await,
        }
    }

    /// The same, collected.
    pub async fn walk_all(&self, root: &Path, options: Walk) -> Result<Vec<String>, HostError> {
        let mut receiver = self.walk(root, options).await?;
        let mut found = Vec::new();
        while let Some(batch) = receiver.recv().await {
            found.extend(batch);
        }
        Ok(found)
    }

    /// Starts a program with its stdio piped.
    pub async fn spawn_process(&self, exec: &Exec) -> Result<Stdio, HostError> {
        match self {
            Self::Local(_) => crate::process::spawn_local(exec),
            Self::Remote(remote) => remote.spawn_process(exec).await,
        }
    }

    /// Starts a program behind a terminal at the far end. Nothing for this machine, whose
    /// terminals open a pseudo terminal of their own.
    #[must_use]
    pub fn open_terminal(&self, spec: TerminalSpec) -> Option<crate::remote::TerminalPipes> {
        match self {
            Self::Local(_) => None,
            Self::Remote(remote) => Some(remote.open_terminal(spec)),
        }
    }

    /// One try at reaching the agent daemon on the machine.
    ///
    /// The error is what to tell the person while there is no connection.
    pub async fn connect_agent(&self, last_spawn: &mut Option<Instant>) -> Result<Stream, String> {
        match self {
            Self::Local(_) => crate::agent::connect_local(last_spawn)
                .await
                .map(|stream| Box::new(stream) as Stream),
            Self::Remote(remote) => remote
                .connect_agent()
                .await
                .map_err(|error| error.to_string()),
        }
    }

    /// What reads directories for a tree rooted at `root`.
    #[must_use]
    pub fn tree_reader(&self, root: &Path) -> Box<dyn Reader> {
        match self {
            Self::Local(_) => Box::new(zdt_core::tree::LocalReader::new(root)),
            Self::Remote(remote) => Box::new(remote.tree_reader(root)),
        }
    }
}

/// The answer was not the shape the question has.
fn unexpected(answer: &Response) -> HostError {
    HostError::Refused(format!("an answer of the wrong shape: {answer:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>(_: &T) {}

    #[tokio::test]
    async fn every_future_is_send() {
        let machine = Machine::local();
        assert_send(&machine.read(Path::new("/x"), None));
        assert_send(&machine.git(GitRequest::Head {
            root: PathBuf::from("/x"),
        }));
        assert_send(&machine.walk(Path::new("/x"), Walk::default()));
        assert_send(&machine.watch(Path::new("/x"), None));
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("zdt-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).expect("made");
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("written");
        std::fs::write(root.join(".gitignore"), "target\n").expect("written");
        root
    }

    #[tokio::test]
    async fn a_file_round_trips() {
        let root = temp("files");
        let machine = Machine::local();
        let path = root.join("note.txt");
        machine
            .write(&path, b"hello\n".to_vec())
            .await
            .expect("written");
        let read = machine.read(&path, None).await.expect("read");
        assert_eq!(&*read.bytes, b"hello\n");
        let head = machine.read(&path, Some(2)).await.expect("read");
        assert_eq!(&*head.bytes, b"he");
        assert_eq!(head.len, 6);
        let stamp = machine.stamp(&path).await.expect("stamped");
        assert!(stamp.exists);
        assert_eq!(stamp.len, 6);
        assert!(
            machine
                .stat(&root.join("nowhere"))
                .await
                .expect("asked")
                .is_none()
        );
        assert!(
            machine
                .read(&root.join("nowhere"), None)
                .await
                .expect_err("missing")
                .is_not_found()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_listing_and_a_walk_agree() {
        let root = temp("list");
        let machine = Machine::local();
        let listed = machine
            .list(&root, &root, Filter::default(), false)
            .await
            .expect("listed")
            .expect("a directory");
        let names: Vec<&str> = listed.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["src"]);
        assert!(
            machine
                .list(&root, &root.join("src/main.rs"), Filter::default(), false)
                .await
                .expect("asked")
                .is_none()
        );
        let walked = machine
            .walk_all(&root, Walk::default())
            .await
            .expect("walked");
        assert_eq!(walked, ["src/main.rs"]);
        let resolved = machine.resolve(&root).await.expect("resolved");
        assert_eq!(resolved.root, std::fs::canonicalize(&root).expect("real"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_grep_streams_its_hits() {
        let root = temp("grep");
        let machine = Machine::local();
        let query = Query {
            pattern: "main".to_owned(),
            ..Query::default()
        };
        let mut hits = machine
            .grep(&root, query, Cancel::new())
            .await
            .expect("started");
        let mut found = Vec::new();
        while let Some(batch) = hits.recv().await {
            found.extend(batch);
        }
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "src/main.rs");
        let _ = std::fs::remove_dir_all(&root);
    }
}
