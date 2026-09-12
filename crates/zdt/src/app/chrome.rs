//! The strip across the top: the menu, what is open, and the window buttons.
//!
//! One row does the work of three: it is the buffer line, the header, and the handle the desktop
//! moves the window by. A press anywhere in it that is not on a control drags the window; a second
//! press inside the double-press interval maximises it.

use zgui::prelude::*;
use zgui::{component, view};

use crate::app::frame::WindowControlsProps;
use crate::workspace::{BufferId, use_workspace};
use zdt_icons::{self as icons, IconProps};
use zdt_view::Erase;

/// The whole strip.
// The list macro takes a closure by construction, so the one it is handed here is not redundant.
#[allow(clippy::redundant_closure)]
#[component]
pub fn Chrome() -> impl IntoView {
    let window = use_window();
    let workspace = use_workspace();

    // What the session's watch on the repository keeps: a commit, a checkout or a rebase moves
    // `HEAD`, and the corner moves with it. Never a file read from the header itself, which would
    // be one per frame.
    let head = crate::git::try_use_head();
    let branch = {
        let head = head.clone();
        move || head.as_ref().and_then(crate::git::Head::label)
    };
    let branch_shown = {
        let branch = branch.clone();
        move || branch().is_none().then(|| "none".to_owned())
    };

    // The agent's commit, in the same corner it holds in the agent view: agent work is
    // committed without turning the window around.
    let agent = zdt_agentui::try_use_agent();
    // Shown for the session on screen, and never for whatever thread the sidebar has selected:
    // the button commits the tree a person is looking at. A session with no thread yet is given
    // one when it is pressed.
    let commit_shown = {
        let agent = agent.clone();
        move || {
            let ready = agent.as_ref().is_some_and(zdt_agentui::AgentUi::can_commit);
            (!ready).then(|| "none".to_owned())
        }
    };
    let open_commit = {
        let agent = agent.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            event.stop_propagation();
            if let Some(agent) = agent.as_ref() {
                agent.open_commit(false);
            }
        }
    };

    let order = {
        let workspace = workspace.clone();
        move || workspace.order()
    };

    // Which machine the session is on, when it is not this one, and whether it can be reached.
    // A press on a connection that is down tries it again now.
    let session = crate::session::use_session();
    let link = session.as_ref().and_then(|session| session.link().cloned());
    let host_shown = {
        let link = link.clone();
        move || link.is_none().then(|| "none".to_owned())
    };
    let host_state = {
        let link = link.clone();
        move || link.as_ref().map(|link| link.state().word().to_owned())
    };
    let host_name = link
        .as_ref()
        .map(|link| link.name().to_string())
        .unwrap_or_default();
    let host_label = {
        let link = link.clone();
        let name = host_name.clone();
        move || match link.as_ref().map(crate::remote::Link::state) {
            Some(crate::remote::LinkState::Down { retry_in, .. }) => {
                format!("{name} \u{b7} retry in {}s", retry_in.as_secs())
            }
            Some(crate::remote::LinkState::Connecting(_)) => format!("{name} \u{b7} connecting"),
            Some(crate::remote::LinkState::Failed(_)) => format!("{name} \u{b7} failed"),
            _ => name.clone(),
        }
    };
    let reconnect = {
        let link = link.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            event.stop_propagation();
            let Some(link) = link.as_ref() else {
                return;
            };
            if link.is_up() {
                return;
            }
            let (hosts, name) = (crate::remote::hosts::try_use_hosts(), link.name().clone());
            let announcer =
                crate::session::use_session().map(|session| session.announcer().clone());
            if let Some(hosts) = hosts {
                zdt_view::detached(async move {
                    let _ = hosts.connect(&name, announcer).await;
                });
            }
        }
    };

    view! {
        row(class = "chrome", on:pointer_down = window.move_drag_handler()) {
            control(
                class = "chrome__button",
                tabindex = Focus::Programmatic,
                a11y:label = "Menu",
                on:pointer_down = window.no_drag_handler()
            ) {
                Icon(icon = icons::MENU, class = "icon--sm")
            }

            row(class = "bufferline") {
                for buffer in move || order(), key = |buffer: &BufferId| *buffer {
                    BufferTab(buffer = buffer)
                }
            }

            box(class = "fill") {}

            control(
                class = "chrome__commit",
                tabindex = Focus::Programmatic,
                a11y:label = "Commit the agent's work",
                style:display = commit_shown,
                on:pointer_down = open_commit
            ) {
                Icon(icon = icons::GIT_COMMIT, class = "icon--xs")
                label(class = "nowrap") {"commit"}
            }

            control(
                class = "chrome__host",
                tabindex = Focus::Programmatic,
                a11y:label = "Connection",
                style:display = host_shown,
                attr:data-state = host_state,
                on:pointer_down = reconnect
            ) {
                Icon(icon = icons::GLOBE, class = "icon--sm")
                label(class = "nowrap") {{host_label}}
            }

            // A control, because it does something: the branch is the one part of the header that
            // is *about* the repository, so it is where a person reaches to see it. Held in the
            // row and hidden when there is no repository, so the header does not rebuild itself
            // every time somebody checks a branch out.
            control(
                class = "chrome__branch",
                tabindex = Focus::Programmatic,
                a11y:label = "Git",
                style:display = branch_shown,
                on:pointer_down = move |event: &mut EventCx<'_, events::PointerDown>| {
                    event.stop_propagation();
                    if let Some(panel) = zgui::reactive::use_local_context::<zdt_gitui::GitUi>() {
                        panel.open();
                    }
                }
            ) {
                Icon(icon = icons::GIT_BRANCH, class = "icon--sm")
                label {{move || branch().unwrap_or_default()}}
            }

            WindowControls()
        }
    }
}

