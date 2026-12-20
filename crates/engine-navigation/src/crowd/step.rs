//! The per-step update of a [`Crowd`]: waypoint and link progress, formation targets,
//! ORCA avoidance, integration and contact resolution.
use super::orca::{Line, PairConstraint, pair_line, solve};
use super::spatial::SpatialHash;
use super::{
    AgentId, Crowd, CrowdEvent, CrowdStats, FormationAnchor, FormationId, MAX_OBSTACLE_LINES,
    NavContext, closest_on_segment, nudge, xz,
};
use crate::error::{Error, Result, ensure};
use glam::{Vec2, Vec3};

impl Crowd {
    /// Pops reached waypoints, activates/finishes link traversal. Returns true if on a link.
    fn advance_waypoints(&mut self, i: usize, events: &mut Vec<CrowdEvent>) -> bool {
        let tolerance = self.settings.waypoint_tolerance;
        let a = &mut self.agents[i];
        loop {
            if a.link_active.is_none()
                && let Some(k) = a
                    .links
                    .iter()
                    .position(|l| l.exit_index == a.follower.next_index())
            {
                a.link_active = Some(k);
                events.push(CrowdEvent::LinkEntered {
                    agent: a.id,
                    link: a.links[k].link,
                });
            }
            if a.link_active.is_some() {
                return true;
            }
            let Some(t) = a.follower.target() else {
                return false;
            };
            let last = a.follower.next_index() + 1 == a.follower.path().len();
            let tol = if last { a.arrival_radius } else { tolerance };
            if (xz(t) - xz(a.follower.position())).length() > tol {
                return false;
            }
            if last {
                // Hold the final point so the agent steers back if pushed away.
                a.target = Some(t);
                a.follower.clear_path();
                a.links.clear();
                if !a.arrived {
                    a.arrived = true;
                    events.push(CrowdEvent::Arrived { agent: a.id });
                }
                return false;
            }
            a.follower.skip_waypoint();
        }
    }

    fn update_formations(&mut self) {
        let ids: Vec<FormationId> = self.formations.keys().copied().collect();
        for fid in ids {
            let Some(f) = self.formations.get(&fid) else {
                continue;
            };
            let Some(anchor) = self.formation_anchor(f) else {
                continue;
            };
            let mut yaw = f.yaw;
            if let (FormationAnchor::Leader(l), true) = (f.desc.anchor, f.desc.follow_heading)
                && let Some(i) = self.index(l)
                && self.agents[i].velocity.length() > 0.1
            {
                let v = self.agents[i].velocity;
                yaw = v.x.atan2(v.y);
            }
            let targets: Vec<(AgentId, [f32; 3])> = f
                .members
                .iter()
                .filter_map(|&(m, s)| Some((m, f.desc.slot_world(anchor, yaw, s)?)))
                .collect();
            if let Some(f) = self.formations.get_mut(&fid) {
                f.yaw = yaw;
            }
            for (m, p) in targets {
                let Some(i) = self.index(m) else { continue };
                let a = &mut self.agents[i];
                if !a.follower.path().is_empty() || a.goal.is_some() {
                    a.follower.clear_path();
                    a.goal = None;
                    a.links.clear();
                    a.link_active = None;
                }
                a.target = Some(Vec3::from(p));
            }
        }
    }

    /// Advances the crowd by `dt` seconds (0 < dt <= 1). With `nav`, stale routes are repathed
    /// first (when `auto_repath`). Events are returned in deterministic order.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when `dt` is outside `(0, 1]` or an agent position leaves the
    /// finite range [`Agent::set_position`](crate::Agent::set_position) accepts; any error
    /// of [`NavMesh::find_route`](crate::NavMesh::find_route) when a repath query fails.
    /// On error the crowd may be partly advanced: agents already moved stay moved, the
    /// step's events are lost and its stats are not updated.
    pub fn step(&mut self, dt: f32, nav: Option<&NavContext>) -> Result<Vec<CrowdEvent>> {
        ensure!(
            dt.is_finite() && dt > 0. && dt <= 1.,
            Error::Invalid("invalid crowd time step")
        );
        let mut events = Vec::new();
        if let (Some(nav), true) = (nav, self.settings.auto_repath) {
            events.extend(self.repath_invalidated(nav)?);
        }
        self.update_formations();
        let n = self.agents.len();
        let (preferred, on_link) = self.preferred_velocities(dt, &mut events);
        let (new_velocity, pairs) = self.avoidance_velocities(dt, &preferred, &on_link);
        // Integrate.
        for i in 0..n {
            if on_link[i] {
                self.move_on_link(i, dt, &mut events)?;
                continue;
            }
            let a = &mut self.agents[i];
            a.velocity = new_velocity[i];
            let mut p = a.follower.position();
            p.x += a.velocity.x * dt;
            p.z += a.velocity.y * dt;
            a.follower.set_position(p)?;
        }
        let corrections = self.resolve_contacts(&on_link)?;
        for i in 0..n {
            if !on_link[i] {
                self.settle_height(i)?;
                // A waypoint may be reached this step; report arrival/link entry promptly.
                self.advance_waypoints(i, &mut events);
            }
        }
        self.stats = CrowdStats {
            tick: self.stats.tick + 1,
            agents: n,
            neighbor_pairs: pairs,
            contact_corrections: corrections,
        };
        Ok(events)
    }

