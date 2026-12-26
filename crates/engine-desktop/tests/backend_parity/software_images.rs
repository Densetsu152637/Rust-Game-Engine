//! Cross-driver comparison only. Repeated captures on each driver stay byte-exact.

use std::path::Path;

const LOW: [u8; 4] = [187, 187, 0, 255];
const HIGH: [u8; 4] = [188, 188, 0, 255];

fn permitted_blend(scene: usize, a: [u8; 4], b: [u8; 4]) -> bool {
    matches!(scene, 4 | 5) && matches!((a, b), (LOW, HIGH) | (HIGH, LOW))
}

#[test]
fn reject_other_differences() {
    for scene in 0..4 {
        assert!(!permitted_blend(scene, LOW, HIGH));
    }
    for scene in [4, 5] {
        assert!(permitted_blend(scene, LOW, HIGH));
        assert!(permitted_blend(scene, HIGH, LOW));
        for other in [
            [186, 186, 0, 255],
            [188, 187, 0, 255],
            [188, 188, 1, 255],
            [188, 188, 0, 254],
        ] {
            assert!(!permitted_blend(scene, LOW, other));
            assert!(!permitted_blend(scene, other, HIGH));
        }
    }
}

fn read_scene(root: &Path, driver: &str, scene: usize) -> image::RgbaImage {
    let path = root.join(driver).join(format!("1/scene-{scene}.png"));
    let image::DynamicImage::ImageRgba8(image) = image::open(path).unwrap() else {
        panic!("expected RGBA8 capture for {driver} scene {scene}");
    };
    assert_eq!(image.dimensions(), (64, 64));
    image
}

#[test]
#[ignore = "requires both software Vulkan captures"]
fn compare_drivers() {
    let Some(directory) = std::env::var_os("ENGINE_PARITY_IMAGES") else {
        eprintln!("Skipping cross-driver comparison without captures");
        return;
    };
    let root = Path::new(&directory);
    for scene in 0..6 {
        let mesa = read_scene(root, "lavapipe", scene);
        let vrooom = read_scene(root, "vrooom", scene);
        let mut differences = std::collections::BTreeMap::new();
        for (x, y, pixel) in mesa.enumerate_pixels() {
            let a = pixel.0;
            let b = vrooom.get_pixel(x, y).0;
            if a != b {
                assert!(
                    permitted_blend(scene, a, b),
                    "scene {scene} at ({x},{y}): Lavapipe {a:?}, VROOOM {b:?}"
                );
                *differences.entry((a, b)).or_insert(0) += 1;
            }
        }
        println!("scene {scene} RGBA differences (Lavapipe, VROOOM) and counts: {differences:?}");
    }
    println!("All six captures compared");
}
