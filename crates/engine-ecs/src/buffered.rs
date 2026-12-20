use bevy_ecs::prelude::*;

/// Published simulation value. Writers of `Next<T>` do not invalidate readers of this value.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct Current<T: Send + Sync + 'static>(pub T);

/// Pending simulation value. Publish after all dependent readers/writers using schedule edges.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct Next<T: Send + Sync + 'static>(pub T);

/// Copies pending values to current values only when different.
///
/// This is an ordinary native system: the caller chooses its dependency edges.
/// It does not run implicitly after every system, nor impose a second scheduler.
pub fn publish_buffered<T: Clone + PartialEq + Send + Sync + 'static>(
    mut values: Query<(&mut Current<T>, &Next<T>)>,
) {
    for (mut current, next) in &mut values {
        if current.0 != next.0 {
            current.0 = next.0.clone();
        }
    }
}

/// Bundle that spawns a buffered value with `Current` and `Next` already equal,
/// so a freshly spawned entity never exposes an unpublished default.
#[derive(Bundle, Clone, Debug, PartialEq)]
pub struct Buffered<T: Clone + Send + Sync + 'static> {
    /// Published value readers see.
    pub current: Current<T>,
    /// Pending value writers update; [`publish_buffered`] copies it into `current`.
    pub next: Next<T>,
}

impl<T: Clone + Send + Sync + 'static> Buffered<T> {
    /// Creates the bundle with `current` and `next` both set to `value`.
    ///
    /// ```
    /// use engine_ecs::{Buffered, Current, Next};
    ///
    /// let bundle = Buffered::new(3_u8);
    /// assert_eq!(bundle.current, Current(3));
    /// assert_eq!(bundle.next, Next(3));
    /// ```
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            current: Current(value.clone()),
            next: Next(value),
        }
    }
}

impl<T: Clone + Send + Sync + 'static> From<T> for Buffered<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}
