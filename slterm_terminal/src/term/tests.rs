use super::*;

use crate::event::VoidListener;
use crate::grid::Scroll;
use crate::index::{Column, Point, Side};
use crate::selection::{Selection, SelectionType};
use crate::term::cell::Flags;
use crate::term::test::TermSize;
use vte::ansi::{self, Handler};

#[test]
fn block_selection_works() {
    let size = TermSize::new(5, 5);
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let grid = term.grid_mut();
    for i in 1..4 {
        grid[Line(i)][Column(0)].c = '"';

        for j in 1..4 {
            grid[Line(i)][Column(j)].c = 'a';
        }

        grid[Line(i)][Column(4)].c = '"';
    }
    grid[Line(2)][Column(2)].c = ' ';
    grid[Line(2)][Column(4)].flags.insert(Flags::WRAPLINE);
    grid[Line(3)][Column(4)].c = ' ';

    term.selection = Some(Selection::new(
        SelectionType::Block,
        Point {
            line: Line(0),
            column: Column(3),
        },
        Side::Left,
    ));

    // The same column.
    if let Some(s) = term.selection.as_mut() {
        s.update(
            Point {
                line: Line(3),
                column: Column(3),
            },
            Side::Right,
        );
    }
    assert_eq!(term.selection_to_string(), Some(String::from("\na\na\na")));

    // The first column.
    if let Some(s) = term.selection.as_mut() {
        s.update(
            Point {
                line: Line(3),
                column: Column(0),
            },
            Side::Left,
        );
    }
    assert_eq!(
        term.selection_to_string(),
        Some(String::from("\n\"aa\n\"a\n\"aa"))
    );

    // The last column.
    if let Some(s) = term.selection.as_mut() {
        s.update(
            Point {
                line: Line(3),
                column: Column(4),
            },
            Side::Right,
        );
    }
    assert_eq!(
        term.selection_to_string(),
        Some(String::from("\na\"\na\"\na"))
    );
}

#[test]
fn clearing_scrollback_resets_display_offset() {
    let size = TermSize::new(10, 20);
    let mut term = Term::new(Config::default(), &size, VoidListener);

    // Create 10 lines of scrollback.
    for _ in 0..29 {
        term.newline();
    }

    // Change the display area.
    term.scroll_display(Scroll::Top);

    assert_eq!(term.grid.display_offset(), 10);

    // Clear the scrollback buffer.
    term.clear_screen(ansi::ClearMode::Saved);

    assert_eq!(term.grid.display_offset(), 0);
}

#[test]
fn reflow_preserves_pending_wrap_before_the_next_input() {
    let size = TermSize::new(6, 3);
    let mut term = Term::new(Config::default(), &size, VoidListener);
    for c in "123456".chars() {
        term.input(c);
    }
    assert_eq!(term.grid.cursor.point, Point::new(Line(0), Column(5)));
    assert!(term.grid.cursor.input_needs_wrap);

    for columns in (3..6).rev() {
        term.resize(TermSize::new(columns, 3));
    }
    for columns in 4..=6 {
        term.resize(TermSize::new(columns, 3));
    }

    // The cursor is visually on the last cell, but the next byte must wrap
    // before writing instead of overwriting that cell.
    assert_eq!(term.grid.cursor.point, Point::new(Line(0), Column(5)));
    assert!(term.grid.cursor.input_needs_wrap);
    term.input('X');

    assert_eq!(term.grid[Line(1)][Column(0)].c, 'X');
    assert_eq!(term.grid.cursor.point, Point::new(Line(1), Column(1)));
    assert!(!term.grid.cursor.input_needs_wrap);
}

#[test]
fn conpty_realign_rejects_targets_outside_screen() {
    let size = TermSize::new(5, 8);
    let mut term = Term::new(Config::default(), &size, VoidListener);
    for row in 0..8 {
        term.grid_mut()[Line(row)][Column(0)].c = (b'a' + row as u8) as char;
    }
    term.grid_mut().cursor.point = Point::new(Line(6), Column(0));

    term.conpty_realign(10);
    assert_eq!(term.grid.cursor.point, Point::new(Line(6), Column(0)));
    assert_eq!(term.history_size(), 0);

    term.conpty_realign(8);
    assert_eq!(term.grid.cursor.point, Point::new(Line(6), Column(0)));
    assert_eq!(term.history_size(), 0);
}
