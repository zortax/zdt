//! The repository, one request at a time.
//!
//! The repository is opened per request. Opening is a discovery walk and a configuration read,
//! milliseconds, and the compound requests keep it to one open per thing a person does.

use std::path::Path;

use zdt_git::Repo;

use crate::error::HostError;
use crate::request::{GitRequest, GitResponse, TreeTarget, TreeVerb};

/// Answers `request`.
pub fn serve(request: GitRequest) -> Result<GitResponse, HostError> {
    use GitRequest as R;
    use GitResponse as A;
    Ok(match request {
        R::Overview { root, page } => {
            let repo = Repo::open(&root)?;
            A::Overview {
                entries: zdt_git::status::status(&repo).unwrap_or_default(),
                commits: zdt_git::log::log(&repo, None, page).unwrap_or_default(),
                branches: zdt_git::branches(&repo).unwrap_or_default(),
                head: zdt_git::head(&repo).ok(),
            }
        }
        R::Status { root } => A::Entries(zdt_git::status::status(&Repo::open(&root)?)?),
        R::Head { root } => A::Head(
            Repo::open(&root)
                .ok()
                .and_then(|repo| zdt_git::head(&repo).ok()),
        ),
        R::Branches { root } => A::Branches(zdt_git::branches(&Repo::open(&root)?)?),
        R::Log { root, start, limit } => A::Commits(zdt_git::log::log(
            &Repo::open(&root)?,
            start.as_deref(),
            limit,
        )?),
        R::Hunks { path } => A::Hunks(zdt_git::hunks(&path)),
        R::DiffWorktree { root, path } => {
            A::Diff(zdt_git::diff::worktree(&Repo::open(&root)?, &path)?)
        }
        R::DiffStaged { root, path } => A::Diff(zdt_git::diff::staged(&Repo::open(&root)?, &path)?),
        R::DiffCommit { root, revision } => {
            A::Diffs(zdt_git::diff::commit(&Repo::open(&root)?, &revision)?)
        }
        R::StageFiles { root, paths } => {
            let repo = Repo::open(&root)?;
            for path in &paths {
                zdt_git::stage::stage_file(&repo, path)?;
            }
            A::Done
        }
        R::UnstageFiles { root, paths } => {
            let repo = Repo::open(&root)?;
            for path in &paths {
                zdt_git::stage::unstage_file(&repo, path)?;
            }
            A::Done
        }
        R::DiscardFiles { root, paths } => {
            let repo = Repo::open(&root)?;
            for path in &paths {
                zdt_git::stage::discard_file(&repo, path)?;
            }
            A::Done
        }
        R::StageHunks { root, path, hunks } => {
            zdt_git::stage::stage_hunks(&Repo::open(&root)?, &path, &hunks)?;
            A::Done
        }
        R::UnstageHunks { root, path, hunks } => {
            zdt_git::stage::unstage_hunks(&Repo::open(&root)?, &path, &hunks)?;
            A::Done
        }
        R::DiscardHunks { root, path, hunks } => {
            zdt_git::stage::discard_hunks(&Repo::open(&root)?, &path, &hunks)?;
            A::Done
        }
        R::Untrack { root, path } => {
            zdt_git::stage::untrack(&Repo::open(&root)?, &path)?;
            A::Done
        }
        R::Ignore { root, path, kind } => {
            zdt_git::ignore::add(&Repo::open(&root)?, &path, kind)?;
            A::Done
        }
        R::StageHunkAt {
            root,
            path,
            line,
            staging,
        } => A::Found(stage_hunk_at(&root, &path, line, staging)?),
        R::TreeAct {
            root,
            verb,
            targets,
        } => A::Acted(tree_act(&root, verb, &targets)?),
        R::Commit {
            root,
            message,
            amend,
        } => A::Id(zdt_git::commit(&Repo::open(&root)?, &message, amend)?),
        R::CheckpointChanges { root, old, new } => A::Diffs(zdt_git::checkpoint::changes(
            &Repo::open(&root)?,
            &old,
            &new,
        )?),
    })
}

/// Stages or unstages the hunk covering `line` of `path`, counting from zero.
///
/// The hunks a gutter holds say only where a change is, so the wanted hunk is read again in full
/// and matched by where it starts in whichever file it is a diff of.
fn stage_hunk_at(root: &Path, path: &Path, line: usize, staging: bool) -> Result<bool, HostError> {
    let repo = Repo::open(root)?;
    let named = repo
        .relative(path)
        .ok_or_else(|| zdt_git::Error::NotARepository(path.to_path_buf()))?;
    let found = if staging {
        zdt_git::diff::worktree(&repo, &named)?
    } else {
        zdt_git::diff::staged(&repo, &named)?
    };
    let wanted = found.hunks.into_iter().find(|hunk| {
        let (start, count) = if staging {
            (hunk.new_start, hunk.new_count)
        } else {
            (hunk.old_start, hunk.old_count)
        };
        let from = start.saturating_sub(1) as usize;
        (from..from + count.max(1) as usize).contains(&line)
    });
    let Some(wanted) = wanted else {
        return Ok(false);
    };
    if staging {
        zdt_git::stage::stage_hunks(&repo, &named, &[wanted])?;
    } else {
        zdt_git::stage::unstage_hunks(&repo, &named, &[wanted])?;
    }
    Ok(true)
}

/// Does `verb` to every path each target stands for, and answers how many.
///
/// A directory row stands for every changed path under it, which is what `git add <dir>` means.
/// A directory git says nothing about spreads to nothing.
fn tree_act(root: &Path, verb: TreeVerb, targets: &[TreeTarget]) -> Result<usize, HostError> {
    let repo = Repo::open(root)?;
    let changed = if wants_files(verb) {
        zdt_git::status::status(&repo).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut acted = 0_usize;
    for target in targets {
        let Some(named) = repo.relative(&target.path) else {
            continue;
        };
        for path in spread(&named, target.directory, verb, &changed) {
            act(&repo, verb, &path, target.directory)?;
            acted += 1;
        }
    }
    Ok(acted)
}

/// Whether `verb` acts on files, so a directory row has to be spread over what is under it.
///
/// Ignoring writes a rule about the path itself, and untracking walks the index by prefix.
fn wants_files(verb: TreeVerb) -> bool {
    matches!(
        verb,
        TreeVerb::Stage | TreeVerb::Unstage | TreeVerb::Discard
    )
}

/// What one row stands for: itself, or every changed path under it.
fn spread(named: &str, directory: bool, verb: TreeVerb, changed: &[zdt_git::Entry]) -> Vec<String> {
    if !directory || !wants_files(verb) {
        return vec![named.to_owned()];
    }
    let under = format!("{named}/");
    changed
        .iter()
        .filter(|entry| entry.path.starts_with(&under))
        .map(|entry| entry.path.clone())
        .collect()
}

/// Does one thing to one path.
fn act(repo: &Repo, verb: TreeVerb, path: &str, directory: bool) -> Result<(), zdt_git::Error> {
    match verb {
        TreeVerb::Stage => zdt_git::stage::stage_file(repo, path),
        TreeVerb::Unstage => zdt_git::stage::unstage_file(repo, path),
        TreeVerb::Discard => zdt_git::stage::discard_file(repo, path),
        TreeVerb::Untrack => zdt_git::stage::untrack(repo, path),
        TreeVerb::Ignore => zdt_git::ignore::add(
            repo,
            path,
            if directory {
                zdt_git::ignore::Kind::Directory
            } else {
                zdt_git::ignore::Kind::File
            },
        ),
    }
}
