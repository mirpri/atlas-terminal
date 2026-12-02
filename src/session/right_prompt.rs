//! Keep transient, right-aligned prompt cells out of the wrapped scrollback.

use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::cell::Cell;

const RESIZE_SETTLE: Duration = Duration::from_millis(250);
const RESIZE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct RightPrompt {
    before: Option<(Point, bool, Vec<Cell>)>,
    painted: Option<PaintedPrompt>,
    active: bool,
    resize_requested: Option<Instant>,
    prompt_end_seen: bool,
    scheduled_retry: Option<Instant>,
}

struct PaintedPrompt {
    input: Point,
    input_needs_wrap: bool,
    end: Point,
    cells: Vec<PaintedCell>,
}

struct PaintedCell {
    column: Column,
    before: Cell,
    after: Cell,
}

impl RightPrompt {
    pub(super) fn start_prompt(&mut self) {
        self.before = None;
        self.painted = None;
    }

    pub(super) fn begin(&mut self, grid: &Grid<Cell>) {
        let point = grid.cursor.point;
        let before = (0..grid.columns())
            .map(|col| grid[point.line][Column(col)].clone())
            .collect();
        self.before = Some((point, grid.cursor.input_needs_wrap, before));
        self.painted = None;
        self.active = true;
    }

    pub(super) fn finish(&mut self, grid: &Grid<Cell>) {
        self.prompt_end_seen = true;
        let Some((input, input_needs_wrap, before)) = self.before.take() else {
            return;
        };
        let end = grid.cursor.point;
        if end.line != input.line || before.len() != grid.columns() {
            return;
        }
        let cells: Vec<_> = before
            .into_iter()
            .enumerate()
            .filter_map(|(col, before)| {
                let column = Column(col);
                let after = &grid[input.line][column];
                (before != *after).then(|| PaintedCell {
                    column,
                    before,
                    after: after.clone(),
                })
            })
            .collect();
        if !cells.is_empty() {
            self.painted = Some(PaintedPrompt {
                input,
                input_needs_wrap,
                end,
                cells,
            });
        }
    }

    pub(super) fn resize_ready_at(&self) -> Option<Instant> {
        let requested = self.resize_requested?;
        // OSC 133 B marks the end of prompt text. ConPTY may still be moving
        // the cursor back to the input, so keep a short settling interval.
        let delay = if self.prompt_end_seen {
            RESIZE_SETTLE
        } else {
            RESIZE_TIMEOUT
        };
        Some(requested + delay)
    }

    pub(super) fn schedule_retry(&mut self, deadline: Instant) -> Option<Instant> {
        if self.scheduled_retry == Some(deadline) {
            return None;
        }
        self.scheduled_retry = Some(deadline);
        Some(deadline)
    }

    pub(super) fn prepare_reflow(&mut self, grid: &mut Grid<Cell>, now: Instant) {
        // ConPTY can repaint its old prompt before the shell emits its new one.
        // Let that redraw finish before reflowing again, with a bounded wait.
        self.resize_requested = self.active.then_some(now);
        self.prompt_end_seen = false;
        self.scheduled_retry = None;
        self.before = None;
        let Some(prompt) = self.painted.take() else {
            return;
        };
        let line = prompt.input.line;
        if line.0 < 0
            || line.0 as usize >= grid.screen_lines()
            || !prompt
                .cells
                .iter()
                .all(|cell| cell.column.0 < grid.columns() && grid[line][cell.column] == cell.after)
        {
            return;
        }
        // ConPTY can forward both markers before restoring the editing cursor.
        // Only use the start position when the marker came before the prompt cells.
        if prompt.input.column < prompt.cells[0].column
            && prompt.input.column < prompt.end.column
            && grid.cursor.point == prompt.end
        {
            grid.cursor.point = prompt.input;
            grid.cursor.input_needs_wrap = prompt.input_needs_wrap;
        }
        // The shell will repaint at the new width. Keep the text underneath the
        // previous right prompt, including any input already on the edited row.
        for cell in prompt.cells {
            grid[line][cell.column] = cell.before;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::index::Line;

    #[test]
    fn reflow_keeps_input_and_preceding_output() {
        let mut grid = Grid::<Cell>::new(4, 12, 16);
        grid[Line(0)][Column(0)].c = 'o';
        grid.cursor.point = Point::new(Line(1), Column(4));
        grid[Line(1)][Column(0)].c = '$';
        grid[Line(1)][Column(3)].c = 'i';

        let mut prompt = RightPrompt::default();
        prompt.begin(&grid);
        grid[Line(1)][Column(11)].c = 'r';
        grid.cursor.point.column = Column(11);
        grid.cursor.input_needs_wrap = true;
        prompt.finish(&grid);
        let now = Instant::now();
        prompt.prepare_reflow(&mut grid, now);
        grid.resize(true, 4, 6);

        assert_eq!(grid.history_size(), 0);
        assert_eq!(grid[Line(0)][Column(0)].c, 'o');
        assert_eq!(grid[Line(1)][Column(0)].c, '$');
        assert_eq!(grid[Line(1)][Column(3)].c, 'i');
        assert_eq!(grid.cursor.point, Point::new(Line(1), Column(4)));
        assert!(!grid.cursor.input_needs_wrap);

        prompt.start_prompt();
        let fallback = now + RESIZE_TIMEOUT;
        assert_eq!(prompt.resize_ready_at(), Some(fallback));
        assert_eq!(prompt.schedule_retry(fallback), Some(fallback));
        assert_eq!(prompt.schedule_retry(fallback), None);
        prompt.finish(&grid);
        let settled = now + RESIZE_SETTLE;
        assert_eq!(prompt.resize_ready_at(), Some(settled));
        assert_eq!(prompt.schedule_retry(settled), Some(settled));
    }

    #[test]
    fn reflow_keeps_the_cursor_restored_before_prompt_end() {
        let mut grid = Grid::<Cell>::new(4, 12, 16);
        let mut prompt = RightPrompt::default();
        grid.cursor.point.column = Column(11);
        prompt.begin(&grid);
        grid[Line(0)][Column(11)].c = 'r';
        grid.cursor.point.column = Column(4);
        prompt.finish(&grid);

        prompt.prepare_reflow(&mut grid, Instant::now());
        assert_eq!(grid.cursor.point.column, Column(4));
        assert_eq!(grid[Line(0)][Column(11)].c, ' ');
    }

    #[test]
    fn reflow_leaves_a_replaced_prompt_cell_intact() {
        let mut grid = Grid::<Cell>::new(4, 12, 16);
        let mut prompt = RightPrompt::default();
        prompt.begin(&grid);
        grid[Line(0)][Column(11)].c = 'r';
        prompt.finish(&grid);
        grid[Line(0)][Column(11)].c = 'i';

        let now = Instant::now();
        prompt.prepare_reflow(&mut grid, now);

        assert_eq!(grid[Line(0)][Column(11)].c, 'i');
        assert_eq!(prompt.resize_ready_at(), Some(now + RESIZE_TIMEOUT));
    }
}
