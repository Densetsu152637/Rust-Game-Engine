//! Authored data to engine-physics joint descriptions and options.
use super::config::Config;
use super::{AxisKind, AxisSetting, JointKind, PhysicsJoint2D, PhysicsJoint3D, bad};
use crate::Result;
use engine_physics::{AxisMode, JointOptions, dim2, dim3};

pub(super) fn desc3(c: &PhysicsJoint3D) -> Result<dim3::JointDesc> {
    let (a, b) = (c.anchor_a, c.anchor_b);
    Ok(match c.kind {
        JointKind::Fixed => dim3::JointDesc::Fixed {
            anchor1: a,
            anchor2: b,
        },
        JointKind::Revolute => dim3::JointDesc::Revolute {
            anchor1: a,
            anchor2: b,
            axis: c.axis,
            limits: c.limits,
        },
        JointKind::Prismatic => dim3::JointDesc::Prismatic {
            anchor1: a,
            anchor2: b,
            axis: c.axis,
            limits: c.limits,
        },
        JointKind::Spherical => dim3::JointDesc::Spherical {
            anchor1: a,
            anchor2: b,
            axis: c.axis,
            swing_limit: c.swing_limit,
            twist_limits: c.twist_limits,
        },
        JointKind::Spring => dim3::JointDesc::Spring {
            anchor1: a,
            anchor2: b,
            rest_length: c.rest_length,
            stiffness: c.stiffness,
            damping: c.damping,
        },
        JointKind::Distance => dim3::JointDesc::Distance {
            anchor1: a,
            anchor2: b,
            min: c.min_distance,
            max: c.max_distance,
        },
        JointKind::Rope => dim3::JointDesc::Rope {
            anchor1: a,
            anchor2: b,
            max: c.max_distance,
        },
        JointKind::Generic => {
            let mut axes = [AxisMode::Locked; 6];
            for setting in &c.axes {
                if let Some(dof) = dim3::Dof::parse(&setting.axis) {
                    axes[dof.index()] = axis_mode(setting);
                }
            }
            dim3::JointDesc::Generic {
                frame1: dim3::Frame {
                    position: a,
                    rotation: c.rotation_a,
                },
                frame2: dim3::Frame {
                    position: b,
                    rotation: c.rotation_b,
                },
                axes,
            }
        }
    })
}
pub(super) fn desc2(c: &PhysicsJoint2D) -> Result<dim2::JointDesc> {
    let (a, b) = (c.anchor_a, c.anchor_b);
    Ok(match c.kind {
        JointKind::Fixed => dim2::JointDesc::Fixed {
            anchor1: a,
            anchor2: b,
        },
        JointKind::Revolute => dim2::JointDesc::Revolute {
            anchor1: a,
            anchor2: b,
            limits: c.limits,
        },
        JointKind::Prismatic => dim2::JointDesc::Prismatic {
            anchor1: a,
            anchor2: b,
            axis: c.axis,
            limits: c.limits,
        },
        JointKind::Spherical => {
            return Err(bad("spherical joints are 3D only; use revolute in 2D"));
        }
        JointKind::Spring => dim2::JointDesc::Spring {
            anchor1: a,
            anchor2: b,
            rest_length: c.rest_length,
            stiffness: c.stiffness,
            damping: c.damping,
        },
        JointKind::Distance => dim2::JointDesc::Distance {
            anchor1: a,
            anchor2: b,
            min: c.min_distance,
            max: c.max_distance,
        },
        JointKind::Rope => dim2::JointDesc::Rope {
            anchor1: a,
            anchor2: b,
            max: c.max_distance,
        },
        JointKind::Generic => {
            let mut axes = [AxisMode::Locked; 3];
            for setting in &c.axes {
                if let Some(dof) = dim2::Dof::parse(&setting.axis) {
                    axes[dof.index()] = axis_mode(setting);
                }
            }
            dim2::JointDesc::Generic {
                frame1: dim2::Frame {
                    position: a,
                    rotation: c.rotation_a,
                },
                frame2: dim2::Frame {
                    position: b,
                    rotation: c.rotation_b,
                },
                axes,
            }
        }
    })
}
fn axis_mode(setting: &AxisSetting) -> AxisMode {
    match setting.mode {
        AxisKind::Free => AxisMode::Free,
        AxisKind::Locked => AxisMode::Locked,
        AxisKind::Limited => AxisMode::Limited {
            min: setting.min,
            max: setting.max,
        },
    }
}
pub(super) fn options<C: Config>(c: &C) -> JointOptions {
    JointOptions {
        break_limits: c.break_limits(),
        contacts_enabled: c.collide_connected(),
    }
}
