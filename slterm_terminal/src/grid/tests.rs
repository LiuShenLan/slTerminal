//! Tests for the Grid.

use super::*;

impl GridCell for usize {
    fn is_empty(&self) -> bool {
        *self == 0
    }

    fn reset(&mut self, template: &Self) {
        *self = *template;
    }

    fn flags(&self) -> &Flags {
        unimplemented!();
    }

    fn flags_mut(&mut self) -> &mut Flags {
        unimplemented!();
    }
}

// Scroll up moves lines upward.
// Scroll down moves lines downward.
fn assert_grid_column(grid: &Grid<usize>, expected: &[(usize, usize)]) {
    for (line, (value, occ)) in expected.iter().enumerate() {
        let row = Line(line as i32);
        assert_eq!(grid[row][Column(0)], *value, "line {line}");
        assert_eq!(grid[row].occ, *occ, "line {line} occ");
    }
}

// Scroll up moves lines upward.
#[test]
fn scroll_up_moves_lines_upward() {
    let mut grid = Grid::<usize>::new(10, 1, 0);
    for i in 0..10 {
        grid[Line(i as i32)][Column(0)] = i;
    }

    grid.scroll_up::<usize>(&(Line(0)..Line(10)), 2);
    assert_grid_column(
        &grid,
        &[
            (2, 1),
            (3, 1),
            (4, 1),
            (5, 1),
            (6, 1),
            (7, 1),
            (8, 1),
            (9, 1),
            (0, 0),
            (0, 0),
        ],
    );
}

// Scroll down moves lines downward.
#[test]
fn scroll_down_moves_lines_downward_with_or_without_history() {
    for scrollback in 0..=1 {
        let mut grid = Grid::<usize>::new(10, 1, scrollback);
        if scrollback > 0 {
            grid.increase_scroll_limit(1);
        }
        for i in 0..10 {
            grid[Line(i as i32)][Column(0)] = i;
        }

        grid.scroll_down::<usize>(&(Line(0)..Line(10)), 2);
        assert_grid_column(
            &grid,
            &[
                (0, 0),
                (0, 0),
                (0, 1),
                (1, 1),
                (2, 1),
                (3, 1),
                (4, 1),
                (5, 1),
                (6, 1),
                (7, 1),
            ],
        );
    }
}

// Test that GridIterator works.
#[test]
fn test_iter() {
    let assert_indexed = |value: usize, indexed: Option<Indexed<&usize>>| {
        assert_eq!(Some(&value), indexed.map(|indexed| indexed.cell));
    };

    let mut grid = Grid::<usize>::new(5, 5, 0);
    for i in 0..5 {
        for j in 0..5 {
            grid[Line(i)][Column(j)] = i as usize * 5 + j;
        }
    }

    let mut iter = grid.iter_from(Point::new(Line(0), Column(0)));

    assert_eq!(None, iter.prev());
    assert_indexed(1, iter.next());
    assert_eq!(Column(1), iter.point().column);
    assert_eq!(0, iter.point().line);

    assert_indexed(2, iter.next());
    assert_indexed(3, iter.next());
    assert_indexed(4, iter.next());

    // Test line-wrapping.
    assert_indexed(5, iter.next());
    assert_eq!(Column(0), iter.point().column);
    assert_eq!(1, iter.point().line);

    assert_indexed(4, iter.prev());
    assert_eq!(Column(4), iter.point().column);
    assert_eq!(0, iter.point().line);

    // Make sure iter.cell() returns the current iterator position.
    assert_eq!(&4, iter.cell());

    // Test that iter ends at end of grid.
    let mut final_iter = grid.iter_from(Point {
        line: Line(4),
        column: Column(4),
    });
    assert_eq!(None, final_iter.next());
    assert_indexed(23, final_iter.prev());
}

// Growing wider re-merges what a shrink soft-wrapped: `shrink_columns` records
// `Flags::WRAPLINE` on every row it splits and `grow_columns` reads those marks
// back, which is what makes narrowing then widening restore the layout. Hosts
// running a second reflow engine opt out via `Grid::set_reflow_on_grow`;
// `grow_reflow_disabled` covers the explicit `reflow=false` path.

#[test]
fn conpty_grow_lines_pins_rows_cursor_and_scrollback() {
    let mut grid = Grid::<usize>::new(2, 1, 10);
    grid[Line(0)][Column(0)] = 1;
    grid[Line(1)][Column(0)] = 2;
    grid.scroll_up::<usize>(&(Line(0)..Line(2)), 1);
    grid[Line(1)][Column(0)] = 3;
    grid.cursor.point = Point::new(Line(1), Column(0));

    grid.resize_conpty::<usize>(true, 4, 1);

    assert_eq!(grid.cursor.point.line, Line(1));
    assert_eq!(grid[Line(0)][Column(0)], 2);
    assert_eq!(grid[Line(1)][Column(0)], 3);
    assert_eq!(grid[Line(2)][Column(0)], 0);
    assert_eq!(grid[Line(3)][Column(0)], 0);
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid[Line(-1)][Column(0)], 1);
}

// https://github.com/rust-lang/rust-clippy/pull/6375
