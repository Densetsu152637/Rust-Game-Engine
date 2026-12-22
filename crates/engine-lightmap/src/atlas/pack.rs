//! Deterministic skyline packing into the fewest maps that first fit finds.
use super::MAX_MAPS;

/// Where the regions went.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Packing {
    /// Width and height of each map, trimmed to its regions.
    pub(super) map_sizes: Vec<[u32; 2]>,
    /// Map and origin of each region, in the order of the sizes.
    pub(super) places: Vec<(usize, [u32; 2])>,
}

/// A stretch of the skyline: the lowest free row over `width` columns from `x`.
struct Step {
    x: u32,
    y: u32,
    width: u32,
}

/// The free space of one map, below which nothing more is placed.
struct Skyline {
    edge: u32,
    steps: Vec<Step>,
}

impl Skyline {
    fn new(edge: u32) -> Self {
        let floor = Step {
            x: 0,
            y: 0,
            width: edge,
        };
        Self {
            edge,
            steps: vec![floor],
        }
    }

    /// Takes the topmost free place for a rectangle, the leftmost of equals.
    fn place(&mut self, [width, height]: [u32; 2]) -> Option<[u32; 2]> {
        let (y, x, step) = (0..self.steps.len())
            .filter_map(|step| {
                self.rest_row(step, width)
                    .map(|y| (y, self.steps[step].x, step))
            })
            .min()?;
        if y + height > self.edge {
            return None;
        }
        self.cover(step, [x, y], [width, height]);
        Some([x, y])
    }

    /// The first free row under `width` columns from the start of `step`.
    fn rest_row(&self, step: usize, width: u32) -> Option<u32> {
        let end = self.steps[step].x + width;
        if end > self.edge {
            return None;
        }
        self.steps[step..]
            .iter()
            .take_while(|step| step.x < end)
            .map(|step| step.y)
            .max()
    }

    /// Raises the skyline over a rectangle that starts at the start of `first`.
    fn cover(&mut self, first: usize, [x, y]: [u32; 2], [width, height]: [u32; 2]) {
        let end = x + width;
        let hidden = self.steps[first..]
            .iter()
            .take_while(|step| step.x + step.width <= end)
            .count();
        if let Some(cut) = self.steps.get_mut(first + hidden) {
            cut.width = cut.x + cut.width - end;
            cut.x = end;
        }
        let raised = Step {
            x,
            y: y + height,
            width,
        };
        self.steps.splice(first..first + hidden, [raised]);
        self.steps.dedup_by(|step, before| {
            let level = step.y == before.y;
            if level {
                before.width += step.width;
            }
            level
        });
    }
}

/// Packs rectangles of `sizes` texels in the given `order`, each into the first map with room.
///
/// Every region keeps `padding` texels of its own on each side, so two regions are at least
/// `2 * padding` apart and the texels that dilation fills for one never belong to the other. On
/// the border of a map the padding falls outside: the sampler clamps there
/// (`engine-render-pipeline/src/indirect/gpu.rs`), so it would never be read.
///
/// `None` if the regions need more than [`MAX_MAPS`] maps of `max_edge` texels per edge, or if the
/// trimmed maps hold more than `texel_budget` texels.
pub(super) fn pack(
    sizes: &[[u32; 2]],
    order: &[usize],
    [max_edge, padding]: [u32; 2],
    texel_budget: u64,
) -> Option<Packing> {
    let needed: u64 = sizes.iter().map(|&size| area(size)).sum();
    if needed > texel_budget {
        return None;
    }
    // In padded coordinates a region starts `padding` texels after its rectangle, and the map
    // `padding` texels after the skyline. The two shifts cancel.
    let margin = 2 * padding;
    let mut maps: Vec<Skyline> = Vec::new();
    let mut map_sizes: Vec<[u32; 2]> = Vec::new();
    let mut places = vec![(0, [0, 0]); sizes.len()];
    for &index in order {
        let size = sizes[index];
        let padded = size.map(|edge| edge + margin);
        let placed = maps
            .iter_mut()
            .enumerate()
            .find_map(|(map, skyline)| Some((map, skyline.place(padded)?)));
        let (map, origin) = match placed {
            Some(place) => place,
            None if maps.len() < MAX_MAPS => {
                let mut skyline = Skyline::new(max_edge + margin);
                let origin = skyline.place(padded)?;
                maps.push(skyline);
                map_sizes.push([0, 0]);
                (maps.len() - 1, origin)
            }
            None => return None,
        };
        places[index] = (map, origin);
        let used = &mut map_sizes[map];
        *used = [0, 1].map(|axis| used[axis].max(origin[axis] + size[axis]));
    }
    let used: u64 = map_sizes.iter().map(|&size| area(size)).sum();
    (used <= texel_budget).then_some(Packing { map_sizes, places })
}

fn area([width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height)
}
