use engine_navigation::{Error, Grid, PathResult, SearchBudget};

const GOALS: [[u32; 2]; 2] = [[4, 2], [4, 0]];

fn reference(grid: &Grid, start: [u32; 2]) -> Option<(u64, [u32; 2])> {
    GOALS
        .into_iter()
        .filter_map(|goal| {
            let path = grid
                .find_path(start, goal, SearchBudget::default())
                .unwrap();
            match path {
                PathResult::Reached { cost, .. } => Some((cost, goal)),
                PathResult::Unreachable => None,
                PathResult::BudgetExceeded => panic!("15 cells fit the budget"),
            }
        })
        .min_by_key(|&(cost, [x, y])| (cost, y, x))
}

fn check_agents(grid: &Grid, costs: &[Option<u32>], diagonal: bool) {
    let field = grid.flow_field(&GOALS, SearchBudget::default()).unwrap();
    for start in (0..15).map(|i| [i % 5, i / 5]) {
        let route = field.sample(start).unwrap();
        assert_eq!(route.map(|s| (s.cost, s.goal)), reference(grid, start));
        let Some(mut step) = route else { continue };
        let mut cell = start;
        while cell != step.goal {
            let [x, y] = step.next;
            let dx = cell[0].abs_diff(x);
            let dy = cell[1].abs_diff(y);
            assert_eq!(dx.max(dy), 1);
            if dx == 1 && dy == 1 {
                assert!(diagonal);
                assert!(costs[(cell[1] * 5 + x) as usize].is_some());
                assert!(costs[(y * 5 + cell[0]) as usize].is_some());
            }
            let next = field.sample(step.next).unwrap().unwrap();
            let price = costs[(y * 5 + x) as usize].unwrap();
            assert_eq!(step.cost, next.cost + u64::from(price));
            assert_eq!(step.goal, next.goal);
            cell = step.next;
            step = next;
        }
        assert_eq!(step.next, cell);
        assert_eq!(step.cost, 0);
    }
}

#[test]
fn shared_routes_match_individual_searches_after_edits() {
    for diagonal in [false, true] {
        let mut costs = vec![Some(1); 15];
        let mut grid = Grid::new(5, 3, costs.clone(), diagonal).unwrap();
        check_agents(&grid, &costs, diagonal);
        for (i, cost) in [
            (4, Some(12)),
            (2, None),
            (12, None),
            (7, None),
            (7, Some(u32::MAX)),
            (8, Some(u32::MAX)),
            (14, None),
            (4, None),
            (4, Some(1)),
            (2, Some(1)),
        ] {
            grid.set_cost([i % 5, i / 5], cost).unwrap();
            costs[i as usize] = cost;
            check_agents(&grid, &costs, diagonal);
        }
    }
}

#[test]
fn ties_use_row_major_goal_then_step_regardless_of_input_order() {
    let grid = Grid::new(3, 3, vec![Some(1); 9], false).unwrap();
    let budget = SearchBudget { max_expansions: 9 };
    for goals in [[[0, 2], [2, 0], [2, 0]], [[2, 0], [0, 2], [0, 2]]] {
        let field = grid.flow_field(&goals, budget).unwrap();
        let step = field.sample([1, 1]).unwrap().unwrap();
        assert_eq!(step.goal, [2, 0]);
        assert_eq!(step.next, [1, 0]);
        assert_eq!(step.cost, 2);
        assert!(field.sample([3, 0]).is_err());
    }
}

#[test]
fn insufficient_build_budget_leaves_individual_search_available() {
    let grid = Grid::new(3, 1, vec![Some(1); 3], false).unwrap();
    let budget = SearchBudget { max_expansions: 1 };
    assert!(grid.flow_field(&[], budget).is_err());
    assert!(grid.flow_field(&[[0, 0], [3, 0]], budget).is_err());
    assert!(matches!(
        grid.flow_field(&[[1, 0]], budget),
        Err(Error::LimitExceeded(_))
    ));
    assert!(matches!(
        grid.find_path([0, 0], [1, 0], budget).unwrap(),
        PathResult::Reached { cost: 1, .. }
    ));
}
