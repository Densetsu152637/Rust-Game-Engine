//! The script host one instance runs against.
use crate::scripting::builtins;
use bevy_ecs::prelude::*;
use engine_script::{
    Capabilities, EntityRef, HostRegistry, NativeCx, ScriptError, ScriptHost, Trap, Value, codes,
};

/// The host a graph instance runs against: the live world plus the instance's
/// capabilities. Effects of built-ins are staged (see [`builtins`]).
pub(in crate::scripting) struct WorldHost<'a> {
    pub(in crate::scripting) world: &'a mut World,
    pub(in crate::scripting) registry: &'a HostRegistry<World>,
    pub(in crate::scripting) caps: &'a Capabilities,
    pub(in crate::scripting) entity: Entity,
}

fn trap_of(error: ScriptError) -> Trap {
    match error.code {
        codes::CAPABILITY_DENIED => Trap::Capability(error.message),
        codes::EVENT_LIMIT => Trap::EventLimit,
        codes::VALUE_NONFINITE => Trap::NonFinite,
        _ => Trap::Host(error),
    }
}

impl ScriptHost for WorldHost<'_> {
    fn call(
        &mut self,
        function: engine_script::FnId,
        args: &[Value],
    ) -> std::result::Result<Value, Trap> {
        if let Some(sig) = self.registry.sig(function)
            && sig.effects.contains(engine_script::Effects::SPAWN)
            && self.caps.spawn == 0
        {
            return Err(Trap::Capability("spawn is not granted".to_owned()));
        }
        let subject = self.subject();
        let mut cx = NativeCx {
            world: &mut *self.world,
            subject,
            caps: self.caps,
        };
        self.registry
            .invoke(function, &mut cx, args)
            .map_err(trap_of)
    }
    fn emit(
        &mut self,
        name: &str,
        payload: Value,
        target: Option<EntityRef>,
    ) -> std::result::Result<(), Trap> {
        let target = target.and_then(|t| Entity::try_from_bits(t.0));
        builtins::stage_emit(
            self.world,
            self.caps,
            self.entity,
            name,
            payload.to_json(),
            target,
        )
        .map_err(trap_of)
    }
    fn log(&mut self, message: &str) {
        builtins::stage_log(self.world, message);
    }
    fn subject(&self) -> EntityRef {
        EntityRef(self.entity.to_bits())
    }
}
