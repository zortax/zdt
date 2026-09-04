//! The diff of whatever is selected.

use std::rc::Rc;

use zdt_diffview::{DiffViewProps, hunk_of, hunk_rows};
use zgui::prelude::*;
use zgui::{component, view};

use crate::use_gitui;
use zdt_view::Erase;

use crate::panel::{List, Selected};

mod details;

pub(crate) use crate::diff::details::CommitDetailsProps;

/// The diff, and what it is a diff of.
#[component]
pub(crate) fn DiffPane() -> impl IntoView {
    let git = use_gitui();

    let body = {
        let git = git.clone();
        Signal::derive_local(move || git.diff_body())
    };
    let caret = {
        let git = git.clone();
        Signal::derive_local(move || (git.list() == List::Diff).then(|| git.at(List::Diff)))
    };
    // The hunk the caret is in, which is what `s` would stage. Marked down the leading edge:
    // tints across a diff already mean added and removed, and a third tint would be a third
    // thing to learn.
    let hunk = {
        let git = git.clone();
        Signal::derive_local(move || {
            if git.list() != List::Diff {
                return None;
            }
            let body = git.diff_body();
            let held = hunk_of(&body.rows, git.at(List::Diff))?;
            hunk_rows(&body.rows, held)
        })
    };
    let press: Rc<dyn Fn(usize)> = {
        let git = git.clone();
        Rc::new(move |row| {
            git.host().took_keyboard();
            git.set_list(List::Diff);
            git.go_to(List::Diff, row);
        })
    };

    let (header, focused, empty) = (git.clone(), git.clone(), git);

    view! {
        {move || match header.selected() {
            Selected::Commit(_) => match header.current_commit() {
                Some(commit) => view! { CommitDetails(commit = commit) }.any(),
                None => ().any(),
            },
            _ => ().any(),
        }}

        {move || {
            if empty.diff_body().is_empty() {
                view! {
                    box(class = "git__empty") { label(class = "muted") {"nothing to show"} }
                }
                .any()
            } else {
                ().any()
            }
        }}

        DiffView(
            class = "git__diff-body",
            body = body,
            caret = caret,
            hunk = hunk,
            on_press = press,
            attr:data-focused = move || {
                (focused.list() == List::Diff).then(|| "true".to_owned())
            },
        )
    }
}
