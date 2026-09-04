//! The one text the editor shows for a diff, and what colours it.

use std::ops::Range;

use compact_str::CompactString;
use smallvec::SmallVec;
use zdt_git::{FileDiff, LineKind};
use zdt_syntax::DiffMarks;
use zgui_editor::syntax::LineSpan;

use crate::rows::Row;

/// What a run of rows is, for the band behind it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunKind {
    /// A file's head.
    FileHead,
    /// A hunk's `@@` line.
    HunkHead,
    /// Lines only in the new text.
    Added,
    /// Lines only in the old text.
    Removed,
    /// A blank line one side shows where the other side has a line.
    Filler,
}

/// Consecutive rows of one kind, as the bytes of their lines.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run {
    /// The bytes, from the first row's start to the last row's end.
    pub bytes: Range<usize>,
    /// What they are.
    pub kind: RunKind,
}

/// A diff as one document: the text, its colours, and where its runs are.
///
/// Built once per diff on a worker, then read by the view. Nothing here refers back to the
/// files, so a body crosses threads and outlives the diff it was cut from.
#[derive(Default, Debug)]
pub struct Body {
    /// The rows, one per line of `text`.
    pub rows: Vec<Row>,
    /// One line per row, joined by newlines.
    pub text: String,
    /// Where each row's line starts in `text`.
    pub starts: Vec<usize>,
    /// Each row's spans, in line-local bytes, keyed by [`zdt_syntax::captures`].
    pub highlights: Vec<SmallVec<[LineSpan; 8]>>,
    /// The runs of heads, added and removed lines, in order.
    pub runs: Vec<Run>,
    /// Each row's gutter label: both line numbers for a line, nothing for a head.
    pub labels: Vec<CompactString>,
    /// The rows that carry a `+` or a `-`.
    pub marks: Vec<(usize, LineKind)>,
    /// How many cells the gutter labels need.
    pub cells: u16,
    /// The same diff as two aligned columns, when it is shown side by side.
    pub sides: Option<Box<Sides>>,
}

/// The old and the new side of a diff, aligned line by line.
///
/// A removed line and the added line that took its place sit on one line of the two bodies; a
/// line with no counterpart faces a filler. Heads and context are on both sides.
#[derive(Default, Debug)]
pub struct Sides {
    /// The old side: removed lines, context, heads.
    pub old: Body,
    /// The new side: added lines, context, heads.
    pub new: Body,
    /// The aligned line each row of the unified diff sits on.
    pub line_of_row: Vec<usize>,
    /// The row of the unified diff each aligned line stands for: the old side's when both sides
    /// hold one.
    pub row_of_line: Vec<usize>,
}

impl Body {
    /// How many rows there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The bytes of the lines of `rows`, clamped to the text.
    #[must_use]
    pub fn bytes_of(&self, rows: Range<usize>) -> Range<usize> {
        let start = self
            .starts
            .get(rows.start)
            .copied()
            .unwrap_or(self.text.len());
        let end = self
            .starts
            .get(rows.end)
            .copied()
            .unwrap_or(self.text.len());
        start..end.max(start)
    }
}

/// The body of `files` cut to `rows`, coloured by `marks`, which answers for a file by index.
///
/// `split` builds the two aligned sides as well.
#[must_use]
pub fn assemble<'a>(
    files: &[FileDiff],
    rows: Vec<Row>,
    marks: impl Fn(usize) -> Option<&'a DiffMarks>,
    split: bool,
) -> Body {
    let widths = widths(files, &rows);
    let marks: &dyn Fn(usize) -> Option<&'a DiffMarks> = &marks;
    let mut builder = Builder::new(files, marks, widths);
    for row in &rows {
        builder.push(*row);
    }
    let mut body = builder.finish();
    if split {
        body.sides = Some(Box::new(sides(files, &rows, marks, widths)));
    }
    body.rows = rows;
    body
}

