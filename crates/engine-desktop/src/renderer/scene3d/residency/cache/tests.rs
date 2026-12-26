use super::*;
use std::cell::RefCell;

const BASE: usize = 256 * 256 * 4;
const MIP: usize = BASE / 4;

#[derive(Default)]
struct Memory(Arc<AtomicBool>);

impl Backend for Memory {
    type Image = (usize, RefCell<Vec<u8>>);

    fn allocate(&self, [width, height]: [u32; 2]) -> Result<Self::Image> {
        let stride = width as usize * 4;
        Ok((stride, RefCell::new(vec![0; stride * height as usize])))
    }

    fn write(&self, image: &Self::Image, row: u32, data: &[u8]) -> Result<()> {
        let start = row as usize * image.0;
        image.1.borrow_mut()[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn fence(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }

    fn release(&self, _image: Self::Image) {}

    fn drain(&self) -> Result<()> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

fn source(seed: u8) -> Arc<Texture> {
    Arc::new(Texture {
        width: 256,
        height: 256,
        pixels: (0..BASE).map(|i| (i as u8) ^ seed).collect(),
    })
}

#[test]
fn cancellation_does_not_publish_or_recycle_in_flight_rows() {
    let gpu = Memory::default();
    let mut cache = Cache::new(BASE + MIP, MIP).unwrap();
    let texture = source(37);
    let key = address(&texture);
    let mut step = |fraction| {
        let mut requests = [Request {
            source: &texture,
            fraction,
        }];
        cache.update(&gpu, &mut requests).unwrap();
        assert!(cache.stats.committed_bytes <= BASE + MIP);
        assert!(cache.stats.uploaded_bytes <= MIP);
        let data = cache.selected(key).1.borrow().clone();
        (cache.stats, data)
    };
    let (_, coarse) = step(1.0);
    assert_eq!(coarse.len(), MIP);
    assert_eq!(step(1.0).1, coarse);
    let (cancelled, image) = step(0.0);
    assert_eq!(cancelled.retiring_bytes, BASE);
    assert_eq!(image, coarse);
    assert_eq!(step(1.0).0.uploaded_bytes, 0);
    gpu.0.store(true, Ordering::Release);
    for _ in 0..3 {
        assert_eq!(step(1.0).1, coarse);
    }
    assert_eq!(step(1.0).1, texture.pixels);
    assert_eq!(step(0.0).1, coarse);
    assert_eq!(step(0.0).0.committed_bytes, MIP);
    for _ in 0..3 {
        assert_eq!(step(1.0).1, coarse);
    }
    assert_eq!(step(1.0).1, texture.pixels);
}

#[test]
fn oversize_detail_stays_coarse_and_invalid_sources_never_allocate() {
    let gpu = Memory::default();
    let mut cache = Cache::new(MIP, MIP).unwrap();
    let mut texture = source(2);
    fn request(source: &Arc<Texture>) -> Request<'_> {
        Request {
            source,
            fraction: 1.0,
        }
    }
    cache.update(&gpu, &mut [request(&texture)]).unwrap();
    assert_eq!(cache.stats.coarse, 1);
    assert_eq!(cache.stats.committed_bytes, MIP);
    Arc::make_mut(&mut texture).pixels.clear();
    assert!(cache.update(&gpu, &mut [request(&texture)]).is_err());
    let malformed = Arc::make_mut(&mut texture);
    malformed.width = u32::MAX;
    malformed.height = u32::MAX;
    malformed.pixels.push(1);
    assert!(cache.update(&gpu, &mut [request(&texture)]).is_err());
    assert_eq!(cache.entries.len(), 1);
}

#[test]
fn projected_size_wins_and_shared_sources_are_charged_once() {
    let gpu = Memory::default();
    let mut cache = Cache::new(BASE + 2 * MIP, BASE + 2 * MIP).unwrap();
    let a = source(1);
    let b = source(3);
    let inputs = [(&a, 0.6), (&b, 0.1), (&b, 0.9)];
    let mut requests = inputs.map(|(source, fraction)| Request { source, fraction });
    cache.update(&gpu, &mut requests).unwrap();
    assert_eq!(cache.stats.allocations, 3);
    assert_eq!(cache.stats.sharp, 1);
    assert_eq!(cache.selected(address(&a)).1.borrow().len(), MIP);
    assert_eq!(*cache.selected(address(&b)).1.borrow(), b.pixels);
}

#[test]
fn only_the_visible_panel_wins_detail_when_the_camera_turns() {
    use super::super::detail_priority;
    use engine_render_pipeline::{ViewData, ViewId, frustum_planes};
    use glam::{Mat4, Quat, Vec3};

    let gpu = Memory::default();
    let mut cache = Cache::new(BASE + 2 * MIP, BASE + 2 * MIP).unwrap();
    let behind = source(1);
    let front = source(2);
    let projection = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 10.0);
    let bounds = (Vec3::new(-1., -1., 0.), Vec3::new(1., 1., 0.));
    let mut step = |world| {
        let view = ViewData::new(ViewId::MAIN, world, projection, [8, 8], [8, 8]).unwrap();
        let planes = frustum_planes(view.clip_from_world());
        let panels = [(&behind, 0.25), (&front, -2.)];
        let mut requests = panels.map(|(source, z)| {
            let model = Mat4::from_translation(Vec3::Z * z);
            Request {
                source,
                fraction: detail_priority(&view, &planes, model, bounds),
            }
        });
        cache.update(&gpu, &mut requests).unwrap();
        [cache.mip(address(&behind)), cache.mip(address(&front))]
    };
    assert_eq!(step(Mat4::IDENTITY), [Some(1), Some(0)]);
    let turned = Mat4::from_quat(Quat::from_rotation_y(std::f32::consts::PI));
    assert_eq!(step(turned), [Some(1), Some(1)]);
    gpu.0.store(true, Ordering::Release);
    assert_eq!(step(turned), [Some(0), Some(1)]);
}

#[test]
fn invalid_and_insufficient_budgets_fail_before_upload() {
    let gpu = Memory::default();
    let texture = source(7);
    assert!(Cache::<()>::new(1, 0).is_err());
    for (budget, upload) in [(MIP - 1, MIP), (MIP, MIP - 1)] {
        let mut cache = Cache::new(budget, upload).unwrap();
        let mut requests = [Request {
            source: &texture,
            fraction: 0.0,
        }];
        assert!(cache.update(&gpu, &mut requests).is_err());
        assert!(cache.entries.is_empty());
    }
}
