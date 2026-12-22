//! Native ability behaviours and the [`AbilityRuntime`] that drives them.
use super::ActivationRequest;
use crate::ability::defs::{CommitPolicy, Instancing};
use crate::ability::system::{
    AbilitySystem, ActorId, CancelReason, FailReason, InstanceId, Outcome,
};
use crate::error::RegisterError;
use serde_json::Value;
use std::collections::BTreeMap;

/// Result of a native behaviour callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BehaviourStatus {
    /// Keep the instance active and call `tick` again.
    Running,
    /// Finish the instance normally.
    Ended,
    /// Cancel the instance.
    Cancelled,
}

/// State handed to a native behaviour. `host` is the game world (a Bevy `World` in
/// `engine-project`, without the gameplay service while the callback runs); use `system`
/// for ability-system calls.
pub struct BehaviourContext<'a, W: ?Sized> {
    /// The game world.
    pub host: &'a mut W,
    /// The ability system that owns the instance.
    pub system: &'a mut AbilitySystem,
    /// The running instance.
    pub instance: InstanceId,
    /// Actor running it.
    pub actor: ActorId,
    /// Target of the activation.
    pub target: Option<ActorId>,
    /// The ability definition's `params`.
    pub params: &'a Value,
    /// Seconds since the previous callback (0 in `activate` and `end`).
    pub dt: f32,
}

/// Game-implemented ability logic, registered by name and named by an ability's `native`.
///
/// `activate` runs after the activation rules passed (and after the commit with the
/// `on_activate` policy); returning `Running` makes the runtime call `tick` every tick
/// until it returns `Ended` or `Cancelled`. `end` runs once whenever the instance finishes,
/// whatever ended it (prediction undo delivers it on the next runtime call).
pub trait AbilityBehaviour<W: ?Sized>: Send + Sync {
    /// Extra activation check, run after the built-in rules; true by default.
    fn can_activate(
        &mut self,
        _host: &mut W,
        _system: &AbilitySystem,
        _request: &ActivationRequest,
    ) -> bool {
        true
    }
    /// Starts the ability.
    fn activate(&mut self, cx: &mut BehaviourContext<'_, W>) -> BehaviourStatus;
    /// Advances a running ability by `cx.dt` seconds.
    fn tick(&mut self, cx: &mut BehaviourContext<'_, W>) -> BehaviourStatus;
    /// Releases whatever the activation set up; does nothing by default.
    fn end(&mut self, _cx: &mut BehaviourContext<'_, W>, _cancelled: bool) {}
}

/// Builds a behaviour for an actor (once per actor and ability for `per_actor`
/// instancing, once per activation for `per_execution`). A factory's error message is not
/// reported: the activation fails with [`FailReason::Behaviour`].
pub type BehaviourFactory<W> = fn(&mut W, ActorId) -> Result<Box<dyn AbilityBehaviour<W>>, String>;

/// Names to behaviour factories.
pub struct BehaviourRegistry<W: ?Sized> {
    factories: BTreeMap<String, BehaviourFactory<W>>,
}

impl<W: ?Sized> Default for BehaviourRegistry<W> {
    fn default() -> Self {
        Self {
            factories: BTreeMap::new(),
        }
    }
}

impl<W: ?Sized> Clone for BehaviourRegistry<W> {
    fn clone(&self) -> Self {
        Self {
            factories: self.factories.clone(),
        }
    }
}

impl<W: ?Sized> BehaviourRegistry<W> {
    /// Adds a behaviour factory under `name`.
    ///
    /// # Errors
    /// An empty, overlong or repeated name.
    pub fn register(
        &mut self,
        name: &str,
        factory: BehaviourFactory<W>,
    ) -> Result<(), RegisterError> {
        if name.is_empty() || name.len() > 128 {
            return Err(RegisterError::NameLength);
        }
        if self.factories.contains_key(name) {
            return Err(RegisterError::Duplicate {
                name: name.to_owned(),
            });
        }
        self.factories.insert(name.to_owned(), factory);
        Ok(())
    }
    /// Whether `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.factories.contains_key(name)
    }
    /// Registered names, in order.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.factories.keys()
    }
}

/// [`AbilitySystem`] plus the native behaviours, driven with the host world `W`.
pub struct AbilityRuntime<W: ?Sized> {
    /// The ability system driven by this runtime.
    pub system: AbilitySystem,
    registry: BehaviourRegistry<W>,
    per_actor: BTreeMap<(ActorId, usize), Box<dyn AbilityBehaviour<W>>>,
    per_execution: BTreeMap<InstanceId, Box<dyn AbilityBehaviour<W>>>,
}

impl<W: ?Sized> AbilityRuntime<W> {
    /// A runtime over `system` with the given behaviours.
    #[must_use]
    pub fn new(system: AbilitySystem, registry: BehaviourRegistry<W>) -> Self {
        Self {
            system,
            registry,
            per_actor: BTreeMap::new(),
            per_execution: BTreeMap::new(),
        }
    }

