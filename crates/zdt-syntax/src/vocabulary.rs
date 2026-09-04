//! The capture names a theme colours.
//!
//! The list is the editor's own `--syntax-*` vocabulary, written with dots as hyphens. Every
//! built-in theme declares each property, so a name needs no fallback chain of its own: a
//! capture outside the list falls back along its dots before a name is chosen.

/// Every colourable capture name.
pub const NAMES: &[&str] = &[
    "attribute",
    "comment",
    "comment-doc",
    "constant",
    "constant-builtin",
    "constructor",
    "embedded",
    "escape",
    "function",
    "function-builtin",
    "function-macro",
    "function-method",
    "keyword",
    "label",
    "module",
    "number",
    "operator",
    "property",
    "punctuation",
    "punctuation-bracket",
    "punctuation-delimiter",
    "punctuation-special",
    "string",
    "string-special",
    "tag",
    "type",
    "type-builtin",
    "variable",
    "variable-builtin",
    "variable-parameter",
];

/// Every name of the vocabulary, in the order [`index_of`] counts in.
///
/// What an editor is told the spans' capture indices mean, so a span re-keyed by [`index_of`]
/// resolves to the same `--syntax-*` property here and there.
#[must_use]
pub fn captures() -> Vec<String> {
    NAMES.iter().map(|name| (*name).to_owned()).collect()
}

/// Where a capture like `function.method` sits in the vocabulary: the exact name, then along
/// its dots, then nowhere — which leaves the span the text colour around it.
#[must_use]
pub fn index_of(capture: &str) -> Option<u16> {
    let mut name = capture.replace('.', "-");
    loop {
        if let Some(index) = NAMES.iter().position(|held| *held == name) {
            return Some(index as u16);
        }
        match name.rfind('-') {
            Some(cut) => name.truncate(cut),
            None => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_fall_back_along_their_dots() {
        let at = |name: &str| {
            NAMES
                .iter()
                .position(|held| *held == name)
                .map(|i| i as u16)
        };
        assert_eq!(index_of("function.method"), at("function-method"));
        assert_eq!(index_of("function.method.rare"), at("function-method"));
        assert_eq!(index_of("keyword.control"), at("keyword"));
        assert_eq!(index_of("nonsense"), None);
    }

    #[test]
    fn the_vocabulary_is_what_an_editor_is_told() {
        let told = captures();
        assert_eq!(told.len(), NAMES.len());
        assert_eq!(told[index_of("keyword").unwrap() as usize], "keyword");
    }
}