/// Both sides of `rows`, aligned.
fn sides<'f, 'm>(
    files: &'f [FileDiff],
    rows: &'f [Row],
    marks: &'f dyn Fn(usize) -> Option<&'m DiffMarks>,
    widths: (usize, usize),
) -> Sides {
    let mut aligner = Aligner {
        rows,
        old: Builder::new(files, marks, widths),
        new: Builder::new(files, marks, widths),
        removed: Vec::new(),
        added: Vec::new(),
        line_of_row: vec![0; rows.len()],
        row_of_line: Vec::new(),
    };
    for (index, row) in rows.iter().enumerate() {
        let kind = match *row {
            Row::Line { file, hunk, line } => Some(files[file].hunks[hunk].lines[line].kind),
            Row::File { .. } | Row::Hunk { .. } => None,
        };
        match kind {
            Some(LineKind::Removed) => aligner.removed.push(index),
            Some(LineKind::Added) => aligner.added.push(index),
            Some(LineKind::Context) | None => {
                aligner.flush();
                aligner.both(index);
            }
        }
    }
    aligner.flush();
    let mut old = aligner.old.finish();
    let mut new = aligner.new.finish();
    old.rows = aligner.row_of_line.iter().map(|row| rows[*row]).collect();
    new.rows = old.rows.clone();
    Sides {
        old,
        new,
        line_of_row: aligner.line_of_row,
        row_of_line: aligner.row_of_line,
    }
}

/// Pairs each run of removed lines with the run of added lines after it.
struct Aligner<'f, 'm> {
    rows: &'f [Row],
    old: Builder<'f, 'm>,
    new: Builder<'f, 'm>,
    /// The removed rows of the run being paired.
    removed: Vec<usize>,
    /// The added rows of the same run.
    added: Vec<usize>,
    line_of_row: Vec<usize>,
    row_of_line: Vec<usize>,
}

impl Aligner<'_, '_> {
    /// One row on both sides.
    fn both(&mut self, row: usize) {
        self.line_of_row[row] = self.row_of_line.len();
        self.row_of_line.push(row);
        self.old.push(self.rows[row]);
        self.new.push(self.rows[row]);
    }

    /// The run being paired, written out: the i-th removed line faces the i-th added one.
    fn flush(&mut self) {
        let count = self.removed.len().max(self.added.len());
        for at in 0..count {
            let line = self.row_of_line.len();
            let (removed, added) = (self.removed.get(at).copied(), self.added.get(at).copied());
            if let Some(row) = removed {
                self.line_of_row[row] = line;
            }
            if let Some(row) = added {
                self.line_of_row[row] = line;
            }
            self.row_of_line.push(removed.or(added).unwrap_or(0));
            match (removed, added) {
                (Some(r), Some(a)) => {
                    self.old.push(self.rows[r]);
                    self.new.push(self.rows[a]);
                }
                (Some(r), None) => {
                    self.old.push(self.rows[r]);
                    self.new.blank();
                }
                (None, Some(a)) => {
                    self.old.blank();
                    self.new.push(self.rows[a]);
                }
                (None, None) => {}
            }
        }
        self.removed.clear();
        self.added.clear();
    }
}

/// Writes rows into a body, one line each.
struct Builder<'f, 'm> {
    files: &'f [FileDiff],
    marks: &'f dyn Fn(usize) -> Option<&'m DiffMarks>,
    old_width: usize,
    new_width: usize,
    body: Body,
    /// The run the last line extended, when it is one.
    current: Option<Run>,
}

impl<'f, 'm> Builder<'f, 'm> {
    fn new(
        files: &'f [FileDiff],
        marks: &'f dyn Fn(usize) -> Option<&'m DiffMarks>,
        (old_width, new_width): (usize, usize),
    ) -> Self {
        Self {
            files,
            marks,
            old_width,
            new_width,
            // One cell between the mark in the leftmost cell and the numbers.
            body: Body {
                cells: (1 + old_width + 1 + new_width) as u16,
                ..Body::default()
            },
            current: None,
        }
    }

