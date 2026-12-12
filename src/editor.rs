//! A small text editor widget: buffer, cursor, scrolling, auto-indent,
//! syntax colours, and software drawing onto a `Canvas`.
use crate::font::{FONT_H, FONT_W};
use crate::render::Canvas;
use crate::scene::Color;

pub const LINE_H: usize = FONT_H + 2;
pub const STATUS_ROWS: usize = 6;
pub const STATUS_H: usize = STATUS_ROWS * LINE_H + 10;
const PAD: usize = 6;
const BAR: i64 = 9;
/// Gap between the scrollbar and the pane's right edge, where the divider handle lives.
const BAR_GAP: i64 = 5;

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
    /// Other end of the selection (row, col); the cursor is the moving end.
    pub anchor: Option<(usize, usize)>,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    group: Option<Group>,
    /// Cursor position the view was last scrolled to follow; wheel scrolling must not be undone.
    seen: (usize, usize),
}

/// Text and cursor at one moment, for undo/redo.
#[derive(Clone)]
struct Snap {
    lines: Vec<Vec<char>>,
    cx: usize,
    cy: usize,
}

/// Consecutive edits of the same kind form one undo step (typing a word, a run of backspaces).
#[derive(Clone, Copy, PartialEq)]
enum Group {
    Typing,
    Deleting,
    Other,
}

const UNDO_LIMIT: usize = 500;

const KEYWORDS: &[&str] = &[
    "let", "fn", "if", "else", "while", "for", "in", "return", "break", "continue", "plot", "import", "true", "false", "nil",
];

impl Editor {
    pub fn new(text: &str) -> Self {
        let mut lines: Vec<Vec<char>> = text.replace('\r', "").split('\n').map(|l| l.chars().collect()).collect();
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Editor { lines, cx: 0, cy: 0, top: 0, left: 0, anchor: None, undo: Vec::new(), redo: Vec::new(), group: None, seen: (usize::MAX, 0) }
    }

    fn snap(&self) -> Snap {
        Snap { lines: self.lines.clone(), cx: self.cx, cy: self.cy }
    }

