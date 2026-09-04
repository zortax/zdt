//! The diff on screen: one read-only editor, or two side by side, told what to show.

mod split;
mod unified;

use std::ops::Range;
use std::rc::Rc;

use zgui::prelude::*;
use zgui::reactive::LocalStorage;
use zgui::{component, style, view};
use zgui_editor::{
    Command, Decoration, EditOptions, EditorConfig, EditorHandle, GutterMode, ScrollCmd, Selection,
};

use crate::body::{Body, RunKind};
use crate::gutter::{self, Side};
use crate::view::split::SideBySideProps;
use crate::view::unified::UnifiedProps;
use zdt_view::Erase;

style! { pub DiffViewStyle =>
    ":scope {
        display: flex;
        flex: 1 1 auto;
        min-width: 0;
        min-height: 0;
    }"
    ":scope > .zdt-diffview__side {
        display: flex;
        flex: 1 1 0;
        min-width: 0;
        min-height: 0;
    }"
    ":scope > .zdt-diffview__side + .zdt-diffview__side {
        border-left: 1px solid var(--zui-color-border);
    }"
    // Nothing is edited here, so neither the caret nor its band may say otherwise.
    ":scope .editor {
        flex: 1 1 auto;
        min-width: 0;
        min-height: 0;
        --editor-current-line: transparent;
        --editor-cursor: transparent;
    }"
}

/// What the view's rules are installed under.
const SHEET: &str = "zdt-diffview";

/// The layer the added, removed and head bands live in.
const KINDS: &str = "diff-kinds";

/// The layer the caret's hunk is marked in.
const HUNK: &str = "diff-hunk";

/// The layer the caret's row is lit in.
const CARET: &str = "diff-caret";

/// The layer the `+` and `-` marks live in.
const MARKS: &str = "diff-marks";

/// The bands behind the runs of `body`.
fn bands(body: &Body) -> Vec<Decoration> {
    body.runs
        .iter()
        .map(|run| {
            let paint = match run.kind {
                RunKind::FileHead | RunKind::HunkHead | RunKind::Filler => "zui-color-muted",
                RunKind::Added => "zdt-git-added-bg",
                RunKind::Removed => "zdt-git-removed-bg",
            };
            Decoration::line_background(run.bytes.clone(), paint)
        })
        .collect()
}

/// Puts one side of `whole` on `handle`, whole.
fn show(handle: &EditorHandle, whole: &Rc<Body>, side: Side) {
    let body = side.of(whole);
    handle.set_text(&body.text);
    handle.set_highlights(zdt_syntax::captures(), body.highlights.clone());
    handle.set_gutter(GutterMode::Custom { cells: body.cells });
    handle.set_gutter_source(Some(gutter::source(Rc::clone(whole), side)));
    handle.set_gutter_marks(MARKS, gutter::marks(body));
    handle.set_decorations(KINDS, bands(body));
}

/// Lights `caret`'s line and bars `hunk`'s lines on `handle`, which shows `body`.
fn mark(handle: &EditorHandle, body: &Body, caret: Option<usize>, hunk: Option<Range<usize>>) {
    handle.set_decorations(
        HUNK,
        hunk.filter(|lines| lines.end <= body.len())
            .map(|lines| Decoration::line_bar(body.bytes_of(lines), "zui-color-ring"))
            .into_iter()
            .collect(),
    );
    handle.set_decorations(
        CARET,
        caret
            .filter(|line| *line < body.len())
            .map(|line| {
                Decoration::line_background(body.bytes_of(line..line + 1), "zui-color-accent")
            })
            .into_iter()
            .collect(),
    );
}

/// Scrolls `handle` as little as it must for `line` of `body` to be on screen.
///
/// The editor's own caret is moved there, invisibly, because the editor knows its geometry and
/// the view does not.
fn reveal(handle: &EditorHandle, body: &Body, line: usize) {
    let start = body.bytes_of(line..line + 1).start;
    handle.commands([
        Command::SetSelections {
            selections: vec![Selection::caret(start)],
            primary: 0,
        },
        Command::Scroll(ScrollCmd::EnsureCursorVisible),
    ]);
}

/// The line of `handle`'s text under a press at `position`, in window CSS pixels.
fn line_under(
    handle: &EditorHandle,
    position: zgui::geom::Point<zgui::geom::CssPx, zgui::geom::Css>,
) -> Option<usize> {
    let byte = handle.byte_for_point(position.x.0, position.y.0)?;
    Some(handle.query(|snapshot| snapshot.line_col(byte).line))
}

/// How the editor behaves as a diff: read, never written, no caret of its own.
///
/// `scrollbar` is whether this editor draws one; two side by side share the right one's.
fn config(scrollbar: bool) -> EditorConfig {
    EditorConfig {
        gutter: GutterMode::Custom { cells: 3 },
        scrollbar,
        blink: false,
        edit: EditOptions {
            read_only: true,
            ..EditOptions::default()
        },
        ..EditorConfig::default()
    }
}

/// A diff, drawn as one document, or as two aligned ones when its body carries sides.
///
/// The panel around it owns the caret: it says which row the caret is on and which rows make up
/// the caret's hunk, and hears which row a press landed on. The view keeps the caret's row on
/// screen, and only when the row changes, so a person scrolling away is never dragged back.
#[component]
pub fn DiffView(
    /// What to show. Replaced whole when the diff, a fold, a filter or the layout changes.
    #[prop(into)]
    body: Signal<Rc<Body>, LocalStorage>,
    /// The row the caret is on, when this is the list with the caret.
    #[prop(into)]
    caret: Signal<Option<usize>, LocalStorage>,
    /// The rows of the hunk the caret is in, when it is in one.
    #[prop(into)]
    hunk: Signal<Option<Range<usize>>, LocalStorage>,
    /// Told the row a press landed on.
    on_press: Rc<dyn Fn(usize)>,
    /// Classes merged after the view's own.
    #[prop(into, optional)]
    class: Classes,
    /// Anything else the caller forwarded.
    #[prop(attrs)]
    attrs: Attrs,
) -> impl IntoView {
    install_stylesheet(SHEET, DiffViewStyle::CSS);
    // Settled, so the editors are built again only when the layout moves and never when the
    // diff does.
    let split = zdt_view::settled(move || body.get().sides.is_some());

    view! {
        box(class = DiffViewStyle::CLASS, class = class, {..attrs}) {
            {move || {
                let on_press = Rc::clone(&on_press);
                if split.get() {
                    view! { SideBySide(body = body, caret = caret, hunk = hunk, on_press = on_press) }
                        .any()
                } else {
                    view! { Unified(body = body, caret = caret, hunk = hunk, on_press = on_press) }
                        .any()
                }
            }}
        }
    }
}
