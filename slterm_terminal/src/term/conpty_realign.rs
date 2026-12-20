use super::{Line, Term, TermMode};
use crate::grid::Dimensions;

impl<T> Term<T> {
    pub fn conpty_realign(&mut self, target: usize) {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            return;
        }
        let cursor = self.grid.cursor.point.line.0;
        if cursor < 0 {
            return;
        }
        let cursor = cursor as usize;
        if target >= self.screen_lines() {
            return;
        }
        let delta = cursor.abs_diff(target);
        if delta == 0 || delta >= self.screen_lines() {
            return;
        }
        let region = Line(0)..Line(self.screen_lines() as i32);
        // 选区跟着内容走：`rotate` 的正负与内容位移同向（上滚为负）。
        let rotation = if target < cursor {
            delta as i32
        } else {
            -(delta as i32)
        };
        self.selection = self
            .selection
            .take()
            .and_then(|s| s.rotate(self, &region, rotation));
        if target < cursor {
            self.grid.scroll_up(&region, delta);
            self.grid.cursor.point.line -= delta;
        } else {
            // 顶部补出的行是空的：被 conhost 留在视口里的那几行在我们这边
            // 已经进了历史，取不回来。视觉代价是几行空白，换来的是此后每一
            // 条绝对 CUP 都落在正确的行。
            self.grid.scroll_down(&region, delta);
            self.grid.cursor.point.line += delta;
        }
        self.mark_fully_damaged();
    }
}