    /// Advances waypoints and returns each agent's preferred velocity and whether it is on
    /// a link (link agents get no preferred velocity).
    fn preferred_velocities(
        &mut self,
        dt: f32,
        events: &mut Vec<CrowdEvent>,
    ) -> (Vec<Vec2>, Vec<bool>) {
        let n = self.agents.len();
        let s = self.settings;
        let mut preferred = vec![Vec2::ZERO; n];
        let mut on_link = vec![false; n];
        for i in 0..n {
            on_link[i] = self.advance_waypoints(i, events);
            let a = &mut self.agents[i];
            if on_link[i] {
                continue;
            }
            let Some(t) = a.follower.target().or(a.target) else {
                continue;
            };
            let delta = xz(t) - xz(a.follower.position());
            let d = delta.length();
            let final_point = a.follower.path().is_empty();
            if final_point {
                if d <= a.arrival_radius {
                    if !a.arrived {
                        a.arrived = true;
                        events.push(CrowdEvent::Arrived { agent: a.id });
                    }
                    continue;
                }
                if d > a.arrival_radius * 2. {
                    a.arrived = false;
                }
            }
            if d > 1e-6 {
                let speed = a.max_speed.min(d / dt);
                preferred[i] = delta / d * speed + nudge(a.id) * (s.symmetry_nudge * a.max_speed);
            }
        }
        (preferred, on_link)
    }

    /// Neighbour search + ORCA, from a snapshot so the result is order independent. Returns
    /// the new velocities and the number of neighbour pairs considered.
    fn avoidance_velocities(
        &self,
        dt: f32,
        preferred: &[Vec2],
        on_link: &[bool],
    ) -> (Vec<Vec2>, usize) {
        let n = self.agents.len();
        let s = self.settings;
        let positions: Vec<Vec2> = self
            .agents
            .iter()
            .map(|a| xz(a.follower.position()))
            .collect();
        let velocities: Vec<Vec2> = self.agents.iter().map(|a| a.velocity).collect();
        let hash = SpatialHash::build(s.neighbor_distance, positions.iter().copied());
        let inv_dt = 1. / dt;
        let mut new_velocity = vec![Vec2::ZERO; n];
        let mut pairs = 0;
        let mut lines: Vec<Line> = Vec::new();
        let mut near: Vec<(u32, u32)> = Vec::new();
        for i in 0..n {
            if on_link[i] {
                continue;
            }
            let a = &self.agents[i];
            let p = positions[i];
            near.clear();
            hash.for_each_near(p, s.neighbor_distance, |j| {
                let d = positions[j as usize].distance_squared(p);
                if j as usize != i && d < s.neighbor_distance * s.neighbor_distance {
                    near.push((d.to_bits(), j));
                }
            });
            near.sort_unstable();
            near.truncate(s.max_neighbors);
            pairs += near.len();
            lines.clear();
            let reach = s.obstacle_time_horizon * a.max_speed + a.radius;
            let mut wall_points: Vec<(u32, Vec2)> = self
                .segments
                .values()
                .filter_map(|seg| {
                    let q = closest_on_segment(p, *seg);
                    let d = q.distance_squared(p);
                    (d < reach * reach).then_some((d.to_bits(), q))
                })
                .collect();
            wall_points.sort_by_key(|(d, q)| (*d, q.x.to_bits(), q.y.to_bits()));
            wall_points.truncate(MAX_OBSTACLE_LINES);
            for (_, q) in &wall_points {
                lines.push(pair_line(&PairConstraint {
                    relative_position: *q - p,
                    relative_velocity: velocities[i],
                    velocity: velocities[i],
                    combined_radius: a.radius + s.safety_margin,
                    inv_horizon: 1. / s.obstacle_time_horizon,
                    inv_dt,
                    responsibility: 1.,
                }));
            }
            let num_obst = lines.len();
            for &(_, j) in &near {
                let j = j as usize;
                lines.push(pair_line(&PairConstraint {
                    relative_position: positions[j] - p,
                    relative_velocity: velocities[i] - velocities[j],
                    velocity: velocities[i],
                    combined_radius: a.radius + self.agents[j].radius + s.safety_margin,
                    inv_horizon: 1. / s.time_horizon,
                    inv_dt,
                    responsibility: 0.5,
                }));
            }
            new_velocity[i] = solve(&lines, num_obst, a.max_speed, preferred[i]);
        }
        (new_velocity, pairs)
    }

