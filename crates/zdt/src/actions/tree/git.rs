//! What git can do to a row.
//!
//! The same six things the panel offers, reached from the tree so that a file can be staged where
//! it was just edited. Each one acts on everything picked out, or on the row the caret is on.
//!
//! Every one of them writes, and writing happens on the machine the files are on. What comes
//! back is one line saying what happened and a read of the marks.

use std::path::PathBuf;

use zdt_host::{GitRequest, GitResponse, TreeTarget, TreeVerb};

use crate::explorer::Explorer;
use crate::workspace::Workspace;

/// Carries `leaf` out on whatever the tree is acting on.
pub(super) fn run(workspace: &Workspace, explorer: &Explorer, leaf: &str) {
    let Some(verb) = verb_of(leaf) else {
        return;
    };
    let root = explorer.root();
    let paths = explorer.acting_on();
    let targets: Vec<TreeTarget> = paths
        .iter()
        .map(|path| TreeTarget {
            path: path.clone(),
            directory: explorer.is_directory(path),
        })
        .collect();
    if targets.is_empty() {
        workspace.complain("nothing to act on");
        return;
    }

    let word = done(leaf);
    let happened = done_past(leaf);
    let named_what = what(&paths);
    let ignoring = verb == TreeVerb::Ignore;

    let (workspace, explorer) = (workspace.clone(), explorer.clone());
    zdt_view::detached(async move {
        let outcome = explorer
            .machine()
            .git(GitRequest::TreeAct {
                root,
                verb,
                targets,
            })
            .await;

        match outcome {
            // A directory git says nothing about spreads to nothing. Saying so beats reporting
            // work that never happened.
            Ok(GitResponse::Acted(0)) => {
                workspace.say(format!("nothing to {word} in {named_what}"));
            }
            Ok(_) => {
                // A new rule changes what the tree shows, and only a refresh reads the ignore
                // files again. Everything else changes a mark and leaves the rows where they are.
                if ignoring {
                    explorer.refresh();
                }
                crate::actions::files::touched();
                workspace.say(format!("{happened} {named_what}"));
            }
            Err(error) => workspace.complain(error.to_string()),
        }
    });
}

/// What `leaf` asks git to do.
fn verb_of(leaf: &str) -> Option<TreeVerb> {
    Some(match leaf {
        "stage" => TreeVerb::Stage,
        "unstage" | "revert" => TreeVerb::Unstage,
        "discard" => TreeVerb::Discard,
        "untrack" => TreeVerb::Untrack,
        "ignore" => TreeVerb::Ignore,
        _ => return None,
    })
}

/// The act, as a name: what there was "nothing to" do.
const fn done(leaf: &str) -> &'static str {
    match leaf.as_bytes() {
        b"stage" => "stage",
        b"unstage" | b"revert" => "unstage",
        b"discard" => "discard",
        b"untrack" => "untrack",
        _ => "ignore",
    }
}

/// The same, as what happened.
const fn done_past(leaf: &str) -> &'static str {
    match leaf.as_bytes() {
        b"stage" => "staged",
        b"unstage" => "unstaged",
        b"discard" => "discarded changes in",
        b"untrack" => "no longer tracking",
        b"ignore" => "ignoring",
        _ => "put back",
    }
}

/// What was acted on, as a person reads it: one name, or a count.
fn what(paths: &[PathBuf]) -> String {
    match paths {
        [one] => one
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        many => format!("{} files", many.len()),
    }
}
