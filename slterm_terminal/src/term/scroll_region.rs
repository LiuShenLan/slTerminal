//! DECSTBM scrolling-region validation and clamping.
use super::{Line, Term};
use crate::event::EventListener;
use crate::grid::Dimensions;
use vte::ansi::Handler;

impl<T: EventListener> Term<T> {
    pub(super) fn apply_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let lines = self.screen_lines();
        // Clamp as one 1-based inclusive range so it can never collapse.
        let top = top.clamp(1, lines);
        let bottom = bottom.unwrap_or(lines).clamp(1, lines);

        if top >= bottom {
            log::debug!("Invalid scrolling region: ({top};{bottom})");
            return;
        }

        // Bottom should be included in the range, but range end is not usually
        // included, so the open range end is one higher.
        let start = Line(top as i32 - 1);
        let end = Line(bottom as i32);

        log::trace!("Setting scrolling region: ({start};{end})");

        debug_assert!(start < end && end <= Line(lines as i32));
        self.scroll_region = start..end;
        self.goto(0, 0);
    }
}
