//! Listing directories, and the rules that decide what a listing shows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use zdt_core::tree::{Entry, Filter, Ignores, read_with};

/// The ignore rules of every tree that has asked, by its root.
///
/// Kept, so opening forty directories reads the chain above them once. Behind a lock, because
/// requests arrive from any thread.
#[derive(Default)]
pub struct IgnoreCache {
    by_root: Mutex<HashMap<PathBuf, Ignores>>,
}

impl IgnoreCache {
    /// What is directly inside `dir`, or nothing when it is not a directory.
    ///
    /// `fresh` reads the rules for `root` again first, which a `.gitignore` just written needs.
    pub fn list(&self, root: &Path, dir: &Path, filter: Filter, fresh: bool) -> Option<Vec<Entry>> {
        if !dir.is_dir() {
            return None;
        }
        let mut held = self
            .by_root
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if fresh {
            held.remove(root);
        }
        let ignores = held
            .entry(root.to_path_buf())
            .or_insert_with(|| Ignores::new(root));
        Some(read_with(dir, filter, ignores))
    }

    /// The same for many, under one hold of the rules.
    pub fn list_many(
        &self,
        root: &Path,
        dirs: &[PathBuf],
        filter: Filter,
    ) -> Vec<Option<Vec<Entry>>> {
        dirs.iter()
            .map(|dir| self.list(root, dir, filter, false))
            .collect()
    }
}

/// Every directory under each of `places`, no deeper than `depth`, sorted and deduplicated.
#[must_use]
pub fn scan(places: &[PathBuf], depth: usize, hidden: bool) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for place in places {
        found.extend(zdt_core::search::files::directories_within(
            place, depth, hidden,
        ));
    }
    found.sort_unstable();
    found.dedup();
    found
}
