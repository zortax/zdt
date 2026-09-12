//! Where a session is kept, and how it gets there and back.
//!
//! One directory per session, named after the directory it is for so that a person can see at a
//! glance which is which, and hashed so that two projects called `src` are two sessions.
//!
//! ```text
//! <state>/sessions/zdt-9f2c1a4b3d5e6f70/
//!     session.msgpack       the manifest
//!     buffers/0007.msgpack  one buffer's text and undo history
//! ```
//!
//! # Write order
//!
//! Blobs first, the manifest last. A crash then leaves orphan blobs — garbage, and pruned — and
//! never a manifest pointing at files that are not there. Every blob is named in the manifest
//! with its length and its hash, so one that is missing, short or wrong is skipped and that
//! buffer opens from disk with no history. One bad file never fails a whole restore.

use std::path::{Path, PathBuf};

use zdt_core::state::{self, State, StateError};

use crate::session::SessionKey;
use crate::session::schema::{BufferContent, ContentRef, FORMAT, Snapshot};

/// The most sessions kept on disk.
const KEEP: usize = 100;

/// And how long one is kept after it was last written, in milliseconds.
const KEEP_MS: u64 = 90 * 24 * 60 * 60 * 1000;

/// What the session for `key` is kept in.
///
/// The last two components, sanitised, so a person can read the directory listing, with the
/// machine's name in front for a directory elsewhere; and a hash of the whole key, which is what
/// actually tells two of them apart. The same directory on two machines is two sessions.
#[must_use]
pub fn name_for(key: &SessionKey) -> String {
    let text = key.to_string();
    let path = key.path().to_string_lossy();
    let mut slug: String = path
        .rsplit(['/', '\\'])
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("-");
    if let Some(host) = key.host() {
        slug = format!("{host}-{slug}");
    }
    let slug: String = slug
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let slug = slug.trim_matches('_');
    let hash = state::stable_hash(text.as_bytes());
    if slug.is_empty() {
        format!("session-{hash:016x}")
    } else {
        format!("{slug}-{hash:016x}")
    }
}

/// Where the session for `key` is.
#[must_use]
pub fn directory_for(state: &State, key: &SessionKey) -> PathBuf {
    state.sessions().join(name_for(key))
}

/// The manifest inside a session's directory.
#[must_use]
pub fn manifest_in(directory: &Path) -> PathBuf {
    directory.join("session.msgpack")
}

/// What a buffer's blob is called.
#[must_use]
pub fn blob_name(index: usize) -> String {
    format!("buffers/{index:04}.msgpack")
}

/// Reads the session for `root`, when there is one that this release can read.
///
/// Answers nothing rather than an error: a session is a convenience, and one that will not read
/// must never stop the editor opening. What went wrong is logged.
#[must_use]
pub fn read(state: &State, key: &SessionKey) -> Option<Snapshot> {
    let path = manifest_in(&directory_for(state, key));
    let bytes = std::fs::read(&path).ok()?;
    let snapshot: Snapshot = match rmp_serde::from_slice(&bytes) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::warn!("{}: not a session ({error})", path.display());
            return None;
        }
    };
    if snapshot.format > FORMAT {
        tracing::warn!(
            "{}: written by a later zdt (format {}); ignoring it",
            path.display(),
            snapshot.format,
        );
        return None;
    }
    Some(snapshot)
}

/// Reads one buffer's blob, checking it against what the manifest said it would be.
///
/// A blob that is missing, the wrong length or the wrong hash is skipped. That buffer opens from
/// disk with no history, which is a worse session and not a broken one.
#[must_use]
pub fn read_blob(directory: &Path, reference: &ContentRef) -> Option<BufferContent> {
    let path = directory.join(&reference.file);
    let bytes = std::fs::read(&path).ok()?;
    if bytes.len() as u64 != reference.bytes || state::stable_hash(&bytes) != reference.hash {
        tracing::warn!("{}: not what the session said it was", path.display());
        return None;
    }
    match rmp_serde::from_slice::<BufferContent>(&bytes) {
        Ok(content) if content.format <= FORMAT => Some(content),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!("{}: will not read ({error})", path.display());
            None
        }
    }
}

