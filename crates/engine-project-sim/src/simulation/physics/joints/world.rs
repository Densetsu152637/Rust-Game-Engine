//! The engine-physics worlds that can host authored joints.
use super::config::Config;
use super::desc::{desc2, desc3, options};
use super::{JointMotor, PhysicsJoint2D, PhysicsJoint3D, bad};
use crate::Result;
use crate::simulation::mapped;
use crate::simulation::physics::Bodies;
use bevy_ecs::prelude::*;
use engine_physics::{BreakLimits, JointBroken, World2D, World3D, dim2, dim3};

/// An engine-physics world that can host authored joints.
pub(super) trait Sim {
    type Cfg: Config;
    fn create(&mut self, id: u64, a: u64, b: u64, config: &Self::Cfg) -> Result<()>;
    fn apply_motors(&mut self, id: u64, old: &[JointMotor], new: &[JointMotor]) -> Result<()>;
    fn set_break(&mut self, id: u64, limits: BreakLimits) -> Result<()>;
    fn delete(&mut self, id: u64) -> bool;
    fn live(&self, id: u64) -> bool;
    /// No room for another joint.
    fn full(&self) -> bool;
    fn broken(&self, id: u64) -> Option<JointBroken>;
    fn drain(&mut self) -> Vec<JointBroken>;
    fn has_body(bodies: &Bodies, entity: Entity) -> bool;
}
macro_rules! sim {
    ($world:ty, $dim:ident, $cfg:ty, $desc:expr, $bodies:ident) => {
        impl Sim for $world {
            type Cfg = $cfg;
            fn create(&mut self, id: u64, a: u64, b: u64, config: &$cfg) -> Result<()> {
                let desc = $desc(config)?;
                self.insert_joint_with(id, a, b, desc, options(config))
                    .map_err(mapped)?;
                if let Err(error) = self.apply_motors(id, &[], &config.motors) {
                    self.remove_joint(id);
                    return Err(error);
                }
                Ok(())
            }
            fn apply_motors(
                &mut self,
                id: u64,
                old: &[JointMotor],
                new: &[JointMotor],
            ) -> Result<()> {
                for motor in old.iter().filter(|m| new.iter().all(|n| n.axis != m.axis)) {
                    if let Some(dof) = $dim::Dof::parse(&motor.axis) {
                        self.clear_joint_motor(id, dof).map_err(mapped)?;
                    }
                }
                for motor in new.iter().filter(|m| !old.contains(m)) {
                    let dof = $dim::Dof::parse(&motor.axis)
                        .ok_or_else(|| bad("motor has an unknown axis"))?;
                    self.set_joint_motor(id, dof, motor.desc())
                        .map_err(mapped)?;
                }
                Ok(())
            }
            fn set_break(&mut self, id: u64, limits: BreakLimits) -> Result<()> {
                self.set_joint_break_limits(id, limits).map_err(mapped)
            }
            fn delete(&mut self, id: u64) -> bool {
                self.remove_joint(id)
            }
            fn live(&self, id: u64) -> bool {
                self.has_joint(id)
            }
            fn full(&self) -> bool {
                self.joint_count() >= self.capacity().saturating_mul(4)
            }
            fn broken(&self, id: u64) -> Option<JointBroken> {
                self.broken_joint(id)
            }
            fn drain(&mut self) -> Vec<JointBroken> {
                self.drain_joint_broken()
            }
            fn has_body(bodies: &Bodies, entity: Entity) -> bool {
                bodies.$bodies.contains_key(&entity)
            }
        }
    };
}
sim!(World2D, dim2, PhysicsJoint2D, desc2, two);
sim!(World3D, dim3, PhysicsJoint3D, desc3, three);