    /// The registered behaviours.
    pub fn registry(&self) -> &BehaviourRegistry<W> {
        &self.registry
    }

    /// The registered behaviours, to add more.
    pub fn registry_mut(&mut self) -> &mut BehaviourRegistry<W> {
        &mut self.registry
    }

    fn fail(
        &mut self,
        request: &ActivationRequest,
        reason: FailReason,
    ) -> Result<InstanceId, FailReason> {
        self.system.push_failed(request, reason);
        Err(reason)
    }

    /// Checks the rules, activates, commits (`on_activate`) and runs the behaviour's first
    /// step. Failures emit `AbilityFailed`.
    ///
    /// # Errors
    /// The failing rule; nothing changed.
    pub fn try_activate(
        &mut self,
        host: &mut W,
        request: ActivationRequest,
    ) -> Result<InstanceId, FailReason> {
        let def = match self.system.can_activate(&request) {
            Ok(def) => def,
            Err(reason) => return self.fail(&request, reason),
        };
        let library = self.system.library().clone();
        let ability = library.ability_at(def);
        let mut fresh = None;
        if let Some(name) = &ability.native {
            let slot = (request.actor, def);
            let reuse =
                ability.instancing == Instancing::PerActor && self.per_actor.contains_key(&slot);
            if !reuse {
                let Some(factory) = self.registry.factories.get(name).copied() else {
                    return self.fail(&request, FailReason::Behaviour);
                };
                match factory(host, request.actor) {
                    Ok(behaviour) => fresh = Some(behaviour),
                    Err(_) => return self.fail(&request, FailReason::Behaviour),
                }
            }
            let behaviour = match fresh.as_mut() {
                Some(b) => b,
                // `reuse` saw the entry, so this arm does not fail.
                None => match self.per_actor.get_mut(&slot) {
                    Some(b) => b,
                    None => return self.fail(&request, FailReason::Behaviour),
                },
            };
            let allowed = behaviour.can_activate(host, &self.system, &request);
            if ability.instancing == Instancing::PerActor
                && let Some(b) = fresh.take()
            {
                self.per_actor.insert(slot, b);
            }
            if !allowed {
                return self.fail(&request, FailReason::Behaviour);
            }
        }
        let id = self.system.begin_instance(&request, def);
        self.deliver_ends(host);
        if ability.commit == CommitPolicy::OnActivate
            && let Err(reason) = self.system.commit(id)
        {
            self.system.push_failed(&request, reason);
            self.system
                .finish(id, Outcome::Cancelled(CancelReason::CommitFailed));
            self.deliver_ends(host);
            return Err(reason);
        }
        if ability.native.is_some() {
            if let Some(b) = fresh {
                self.per_execution.insert(id, b);
            }
            self.call_native(host, id, 0.0, true);
        } else {
            self.system.run_steps(id, 0.0);
        }
        self.deliver_ends(host);
        Ok(id)
    }

