//! Translate/rotate/scale manipulators: handle geometry, hit testing, drag math
//! and the application of a gesture to entity transforms. Everything except
//! [`draw`] is pure so numeric behaviour is unit tested without a window.
use super::viewport::{Ray, ViewMath};
use eframe::egui::{self, Color32, Pos2, Stroke};
use engine_editor_settings::{GizmoMode, GizmoSpace, Snapping};
use engine_project::Transform;
use glam::{Mat4, Quat, Vec3};

/// Gizmo size on screen, in egui points.
pub const GIZMO_PIXELS: f32 = 90.0;
const HIT_PIXELS: f32 = 7.0;
const RING_SEGMENTS: usize = 64;
const MIN_SCALE_FACTOR: f32 = 0.001;
const MAX_SCALE_FACTOR: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// Camera-plane translation (centre disc).
    Free,
    /// Translate or scale along basis axis `n`.
    Axis(usize),
    /// Translate in the plane whose normal is basis axis `n`.
    Plane(usize),
    /// Rotate about basis axis `n`.
    Ring(usize),
    /// Uniform scale (centre disc).
    Uniform,
}

/// Pivot and orthonormal axes of the manipulator, in world space.
#[derive(Clone, Copy, Debug)]
pub struct Basis {
    pub pivot: Vec3,
    pub axes: [Vec3; 3],
}
impl Basis {
    pub fn world(pivot: Vec3) -> Self {
        Self {
            pivot,
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
        }
    }
    pub fn new(space: GizmoSpace, pivot: Vec3, active_world: Option<&Mat4>) -> Self {
        match (space, active_world) {
            (GizmoSpace::Local, Some(world)) => {
                let rotation = rotation_of(world);
                Self {
                    pivot,
                    axes: [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z],
                }
            }
            _ => Self::world(pivot),
        }
    }
}

