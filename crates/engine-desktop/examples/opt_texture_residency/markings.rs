//! Procedural boss markings shared by all texture sizes.

/// Generate a region-specific RGBA8 scale with a fine diagonal ridge.
pub fn texel(region: u8, x: u32, y: u32) -> [u8; 4] {
    let offset = u32::from(region) * 17;
    let u = x.wrapping_add(offset).wrapping_add((y / 32 % 2) * 32);
    let arc = (u % 64).abs_diff(32).pow(2) / 64;
    let ridge = (y.wrapping_add(arc) % 32) < 4;
    let glint = u.wrapping_add(y) % 8 < 2;
    let red = if ridge || glint { 245 } else { 40 };
    [red, 32 + region % 8 * 27, (u % 128 + 80) as u8, 255]
}
