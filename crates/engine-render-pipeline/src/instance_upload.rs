//! Per-view instance upload planning and instrumentation.

use crate::{GpuInstance, Grouping, group_keys};

const MAX_WRITES: usize = 64;

/// Build the mesh path's groups of compatible instances, or emit singleton
/// draws in input order when batching is disabled for reference captures.
pub fn mesh_groups(
    keys: &[(u64, u64)],
    grouping: Grouping,
    batching: bool,
) -> Vec<(Vec<usize>, (u64, u64))> {
    if batching {
        group_keys(keys, grouping)
    } else {
        keys.iter()
            .enumerate()
            .map(|(index, &key)| (vec![index], key))
            .collect()
    }
}

/// Counters for the built-in instance and compaction buffers of one view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadStats {
    /// Instance payload bytes written, including separate Hi-Z source writes.
    pub bytes: u64,
    /// Queue writes of instance records.
    pub writes: u64,
    /// GPU buffers created for direct instances and indirect compaction.
    pub buffers: u64,
}

/// Emit byte offsets and payloads that turn a buffer containing exactly
/// `previous` into `next`. Pass an empty previous slice after reallocating.
/// The consumer must enqueue all writes in order before using the buffer.
pub fn write_changes(
    previous: &[GpuInstance],
    next: &[GpuInstance],
    mut write: impl FnMut(u64, &[u8]),
) {
    if next.is_empty() {
        return;
    }
    if previous.len() != next.len() {
        return write(0, bytemuck::cast_slice(next));
    }

    // Delay emission until churn and order checks pass. Bound both stack
    // space and the number of small queue allocations on scattered changes.
    let mut spans = [(0, 0); MAX_WRITES];
    let mut used = 0usize;
    let mut dirty = 0;
    for (index, (old, new)) in previous.iter().zip(next).enumerate() {
        if bytemuck::bytes_of(old) == bytemuck::bytes_of(new) {
            continue;
        }
        dirty += 1;
        if old.params[0] != new.params[0] || dirty > next.len() / 2 {
            return write(0, bytemuck::cast_slice(next));
        }
        if used > 0 && spans[used - 1].1 == index {
            spans[used - 1].1 += 1;
        } else if used < MAX_WRITES {
            spans[used] = (index, index + 1);
            used += 1;
        } else {
            return write(0, bytemuck::cast_slice(next));
        }
    }
    for &(start, end) in &spans[..used] {
        let offset = (start * size_of::<GpuInstance>()) as u64;
        write(offset, bytemuck::cast_slice(&next[start..end]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use std::mem::size_of_val;

    fn writes(before: &[GpuInstance], after: &[GpuInstance]) -> Vec<(usize, usize)> {
        let mut output = bytemuck::cast_slice::<_, u8>(before).to_vec();
        let mut ranges = Vec::new();
        output.resize(size_of_val(after), 0);
        write_changes(before, after, |offset, bytes| {
            let start = offset as usize;
            output[start..start + bytes.len()].copy_from_slice(bytes);
            ranges.push((start / 208, bytes.len() / 208));
        });
        assert_eq!(output, bytemuck::cast_slice::<_, u8>(after));
        ranges
    }

    #[test]
    fn exact_records_coalesce_and_keep_history_changes() {
        let records = [GpuInstance::zeroed(); 8];
        assert_eq!(writes(&[], &records), [(0, 8)]);
        assert!(writes(&records, &records).is_empty());
        assert!(writes(&records, &[]).is_empty());
        let mut next = records;
        next[1].previous_world_from_local[0][0] = 1.0;
        next[2].world_from_local[1][0] = -0.0;
        next[6].params[3] = 1;
        assert_eq!(writes(&records, &next), [(1, 2), (6, 1)]);
    }

    #[test]
    fn churn_reorder_and_fragmentation_fall_back_before_writing() {
        let mut records = [GpuInstance::zeroed(); 256];
        records[2].params[0] = 1;
        let mut changed = records;
        changed.swap(1, 2);
        assert_eq!(writes(&records, &changed), [(0, 256)]);
        changed = records;
        for record in changed.iter_mut().step_by(2) {
            record.params[1] = 11;
        }
        assert_eq!(writes(&records, &changed), [(0, 256)]);
        for record in &mut changed {
            record.params[1] = 11;
        }
        assert_eq!(writes(&records, &changed), [(0, 256)]);
        assert_eq!(writes(&records, &records[..4]), [(0, 4)]);
    }
}
