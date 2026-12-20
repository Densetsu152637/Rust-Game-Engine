//! Deterministic ORCA (RVO2-style) crowd steering over NavMesh paths.
//!
//! Avoidance is planar on XZ; Y follows the agent's path. All iteration orders are fixed
//! (agents by id, neighbours by distance then index, spatial hash by sorted cell), there is
//! no HashMap iteration and no randomness, so identical inputs give bitwise-identical output.
#![allow(clippy::needless_range_loop)] // loops index parallel per-agent arrays
use crate::error::{Error, Result, ensure};
use crate::{Agent, LinkId, NavMesh, NavOverlay, NavPath, QuerySettings, RouteLink};
use glam::{Vec2, Vec3};
use std::collections::BTreeMap;

mod formation;
mod orca;
mod spatial;
mod step;
pub use formation::{FormationAnchor, FormationDesc, MAX_FORMATION_SLOTS};

/// Largest [`CrowdSettings::max_agents`].
pub const MAX_CROWD_AGENTS: usize = 4096;
/// Largest [`CrowdSettings::max_neighbors`].
pub const MAX_CROWD_NEIGHBORS: usize = 64;
/// Most static obstacle segments one [`Crowd`] holds.
pub const MAX_CROWD_SEGMENTS: usize = 1024;
/// Most formations one [`Crowd`] holds.
pub const MAX_CROWD_FORMATIONS: usize = 256;
const MAX_OBSTACLE_LINES: usize = 16;

/// Identifier of a crowd agent, assigned by [`Crowd::add_agent`] in ascending order.
pub type AgentId = u32;
/// Caller-chosen identifier of a static obstacle segment.
pub type SegmentId = u32;
/// Caller-chosen identifier of a formation.
pub type FormationId = u32;

/// Steering parameters shared by every agent of a [`Crowd`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdSettings {
    /// Most agents the crowd accepts, `1..=MAX_CROWD_AGENTS`.
    pub max_agents: usize,
    /// Neighbours considered per agent (nearest first).
    pub max_neighbors: usize,
    /// Neighbour search radius (also the spatial hash cell size).
    pub neighbor_distance: f32,
    /// Seconds of look-ahead for agent-agent avoidance.
    pub time_horizon: f32,
    /// Seconds of look-ahead for static segments.
    pub obstacle_time_horizon: f32,
    /// Extra clearance added to the combined radius in avoidance constraints.
    pub safety_margin: f32,
    /// Distance at which an intermediate waypoint counts as reached.
    pub waypoint_tolerance: f32,
    /// Deterministic per-agent preferred-velocity jitter (fraction of max speed) that breaks
    /// the exact symmetry of head-on encounters.
    pub symmetry_nudge: f32,
    /// Hard overlap resolution passes after integration (0 disables).
    pub contact_iterations: u32,
    /// Repath agents whose route is invalidated when a `NavContext` is supplied to `step`.
    pub auto_repath: bool,
}
impl Default for CrowdSettings {
    fn default() -> Self {
        Self {
            max_agents: 256,
            max_neighbors: 12,
            neighbor_distance: 5.,
            time_horizon: 2.,
            obstacle_time_horizon: 1.,
            safety_margin: 0.02,
            waypoint_tolerance: 0.1,
            symmetry_nudge: 0.02,
            contact_iterations: 4,
            auto_repath: true,
        }
    }
}
impl CrowdSettings {
    /// Checks every setting against its range.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a setting is out of range or non-finite.
    pub fn validate(self) -> Result<()> {
        let finite = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        ensure!(
            (1..=MAX_CROWD_AGENTS).contains(&self.max_agents)
                && (1..=MAX_CROWD_NEIGHBORS).contains(&self.max_neighbors)
                && finite(self.neighbor_distance, 0.1, 1000.)
                && finite(self.time_horizon, 0.05, 60.)
                && finite(self.obstacle_time_horizon, 0.05, 60.)
                && finite(self.safety_margin, 0., 10.)
                && finite(self.waypoint_tolerance, 0.001, 100.)
                && finite(self.symmetry_nudge, 0., 1.)
                && self.contact_iterations <= 16,
            Error::Invalid("invalid crowd settings")
        );
        Ok(())
    }
}

