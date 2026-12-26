//! Bounded deterministic grid, graph and baked polygon navigation.
//!
//! [`Grid`] and [`Graph`] run budgeted A* searches; [`bake`] turns explicit floor
//! triangles into a layered [`NavMesh`] whose [`NavMesh::find_path`] and
//! [`NavMesh::find_route`] return funnel-smoothed paths, optionally honouring a
//! [`NavOverlay`] of carved obstacles and off-mesh links. [`Agent`] follows a path and
//! [`Crowd`] steers many agents with deterministic ORCA avoidance. Every fallible
//! function returns [`Result`] with this crate's [`Error`].
//!
//! ```
//! use engine_navigation::{Grid, PathResult, SearchBudget};
//!
//! # fn main() -> engine_navigation::Result<()> {
//! let grid = Grid::new(3, 1, vec![Some(1); 3], false)?;
//! let path = grid.find_path([0, 0], [2, 0], SearchBudget::default())?;
//! assert_eq!(
//!     path,
//!     PathResult::Reached { nodes: vec![[0, 0], [1, 0], [2, 0]], cost: 2 }
//! );
//! # Ok(())
//! # }
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
mod crowd;
mod error;
mod flow;
mod navmesh;
pub use crowd::*;
use error::ensure;
pub use error::{Error, Result};
pub use flow::{FlowField, FlowStep};
use glam::Vec3;
pub use navmesh::*;
use std::{cmp::Reverse, collections::BinaryHeap};
/// Limits one grid or graph search.
#[derive(Clone, Copy, Debug)]
pub struct SearchBudget {
    /// Most nodes expanded before the search gives up with
    /// [`PathResult::BudgetExceeded`].
    pub max_expansions: usize,
}
impl Default for SearchBudget {
    fn default() -> Self {
        Self {
            max_expansions: 100_000,
        }
    }
}
/// The outcome of a [`Grid`] or [`Graph`] search.
///
/// The three outcomes are the complete set a budgeted search can end in, so the enum is
/// deliberately exhaustive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathResult<T> {
    /// The goal was reached.
    Reached {
        /// Nodes from start to goal, both included.
        nodes: Vec<T>,
        /// Sum of the step costs along `nodes`.
        cost: u64,
    },
    /// No path connects start and goal.
    Unreachable,
    /// The search expanded [`SearchBudget::max_expansions`] nodes without reaching the goal.
    BudgetExceeded,
}
fn search(
    count: usize,
    start: usize,
    goal: usize,
    budget: SearchBudget,
    neighbors: impl Fn(usize) -> Vec<(usize, u32)>,
    heuristic: impl Fn(usize) -> u64,
) -> PathResult<usize> {
    let mut distances = vec![u64::MAX; count];
    let mut previous = vec![None; count];
    let mut queue = BinaryHeap::new();
    distances[start] = 0;
    queue.push(Reverse((heuristic(start), 0_u64, start)));
    let mut expanded = 0;
    while let Some(Reverse((_, cost, node))) = queue.pop() {
        if cost != distances[node] {
            continue;
        }
        if node == goal {
            let mut path = vec![goal];
            let mut cursor = goal;
            while let Some(parent) = previous[cursor] {
                path.push(parent);
                cursor = parent;
            }
            path.reverse();
            return PathResult::Reached { nodes: path, cost };
        }
        if expanded >= budget.max_expansions {
            return PathResult::BudgetExceeded;
        }
        expanded += 1;
        for (next, step) in neighbors(node) {
            let candidate = cost + u64::from(step);
            if candidate < distances[next] {
                distances[next] = candidate;
                previous[next] = Some(node);
                queue.push(Reverse((candidate + heuristic(next), candidate, next)));
            }
        }
    }
    PathResult::Unreachable
}
/// A bounded 2D grid of per-cell entry costs (at most 1,000,000 cells).
#[derive(Clone, Debug)]
pub struct Grid {
    width: u32,
    height: u32,
    costs: Vec<Option<u32>>,
    diagonal: bool,
}
impl Grid {
    /// Creates a `width` x `height` grid from row-major `costs`. `None` is blocked;
    /// `Some(cost)` is the positive cost to enter a cell. With `diagonal`, moves to the
    /// eight neighbours are allowed (never cutting a blocked corner).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a dimension is zero, the grid exceeds 1,000,000 cells,
    /// `costs` does not hold exactly `width * height` entries, or a cost is zero.
    pub fn new(width: u32, height: u32, costs: Vec<Option<u32>>, diagonal: bool) -> Result<Self> {
        let count = u64::from(width) * u64::from(height);
        ensure!(
            width > 0 && height > 0 && count <= 1_000_000 && costs.len() as u64 == count,
            Error::Invalid("invalid grid dimensions")
        );
        ensure!(
            costs.iter().all(|c| c.is_none_or(|v| v > 0)),
            Error::Invalid("traversal cost must be positive")
        );
        Ok(Self {
            width,
            height,
            costs,
            diagonal,
        })
    }
    fn index(&self, p: [u32; 2]) -> Result<usize> {
        ensure!(
            p[0] < self.width && p[1] < self.height,
            Error::Invalid("cell outside grid")
        );
        Ok((p[1] * self.width + p[0]) as usize)
    }
    fn point(&self, i: usize) -> [u32; 2] {
        [i as u32 % self.width, i as u32 / self.width]
    }
    /// Sets the entry cost of cell `p` (`None` blocks it).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the cost is zero or `p` is outside the grid.
    pub fn set_cost(&mut self, p: [u32; 2], cost: Option<u32>) -> Result<()> {
        ensure!(
            cost.is_none_or(|v| v > 0),
            Error::Invalid("traversal cost must be positive")
        );
        let i = self.index(p)?;
        self.costs[i] = cost;
        Ok(())
    }
    /// Finds the cheapest path from `start` to `goal` with A* (an admissible octile or
    /// Manhattan heuristic scaled by the cheapest cell cost).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `start` or `goal` is outside the grid.
    pub fn find_path(
        &self,
        start: [u32; 2],
        goal: [u32; 2],
        budget: SearchBudget,
    ) -> Result<PathResult<[u32; 2]>> {
        let a = self.index(start)?;
        let b = self.index(goal)?;
        if self.costs[a].is_none() || self.costs[b].is_none() {
            return Ok(PathResult::Unreachable);
        }
        let minimum = self.costs.iter().flatten().copied().min().unwrap_or(1) as u64;
        let result = search(
            self.costs.len(),
            a,
            b,
            budget,
            |i| self.neighbors(i),
            |i| {
                let p = self.point(i);
                let dx = u64::from(p[0].abs_diff(goal[0]));
                let dy = u64::from(p[1].abs_diff(goal[1]));
                (if self.diagonal { dx.max(dy) } else { dx + dy }) * minimum
            },
        );
        Ok(match result {
            PathResult::Reached { nodes, cost } => PathResult::Reached {
                nodes: nodes.into_iter().map(|i| self.point(i)).collect(),
                cost,
            },
            PathResult::Unreachable => PathResult::Unreachable,
            PathResult::BudgetExceeded => PathResult::BudgetExceeded,
        })
    }
    fn neighbors(&self, i: usize) -> Vec<(usize, u32)> {
        let mut result = Vec::with_capacity(8);
        self.collect_neighbors(i, &mut result);
        result
    }
    fn collect_neighbors(&self, i: usize, result: &mut Vec<(usize, u32)>) {
        result.clear();
        let [x, y] = self.point(i);
        for dy in -1_i64..=1 {
            for dx in -1_i64..=1 {
                if (dx == 0 && dy == 0) || (!self.diagonal && dx != 0 && dy != 0) {
                    continue;
                }
                let nx = i64::from(x) + dx;
                let ny = i64::from(y) + dy;
                if nx < 0 || ny < 0 || nx >= i64::from(self.width) || ny >= i64::from(self.height) {
                    continue;
                }
                if dx != 0 && dy != 0 {
                    let horizontal = (y * self.width + nx as u32) as usize;
                    let vertical = (ny as u32 * self.width + x) as usize;
                    if self.costs[horizontal].is_none() || self.costs[vertical].is_none() {
                        continue;
                    }
                }
                let next = (ny as u32 * self.width + nx as u32) as usize;
                if let Some(cost) = self.costs[next] {
                    result.push((next, cost));
                }
            }
        }
    }
}
/// A bounded directed graph with positive edge costs (at most 1,000,000 nodes and
/// 8,000,000 edges).
#[derive(Clone, Debug)]
pub struct Graph {
    edges: Vec<Vec<(usize, u32)>>,
}
impl Graph {
    /// Creates a graph from per-node `(target, cost)` adjacency lists; duplicates are
    /// removed.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the graph is empty, an edge targets a missing node or costs
    /// zero; [`Error::LimitExceeded`] when it exceeds its node or edge limit.
    pub fn new(mut edges: Vec<Vec<(usize, u32)>>) -> Result<Self> {
        ensure!(!edges.is_empty(), Error::Invalid("graph is empty"));
        ensure!(
            edges.len() <= 1_000_000 && edges.iter().map(Vec::len).sum::<usize>() <= 8_000_000,
            Error::LimitExceeded("graph exceeds limits")
        );
        ensure!(
            edges
                .iter()
                .flatten()
                .all(|(i, c)| *i < edges.len() && *c > 0),
            Error::Invalid("invalid edge")
        );
        for neighbors in &mut edges {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
        Ok(Self { edges })
    }
    /// Finds the cheapest path from `start` to `goal`. Dijkstra is A* with zero heuristic;
    /// arbitrary graph costs need no spatial assumption.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `start` or `goal` is not a node of the graph.
    pub fn find_path(
        &self,
        start: usize,
        goal: usize,
        budget: SearchBudget,
    ) -> Result<PathResult<usize>> {
        ensure!(
            start < self.edges.len() && goal < self.edges.len(),
            Error::Invalid("invalid node")
        );
        Ok(search(
            self.edges.len(),
            start,
            goal,
            budget,
            |i| self.edges[i].clone(),
            |_| 0,
        ))
    }
}
/// A path follower: a position plus waypoints visited in order.
#[derive(Clone, Debug)]
pub struct Agent {
    position: Vec3,
    path: Vec<Vec3>,
    next: usize,
}
impl Agent {
    /// Creates an agent at `position` with no path.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `position` is non-finite or a coordinate exceeds `1e8`.
    pub fn new(position: Vec3) -> Result<Self> {
        ensure!(
            position.is_finite() && position.abs().max_element() <= 1e8,
            Error::Invalid("invalid position")
        );
        Ok(Self {
            position,
            path: Vec::new(),
            next: 0,
        })
    }
    /// Replaces the path and restarts at its first waypoint.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the path has over 1,000,000 points or a point is non-finite
    /// or has a coordinate beyond `1e8`.
    pub fn set_path(&mut self, path: Vec<Vec3>) -> Result<()> {
        ensure!(
            path.len() <= 1_000_000
                && path
                    .iter()
                    .all(|p| p.is_finite() && p.abs().max_element() <= 1e8),
            Error::Invalid("invalid path")
        );
        self.path = path;
        self.next = 0;
        Ok(())
    }
    /// Drops the path (an empty path is always valid).
    pub(crate) fn clear_path(&mut self) {
        self.path.clear();
        self.next = 0;
    }
    /// The current position.
    pub fn position(&self) -> Vec3 {
        self.position
    }
    /// Teleports the follower without touching its path (used by steering integrators).
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `position` is non-finite or a coordinate exceeds `1e8`.
    pub fn set_position(&mut self, position: Vec3) -> Result<()> {
        ensure!(
            position.is_finite() && position.abs().max_element() <= 1e8,
            Error::Invalid("invalid position")
        );
        self.position = position;
        Ok(())
    }
    /// The waypoints, including those already reached.
    pub fn path(&self) -> &[Vec3] {
        &self.path
    }
    /// Index of the waypoint currently being approached; `path().len()` when arrived.
    pub fn next_index(&self) -> usize {
        self.next
    }
    /// The waypoint currently being approached, if any.
    pub fn target(&self) -> Option<Vec3> {
        self.path.get(self.next).copied()
    }
    /// Marks the current waypoint as reached without moving.
    pub fn skip_waypoint(&mut self) {
        self.next = (self.next + 1).min(self.path.len());
    }
    /// True when every waypoint has been reached (always true for an empty path).
    pub fn arrived(&self) -> bool {
        self.next == self.path.len()
    }
    /// Moves up to `dt * speed` along the path, passing reached waypoints, and returns the
    /// new position.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `dt` is outside `0..=60` or `speed` outside `0..=1e6` (or
    /// either is non-finite), or a waypoint distance overflows.
    pub fn advance(&mut self, dt: f32, speed: f32) -> Result<Vec3> {
        ensure!(
            dt.is_finite()
                && (0.0..=60.).contains(&dt)
                && speed.is_finite()
                && (0.0..=1e6).contains(&speed),
            Error::Invalid("invalid movement")
        );
        let mut remaining = dt * speed;
        while self.next < self.path.len() {
            let delta = self.path[self.next] - self.position;
            let length = delta.length();
            ensure!(length.is_finite(), Error::Invalid("path distance overflow"));
            if length <= remaining {
                self.position = self.path[self.next];
                self.next += 1;
                remaining -= length;
            } else {
                self.position += delta * (remaining / length);
                break;
            }
        }
        Ok(self.position)
    }
}