/// Rotation part of a world matrix; identity when the matrix is degenerate.
pub fn rotation_of(matrix: &Mat4) -> Quat {
    if !matrix.is_finite() || matrix.determinant().abs() < 1e-12 {
        return Quat::IDENTITY;
    }
    let (_, rotation, _) = matrix.to_scale_rotation_translation();
    if rotation.is_finite() {
        rotation.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// The transform state of one manipulated entity at gesture start.
#[derive(Clone, Debug)]
pub struct EntityStart {
    pub id: String,
    pub local: Transform,
    pub world: Mat4,
    /// World matrix of the parent (identity for roots).
    pub parent_world: Mat4,
}

/// A world-space change produced by a gesture.
#[derive(Clone, Debug, PartialEq)]
pub enum Delta {
    Translate(Vec3),
    Rotate {
        axis: Vec3,
        radians: f32,
    },
    /// `axis: None` scales uniformly.
    Scale {
        axis: Option<Vec3>,
        factor: f32,
    },
}

fn snap(value: f32, step: f32) -> f32 {
    if step > 0.0 {
        (value / step).round() * step
    } else {
        value
    }
}

/// Parameter of the point on the line `origin + t * axis` nearest to `ray`.
pub fn axis_parameter(origin: Vec3, axis: Vec3, ray: &Ray) -> Option<f32> {
    let w = origin - ray.origin;
    let b = axis.dot(ray.dir);
    let denominator = 1.0 - b * b;
    if denominator.abs() < 1e-4 {
        return None;
    }
    Some((b * ray.dir.dot(w) - axis.dot(w)) / denominator).filter(|t| t.is_finite())
}

/// Intersection of `ray` with the plane through `point` with `normal`.
pub fn plane_hit(point: Vec3, normal: Vec3, ray: &Ray) -> Option<Vec3> {
    let denominator = normal.dot(ray.dir);
    if denominator.abs() < 1e-4 {
        return None;
    }
    let t = normal.dot(point - ray.origin) / denominator;
    (t.is_finite() && t > 0.0).then(|| ray.origin + ray.dir * t)
}

fn wrap_angle(angle: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let mut a = (angle + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    if a <= -std::f32::consts::PI {
        a += tau;
    }
    a
}

#[derive(Clone, Copy, Debug)]
enum Start {
    Screen(Pos2),
    Parameter(f32),
    Point(Vec3),
    Angle,
}

/// An active drag on one handle.
#[derive(Clone, Debug)]
pub struct Gesture {
    pub handle: Handle,
    pub mode: GizmoMode,
    pub basis: Basis,
    length: f32,
    start: Start,
    last_angle: f32,
    accumulated: f32,
}

fn plane_axes(index: usize) -> (usize, usize) {
    ((index + 1) % 3, (index + 2) % 3)
}

impl Gesture {
    /// Starts a drag. `None` when the ray cannot address the handle (edge-on).
    pub fn begin(
        handle: Handle,
        mode: GizmoMode,
        basis: Basis,
        ray: &Ray,
        press: Pos2,
        view: &ViewMath,
    ) -> Option<Self> {
        let length = GIZMO_PIXELS * view.world_per_pixel(basis.pivot);
        let (start, angle) = match handle {
            Handle::Free | Handle::Uniform => (Start::Screen(press), 0.0),
            Handle::Axis(i) => (
                Start::Parameter(axis_parameter(basis.pivot, basis.axes[i], ray)?),
                0.0,
            ),
            Handle::Plane(i) => (
                Start::Point(plane_hit(basis.pivot, basis.axes[i], ray)?),
                0.0,
            ),
            Handle::Ring(i) => {
                let hit = plane_hit(basis.pivot, basis.axes[i], ray)?;
                let angle = ring_angle(&basis, i, hit);
                (Start::Angle, angle)
            }
        };
        Some(Self {
            handle,
            mode,
            basis,
            length,
            start,
            last_angle: angle,
            accumulated: 0.0,
        })
    }

    /// The (snapped) world change for the pointer's current ray. Rotation
    /// accumulates across frames so winding past +-pi keeps counting.
    pub fn delta(
        &mut self,
        ray: &Ray,
        pointer: Pos2,
        view: &ViewMath,
        snapping: &Snapping,
    ) -> Option<Delta> {
        let basis = self.basis;
        match (self.handle, self.start) {
            (Handle::Free, Start::Screen(origin)) => {
                let motion = glam::Vec2::new(pointer.x - origin.x, pointer.y - origin.y);
                let world = view.screen_to_world(motion, basis.pivot);
                Some(Delta::Translate(self.snap_vector(world, snapping)))
            }
            (Handle::Axis(i), Start::Parameter(start)) => {
                let now = axis_parameter(basis.pivot, basis.axes[i], ray)?;
                if self.mode == GizmoMode::Scale {
                    let mut change = (now - start) / self.length;
                    if snapping.enabled {
                        change = snap(change, snapping.scale_step);
                    }
                    let factor = (1.0 + change).clamp(MIN_SCALE_FACTOR, MAX_SCALE_FACTOR);
                    Some(Delta::Scale {
                        axis: Some(basis.axes[i]),
                        factor,
                    })
                } else {
                    let mut distance = now - start;
                    if snapping.enabled {
                        distance = snap(distance, snapping.translate_step);
                    }
                    Some(Delta::Translate(basis.axes[i] * distance))
                }
            }
            (Handle::Plane(i), Start::Point(start)) => {
                let now = plane_hit(basis.pivot, basis.axes[i], ray)?;
                Some(Delta::Translate(self.snap_vector(now - start, snapping)))
            }
            (Handle::Ring(i), Start::Angle) => {
                let hit = plane_hit(basis.pivot, basis.axes[i], ray)?;
                let angle = ring_angle(&basis, i, hit);
                self.accumulated += wrap_angle(angle - self.last_angle);
                self.last_angle = angle;
                let mut radians = self.accumulated;
                if snapping.enabled {
                    radians = snap(radians, snapping.rotate_degrees.to_radians());
                }
                Some(Delta::Rotate {
                    axis: basis.axes[i],
                    radians,
                })
            }
            (Handle::Uniform, Start::Screen(origin)) => {
                let mut change = ((pointer.x - origin.x) - (pointer.y - origin.y)) / 200.0;
                if snapping.enabled {
                    change = snap(change, snapping.scale_step);
                }
                Some(Delta::Scale {
                    axis: None,
                    factor: (1.0 + change).clamp(MIN_SCALE_FACTOR, MAX_SCALE_FACTOR),
                })
            }
            _ => None,
        }
    }

    /// Snaps a world vector per basis axis when snapping is on.
    fn snap_vector(&self, vector: Vec3, snapping: &Snapping) -> Vec3 {
        if !snapping.enabled {
            return vector;
        }
        let axes = self.basis.axes;
        axes.iter()
            .map(|axis| *axis * snap(vector.dot(*axis), snapping.translate_step))
            .sum()
    }
}

fn ring_angle(basis: &Basis, index: usize, hit: Vec3) -> f32 {
    let (j, k) = plane_axes(index);
    let offset = hit - basis.pivot;
    offset.dot(basis.axes[k]).atan2(offset.dot(basis.axes[j]))
}

/// Applies a gesture result to every start state, returning the new local
/// transforms in the same order.
pub fn apply(
    delta: &Delta,
    pivot: Vec3,
    starts: &[EntityStart],
    three_dimensional: bool,
) -> Vec<Transform> {
    starts
        .iter()
        .map(|start| apply_one(delta, pivot, start, three_dimensional))
        .collect()
}

fn inverse_or_identity(matrix: &Mat4) -> Mat4 {
    if matrix.is_finite() && matrix.determinant().abs() > 1e-8 {
        matrix.inverse()
    } else {
        Mat4::IDENTITY
    }
}

fn apply_one(
    delta: &Delta,
    pivot: Vec3,
    start: &EntityStart,
    three_dimensional: bool,
) -> Transform {
    let mut transform = start.local.clone();
    let unchanged = match delta {
        Delta::Translate(vector) => *vector == Vec3::ZERO,
        Delta::Rotate { radians, .. } => *radians == 0.0,
        Delta::Scale { factor, .. } => *factor == 1.0,
    };
    if unchanged {
        return transform;
    }
    let parent_inverse = inverse_or_identity(&start.parent_world);
    let world_position = start.world.w_axis.truncate();
    // World displacement of the origin, converted to a local displacement so an
    // unmoved origin leaves the authored position bit-identical.
    let displacement = match delta {
        Delta::Translate(vector) => *vector,
        Delta::Rotate { axis, radians } => {
            Quat::from_axis_angle(axis.normalize_or(Vec3::Z), *radians) * (world_position - pivot)
                + pivot
                - world_position
        }
        Delta::Scale {
            axis: Some(axis),
            factor,
        } => {
            let axis = axis.normalize_or(Vec3::X);
            axis * ((factor - 1.0) * (world_position - pivot).dot(axis))
        }
        Delta::Scale { axis: None, factor } => (world_position - pivot) * (factor - 1.0),
    };
    if displacement != Vec3::ZERO {
        let local = parent_inverse.transform_vector3(displacement);
        for (value, change) in transform.position.iter_mut().zip(local.to_array()) {
            *value += change;
        }
    }
    match delta {
        Delta::Translate(_) => {}
        Delta::Rotate { axis, radians } => {
            let world_rotation = Quat::from_axis_angle(axis.normalize_or(Vec3::Z), *radians);
            let parent_rotation = rotation_of(&start.parent_world);
            let local_change = parent_rotation.inverse() * world_rotation * parent_rotation;
            let rotation =
                (local_change * Quat::from_array(transform.rotation).normalize()).normalize();
            transform.rotation = rotation.to_array();
        }
        Delta::Scale { axis, factor } => {
            let components: Vec<usize> = match axis {
                None if three_dimensional => vec![0, 1, 2],
                None => vec![0, 1],
                Some(axis) => {
                    let rotation = rotation_of(&start.world);
                    let local_axes = [rotation * Vec3::X, rotation * Vec3::Y, rotation * Vec3::Z];
                    let best = (0..3)
                        .max_by(|a, b| {
                            axis.dot(local_axes[*a])
                                .abs()
                                .total_cmp(&axis.dot(local_axes[*b]).abs())
                        })
                        .unwrap_or(0);
                    vec![best]
                }
            };
            for component in components {
                transform.scale[component] *= factor;
            }
        }
    }
    transform
}

// ----- geometry, hit testing and drawing -----

struct Part {
    handle: Handle,
    segments: Vec<[Pos2; 2]>,
    /// Filled convex quad (plane handles).
    quad: Option<[Pos2; 4]>,
    /// Filled disc (centre handles).
    disc: Option<(Pos2, f32)>,
    /// Tip marker position for scale handles.
    tip: Option<Pos2>,
    color: Color32,
}

fn axis_color(index: usize) -> Color32 {
    [
        Color32::from_rgb(235, 70, 70),
        Color32::from_rgb(90, 210, 90),
        Color32::from_rgb(80, 130, 245),
    ][index]
}

fn parts(mode: GizmoMode, basis: &Basis, view: &ViewMath) -> Vec<Part> {
    let length = GIZMO_PIXELS * view.world_per_pixel(basis.pivot);
    let pivot = basis.pivot;
    let axes_in_use: &[usize] = if view.three_dimensional {
        &[0, 1, 2]
    } else {
        &[0, 1]
    };
    let mut parts = Vec::new();
    let Some(center) = view.project(pivot) else {
        return parts;
    };
    let line = |a: Vec3, b: Vec3| view.project_segment(a, b).into_iter().collect::<Vec<_>>();
    match mode {
        GizmoMode::Translate | GizmoMode::Scale => {
            for &i in axes_in_use {
                let tip = pivot + basis.axes[i] * length;
                parts.push(Part {
                    handle: Handle::Axis(i),
                    segments: line(pivot, tip),
                    quad: None,
                    disc: None,
                    tip: view.project(tip),
                    color: axis_color(i),
                });
            }
            if mode == GizmoMode::Translate {
                let plane_normals: &[usize] = if view.three_dimensional {
                    &[0, 1, 2]
                } else {
                    &[2]
                };
                for &i in plane_normals {
                    let (j, k) = plane_axes(i);
                    let corner = |a: f32, b: f32| {
                        view.project(pivot + (basis.axes[j] * a + basis.axes[k] * b) * length)
                    };
                    if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                        corner(0.25, 0.25),
                        corner(0.55, 0.25),
                        corner(0.55, 0.55),
                        corner(0.25, 0.55),
                    ) {
                        parts.push(Part {
                            handle: Handle::Plane(i),
                            segments: vec![],
                            quad: Some([p0, p1, p2, p3]),
                            disc: None,
                            tip: None,
                            color: axis_color(i),
                        });
                    }
                }
            }
            parts.push(Part {
                handle: if mode == GizmoMode::Translate {
                    Handle::Free
                } else {
                    Handle::Uniform
                },
                segments: vec![],
                quad: None,
                disc: Some((center, 8.0)),
                tip: None,
                color: Color32::from_gray(225),
            });
        }
        GizmoMode::Rotate => {
            let rings: &[usize] = if view.three_dimensional {
                &[0, 1, 2]
            } else {
                &[2]
            };
            for &i in rings {
                let (j, k) = plane_axes(i);
                let radius = length * 0.85;
                let points: Vec<Vec3> = (0..=RING_SEGMENTS)
                    .map(|step| {
                        let angle = step as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
                        pivot + (basis.axes[j] * angle.cos() + basis.axes[k] * angle.sin()) * radius
                    })
                    .collect();
                let segments = points
                    .windows(2)
                    .filter_map(|pair| view.project_segment(pair[0], pair[1]))
                    .collect();
                parts.push(Part {
                    handle: Handle::Ring(i),
                    segments,
                    quad: None,
                    disc: None,
                    tip: None,
                    color: axis_color(i),
                });
            }
        }
    }
    parts
}

fn segment_distance(point: Pos2, [a, b]: [Pos2; 2]) -> f32 {
    let ab = b - a;
    let length_squared = ab.length_sq();
    if length_squared < 1e-6 {
        return point.distance(a);
    }
    let t = ((point - a).dot(ab) / length_squared).clamp(0.0, 1.0);
    point.distance(a + ab * t)
}

fn inside_quad(point: Pos2, quad: &[Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for index in 0..4 {
        let a = quad[index];
        let b = quad[(index + 1) % 4];
        let cross = (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign.signum() {
                return false;
            }
            sign = cross;
        }
    }
    true
}

/// The handle under `pointer`, if any. Centre discs win, then the nearest line.
pub fn hit_test(mode: GizmoMode, basis: &Basis, view: &ViewMath, pointer: Pos2) -> Option<Handle> {
    let mut best: Option<(f32, Handle)> = None;
    for part in parts(mode, basis, view) {
        if let Some((center, radius)) = part.disc
            && pointer.distance(center) <= radius + 2.0
        {
            return Some(part.handle);
        }
        let mut distance = f32::INFINITY;
        if let Some(quad) = &part.quad
            && inside_quad(pointer, quad)
        {
            distance = 0.0;
        }
        for segment in &part.segments {
            distance = distance.min(segment_distance(pointer, *segment));
        }
        if distance <= HIT_PIXELS && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, part.handle));
        }
    }
    best.map(|(_, handle)| handle)
}