/// The initial state of an agent added with [`Crowd::add_agent`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentDesc {
    /// Start position.
    pub position: Vec3,
    /// Body radius, `0.01..=100`.
    pub radius: f32,
    /// Top speed, `0..=1000`.
    pub max_speed: f32,
    /// Distance from the final goal at which the agent counts as arrived.
    pub arrival_radius: f32,
}
impl Default for AgentDesc {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            radius: 0.4,
            max_speed: 2.,
            arrival_radius: 0.1,
        }
    }
}

/// Navigation data an update may consult: mesh, optional carving/link overlay, query limits.
#[derive(Clone, Copy)]
pub struct NavContext<'a> {
    /// The baked mesh routes run over.
    pub mesh: &'a NavMesh,
    /// Carving and off-mesh links, if any.
    pub overlay: Option<&'a NavOverlay>,
    /// Limits of each route query.
    pub query: QuerySettings,
}
/// The outcome of [`Crowd::set_goal`].
///
/// It mirrors the three [`NavPath`] outcomes, so the enum is deliberately exhaustive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalOutcome {
    /// A route was found and the agent follows it.
    Reached,
    /// No route exists; the agent stops.
    Unreachable,
    /// A query limit was hit; the agent stops.
    BudgetExceeded,
}
/// Something that happened to an agent during a crowd update.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrowdEvent {
    /// The agent reached its final point.
    Arrived {
        /// The agent.
        agent: AgentId,
    },
    /// The agent started crossing an off-mesh link.
    LinkEntered {
        /// The agent.
        agent: AgentId,
        /// The link.
        link: LinkId,
    },
    /// The agent finished crossing an off-mesh link.
    LinkExited {
        /// The agent.
        agent: AgentId,
        /// The link.
        link: LinkId,
    },
    /// The route was invalidated (new obstacle, disabled link) and a new one was found.
    Repathed {
        /// The agent.
        agent: AgentId,
    },
    /// The route was invalidated and no new route exists; the agent stops.
    PathFailed {
        /// The agent.
        agent: AgentId,
    },
}
/// Counters of the last [`Crowd::step`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrowdStats {
    /// Steps taken so far.
    pub tick: u64,
    /// Agents updated by the last step.
    pub agents: usize,
    /// Neighbour pairs considered by the last step's avoidance.
    pub neighbor_pairs: usize,
    /// Hard overlap corrections applied by the last step (ORCA should keep this at or near 0).
    pub contact_corrections: usize,
}

#[derive(Clone, Debug)]
struct CrowdAgent {
    id: AgentId,
    follower: Agent,
    velocity: Vec2,
    radius: f32,
    max_speed: f32,
    arrival_radius: f32,
    /// Last requested navmesh goal (kept for repathing).
    goal: Option<Vec3>,
    /// Direct steering point: formation slot, held final goal, or explicit target.
    target: Option<Vec3>,
    origin: Vec3,
    links: Vec<RouteLink>,
    link_active: Option<usize>,
    arrived: bool,
    failed: bool,
    route_revision: u64,
}
/// Read-only view of an agent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentView {
    /// The agent's id.
    pub id: AgentId,
    /// Current position.
    pub position: Vec3,
    /// Current planar velocity on `(x, z)`.
    pub velocity: Vec2,
    /// Body radius.
    pub radius: f32,
    /// Top speed.
    pub max_speed: f32,
    /// Whether the agent is at its final point.
    pub arrived: bool,
    /// The NavMesh goal, else the direct steering target.
    pub goal: Option<Vec3>,
    /// Waypoints not yet reached.
    pub waypoints_remaining: usize,
    /// The off-mesh link being crossed, if any.
    pub on_link: Option<LinkId>,
}
#[derive(Clone, Debug)]
struct FormationState {
    desc: FormationDesc,
    yaw: f32,
    /// (agent, slot) pairs sorted by agent id.
    members: Vec<(AgentId, usize)>,
}

