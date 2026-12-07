//! A small text editor widget: buffer, cursor, scrolling, auto-indent,
//! syntax colours, and software drawing onto a `Canvas`.
use crate::font::{FONT_H, FONT_W};
use crate::render::Canvas;
use crate::scene::Color;

pub const LINE_H: usize = FONT_H + 2;
pub const STATUS_ROWS: usize = 6;
pub const STATUS_H: usize = STATUS_ROWS * LINE_H + 10;
const PAD: usize = 6;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum KeyResult {
    None,
    Moved,
    Edited,
}

pub struct Editor {
    pub lines: Vec<Vec<char>>,
    pub cx: usize,
    pub cy: usize,
    pub top: usize,
    pub left: usize,
}

const KEYWORDS: &[&str] = &[
    "let", "fn", "if", "else", "while", "for", "in", "return", "break", "continue", "plot", "true", "false", "nil",
];

impl Editor {
    pub fn new(text: &str) -> Self {
        let mut lines: Vec<Vec<char>> = text.replace('\r', "").split('\n').map(|l| l.chars().collect()).collect();
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Editor { lines, cx: 0, cy: 0, top: 0, left: 0 }
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(|l| l.iter().collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    pub fn gutter_w(&self) -> usize {
        let digits = self.lines.len().to_string().len().max(3);
        digits * FONT_W + 12
    }

    pub fn rows_visible(&self, h: usize) -> usize {
        (h.saturating_sub(STATUS_H) / LINE_H).max(1)
    }

    pub fn cols_visible(&self, w: usize) -> usize {
        (w.saturating_sub(self.gutter_w() + PAD * 2) / FONT_W).max(1)
    }

    pub fn ensure_visible(&mut self, w: usize, h: usize) {
        let (rows, cols) = (self.rows_visible(h), self.cols_visible(w));
        if self.cy < self.top {
            self.top = self.cy;
        }
        if self.cy >= self.top + rows {
            self.top = self.cy + 1 - rows;
        }
        if self.cx < self.left {
            self.left = self.cx;
        }
        if self.cx >= self.left + cols {
            self.left = self.cx + 1 - cols;
        }
    }

    fn clamp_cx(&mut self) {
        self.cx = self.cx.min(self.lines[self.cy].len());
    }

    pub fn insert(&mut self, c: char) {
        // typing '}' on an otherwise blank, indented line dedents one level
        if c == '}' {
            let line = &mut self.lines[self.cy];
            if self.cx >= 4 && line[..self.cx].iter().all(|ch| *ch == ' ') {
                line.drain(self.cx - 4..self.cx);
                self.cx -= 4;
            }
        }
        self.lines[self.cy].insert(self.cx, c);
        self.cx += 1;
    }

    pub fn newline(&mut self) {
        let line = &self.lines[self.cy];
        let mut indent = line.iter().take_while(|c| **c == ' ').count().min(self.cx);
        let before: String = line[..self.cx].iter().collect();
        if before.trim_end().ends_with('{') {
            indent += 4;
        }
        let rest = self.lines[self.cy].split_off(self.cx);
        let mut new_line = vec![' '; indent];
        new_line.extend(rest);
        self.lines.insert(self.cy + 1, new_line);
        self.cy += 1;
        self.cx = indent;
    }

    pub fn backspace(&mut self) {
        if self.cx > 0 {
            self.cx -= 1;
            self.lines[self.cy].remove(self.cx);
        } else if self.cy > 0 {
            let cur = self.lines.remove(self.cy);
            self.cy -= 1;
            self.cx = self.lines[self.cy].len();
            self.lines[self.cy].extend(cur);
        }
    }

    pub fn delete(&mut self) {
        if self.cx < self.lines[self.cy].len() {
            self.lines[self.cy].remove(self.cx);
        } else if self.cy + 1 < self.lines.len() {
            let next = self.lines.remove(self.cy + 1);
            self.lines[self.cy].extend(next);
        }
    }

    pub fn tab(&mut self) {
        let n = 4 - self.cx % 4;
        for _ in 0..n {
            self.insert(' ');
        }
    }

    pub fn scroll(&mut self, delta: i32) {
        let max = self.lines.len().saturating_sub(1) as i64;
        self.top = (self.top as i64 + delta as i64).clamp(0, max) as usize;
    }

    /// Place the cursor from pixel coordinates relative to the pane's top-left.
    pub fn click(&mut self, x: i64, y: i64) {
        let row = (y.max(0) as usize / LINE_H + self.top).min(self.lines.len() - 1);
        let col = ((x - self.gutter_w() as i64 - PAD as i64).max(0) as usize + FONT_W / 2) / FONT_W + self.left;
        self.cy = row;
        self.cx = col.min(self.lines[row].len());
    }

    /// Handle a non-modified key by keysym. Printable ASCII inserts text.
    pub fn handle_key(&mut self, sym: u32) -> KeyResult {
        match sym {
            0x20..=0x7e => {
                self.insert(sym as u8 as char);
                KeyResult::Edited
            }
            0xff0d | 0xff8d => {
                self.newline();
                KeyResult::Edited
            }
            0xff08 => {
                self.backspace();
                KeyResult::Edited
            }
            0xffff => {
                self.delete();
                KeyResult::Edited
            }
            0xff09 => {
                self.tab();
                KeyResult::Edited
            }
            0xff51 => {
                if self.cx > 0 {
                    self.cx -= 1;
                } else if self.cy > 0 {
                    self.cy -= 1;
                    self.cx = self.lines[self.cy].len();
                }
                KeyResult::Moved
            }
            0xff53 => {
                if self.cx < self.lines[self.cy].len() {
                    self.cx += 1;
                } else if self.cy + 1 < self.lines.len() {
                    self.cy += 1;
                    self.cx = 0;
                }
                KeyResult::Moved
            }
            0xff52 => {
                if self.cy > 0 {
                    self.cy -= 1;
                    self.clamp_cx();
                }
                KeyResult::Moved
            }
            0xff54 => {
                if self.cy + 1 < self.lines.len() {
                    self.cy += 1;
                    self.clamp_cx();
                }
                KeyResult::Moved
            }
            0xff50 => {
                self.cx = 0;
                KeyResult::Moved
            }
            0xff57 => {
                self.cx = self.lines[self.cy].len();
                KeyResult::Moved
            }
            0xff55 => {
                self.cy = self.cy.saturating_sub(20);
                self.clamp_cx();
                KeyResult::Moved
            }
            0xff56 => {
                self.cy = (self.cy + 20).min(self.lines.len() - 1);
                self.clamp_cx();
                KeyResult::Moved
            }
            _ => KeyResult::None,
        }
    }

    /// Per-character syntax colours for one line.
    pub fn colorize(line: &[char]) -> Vec<Color> {
        let (base, kw, builtin, num, string, comment) = (
            Color(30, 30, 30),
            Color(0, 92, 197),
            Color(111, 66, 193),
            Color(200, 100, 0),
            Color(20, 130, 60),
            Color(130, 130, 130),
        );
        let mut out = vec![base; line.len()];
        let mut i = 0;
        while i < line.len() {
            let c = line[i];
            if c == '#' || (c == '/' && line.get(i + 1) == Some(&'/')) {
                out[i..].fill(comment);
                break;
            }
            if c == '"' {
                let s = i;
                i += 1;
                while i < line.len() && line[i] != '"' {
                    if line[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                let e = (i + 1).min(line.len());
                out[s..e].fill(string);
                i = e;
                continue;
            }
            if c.is_ascii_digit() {
                let s = i;
                while i < line.len() && (line[i].is_ascii_digit() || line[i] == '.') {
                    i += 1;
                }
                out[s..i].fill(num);
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let s = i;
                while i < line.len() && (line[i].is_alphanumeric() || line[i] == '_') {
                    i += 1;
                }
                let word: String = line[s..i].iter().collect();
                if KEYWORDS.contains(&word.as_str()) {
                    out[s..i].fill(kw);
                } else if crate::builtins::find(&word).is_some() {
                    out[s..i].fill(builtin);
                }
                continue;
            }
            i += 1;
        }
        out
    }

    /// Draw the editor into the left `w` x `h` region of `cv`.
    pub fn draw(&self, cv: &mut Canvas, w: usize, h: usize, focused: bool, status: &str, status_color: Color) {
        let (wi, hi) = (w as i64, h as i64);
        cv.fill_rect(0, 0, wi, hi, Color(252, 252, 250));
        let gut = self.gutter_w();
        cv.fill_rect(0, 0, gut as i64, hi, Color(240, 240, 236));
        let rows = self.rows_visible(h);
        let cols = self.cols_visible(w);
        let text_clip = (gut as i64, 0, wi - 1, (STATUS_H.min(h) as i64).max(hi - STATUS_H as i64));
        for r in 0..rows {
            let li = self.top + r;
            if li >= self.lines.len() {
                break;
            }
            let y = (r * LINE_H + 1) as i64;
            if focused && li == self.cy {
                cv.fill_rect(gut as i64, (r * LINE_H) as i64, wi - gut as i64 - 1, LINE_H as i64, Color(236, 242, 252));
            }
            let num = (li + 1).to_string();
            let nx = (gut - 8 - num.len() * FONT_W) as i64;
            let ncol = if li == self.cy { Color(60, 60, 60) } else { Color(160, 160, 160) };
            for (k, ch) in num.chars().enumerate() {
                cv.glyph(nx + (k * FONT_W) as i64, y, ch, ncol, (0, 0, gut as i64, hi));
            }
            let line = &self.lines[li];
            let colors = Self::colorize(line);
            for c in self.left..line.len().min(self.left + cols + 1) {
                let x = (gut + PAD + (c - self.left) * FONT_W) as i64;
                cv.glyph(x, y, line[c], colors[c], text_clip);
            }
        }
        if focused && self.cy >= self.top && self.cy < self.top + rows && self.cx >= self.left {
            let x = (gut + PAD + (self.cx - self.left) * FONT_W) as i64;
            cv.fill_rect(x, ((self.cy - self.top) * LINE_H + 1) as i64, 2, (LINE_H - 2) as i64, Color(20, 20, 20));
        }
        // status area: errors, program output, notes
        let sy = hi - STATUS_H as i64;
        cv.fill_rect(0, sy, wi, STATUS_H as i64, Color(244, 244, 242));
        cv.fill_rect(0, sy, wi, 1, Color(205, 205, 200));
        let width_chars = ((w.saturating_sub(PAD * 2)) / FONT_W).max(1);
        let mut wrapped: Vec<String> = Vec::new();
        for l in status.lines() {
            let chars: Vec<char> = l.chars().collect();
            if chars.is_empty() {
                wrapped.push(String::new());
            }
            for chunk in chars.chunks(width_chars) {
                wrapped.push(chunk.iter().collect());
            }
        }
        let shown = wrapped.len().min(STATUS_ROWS);
        let start = if status_color == Color(180, 30, 30) { 0 } else { wrapped.len() - shown };
        for (k, l) in wrapped.iter().skip(start).take(shown).enumerate() {
            for (ci, ch) in l.chars().enumerate() {
                cv.glyph((PAD + ci * FONT_W) as i64, sy + 5 + (k * LINE_H) as i64, ch, status_color, (0, sy, wi - 1, hi));
            }
        }
        cv.fill_rect(wi - 1, 0, 1, hi, Color(200, 200, 196));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Editor {
        let mut e = Editor::new("");
        for ch in s.chars() {
            if ch == '\n' {
                e.handle_key(0xff0d);
            } else {
                e.handle_key(ch as u32);
            }
        }
        e
    }

    #[test]
    fn typing_and_editing() {
        let mut e = typed("plot x^2;");
        assert_eq!(e.text(), "plot x^2;");
        e.backspace();
        e.backspace();
        assert_eq!(e.text(), "plot x^");
        e.handle_key(0xff50);
        e.delete();
        assert_eq!(e.text(), "lot x^");
    }

    #[test]
    fn auto_indent_and_dedent() {
        let e = typed("fn f(x) {\nreturn x;\n}");
        assert_eq!(e.text(), "fn f(x) {\n    return x;\n}");
        let mut e = Editor::new("a\nb");
        e.cy = 1;
        e.cx = 0;
        e.backspace();
        assert_eq!(e.text(), "ab");
        assert_eq!((e.cy, e.cx), (0, 1));
    }

    #[test]
    fn click_places_cursor() {
        let mut e = Editor::new("hello\nworld");
        let g = e.gutter_w() as i64 + PAD as i64;
        e.click(g + 3 * FONT_W as i64, LINE_H as i64 + 2);
        assert_eq!((e.cy, e.cx), (1, 3));
        e.click(5000, 0);
        assert_eq!((e.cy, e.cx), (0, 5));
    }

    #[test]
    fn scrolling_keeps_cursor_visible() {
        let text = (0..100).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        let mut e = Editor::new(&text);
        e.cy = 99;
        e.ensure_visible(400, 300);
        assert!(e.top + e.rows_visible(300) > 99 && e.top <= 99);
    }

    #[test]
    fn syntax_colors_classify_tokens() {
        let line: Vec<char> = "let a = 12; // hi".chars().collect();
        let c = Editor::colorize(&line);
        assert_eq!(c[0], Color(0, 92, 197)); // keyword
        assert_eq!(c[8], Color(200, 100, 0)); // number
        assert_eq!(c[13], Color(130, 130, 130)); // comment
    }
}
