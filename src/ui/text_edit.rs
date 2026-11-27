//! Single-line text editing state: the text plus a selection, with the
//! caret/selection operations a text box needs. Offsets are UTF-8 byte
//! indices that always sit on `char` boundaries.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    /// Where the selection started (stays put while extending).
    pub anchor: usize,
    /// The caret: the moving end of the selection.
    pub cursor: usize,
}

impl TextEdit {
    /// Start editing with the whole text selected, like clicking into a
    /// field with the keyboard: typing replaces it.
    pub fn new(text: String) -> Self {
        let end = text.len();
        Self { text, anchor: end, cursor: end }
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Move the caret; `extend` keeps the anchor (shift held).
    pub fn set_cursor(&mut self, at: usize, extend: bool) {
        let at = self.clamp(at);
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Select the word (run of letters/digits, or of other non-space
    /// characters) around `at`.
    pub fn select_word(&mut self, at: usize) {
        let at = self.clamp(at);
        let class = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
        // the character under the caret, or the one before it at the end
        let probe = self.text[at..].chars().next().or_else(|| self.text[..at].chars().next_back());
        let Some(k) = probe.map(class) else { return };
        let start = self.text[..at].char_indices().rev().take_while(|(_, c)| class(*c) == k).last().map_or(at, |(i, _)| i);
        let end = self.text[at..].char_indices().find(|(_, c)| class(*c) != k).map_or(self.text.len(), |(i, _)| at + i);
        self.anchor = start;
        self.cursor = end;
    }

    pub fn left(&mut self, extend: bool, word: bool) {
        if self.has_selection() && !extend {
            let s = self.selection().start;
            self.set_cursor(s, false);
        } else {
            let to = if word { self.word_start(self.cursor) } else { self.prev(self.cursor) };
            self.set_cursor(to, extend);
        }
    }

    pub fn right(&mut self, extend: bool, word: bool) {
        if self.has_selection() && !extend {
            let e = self.selection().end;
            self.set_cursor(e, false);
        } else {
            let to = if word { self.word_end(self.cursor) } else { self.next(self.cursor) };
            self.set_cursor(to, extend);
        }
    }

    /// Replace the selection with `s` (typing, pasting).
    pub fn insert(&mut self, s: &str) {
        let r = self.selection();
        self.text.replace_range(r.clone(), s);
        let at = r.start + s.len();
        self.anchor = at;
        self.cursor = at;
    }

    pub fn backspace(&mut self, word: bool) {
        if !self.has_selection() {
            self.anchor = if word { self.word_start(self.cursor) } else { self.prev(self.cursor) };
        }
        self.insert("");
    }

    pub fn delete(&mut self, word: bool) {
        if !self.has_selection() {
            self.anchor = if word { self.word_end(self.cursor) } else { self.next(self.cursor) };
        }
        self.insert("");
    }

    fn clamp(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn prev(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }

    fn word_start(&self, at: usize) -> usize {
        let before = &self.text[..at];
        let trimmed = before.trim_end();
        trimmed.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8())
    }

    fn word_end(&self, at: usize) -> usize {
        let after = &self.text[at..];
        let skip = after.len() - after.trim_start().len();
        let rest = &after[skip..];
        at + skip + rest.find(char::is_whitespace).unwrap_or(rest.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_replaces_the_selection() {
        let mut e = TextEdit::new("Kodak Portra".into());
        e.set_cursor(0, false);
        e.set_cursor(5, true);
        assert_eq!(e.selected_text(), "Kodak");
        e.insert("Fuji");
        assert_eq!(e.text, "Fuji Portra");
        assert_eq!((e.anchor, e.cursor), (4, 4));
    }

    #[test]
    fn caret_moves_and_extends() {
        let mut e = TextEdit::new("ab cd".into());
        assert_eq!(e.cursor, 5);
        e.left(false, false);
        e.left(true, false);
        assert_eq!(e.selected_text(), "c");
        e.left(false, false); // collapses to the selection start
        assert_eq!((e.anchor, e.cursor), (3, 3));
        e.left(true, true);
        assert_eq!(e.selected_text(), "ab ");
        e.right(false, true);
        assert_eq!(e.cursor, 3);
        e.right(false, true);
        assert_eq!(e.cursor, 5);
    }

    #[test]
    fn deleting_and_words() {
        let mut e = TextEdit::new("Portra 400 pushed".into());
        e.backspace(true);
        assert_eq!(e.text, "Portra 400 ");
        e.backspace(false);
        assert_eq!(e.text, "Portra 400");
        e.set_cursor(0, false);
        e.delete(true);
        assert_eq!(e.text, " 400");
        e.select_word(2);
        assert_eq!(e.selected_text(), "400");
        e.select_word(4); // at the end: the word before
        assert_eq!(e.selected_text(), "400");
    }

    #[test]
    fn unicode_is_respected() {
        let mut e = TextEdit::new("Ilford Delta 3200 — ö".into());
        e.backspace(false);
        assert_eq!(e.text, "Ilford Delta 3200 — ");
        e.set_cursor(e.text.len() - 1, false);
        e.left(true, false);
        assert_eq!(e.selected_text(), "—");
        e.set_cursor(1000, false);
        assert_eq!(e.cursor, e.text.len());
    }
}