/// Closes a buffer, keeping one that has unsaved changes.
///
/// The same rule the `<Leader>c` key follows: a mouse is not a reason to lose work, and the way
/// to close anyway is the key that says so.
fn close(workspace: &crate::workspace::Workspace, buffer: BufferId) {
    let dirty = workspace
        .buffer_untracked(buffer)
        .is_some_and(|entry| entry.is_dirty());
    if dirty {
        workspace.show(buffer);
        workspace.complain("unsaved changes; <Leader>C closes anyway");
    } else {
        workspace.close_buffer(buffer);
    }
}

/// One buffer, on the buffer line.
#[component]
fn BufferTab(
    /// Which buffer it stands for.
    buffer: BufferId,
) -> zgui::view::AnyView {
    let workspace = use_workspace();
    let Some(entry) = workspace.buffer_untracked(buffer) else {
        // The buffer closed between the line listing it and this being built.
        return view! { box() }.any();
    };

    let name = entry.name();
    let glyph = entry.file_type.glyph;
    let tint = format!("var(--{})", entry.file_type.tint);

    let current = {
        let workspace = workspace.clone();
        move || {
            workspace
                .window(workspace.focused())
                .is_some_and(|state| state.current == Some(buffer))
        }
    };
    let dirty = {
        let entry = entry.clone();
        move || entry.is_dirty()
    };
    // The key that goes here, while the tabs are labelled. It takes the whole slot: the mark and
    // the close button are not what is being asked about.
    let key = {
        let tabs = crate::tabpick::use_tabpick();
        move || tabs.label_for(buffer).map(|key| key.to_string())
    };

    let window = use_window();

    let drag = window.no_drag_handler();
    let press = {
        let workspace = workspace.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            drag(event);
            match event.button {
                // The middle button closes, as it does on every tab strip.
                Some(PointerButton::Middle) => close(&workspace, buffer),
                // On the press, not the release: a tab that waits for the button to come up feels
                // like it is deciding, and every other tab strip switches on the way down.
                _ => workspace.show(buffer),
            }
        }
    };

    let closing = {
        let workspace = workspace.clone();
        move |event: &mut EventCx<'_, events::PointerDown>| {
            // Before the tab beneath it hears the press: closing a tab is not switching to it.
            event.stop_propagation();
            close(&workspace, buffer);
        }
    };

    view! {
        control(
            class = "tab",
            tabindex = Focus::Programmatic,
            attr:data-current = move || current().then(|| "true".to_owned()),
            attr:data-dirty = move || dirty().then(|| "true".to_owned()),
            attr:data-labelled = {
                let key = key.clone();
                move || key().map(|_| "true".to_owned())
            },
            a11y:label = name.clone(),
            on:pointer_down = press
        ) {
            label(class = "glyph", style:color = move || Some(tint.clone())) {{glyph}}
            label(class = "tab__name") {{name}}
            // One slot, three things: a dot when the buffer is dirty, a cross while the pointer
            // is over the tab, and nothing otherwise. The slot is always there, so the name beside
            // it stays put when a buffer is edited.
            box(class = "tab__slot") {
                label(class = "tab__key") {{move || key().unwrap_or_default()}}
                // Drawn, and not typed. A bullet glyph sits wherever the font's metrics put it
                // inside its line box, which is off centre and different in two fonts. A box with
                // a radius is centred by geometry.
                box(class = "tab__mark") {}
                control(
                    class = "tab__close",
                    tabindex = Focus::Programmatic,
                    a11y:label = "Close",
                    on:pointer_down = closing
                ) {
                    Icon(icon = icons::X, class = "icon--xs")
                }
            }
        }
    }
    .any()
}