    fn call_native(&mut self, host: &mut W, id: InstanceId, dt: f32, first: bool) {
        let Some(info) = self.system.instances.get(&id) else {
            return;
        };
        let (actor, def, target) = (info.actor, info.def, info.target);
        let library = self.system.library().clone();
        let behaviour = match self.per_execution.get_mut(&id) {
            Some(b) => b,
            None => match self.per_actor.get_mut(&(actor, def)) {
                Some(b) => b,
                None => return,
            },
        };
        let mut cx = BehaviourContext {
            host,
            system: &mut self.system,
            instance: id,
            actor,
            target,
            params: &library.ability_at(def).params,
            dt,
        };
        let status = if first {
            behaviour.activate(&mut cx)
        } else {
            behaviour.tick(&mut cx)
        };
        match status {
            BehaviourStatus::Running => {}
            BehaviourStatus::Ended => {
                self.system.finish(id, Outcome::Ended);
            }
            BehaviourStatus::Cancelled => {
                self.system
                    .finish(id, Outcome::Cancelled(CancelReason::Behaviour));
            }
        }
    }

    /// Delivers `end` to the behaviours of finished native instances.
    pub fn deliver_ends(&mut self, host: &mut W) {
        while !self.system.ended_natives.is_empty() {
            let ended = std::mem::take(&mut self.system.ended_natives);
            let library = self.system.library().clone();
            for e in ended {
                let mut owned = self.per_execution.remove(&e.instance);
                let behaviour = match owned.as_mut() {
                    Some(b) => b,
                    None => match self.per_actor.get_mut(&(e.actor, e.def)) {
                        Some(b) => b,
                        None => continue,
                    },
                };
                let mut cx = BehaviourContext {
                    host: &mut *host,
                    system: &mut self.system,
                    instance: e.instance,
                    actor: e.actor,
                    target: e.target,
                    params: &library.ability_at(e.def).params,
                    dt: 0.0,
                };
                behaviour.end(&mut cx, e.cancelled);
            }
        }
    }

    /// One tick: pending native ends, effect time (periods, expiry), then every active
    /// instance in id order (data-only steps or native `tick`).
    pub fn step(&mut self, host: &mut W, dt: f32) {
        self.deliver_ends(host);
        self.system.tick_effects(dt);
        for id in self.system.instance_ids() {
            let Some(instance) = self.system.instances.get(&id) else {
                continue;
            };
            if self
                .system
                .library()
                .ability_at(instance.def)
                .native
                .is_some()
            {
                self.call_native(host, id, dt, false);
            } else {
                self.system.run_steps(id, dt);
            }
            self.deliver_ends(host);
        }
    }

    /// Sends a gameplay event: every granted ability it triggers tries to activate (by
    /// name), with `instigator` as source and `target` as target.
    pub fn send_event(
        &mut self,
        host: &mut W,
        actor: ActorId,
        event: &str,
        instigator: Option<ActorId>,
        target: Option<ActorId>,
    ) -> Vec<(String, Result<InstanceId, FailReason>)> {
        let mut results = Vec::new();
        for ability in self.system.triggered_by(actor, event) {
            let request = ActivationRequest {
                actor,
                ability: ability.clone(),
                target,
                source: instigator,
                key: None,
            };
            results.push((ability, self.try_activate(host, request)));
        }
        results
    }

    /// Removes an actor, ending its behaviours.
    pub fn remove_actor(&mut self, host: &mut W, actor: ActorId) -> bool {
        let removed = self.system.remove_actor(actor);
        self.deliver_ends(host);
        self.per_actor.retain(|(a, _), _| *a != actor);
        removed
    }

    /// Cancels every instance (reason `shutdown`) and drops all behaviours.
    pub fn shutdown(&mut self, host: &mut W) {
        for id in self.system.instance_ids() {
            self.system
                .finish(id, Outcome::Cancelled(CancelReason::Shutdown));
        }
        self.deliver_ends(host);
        self.per_actor.clear();
        self.per_execution.clear();
    }
}
