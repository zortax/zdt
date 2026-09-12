//! What is asked of a machine, and what it answers.
//!
//! One request and one response per operation, so the same pair serves the in-process machine
//! and the wire. Every struct takes defaults, so a field added later reads on an older peer.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zdt_core::Project;
use zdt_core::tree::{Entry, Filter};

use crate::bytes::Bytes;

/// What the editor asks a machine to do, and waits for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    /// What a directory is: its roots, its repository, and the machine around it.
    Resolve { dir: PathBuf },
    /// A file's bytes, the first `limit` of them when given.
    Read { path: PathBuf, limit: Option<u64> },
    /// Writes a file whole, atomically.
    Write { path: PathBuf, bytes: Bytes },
    /// What is at a path, or nothing.
    Stat { path: PathBuf },
    /// A file's size, time and hash, without its bytes.
    Stamp { path: PathBuf },
    /// Makes a file or a directory, and every directory above it.
    Create { path: PathBuf, directory: bool },
    /// Removes a file, or a directory and everything in it.
    Remove { path: PathBuf },
    /// Moves something.
    Rename { from: PathBuf, to: PathBuf },
    /// Copies something.
    Copy { from: PathBuf, to: PathBuf },
    /// A name beside `path` that nothing holds.
    FreeName { path: PathBuf },
    /// Makes a directory and every directory above it.
    MakeDirs { path: PathBuf },
    /// What is directly inside `dir`, with the ignore rules of the tree at `root`.
    List {
        root: PathBuf,
        dir: PathBuf,
        filter: Filter,
        /// Whether to read the ignore rules again first.
        fresh: bool,
    },
    /// The same for many directories.
    ListMany {
        root: PathBuf,
        dirs: Vec<PathBuf>,
        filter: Filter,
    },
    /// The directories under each of `places`, for the sessionizer.
    Scan {
        places: Vec<PathBuf>,
        depth: usize,
        hidden: bool,
    },
    /// Where a language server for `path` is rooted.
    RootFor {
        path: PathBuf,
        project_root: PathBuf,
        markers: Vec<String>,
    },
    /// Something about the repository.
    Git(GitRequest),
    /// Runs a program and waits for it.
    Run { argv: Vec<String>, cwd: PathBuf },
    /// Walks a watched project again, so new directories are watched.
    WatchSync { channel: u32 },
}

/// What a machine answers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Response {
    Resolved(Resolved),
    File(ReadFile),
    Done,
    Stat(Option<Stat>),
    Stamp(Stamp),
    Path(PathBuf),
    Entries(Option<Vec<Entry>>),
    Listings(Vec<Option<Vec<Entry>>>),
    Paths(Vec<PathBuf>),
    Root(Option<PathBuf>),
    Git(GitResponse),
    Output(Output),
}

/// What a directory is, as the machine sees it.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Resolved {
    /// The directory, canonical.
    pub root: PathBuf,
    /// The directory the servers and the repository are rooted at.
    pub tooling_root: PathBuf,
    /// Where the repository keeps its own files, when the directory is in one.
    pub dot_git: Option<PathBuf>,
    /// Which branch is checked out, when there is one.
    pub git_branch: Option<String>,
    /// The home directory on that machine.
    pub home: PathBuf,
    /// The login shell there.
    pub shell: String,
    /// What the machine is built as.
    pub triple: String,
}

impl Resolved {
    /// The project the two roots make.
    #[must_use]
    pub fn project(&self) -> Project {
        Project::resolved(self.root.clone(), self.tooling_root.clone())
    }

    /// Whether the directory is in a repository.
    #[must_use]
    pub fn is_repository(&self) -> bool {
        self.dot_git.is_some()
    }
}

/// A file, read.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadFile {
    /// Its bytes, or the first of them when a limit was asked for.
    pub bytes: Bytes,
    /// When it was last written, in milliseconds since the epoch.
    pub mtime_ms: u64,
    /// How large the whole file is.
    pub len: u64,
}

/// What is at a path.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stat {
    /// Whether it is a directory.
    pub directory: bool,
    /// How large it is.
    pub len: u64,
    /// When it was last written, in milliseconds since the epoch.
    pub mtime_ms: u64,
}

/// A file's fingerprint, without its bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stamp {
    /// Whether there is a file at all.
    pub exists: bool,
    /// How large it is.
    pub len: u64,
    /// When it was last written, in milliseconds since the epoch.
    pub mtime_ms: u64,
    /// A hash of its bytes.
    pub hash: u64,
}

/// What a program that was run left behind.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    /// Its exit code, when it returned one.
    pub status: Option<i32>,
    /// What it wrote.
    pub stdout: Bytes,
    /// What it complained.
    pub stderr: Bytes,
}

impl Output {
    /// Whether it returned success.
    #[must_use]
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    /// The first non-empty line it complained, or `fallback`.
    #[must_use]
    pub fn first_complaint(&self, fallback: &str) -> String {
        String::from_utf8_lossy(&self.stderr)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    }
}

