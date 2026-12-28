//! The form a file's text is kept in, and the one place that cuts it.
//!
//! Lines stay lines (runs of blank lines become one line break), and inside
//! a line every run of white space becomes one space. Between the cells of a
//! spreadsheet there is a tab, and nowhere else. Whoever needs the text on
//! one line makes it so themselves (`common::text::on_one_line`): the data
//! protection rules and the search preview do.
//!
//! The text stops before the word that would cross the limit, and
//! [`KeptText::cut_off`] says that it did. Its length does not: it depends
//! on the word that did not fit.

/// A file's text, as far as it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptText {
    pub text: String,
    /// There is more in the file than `text` has.
    pub cut_off: bool,
}

/// A "word" longer than this is a script written without spaces, or data,
/// and is cut inside rather than left out whole.
const LONG_WORD_BYTES: usize = 1024;

/// Builds a [`KeptText`] piece by piece, so that a reader can stop as soon
/// as nothing more fits.
pub(super) struct TextKeeper {
    out: String,
    max_bytes: usize,
    /// The limit was reached: nothing more is taken.
    full: bool,
    /// Something was left out for another reason.
    incomplete: bool,
    /// Where the word being written starts in `out`, separator included.
    word_start: Option<usize>,
    /// The separator the next word needs. Written with it, so that none is
    /// left over at the end.
    line_break: bool,
    tabs: usize,
    space: bool,
}

impl TextKeeper {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            out: String::new(),
            max_bytes,
            full: false,
            incomplete: false,
            word_start: None,
            line_break: false,
            tabs: 0,
            space: false,
        }
    }

    /// Add text whose line breaks count. A word may come in several pieces.
    pub fn push_text(&mut self, text: &str) {
        for ch in text.chars() {
            if self.full {
                return;
            }
            match ch {
                '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                    self.break_line();
                }
                _ => self.push_char(ch),
            }
        }
    }

    /// Add text that is one line, whatever white space is in it: XML is
    /// wrapped and indented at will, and a cell is one cell.
    pub fn push_inline(&mut self, text: &str) {
        for ch in text.chars() {
            if self.full {
                return;
            }
            self.push_char(ch);
        }
    }

    pub fn break_line(&mut self) {
        self.word_start = None;
        self.line_break = true;
        self.tabs = 0;
    }

    /// Move `columns` cells to the right.
    pub fn next_cell(&mut self, columns: usize) {
        self.word_start = None;
        self.tabs += columns;
    }

    fn push_char(&mut self, ch: char) {
        // NUL is no text, and PostgreSQL does not store it.
        if ch.is_whitespace() || ch == '\0' {
            self.word_start = None;
            self.space = true;
            return;
        }
        let start = match self.word_start {
            Some(start) => start,
            None => self.start_word(),
        };
        if self.out.len() + ch.len_utf8() > self.max_bytes {
            self.full = true;
            if self.out.len() - start <= LONG_WORD_BYTES {
                self.out.truncate(start);
            }
            // A separator alone may have gone over.
            while self.out.len() > self.max_bytes {
                self.out.pop();
            }
            return;
        }
        self.out.push(ch);
    }

    fn start_word(&mut self) -> usize {
        let start = self.out.len();
        let first = start == 0;
        if self.line_break && !first {
            self.out.push('\n');
        }
        for _ in 0..self.tabs {
            self.out.push('\t');
        }
        if self.space && !self.line_break && self.tabs == 0 && !first {
            self.out.push(' ');
        }
        self.line_break = false;
        self.tabs = 0;
        self.space = false;
        self.word_start = Some(start);
        start
    }

    /// Whether the limit was reached, so that reading on is of no use.
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// A part of the file could not be read, or was left out.
    pub fn mark_incomplete(&mut self) {
        self.incomplete = true;
    }

    pub fn finish(self) -> KeptText {
        KeptText {
            text: self.out,
            cut_off: self.full || self.incomplete,
        }
    }
}

/// `text` in the form it is kept in, up to `max_bytes`.
pub(crate) fn keep(text: &str, max_bytes: usize) -> KeptText {
    let mut keeper = TextKeeper::new(max_bytes);
    keeper.push_text(text);
    keeper.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_stay_and_other_white_space_shrinks() {
        let kept = keep("\n\n  one \t two\r\n\r\n\r\nthree\u{A0}four  \n\n", 100);
        assert_eq!(kept.text, "one two\nthree four");
        assert!(!kept.cut_off);
        assert_eq!(keep(" \n\t\0 ", 100).text, "");
    }

    // Guards the flag itself: a word that does not fit is left out whole, so
    // the text ends well short of the limit and only the flag can tell.
    #[test]
    fn a_word_across_the_limit_is_left_out_and_the_text_says_it_was_cut() {
        let kept = keep(&format!("short {}", "x".repeat(60)), 64);
        assert_eq!(kept.text, "short");
        assert!(kept.cut_off);

        // Exactly the limit: nothing was cut.
        let whole = keep(&"a".repeat(64), 64);
        assert_eq!(whole.text.len(), 64);
        assert!(!whole.cut_off);
        // White space after it is not text.
        assert!(!keep(&format!("{} \n ", "a".repeat(64)), 64).cut_off);
    }

    // Guards texts written without spaces: leaving out the "word" that does
    // not fit would leave out all of them.
    #[test]
    fn text_without_spaces_is_cut_inside_on_a_character() {
        let kept = keep(&"日".repeat(2000), 4000);
        assert_eq!(kept.text.len(), 3999);
        assert!(kept.cut_off);
    }

    #[test]
    fn cells_are_a_tab_apart_and_none_is_left_at_the_end_of_a_line() {
        let mut keeper = TextKeeper::new(100);
        keeper.push_inline("a\nb");
        keeper.next_cell(1);
        keeper.next_cell(1);
        keeper.push_inline(" c ");
        keeper.next_cell(3);
        keeper.break_line();
        keeper.next_cell(2);
        keeper.push_inline("d");
        assert_eq!(keeper.finish().text, "a b\t\tc\n\t\td");
    }
}