/// Paints the manipulator over the viewport.
pub fn draw(
    painter: &egui::Painter,
    mode: GizmoMode,
    basis: &Basis,
    view: &ViewMath,
    hovered: Option<Handle>,
    active: Option<Handle>,
) {
    for part in parts(mode, basis, view) {
        let highlighted =
            active == Some(part.handle) || (active.is_none() && hovered == Some(part.handle));
        let color = if highlighted {
            Color32::YELLOW
        } else {
            part.color
        };
        let width = if highlighted { 4.0 } else { 2.5 };
        for [a, b] in &part.segments {
            painter.line_segment([*a, *b], Stroke::new(width, color));
        }
        if let Some(quad) = part.quad {
            painter.add(egui::Shape::convex_polygon(
                quad.to_vec(),
                color.gamma_multiply(if highlighted { 0.8 } else { 0.45 }),
                Stroke::new(1.0, color),
            ));
        }
        if let Some((center, radius)) = part.disc {
            painter.circle_filled(center, radius, color.gamma_multiply(0.8));
        }
        if let Some(tip) = part.tip {
            if mode == GizmoMode::Scale {
                painter.rect_filled(
                    egui::Rect::from_center_size(tip, egui::vec2(9.0, 9.0)),
                    0.0,
                    color,
                );
            } else {
                painter.circle_filled(tip, 4.5, color);
            }
        }
    }
}

#[cfg(test)]
mod tests;
