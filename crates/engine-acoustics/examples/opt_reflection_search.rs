//! CPU hall replay. Pass --full to sweep ray counts, orders and source counts.

use engine_acoustics::direct::ListenerFrame;
use engine_acoustics::image_source::{
    ImagePath, ImageSourceSettings, ReflectionCache, image_sources,
};
use engine_acoustics::reference::box_mesh;
use engine_acoustics::{
    AcousticMaterial, AcousticWorld, AcousticWorldBuilder, BANDS, IDENTITY_AFFINE, ListenerPose,
    Mobility, WorldLimits,
};
use engine_replay::{Conditions, Sample, Variant, compare};
use serde_json::{Value, json};
use std::error::Error;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 73;
const UPDATE_NS: u64 = 1_000_000_000 / 60;

struct Hall {
    closed: AcousticWorld,
    open: AcousticWorld,
    listeners: Vec<ListenerFrame>,
}

fn hall(frames: usize, bays: usize) -> engine_acoustics::Result<Hall> {
    let mut builder = AcousticWorldBuilder::new(WorldLimits::default());
    let material = |absorption| AcousticMaterial {
        absorption: [absorption; BANDS],
        scattering: 0.05,
        transmission: [0.0; BANDS],
    };
    let hard = builder.add_material(material(0.05))?;
    let soft = builder.add_material(material(0.85))?;
    let mut add = |min, max, surface, mobility| {
        let mesh = builder.add_mesh(box_mesh(min, max, surface))?;
        builder.add_instance(mesh, IDENTITY_AFFINE, mobility, 1)
    };
    let fixed = Mobility::Static;
    add([0.0; 3], [32.0, 12.0, 80.0], hard, fixed)?;
    for i in 0..bays {
        let z = 3.0 + 72.0 * i as f32 / bays as f32;
        for x in [7.0, 24.0] {
            add([x, 0.0, z], [x + 1.0, 12.0, z + 1.0], hard, fixed)?;
        }
        let panel = [hard, soft][(i ^ SEED as usize) & 1];
        add([0.1, 1.0, z], [0.4, 9.0, z + 3.0], panel, fixed)?;
        add([31.6, 1.0, z], [31.9, 9.0, z + 3.0], panel, fixed)?;
    }
    add([0.0, 0.0, 40.0], [13.0, 12.0, 40.2], hard, fixed)?;
    add([19.0, 0.0, 40.0], [32.0, 12.0, 40.2], hard, fixed)?;
    let start = [13.0, 0.0, 40.0];
    let door = add(start, [19.0, 12.0, 40.2], hard, Mobility::Dynamic)?;
    let closed = builder.build()?;
    let mut open = closed.clone();
    let mut slide = IDENTITY_AFFINE;
    slide[3] = 6.2;
    open.set_instance_transform(door, slide)?;
    let listeners = (0..frames)
        .map(|i| {
            let t = i as f32 / frames as f32;
            ListenerFrame::new(&ListenerPose {
                position: [12.0 + 8.0 * t, 1.7, 12.0 + 48.0 * t],
                forward: [0.0, 0.0, 1.0],
                up: [0.0, 1.0, 0.0],
            })
        })
        .collect::<engine_acoustics::Result<_>>()?;
    Ok(Hall {
        closed,
        open,
        listeners,
    })
}

fn digest(paths: &[ImagePath], state: &mut DefaultHasher) {
    paths.len().hash(state);
    for image in paths {
        image.planes.hash(state);
        let path = image.path;
        path.order.hash(state);
        path.delay_s.to_bits().hash(state);
        path.length_m.to_bits().hash(state);
        path.gains.map(f32::to_bits).hash(state);
        path.direction.map(f32::to_bits).hash(state);
    }
}

struct Sweep<'a> {
    hall: &'a Hall,
    settings: ImageSourceSettings,
    sources: usize,
}

