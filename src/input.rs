use unicode_width::UnicodeWidthChar;

#[derive(Debug, Default, Clone)]
pub struct TextInput {
    text: String,
    cursor: usize, // byte index in `text`, always on a UTF-8 char boundary
}

pub struct WrappedInput {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

impl TextInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor_char_index(&self) -> usize {
        self.text[..self.cursor].chars().count()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &normalized);
        self.cursor += normalized.len();
    }

    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.prev_char_boundary(self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_char_boundary(self.cursor);
        self.text.drain(self.cursor..next);
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut pos = self.cursor;
        // Skip trailing whitespace
        while pos > 0 {
            let prev = self.prev_char_boundary(pos);
            let ch = self.text[prev..pos].chars().next().unwrap();
            if ch.is_whitespace() && ch != '\n' {
                pos = prev;
            } else {
                break;
            }
        }
        // Delete word characters
        while pos > 0 {
            let prev = self.prev_char_boundary(pos);
            let ch = self.text[prev..pos].chars().next().unwrap();
            if ch.is_whitespace() {
                break;
            }
            pos = prev;
        }
        if pos == self.cursor {
            pos = self.prev_char_boundary(self.cursor);
        }
        self.text.drain(pos..self.cursor);
        self.cursor = pos;
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor = self.prev_char_boundary(self.cursor);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor = self.next_char_boundary(self.cursor);
        }
    }

    pub fn move_home(&mut self) {
        let before = &self.text[..self.cursor];
        self.cursor = match before.rfind('\n') {
            Some(nl) => nl + 1,
            None => 0,
        };
    }

    pub fn move_end(&mut self) {
        let after = &self.text[self.cursor..];
        self.cursor = match after.find('\n') {
            Some(nl) => self.cursor + nl,
            None => self.text.len(),
        };
    }

    pub fn move_up(&mut self) -> bool {
        let before = &self.text[..self.cursor];
        let Some(cur_line_start_nl) = before.rfind('\n') else {
            return false;
        };
        let col_chars = self.text[cur_line_start_nl + 1..self.cursor].chars().count();
        let prev_before = &self.text[..cur_line_start_nl];
        let prev_line_start = match prev_before.rfind('\n') {
            Some(nl) => nl + 1,
            None => 0,
        };
        let prev_line = &self.text[prev_line_start..cur_line_start_nl];
        let mut new_pos = prev_line_start;
        for (i, ch) in prev_line.chars().enumerate() {
            if i >= col_chars {
                break;
            }
            new_pos += ch.len_utf8();
        }
        self.cursor = new_pos;
        true
    }

    pub fn move_down(&mut self) -> bool {
        let before = &self.text[..self.cursor];
        let cur_line_start = match before.rfind('\n') {
            Some(nl) => nl + 1,
            None => 0,
        };
        let col_chars = self.text[cur_line_start..self.cursor].chars().count();
        let after = &self.text[self.cursor..];
        let Some(rel_nl) = after.find('\n') else {
            return false;
        };
        let next_line_start = self.cursor + rel_nl + 1;
        let next_after = &self.text[next_line_start..];
        let next_line_end = match next_after.find('\n') {
            Some(nl) => next_line_start + nl,
            None => self.text.len(),
        };
        let next_line = &self.text[next_line_start..next_line_end];
        let mut new_pos = next_line_start;
        for (i, ch) in next_line.chars().enumerate() {
            if i >= col_chars {
                break;
            }
            new_pos += ch.len_utf8();
        }
        self.cursor = new_pos;
        true
    }

    /// Wrap the text to `max_width` columns (minimum 1) and return visual lines
    /// along with the visual `(cursor_row, cursor_col)`.
    pub fn wrap(&self, max_width: usize) -> WrappedInput {
        let width = max_width.max(1);
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut current_w = 0usize;
        let mut cursor_row = 0usize;
        let mut cursor_col = 0usize;
        let mut cursor_found = false;

        for (byte_idx, ch) in self.text.char_indices() {
            if byte_idx == self.cursor {
                cursor_row = lines.len();
                cursor_col = current_w;
                cursor_found = true;
            }

            if ch == '\n' {
                lines.push(std::mem::take(&mut current));
                current_w = 0;
                continue;
            }

            let cw = ch.width().unwrap_or(0);
            if current_w + cw > width && current_w > 0 {
                lines.push(std::mem::take(&mut current));
                current_w = 0;
                if byte_idx == self.cursor {
                    cursor_row = lines.len();
                    cursor_col = 0;
                }
            }
            current.push(ch);
            current_w += cw;
        }

        if !cursor_found {
            cursor_row = lines.len();
            cursor_col = current_w;
        }

        lines.push(current);

        // If cursor sits right at the wrap edge, clamp it cleanly
        if cursor_col >= width && width > 1 {
            // Keep cursor visible on next line if full
            if cursor_row + 1 == lines.len() && lines[cursor_row].chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() >= width {
                lines.push(String::new());
                cursor_row += 1;
                cursor_col = 0;
            } else {
                cursor_col = width.saturating_sub(1);
            }
        }

        WrappedInput {
            lines,
            cursor_row,
            cursor_col,
        }
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        let mut i = idx.saturating_sub(1);
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        let mut i = (idx + 1).min(self.text.len());
        while i < self.text.len() && !self.text.is_char_boundary(i) {
            i += 1;
        }
        i
    }
}
