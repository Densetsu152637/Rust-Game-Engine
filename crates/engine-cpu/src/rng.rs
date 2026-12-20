//! Seeded shuffling for `count(n)`: SplitMix64 driving a Fisher-Yates shuffle.
//! Deterministic for a seed, so a logged seed reproduces the core choice.

fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Shuffle `items` in place from `seed`.
pub(crate) fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    for index in (1..items.len()).rev() {
        let pick = (next(&mut state) % (index as u64 + 1)) as usize;
        items.swap(index, pick);
    }
}

/// A seed from the wall clock, for a fresh random choice each start-up.
pub(crate) fn clock_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut state = (nanos as u64) ^ ((nanos >> 64) as u64) ^ u64::from(std::process::id());
    next(&mut state)
}
