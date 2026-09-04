//! The gutter of a diff: both line numbers, and the mark that says what happened.

use std::rc::Rc;

use zdt_git::LineKind;
use zgui_editor::{GutterLabel, GutterMark, GutterSource};

use crate::body::Body;

/// The property an added line's mark is painted with.
const ADDED: &str = "zdt-git-added";

/// The property a removed line's mark is painted with.
const REMOVED: &str = "zdt-git-removed";

/// Which body of a diff an editor shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    /// The whole diff, in one column.
    Whole,
    /// The old side of a split diff.
    Old,
    /// The new side of a split diff.
    New,
}

impl Side {
    /// The body `whole` holds for this side.
    pub(crate) fn of(self, whole: &Body) -> &Body {
        match (self, whole.sides.as_deref()) {
            (Self::Old, Some(sides)) => &sides.old,
            (Self::New, Some(sides)) => &sides.new,
            _ => whole,
        }
    }
}

/// Where the labels of one side of `whole` come from: its own label per row.
pub(crate) fn source(whole: Rc<Body>, side: Side) -> GutterSource {
    GutterSource {
        paints: Vec::new(),
        label: Rc::new(move |line| {
            let text = side.of(&whole).labels.get(line)?;
            (!text.is_empty()).then(|| GutterLabel {
                text: text.clone(),
                paint: None,
            })
        }),
    }
}

/// The `+` and `-` marks of `body`, in the gutter's leftmost cell.
pub(crate) fn marks(body: &Body) -> Vec<GutterMark> {
    body.marks
        .iter()
        .map(|(row, kind)| match kind {
            LineKind::Added => GutterMark::new(*row, "+", ADDED),
            LineKind::Removed | LineKind::Context => GutterMark::new(*row, "-", REMOVED),
        })
        .collect()
}
