//! Pins the typed error contract (`docs/physics.md`): each rejected call maps to its
//! documented [`Error`] variant and `Display` prints the static message unchanged.
//! `Error::Diverged` is not reachable from validated input, so it is covered only by its
//! `Display` text.
mod common;

use common::{DT, proxy};
use engine_xpbd::{ClothDesc, Error, MAX_PROXIES, ProxyShape, XpbdSettings, XpbdWorld};
use glam::{Quat, Vec3};

fn cloth() -> ClothDesc {
    ClothDesc::grid(Vec3::ZERO, Vec3::X, Vec3::Z, 2, 2).unwrap()
}

#[test]
fn rejected_calls_report_their_documented_variant() {
    assert_eq!(
        XpbdWorld::new(XpbdSettings::default(), 0).map(|_| ()),
        Err(Error::Invalid("world particle capacity out of range"))
    );
    let mut world = XpbdWorld::new(XpbdSettings::default(), 9).unwrap();
    world.insert_cloth(1, cloth()).unwrap();
    assert!(matches!(
        world.insert_cloth(1, cloth()),
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        world.insert_cloth(2, cloth()),
        Err(Error::CapacityExceeded(_))
    ));
    assert!(matches!(world.step(0.0, &[]), Err(Error::Invalid(_))));

    let ball = |id| {
        proxy(
            id,
            Vec3::new(5.0, 0.0, 0.0),
            Quat::IDENTITY,
            ProxyShape::Sphere { radius: 0.5 },
            0.5,
        )
    };
    assert!(matches!(
        world.step(DT, &[ball(7), ball(7)]),
        Err(Error::AlreadyExists(_))
    ));
    let too_many: Vec<_> = (0..=MAX_PROXIES as u64).map(ball).collect();
    assert!(matches!(
        world.step(DT, &too_many),
        Err(Error::CapacityExceeded(_))
    ));
    world.step(DT, &[ball(7)]).unwrap();
}

#[test]
fn display_prints_the_static_message_unchanged() {
    assert_eq!(
        Error::Invalid("invalid xpbd settings").to_string(),
        "invalid xpbd settings"
    );
    assert_eq!(
        Error::Diverged("xpbd simulation produced non-finite state").to_string(),
        "xpbd simulation produced non-finite state"
    );
}