    /// Starts the next line, and answers where it begins.
    fn begin(&mut self) -> usize {
        if !self.body.starts.is_empty() {
            self.body.text.push('\n');
        }
        let start = self.body.text.len();
        self.body.starts.push(start);
        start
    }

    /// Ends the line begun at `start` as one of `kind`, extending the run it continues.
    fn end(&mut self, start: usize, kind: Option<RunKind>) {
        let end = self.body.text.len();
        match (&mut self.current, kind) {
            (Some(run), Some(kind)) if run.kind == kind => run.bytes.end = end,
            (held, kind) => {
                if let Some(done) = held.take() {
                    self.body.runs.push(done);
                }
                *held = kind.map(|kind| Run {
                    bytes: start..end,
                    kind,
                });
            }
        }
    }

    /// One row, as one line.
    fn push(&mut self, row: Row) {
        let start = self.begin();
        let index = self.body.starts.len() - 1;
        let (kind, spans, label) = match row {
            Row::File { file } => {
                let file = &self.files[file];
                let (added, removed) = file.counts();
                self.body.text.push_str(&file.path);
                if file.binary {
                    self.body.text.push_str("  binary");
                } else {
                    self.body
                        .text
                        .push_str(&format!("  +{added} \u{2212}{removed}"));
                }
                (
                    Some(RunKind::FileHead),
                    SmallVec::new(),
                    CompactString::default(),
                )
            }
            Row::Hunk { file, hunk } => {
                self.body
                    .text
                    .push_str(&self.files[file].hunks[hunk].header());
                (
                    Some(RunKind::HunkHead),
                    SmallVec::new(),
                    CompactString::default(),
                )
            }
            Row::Line { file, hunk, line } => {
                let held = &self.files[file].hunks[hunk].lines[line];
                self.body.text.push_str(&held.text);
                let kind = match held.kind {
                    LineKind::Added => Some(RunKind::Added),
                    LineKind::Removed => Some(RunKind::Removed),
                    LineKind::Context => None,
                };
                if held.kind != LineKind::Context {
                    self.body.marks.push((index, held.kind));
                }
                let spans = (self.marks)(file)
                    .and_then(|sides| sides.line(held.kind, held.old, held.new))
                    .map(|(highlights, number)| {
                        highlights
                            .spans(number)
                            .iter()
                            .filter_map(|(from, to, capture)| {
                                let capture = highlights.vocabulary_index(*capture)?;
                                Some((*from, *to, capture))
                            })
                            .collect::<SmallVec<[LineSpan; 8]>>()
                    })
                    .unwrap_or_default();
                let label = CompactString::from(format!(
                    "{:>old$} {:>new$}",
                    number(held.old),
                    number(held.new),
                    old = self.old_width,
                    new = self.new_width,
                ));
                (kind, spans, label)
            }
        };
        self.body.highlights.push(spans);
        self.body.labels.push(label);
        self.end(start, kind);
    }

    /// One empty line, standing in for a line the other side has.
    fn blank(&mut self) {
        let start = self.begin();
        self.body.highlights.push(SmallVec::new());
        self.body.labels.push(CompactString::default());
        self.end(start, Some(RunKind::Filler));
    }

    fn finish(mut self) -> Body {
        if let Some(done) = self.current.take() {
            self.body.runs.push(done);
        }
        self.body
    }
}

/// A line number as the gutter shows it: the number, or nothing.
fn number(held: Option<u32>) -> String {
    held.map(|n| n.to_string()).unwrap_or_default()
}

