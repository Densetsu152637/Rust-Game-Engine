//! Multi-source reverse Dijkstra on the same legal moves as grid A*.

use super::{BinaryHeap, Error, Grid, Result, Reverse, SearchBudget, ensure};

/// One reachable cell's route to the cheapest destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowStep {
    /// Remaining entry cost, excluding the sampled cell.
    pub cost: u64,
    /// Destination chosen for this cell.
    pub goal: [u32; 2],
    /// Adjacent cell on the route, or the sampled cell itself at a destination.
    pub next: [u32; 2],
}

// Row-major indices fit in u32 under Grid's million-cell limit.
// Tuple order breaks equal-cost ties by goal and then next cell.
type Entry = (u64, u32, u32);

/// Immutable shared routes. Finish using this field before editing its grid.
#[derive(Debug)]
pub struct FlowField<'a> {
    grid: &'a Grid,
    entries: Vec<Entry>,
}

impl Grid {
    /// Builds one field for any number of agents sharing a set of destinations.
    /// Blocked goals are ignored. Ties prefer the earliest row-major goal, then
    /// the earliest row-major next cell. Each reachable cell consumes one expansion.
    ///
    /// ```
    /// # use engine_navigation::{Grid, SearchBudget};
    /// # fn main() -> engine_navigation::Result<()> {
    /// let grid = Grid::new(3, 1, vec![Some(1); 3], false)?;
    /// let field = grid.flow_field(&[[1, 0]], SearchBudget::default())?;
    /// for start in [[0, 0], [2, 0]] {
    ///     assert_eq!(field.sample(start)?.map(|s| s.next), Some([1, 0]));
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for empty or out-of-bounds goals and
    /// [`Error::LimitExceeded`] for more than one million goals or insufficient
    /// expansion budget. No partial routes are returned.
    pub fn flow_field(&self, goals: &[[u32; 2]], budget: SearchBudget) -> Result<FlowField<'_>> {
        ensure!(!goals.is_empty(), Error::Invalid("missing flow goal"));
        ensure!(
            goals.len() <= 1_000_000,
            Error::LimitExceeded("too many flow goals")
        );
        let mut entries = vec![(u64::MAX, 0, 0); self.costs.len()];
        let mut queue = BinaryHeap::new();
        for &goal in goals {
            let i = self.index(goal)?;
            if self.costs[i].is_some() && entries[i].0 != 0 {
                entries[i] = (0, i as u32, i as u32);
                queue.push(Reverse((0, i as u32, i)));
            }
        }

        let mut remaining = budget.max_expansions;
        let mut neighbors = Vec::with_capacity(8);
        while let Some(Reverse((cost, goal, cell))) = queue.pop() {
            if (cost, goal) != (entries[cell].0, entries[cell].1) {
                continue;
            }
            remaining = remaining
                .checked_sub(1)
                .ok_or(Error::LimitExceeded("flow expansion budget exhausted"))?;
            // Moves are symmetric, prices are not. The forward move enters
            // this cell. Even a million maximum-cost steps fit in u64.
            let price = self.costs[cell].ok_or(Error::Invalid("blocked flow cell"))?;
            let candidate = (cost + u64::from(price), goal, cell as u32);
            self.collect_neighbors(cell, &mut neighbors);
            for &(from, _) in &neighbors {
                let old = entries[from];
                if candidate < old {
                    entries[from] = candidate;
                    if (candidate.0, goal) != (old.0, old.1) {
                        queue.push(Reverse((candidate.0, goal, from)));
                    }
                }
            }
        }
        Ok(FlowField {
            grid: self,
            entries,
        })
    }
}

impl FlowField<'_> {
    /// Returns the next step in constant time, or `None` for blocked or unreachable cells.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a cell outside the grid.
    pub fn sample(&self, cell: [u32; 2]) -> Result<Option<FlowStep>> {
        let (cost, goal, next) = self.entries[self.grid.index(cell)?];
        Ok((cost != u64::MAX).then(|| FlowStep {
            cost,
            goal: self.grid.point(goal as usize),
            next: self.grid.point(next as usize),
        }))
    }

    /// Bytes retained by the route table, excluding the borrowed grid and build scratch.
    pub fn storage_bytes(&self) -> usize {
        self.entries.capacity() * size_of::<Entry>()
    }
}
