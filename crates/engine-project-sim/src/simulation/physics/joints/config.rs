//! Authored-data validation: the behaviour shared by the 2D and 3D joint components.
use super::{AxisKind, AxisSetting, JointKind, JointMotor, PhysicsJoint2D, PhysicsJoint3D, bad};
use crate::Result;
use crate::simulation::physics::Dimension;
use bevy_ecs::prelude::*;
use engine_physics::{BreakLimits, dim2, dim3};
use engine_project_core::simulation::physics::joints::component::MAX_AXES;

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= 1e8)
}
fn ordered(range: [f32; 2], angular: bool) -> bool {
    finite(&range)
        && range[0] <= range[1]
        && (!angular || range.iter().all(|v| v.abs() <= std::f32::consts::PI))
}

/// Behaviour shared by the 2D and 3D authored components.
pub(super) trait Config:
    Component<Mutability = bevy_ecs::component::Mutable> + Clone + PartialEq
{
    const DIMENSION: Dimension;
    fn kind(&self) -> JointKind;
    fn ends(&self) -> (&Option<String>, &Option<String>);
    fn axes(&self) -> &[AxisSetting];
    fn motors(&self) -> &[JointMotor];
    fn motors_mut(&mut self) -> &mut Vec<JointMotor>;
    fn break_limits(&self) -> BreakLimits;
    fn collide_connected(&self) -> bool;
    /// Clears the fields that are updated in place (motors, break thresholds).
    fn strip_tunables(&mut self);
    /// Axis names this dimension accepts.
    fn parse_axis(name: &str) -> Option<usize>;
    /// Degrees of freedom (as `parse_axis` indices) a motor may drive.
    fn drivable(&self) -> Vec<usize>;
    /// Dimension-specific numeric checks.
    fn check_values(&self) -> Result<()>;
    fn check(&self) -> Result<()> {
        self.check_values()?;
        let mut seen = Vec::<usize>::new();
        if self.axes().len() > MAX_AXES || self.motors().len() > MAX_AXES {
            return Err(bad("axes and motors are limited to six entries"));
        }
        if !self.axes().is_empty() && self.kind() != JointKind::Generic {
            return Err(bad("`axes` only applies to generic joints"));
        }
        for axis in self.axes() {
            let index = Self::parse_axis(&axis.axis).ok_or_else(|| bad("has an unknown axis"))?;
            if seen.contains(&index) {
                return Err(bad("lists an axis twice"));
            }
            seen.push(index);
            let angular = index >= Self::LINEAR;
            if axis.mode == AxisKind::Limited && !ordered([axis.min, axis.max], angular) {
                return Err(bad("has unordered or out-of-range axis limits"));
            }
        }
        let drivable = self.drivable();
        let mut driven = Vec::<usize>::new();
        for motor in self.motors() {
            let index =
                Self::parse_axis(&motor.axis).ok_or_else(|| bad("motor has an unknown axis"))?;
            if driven.contains(&index) {
                return Err(bad("has two motors on one axis"));
            }
            driven.push(index);
            if !drivable.contains(&index) {
                return Err(bad("motor axis is locked for this joint kind"));
            }
            motor
                .desc()
                .validate()
                .map_err(|e| bad(&format!("motor: {e}")))?;
        }
        if self.ends().1.as_deref().is_none_or(str::is_empty) {
            return Err(bad("requires body_b"));
        }
        self.break_limits()
            .validate()
            .map_err(|e| bad(&e.to_string()))?;
        Ok(())
    }
    const LINEAR: usize;
}
fn distance_ok(kind: JointKind, min: f32, max: f32, rest: f32, k: f32, d: f32) -> Result<()> {
    match kind {
        JointKind::Distance if !(finite(&[min, max]) && min >= 0. && min <= max && max > 0.) => {
            Err(bad("distance range must satisfy 0 <= min <= max, max > 0"))
        }
        JointKind::Rope if !(finite(&[max]) && max > 0.) => {
            Err(bad("rope max_distance must be positive"))
        }
        JointKind::Spring if !(finite(&[rest, k, d]) && rest >= 0. && k >= 0. && d >= 0.) => {
            Err(bad("spring needs finite non-negative length and gains"))
        }
        _ => Ok(()),
    }
}
impl Config for PhysicsJoint3D {
    const DIMENSION: Dimension = Dimension::Three;
    const LINEAR: usize = dim3::Dof::LINEAR;
    fn kind(&self) -> JointKind {
        self.kind
    }
    fn ends(&self) -> (&Option<String>, &Option<String>) {
        (&self.body_a, &self.body_b)
    }
    fn axes(&self) -> &[AxisSetting] {
        &self.axes
    }
    fn motors(&self) -> &[JointMotor] {
        &self.motors
    }
    fn motors_mut(&mut self) -> &mut Vec<JointMotor> {
        &mut self.motors
    }
    fn break_limits(&self) -> BreakLimits {
        BreakLimits {
            force: self.break_force,
            torque: self.break_torque,
        }
    }
    fn collide_connected(&self) -> bool {
        self.collide_connected
    }
    fn strip_tunables(&mut self) {
        self.motors.clear();
        self.break_force = None;
        self.break_torque = None;
    }
    fn parse_axis(name: &str) -> Option<usize> {
        dim3::Dof::parse(name).map(dim3::Dof::index)
    }
    fn drivable(&self) -> Vec<usize> {
        use JointKind::*;
        let dofs: Vec<dim3::Dof> = match self.kind {
            Fixed => vec![],
            Revolute => vec![dim3::Dof::AngX],
            Prismatic | Spring | Rope => vec![dim3::Dof::LinX],
            Distance if self.min_distance <= 0. => vec![dim3::Dof::LinX],
            Distance => vec![],
            Spherical => vec![dim3::Dof::AngX, dim3::Dof::AngY, dim3::Dof::AngZ],
            Generic => self
                .axes
                .iter()
                .filter(|a| a.mode != AxisKind::Locked)
                .filter_map(|a| dim3::Dof::parse(&a.axis))
                .collect(),
        };
        dofs.into_iter().map(dim3::Dof::index).collect()
    }
    fn check_values(&self) -> Result<()> {
        let unit =
            |q: [f32; 4]| finite(&q) && (q.iter().map(|v| v * v).sum::<f32>() - 1.).abs() < 0.01;
        if !finite(&self.anchor_a)
            || !finite(&self.anchor_b)
            || !unit(self.rotation_a)
            || !unit(self.rotation_b)
        {
            return Err(bad("anchors must be finite and rotations unit quaternions"));
        }
        let needs_axis = matches!(
            self.kind,
            JointKind::Revolute | JointKind::Prismatic | JointKind::Spherical
        );
        if needs_axis
            && !(finite(&self.axis) && self.axis.iter().map(|v| v * v).sum::<f32>() > 1e-12)
        {
            return Err(bad("axis must be finite and non-zero"));
        }
        if let Some(limits) = self.limits
            && !ordered(limits, self.kind == JointKind::Revolute)
        {
            return Err(bad("limits must be ordered (angles within -pi..=pi)"));
        }
        if self.twist_limits.is_some_and(|l| !ordered(l, true))
            || self
                .swing_limit
                .is_some_and(|s| !(s.is_finite() && (0. ..=std::f32::consts::PI).contains(&s)))
        {
            return Err(bad("swing_limit must be 0..=pi and twist_limits ordered"));
        }
        distance_ok(
            self.kind,
            self.min_distance,
            self.max_distance,
            self.rest_length,
            self.stiffness,
            self.damping,
        )
    }
}
impl Config for PhysicsJoint2D {
    const DIMENSION: Dimension = Dimension::Two;
    const LINEAR: usize = dim2::Dof::LINEAR;
    fn kind(&self) -> JointKind {
        self.kind
    }
    fn ends(&self) -> (&Option<String>, &Option<String>) {
        (&self.body_a, &self.body_b)
    }
    fn axes(&self) -> &[AxisSetting] {
        &self.axes
    }
    fn motors(&self) -> &[JointMotor] {
        &self.motors
    }
    fn motors_mut(&mut self) -> &mut Vec<JointMotor> {
        &mut self.motors
    }
    fn break_limits(&self) -> BreakLimits {
        BreakLimits {
            force: self.break_force,
            torque: self.break_torque,
        }
    }
    fn collide_connected(&self) -> bool {
        self.collide_connected
    }
    fn strip_tunables(&mut self) {
        self.motors.clear();
        self.break_force = None;
        self.break_torque = None;
    }
    fn parse_axis(name: &str) -> Option<usize> {
        dim2::Dof::parse(name).map(dim2::Dof::index)
    }
    fn drivable(&self) -> Vec<usize> {
        use JointKind::*;
        let dofs: Vec<dim2::Dof> = match self.kind {
            Fixed | Spherical => vec![],
            Revolute => vec![dim2::Dof::Ang],
            Prismatic | Spring | Rope => vec![dim2::Dof::LinX],
            Distance if self.min_distance <= 0. => vec![dim2::Dof::LinX],
            Distance => vec![],
            Generic => self
                .axes
                .iter()
                .filter(|a| a.mode != AxisKind::Locked)
                .filter_map(|a| dim2::Dof::parse(&a.axis))
                .collect(),
        };
        dofs.into_iter().map(dim2::Dof::index).collect()
    }
    fn check_values(&self) -> Result<()> {
        if self.kind == JointKind::Spherical {
            return Err(bad(
                "spherical joints are 3D only; use revolute in 2D (one rotation axis)",
            ));
        }
        if !finite(&self.anchor_a)
            || !finite(&self.anchor_b)
            || !finite(&[self.rotation_a, self.rotation_b])
        {
            return Err(bad("anchors and rotations must be finite"));
        }
        if self.kind == JointKind::Prismatic
            && !(finite(&self.axis) && self.axis.iter().map(|v| v * v).sum::<f32>() > 1e-12)
        {
            return Err(bad("axis must be finite and non-zero"));
        }
        if let Some(limits) = self.limits
            && !ordered(limits, self.kind == JointKind::Revolute)
        {
            return Err(bad("limits must be ordered (angles within -pi..=pi)"));
        }
        distance_ok(
            self.kind,
            self.min_distance,
            self.max_distance,
            self.rest_length,
            self.stiffness,
            self.damping,
        )
    }
}
