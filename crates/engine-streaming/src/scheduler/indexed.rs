//! Query the existing lexicographic cell index. Select by x first, then test the exact box.
use super::*;

/// First x coordinate where a monotonic predicate becomes true, or one past i32::MAX.
fn lower_bound(predicate: impl Fn(i32) -> bool) -> i64 {
    let mut low = i64::from(i32::MIN);
    let mut high = i64::from(i32::MAX) + 1;
    while low < high {
        let mid = low + (high - low) / 2;
        if predicate(mid as i32) {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

impl Streamer {
    /// Plan the same transitions as [`Self::plan`] using x ranges and the active and pinned
    /// sets. Either planner can follow the other. Wide sources can still visit every cell.
    pub fn plan_indexed(&mut self, sources: &[Source]) -> Plan {
        self.plan_indexed_with_view(sources, |_| true)
    }

    /// Prefer visible cells within each source priority for admission and [`Self::rank`].
    /// Pins, hysteresis and eviction still follow the ordinary residency rules.
    pub fn plan_indexed_with_view(
        &mut self,
        sources: &[Source],
        visible: impl Fn(CellId) -> bool,
    ) -> Plan {
        self.tick += 1;
        let mut ids = self.active.clone();
        ids.extend(&self.pinned);
        for source in sources {
            self.query(source, &mut ids);
        }
        let mut plan = Plan::default();
        let mut candidates = Vec::new();
        for id in ids {
            let enabled = self.layer_enabled(id.layer);
            let Some(entry) = self.cells.get_mut(&id) else {
                continue;
            };
            let (wanted, keep) = entry.evaluate(self.grid, id, sources, enabled, self.tick);
            if !entry.pinned && entry.rank != Rank::NONE {
                entry.rank.outside_view = !visible(id);
            }
            match entry.state {
                CellState::Loaded if !keep => {
                    entry.state = CellState::Unloading;
                    plan.start_unloads.push(id);
                }
                CellState::Loading if !keep => {
                    entry.state = CellState::Unloaded;
                    self.active.remove(&id);
                    plan.cancel_loads.push(id);
                }
                CellState::Unloaded if wanted => candidates.push((entry.rank, id)),
                _ => {}
            }
        }
        self.admit(plan, self.counts(), candidates)
    }

    fn query(&self, source: &Source, ids: &mut BTreeSet<CellId>) {
        let radius = source.unload_radius.max(source.load_radius);
        let x = source.position[0];
        // Use the same floating point operations as Grid::distance even at subnormal
        // cell sizes, enormous radii and closed box boundaries. An unordered x never
        // excludes a cell in the reference distance calculation.
        let outside = |gap: f64| (gap * gap).sqrt() > radius;
        let size = self.grid.cell_size();
        let first = lower_bound(|k| {
            let end = f64::from(k) * size + size;
            !(x > end && outside(x - end))
        });
        let after = lower_bound(|k| {
            let start = f64::from(k) * size;
            x < start && outside(start - x)
        });
        if first >= after {
            return;
        }
        let start = CellId {
            key: CellKey([first as i32, i32::MIN, i32::MIN]),
            layer: Layer::DEFAULT,
        };
        let end = CellId {
            key: CellKey([(after - 1) as i32, i32::MAX, i32::MAX]),
            layer: Layer(u16::MAX),
        };
        for (id, _) in self.cells.range(start..=end) {
            if self.grid.distance(source.position, id.key) <= radius {
                ids.insert(*id);
            }
        }
    }

    /// Loaded cells in deterministic cell order, without scanning unloaded cells.
    pub fn loaded_cells(&self) -> impl Iterator<Item = CellId> + '_ {
        self.active
            .iter()
            .copied()
            .filter(|id| self.cells[id].state == CellState::Loaded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GridPlane;

    #[test]
    fn indexed_matches_scan_through_teleport_layer_change_and_eviction() {
        let grid = Grid::new(64.0, GridPlane::Xz).unwrap();
        let limits = Limits {
            max_loaded: 5,
            bytes_per_tick: 50,
            ..Limits::default()
        };
        let mut scan = Streamer::new(grid, limits);
        let props = scan.layer("props").unwrap();
        for x in -128..128 {
            for z in -128..128 {
                let key = CellKey([x, 0, z]);
                let layer = if z % 2 == 0 { props } else { Layer::DEFAULT };
                scan.add_cell(CellId { key, layer }, 15).unwrap();
            }
        }
        assert_eq!(scan.cell_count(), 65_536);
        let pin = CellId {
            key: CellKey([-125, 0, 126]),
            layer: props,
        };
        scan.pin(pin).unwrap();
        let mut indexed = scan.clone();
        let route = [0.0, 7000.0, 7000.0, 7020.0, 6900.0, 0.0];
        for (frame, x) in route.into_iter().enumerate() {
            let sources = [camera(x)];
            for s in [&mut scan, &mut indexed] {
                s.set_layer_enabled(props, frame != 1);
            }
            let expected = scan.plan(&sources);
            assert_eq!(indexed.plan_indexed(&sources), expected);
            if frame == 1 {
                assert_eq!(expected.cancel_loads.len(), 3);
            }
            if frame != 0 {
                for s in [&mut scan, &mut indexed] {
                    for &id in &expected.start_unloads {
                        s.complete_unload(id).unwrap();
                    }
                    for &id in &expected.start_loads {
                        s.complete_load(id).unwrap();
                    }
                }
            }
            assert_eq!(scan.counts(), indexed.counts());
            assert!(scan.cells().eq(indexed.cells()));
            assert!(
                scan.cells()
                    .all(|(id, _)| scan.rank(id) == indexed.rank(id))
            );
        }
    }

    fn camera(x: f64) -> Source {
        Source {
            position: [x, 0.0, 0.0],
            priority: 1,
            load_radius: 120.0,
            unload_radius: 180.0,
        }
    }

    #[test]
    fn view_preference_does_not_change_distance_based_eviction() {
        let grid = Grid::new(32.0, GridPlane::Xz).unwrap();
        let limits = Limits {
            max_loaded: 1,
            ..Limits::default()
        };
        let mut world = Streamer::new(grid, limits);
        let cell = |x| CellId {
            key: CellKey([x, 0, 0]),
            layer: Layer::DEFAULT,
        };
        for x in 0..3 {
            world.add_cell(cell(x), 1).unwrap();
        }
        world.force_begin_load(cell(1)).unwrap();
        world.complete_load(cell(1)).unwrap();
        let plan = world.plan_indexed_with_view(&[camera(0.0)], |id| id == cell(2));
        assert_eq!(plan.start_loads, [cell(0)]);
        assert_eq!(plan.start_unloads, [cell(1)]);
        world.complete_unload(cell(1)).unwrap();
        world.complete_load(cell(0)).unwrap();
        let plan = world.plan_indexed_with_view(&[camera(0.0)], |id| id == cell(2));
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn switches_planners_with_extreme_bounds_and_forced_loads() {
        let grid = Grid::new(1.0, GridPlane::Xyz).unwrap();
        let mut scan = Streamer::new(grid, Limits::default());
        for x in [i32::MIN, -1, 0, i32::MAX] {
            let key = CellKey([x, 0, 0]);
            let layer = Layer::DEFAULT;
            scan.add_cell(CellId { key, layer }, 1).unwrap();
        }
        let id = CellId::default();
        scan.force_begin_load(id).unwrap();
        scan.complete_load(id).unwrap();
        scan.force_begin_unload(id).unwrap();
        let mut indexed = scan.clone();
        for x in [f64::from(i32::MAX), f64::from(i32::MIN), f64::NAN] {
            let mut source = camera(x);
            source.load_radius = 0.0;
            source.unload_radius = 0.0;
            assert_eq!(scan.plan(&[source]), indexed.plan_indexed(&[source]));
            assert_eq!(scan.plan(&[]), indexed.plan(&[]));
        }
        indexed.complete_unload(id).unwrap();
        assert_eq!(indexed.counts().unloaded, 4);
    }
}
