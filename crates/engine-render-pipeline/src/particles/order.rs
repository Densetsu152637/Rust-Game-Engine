//! The CPU side of pool upkeep: the layouts `particles_order.wgsl` reads, the
//! floating-origin shift, the back-to-front draw order and the steps of the
//! sorting network that produces it.

use super::{GpuParticle, WORKGROUP_SIZE};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::iter::once;

/// `log2` of [`WORKGROUP_SIZE`]: merges up to this level run inside a workgroup.
const WINDOW_LEVEL: u32 = WORKGROUP_SIZE.trailing_zeros();

/// Per-emitter parameters of the upkeep passes (`Order` in
/// `particles_order.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(super) struct OrderUniform {
    /// xyz translation of live particles.
    pub shift: [f32; 4],
    /// Row 2 of the view's world-to-view matrix.
    pub view_z: [f32; 4],
    /// x pool capacity, y blocks of [`WORKGROUP_SIZE`] slots.
    pub counts: [u32; 4],
}

/// Bytes of [`OrderUniform`].
pub(super) const ORDER_UNIFORM_BYTES: u64 = std::mem::size_of::<OrderUniform>() as u64;
/// Byte offset of [`OrderUniform::view_z`].
pub(super) const VIEW_Z_OFFSET: u64 = std::mem::offset_of!(OrderUniform, view_z) as u64;
/// Bytes of one draw list entry: sort key and pool slot.
pub(super) const ENTRY_BYTES: u64 = 8;
/// Bytes of the arguments of one non-indexed indirect draw: vertex count,
/// instance count, first vertex, first instance.
pub(super) const DRAW_ARGS_BYTES: u64 = 16;
/// Bytes of the `SortStep` uniform.
pub(super) const SORT_STEP_BYTES: u64 = 16;

/// Entries sorted for a pool of which at most `slots` slots are in use: the
/// next power of two, at least one workgroup.
pub(super) fn sort_count(slots: u32) -> u32 {
    slots.next_power_of_two().max(WORKGROUP_SIZE)
}

/// The translation of particles stored relative to `previous` when the local
/// origin moves to `current` (both absolute); `None` if it did not move.
pub(super) fn origin_shift(previous: [f64; 3], current: [f64; 3]) -> Option<Vec3> {
    (previous != current)
        .then(|| Vec3::from_array(std::array::from_fn(|i| (previous[i] - current[i]) as f32)))
}

/// One dispatch of the sorting network (a bitonic sorter whose every exchange
/// moves the smaller entry down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SortStep {
    /// Sort every window of [`WORKGROUP_SIZE`] entries.
    SortWindows,
    /// Compare mirrored entries in runs of this many entries.
    Flip(u32),
    /// Compare entries half a run of this many entries apart.
    Disperse(u32),
    /// The remaining disperse steps, inside each window.
    DisperseWindows,
}

impl SortStep {
    /// Workgroups that cover `count` entries.
    pub(super) fn workgroups(self, count: u32) -> u32 {
        match self {
            Self::SortWindows | Self::DisperseWindows => count / WORKGROUP_SIZE,
            // One invocation per pair.
            Self::Flip(_) | Self::Disperse(_) => count / (2 * WORKGROUP_SIZE),
        }
    }
}

/// The steps that sort `count` entries, a value of [`sort_count`].
pub(super) fn sort_steps(count: u32) -> impl Iterator<Item = SortStep> {
    let merges = (WINDOW_LEVEL + 1)..(count.trailing_zeros() + 1);
    once(SortStep::SortWindows).chain(merges.flat_map(|level| {
        once(SortStep::Flip(1 << level))
            .chain(
                (WINDOW_LEVEL + 1..level)
                    .rev()
                    .map(|inner| SortStep::Disperse(1 << inner)),
            )
            .chain(once(SortStep::DisperseWindows))
    }))
}

/// The sort key of view-space depth `z` (negative in front of the camera):
/// ascending keys are ascending `z`, so the farthest particle comes first. The
/// same function as `depth_key` in `particles_order.wgsl`.
pub fn depth_key(z: f32) -> u32 {
    let bits = z.to_bits();
    let key = if z.is_sign_negative() {
        !bits
    } else {
        bits | 0x8000_0000
    };
    key.min(u32::MAX - 1)
}

/// The slots an alpha-blended emitter draws, in draw order: live slots back to
/// front along the view axis of `view_from_world`, equal depths in slot order.
/// The reference of the GPU sort; the GPU may round a depth differently, so two
/// particles within rounding of the same depth can swap.
pub fn reference_order(particles: &[GpuParticle], view_from_world: Mat4) -> Vec<u32> {
    let mut entries: Vec<(u32, u32)> = particles
        .iter()
        .zip(0u32..)
        .filter(|(particle, _)| particle.is_alive())
        .map(|(particle, slot)| {
            let position = Vec3::from_array(particle.position).extend(1.0);
            (depth_key(view_from_world.row(2).dot(position)), slot)
        })
        .collect();
    entries.sort_unstable();
    entries.into_iter().map(|(_, slot)| slot).collect()
}
