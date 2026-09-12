//! Staging, committing, and everything else that writes.

use super::*;

impl GitUi {
    /// Stages whatever the caret is on: a whole file, or one hunk of it.
    pub fn stage(&self) {
        match self.inner.list.get_untracked() {
            List::Diff => self.stage_hunk(),
            _ => self.stage_selected(true),
        }
    }

    /// Unstages it.
    pub fn unstage(&self) {
        match self.inner.list.get_untracked() {
            List::Diff => self.unstage_hunk(),
            _ => self.stage_selected(false),
        }
    }

    /// Stages or unstages the whole file the caret is on.
    pub(super) fn stage_selected(&self, staging: bool) {
        let Selected::File { path, .. } = self.selected() else {
            return;
        };
        let root = self.inner.root.clone();
        let paths = vec![path];
        self.change(if staging {
            GitRequest::StageFiles { root, paths }
        } else {
            GitRequest::UnstageFiles { root, paths }
        });
    }

    /// Stages the one hunk the caret is on.
    pub(super) fn stage_hunk(&self) {
        let Some((path, hunk)) = self.current_hunk() else {
            return;
        };
        // Which way round depends on which side of the panel the diff came from: the staged list
        // shows what is in the index, and "stage" there means nothing.
        let staged = matches!(self.selected(), Selected::File { staged: true, .. });
        if staged {
            return;
        }
        self.change(GitRequest::StageHunks {
            root: self.inner.root.clone(),
            path,
            hunks: vec![hunk],
        });
    }

    /// Takes it back out.
    pub(super) fn unstage_hunk(&self) {
        let Some((path, hunk)) = self.current_hunk() else {
            return;
        };
        let staged = matches!(self.selected(), Selected::File { staged: true, .. });
        if !staged {
            return;
        }
        self.change(GitRequest::UnstageHunks {
            root: self.inner.root.clone(),
            path,
            hunks: vec![hunk],
        });
    }

    /// Throws away whatever the caret is on.
    ///
    /// The one thing here that loses work, so it is the one thing the panel asks about first.
    /// See the confirmation in [`crate::panel::frame`].
    pub fn discard(&self) {
        let Selected::File { path, staged } = self.selected() else {
            return;
        };
        if staged {
            // Discarding something staged means unstaging it; throwing away a staged change
            // outright is two operations and should be asked for as two.
            self.stage_selected(false);
            return;
        }
        let focus = self.inner.list.get_untracked();
        let hunk = (focus == List::Diff).then(|| self.current_hunk()).flatten();
        let root = self.inner.root.clone();
        self.change(match hunk {
            Some((path, hunk)) => GitRequest::DiscardHunks {
                root,
                path,
                hunks: vec![hunk],
            },
            None => GitRequest::DiscardFiles {
                root,
                paths: vec![path],
            },
        });
    }

    /// Stages everything.
    pub fn stage_all(&self) {
        let paths: Vec<String> = self
            .unstaged_untracked()
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        self.change(GitRequest::StageFiles {
            root: self.inner.root.clone(),
            paths,
        });
    }

    /// Unstages everything.
    pub fn unstage_all(&self) {
        let paths: Vec<String> = self
            .staged_untracked()
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        self.change(GitRequest::UnstageFiles {
            root: self.inner.root.clone(),
            paths,
        });
    }

    /// Opens the box a commit message is typed into.
    pub fn start_commit(&self, amend: bool) {
        if !amend && self.staged_untracked().is_empty() {
            self.inner.host.say("nothing is staged");
            return;
        }
        self.inner.amending.set(amend);
        // Amending opens holding the message being replaced, which is the whole point of amending
        // for most of the times anybody does it.
        let start = if amend {
            self.inner
                .commits
                .with_untracked(|commits| commits.first().map(|one| one.summary.clone()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        self.inner.message.set(Some(start));
    }

    /// Puts that box away without committing.
    pub fn cancel_commit(&self) {
        self.inner.message.set(None);
    }

    /// Commits what is staged, with the message that was typed.
    pub fn commit(&self, message: &str) {
        let amend = self.inner.amending.get();
        let message = message.to_owned();
        self.inner.message.set(None);
        self.change(GitRequest::Commit {
            root: self.inner.root.clone(),
            message,
            amend,
        });
    }

    /// Checks out the branch the caret is on.
    pub fn checkout(&self) {
        if self.inner.list.get_untracked() != List::Branches {
            return;
        }
        let Some(branch) = self
            .inner
            .branches
            .with_untracked(|branches| branches.get(self.inner.at_branch.get_untracked()).cloned())
        else {
            return;
        };
        if branch.current {
            return;
        }
        // Through git itself: a checkout writes the working tree, updates the index and moves
        // `HEAD`, and doing two of those three correctly is worse than doing none of them.
        let name = branch.name.clone();
        self.change_with_git(vec!["git".to_owned(), "checkout".to_owned(), name]);
    }

    /// Asks the repository for `request`, then reads everything again.
    pub(super) fn change(&self, request: GitRequest) {
        if !self.inner.repository {
            return;
        }
        let git = self.clone();
        zdt_view::detached(async move {
            match git.inner.machine.git(request).await {
                Ok(_) => {
                    git.inner.problem.set(None);
                    git.refresh();
                    git.inner.host.changed();
                }
                Err(error) => {
                    let said = error.to_string();
                    git.inner.problem.set(Some(said.clone()));
                    git.complain(said);
                }
            }
        });
    }

    /// The same, for the one operation that runs git itself.
    pub(super) fn change_with_git(&self, argv: Vec<String>) {
        if !self.inner.repository {
            return;
        }
        let git = self.clone();
        zdt_view::detached(async move {
            let root = git.inner.root.clone();
            match git.inner.machine.run(argv, &root).await {
                Ok(output) if output.success() => {
                    git.inner.problem.set(None);
                    git.refresh();
                    git.inner.host.changed();
                }
                Ok(output) => {
                    let first = output.first_complaint("git refused");
                    git.inner.problem.set(Some(first.clone()));
                    git.complain(first);
                }
                Err(error) => git.complain(error.to_string()),
            }
        });
    }

    /// Opens whatever the caret is on in an editor, and closes the modal.
    ///
    /// The path is joined under the panel's root. The entry carries where the file is on its
    /// machine, and that is what is opened.
    pub fn open_selected(&self) {
        let path: Option<PathBuf> = match self.selected() {
            Selected::File { path, .. } => self.inner.entries.with_untracked(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.path == path)
                    .map(|entry| entry.full.clone())
            }),
            _ => None,
        };
        let Some(path) = path else {
            return;
        };
        self.close();
        self.inner.host.open(&path);
    }

    /// Says what went wrong, wherever there is to say it.
    pub(super) fn complain(&self, said: String) {
        self.inner.host.complain(&said);
    }

    /// The hunk the caret's row belongs to, and which file it is in.
    ///
    /// The caret walks rows so that a long hunk can be read a line at a time; what `s` stages is
    /// the hunk that row is part of. A caret resting on a file's heading takes that file's first
    /// hunk, which is what somebody pressing `s` on a filename means.
    #[must_use]
    pub fn current_hunk(&self) -> Option<(String, zdt_git::DiffHunk)> {
        let at = self.inner.at_diff.get_untracked();
        let body = self.inner.body.get_untracked();
        let (file, hunk) = zdt_diffview::hunk_of(&body.rows, at)?;
        self.inner.diff.with_untracked(|files| {
            let file = files.get(file)?;
            Some((file.path.clone(), file.hunks.get(hunk)?.clone()))
        })
    }
}
