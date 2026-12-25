//! Where icons are on the desktop, and what is remembered about it.

use std::{collections::HashMap, path::PathBuf};

use rs_files::entry::{Column, Order};
use rs_ui::geometry::{Rect, rect};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Large, "Large icons"),
        (Self::Medium, "Medium icons"),
        (Self::Small, "Small icons"),
    ];

    /// The picture, in points.
    pub fn icon(self) -> f32 {
        match self {
            Self::Small => 34.0,
            Self::Medium => 48.0,
            Self::Large => 88.0,
        }
    }

    fn cell(self) -> (f32, f32) {
        match self {
            Self::Small => (84.0, 84.0),
            Self::Medium => (96.0, 104.0),
            Self::Large => (128.0, 146.0),
        }
    }
}

/// Column and row, from the top left.
pub type Cell = (u16, u16);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub cells: HashMap<String, Cell>,
    pub size: Size,
    pub order: Order,
    /// Always sorted and without gaps.
    pub auto: bool,
    pub shown: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            cells: HashMap::new(),
            size: Size::default(),
            order: Order { by: Column::Name, descending: false },
            auto: false,
            shown: true,
        }
    }
}

fn file() -> std::io::Result<PathBuf> {
    Ok(rs_ipc::paths::data_dir()?.join("cache").join("desktop.bin"))
}

impl Saved {
    pub fn load() -> Self {
        let read = || {
            let bytes = std::fs::read(file().ok()?).ok()?;
            let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
            (version == VERSION).then(|| postcard::from_bytes(rest).ok()).flatten()
        };
        read().unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let file = file()?;
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut bytes = postcard::to_stdvec(&VERSION).map_err(std::io::Error::other)?;
        bytes.extend(postcard::to_stdvec(self).map_err(std::io::Error::other)?);
        let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, &file)
    }
}

/// The cells that fit into the free part of the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cells {
    area: Rect,
    size: (f32, f32),
    pub columns: u16,
    pub rows: u16,
}

impl Cells {
    pub fn new(area: Rect, size: Size) -> Self {
        let area = area.inset(10.0, 12.0);
        let (width, height) = size.cell();
        let (columns, rows) = (((area.w / width) as u16).max(1), ((area.h / height) as u16).max(1));
        // Whatever is left goes between the rows, so that the last one ends at the edge.
        Self { area, size: (width, (area.h / f32::from(rows)).min(height * 1.2)), columns, rows }
    }

    pub fn place(&self, (column, row): Cell) -> Rect {
        let (width, height) = self.size;
        let x = self.area.x + f32::from(column) * width;
        rect(x, self.area.y + f32::from(row) * height, width, height)
    }

    /// The cell under a point, or the closest one.
    pub fn at(&self, (x, y): (f32, f32)) -> Cell {
        let index =
            |at: f32, size: f32, count: u16| ((at / size).floor().max(0.0) as u16).min(count - 1);
        (
            index(x - self.area.x, self.size.0, self.columns),
            index(y - self.area.y, self.size.1, self.rows),
        )
    }

    fn contains(&self, (column, row): Cell) -> bool {
        column < self.columns && row < self.rows
    }

    /// Down the columns, one after the other.
    fn in_order(&self) -> impl Iterator<Item = Cell> + use<> {
        let rows = self.rows;
        // More than fit go beyond the edge rather than on top of each other.
        (0..u16::MAX).flat_map(move |column| (0..rows).map(move |row| (column, row)))
    }

    /// Gives each item a cell: the known one, or else a free one, close to `near` if possible.
    pub fn arrange(
        &self,
        keys: &[String],
        known: &HashMap<String, Cell>,
        near: Option<Cell>,
    ) -> Vec<Cell> {
        let mut taken: std::collections::HashSet<Cell> = std::collections::HashSet::new();
        let mut found: Vec<Option<Cell>> = keys
            .iter()
            .map(|key| {
                let cell = *known.get(key)?;
                (self.contains(cell) && taken.insert(cell)).then_some(cell)
            })
            .collect();
        for cell in found.iter_mut().filter(|cell| cell.is_none()) {
            let free = near.and_then(|near| self.closest(near, &taken));
            let free = free.or_else(|| self.in_order().find(|cell| !taken.contains(cell)));
            let free = free.unwrap_or_default();
            taken.insert(free);
            *cell = Some(free);
        }
        found.into_iter().flatten().collect()
    }

