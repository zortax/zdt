//! The diff review surface: a span of changes, line by line.
//!
//! Shown in the timeline's place while a review is open. The rows are flat: file heads, hunk
//! heads, and lines, assembled off a worker into one document the editor draws, so a review of
//! any size scrolls as a file does. `j`/`k` walk the files, `<CR>` opens the caret's file in the
//! editor, `s` lays old and new side by side, `w` hides hunks that only move whitespace, and `q`
//! goes back to the conversation.

use std::rc::Rc;

use zdt_diffview::{DiffViewProps, Row};
use zdt_icons::{self as icons, IconProps};
use zgui::prelude::*;
use zgui::{component, view};

use crate::use_agent;

/// The review surface.
///
/// `node` is where the keyboard lands; the editor around the surface registers it as the
/// review's sink.
#[component]
pub fn ReviewPane(
    /// Where the keyboard lands.
    node: NodeRef,
) -> impl IntoView {
    let agent = use_agent();

    let body = {
        let agent = agent.clone();
        Signal::derive_local(move || agent.review_body())
    };
    // The caret walks files; the row it lights is the head of the file it is on.
    let caret = {
        let agent = agent.clone();
        Signal::derive_local(move || {
            let at = agent.review_at();
            agent
                .review_body()
                .rows
                .iter()
                .position(|row| matches!(row, Row::File { file } if *file == at))
        })
    };
    let hunk = Signal::derive_local(|| None);
    // A press on a head moves the caret and folds; on a line, it opens the file there.
    let press: Rc<dyn Fn(usize)> = {
        let agent = agent.clone();
        Rc::new(move |index| {
            let body = agent.review_body();
            match body.rows.get(index) {
                Some(Row::File { file }) => {
                    agent.review_go_to(*file);
                    agent.toggle_review_fold(*file);
                }
                Some(Row::Hunk { file, .. }) => agent.review_go_to(*file),
                Some(Row::Line { file, hunk, line }) => {
                    agent.review_open_line(*file, *hunk, *line);
                }
                None => {}
            }
        })
    };

    let shown = {
        let agent = agent.clone();
        move || agent.review().is_none().then(|| "none".to_owned())
    };
    let title = {
        let agent = agent.clone();
        move || {
            agent
                .review()
                .map(|review| review.title)
                .unwrap_or_default()
        }
    };
    let tally = {
        let agent = agent.clone();
        move || {
            let files = agent.review_files();
            let (added, removed) = files.iter().fold((0, 0), |(a, r), file| {
                let (fa, fr) = file.counts();
                (a + fa, r + fr)
            });
            (files.len(), added, removed)
        }
    };
    let counts = {
        let tally = tally.clone();
        move || {
            let (files, _, _) = tally();
            if files == 0 {
                return "loading\u{2026}".to_owned();
            }
            format!("{files} file{}", if files == 1 { "" } else { "s" })
        }
    };
    let counts_added = {
        let tally = tally.clone();
        move || {
            let (files, added, _) = tally();
            if files == 0 {
                String::new()
            } else {
                format!("+{added}")
            }
        }
    };
    let counts_removed = {
        let tally = tally.clone();
        move || {
            let (files, _, removed) = tally();
            if files == 0 {
                String::new()
            } else {
                format!("\u{2212}{removed}")
            }
        }
    };
    let split_on = {
        let agent = agent.clone();
        move || agent.review_split().then(|| "true".to_owned())
    };
    let ws_hidden = {
        let agent = agent.clone();
        move || agent.review_ws().then(|| "true".to_owned())
    };

    let on_key = {
        let agent = agent.clone();
        move |event: &mut EventCx<'_, events::KeyDown>| {
            if agent.host().key(event, event.modifiers, crate::REGION_DIFF) {
                event.prevent_default();
                event.stop_propagation();
            }
        }
    };
    let take_focus = {
        let agent = agent.clone();
        move |_: &mut EventCx<'_, events::FocusIn>| agent.host().took_keyboard()
    };
    let close = {
        let agent = agent.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            event.stop_propagation();
            agent.close_review();
            agent.to_chat();
        }
    };
    let toggle_split = {
        let agent = agent.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            event.stop_propagation();
            agent.toggle_review_split();
        }
    };
    let toggle_ws = {
        let agent = agent.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            event.stop_propagation();
            agent.toggle_review_ws();
        }
    };

    view! {
        column(class = "agent-review", style:display = shown) {
            row(class = "agent-review__head") {
                Icon(icon = icons::FILE_DIFF, class = "icon--xs")
                label(class = "agent-review__title nowrap") {{title}}
                label(class = "agent-review__counts muted nowrap") {{counts}}
                label(class = "agent-added nowrap") {{counts_added}}
                label(class = "agent-removed nowrap") {{counts_removed}}
                box(class = "fill") {}
                control(
                    class = "agent-review__toggle",
                    tabindex = Focus::Programmatic,
                    a11y:label = "Hide whitespace-only hunks",
                    attr:data-on = ws_hidden,
                    on:pointer_down = toggle_ws
                ) {
                    label {"whitespace"}
                }
                control(
                    class = "agent-review__toggle",
                    tabindex = Focus::Programmatic,
                    a11y:label = "Side by side",
                    attr:data-on = split_on,
                    on:pointer_down = toggle_split
                ) {
                    label {"split"}
                }
                control(
                    class = "agent-review__toggle",
                    tabindex = Focus::Programmatic,
                    a11y:label = "Close the review",
                    on:pointer_down = close
                ) {
                    Icon(icon = icons::X, class = "icon--xs")
                }
            }
            column(
                class = "agent-review__hold",
                node_ref = node,
                tabindex = Focus::Programmatic,
                a11y:role = Role::Document,
                a11y:label = "Changes under review",
                on:key_down = on_key,
                on:focus_in = take_focus
            ) {
                DiffView(
                    class = "agent-review__body",
                    body = body,
                    caret = caret,
                    hunk = hunk,
                    on_press = press,
                )
            }
        }
    }
}
