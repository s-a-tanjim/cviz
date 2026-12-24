//! Single-line text field used for search queries.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Default)]
pub struct LineInput {
    text: String,
    cursor: usize, // UTF-8 byte boundary
}

impl From<&str> for LineInput {
    fn from(s: &str) -> Self {
        let mut input = Self::default();
        input.insert(s);
        input
    }
}

impl LineInput {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn before_cursor(&self) -> &str {
        &self.text[..self.cursor]
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    /// Insert typed or pasted text; line breaks and other control characters become spaces.
    pub fn insert(&mut self, s: &str) {
        let clean: String = s
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    /// Apply an editing key. Returns whether the text changed.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let before = self.text.len();
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i);
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8());
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u') => self.clear(),
                KeyCode::Char('w') => {
                    let head = self.text[..self.cursor].trim_end();
                    let start = head
                        .char_indices()
                        .rev()
                        .find(|(_, c)| c.is_whitespace())
                        .map_or(0, |(i, c)| i + c.len_utf8());
                    self.text.drain(start..self.cursor);
                    self.cursor = start;
                }
                KeyCode::Char('a') => self.cursor = 0,
                KeyCode::Char('e') => self.cursor = self.text.len(),
                _ => {}
            }
            return self.text.len() != before;
        }
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::ALT) => {
                self.insert(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace => {
                if let Some(start) = prev {
                    self.text.drain(start..self.cursor);
                    self.cursor = start;
                }
            }
            KeyCode::Delete => {
                if let Some(end) = next {
                    self.text.drain(self.cursor..end);
                }
            }
            KeyCode::Left => self.cursor = prev.unwrap_or(0),
            KeyCode::Right => self.cursor = next.unwrap_or(self.cursor),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            _ => {}
        }
        self.text.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_respect_char_boundaries_and_words() {
        let press = |input: &mut LineInput, code, ctrl: bool| {
            let mods = if ctrl {
                KeyModifiers::CONTROL
            } else {
                KeyModifiers::NONE
            };
            input.handle_key(KeyEvent::new(code, mods))
        };
        let mut input = LineInput::from("foo é界\nbar");
        assert_eq!(input.text(), "foo é界 bar");
        assert!(press(&mut input, KeyCode::Char('w'), true));
        assert_eq!(input.text(), "foo é界 ");
        press(&mut input, KeyCode::Backspace, false);
        press(&mut input, KeyCode::Backspace, false);
        assert!(!press(&mut input, KeyCode::Left, false));
        press(&mut input, KeyCode::Char('x'), false);
        assert_eq!(input.text(), "foo xé");
        assert_eq!(input.before_cursor(), "foo x");
        press(&mut input, KeyCode::Delete, false);
        assert_eq!(input.text(), "foo x");
        press(&mut input, KeyCode::Char('u'), true);
        assert!(input.is_empty());
        assert!(!press(&mut input, KeyCode::Backspace, false));
    }
}