    fn move_on_link(&mut self, i: usize, dt: f32, events: &mut Vec<CrowdEvent>) -> Result<()> {
        let a = &mut self.agents[i];
        // Only agents `advance_waypoints` reported as on a link get here.
        let Some(k) = a.link_active else {
            return Ok(());
        };
        let target = a.follower.path()[a.links[k].exit_index];
        let position = a.follower.position();
        let delta = target - position;
        let d = delta.length();
        let step = a.max_speed * dt;
        let (next, done) = if d <= step || d <= 1e-6 {
            (target, true)
        } else {
            (position + delta * (step / d), false)
        };
        a.velocity = Vec2::new(next.x - position.x, next.z - position.z) * (1. / dt);
        a.follower.set_position(next)?;
        if done {
            events.push(CrowdEvent::LinkExited {
                agent: a.id,
                link: a.links[k].link,
            });
            a.link_active = None;
            a.follower.skip_waypoint();
            // Re-evaluates the remaining path (possibly the final point) next advance.
        }
        Ok(())
    }

    fn settle_height(&mut self, i: usize) -> Result<()> {
        let a = &mut self.agents[i];
        let p = a.follower.position();
        let (from, to) = if let Some(t) = a.follower.target() {
            let next = a.follower.next_index();
            let prev = if next > 0 {
                a.follower.path()[next - 1]
            } else {
                a.origin
            };
            (prev, t)
        } else if let Some(t) = a.target {
            (a.origin, t)
        } else {
            return Ok(());
        };
        let seg = xz(to) - xz(from);
        let l = seg.length_squared();
        let y = if l > 1e-10 {
            let t = ((xz(p) - xz(from)).dot(seg) / l).clamp(0., 1.);
            from.y + (to.y - from.y) * t
        } else {
            to.y
        };
        let mut q = p;
        q.y = y;
        a.follower.set_position(q)
    }

    /// Hard separation backstop plus static-segment projection. Returns corrections applied.
    fn resolve_contacts(&mut self, on_link: &[bool]) -> Result<usize> {
        let mut corrections = 0;
        let segments: Vec<[Vec2; 2]> = self.segments.values().copied().collect();
        let max_radius = self.agents.iter().map(|a| a.radius).fold(0., f32::max);
        for _ in 0..self.settings.contact_iterations {
            let agent_fixes = self.separate_agents(on_link, max_radius)?;
            let segment_fixes = self.project_off_segments(on_link, &segments)?;
            corrections += agent_fixes + segment_fixes;
            if agent_fixes + segment_fixes == 0 {
                break;
            }
        }
        Ok(corrections)
    }

    /// One pass pushing overlapping agent pairs apart; returns the corrections applied.
    fn separate_agents(&mut self, on_link: &[bool], max_radius: f32) -> Result<usize> {
        let n = self.agents.len();
        let mut corrections = 0;
        let positions: Vec<Vec2> = self
            .agents
            .iter()
            .map(|a| xz(a.follower.position()))
            .collect();
        let hash = SpatialHash::build(self.settings.neighbor_distance, positions.iter().copied());
        let mut list: Vec<u32> = Vec::new();
        for i in 0..n {
            list.clear();
            let pi = xz(self.agents[i].follower.position());
            hash.for_each_near(pi, max_radius * 2. + 0.5, |j| {
                if j as usize > i {
                    list.push(j);
                }
            });
            list.sort_unstable();
            for &j in &list {
                let j = j as usize;
                let pi = xz(self.agents[i].follower.position());
                let pj = xz(self.agents[j].follower.position());
                let sum = self.agents[i].radius + self.agents[j].radius;
                let delta = pj - pi;
                let d = delta.length();
                if d >= sum {
                    continue;
                }
                let dir = if d > 1e-6 {
                    delta / d
                } else {
                    nudge(self.agents[i].id)
                };
                let push = sum - d + 1e-4;
                let (wi, wj) = match (on_link[i], on_link[j]) {
                    (true, true) => continue,
                    (true, false) => (0., 1.),
                    (false, true) => (1., 0.),
                    _ => (0.5, 0.5),
                };
                self.shift(i, -dir * (push * wi))?;
                self.shift(j, dir * (push * wj))?;
                corrections += 1;
            }
        }
        Ok(corrections)
    }

    /// One pass projecting agents out of static segments; returns the corrections applied.
    fn project_off_segments(&mut self, on_link: &[bool], segments: &[[Vec2; 2]]) -> Result<usize> {
        let mut corrections = 0;
        for i in 0..self.agents.len() {
            if on_link[i] {
                continue;
            }
            let r = self.agents[i].radius;
            for seg in segments {
                let p = xz(self.agents[i].follower.position());
                let q = closest_on_segment(p, *seg);
                let d = p.distance(q);
                if d < r {
                    let dir = if d > 1e-6 {
                        (p - q) / d
                    } else {
                        let e = seg[1] - seg[0];
                        Vec2::new(-e.y, e.x).normalize_or_zero()
                    };
                    self.shift(i, dir * (r - d + 1e-4))?;
                    corrections += 1;
                }
            }
        }
        Ok(corrections)
    }

    fn shift(&mut self, i: usize, delta: Vec2) -> Result<()> {
        let a = &mut self.agents[i];
        let mut p = a.follower.position();
        p.x += delta.x;
        p.z += delta.y;
        a.follower.set_position(p)
    }
}