    fn closest(&self, near: Cell, taken: &std::collections::HashSet<Cell>) -> Option<Cell> {
        let away = |cell: Cell| {
            let (x, y) = (cell.0.abs_diff(near.0), cell.1.abs_diff(near.1));
            u32::from(x).pow(2) + u32::from(y).pow(2)
        };
        let all = (0..self.columns).flat_map(|column| (0..self.rows).map(move |row| (column, row)));
        all.filter(|cell| !taken.contains(cell)).min_by_key(|&cell| away(cell))
    }

    /// Moves `moved` by the same way. Whoever is there already makes room.
    pub fn shift(
        &self,
        keys: &[String],
        cells: &[Cell],
        moved: &[usize],
        by: (i32, i32),
    ) -> HashMap<String, Cell> {
        let clamp = |at: u16, by: i32, count: u16| {
            (i32::from(at) + by).clamp(0, i32::from(count) - 1) as u16
        };
        let mut result: HashMap<String, Cell> = HashMap::new();
        let mut taken = std::collections::HashSet::new();
        for &index in moved {
            let (column, row) = cells[index];
            let wish = (clamp(column, by.0, self.columns), clamp(row, by.1, self.rows));
            let cell = if taken.contains(&wish) {
                self.closest(wish, &taken).unwrap_or(wish)
            } else {
                wish
            };
            taken.insert(cell);
            result.insert(keys[index].clone(), cell);
        }
        for (index, key) in keys.iter().enumerate().filter(|(index, _)| !moved.contains(index)) {
            let cell = if taken.contains(&cells[index]) {
                self.closest(cells[index], &taken).unwrap_or(cells[index])
            } else {
                cells[index]
            };
            taken.insert(cell);
            result.insert(key.clone(), cell);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells() -> Cells {
        // Three rows of medium icons.
        Cells::new(rect(0.0, 0.0, 700.0, 3.2 * 104.0 + 24.0), Size::Medium)
    }

    fn keys(count: usize) -> Vec<String> {
        (0..count).map(|index| index.to_string()).collect()
    }

    #[test]
    fn new_icons_fill_the_columns() {
        let cells = cells();
        assert_eq!((cells.columns, cells.rows), (7, 3));
        let known = HashMap::from([("1".to_owned(), (0, 0)), ("2".to_owned(), (99, 0))]);
        let found = cells.arrange(&keys(5), &known, None);
        assert_eq!(found, [(0, 1), (0, 0), (0, 2), (1, 0), (1, 1)]);
        let near = cells.arrange(&["new".into()], &HashMap::new(), Some((4, 1)));
        assert_eq!(near, [(4, 1)]);
        // Far too many still get a cell each.
        let many = cells.arrange(&keys(60), &HashMap::new(), None);
        assert_eq!(many.iter().collect::<std::collections::HashSet<_>>().len(), 60);
    }

    #[test]
    fn points_and_cells() {
        let cells = cells();
        for cell in [(0, 0), (6, 2), (3, 1)] {
            assert_eq!(cells.at(cells.place(cell).center()), cell);
        }
        assert_eq!(cells.at((-50.0, 9999.0)), (0, 2));
    }

    #[test]
    fn moving_makes_room() {
        let cells = cells();
        let now = [(0, 0), (0, 1), (2, 0)];
        let after = cells.shift(&keys(3), &now, &[0, 1], (2, 0));
        assert_eq!((after["0"], after["1"]), ((2, 0), (2, 1)));
        assert!(after["2"] != (2, 0) && after["2"] != (2, 1));
        let edge = cells.shift(&keys(3), &now, &[0, 1], (0, 50));
        assert_ne!(edge["0"], edge["1"], "never on top of each other");
    }
}
