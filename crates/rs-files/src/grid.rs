//! Where items and headings are in the list, for every kind of view.

use std::ops::Range;

use rs_ui::geometry::{Rect, rect};

use crate::state::Mode;

pub const ROW: f32 = 34.0;
const HEADING: f32 = 40.0;

pub struct Grid {
    list: Rect,
    columns: usize,
    cell: (f32, f32),
    count: usize,
    /// The first item below each heading, and where the heading starts.
    groups: Vec<(usize, f32)>,
}

/// Least width and height of an item.
fn cell(mode: Mode) -> (f32, f32) {
    match mode {
        Mode::Details => (f32::INFINITY, ROW),
        Mode::List => (240.0, 30.0),
        Mode::Tiles => (264.0, 66.0),
        Mode::Icons => (116.0, 112.0),
        Mode::Large => (164.0, 172.0),
        Mode::Huge => (278.0, 290.0),
    }
}

impl Grid {
    pub fn new(list: Rect, mode: Mode, count: usize, headings: &[(usize, String)]) -> Self {
        let room = list.w - 24.0;
        let (width, height) = cell(mode);
        let columns = ((room / width) as usize).max(1);
        let mut grid = Self {
            list,
            columns,
            cell: (room / columns as f32, height),
            count,
            groups: Vec::with_capacity(headings.len()),
        };
        let mut y = 4.0;
        for (index, (first, _)) in headings.iter().enumerate() {
            grid.groups.push((*first, y));
            let end = headings.get(index + 1).map_or(count, |(next, _)| *next);
            y += HEADING + (end - first).div_ceil(columns) as f32 * height + 6.0;
        }
        grid
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// The group of an item: its first item, and where its items start.
    fn group_of(&self, index: usize) -> (usize, f32) {
        let after = self.groups.partition_point(|(first, _)| *first <= index);
        after.checked_sub(1).map_or((0, 4.0), |at| (self.groups[at].0, self.groups[at].1 + HEADING))
    }

    pub fn item(&self, index: usize, scroll: f32) -> Rect {
        let (first, top) = self.group_of(index);
        let place = index - first.min(index);
        let (column, row) = ((place % self.columns) as f32, (place / self.columns) as f32);
        let (width, height) = self.cell;
        let left = self.list.x + 6.0 + column * width;
        rect(left, self.list.y + top + row * height - scroll, width, height)
    }

    /// The place of each heading.
    pub fn headings(&self, scroll: f32) -> impl Iterator<Item = Rect> {
        let list = self.list;
        self.groups
            .iter()
            .map(move |(_, y)| rect(list.x + 14.0, list.y + y - scroll, list.w - 40.0, HEADING))
    }

    /// Of everything, with room below the last row to click on nothing.
    pub fn height(&self) -> f32 {
        let end = self.count.checked_sub(1).map_or(0.0, |last| self.item(last, 0.0).bottom());
        (end - self.list.y).max(0.0) + 40.0
    }

    /// Items that may be on the screen.
    pub fn visible(&self, scroll: f32) -> Range<usize> {
        let position = |edge: f32| {
            let (mut low, mut high) = (0, self.count);
            while low < high {
                let middle = (low + high) / 2;
                if self.item(middle, scroll).bottom() < edge {
                    low = middle + 1
                } else {
                    high = middle
                }
            }
            low
        };
        let first = position(self.list.y);
        let last = position(self.list.bottom() + self.cell.1);
        first.saturating_sub(self.columns)..(last + self.columns).min(self.count)
    }

    /// The item above or below, or a page away.
    pub fn next(&self, from: usize, down: bool, distance: f32) -> usize {
        let start = self.item(from, 0.0);
        let target = if down { start.y + distance } else { start.y - distance };
        let order: Box<dyn Iterator<Item = usize>> =
            if down { Box::new(from + 1..self.count) } else { Box::new((0..from).rev()) };
        let mut best = from;
        for index in order {
            let place = self.item(index, 0.0);
            let beyond = if down { place.y > target + 1.0 } else { place.y < target - 1.0 };
            let row_is_new = (self.item(best, 0.0).y - place.y).abs() > 1.0;
            // The next row at least, even if it is further away because of a heading.
            if beyond && best != from && row_is_new {
                break;
            }
            let closer = (place.x - start.x).abs() <= (self.item(best, 0.0).x - start.x).abs();
            if (row_is_new && (place.y - start.y).abs() > 1.0) || (best != from && closer) {
                best = index;
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: Rect = Rect { x: 100.0, y: 50.0, w: 524.0, h: 300.0 };

    #[test]
    fn plain_rows() {
        let grid = Grid::new(LIST, Mode::Details, 100, &[]);
        assert_eq!((grid.columns(), grid.item(2, 0.0).y), (1, 50.0 + 4.0 + 2.0 * ROW));
        let visible = grid.visible(10.0 * ROW);
        assert!(visible.contains(&10) && visible.contains(&19) && visible.len() < 15);
        assert_eq!((grid.next(5, true, ROW), grid.next(5, false, ROW)), (6, 4));
        assert_eq!((grid.next(0, false, ROW), grid.next(99, true, ROW)), (0, 99));
        assert_eq!(grid.next(5, true, 5.0 * ROW), 10);
    }

    #[test]
    fn items_below_headings() {
        // Two columns: 3 items, then 4.
        let headings = [(0, "a".to_owned()), (3, "b".to_owned())];
        let grid = Grid::new(LIST, Mode::List, 7, &headings);
        assert_eq!(grid.columns(), 2);
        let tops: Vec<f32> = grid.headings(0.0).map(|heading| heading.y).collect();
        assert!(grid.item(0, 0.0).y >= tops[0] + 40.0 && grid.item(2, 0.0).bottom() <= tops[1]);
        assert_eq!(grid.item(3, 0.0).x, grid.item(0, 0.0).x, "a group starts a new row");
        assert_eq!(grid.next(1, true, 30.0), 2, "the last row is short");
        assert_eq!(grid.next(2, true, 30.0), 3);
        assert_eq!(grid.next(4, false, 30.0), 2);
        assert_eq!(grid.visible(0.0), 0..7);
        assert!(grid.height() > grid.item(6, 0.0).bottom() - LIST.y);
        assert_eq!(Grid::new(LIST, Mode::Huge, 0, &[]).visible(0.0), 0..0);
    }
}
