//! Two columns: the old text on the left, the new on the right, line against line.

use std::ops::Range;
use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect, RwSignal};
use zgui::{component, view};
use zgui_editor::{Command, EditorHandle, EditorProps, ScrollCmd};

use crate::body::Body;
use crate::gutter::Side;
use crate::view::{config, line_under, mark, reveal, show};

/// One of the two editors: where its handle lands.
type Slot = RwSignal<Option<EditorHandle>, LocalStorage>;

/// Keeps `to` scrolled wherever `from` is.
///
/// Both directions are installed, and each one stops where the other already is: a scroll
/// carried across is not carried back.
fn follow(from: Slot, to: Slot) -> RenderEffect<()> {
    RenderEffect::new(move |_| {
        let (Some(from), Some(to)) = (from.get(), to.get()) else {
            return;
        };
        let here = from.scroll_state().get();
        let there = to.scroll_state().get_untracked();
        if (here.top_line - there.top_line).abs() > 1e-6 || (here.x_px - there.x_px).abs() > 0.5 {
            to.command(Command::Scroll(ScrollCmd::ToExact {
                line: here.top_line,
                x_px: here.x_px,
            }));
        }
    })
}

/// The diff as two aligned documents.
#[component]
pub(super) fn SideBySide(
    /// What to show. Carries the sides.
    body: Signal<Rc<Body>, LocalStorage>,
    /// The row the caret is on.
    caret: Signal<Option<usize>, LocalStorage>,
    /// The rows of the caret's hunk.
    hunk: Signal<Option<Range<usize>>, LocalStorage>,
    /// Told the row a press landed on.
    on_press: Rc<dyn Fn(usize)>,
) -> impl IntoView {
    let old: Slot = RwSignal::new_local(None);
    let new: Slot = RwSignal::new_local(None);

    let showing = RenderEffect::new(move |prev: Option<(Option<Rc<Body>>, Option<usize>)>| {
        let (Some(old), Some(new)) = (old.get(), new.get()) else {
            return (None, None);
        };
        let body = body.get();
        let Some(sides) = body.sides.as_deref() else {
            return (None, None);
        };
        let line_of = |row: usize| sides.line_of_row.get(row).copied();
        let at = caret.get().and_then(line_of);
        let within = hunk.get().and_then(|rows| {
            let first = line_of(rows.start)?;
            let last = line_of(rows.end.checked_sub(1)?)?;
            Some(first..last + 1)
        });
        let (shown, was_at) = prev.unwrap_or((None, None));
        let fresh = !shown.is_some_and(|shown| Rc::ptr_eq(&shown, &body));
        if fresh {
            show(&old, &body, Side::Old);
            show(&new, &body, Side::New);
        }
        mark(&old, &sides.old, at, within.clone());
        mark(&new, &sides.new, at, within);
        if let Some(line) = at
            && (fresh || was_at != Some(line))
        {
            reveal(&old, &sides.old, line);
            reveal(&new, &sides.new, line);
        }
        (Some(body), at)
    });
    let following = (follow(old, new), follow(new, old));
    on_cleanup_local(move || {
        drop(showing);
        drop(following);
    });

    let press = move |slot: Slot| {
        let on_press = Rc::clone(&on_press);
        move |cx: &mut EventCx<'_, events::PointerDown>| {
            let Some(handle) = slot.get_untracked() else {
                return;
            };
            let Some(line) = line_under(&handle, cx.position) else {
                return;
            };
            let row = body.with_untracked(|body| {
                body.sides
                    .as_deref()
                    .and_then(|sides| sides.row_of_line.get(line).copied())
            });
            if let Some(row) = row {
                on_press(row);
            }
        }
    };
    let (press_old, press_new) = (press(old), press(new));

    view! {
        box(class = "zdt-diffview__side", on:pointer_down = press_old) {
            Editor(
                text = "",
                autofocus = false,
                focusable = false,
                config = config(false),
                on_ready = Box::new(move |ready: EditorHandle| old.set(Some(ready)))
                    as Box<dyn Fn(EditorHandle)>,
            )
        }
        box(class = "zdt-diffview__side", on:pointer_down = press_new) {
            Editor(
                text = "",
                autofocus = false,
                focusable = false,
                config = config(true),
                on_ready = Box::new(move |ready: EditorHandle| new.set(Some(ready)))
                    as Box<dyn Fn(EditorHandle)>,
            )
        }
    }
}
