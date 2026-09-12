//! Reading the repository.

use super::*;

impl GitUi {
    /// Reads everything again: the status, the history, the branches.
    ///
    /// All of it on one worker, because all three questions want the same repository and opening
    /// it three times would be three times the work for one answer.
    pub fn refresh(&self) {
        if !self.inner.repository {
            return;
        }
        let generation = self.inner.generation.get() + 1;
        self.inner.generation.set(generation);
        self.inner.working.set(true);

        let git = self.clone();
        zdt_view::detached(async move {
            let asked = git
                .inner
                .machine
                .git(GitRequest::Overview {
                    root: git.inner.root.clone(),
                    page: PAGE,
                })
                .await;
            let (entries, commits, branches, head) = match asked {
                Ok(GitResponse::Overview {
                    entries,
                    commits,
                    branches,
                    head,
                }) => (entries, commits, branches, head),
                _ => (Vec::new(), Vec::new(), Vec::new(), None),
            };
            // Laid out here, on the interface thread: a page of commits is cheap to place.
            let rows = zdt_git::graph::lay_out(&commits);
            let head = head.map(|head| head.label()).unwrap_or_default();

            // An answer for a question nobody is asking any more.
            if git.inner.generation.get() != generation {
                return;
            }
            git.inner.entries.set(entries);
            git.inner.commits.set(commits);
            git.inner.rows.set(rows);
            git.inner.branches.set(branches);
            git.inner.head.set(head);
            git.inner.working.set(false);
            git.clamp();
            git.load_diff();
        });
    }

    /// Keeps every caret inside the list it is in.
    ///
    /// Called after a read. A file that has just been staged has left one list and joined
    /// another, and a caret past the end of a list draws nothing.
    pub(super) fn clamp(&self) {
        let pairs = [
            (self.inner.at_unstaged, self.unstaged_untracked().len()),
            (self.inner.at_staged, self.staged_untracked().len()),
            (
                self.inner.at_history,
                self.inner.commits.with_untracked(Vec::len),
            ),
            (
                self.inner.at_branch,
                self.inner.branches.with_untracked(Vec::len),
            ),
        ];
        for (signal, count) in pairs {
            let most = count.saturating_sub(1);
            if signal.get_untracked() > most {
                signal.set(most);
            }
        }
    }

    /// Reads the diff of whatever is selected, after nothing at all.
    ///
    /// It is not debounced. A diff is one file, and the wait somebody would notice is the one
    /// where walking a list leaves the panel beside it blank.
    pub fn load_diff(&self) {
        if !self.inner.repository {
            return;
        }
        let generation = self.inner.diff_generation.get() + 1;
        self.inner.diff_generation.set(generation);
        self.inner.at_diff.set(0);
        self.inner.at_file.set(0);

        let what = self.selected();
        let split = self.inner.side_by_side.get_untracked();
        let git = self.clone();
        zdt_view::detached(async move {
            let root = git.inner.root.clone();
            let files = match &what {
                Selected::File { path, staged } => {
                    let request = if *staged {
                        GitRequest::DiffStaged {
                            root,
                            path: path.clone(),
                        }
                    } else {
                        GitRequest::DiffWorktree {
                            root,
                            path: path.clone(),
                        }
                    };
                    let found = match git.inner.machine.git(request).await {
                        Ok(GitResponse::Diff(found)) => found,
                        _ => FileDiff::empty(path.clone()),
                    };
                    vec![found]
                }
                Selected::Commit(id) => {
                    match git
                        .inner
                        .machine
                        .git(GitRequest::DiffCommit {
                            root,
                            revision: id.clone(),
                        })
                        .await
                    {
                        Ok(GitResponse::Diffs(found)) => found,
                        _ => Vec::new(),
                    }
                }
                Selected::Nothing => Vec::new(),
            };
            let read = zgui::task::blocking(move || {
                // Coloured and assembled here, on the worker: a parse is too slow for the
                // interface thread, and the cache makes asking again about an unchanged file
                // free.
                let marks = files.iter().map(zdt_syntax::marks_of).collect::<Vec<_>>();
                let rows = zdt_diffview::flatten(&files, &Default::default(), false);
                let body = zdt_diffview::assemble(&files, rows, |file| marks.get(file), split);
                (files, body)
            })
            .await;

            // Walking a list quickly must not draw a diff the caret has already left.
            if git.inner.diff_generation.get() != generation {
                return;
            }
            let (files, body) = read;
            git.inner.body.set(Rc::new(body));
            git.inner.diff.set(files);
        });
    }

    /// Says the repository itself moved: a commit, a stage, a checkout.
    ///
    /// What the session's watch on `.git` reports. Read again once the panel has been opened at
    /// all: a panel that was never opened reads when it is.
    pub fn repository_moved(&self) {
        if self.inner.opened.get() {
            self.refresh();
        }
    }
}
