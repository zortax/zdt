//! Keeping the editor in step with the files under it.
//!
//! An agent writes a file, a rebase rewrites forty, a formatter runs in a terminal: the disk moves
//! under the editor all the time, and everything drawn from it has to move with it. The watch is
//! [`zdt_core::watch`], which reports one event per change from its own thread. This is the other
//! half: collecting a run of events into one settled batch, and saying what each part of the
//! editor should read again.
//!
//! What follows the disk:
//!
//! - every open file with no unsaved work, which is re-read from what is now on disk;
//! - the file tree, when something was made, removed or renamed;
//! - what git says about each row of the tree, and the signs in each gutter;
//! - the branch in the corner of the window.
//!
//! A buffer somebody has typed into is never overwritten. What is on disk and what is in the
//! editor disagree, and the editor's save-time handling is where that is settled.
//!
//! The watch covers the project, so a file opened from outside it does not follow the disk. Every
//! path a session works with is inside it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rustc_hash::FxHashSet;
use zdt_core::watch::{Change, Kind};
use zdt_host::WatchHandle;

use crate::explorer::Explorer;
use crate::git::{Git, Head, Status};
use crate::workspace::Workspace;

/// How long to wait after the first change before anything is read.
///
/// A save writes a temporary and renames it, a build writes a directory full of files, and a
/// checkout rewrites the whole tree. All of them are one read at the end of the wait.
const SETTLE: Duration = Duration::from_millis(120);

/// What the editor reads again when the disk moves.
///
/// Cloning one is cloning a handle. Dropping the last one stops the watching.
#[derive(Clone)]
pub struct Disk {
    inner: Rc<Inner>,
}

struct Inner {
    workspace: Workspace,
    explorer: Explorer,
    git: Git,
    status: Status,
    head: Head,
    /// The clock the settle runs on, lent by whichever window is attached.
    clock: zdt_view::Clock,
    /// The git panel, told when the repository itself moves.
    gitui: zdt_gitui::GitUi,
    /// The watch itself, once the machine has made it. Dropping it stops the watching.
    watch: RefCell<Option<Rc<WatchHandle>>>,
    /// Where the repository keeps its own files, when the project is in one.
    dot_git: Option<PathBuf>,
    /// Which files moved since the last read.
    changed: RefCell<FxHashSet<PathBuf>>,
    /// Whether anything was made, removed or renamed, so the tree has a different shape.
    moved: Cell<bool>,
    /// Whether the repository itself moved: a commit, a stage, a checkout.
    repository: Cell<bool>,
    /// Whether more changes arrived than could be held, so which files moved is not known.
    flooded: RefCell<Arc<AtomicBool>>,
    /// The read that is waiting to happen.
    pending: RefCell<Option<zdt_view::Pending>>,
    /// What carries changes from the watch onto the interface thread.
    pump: RefCell<Option<zgui::task::Task>>,
}