    /// Call before changing the text: remembers the current state unless this edit continues the
    /// previous undo step. A new edit discards the redo history.
    fn record(&mut self, kind: Group) {
        let continues = kind != Group::Other && self.group == Some(kind);
        self.group = Some(kind);
        if continues || self.undo.last().is_some_and(|s| s.lines == self.lines) {
            return;
        }
        self.undo.push(self.snap());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn restore(&mut self, s: Snap) {
        self.lines = s.lines;
        self.cy = s.cy.min(self.lines.len() - 1);
        self.cx = s.cx.min(self.lines[self.cy].len());
        self.anchor = None;
        self.group = None;
    }

    /// Undo the last edit step. Returns false when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        let now = self.snap();
        self.redo.push(now);
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let now = self.snap();
        self.undo.push(now);
        self.restore(s);
        true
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
        // only follow the cursor when it moved, so scrolling with the wheel or a bar sticks
        if self.seen == (self.cy, self.cx) {
            return;
        }
        self.seen = (self.cy, self.cx);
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

    /// Ordered selection ((row, col), (row, col)), or None when empty.
    pub fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        // clamp so a stale position can never index outside the text
        let clamp = |(r, c): (usize, usize)| {
            let r = r.min(self.lines.len() - 1);
            (r, c.min(self.lines[r].len()))
        };
        let a = clamp(self.anchor?);
        let b = clamp((self.cy, self.cx));
        if a == b {
            None
        } else if a < b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub fn selected_text(&self) -> String {
        let Some((s, e)) = self.selection() else { return String::new() };
        let mut out = String::new();
        for r in s.0..=e.0 {
            let line = &self.lines[r];
            let from = if r == s.0 { s.1 } else { 0 };
            let to = if r == e.0 { e.1 } else { line.len() };
            out.extend(&line[from..to]);
            if r != e.0 {
                out.push('\n');
            }
        }
        out
    }

    /// Remove the selected text (if any) and put the cursor where it was. Returns whether anything was removed.
    pub fn delete_selection(&mut self) -> bool {
        let sel = self.selection();
        self.anchor = None;
        let Some((s, e)) = sel else { return false };
        self.record(Group::Other);
        if s.0 == e.0 {
            self.lines[s.0].drain(s.1..e.1);
        } else {
            let tail = self.lines[e.0].split_off(e.1);
            self.lines[s.0].truncate(s.1);
            self.lines[s.0].extend(tail);
            self.lines.drain(s.0 + 1..=e.0);
        }
        self.cy = s.0;
        self.cx = s.1;
        true
    }

    pub fn select_all(&mut self) {
        self.group = None;
        self.anchor = Some((0, 0));
        self.cy = self.lines.len() - 1;
        self.cx = self.lines[self.cy].len();
    }

    /// Select the word (or single symbol) under the cursor.
    pub fn select_word(&mut self) {
        let line = &self.lines[self.cy];
        if line.is_empty() {
            return;
        }
        let i = self.cx.min(line.len() - 1);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let (mut a, mut b) = (i, i + 1);
        if is_word(line[i]) {
            while a > 0 && is_word(line[a - 1]) {
                a -= 1;
            }
            while b < line.len() && is_word(line[b]) {
                b += 1;
            }
        }
        self.anchor = Some((self.cy, a));
        self.cx = b;
    }

    fn begin_move(&mut self, shift: bool) {
        self.group = None;
        if shift {
            if self.anchor.is_none() {
                self.anchor = Some((self.cy, self.cx));
            }
        } else {
            self.anchor = None;
        }
    }

    pub fn insert(&mut self, c: char) {
        self.record(if self.selection().is_some() { Group::Other } else { Group::Typing });
        self.insert_raw(c);
        // a space or punctuation ends the undo step, so undo works word by word
        if !(c.is_alphanumeric() || c == '_') && self.group == Some(Group::Typing) {
            self.group = None;
        }
    }

    fn insert_raw(&mut self, c: char) {
        self.delete_selection();
        // typing '}' on an otherwise blank, indented line dedents one level
        self.clamp_cx();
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

    /// Insert pasted text at the cursor (replacing any selection). No auto-indent; tabs become 4 spaces.
    pub fn insert_text(&mut self, text: &str) {
        self.record(Group::Other);
        self.delete_selection();
        let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        let mut parts = text.split('\n');
        let first = parts.next().unwrap_or("");
        let tail = self.lines[self.cy].split_off(self.cx);
        self.lines[self.cy].extend(first.chars());
        self.cx = self.lines[self.cy].len();
        for p in parts {
            self.cy += 1;
            self.lines.insert(self.cy, p.chars().collect());
            self.cx = p.chars().count();
        }
        self.lines[self.cy].extend(tail);
    }

    pub fn newline(&mut self) {
        self.record(Group::Other);
        self.delete_selection();
        self.clamp_cx();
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
        if self.selection().is_some() {
            self.delete_selection();
            return;
        }
        self.anchor = None; // an empty selection (click, then backspace) must not outlive the edit
        self.record(Group::Deleting);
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
        if self.selection().is_some() {
            self.delete_selection();
            return;
        }
        self.anchor = None;
        self.record(Group::Deleting);
        if self.cx < self.lines[self.cy].len() {
            self.lines[self.cy].remove(self.cx);
        } else if self.cy + 1 < self.lines.len() {
            let next = self.lines.remove(self.cy + 1);
            self.lines[self.cy].extend(next);
        }
    }

    pub fn tab(&mut self) {
        self.record(Group::Other);
        let n = 4 - self.cx % 4;
        for _ in 0..n {
            self.insert_raw(' ');
        }
    }

    pub fn scroll(&mut self, delta: i32) {
        let max = self.lines.len().saturating_sub(1) as i64;
        self.top = (self.top as i64 + delta as i64).clamp(0, max) as usize;
    }

    pub fn scroll_h(&mut self, delta: i32) {
        let max = self.max_line_len().saturating_sub(1) as i64;
        self.left = (self.left as i64 + delta as i64).clamp(0, max) as usize;
    }

    fn max_line_len(&self) -> usize {
        self.lines.iter().map(|l| l.len()).max().unwrap_or(0) + 1
    }

    fn text_h(h: usize) -> i64 {
        h.saturating_sub(STATUS_H).max(1) as i64
    }

    /// Vertical scrollbar thumb (y0, y1), when there is more text than fits.
    pub fn vthumb(&self, h: usize) -> Option<(i64, i64)> {
        let (total, rows) = (self.lines.len(), self.rows_visible(h));
        if total <= rows {
            return None;
        }
        let th = Self::text_h(h);
        let len = (th * rows as i64 / total as i64).max(24).min(th);
        let y0 = (th - len) * self.top as i64 / (total as i64 - 1).max(1);
        Some((y0, y0 + len))
    }

    /// Horizontal scrollbar thumb (x0, x1) along the text area, when lines are wider than the pane.
    pub fn hthumb(&self, w: usize) -> Option<(i64, i64)> {
        let (total, cols) = (self.max_line_len(), self.cols_visible(w));
        if total <= cols {
            return None;
        }
        let (g, track) = (self.gutter_w() as i64, (w as i64 - self.gutter_w() as i64 - BAR - BAR_GAP).max(1));
        let len = (track * cols as i64 / total as i64).max(24).min(track);
        let x0 = g + (track - len) * self.left as i64 / (total as i64 - 1).max(1);
        Some((x0, x0 + len))
    }

    /// Which scrollbar is at this pixel of the pane (if any): `Some(true)` vertical, `Some(false)` horizontal.
    pub fn bar_at(&self, x: i64, y: i64, w: usize, h: usize) -> Option<bool> {
        let th = Self::text_h(h);
        if self.vthumb(h).is_some() && x >= w as i64 - BAR - BAR_GAP && x < w as i64 - BAR_GAP && y < th {
            return Some(true);
        }
        if self.hthumb(w).is_some() && y >= th - BAR && y < th && x >= self.gutter_w() as i64 {
            return Some(false);
        }
        None
    }

    /// Drag a scrollbar so its thumb is centred on the pointer.
    pub fn drag_bar(&mut self, vertical: bool, x: i64, y: i64, w: usize, h: usize) {
        if vertical {
            if let Some((a, b)) = self.vthumb(h) {
                let (th, len) = (Self::text_h(h), b - a);
                let f = ((y - len / 2) as f64 / (th - len).max(1) as f64).clamp(0.0, 1.0);
                self.top = (f * (self.lines.len() - 1) as f64).round() as usize;
            }
        } else if let Some((a, b)) = self.hthumb(w) {
            let (g, track, len) = (self.gutter_w() as i64, (w as i64 - self.gutter_w() as i64 - BAR - BAR_GAP).max(1), b - a);
            let f = ((x - g - len / 2) as f64 / (track - len).max(1) as f64).clamp(0.0, 1.0);
            self.left = (f * (self.max_line_len() - 1) as f64).round() as usize;
        }
    }

    fn pos_at(&self, x: i64, y: i64) -> (usize, usize) {
        let row = (y.max(0) as usize / LINE_H + self.top).min(self.lines.len() - 1);
        let col = ((x - self.gutter_w() as i64 - PAD as i64).max(0) as usize + FONT_W / 2) / FONT_W + self.left;
        (row, col.min(self.lines[row].len()))
    }

    /// Mouse press: place the cursor and start a possible drag selection.
    pub fn click(&mut self, x: i64, y: i64) {
        let (r, c) = self.pos_at(x, y);
        self.group = None;
        self.cy = r;
        self.cx = c;
        self.anchor = Some((r, c));
    }

    /// Mouse drag: extend the selection to the pointer, scrolling when it leaves the pane vertically.
    pub fn drag_to(&mut self, x: i64, y: i64, pane_h: usize) {
        if y < 0 {
            self.scroll(-1);
        } else if y >= (self.rows_visible(pane_h) * LINE_H) as i64 {
            self.scroll(1);
        }
        let y = y.clamp(0, (self.rows_visible(pane_h) * LINE_H) as i64 - 1);
        let (r, c) = self.pos_at(x, y);
        self.cy = r;
        self.cx = c;
    }

    /// Handle a key by keysym. Printable ASCII inserts text; Shift extends the selection on movement keys.
    pub fn handle_key(&mut self, sym: u32, shift: bool) -> KeyResult {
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
            0xff51 | 0xff53 if !shift && self.selection().is_some() => {
                // plain Left/Right collapse the selection to its edge
                let (s, e) = self.selection().unwrap();
                let (r, c) = if sym == 0xff51 { s } else { e };
                self.cy = r;
                self.cx = c;
                self.anchor = None;
                KeyResult::Moved
            }
            0xff51 => {
                self.begin_move(shift);
                if self.cx > 0 {
                    self.cx -= 1;
                } else if self.cy > 0 {
                    self.cy -= 1;
                    self.cx = self.lines[self.cy].len();
                }
                KeyResult::Moved
            }
            0xff53 => {
                self.begin_move(shift);
                if self.cx < self.lines[self.cy].len() {
                    self.cx += 1;
                } else if self.cy + 1 < self.lines.len() {
                    self.cy += 1;
                    self.cx = 0;
                }
                KeyResult::Moved
            }
            0xff52 => {
                self.begin_move(shift);
                if self.cy > 0 {
                    self.cy -= 1;
                    self.clamp_cx();
                }
                KeyResult::Moved
            }
            0xff54 => {
                self.begin_move(shift);
                if self.cy + 1 < self.lines.len() {
                    self.cy += 1;
                    self.clamp_cx();
                }
                KeyResult::Moved
            }
            0xff50 => {
                self.begin_move(shift);
                self.cx = 0;
                KeyResult::Moved
            }
            0xff57 => {
                self.begin_move(shift);
                self.cx = self.lines[self.cy].len();
                KeyResult::Moved
            }
            0xff55 => {
                self.begin_move(shift);
                self.cy = self.cy.saturating_sub(20);
                self.clamp_cx();
                KeyResult::Moved
            }
            0xff56 => {
                self.begin_move(shift);
                self.cy = (self.cy + 20).min(self.lines.len() - 1);
                self.clamp_cx();
                KeyResult::Moved
            }
            _ => KeyResult::None,
        }
    }

    /// Per-character syntax colours for one line.
    /// `in_comment` carries the state of an open `backtick comment` from one line to the next.
    pub fn colorize(line: &[char], in_comment: &mut bool) -> Vec<Color> {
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
            if *in_comment {
                let s = i;
                while i < line.len() && line[i] != '`' {
                    i += 1;
                }
                if i < line.len() {
                    i += 1;
                    *in_comment = false;
                }
                out[s..i].fill(comment);
                continue;
            }
            if c == '`' {
                *in_comment = true;
                out[i] = comment;
                i += 1;
                continue;
            }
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
        // state of an open multi-line comment at the first visible line
        let mut in_c = false;
        for l in &self.lines[..self.top.min(self.lines.len())] {
            Self::colorize(l, &mut in_c);
        }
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
            if let Some((a, b)) = self.selection() {
                if li >= a.0 && li <= b.0 {
                    let line_len = self.lines[li].len();
                    let from = if li == a.0 { a.1 } else { 0 };
                    let to = if li == b.0 { b.1 } else { line_len + 1 }; // +1 shows the newline
                    let (c0, c1) = (from.max(self.left), to.min(self.left + cols + 1));
                    if c1 > c0 {
                        let x0 = (gut + PAD + (c0 - self.left) * FONT_W) as i64;
                        let x1 = (x0 + ((c1 - c0) * FONT_W) as i64).min(wi - 1);
                        let col = if focused { Color(178, 205, 245) } else { Color(214, 222, 235) };
                        cv.fill_rect(x0, (r * LINE_H) as i64, x1 - x0, LINE_H as i64, col);
                    }
                }
            }
            let num = (li + 1).to_string();
            let nx = (gut - 8 - num.len() * FONT_W) as i64;
            let ncol = if li == self.cy { Color(60, 60, 60) } else { Color(160, 160, 160) };
            for (k, ch) in num.chars().enumerate() {
                cv.glyph(nx + (k * FONT_W) as i64, y, ch, ncol, (0, 0, gut as i64, hi));
            }
            let line = &self.lines[li];
            let colors = Self::colorize(line, &mut in_c);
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
        // scrollbars
        let th = Self::text_h(h);
        if let Some((a, b)) = self.vthumb(h) {
            cv.fill_rect(wi - BAR - BAR_GAP, 0, BAR, th, Color(236, 236, 232));
            cv.fill_rect(wi - BAR - BAR_GAP + 2, a + 1, BAR - 4, b - a - 2, Color(176, 176, 172));
        }
        if let Some((a, b)) = self.hthumb(w) {
            cv.fill_rect(gut as i64, th - BAR, wi - gut as i64 - BAR - BAR_GAP, BAR, Color(236, 236, 232));
            cv.fill_rect(a + 1, th - BAR + 2, b - a - 2, BAR - 4, Color(176, 176, 172));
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
                e.handle_key(0xff0d, false);
            } else {
                e.handle_key(ch as u32, false);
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
        e.handle_key(0xff50, false);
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
    fn click_then_backspace_leaves_no_stale_selection() {
        // click at the end of a line (anchor == cursor), delete a char, then render/copy
        let mut e = Editor::new("0123456789A\nxy");
        e.click(5000, 0);
        assert_eq!(e.cx, 11);
        e.handle_key(0xff08, false);
        assert_eq!(e.anchor, None);
        assert_eq!(e.selected_text(), "");
        e.click(5000, 0);
        e.handle_key(0xffff, false); // Delete at end of line
        e.handle_key(0xff08, false);
        assert_eq!(e.selected_text(), "");
        let mut e = Editor::new("abc");
        e.anchor = Some((0, 9)); // even a stale anchor is harmless
        assert_eq!(e.selected_text(), "abc"); // clamped, no out-of-range slice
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
        let c = Editor::colorize(&line, &mut false);
        assert_eq!(c[0], Color(0, 92, 197)); // keyword
        assert_eq!(c[8], Color(200, 100, 0)); // number
        assert_eq!(c[13], Color(130, 130, 130)); // comment
    }

    #[test]
    fn shift_arrows_select_and_typing_replaces() {
        let mut e = Editor::new("hello world");
        for _ in 0..5 {
            e.handle_key(0xff53, true);
        }
        assert_eq!(e.selected_text(), "hello");
        e.handle_key('X' as u32, false);
        assert_eq!(e.text(), "X world");
        // plain Left collapses to the start edge
        e.cx = 7;
        e.anchor = Some((0, 2));
        e.handle_key(0xff51, false);
        assert_eq!((e.cx, e.anchor), (2, None));
    }

    #[test]
    fn multiline_selection_delete_and_select_all() {
        let mut e = Editor::new("abc\ndef\nghi");
        e.cy = 0;
        e.cx = 1;
        e.anchor = Some((2, 2));
        assert_eq!(e.selected_text(), "bc\ndef\ngh");
        e.handle_key(0xff08, false);
        assert_eq!(e.text(), "ai");
        assert_eq!((e.cy, e.cx), (0, 1));
        e.select_all();
        assert_eq!(e.selected_text(), "ai");
        e.handle_key(0xffff, false);
        assert_eq!(e.text(), "");
    }

    #[test]
    fn mouse_drag_and_word_select() {
        let mut e = Editor::new("let alpha_1 = 5;\nsecond line");
        let g = e.gutter_w() as i64 + PAD as i64;
        let ch = FONT_W as i64;
        e.click(g + 4 * ch, 3);
        e.drag_to(g + 9 * ch, 3, 400);
        assert_eq!(e.selected_text(), "alpha");
        e.drag_to(g + 3 * ch, LINE_H as i64 + 3, 400);
        assert_eq!(e.selection().unwrap().1, (1, 3));
        e.click(g + 6 * ch, 3);
        e.select_word();
        assert_eq!(e.selected_text(), "alpha_1");
        // newline replaces a selection and keeps indentation rules
        e.handle_key(0xff0d, false);
        assert_eq!(e.text(), "let \n = 5;\nsecond line");
    }

    #[test]
    fn multiline_backtick_comments_are_coloured_across_lines() {
        let grey = Color(130, 130, 130);
        let mut open = false;
        let a: Vec<char> = "plot x; `start of".chars().collect();
        let c1 = Editor::colorize(&a, &mut open);
        assert!(open);
        assert_eq!(c1[0], Color(0, 92, 197)); // "plot" keyword
        assert_eq!(c1[8], grey);
        let b: Vec<char> = "still comment` let".chars().collect();
        let c2 = Editor::colorize(&b, &mut open);
        assert!(!open);
        assert_eq!((c2[0], c2[12]), (grey, grey));
        assert_eq!(c2[15], Color(0, 92, 197)); // "let" after the comment closes
    }

    #[test]
    fn paste_inserts_multiline_text_and_replaces_selection() {
        let mut e = Editor::new("ab|cd");
        e.cx = 3;
        e.insert_text("X\r\nY\tZ\nW");
        assert_eq!(e.text(), "abc"[..2].to_string() + "|X\nY    Z\nWcd");
        assert_eq!((e.cy, e.cx), (2, 1));
        e.anchor = Some((0, 0));
        e.cy = 0;
        e.cx = 2;
        e.insert_text("!");
        assert_eq!(e.text(), "!|X\nY    Z\nWcd");
        assert_eq!(e.selected_text(), "");
    }

    #[test]
    fn undo_redo_groups_words_and_survives_selection_edits() {
        let mut e = Editor::new("");
        for c in "abc def".chars() {
            e.handle_key(c as u32, false);
        }
        assert_eq!(e.text(), "abc def");
        assert!(e.undo());
        assert_eq!(e.text(), "abc ", "undo removes the last word");
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(!e.undo(), "nothing left");
        assert!(e.redo());
        assert_eq!(e.text(), "abc ");
        assert!(e.redo());
        assert_eq!(e.text(), "abc def");
        assert!(!e.redo());
        // a new edit discards redo
        e.undo();
        e.handle_key('X' as u32, false);
        assert!(!e.redo());
        assert_eq!(e.text(), "abc X");
        // runs of backspace are one step; newline, tab and paste are their own steps
        let mut e = Editor::new("hello world");
        e.cx = 11;
        for _ in 0..5 {
            e.handle_key(0xff08, false);
        }
        assert_eq!(e.text(), "hello ");
        e.undo();
        assert_eq!(e.text(), "hello world");
        assert_eq!(e.cx, 11, "cursor is restored too");
        e.handle_key(0xff0d, false);
        e.handle_key(0xff09, false);
        e.undo();
        e.undo();
        assert_eq!(e.text(), "hello world");
        e.insert_text("a\nb");
        assert_eq!(e.lines.len(), 2);
        e.undo();
        assert_eq!(e.text(), "hello world");
        // replacing a selection is one step, undo brings the selection text back
        e.select_all();
        e.handle_key('Q' as u32, false);
        assert_eq!(e.text(), "Q");
        e.undo();
        assert_eq!(e.text(), "hello world");
        // moving the cursor starts a new group
        let mut e = Editor::new("");
        e.handle_key('a' as u32, false);
        e.handle_key(0xff51, false);
        e.handle_key('b' as u32, false);
        e.undo();
        assert_eq!(e.text(), "a");
    }

    #[test]
    fn wheel_scrolling_sticks_and_bars_map_to_scroll() {
        let text: String = (0..100).map(|i| format!("line {i} {}", "x".repeat(if i == 3 { 200 } else { 5 }))).collect::<Vec<_>>().join("\n");
        let mut e = Editor::new(&text);
        let (w, h) = (440, 400);
        e.ensure_visible(w, h);
        e.scroll(20);
        e.ensure_visible(w, h);
        assert_eq!(e.top, 20, "scrolling is not undone by following the cursor");
        e.handle_key(0xff54, false); // Down moves the cursor, the view follows it again
        e.ensure_visible(w, h);
        assert_eq!(e.top, 1);
        e.scroll(-5);
        // vertical bar: dragging to the bottom reaches the last line, to the top returns
        let (a, b) = e.vthumb(h).expect("bar");
        assert!(a == 0 && b > a);
        assert_eq!(e.bar_at(w as i64 - 9, 10, w, h), Some(true));
        e.drag_bar(true, 0, 10_000, w, h);
        assert_eq!(e.top, 99);
        e.drag_bar(true, 0, 0, w, h);
        assert_eq!(e.top, 0);
        // horizontal bar and scroll_h
        assert!(e.hthumb(w).is_some());
        e.scroll_h(30);
        assert_eq!(e.left, 30);
        e.drag_bar(false, 10_000, 0, w, h);
        assert!(e.left > 100);
        let short = Editor::new("a\nb");
        assert!(short.vthumb(h).is_none() && short.hthumb(w).is_none());
    }
}
