use std::ops::Range;

use ratatui::text::{Span, StyledGrapheme};

pub(super) fn cell_width(grapheme: &StyledGrapheme<'_>) -> usize {
    Span::raw(grapheme.symbol).width()
}

fn is_break_space(grapheme: &StyledGrapheme<'_>) -> bool {
    grapheme.is_whitespace() && grapheme.symbol != "\u{202f}"
}

// Ranges point into the original line so soft wraps never change the copied text.
pub(super) fn rows<'a>(
    graphemes: &'a [StyledGrapheme<'_>],
    first_width: usize,
    continuation_width: usize,
) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut next = Some(0);
    let mut width = first_width;
    std::iter::from_fn(move || {
        let start = next.take()?;
        let mut end = start;
        let mut cells = 0;
        let mut word_break = None;
        let mut has_word = false;
        for grapheme in &graphemes[start..] {
            let space = is_break_space(grapheme);
            let size = cell_width(grapheme);
            if end > start && cells + size > width {
                if space && has_word {
                    // Padding already fills the row. Keep overflow spaces in the source only.
                    next = (end..graphemes.len()).find(|&i| !is_break_space(&graphemes[i]));
                } else {
                    end = word_break.unwrap_or(end);
                    next = Some(end);
                }
                break;
            }
            cells += size;
            end += 1;
            if space {
                if has_word {
                    word_break = Some(end);
                }
            } else {
                has_word = true;
            }
        }
        width = continuation_width;
        Some(start..end)
    })
}
