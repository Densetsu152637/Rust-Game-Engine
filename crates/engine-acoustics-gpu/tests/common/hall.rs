//! Deterministic moving hall used by the replay and hardware parity tests.

use crate::common::{IDENTITY, box_mesh, job, material, settings, translation};
use engine_acoustics::{
    AcousticWorld, AcousticWorldBuilder, BANDS, EnergyJob, InstanceId, Mobility, TraceSettings,
    WorldLimits,
};

pub const SEED: u64 = 3917;

pub fn hall(full: bool) -> (AcousticWorld, InstanceId) {
    let mut b = AcousticWorldBuilder::new(WorldLimits::default());
    let hard = b.add_material(material([0.08; BANDS], 0.3)).unwrap();
    let soft = b.add_material(material([0.75; BANDS], 0.5)).unwrap();
    let cells = if full { 91 } else { 4 };
    let room = b
        .add_mesh(box_mesh([48.0, 9.0, 32.0], cells, hard))
        .unwrap();
    b.add_instance(room, IDENTITY, Mobility::Static, 0xff)
        .unwrap();
    let pillar = b.add_mesh(box_mesh([0.8, 8.9, 0.8], 2, hard)).unwrap();
    for x in 1..12 {
        for z in [4.0, 8.0, 23.0, 27.0] {
            let at = translation(x as f32 * 4.0, 0.05, z);
            b.add_instance(pillar, at, Mobility::Static, 0xff).unwrap();
        }
    }
    for (z, surface) in [(0.1, soft), (18.0, hard)] {
        let panel = b.add_mesh(box_mesh([0.2, 8.8, 13.9], 1, surface)).unwrap();
        let at = translation(24.0, 0.1, z);
        b.add_instance(panel, at, Mobility::Static, 0xff).unwrap();
    }
    let door = b.add_mesh(box_mesh([0.15, 8.8, 4.0], 1, hard)).unwrap();
    let at = translation(23.8, 0.1, 14.0);
    let id = b.add_instance(door, at, Mobility::Dynamic, 0xff).unwrap();
    (b.build().unwrap(), id)
}

pub fn frame(
    world: &mut AcousticWorld,
    door: InstanceId,
    index: usize,
    full: bool,
) -> (TraceSettings, Vec<EnergyJob>) {
    let phase = index % 4;
    let x = phase as f32;
    world
        .set_instance_transform(door, translation(23.8, 0.1, 14.0 + 1.4 * x))
        .unwrap();
    let rays = [4096, 127, 1024, 255][phase] * if full { 16 } else { 1 };
    let count = [8, 1, 4, 2][phase];
    let bounces = [16, 1, 8, 4][phase];
    let jobs = (0..count)
        .map(|i| {
            let source = [7.0 + x, 1.7, 12.5 + i as f32];
            let listener = [32.0 - x, 1.6, 16.1];
            job(source, listener, rays, bounces, SEED + i)
        })
        .collect();
    (settings([1.5, 0.2, 0.7, 0.5][phase]), jobs)
}
