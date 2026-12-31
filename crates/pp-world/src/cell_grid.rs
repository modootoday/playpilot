//! Finite rectangular cell windows and deterministic bounded rebuilds.
//! This is separate from the radial residency/hysteresis WorldStreamer.

/// Finite X/Z grid, with nonnegative in-grid indices and caller-defined
/// offset from the signed world lattice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FiniteCellGrid {
    cell_size: f64,
    dimensions: [i32; 2],
    offset: [i32; 2],
}

impl FiniteCellGrid {
    /// Requires positive finite cell size and positive rectangular dimensions.
    pub const fn new(cell_size: f64, dimensions: [i32; 2], offset: [i32; 2]) -> Option<Self> {
        if !cell_size.is_finite() || cell_size <= 0.0 || dimensions[0] <= 0 || dimensions[1] <= 0 {
            return None;
        }
        Some(Self {
            cell_size,
            dimensions,
            offset,
        })
    }

    /// Floors before integer offset, rejecting nonfinite or unrepresentable
    /// signed lattice/index coordinates. A valid center may be outside the
    /// finite grid; its clipped window can still overlap it.
    #[inline]
    pub fn world_to_cell(self, world: [f64; 2]) -> Option<[i32; 2]> {
        let axis = |i: usize| {
            let q = (world[i] / self.cell_size).floor();
            if !q.is_finite() || q < i32::MIN as f64 || q > i32::MAX as f64 {
                return None;
            }
            (q as i32).checked_add(self.offset[i])
        };
        Some([axis(0)?, axis(1)?])
    }

    /// Clipped square iterator: Z outer, X inner, with no out-of-grid scan.
    pub fn window(self, center: [i32; 2], radius: u32) -> CellWindow {
        let r = i64::from(radius);
        let min =
            [0, 1].map(|i| (i64::from(center[i]) - r).clamp(0, i64::from(self.dimensions[i])));
        let max =
            [0, 1].map(|i| (i64::from(center[i]) + r + 1).clamp(0, i64::from(self.dimensions[i])));
        CellWindow {
            min,
            max,
            next: min,
        }
    }

    /// Full nominal ownership independent of actual visited-prefix count,
    /// clipping, or materialized items. Overflow-safe signed differences.
    #[inline]
    pub fn nominal_contains(center: [i32; 2], radius: u32, cell: [i32; 2]) -> bool {
        let r = i64::from(radius);
        (i64::from(center[0]) - i64::from(cell[0])).abs() <= r
            && (i64::from(center[1]) - i64::from(cell[1])).abs() <= r
    }
}

/// Nonallocating row-major iteration over a finite clipped window.
#[derive(Debug, Clone)]
pub struct CellWindow {
    min: [i64; 2],
    max: [i64; 2],
    next: [i64; 2],
}

impl Iterator for CellWindow {
    type Item = [i32; 2];

    fn next(&mut self) -> Option<Self::Item> {
        if self.next[0] >= self.max[0] || self.next[1] >= self.max[1] {
            return None;
        }
        let cell = [self.next[0] as i32, self.next[1] as i32];
        self.next[0] += 1;
        if self.next[0] == self.max[0] {
            self.next[0] = self.min[0];
            self.next[1] += 1;
        }
        Some(cell)
    }
}

/// Append-only bounded view of caller-owned output storage. No item can be
/// appended beyond the supplied limit. Preallocate the underlying vector to
/// avoid allocation; this view itself does not allocate.
pub struct BoundedCellWriter<'a, T> {
    items: &'a mut Vec<T>,
    cap: usize,
}

impl<'a, T> BoundedCellWriter<'a, T> {
    /// Does not clear or truncate existing items.
    pub fn new(items: &'a mut Vec<T>, cap: usize) -> Self {
        Self { items, cap }
    }

    #[inline]
    pub fn is_full(&self) -> bool {
        self.items.len() >= self.cap
    }

    #[inline]
    pub fn remaining(&self) -> usize {
        self.cap.saturating_sub(self.items.len())
    }

    /// Returns the unappended value when the cap is already reached.
    #[inline]
    pub fn push(&mut self, item: T) -> Result<(), T> {
        if self.is_full() {
            return Err(item);
        }
        self.items.push(item);
        Ok(())
    }
}

/// Deterministic full-window CPU rebuild state. The caller owns generated
/// items, canonical generation policy and reusable output storage. This
/// is not a differential residency cache or GPU resource manager.
#[derive(Debug, Clone, Copy)]
pub struct CellGridStreamer {
    grid: FiniteCellGrid,
    radius: u32,
    item_cap: usize,
    center: Option<[i32; 2]>,
    visited: u32,
}

impl CellGridStreamer {
    /// Rejects configurations whose largest possible clipped window exceeds
    /// the explicit cell-visit limit, even if the current location is sparse.
    pub const fn new(
        grid: FiniteCellGrid,
        radius: u32,
        max_cells: u32,
        item_cap: usize,
    ) -> Option<Self> {
        let side = radius as u64 * 2 + 1;
        let width = if side < grid.dimensions[0] as u64 {
            side
        } else {
            grid.dimensions[0] as u64
        };
        let height = if side < grid.dimensions[1] as u64 {
            side
        } else {
            grid.dimensions[1] as u64
        };
        if width * height > max_cells as u64 {
            return None;
        }
        Some(Self {
            grid,
            radius,
            item_cap,
            center: None,
            visited: 0,
        })
    }

    pub const fn center_cell(&self) -> Option<[i32; 2]> {
        self.center
    }

