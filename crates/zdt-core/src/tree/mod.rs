//! The file tree, as a flat list of rows.
//!
//! A tree drawn as a tree is a tree that cannot be virtualised, and a project with a node_modules
//! in it will have a hundred thousand rows in it the moment somebody expands the wrong directory.
//! So the shape is a tree and the drawing is a list: [`Tree::rows`] flattens what is expanded, and
//! the interface draws a window onto that.
//!
//! Directories are read when they are opened and remembered afterwards, so closing and reopening
//! one costs nothing. What `.gitignore` hides is hidden unless asked for, because a file tree that
//! shows `target/` is a file tree nobody can find anything in.
//!
//! Every entry carries what sets it apart, and [`Filter`] decides from that what is shown. Asked
//! for, a dotfile and an ignored directory come back with the rest and the interface draws them
//! faintly.

pub mod read;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::language::{self, FileType};
pub use crate::tree::read::{Ignores, read, read_with};

/// What sets an entry apart from an ordinary one.
///
/// Two independent facts. A dotfile that git also leaves out is both.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Standing {
    /// Whether its name begins with a dot.
    pub hidden: bool,
    /// Whether the ignore files leave it out.
    pub ignored: bool,
}

impl Standing {
    /// Whether anything sets it apart at all.
    #[must_use]
    pub const fn is_apart(self) -> bool {
        self.hidden || self.ignored
    }
}

/// One thing in a directory.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// Where it is.
    pub path: PathBuf,
    /// What it is called.
    pub name: String,
    /// Whether it is a directory.
    pub directory: bool,
    /// What sets it apart.
    pub standing: Standing,
}

impl Entry {
    /// What kind of thing it is, for its glyph and its grammar.
    #[must_use]
    pub fn file_type(&self) -> FileType {
        if self.directory {
            language::DIRECTORY
        } else {
            language::of(&self.path)
        }
    }
}

/// One row of the drawn list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    /// What it stands for.
    pub entry: Entry,
    /// How far in it is, counting the root as zero.
    pub depth: usize,
    /// Whether it is a directory that is open.
    pub expanded: bool,
}

/// What to show and what to leave out.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Filter {
    /// Whether to show what begins with a dot.
    pub hidden: bool,
    /// Whether to show what git ignores.
    pub ignored: bool,
}

impl Filter {
    /// Whether an entry with this standing is shown.
    ///
    /// Each thing that sets an entry apart needs its own permission, so a dotfile that git also
    /// leaves out appears once both are asked for.
    #[must_use]
    pub const fn keeps(self, standing: Standing) -> bool {
        (self.hidden || !standing.hidden) && (self.ignored || !standing.ignored)
    }
}

/// What reads a directory for the tree.
///
/// One trait, so the tree is the same over a directory on this machine and over one at the far
/// end of a connection. Every method blocks; the tree runs on a worker.
pub trait Reader: Send + 'static {
    /// What is directly inside `path`, or nothing when it is not a directory.
    fn read(&mut self, path: &Path, filter: Filter) -> Option<Vec<Entry>>;

    /// The same for many, in one trip where the reader has one to make.
    fn read_many(&mut self, paths: &[PathBuf], filter: Filter) -> Vec<Option<Vec<Entry>>> {
        paths.iter().map(|path| self.read(path, filter)).collect()
    }

    /// Forgets the ignore rules, so the next read reads them again.
    fn reset(&mut self) {}
}

/// A reader over this machine's filesystem.
pub struct LocalReader {
    root: PathBuf,
    ignores: Ignores,
}

impl LocalReader {
    /// A reader with the ignore rules rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            ignores: Ignores::new(&root),
            root,
        }
    }
}

impl Reader for LocalReader {
    fn read(&mut self, path: &Path, filter: Filter) -> Option<Vec<Entry>> {
        path.is_dir()
            .then(|| read_with(path, filter, &mut self.ignores))
    }

    fn reset(&mut self) {
        self.ignores = Ignores::new(&self.root);
    }
}

/// A reader that answers nothing, for a tree standing in for one that is away.
struct Nothing;

impl Reader for Nothing {
    fn read(&mut self, _: &Path, _: Filter) -> Option<Vec<Entry>> {
        None
    }
}

/// The tree.
pub struct Tree {
    root: PathBuf,
    filter: Filter,
    /// Which directories are open.
    expanded: BTreeSet<PathBuf>,
    /// What is in each directory that has been read.
    children: BTreeMap<PathBuf, Vec<Entry>>,
    /// What reads a directory.
    reader: Box<dyn Reader>,
}

impl std::fmt::Debug for Tree {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Tree")
            .field("root", &self.root)
            .field("filter", &self.filter)
            .field("expanded", &self.expanded)
            .finish_non_exhaustive()
    }
}