/// What the tree can do to a row through git.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum TreeVerb {
    Stage,
    Unstage,
    Discard,
    Untrack,
    Ignore,
}

/// One row of the tree, for [`GitRequest::TreeAct`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TreeTarget {
    /// Where it is.
    pub path: PathBuf,
    /// Whether it is a directory, which decides the shape of an ignore rule.
    pub directory: bool,
}

/// Something asked of the repository at `root`.
///
/// `root` is the directory the repository is looked for at. A path written as a `String` is one
/// git names, from the top of the working tree.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum GitRequest {
    /// The status, the first page of history, the branches and the head, in one open.
    Overview {
        root: PathBuf,
        page: usize,
    },
    Status {
        root: PathBuf,
    },
    Head {
        root: PathBuf,
    },
    Branches {
        root: PathBuf,
    },
    Log {
        root: PathBuf,
        start: Option<String>,
        limit: usize,
    },
    /// The gutter's hunks for one file.
    Hunks {
        path: PathBuf,
    },
    DiffWorktree {
        root: PathBuf,
        path: String,
    },
    DiffStaged {
        root: PathBuf,
        path: String,
    },
    DiffCommit {
        root: PathBuf,
        revision: String,
    },
    StageFiles {
        root: PathBuf,
        paths: Vec<String>,
    },
    UnstageFiles {
        root: PathBuf,
        paths: Vec<String>,
    },
    DiscardFiles {
        root: PathBuf,
        paths: Vec<String>,
    },
    StageHunks {
        root: PathBuf,
        path: String,
        hunks: Vec<zdt_git::DiffHunk>,
    },
    UnstageHunks {
        root: PathBuf,
        path: String,
        hunks: Vec<zdt_git::DiffHunk>,
    },
    DiscardHunks {
        root: PathBuf,
        path: String,
        hunks: Vec<zdt_git::DiffHunk>,
    },
    Untrack {
        root: PathBuf,
        path: String,
    },
    Ignore {
        root: PathBuf,
        path: String,
        kind: zdt_git::ignore::Kind,
    },
    /// Stages or unstages the hunk covering `line` of `path`, counting from zero.
    StageHunkAt {
        root: PathBuf,
        path: PathBuf,
        line: usize,
        staging: bool,
    },
    /// Does `verb` to every changed path each target stands for.
    TreeAct {
        root: PathBuf,
        verb: TreeVerb,
        targets: Vec<TreeTarget>,
    },
    Commit {
        root: PathBuf,
        message: String,
        amend: bool,
    },
    /// What changed between two checkpoint refs.
    CheckpointChanges {
        root: PathBuf,
        old: String,
        new: String,
    },
}

/// What the repository answered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum GitResponse {
    Overview {
        entries: Vec<zdt_git::Entry>,
        commits: Vec<zdt_git::Commit>,
        branches: Vec<zdt_git::Branch>,
        head: Option<zdt_git::Head>,
    },
    Entries(Vec<zdt_git::Entry>),
    Head(Option<zdt_git::Head>),
    Branches(Vec<zdt_git::Branch>),
    Commits(Vec<zdt_git::Commit>),
    Hunks(Vec<zdt_git::Hunk>),
    Diff(zdt_git::FileDiff),
    Diffs(Vec<zdt_git::FileDiff>),
    Done,
    /// Whether a hunk covered the line.
    Found(bool),
    /// How many paths were acted on.
    Acted(usize),
    /// A commit's identifier.
    Id(String),
}

/// A program to run behind a terminal.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSpec {
    /// The program and its arguments. Empty means the login shell.
    pub argv: Vec<String>,
    /// Where it starts.
    pub cwd: PathBuf,
    /// What to add to its environment.
    pub env: BTreeMap<String, String>,
    /// How wide the grid is.
    pub columns: u16,
    /// How tall.
    pub lines: u16,
}

/// A new size for a terminal.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Resize {
    pub columns: u16,
    pub lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

/// How a program behind a terminal ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_round_trips_through_json() {
        let request = Request::Git(GitRequest::StageHunkAt {
            root: PathBuf::from("/x"),
            path: PathBuf::from("/x/a.rs"),
            line: 3,
            staging: true,
        });
        let text = serde_json::to_string(&request).expect("it encodes");
        let back: Request = serde_json::from_str(&text).expect("it decodes");
        assert!(matches!(
            back,
            Request::Git(GitRequest::StageHunkAt { line: 3, .. })
        ));
    }

    #[test]
    fn a_field_a_later_release_added_reads_on_an_older_peer() {
        let text = r#"{"root":"/x","tooling_root":"/x","colour":"blue"}"#;
        let back: Resolved = serde_json::from_str(text).expect("it decodes");
        assert_eq!(back.root, PathBuf::from("/x"));
    }
}