impl Sweep<'_> {
    fn paths(
        &self,
        frame: usize,
        index: usize,
        cache: Option<&mut ReflectionCache>,
    ) -> Vec<ImagePath> {
        let hall = self.hall;
        let world = if frame < hall.listeners.len() / 2 {
            &hall.closed
        } else {
            &hall.open
        };
        let listener = &hall.listeners[frame];
        let shift = if index == 0 { frame / 4 } else { 0 };
        let position = [10.0 + 1.5 * index as f32, 2.0, 5.0 + shift as f32];
        match cache {
            Some(slot) => slot.search(world, position, listener, &self.settings),
            None => image_sources(world, position, listener, &self.settings),
        }
    }

    fn caches(&self) -> Vec<ReflectionCache> {
        std::iter::repeat_with(ReflectionCache::default)
            .take(self.sources)
            .collect()
    }

    fn validate(&self) -> (u64, usize) {
        let mut caches = self.caches();
        let mut peak = 0;
        for frame in 0..self.hall.listeners.len() {
            for (index, cache) in caches.iter_mut().enumerate() {
                let expected = self.paths(frame, index, None);
                assert_eq!(self.paths(frame, index, Some(cache)), expected);
            }
            let bytes = caches.iter().map(ReflectionCache::retained_bytes).sum();
            peak = peak.max(bytes);
        }
        (caches.iter().map(ReflectionCache::hits).sum(), peak)
    }

    fn replay(&self) -> Result<Value, String> {
        let (hits, peak) = self.validate();
        let frames = self.hall.listeners.len();
        let mut conditions = Conditions::new(
            &format!("hall, {} sources, {:?}", self.sources, self.settings),
            SEED,
            [0; 2],
            "walk down aisle, open door halfway",
        );
        conditions.device = std::env::var("REPLAY_CPU").ok();
        let report = compare(conditions, frames, |variant| {
            let mut caches = match variant {
                Variant::Baseline => Vec::new(),
                Variant::Candidate => self.caches(),
            };
            let mut paths = Vec::with_capacity(self.sources);
            move |frame| {
                paths.clear();
                let start = Instant::now();
                for index in 0..self.sources {
                    paths.push(self.paths(frame, index, caches.get_mut(index)));
                }
                let elapsed = start.elapsed();
                let mut state = DefaultHasher::new();
                for source in &paths {
                    digest(source, &mut state);
                }
                Sample {
                    state: state.finish(),
                    audio_ns: u64::try_from(elapsed.as_nanos()).ok(),
                    work: Some(paths.iter().map(|p| p.len() as u64).sum()),
                    ..Sample::default()
                }
            }
        })?;
        let searches: Vec<_> = report.runs.iter().map(search_summary).collect();
        Ok(json!({
            "candidate_hits_per_run": hits,
            "lookups_per_run": frames * self.sources,
            "peak_candidate_cache_bytes": peak,
            "searches": searches,
            "report": report,
        }))
    }
}

fn search_summary(run: &engine_replay::Run) -> Value {
    let mut times: Vec<_> = run
        .frames
        .iter()
        .filter_map(|f| f.sample.audio_ns)
        .collect();
    times.sort_unstable();
    json!({
        "variant": run.variant,
        "p95_ns": times[(95 * times.len()).div_ceil(100) - 1],
        "budget_ns": UPDATE_NS,
        "over_budget": times.iter().filter(|&&ns| ns > UPDATE_NS).count(),
    })
}

fn sweep(hall: &Hall, sources: usize, order: u8, er_rays: u16) -> Sweep<'_> {
    Sweep {
        hall,
        sources,
        settings: ImageSourceSettings {
            order,
            er_rays,
            max_paths: 8,
            speed_of_sound: 343.0,
            air_np_per_m: [0.001; BANDS],
        },
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut results = Vec::new();
    if std::env::args().any(|arg| arg == "--full") {
        let hall = hall(120, 20)?;
        for sources in [1, 8] {
            for order in 1..=3 {
                for rays in [256, 2048] {
                    results.push(sweep(&hall, sources, order, rays).replay()?);
                }
            }
        }
    } else {
        results.push(sweep(&hall(8, 3)?, 2, 2, 64).replay()?);
    }
    println!("{}", serde_json::to_string(&results)?);
    Ok(())
}

#[test]
fn hall_matches_exhaustive_search_across_door_motion() {
    let hall = hall(8, 3).unwrap();
    let (hits, bytes) = sweep(&hall, 2, 3, 128).validate();
    assert_eq!(hits, 12);
    assert!(bytes > 2 * size_of::<ReflectionCache>());
}