impl Disk {
    /// Watches the project under `workspace` and keeps everything named here in step with it.
    ///
    /// `dot_git` is where the repository keeps its own files, watched whole: git replaces `HEAD`
    /// and the index instead of writing into them, and the project's own walk leaves `.git` out.
    ///
    /// The watch is asked of the machine and arrives behind this call. A project that cannot be
    /// watched leaves the editor working as it did before a watch existed: what is on disk is
    /// read when something asks for it.
    // Every part the disk drives, named: a struct of them would be this list under another name.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn follow(
        workspace: &Workspace,
        explorer: &Explorer,
        git: &Git,
        status: &Status,
        head: &Head,
        gitui: &zdt_gitui::GitUi,
        clock: &zdt_view::Clock,
        dot_git: Option<PathBuf>,
    ) -> Self {
        let disk = Self {
            inner: Rc::new(Inner {
                workspace: workspace.clone(),
                explorer: explorer.clone(),
                git: git.clone(),
                status: status.clone(),
                head: head.clone(),
                clock: clock.clone(),
                gitui: gitui.clone(),
                watch: RefCell::new(None),
                dot_git,
                changed: RefCell::new(FxHashSet::default()),
                moved: Cell::new(false),
                repository: Cell::new(false),
                flooded: RefCell::new(Arc::new(AtomicBool::new(false))),
                pending: RefCell::new(None),
                pump: RefCell::new(None),
            }),
        };
        disk.arm();
        disk.inner.head.refresh();
        disk
    }

    /// Asks the machine for the watch, and starts reading from it when it arrives.
    ///
    /// Called again after a connection comes back: the watch that was is gone with it.
    pub fn arm(&self) {
        let disk = self.clone();
        zdt_view::detached(async move {
            let root = disk.inner.workspace.project().root().to_path_buf();
            let watching = disk
                .inner
                .workspace
                .machine()
                .watch(&root, disk.inner.dot_git.as_deref())
                .await;
            let Some(zdt_host::Watching {
                changes,
                flooded,
                handle,
            }) = watching
            else {
                return;
            };
            let handle = Rc::new(handle);
            *disk.inner.watch.borrow_mut() = Some(Rc::clone(&handle));
            *disk.inner.flooded.borrow_mut() = flooded;

            // Everything the watch sees, on the interface thread. The pump is held here, so
            // dropping the last handle ends it.
            let pump = zgui::tokio::spawn_receiver(changes, {
                let disk = disk.clone();
                move |change| disk.saw(&change)
            });
            *disk.inner.pump.borrow_mut() = Some(pump);

            // The rest of the project's directories. A walk, so it belongs on a worker; the root
            // is already watched, so nothing at the top of the project is missed while it runs.
            disk.sync();
        });
    }

    /// Reads everything again, as a watch that lost count would.
    ///
    /// What a connection coming back asks for: which files moved while it was away is not known,
    /// and the answer to that is to read them all.
    pub fn reread_all(&self) {
        self.inner.flooded.borrow().store(true, Ordering::Relaxed);
        self.inner.repository.set(true);
        self.inner.moved.set(true);
        self.settle();
    }

    /// Takes one change from the watch and puts the read off until they stop arriving.
    fn saw(&self, change: &Change) {
        let inner = &self.inner;
        let repository = inner
            .dot_git
            .as_deref()
            .is_some_and(|dot_git| change.path.starts_with(dot_git));

        if repository {
            inner.repository.set(true);
        } else {
            inner.changed.borrow_mut().insert(change.path.clone());
            if change.kind == Kind::Moved {
                inner.moved.set(true);
            }
        }

        let disk = self.clone();
        // Replacing the handle cancels the read that was waiting, which is what makes a run of
        // changes one read at the end of it.
        let waiting = inner.clock.after(SETTLE, move || {
            disk.inner.pending.borrow_mut().take();
            disk.settle();
        });
        *inner.pending.borrow_mut() = Some(waiting);
    }

    /// Reads again whatever the changes since the last settle asked for.
    fn settle(&self) {
        let inner = &self.inner;
        let flooded = inner.flooded.borrow().swap(false, Ordering::Relaxed);
        let moved = inner.moved.replace(false) || flooded;
        let repository = inner.repository.replace(false) || flooded;
        let changed = std::mem::take(&mut *inner.changed.borrow_mut());

        if repository {
            // A commit, a stage or a checkout. What the corner says, and what every gutter shows,
            // are both measured against a `HEAD` that has moved.
            inner.head.refresh();
            for buffer in inner.workspace.order_untracked() {
                inner.git.refresh(buffer);
            }
            inner.gitui.repository_moved();
        }

        if repository || !changed.is_empty() {
            // What git says about the tree. It reads the whole working tree, so it runs only
            // while somebody is looking at the panel that draws it.
            inner.status.refresh_soon();
        }

        if moved {
            inner.explorer.refresh_if_open();
            // A directory that nobody watches is a directory whose files change silently, so the
            // watch reaches whatever was just made.
            self.sync();
        }

        if flooded {
            crate::files::refresh(
                &inner.workspace,
                Some(&inner.git),
                crate::files::Which::Everything,
            );
        } else if !changed.is_empty() {
            crate::files::refresh(
                &inner.workspace,
                Some(&inner.git),
                crate::files::Which::These(&changed),
            );
        }
    }

    /// Watches every directory of the project, and stops watching the ones that went away.
    fn sync(&self) {
        let Some(watch) = self.inner.watch.borrow().clone() else {
            return;
        };
        zdt_view::detached(async move { watch.sync().await });
    }
}