/// Writes one buffer's blob, and answers how to find it again.
///
/// # Errors
///
/// When the bytes cannot be written.
pub fn write_blob(
    directory: &Path,
    index: usize,
    content: &BufferContent,
) -> Result<ContentRef, StateError> {
    let file = blob_name(index);
    let bytes = rmp_serde::to_vec_named(content).map_err(|error| StateError::Malformed {
        path: directory.join(&file),
        reason: error.to_string(),
    })?;
    state::write_atomically(&directory.join(&file), &bytes)?;
    Ok(ContentRef {
        file,
        bytes: bytes.len() as u64,
        hash: state::stable_hash(&bytes),
    })
}

/// Writes the manifest. Call this after every blob it names.
///
/// # Errors
///
/// When the bytes cannot be written.
pub fn write_manifest(directory: &Path, snapshot: &Snapshot) -> Result<(), StateError> {
    let path = manifest_in(directory);
    let bytes = rmp_serde::to_vec_named(snapshot).map_err(|error| StateError::Malformed {
        path: path.clone(),
        reason: error.to_string(),
    })?;
    state::write_atomically(&path, &bytes)
}

/// Removes blobs in `directory` that `keeping` does not name.
///
/// What a save does after the manifest lands: the old numbered files are only reachable through
/// the manifest, and the manifest no longer names them.
pub fn sweep_blobs(directory: &Path, keeping: &[String]) {
    let Ok(entries) = std::fs::read_dir(directory.join("buffers")) else {
        return;
    };
    for entry in entries.flatten() {
        let name = format!("buffers/{}", entry.file_name().to_string_lossy());
        if !keeping.iter().any(|held| held == &name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    state::sweep_unfinished(directory);
}

/// Copies the session for `base` into the slot for `root`, rewriting every path underneath.
///
/// What a fresh worktree thread starts from: the base project's buffers, splits, scroll and
/// tree, aimed at the worktree's checkout. Paths outside the base stay as they are. Blobs are
/// copied first and the manifest last, like every write. Nothing happens when the base has no
/// session or `root` already has one, and `false` says so.
pub fn clone_into(state: &State, base: &SessionKey, root: &SessionKey) -> bool {
    if base.host() != root.host() {
        return false;
    }
    if read(state, root).is_some() {
        return false;
    }
    let Some(mut snapshot) = read(state, base) else {
        return false;
    };
    let from = directory_for(state, base);
    let to = directory_for(state, root);

    // The blobs, verbatim: their names and hashes hold, only the manifest's paths move.
    for buffer in &snapshot.buffers {
        let Some(content) = &buffer.content else {
            continue;
        };
        let target = to.join(&content.file);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // A blob that does not copy is a buffer that opens from disk with no history, never a
        // broken session.
        let _ = std::fs::copy(from.join(&content.file), target);
    }

    rebase(&mut snapshot, base.path(), root.path());
    snapshot.host = root.host().map(|host| host.0.clone()).unwrap_or_default();
    snapshot.written_at_ms = state::now_ms();
    write_manifest(&to, &snapshot).is_ok()
}

/// Aims every path in `snapshot` that sits under `base` at `root` instead.
fn rebase(snapshot: &mut Snapshot, base: &Path, root: &Path) {
    let move_path = |path: &mut PathBuf| {
        if let Ok(rest) = path.strip_prefix(base) {
            *path = root.join(rest);
        }
    };
    snapshot.root = root.to_path_buf();
    for buffer in &mut snapshot.buffers {
        if let Some(path) = &mut buffer.path {
            move_path(path);
        }
        if let Some(terminal) = &mut buffer.terminal
            && let Some(directory) = &mut terminal.directory
        {
            move_path(directory);
        }
    }
    for path in &mut snapshot.tree.expanded {
        move_path(path);
    }
    if let Some(path) = &mut snapshot.tree.at {
        move_path(path);
    }
    for path in &mut snapshot.tree.marked {
        move_path(path);
    }
    for path in &mut snapshot.recent {
        move_path(path);
    }
}

/// Takes the session for `root` away.
///
/// # Errors
///
/// When the directory is there and will not go.
pub fn delete(state: &State, key: &SessionKey) -> Result<(), StateError> {
    let directory = directory_for(state, key);
    match std::fs::remove_dir_all(&directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StateError::Io {
            path: directory,
            source,
        }),
    }
}

/// One session on disk, as a listing sees it.
#[derive(Clone, Debug)]
pub struct Kept {
    /// Which directory it is for, and where.
    pub key: SessionKey,
    /// Which directory it is for.
    pub root: PathBuf,
    /// When it was last written, in milliseconds since the epoch.
    pub written_at_ms: u64,
    /// How many buffers were open in it.
    pub buffers: usize,
}

/// Every session written down, most recently written first.
///
/// Blocking. Called on a worker.
#[must_use]
pub fn list(state: &State) -> Vec<Kept> {
    let Ok(entries) = std::fs::read_dir(state.sessions()) else {
        return Vec::new();
    };
    let mut found: Vec<Kept> = entries
        .flatten()
        .filter_map(|entry| {
            let bytes = std::fs::read(manifest_in(&entry.path())).ok()?;
            let snapshot: Snapshot = rmp_serde::from_slice(&bytes).ok()?;
            Some(Kept {
                key: snapshot.key(),
                root: snapshot.root,
                written_at_ms: snapshot.written_at_ms,
                buffers: snapshot.buffers.len(),
            })
        })
        .collect();
    found.sort_unstable_by_key(|kept| std::cmp::Reverse(kept.written_at_ms));
    found
}

/// Removes sessions whose directory is gone, and then the oldest of what is left.
///
/// Blocking, and called once at startup on a worker. `keeping` is never pruned however old it is:
/// it is the session being opened.
pub fn prune(state: &State, keeping: &SessionKey) {
    let Ok(entries) = std::fs::read_dir(state.sessions()) else {
        return;
    };
    let now = state::now_ms();
    let mut alive: Vec<(u64, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let held = entry.path();
        let Some(snapshot) = std::fs::read(manifest_in(&held))
            .ok()
            .and_then(|bytes| rmp_serde::from_slice::<Snapshot>(&bytes).ok())
        else {
            // Not a session at all: a directory somebody made, or one whose manifest never
            // landed. Left alone rather than removed, because this is not its owner.
            continue;
        };
        if snapshot.key() == *keeping {
            continue;
        }
        // A directory on another machine cannot be looked for from here: those go by age alone.
        let gone = snapshot.host.is_empty() && !snapshot.root.is_dir();
        let stale = gone || now.saturating_sub(snapshot.written_at_ms) > KEEP_MS;
        if stale {
            let _ = std::fs::remove_dir_all(&held);
        } else {
            alive.push((snapshot.written_at_ms, held));
        }
    }

    if alive.len() > KEEP {
        alive.sort_unstable_by_key(|(when, _)| *when);
        for (_, held) in alive.iter().take(alive.len() - KEEP) {
            let _ = std::fs::remove_dir_all(held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::schema::BufferSnapshot;

    /// The key for a directory on this machine, as the tests name one.
    fn key(root: &Path) -> SessionKey {
        SessionKey::Local(root.to_path_buf())
    }

    fn temporary(name: &str) -> State {
        let root = std::env::temp_dir().join(format!(
            "zdt-store-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the directory is made");
        State::at(root)
    }

    fn snapshot(root: &Path, when: u64) -> Snapshot {
        Snapshot {
            format: FORMAT,
            written_at_ms: when,
            root: root.to_path_buf(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn two_projects_with_the_same_name_are_two_sessions() {
        let one = name_for(&SessionKey::Local(PathBuf::from("/home/someone/work/src")));
        let two = name_for(&SessionKey::Local(PathBuf::from("/home/someone/other/src")));
        assert_ne!(one, two);
        // And both are readable at a glance.
        assert!(one.starts_with("work-src-"));
        assert!(two.starts_with("other-src-"));
    }

    #[test]
    fn a_name_is_the_same_answer_every_time() {
        // A session written by one release has to be found by the next.
        assert_eq!(
            name_for(&SessionKey::Local(PathBuf::from("/home/someone/work"))),
            name_for(&SessionKey::Local(PathBuf::from("/home/someone/work"))),
        );
    }

    #[test]
    fn a_local_name_is_what_it_always_was() {
        // Pinned: a session written by a release before machines had names is found by this one.
        assert_eq!(
            name_for(&key(Path::new("/home/someone/work"))),
            "someone-work-55ba5f840366a27a"
        );
    }

    #[test]
    fn the_same_directory_on_another_machine_is_another_session() {
        let here = name_for(&key(Path::new("/home/someone/work")));
        let there = name_for(&SessionKey::Remote {
            host: crate::session::HostName("box".to_owned()),
            path: PathBuf::from("/home/someone/work"),
        });
        assert_ne!(here, there);
        assert!(there.starts_with("box-someone-work-"));
    }

    #[test]
    fn a_session_on_another_machine_is_pruned_by_age_alone() {
        let state = temporary("remote");
        let there = SessionKey::Remote {
            host: crate::session::HostName("box".to_owned()),
            path: PathBuf::from("/nowhere/on/this/machine"),
        };
        let mut held = snapshot(there.path(), state::now_ms());
        held.host = "box".to_owned();
        write_manifest(&directory_for(&state, &there), &held).expect("it writes");
        prune(&state, &key(Path::new("/somewhere/else")));
        assert!(read(&state, &there).is_some());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn an_awkward_name_still_makes_a_directory() {
        let name = name_for(&SessionKey::Local(PathBuf::from("/tmp/what a name!/x y")));
        assert!(!name.contains(' '));
        assert!(!name.contains('!'));
        assert!(!name.contains('/'));
    }

    #[test]
    fn a_session_that_was_never_written_reads_as_nothing() {
        let state = temporary("absent");
        assert!(read(&state, &SessionKey::Local(PathBuf::from("/nowhere"))).is_none());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_written_session_reads_back() {
        let state = temporary("roundtrip");
        let root = Path::new("/home/someone/work");
        let directory = directory_for(&state, &key(root));

        let mut held = snapshot(root, 1234);
        held.buffers.push(BufferSnapshot::default());
        write_manifest(&directory, &held).expect("it writes");

        let back = read(&state, &key(root)).expect("it reads");
        assert_eq!(back.root, root);
        assert_eq!(back.written_at_ms, 1234);
        assert_eq!(back.buffers.len(), 1);
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_session_from_a_later_release_is_ignored_rather_than_guessed_at() {
        let state = temporary("future");
        let root = Path::new("/home/someone/work");
        let mut held = snapshot(root, 1);
        held.format = FORMAT + 1;
        write_manifest(&directory_for(&state, &key(root)), &held).expect("it writes");

        assert!(read(&state, &key(root)).is_none());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_blob_that_does_not_match_the_manifest_is_skipped() {
        // Which is what a half-written or truncated file looks like.
        let state = temporary("blob");
        let directory = directory_for(&state, &key(Path::new("/home/someone/work")));
        let content = BufferContent {
            format: FORMAT,
            text: Some("hello".to_owned()),
            ..BufferContent::default()
        };
        let mut reference = write_blob(&directory, 7, &content).expect("it writes");
        assert!(read_blob(&directory, &reference).is_some());

        reference.hash ^= 1;
        assert!(read_blob(&directory, &reference).is_none());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_blob_the_manifest_no_longer_names_is_swept_away() {
        let state = temporary("sweep");
        let directory = directory_for(&state, &key(Path::new("/home/someone/work")));
        let content = BufferContent::default();
        let kept = write_blob(&directory, 1, &content).expect("it writes");
        let gone = write_blob(&directory, 2, &content).expect("it writes");

        sweep_blobs(&directory, std::slice::from_ref(&kept.file));
        assert!(directory.join(&kept.file).exists());
        assert!(!directory.join(&gone.file).exists());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_session_whose_directory_is_gone_is_pruned() {
        let state = temporary("prune");
        let gone = state.root.join("was-here");
        write_manifest(
            &directory_for(&state, &key(&gone)),
            &snapshot(&gone, state::now_ms()),
        )
        .expect("it writes");
        assert!(read(&state, &key(&gone)).is_some());

        prune(&state, &key(Path::new("/somewhere/else")));
        assert!(read(&state, &key(&gone)).is_none());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn the_session_being_opened_is_never_pruned() {
        let state = temporary("keeping");
        // A directory that is not there, which would otherwise be pruned at once.
        let opening = state.root.join("not-there");
        write_manifest(
            &directory_for(&state, &key(&opening)),
            &snapshot(&opening, state::now_ms()),
        )
        .expect("it writes");

        prune(&state, &key(&opening));
        assert!(read(&state, &key(&opening)).is_some());
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_clone_moves_every_path_under_the_base_and_leaves_the_rest() {
        let state = temporary("clone");
        let base = Path::new("/home/someone/work");
        let root = Path::new("/state/worktrees/work/zdt-1234");

        let mut held = snapshot(base, 10);
        held.buffers.push(BufferSnapshot {
            path: Some(base.join("src/main.rs")),
            ..BufferSnapshot::default()
        });
        held.buffers.push(BufferSnapshot {
            path: Some(PathBuf::from("/etc/hosts")),
            ..BufferSnapshot::default()
        });
        held.tree.expanded.push(base.join("src"));
        held.tree.at = Some(base.join("src/main.rs"));
        held.recent.push(base.join("README.md"));
        write_manifest(&directory_for(&state, &key(base)), &held).expect("it writes");

        assert!(clone_into(&state, &key(base), &key(root)));
        let back = read(&state, &key(root)).expect("the clone reads");
        assert_eq!(back.root, root);
        assert_eq!(
            back.buffers[0].path.as_deref(),
            Some(&*root.join("src/main.rs"))
        );
        assert_eq!(
            back.buffers[1].path.as_deref(),
            Some(Path::new("/etc/hosts")),
            "a path outside the base stays"
        );
        assert_eq!(back.tree.expanded[0], root.join("src"));
        assert_eq!(back.recent[0], root.join("README.md"));
        // And the base is untouched.
        assert_eq!(read(&state, &key(base)).expect("it reads").root, base);
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_clone_copies_the_blobs_and_never_clobbers_an_existing_session() {
        let state = temporary("clone-blobs");
        let base = Path::new("/home/someone/work");
        let root = Path::new("/state/worktrees/work/zdt-5678");

        let directory = directory_for(&state, &key(base));
        let content = BufferContent {
            format: FORMAT,
            text: Some("dirty text".to_owned()),
            ..BufferContent::default()
        };
        let reference = write_blob(&directory, 0, &content).expect("it writes");
        let mut held = snapshot(base, 10);
        held.buffers.push(BufferSnapshot {
            path: Some(base.join("a.txt")),
            content: Some(reference.clone()),
            ..BufferSnapshot::default()
        });
        write_manifest(&directory, &held).expect("it writes");

        assert!(clone_into(&state, &key(base), &key(root)));
        let cloned = read(&state, &key(root)).expect("it reads");
        let blob = cloned.buffers[0].content.as_ref().expect("the ref is kept");
        let back = read_blob(&directory_for(&state, &key(root)), blob).expect("the blob copied");
        assert_eq!(back.text.as_deref(), Some("dirty text"));

        // A second clone finds the slot taken and does nothing.
        assert!(!clone_into(&state, &key(base), &key(root)));
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_clone_from_nowhere_is_nothing() {
        let state = temporary("clone-absent");
        assert!(!clone_into(
            &state,
            &key(Path::new("/never/was")),
            &key(Path::new("/never/will-be")),
        ));
        let _ = std::fs::remove_dir_all(&state.root);
    }

    #[test]
    fn a_listing_puts_the_most_recent_first() {
        let state = temporary("list");
        for (name, when) in [("old", 10), ("new", 30), ("middle", 20)] {
            let root = state.root.join(name);
            std::fs::create_dir_all(&root).expect("the directory is made");
            write_manifest(&directory_for(&state, &key(&root)), &snapshot(&root, when))
                .expect("it writes");
        }
        let listed = list(&state);
        let names: Vec<String> = listed
            .iter()
            .map(|kept| {
                kept.root
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["new", "middle", "old"]);
        let _ = std::fs::remove_dir_all(&state.root);
    }
}
