//! Pins the typed error contract (`docs/physics.md`): each rejected call maps to its
//! documented [`Error`] variant and `Display` prints the static message unchanged.
use engine_physics::dim3::QueryFilter;
use engine_physics::{BodyKind, Error, Material, World3D, dim3};

fn insert_ball(world: &mut World3D, id: u64, kind: BodyKind) -> engine_physics::Result<()> {
    world.insert(
        id,
        dim3::BodyDesc {
            kind,
            ..Default::default()
        },
        dim3::Shape::Ball { radius: 0.5 },
        Material::default(),
    )
}

#[test]
fn rejected_calls_report_their_documented_variant() {
    let mut world = World3D::new([0., -9.81, 0.], 2).unwrap();
    insert_ball(&mut world, 1, BodyKind::Fixed).unwrap();
    insert_ball(&mut world, 2, BodyKind::Dynamic).unwrap();

    let invalid = world.insert(
        3,
        dim3::BodyDesc {
            position: [f32::NAN, 0., 0.],
            ..Default::default()
        },
        dim3::Shape::Ball { radius: 0.5 },
        Material::default(),
    );
    assert_eq!(invalid, Err(Error::Invalid("invalid body")));
    assert!(matches!(
        world.apply_impulse(99, [1., 0., 0.]),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        insert_ball(&mut world, 1, BodyKind::Dynamic),
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        insert_ball(&mut world, 3, BodyKind::Dynamic),
        Err(Error::CapacityExceeded(_))
    ));
    assert!(matches!(
        world.apply_impulse(1, [1., 0., 0.]),
        Err(Error::WrongBodyKind(_))
    ));
    assert!(matches!(world.step(0.), Err(Error::Invalid(_))));
}

fn flat_field() -> dim3::Shape {
    dim3::Shape::HeightField {
        rows: 2,
        columns: 2,
        heights: vec![0.; 4],
        scale: [4., 1., 4.],
        holes: Vec::new(),
    }
}

/// Parry has no heightfield-heightfield intersection test, so the overlap query surfaces
/// it as `Unsupported` instead of reporting a false miss.
#[test]
fn unsupported_shape_pair_reports_unsupported() {
    let mut world = World3D::new([0., -9.81, 0.], 4).unwrap();
    world
        .insert(
            1,
            dim3::BodyDesc {
                kind: BodyKind::Fixed,
                ..Default::default()
            },
            flat_field(),
            Material::default(),
        )
        .unwrap();
    let overlap = world.overlap_shape(
        &flat_field(),
        [0., 0., 0.],
        [0., 0., 0., 1.],
        &QueryFilter::default(),
        4,
    );
    assert_eq!(
        overlap.map(|hits| hits.hits.len()),
        Err(Error::Unsupported(
            "overlap is unsupported for this shape pair"
        ))
    );
}

#[test]
fn display_prints_the_static_message_unchanged() {
    assert_eq!(Error::Invalid("invalid body").to_string(), "invalid body");
    assert_eq!(Error::NotFound("unknown body").to_string(), "unknown body");
    assert_eq!(
        Error::WrongBodyKind("impulse requires dynamic body").to_string(),
        "impulse requires dynamic body"
    );
    assert_eq!(
        Error::Unsupported("overlap is unsupported for this shape pair").to_string(),
        "overlap is unsupported for this shape pair"
    );
}
