//! One column: every row of the diff, in order.

use std::ops::Range;
use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RenderEffect, RwSignal};
use zgui::{component, view};
use zgui_editor::{EditorHandle, EditorProps};

use crate::body::Body;
use crate::gutter::Side;
use crate::view::{config, line_under, mark, reveal, show};

/// The diff as one document.
#[component]
pub(super) fn Unified(
    /// What to show.
    body: Signal<Rc<Body>, LocalStorage>,
    /// The row the caret is on.
    caret: Signal<Option<usize>, LocalStorage>,
    /// The rows of the caret's hunk.
    hunk: Signal<Option<Range<usize>>, LocalStorage>,
    /// Told the row a press landed on.
    on_press: Rc<dyn Fn(usize)>,
) -> impl IntoView {
    let handle: RwSignal<Option<EditorHandle>, LocalStorage> = RwSignal::new_local(None);

    // One effect for the body and the marks, so the layers are named in painting order: the
    // kinds first, the caret over them.
    let showing = RenderEffect::new(move |prev: Option<(Option<Rc<Body>>, Option<usize>)>| {
        let Some(handle) = handle.get() else {
            return (None, None);
        };
        let body = body.get();
        let at = caret.get().filter(|row| *row < body.len());
        let (shown, was_at) = prev.unwrap_or((None, None));
        let fresh = !shown.is_some_and(|shown| Rc::ptr_eq(&shown, &body));
        if fresh {
            show(&handle, &body, Side::Whole);
        }
        mark(&handle, &body, at, hunk.get());
        if let Some(row) = at
            && (fresh || was_at != Some(row))
        {
            reveal(&handle, &body, row);
        }
        (Some(body), at)
    });
    on_cleanup_local(move || drop(showing));

    let press = move |cx: &mut EventCx<'_, events::PointerDown>| {
        let Some(handle) = handle.get_untracked() else {
            return;
        };
        if let Some(row) = line_under(&handle, cx.position) {
            on_press(row);
        }
    };

    view! {
        box(class = "zdt-diffview__side", on:pointer_down = press) {
            Editor(
                text = "",
                autofocus = false,
                focusable = false,
                config = config(true),
                on_ready = Box::new(move |ready: EditorHandle| handle.set(Some(ready)))
                    as Box<dyn Fn(EditorHandle)>,
            )
        }
    }
}