impl Tree {
    /// A tree over `root`, read through `reader`, with nothing open yet.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, filter: Filter, reader: Box<dyn Reader>) -> Self {
        Self {
            root: root.into(),
            filter,
            expanded: BTreeSet::new(),
            children: BTreeMap::new(),
            reader,
        }
    }

    /// A tree over a directory on this machine.
    #[must_use]
    pub fn local(root: impl Into<PathBuf>, filter: Filter) -> Self {
        let root = root.into();
        let reader = LocalReader::new(&root);
        Self::new(root, filter, Box::new(reader))
    }

    /// A tree that reads nothing, to stand in for one that is away on a worker.
    #[must_use]
    pub fn placeholder(root: impl Into<PathBuf>, filter: Filter) -> Self {
        Self::new(root, filter, Box::new(Nothing))
    }

    /// The directory it is rooted at.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// What it is showing and leaving out.
    #[must_use]
    pub fn filter(&self) -> Filter {
        self.filter
    }

    /// Changes what it shows, and forgets everything read under the old rule.
    ///
    /// The ignore files are kept: what they say did not change, only what is done about it.
    pub fn set_filter(&mut self, filter: Filter) {
        if self.filter != filter {
            self.filter = filter;
            self.children.clear();
        }
    }

    /// Whether `path` is a directory, as the rows that have been read say.
    ///
    /// Answered from what has been walked, and never from the filesystem. This is asked while a
    /// pointer moves, and one `stat` per frame is one too many.
    #[must_use]
    pub fn is_directory(&self, path: &Path) -> bool {
        if path == self.root {
            return true;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        self.children.get(parent).is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.path == path && entry.directory)
        })
    }

    /// Whether `path` is an open directory.
    #[must_use]
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains(path)
    }

    /// Opens `path`, reading it if it has not been read.
    ///
    /// Blocking. Called from a worker, because a directory on a network share can take as long as
    /// it likes.
    pub fn expand(&mut self, path: &Path) {
        if !self.children.contains_key(path) {
            let Some(entries) = self.reader.read(path, self.filter) else {
                return;
            };
            self.children.insert(path.to_path_buf(), entries);
        }
        self.expanded.insert(path.to_path_buf());
    }

    /// Every directory that is open, parents before children.
    ///
    /// A `BTreeSet` underneath, so the order is already the one [`expand`](Self::expand) needs:
    /// it only reads a directory it can already see.
    #[must_use]
    pub fn expanded(&self) -> Vec<PathBuf> {
        self.expanded.iter().cloned().collect()
    }

    /// Opens each of `paths`, in the order given.
    ///
    /// Blocking, and one hop rather than one per directory: expanding reads a directory, and
    /// forty of those on the interface thread is a frame nobody sees the end of. Paths that are
    /// no longer directories are skipped.
    pub fn restore_expanded(&mut self, paths: &[PathBuf]) {
        let unread: Vec<PathBuf> = paths
            .iter()
            .filter(|path| !self.children.contains_key(*path))
            .cloned()
            .collect();
        let read = self.reader.read_many(&unread, self.filter);
        for (path, entries) in unread.into_iter().zip(read) {
            if let Some(entries) = entries {
                self.children.insert(path, entries);
            }
        }
        for path in paths {
            if self.children.contains_key(path) {
                self.expanded.insert(path.clone());
            }
        }
    }

    /// Closes `path`. What was read stays read.
    pub fn collapse(&mut self, path: &Path) {
        self.expanded.remove(path);
    }

    /// Opens it if it is closed and closes it if it is open.
    pub fn toggle(&mut self, path: &Path) {
        if self.is_expanded(path) {
            self.collapse(path);
        } else {
            self.expand(path);
        }
    }

    /// Forgets what was read, keeping what is open, and reads it again.
    ///
    /// The ignore files are read again too, so a `.gitignore` that has just been written is the
    /// one that decides what shows.
    ///
    /// Blocking.
    pub fn refresh(&mut self) {
        self.reader.reset();
        self.children.clear();
        let open: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        let read = self.reader.read_many(&open, self.filter);
        for (path, entries) in open.into_iter().zip(read) {
            match entries {
                Some(entries) => {
                    self.children.insert(path, entries);
                }
                // It was a directory when it was opened and is not one now.
                None => {
                    self.expanded.remove(&path);
                }
            }
        }
    }

    /// Opens every directory on the way to `path`, so it can be shown.
    ///
    /// Blocking. What "reveal the current file" is.
    pub fn reveal(&mut self, path: &Path) {
        let Ok(inside) = path.strip_prefix(&self.root) else {
            return;
        };
        let mut walk = self.root.clone();
        self.expand(&walk.clone());
        for part in inside.components() {
            walk.push(part);
            if walk == path {
                break;
            }
            self.expand(&walk.clone());
        }
    }

    /// Every row, in the order they are drawn.
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.collect(&self.root, 0, &mut rows);
        rows
    }

    /// The rows under `directory`, and their children when it is open.
    fn collect(&self, directory: &Path, depth: usize, into: &mut Vec<Row>) {
        let Some(entries) = self.children.get(directory) else {
            return;
        };
        for entry in entries {
            let expanded = entry.directory && self.expanded.contains(&entry.path);
            into.push(Row {
                entry: entry.clone(),
                depth,
                expanded,
            });
            if expanded {
                self.collect(&entry.path, depth + 1, into);
            }
        }
    }

    /// Where `path` is in the drawn list, when it is in it.
    #[must_use]
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows().iter().position(|row| row.entry.path == path)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Filter, Standing, Tree};

    /// A small tree on disk: two directories, three files, one hidden, one ignored.
    fn sample(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("zdt-tree-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).expect("made");
        std::fs::create_dir_all(root.join("target")).expect("made");
        std::fs::write(root.join("Cargo.toml"), "").expect("written");
        std::fs::write(root.join(".gitignore"), "target\n").expect("written");
        std::fs::write(root.join("src/main.rs"), "").expect("written");
        std::fs::write(root.join("src/lib.rs"), "").expect("written");
        std::fs::write(root.join("target/debug"), "").expect("written");
        root
    }

    #[test]
    fn each_thing_that_sets_an_entry_apart_needs_its_own_permission() {
        let apart = Standing {
            hidden: true,
            ignored: true,
        };
        let hidden = Standing {
            hidden: true,
            ignored: false,
        };
        let plain = Standing::default();

        assert!(Filter::default().keeps(plain));
        assert!(!Filter::default().keeps(hidden));
        assert!(
            !Filter {
                hidden: true,
                ignored: false
            }
            .keeps(apart)
        );
        assert!(
            Filter {
                hidden: true,
                ignored: true
            }
            .keeps(apart)
        );
    }

    #[test]
    fn a_closed_tree_has_only_what_is_open() {
        let root = sample("closed");
        let mut tree = Tree::local(&root, Filter::default());
        assert!(tree.rows().is_empty(), "nothing has been opened");

        tree.expand(&root);
        let names: Vec<String> = tree.rows().into_iter().map(|row| row.entry.name).collect();
        assert_eq!(names, ["src", "Cargo.toml"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn opening_a_directory_puts_its_children_under_it() {
        let root = sample("children");
        let mut tree = Tree::local(&root, Filter::default());
        tree.expand(&root);
        tree.expand(&root.join("src"));

        let rows = tree.rows();
        let described: Vec<(String, usize)> = rows
            .iter()
            .map(|row| (row.entry.name.clone(), row.depth))
            .collect();
        assert_eq!(
            described,
            [
                ("src".to_owned(), 0),
                ("lib.rs".to_owned(), 1),
                ("main.rs".to_owned(), 1),
                ("Cargo.toml".to_owned(), 0),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn closing_a_directory_hides_its_children_and_keeps_what_was_read() {
        let root = sample("closing");
        let mut tree = Tree::local(&root, Filter::default());
        tree.expand(&root);
        tree.expand(&root.join("src"));
        tree.collapse(&root.join("src"));

        assert_eq!(tree.rows().len(), 2);
        assert!(!tree.is_expanded(&root.join("src")));
        // Reopening costs nothing, because what was read is still there.
        tree.toggle(&root.join("src"));
        assert_eq!(tree.rows().len(), 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn revealing_a_file_opens_the_way_to_it() {
        let root = sample("reveal");
        let mut tree = Tree::local(&root, Filter::default());
        tree.reveal(&root.join("src/main.rs"));

        assert!(tree.is_expanded(&root.join("src")));
        let at = tree
            .index_of(&root.join("src/main.rs"))
            .expect("it is in the list");
        assert_eq!(tree.rows()[at].entry.name, "main.rs");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn revealing_something_outside_the_project_does_nothing() {
        let root = sample("outside");
        let mut tree = Tree::local(&root, Filter::default());
        tree.reveal(std::path::Path::new("/etc/hosts"));
        assert!(tree.rows().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn changing_what_is_shown_reads_everything_again() {
        let root = sample("filter");
        let mut tree = Tree::local(&root, Filter::default());
        tree.expand(&root);
        assert_eq!(tree.rows().len(), 2);

        tree.set_filter(Filter {
            hidden: true,
            ignored: true,
        });
        // The rows are gone until what is open is read again, which is what refresh is for.
        tree.refresh();
        assert!(tree.rows().len() > 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_directory_that_has_become_a_file_stops_being_open() {
        let root = sample("became");
        let mut tree = Tree::local(&root, Filter::default());
        tree.expand(&root);
        tree.expand(&root.join("src"));

        std::fs::remove_dir_all(root.join("src")).expect("removed");
        std::fs::write(root.join("src"), "now a file").expect("written");
        tree.refresh();

        assert!(!tree.is_expanded(&root.join("src")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rule_written_after_the_tree_was_read_decides_what_shows() {
        // What `tree.ignore` leans on: the rules are read again, so the row it named greys out.
        let root = sample("rewritten");
        let mut tree = Tree::local(&root, Filter::default());
        tree.expand(&root);
        assert!(tree.rows().iter().any(|row| row.entry.name == "src"));

        std::fs::write(root.join(".gitignore"), "target\nsrc\n").expect("written");
        tree.refresh();

        assert!(!tree.rows().iter().any(|row| row.entry.name == "src"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
