//! Text a person reads exactly as it is stored: no character in it can move a cursor,
//! reorder what follows or hide itself.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// Whether `c` would act on the screen rather than show: a control, a format character
/// (bidi overrides, zero-width joiners) or a line or paragraph separator.
#[must_use]
pub fn unprintable(c: char) -> bool {
    c.is_control()
        || matches!(
            c.general_category(),
            GeneralCategory::Format
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
}

/// `text` with each [`unprintable`] character as its `\u{…}` escape, so a value shows as stored.
#[must_use]
pub fn escaped(text: &str) -> String {
    text.chars()
        .map(|c| {
            if unprintable(c) {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}