/// How many digits the widest old and new line numbers of `rows` need, at least one each.
fn widths(files: &[FileDiff], rows: &[Row]) -> (usize, usize) {
    let (mut old, mut new) = (1u32, 1u32);
    for row in rows {
        if let Row::Line { file, hunk, line } = *row {
            let held = &files[file].hunks[hunk].lines[line];
            old = old.max(held.old.unwrap_or(0));
            new = new.max(held.new.unwrap_or(0));
        }
    }
    let digits = |n: u32| n.max(1).ilog10() as usize + 1;
    (digits(old), digits(new))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::rows::flatten;
    use zdt_git::{DiffHunk, Line};

    fn diff() -> Vec<FileDiff> {
        let lines = vec![
            Line {
                kind: LineKind::Context,
                text: "fn a() {}".to_owned(),
                old: Some(9),
                new: Some(9),
            },
            Line {
                kind: LineKind::Removed,
                text: "let x = 1;".to_owned(),
                old: Some(10),
                new: None,
            },
            Line {
                kind: LineKind::Added,
                text: "let x = 2;".to_owned(),
                old: None,
                new: Some(10),
            },
            Line {
                kind: LineKind::Added,
                text: "let y = 3;".to_owned(),
                old: None,
                new: Some(11),
            },
        ];
        vec![FileDiff {
            hunks: vec![DiffHunk {
                old_start: 9,
                old_count: 2,
                new_start: 9,
                new_count: 3,
                lines,
            }],
            ..FileDiff::empty("src/a.rs")
        }]
    }

    #[test]
    fn the_body_is_one_line_per_row_with_runs_of_a_kind() {
        let files = diff();
        let rows = flatten(&files, &HashSet::new(), false);
        let body = assemble(&files, rows, |_| None, false);
        assert_eq!(body.len(), 6);
        let lines: Vec<&str> = body.text.lines().collect();
        assert_eq!(lines[0], "src/a.rs  +2 \u{2212}1");
        assert_eq!(lines[1], "@@ -9,2 +9,3 @@");
        assert_eq!(lines[2], "fn a() {}");
        assert_eq!(body.bytes_of(2..3), body.starts[2]..body.starts[3]);
        assert_eq!(&body.text[body.bytes_of(5..6)], "let y = 3;");

        let kinds: Vec<RunKind> = body.runs.iter().map(|run| run.kind).collect();
        assert_eq!(
            kinds,
            [
                RunKind::FileHead,
                RunKind::HunkHead,
                RunKind::Removed,
                RunKind::Added
            ]
        );
        assert_eq!(
            body.runs[3].bytes,
            body.bytes_of(4..6),
            "two added lines are one run"
        );
        assert_eq!(
            body.marks,
            vec![
                (3, LineKind::Removed),
                (4, LineKind::Added),
                (5, LineKind::Added)
            ]
        );
    }

    #[test]
    fn labels_carry_both_numbers_padded_to_the_widest() {
        let files = diff();
        let rows = flatten(&files, &HashSet::new(), false);
        let body = assemble(&files, rows, |_| None, false);
        assert_eq!(body.cells, 6);
        assert_eq!(body.labels[0], "");
        assert_eq!(body.labels[2], " 9  9");
        assert_eq!(body.labels[3], "10   ");
        assert_eq!(body.labels[4], "   10");
    }

    #[test]
    fn the_sides_pair_removed_with_added_and_fill_the_rest() {
        let files = diff();
        let rows = flatten(&files, &HashSet::new(), false);
        let body = assemble(&files, rows, |_| None, true);
        let sides = body.sides.as_ref().expect("split");
        // head, hunk, context, then one pair and one added line facing a filler.
        assert_eq!(sides.old.len(), 5);
        assert_eq!(sides.new.len(), 5);
        // Split, not `lines`: a filler at the end is an empty last line.
        let old: Vec<&str> = sides.old.text.split('\n').collect();
        let new: Vec<&str> = sides.new.text.split('\n').collect();
        assert_eq!(old[3], "let x = 1;");
        assert_eq!(new[3], "let x = 2;");
        assert_eq!(old[4], "");
        assert_eq!(new[4], "let y = 3;");
        assert_eq!(sides.line_of_row, vec![0, 1, 2, 3, 3, 4]);
        assert_eq!(sides.row_of_line, vec![0, 1, 2, 3, 5]);
        assert_eq!(
            sides.old.runs.last().map(|run| run.kind),
            Some(RunKind::Filler)
        );
    }
}
