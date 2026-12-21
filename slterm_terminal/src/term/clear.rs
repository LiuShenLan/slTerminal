//! 清屏与滚动历史清除的网格、选区及阅读位置合同。
use super::cell::sanitize_wide_row;
use super::{Column, Dimensions, EventListener, Line, Term, TermMode, ansi, cmp};

impl<T: EventListener> Term<T> {
    pub(super) fn clear_screen_contents(&mut self, mode: ansi::ClearMode) {
        log::trace!("Clearing screen: {mode:?}");
        let bg = self.grid.cursor.template.bg;
        let screen_lines = self.screen_lines();

        match mode {
            ansi::ClearMode::Above => {
                let cursor = self.grid.cursor.point;
                if cursor.line > Line(0) {
                    self.grid.reset_region(..cursor.line);
                }
                let end = cmp::min(cursor.column + 1, Column(self.columns()));
                let row = &mut self.grid[cursor.line];
                for cell in &mut row[..end] {
                    *cell = bg.into();
                }
                sanitize_wide_row(&mut row[..], bg);
                let range = Line(0)..=cursor.line;
                self.selection = self.selection.take().filter(|s| !s.intersects_range(range));
            }
            ansi::ClearMode::Below => {
                let cursor = self.grid.cursor.point;
                let row = &mut self.grid[cursor.line];
                for cell in &mut row[cursor.column..] {
                    *cell = bg.into();
                }
                sanitize_wide_row(&mut row[..], bg);
                if (cursor.line.0 as usize) < screen_lines - 1 {
                    self.grid.reset_region((cursor.line + 1)..);
                }
                let range = cursor.line..Line(screen_lines as i32);
                self.selection = self.selection.take().filter(|s| !s.intersects_range(range));
            }
            ansi::ClearMode::All => {
                if self.mode.contains(TermMode::ALT_SCREEN) {
                    self.grid.reset_region(..);
                } else {
                    self.grid.clear_viewport();
                }
                self.selection = None;
            }
            ansi::ClearMode::Saved if self.history_size() > 0 => {
                self.grid.clear_history();
                self.selection = self
                    .selection
                    .take()
                    .filter(|s| !s.intersects_range(..Line(0)));
            }
            ansi::ClearMode::Saved => (),
        }
    }
}
