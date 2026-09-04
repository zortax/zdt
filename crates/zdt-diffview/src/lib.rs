//! A diff, drawn the way the editor draws a file.
//!
//! A diff is files holding hunks holding lines, which is the right shape to think about and the
//! wrong one to draw. Here it is flattened once into [`Row`]s, assembled into one [`Body`] — a
//! text with one line per row, its colours, and where its runs of added and removed lines are —
//! and shown by [`DiffView`], a read-only editor over that text. The editor shapes each visible
//! line once and paints from its cache, so scrolling a diff of any size costs what the port costs.
//!
//! The panel around the view owns the caret and the keys; the view draws what it is told and
//! reports the row a press landed on.

mod body;
mod gutter;
mod rows;
mod view;

pub use crate::body::{Body, Run, RunKind, assemble};
pub use crate::rows::{Row, flatten, hunk_of, hunk_rows, whitespace_only};
pub use crate::view::{DiffView, DiffViewProps};
