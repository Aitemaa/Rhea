//! A one-line text editor: caret, selection and the usual keys.

const MAX_CHARS: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextEdit {
    chars: Vec<char>,
    caret: usize,
    anchor: usize,
}

impl TextEdit {
    /// Starts with everything selected, so typing replaces the old value.
    pub fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().take(MAX_CHARS).collect();
        Self {
            caret: chars.len(),
            anchor: 0,
            chars,
        }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// Selected character range, empty when there is only a caret.
    pub fn selection(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn prefix(&self, len: usize) -> String {
        self.chars.iter().take(len).collect()
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.chars.len();
    }

    pub fn place(&mut self, caret: usize, extend: bool) {
        self.caret = caret.min(self.chars.len());
        if !extend {
            self.anchor = self.caret;
        }
    }

    pub fn insert(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.delete_selection();
        if self.chars.len() < MAX_CHARS {
            self.chars.insert(self.caret, ch);
            self.place(self.caret + 1, false);
        }
    }

    fn delete_selection(&mut self) -> bool {
        let range = self.selection();
        if range.is_empty() {
            return false;
        }
        self.chars.drain(range.clone());
        self.place(range.start, false);
        true
    }

    pub fn backspace(&mut self) {
        if !self.delete_selection() && self.caret > 0 {
            self.chars.remove(self.caret - 1);
            self.place(self.caret - 1, false);
        }
    }

    pub fn delete(&mut self) {
        if !self.delete_selection() && self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }

    pub fn left(&mut self, extend: bool) {
        let range = self.selection();
        if extend || range.is_empty() {
            self.place(self.caret.saturating_sub(1), extend);
        } else {
            self.place(range.start, false);
        }
    }

    pub fn right(&mut self, extend: bool) {
        let range = self.selection();
        if extend || range.is_empty() {
            self.place(self.caret + 1, extend);
        } else {
            self.place(range.end, false);
        }
    }

    pub fn home(&mut self, extend: bool) {
        self.place(0, extend);
    }

    pub fn end(&mut self, extend: bool) {
        self.place(self.chars.len(), extend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_replaces_the_selected_value() {
        let mut e = TextEdit::new("35");
        e.insert('2');
        e.insert('7');
        e.insert('\r');
        assert_eq!(e.text(), "27");
        e.backspace();
        assert_eq!(e.text(), "2");
    }

    #[test]
    fn caret_moves_and_selects() {
        let mut e = TextEdit::new("Ace");
        e.left(false);
        assert_eq!((e.caret(), e.selection().is_empty()), (0, true));
        e.right(true);
        e.right(true);
        assert_eq!(e.selection(), 0..2);
        e.delete();
        assert_eq!(e.text(), "e");
        e.end(false);
        e.insert('é');
        e.home(false);
        e.delete();
        assert_eq!(e.text(), "é");
        e.place(99, false);
        assert_eq!(e.caret(), 1);
    }
}