    /// The actually visited prefix, including zero-yield cells and the cell
    /// whose callback interrupted generation. Not nominal window size.
    pub const fn visited_cells(&self) -> u32 {
        self.visited
    }

    /// Rebuilds once upon a changed valid center, clearing caller storage
    /// and walking the clipped window in deterministic order. A same-center
    /// call is a no-op, and invalid coordinates return None without changes.
    /// Keep the same logical output storage paired with this tracker;
    /// replacing or clearing it independently does not trigger a rebuild.
    ///
    /// The callback returns true to interrupt iteration. Reaching the item
    /// cap alone does not stop the visitor: the callback may still visit
    /// zero-yield cells, but the writer prevents any cap overrun. Returns
    /// Some(true) for rebuilt and Some(false) for same center.
    pub fn update<T>(
        &mut self,
        world: [f64; 2],
        items: &mut Vec<T>,
        mut visit: impl FnMut([i32; 2], &mut BoundedCellWriter<'_, T>) -> bool,
    ) -> Option<bool> {
        let center = self.grid.world_to_cell(world)?;
        if self.center == Some(center) {
            return Some(false);
        }
        self.center = Some(center);
        self.visited = 0;
        items.clear();
        let mut writer = BoundedCellWriter::new(items, self.item_cap);
        for cell in self.grid.window(center, self.radius) {
            self.visited += 1;
            if visit(cell, &mut writer) {
                break;
            }
        }
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unequal_grid_window_matches_independent_enumeration_and_bounds() {
        let Some(grid) = FiniteCellGrid::new(17.0, [5, 9], [2, 4]) else {
            panic!("valid grid")
        };
        assert_eq!(grid.world_to_cell([-17.0, 17.0]), Some([1, 5]));
        assert_eq!(grid.world_to_cell([-17.00001, -0.00001]), Some([0, 3]));
        assert_eq!(grid.world_to_cell([0.0, 0.0]), Some([2, 4]));
        assert_eq!(grid.world_to_cell([f64::NAN, 0.0]), None);
        assert_eq!(grid.world_to_cell([f64::MAX, 0.0]), None);
        assert_eq!(grid.world_to_cell([f64::from(i32::MAX) * 17.0, 0.0]), None);
        assert!(FiniteCellGrid::new(0.0, [5, 9], [2, 4]).is_none());
        assert!(FiniteCellGrid::new(f64::INFINITY, [5, 9], [2, 4]).is_none());
        assert!(FiniteCellGrid::new(17.0, [0, 9], [2, 4]).is_none());
        assert!(CellGridStreamer::new(grid, 3, 34, 10).is_none());
        assert!(CellGridStreamer::new(grid, 3, 35, 10).is_some());
        let mut windows = 0;
        for x in -5..10 {
            for z in -5..14 {
                for radius in [0, 1, 3, 10] {
                    let expected: Vec<_> = (0_i32..9)
                        .flat_map(|cz| (0_i32..5).map(move |cx| [cx, cz]))
                        .filter(|c| {
                            (c[0] - x).abs() <= radius as i32 && (c[1] - z).abs() <= radius as i32
                        })
                        .collect();
                    assert_eq!(grid.window([x, z], radius).collect::<Vec<_>>(), expected);
                    windows += 1;
                }
            }
        }
        assert!(grid.window([i32::MIN, i32::MAX], 3).next().is_none());
        assert!(FiniteCellGrid::nominal_contains(
            [i32::MIN, 0],
            u32::MAX,
            [i32::MAX, 0]
        ));
        println!("finite rectangular window oracle cases={windows}");
    }

    #[test]
    fn bounded_visitor_preserves_cap_interruption_and_stationary_noop() {
        let Some(grid) = FiniteCellGrid::new(11.0, [3, 5], [1, 2]) else {
            panic!("valid grid")
        };
        let Some(mut streamer) = CellGridStreamer::new(grid, 1, 9, 2) else {
            panic!("valid config")
        };
        let mut items = Vec::with_capacity(2);
        let cap = items.capacity();
        let mut visited = Vec::new();
        let update = streamer.update([0.0, 0.0], &mut items, |cell, writer| {
            visited.push(cell);
            if cell == [0, 1] {
                assert!(writer.push(1).is_ok());
                assert!(writer.push(2).is_ok());
                return false;
            }
            if cell == [1, 1] {
                return false;
            } // zero-yield cell after capacity reached
            assert!(writer.is_full() && writer.remaining() == 0);
            assert_eq!(writer.push(3), Err(3));
            true
        });
        assert_eq!(update, Some(true));
        assert_eq!(visited, [[0, 1], [1, 1], [2, 1]]);
        assert_eq!(streamer.visited_cells(), 3);
        assert_eq!(items, [1, 2]);
        assert_eq!(items.capacity(), cap);
        assert!(FiniteCellGrid::nominal_contains([1, 2], 1, [2, 3]));
        assert_eq!(
            streamer.update([1.0, 1.0], &mut items, |_, _| panic!("stationary callback")),
            Some(false)
        );
        assert_eq!(
            streamer.update([f64::NAN, 0.0], &mut items, |_, _| panic!(
                "invalid callback"
            )),
            None
        );
        assert_eq!(items, [1, 2]);
        assert_eq!(streamer.visited_cells(), 3);
        assert_eq!(
            streamer.update([1000.0, 1000.0], &mut items, |_, _| panic!(
                "empty callback"
            )),
            Some(true)
        );
        assert!(items.is_empty());
        assert_eq!(streamer.visited_cells(), 0);
        assert_eq!(streamer.center_cell(), Some([91, 92]));
    }
}
