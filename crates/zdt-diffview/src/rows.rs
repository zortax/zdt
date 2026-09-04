//! The diff, flattened into the rows it is drawn as.

use std::collections::HashSet;
use std::ops::Range;

use zdt_git::{DiffHunk, FileDiff, LineKind};

/// One row of the flattened diff: a place in the files.
///
/// A place and nothing more. The text stays in the files, so flattening a very large diff copies
/// nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    /// One file's head.
    File {
        /// Which file.
        file: usize,
    },
    /// One hunk's `@@` line.
    Hunk {
        /// Which file.
        file: usize,
        /// Which of its hunks.
        hunk: usize,
    },
    /// One line.
    Line {
        /// Which file.
        file: usize,
        /// Which of its hunks.
        hunk: usize,
        /// Which of the hunk's lines.
        line: usize,
    },
}

impl Row {
    /// Which file the row belongs to.
    #[must_use]
    pub const fn file(self) -> usize {
        match self {
            Self::File { file } | Self::Hunk { file, .. } | Self::Line { file, .. } => file,
        }
    }

    /// The hunk the row is part of, when it is part of one.
    #[must_use]
    pub const fn hunk(self) -> Option<(usize, usize)> {
        match self {
            Self::File { .. } => None,
            Self::Hunk { file, hunk } | Self::Line { file, hunk, .. } => Some((file, hunk)),
        }
    }
}

/// Whether a hunk only moves whitespace: the trimmed removed lines and the trimmed added lines
/// say the same things in the same order.
#[must_use]
pub fn whitespace_only(hunk: &DiffHunk) -> bool {
    let removed: Vec<&str> = hunk
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Removed)
        .map(|line| line.text.trim())
        .collect();
    let added: Vec<&str> = hunk
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Added)
        .map(|line| line.text.trim())
        .collect();
    !removed.is_empty() && removed == added
}

/// The flat rows for `files`, folded files cut to their heads.
#[must_use]
pub fn flatten(files: &[FileDiff], folded: &HashSet<String>, hide_ws: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (index, file) in files.iter().enumerate() {
        rows.push(Row::File { file: index });
        if folded.contains(&file.path) || file.binary {
            continue;
        }
        for (at, hunk) in file.hunks.iter().enumerate() {
            if hide_ws && whitespace_only(hunk) {
                continue;
            }
            rows.push(Row::Hunk {
                file: index,
                hunk: at,
            });
            rows.extend((0..hunk.lines.len()).map(|line| Row::Line {
                file: index,
                hunk: at,
                line,
            }));
        }
    }
    rows
}

/// The hunk the row at `index` means: its own, or for a file's head the first one under it.
///
/// What a caret resting on a filename means when the key says "this hunk".
#[must_use]
pub fn hunk_of(rows: &[Row], index: usize) -> Option<(usize, usize)> {
    rows.get(index..)?.iter().find_map(|row| row.hunk())
}

/// The rows that belong to `hunk`, as one contiguous range.
#[must_use]
pub fn hunk_rows(rows: &[Row], hunk: (usize, usize)) -> Option<Range<usize>> {
    let start = rows.iter().position(|row| row.hunk() == Some(hunk))?;
    let count = rows[start..]
        .iter()
        .take_while(|row| row.hunk() == Some(hunk))
        .count();
    Some(start..start + count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zdt_git::Line;

    fn line(kind: LineKind, text: &str) -> Line {
        Line {
            kind,
            text: text.to_owned(),
            old: Some(1),
            new: Some(1),
        }
    }

    fn file(path: &str, hunks: Vec<DiffHunk>) -> FileDiff {
        FileDiff {
            hunks,
            ..FileDiff::empty(path)
        }
    }

    fn hunk(lines: Vec<Line>) -> DiffHunk {
        DiffHunk {
            old_start: 1,
            old_count: 1,
            new_start: 1,
            new_count: 1,
            lines,
        }
    }

    #[test]
    fn a_diff_flattens_to_heads_and_lines_in_order() {
        let files = vec![
            file(
                "a.rs",
                vec![hunk(vec![
                    line(LineKind::Context, "x"),
                    line(LineKind::Added, "y"),
                ])],
            ),
            file("b.rs", vec![hunk(vec![line(LineKind::Removed, "z")])]),
        ];
        let rows = flatten(&files, &HashSet::new(), false);
        assert_eq!(rows.len(), 1 + 1 + 2 + 1 + 1 + 1);
        assert_eq!(rows[0], Row::File { file: 0 });
        assert_eq!(rows[1], Row::Hunk { file: 0, hunk: 0 });
        assert_eq!(rows[4], Row::File { file: 1 });
        assert_eq!(
            hunk_of(&rows, 0),
            Some((0, 0)),
            "a head means its first hunk"
        );
        assert_eq!(hunk_of(&rows, 4), Some((1, 0)));
        assert_eq!(hunk_rows(&rows, (0, 0)), Some(1..4));
    }

    #[test]
    fn a_folded_file_keeps_only_its_head() {
        let files = vec![file("a.rs", vec![hunk(vec![line(LineKind::Added, "y")])])];
        let folded: HashSet<String> = ["a.rs".to_owned()].into_iter().collect();
        assert_eq!(flatten(&files, &folded, false), vec![Row::File { file: 0 }]);
    }

    #[test]
    fn a_whitespace_hunk_is_hidden_on_request() {
        let moved = hunk(vec![
            line(LineKind::Removed, "  a"),
            line(LineKind::Added, "a  "),
        ]);
        assert!(whitespace_only(&moved));
        let files = vec![file("a.rs", vec![moved])];
        assert_eq!(flatten(&files, &HashSet::new(), true).len(), 1);
        assert_eq!(flatten(&files, &HashSet::new(), false).len(), 4);
    }
}
