//! Fills texels without light from their neighbours.
use crate::output::{LightmapImage, Region};
use std::ops::Range;

/// Fills texels whose `valid` is false, and `padding` texels around the region.
/// A region without a valid texel is left unchanged.
///
/// `valid` has one entry per texel of the region, covered or not, row by row from the top. Texels
/// are filled in rings: each takes the mean of those of its eight neighbours that are valid or
/// that an earlier ring has filled. Padding beyond the border of the map is left out, and the old
/// content of filled texels never counts. Regions of one `plan` with this `padding` can be filled
/// in any order, because none reaches the texels that another one fills.
///
/// Nothing changes if `valid` does not match the region, the region does not lie in the map or
/// the map does not hold as many pixels as its size says.
#[doc(hidden)]
pub fn dilate(map: &mut LightmapImage, region: &Region, valid: &[bool], padding: u32) {
    let Some(window) = Window::new(map, region, padding) else {
        return;
    };
    let Some(mut states) = window.states(region, valid) else {
        return;
    };
    let mut ring: Vec<usize> = (0..states.len())
        .filter(|&index| {
            states[index] == State::Empty
                && window
                    .neighbours(index)
                    .any(|neighbour| states[neighbour] == State::Filled)
        })
        .collect();
    while !ring.is_empty() {
        let values: Vec<[f32; 3]> = ring
            .iter()
            .map(|&index| mean_of_filled(map, &window, &states, index))
            .collect();
        for (&index, value) in ring.iter().zip(values) {
            map.pixels[window.pixel(index)] = value;
            states[index] = State::Filled;
        }
        ring = next_ring(&window, &mut states, &ring);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Empty,
    /// Listed for the next ring.
    Queued,
    Filled,
}

/// The empty neighbours of `ring`, each once.
fn next_ring(window: &Window, states: &mut [State], ring: &[usize]) -> Vec<usize> {
    let mut next = Vec::new();
    for neighbour in ring.iter().flat_map(|&index| window.neighbours(index)) {
        if states[neighbour] == State::Empty {
            states[neighbour] = State::Queued;
            next.push(neighbour);
        }
    }
    next
}

fn mean_of_filled(
    map: &LightmapImage,
    window: &Window,
    states: &[State],
    index: usize,
) -> [f32; 3] {
    let mut sum = [0.0_f64; 3];
    let mut count = 0.0_f64;
    let filled = window
        .neighbours(index)
        .filter(|&neighbour| states[neighbour] == State::Filled);
    for neighbour in filled {
        let value = map.pixels[window.pixel(neighbour)];
        sum = [0, 1, 2].map(|channel| sum[channel] + f64::from(value[channel]));
        count += 1.0;
    }
    sum.map(|sum| (sum / count) as f32)
}

/// The part of a map that a region and its padding cover. Its texels have indices of their own,
/// row by row from the top.
struct Window {
    columns: Range<usize>,
    rows: Range<usize>,
    map_width: usize,
}

impl Window {
    /// `None` if the region does not lie in a map with the right number of pixels.
    fn new(map: &LightmapImage, region: &Region, padding: u32) -> Option<Self> {
        let [width, height] = map.size;
        let pixels = (width as usize).checked_mul(height as usize)?;
        let range = |axis: usize| {
            let end = region.origin[axis].checked_add(region.size[axis])?;
            let first = region.origin[axis].saturating_sub(padding);
            let last = end.saturating_add(padding).min(map.size[axis]);
            (end <= map.size[axis]).then_some(first as usize..last as usize)
        };
        (pixels == map.pixels.len()).then_some(Self {
            columns: range(0)?,
            rows: range(1)?,
            map_width: width as usize,
        })
    }

    /// The state of every texel before the first ring; `None` if `valid` has another length than
    /// the region.
    fn states(&self, region: &Region, valid: &[bool]) -> Option<Vec<State>> {
        let [width, height] = region.size.map(|edge| edge as usize);
        if valid.len() != width.checked_mul(height)? {
            return None;
        }
        let [left, top] = [
            region.origin[0] as usize - self.columns.start,
            region.origin[1] as usize - self.rows.start,
        ];
        let mut states = vec![State::Empty; self.columns.len() * self.rows.len()];
        for (index, _) in valid.iter().enumerate().filter(|(_, valid)| **valid) {
            let [column, row] = [left + index % width, top + index / width];
            states[row * self.columns.len() + column] = State::Filled;
        }
        Some(states)
    }

    /// The index of a texel in the pixels of the map.
    fn pixel(&self, index: usize) -> usize {
        let width = self.columns.len();
        let [column, row] = [index % width, index / width];
        (self.rows.start + row) * self.map_width + self.columns.start + column
    }

    /// The up to eight texels around a texel, row by row.
    fn neighbours(&self, index: usize) -> impl Iterator<Item = usize> + use<> {
        let [width, height] = [self.columns.len(), self.rows.len()];
        let [column, row] = [index % width, index / width];
        let around = |at: usize, count: usize| at.saturating_sub(1)..(at + 2).min(count);
        let columns = around(column, width);
        around(row, height)
            .flat_map(move |row| columns.clone().map(move |column| row * width + column))
            .filter(move |&neighbour| neighbour != index)
    }
}