/// A deterministic ORCA crowd: agents, static segments and formations (see the module
/// docs).
#[derive(Clone, Debug)]
pub struct Crowd {
    settings: CrowdSettings,
    agents: Vec<CrowdAgent>,
    next_id: AgentId,
    segments: BTreeMap<SegmentId, [Vec2; 2]>,
    formations: BTreeMap<FormationId, FormationState>,
    stats: CrowdStats,
}

fn xz(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}
fn closest_on_segment(p: Vec2, s: [Vec2; 2]) -> Vec2 {
    let d = s[1] - s[0];
    let l = d.length_squared();
    if l <= 1e-12 {
        return s[0];
    }
    s[0] + d * ((p - s[0]).dot(d) / l).clamp(0., 1.)
}
fn nudge(id: AgentId) -> Vec2 {
    let h = id.wrapping_mul(2_654_435_761) >> 8;
    let angle = (h & 0xFFFF) as f32 / 65_536. * std::f32::consts::TAU;
    Vec2::new(angle.cos(), angle.sin())
}

impl Crowd {
    /// Creates an empty crowd.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `settings` fails [`CrowdSettings::validate`].
    pub fn new(settings: CrowdSettings) -> Result<Self> {
        settings.validate()?;
        Ok(Self {
            settings,
            agents: Vec::new(),
            next_id: 0,
            segments: BTreeMap::new(),
            formations: BTreeMap::new(),
            stats: CrowdStats::default(),
        })
    }
    /// The crowd's settings.
    pub fn settings(&self) -> CrowdSettings {
        self.settings
    }
    /// Counters of the last step.
    pub fn stats(&self) -> CrowdStats {
        self.stats
    }
    /// Number of agents.
    pub fn len(&self) -> usize {
        self.agents.len()
    }
    /// True when the crowd has no agents.
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }
    fn index(&self, id: AgentId) -> Option<usize> {
        self.agents.binary_search_by_key(&id, |a| a.id).ok()
    }
    /// Adds an agent and returns its id.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceeded`] when the crowd is full or agent ids are exhausted;
    /// [`Error::Invalid`] when a field of `desc` is out of range.
    pub fn add_agent(&mut self, desc: AgentDesc) -> Result<AgentId> {
        ensure!(
            self.agents.len() < self.settings.max_agents,
            Error::LimitExceeded("crowd agent limit reached")
        );
        ensure!(
            desc.radius.is_finite()
                && (0.01..=100.).contains(&desc.radius)
                && desc.max_speed.is_finite()
                && (0.0..=1000.).contains(&desc.max_speed)
                && desc.arrival_radius.is_finite()
                && (0.001..=100.).contains(&desc.arrival_radius),
            Error::Invalid("invalid crowd agent")
        );
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or(Error::LimitExceeded("agent ids exhausted"))?;
        self.agents.push(CrowdAgent {
            id,
            follower: Agent::new(desc.position)?,
            velocity: Vec2::ZERO,
            radius: desc.radius,
            max_speed: desc.max_speed,
            arrival_radius: desc.arrival_radius,
            goal: None,
            target: None,
            origin: desc.position,
            links: Vec::new(),
            link_active: None,
            arrived: false,
            failed: false,
            route_revision: 0,
        });
        Ok(id)
    }
    /// Removes agent `id` (and its formation slots); false when it was absent.
    pub fn remove_agent(&mut self, id: AgentId) -> bool {
        let Some(i) = self.index(id) else {
            return false;
        };
        self.agents.remove(i);
        for f in self.formations.values_mut() {
            f.members.retain(|(a, _)| *a != id);
        }
        true
    }
    /// A snapshot of agent `id`, if present.
    pub fn agent(&self, id: AgentId) -> Option<AgentView> {
        let a = &self.agents[self.index(id)?];
        Some(AgentView {
            id,
            position: a.follower.position(),
            velocity: a.velocity,
            radius: a.radius,
            max_speed: a.max_speed,
            arrived: a.arrived,
            goal: a.goal.or(a.target),
            waypoints_remaining: a.follower.path().len() - a.follower.next_index(),
            on_link: a.link_active.map(|k| a.links[k].link),
        })
    }
    /// Agent ids in ascending order.
    pub fn agent_ids(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.agents.iter().map(|a| a.id)
    }
    /// `(id, position)` in ascending id order.
    pub fn positions(&self) -> Vec<(AgentId, Vec3)> {
        self.agents
            .iter()
            .map(|a| (a.id, a.follower.position()))
            .collect()
    }
    /// Changes the radius and top speed of agent `id`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `radius` is outside `0.01..=100` or `max_speed` outside
    /// `0..=1000`; [`Error::NotFound`] when no agent has id `id`.
    pub fn set_agent_params(&mut self, id: AgentId, radius: f32, max_speed: f32) -> Result<()> {
        ensure!(
            radius.is_finite()
                && (0.01..=100.).contains(&radius)
                && max_speed.is_finite()
                && (0.0..=1000.).contains(&max_speed),
            Error::Invalid("invalid crowd agent")
        );
        let i = self
            .index(id)
            .ok_or(Error::NotFound("unknown crowd agent"))?;
        self.agents[i].radius = radius;
        self.agents[i].max_speed = max_speed;
        Ok(())
    }
    /// Moves agent `id` to `position` and stops it, keeping its path.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no agent has id `id`; [`Error::Invalid`] when `position` is
    /// non-finite or beyond `1e8`.
    pub fn teleport(&mut self, id: AgentId, position: Vec3) -> Result<()> {
        let i = self
            .index(id)
            .ok_or(Error::NotFound("unknown crowd agent"))?;
        self.agents[i].follower.set_position(position)?;
        self.agents[i].velocity = Vec2::ZERO;
        Ok(())
    }

    /// Paths the agent to `goal` over the NavMesh (honouring carving and links).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no agent has id `id`; [`Error::Invalid`] when `goal` is
    /// non-finite or the route query fails (see [`NavMesh::find_route`]).
    pub fn set_goal(&mut self, id: AgentId, goal: Vec3, nav: &NavContext) -> Result<GoalOutcome> {
        let i = self
            .index(id)
            .ok_or(Error::NotFound("unknown crowd agent"))?;
        ensure!(goal.is_finite(), Error::Invalid("invalid goal"));
        let a = &mut self.agents[i];
        a.goal = Some(goal);
        a.arrived = false;
        a.target = None;
        Self::route(a, goal, nav)
    }
    /// Routes `a` to `goal` (its stored goal) from its current position.
    fn route(a: &mut CrowdAgent, goal: Vec3, nav: &NavContext) -> Result<GoalOutcome> {
        let position = a.follower.position();
        a.route_revision = nav.overlay.map_or(0, NavOverlay::revision);
        a.link_active = None;
        let route =
            nav.mesh
                .find_route(position.to_array(), goal.to_array(), nav.query, nav.overlay)?;
        Ok(match route.path {
            NavPath::Reached { points, .. } => {
                a.follower
                    .set_path(points.into_iter().map(Vec3::from).collect())?;
                a.origin = position;
                a.links = route.links;
                a.failed = false;
                GoalOutcome::Reached
            }
            other => {
                a.follower.set_path(Vec::new())?;
                a.links.clear();
                a.target = None;
                a.failed = true;
                if other == NavPath::Unreachable {
                    GoalOutcome::Unreachable
                } else {
                    GoalOutcome::BudgetExceeded
                }
            }
        })
    }
    /// Follows explicit waypoints (no navmesh). Clears any goal.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no agent has id `id`; [`Error::Invalid`] when the
    /// waypoints fail [`Agent::set_path`].
    pub fn set_path(&mut self, id: AgentId, waypoints: Vec<Vec3>) -> Result<()> {
        let i = self
            .index(id)
            .ok_or(Error::NotFound("unknown crowd agent"))?;
        let a = &mut self.agents[i];
        a.follower.set_path(waypoints)?;
        a.origin = a.follower.position();
        a.goal = None;
        a.target = None;
        a.links.clear();
        a.link_active = None;
        a.arrived = false;
        a.failed = false;
        Ok(())
    }
    /// Steers straight at `target` (no path). `None` stops steering.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no agent has id `id`; [`Error::Invalid`] when `target` is
    /// non-finite.
    pub fn set_target(&mut self, id: AgentId, target: Option<Vec3>) -> Result<()> {
        let i = self
            .index(id)
            .ok_or(Error::NotFound("unknown crowd agent"))?;
        ensure!(
            target.is_none_or(Vec3::is_finite),
            Error::Invalid("invalid target")
        );
        let a = &mut self.agents[i];
        a.follower.clear_path();
        a.goal = None;
        a.links.clear();
        a.link_active = None;
        a.arrived = false;
        a.failed = false;
        a.origin = a.follower.position();
        a.target = target;
        Ok(())
    }
    /// Stops agent `id` (same as `set_target(id, None)`).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no agent has id `id`.
    pub fn clear_goal(&mut self, id: AgentId) -> Result<()> {
        self.set_target(id, None)
    }

    /// Adds (or replaces) the static obstacle segment `id` from `a` to `b` on `(x, z)`.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceeded`] when adding a new id would exceed [`MAX_CROWD_SEGMENTS`];
    /// [`Error::Invalid`] when a coordinate is non-finite or beyond `1e6`.
    pub fn set_segment(&mut self, id: SegmentId, a: [f32; 2], b: [f32; 2]) -> Result<()> {
        ensure!(
            self.segments.contains_key(&id) || self.segments.len() < MAX_CROWD_SEGMENTS,
            Error::LimitExceeded("crowd obstacle segment limit reached")
        );
        ensure!(
            a.iter().chain(&b).all(|v| v.is_finite() && v.abs() <= 1e6),
            Error::Invalid("invalid obstacle segment")
        );
        self.segments.insert(id, [Vec2::from(a), Vec2::from(b)]);
        Ok(())
    }
    /// Removes segment `id`; false when it was absent.
    pub fn remove_segment(&mut self, id: SegmentId) -> bool {
        self.segments.remove(&id).is_some()
    }
    /// Number of static segments.
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Adds (or replaces) formation `id`, keeping members whose slot still exists.
    ///
    /// # Errors
    ///
    /// [`Error::LimitExceeded`] when adding a new id would exceed
    /// [`MAX_CROWD_FORMATIONS`]; [`Error::Invalid`] when `desc` has over
    /// [`MAX_FORMATION_SLOTS`] slots or a non-finite or out-of-range value.
    pub fn set_formation(&mut self, id: FormationId, desc: FormationDesc) -> Result<()> {
        ensure!(
            self.formations.contains_key(&id) || self.formations.len() < MAX_CROWD_FORMATIONS,
            Error::LimitExceeded("formation limit reached")
        );
        ensure!(
            desc.slots.len() <= MAX_FORMATION_SLOTS
                && desc.yaw.is_finite()
                && desc
                    .slots
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite() && v.abs() <= 1e4)
                && match desc.anchor {
                    FormationAnchor::Fixed(p) => p.iter().all(|v| v.is_finite() && v.abs() <= 1e6),
                    FormationAnchor::Leader(_) => true,
                },
            Error::Invalid("invalid formation")
        );
        let members = self
            .formations
            .get(&id)
            .map(|f| f.members.clone())
            .unwrap_or_default();
        let members = members
            .into_iter()
            .filter(|(_, s)| *s < desc.slots.len())
            .collect();
        self.formations.insert(
            id,
            FormationState {
                yaw: desc.yaw,
                desc,
                members,
            },
        );
        Ok(())
    }
    /// Removes formation `id`; false when it was absent.
    pub fn remove_formation(&mut self, id: FormationId) -> bool {
        self.formations.remove(&id).is_some()
    }
    /// `(agent, slot)` pairs of formation `id` in ascending agent order, if present.
    pub fn formation_members(&self, id: FormationId) -> Option<&[(AgentId, usize)]> {
        self.formations.get(&id).map(|f| f.members.as_slice())
    }
    fn formation_anchor(&self, f: &FormationState) -> Option<[f32; 3]> {
        match f.desc.anchor {
            FormationAnchor::Fixed(p) => Some(p),
            FormationAnchor::Leader(id) => {
                Some(self.agents[self.index(id)?].follower.position().to_array())
            }
        }
    }
    /// World position of a formation slot at the current anchor and heading.
    pub fn slot_position(&self, id: FormationId, slot: usize) -> Option<[f32; 3]> {
        let f = self.formations.get(&id)?;
        f.desc.slot_world(self.formation_anchor(f)?, f.yaw, slot)
    }
    /// (Re)assigns `members` to slots by greedy nearest matching (see `formation`), replacing
    /// the previous membership. Unknown agents and the leader are ignored.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when no formation has id `id` or its leader is not an agent.
    pub fn assign_formation(&mut self, id: FormationId, members: &[AgentId]) -> Result<()> {
        let f = self
            .formations
            .get(&id)
            .ok_or(Error::NotFound("unknown formation"))?;
        let anchor = self
            .formation_anchor(f)
            .ok_or(Error::NotFound("formation leader is missing"))?;
        let slots: Vec<Vec2> = f
            .desc
            .slots
            .iter()
            .map(|&offset| xz(Vec3::from(formation::offset_world(anchor, f.yaw, offset))))
            .collect();
        let mut list: Vec<(AgentId, Vec2)> = members
            .iter()
            .copied()
            .filter(|m| f.desc.anchor != FormationAnchor::Leader(*m))
            .filter_map(|m| Some((m, xz(self.agents[self.index(m)?].follower.position()))))
            .collect();
        list.sort_unstable_by_key(|(m, _)| *m);
        list.dedup_by_key(|(m, _)| *m);
        let assignment = formation::assign_slots(&list, &slots);
        if let Some(f) = self.formations.get_mut(&id) {
            f.members = assignment;
        }
        Ok(())
    }

    /// Agents whose route is stale: it crosses a now-blocked polygon, uses a disabled or removed
    /// link, or previously failed and the navigation data has since changed.
    pub fn invalidated_agents(&self, nav: &NavContext) -> Vec<AgentId> {
        self.agents
            .iter()
            .filter(|a| Self::stale(a, nav))
            .map(|a| a.id)
            .collect()
    }
    fn stale(a: &CrowdAgent, nav: &NavContext) -> bool {
        if a.goal.is_none() {
            return false;
        }
        let revision = nav.overlay.map_or(0, NavOverlay::revision);
        if a.route_revision == revision {
            return false;
        }
        if a.failed {
            return true;
        }
        let Some(overlay) = nav.overlay else {
            return false;
        };
        let path = a.follower.path();
        let next = a.follower.next_index();
        let link_ok = |l: &RouteLink| overlay.link(l.link).is_some_and(|k| k.desc.enabled);
        if a.links.iter().any(|l| l.exit_index >= next && !link_ok(l)) {
            return true;
        }
        let mut from = a.follower.position().to_array();
        for k in next..path.len() {
            let to = path[k].to_array();
            let on_link = a.links.iter().any(|l| l.exit_index == k);
            if !on_link && overlay.segment_blocked(nav.mesh, from, to) {
                return true;
            }
            from = to;
        }
        false
    }
    /// Reroutes every stale agent now; returns the events.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a route query fails (see [`NavMesh::find_route`]).
    pub fn repath_invalidated(&mut self, nav: &NavContext) -> Result<Vec<CrowdEvent>> {
        let mut events = Vec::new();
        for a in &mut self.agents {
            // `stale` is false for an agent without a goal.
            if let Some(goal) = a.goal.filter(|_| Self::stale(a, nav)) {
                events.push(match Self::route(a, goal, nav)? {
                    GoalOutcome::Reached => CrowdEvent::Repathed { agent: a.id },
                    _ => CrowdEvent::PathFailed { agent: a.id },
                });
            } else if a.goal.is_some() {
                a.route_revision = nav.overlay.map_or(0, NavOverlay::revision);
            }
        }
        Ok(events)
    }
}
