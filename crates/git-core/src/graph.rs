use crate::models::{GraphEdge, GraphRow};

/// Computes visual commit-graph lanes and edges for a topologically ordered list of `(oid, parents)`.
pub fn compute_graph_layout(commits: &[(String, Vec<String>)]) -> Vec<GraphRow> {
    let mut active_lanes: Vec<Option<String>> = Vec::new();
    let mut lane_colors: Vec<usize> = Vec::new();
    let mut next_color: usize = 0;

    let mut rows = Vec::with_capacity(commits.len());

    for (oid, parents) in commits {
        // Find all lanes currently expecting this commit OID.
        let matching_lanes: Vec<usize> = active_lanes
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| (slot.as_deref() == Some(oid.as_str())).then_some(idx))
            .collect();

        let my_lane = if let Some(&first) = matching_lanes.first() {
            first
        } else {
            allocate_lane(
                &mut active_lanes,
                &mut lane_colors,
                &mut next_color,
                Some(oid.clone()),
            )
        };
        let my_color = lane_colors[my_lane];

        let incoming_lanes: Vec<(usize, usize)> = matching_lanes
            .iter()
            .map(|&idx| (idx, lane_colors[idx]))
            .collect();

        // This commit is now drawn: free every lane that pointed at it, including the lane just
        // allocated for a branch tip (otherwise a tip whose parent lives elsewhere, or a root
        // commit, would leave a dangling lane down the rest of the history).
        for &idx in &matching_lanes {
            active_lanes[idx] = None;
        }
        active_lanes[my_lane] = None;

        // Record pass-through lanes (lanes still active that do not touch this commit).
        let pass_through_lanes: Vec<(usize, usize)> = active_lanes
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| slot.as_ref().map(|_| (idx, lane_colors[idx])))
            .collect();

        // Connect my_lane to parent(s).
        let mut edges_down = Vec::new();
        for (p_idx, parent_oid) in parents.iter().enumerate() {
            let existing = active_lanes
                .iter()
                .position(|s| s.as_deref() == Some(parent_oid.as_str()));
            if p_idx == 0 {
                match existing {
                    // A lane to the left already waits for this parent: join it and end ours,
                    // which keeps the graph narrow.
                    Some(left) if left < my_lane => edges_down.push(GraphEdge {
                        from_lane: my_lane,
                        to_lane: left,
                        color_idx: my_color,
                        is_merge_edge: false,
                    }),
                    // Otherwise keep going straight down; if a lane to the right also waits for
                    // this parent, both converge on it (git log --graph style).
                    _ => {
                        active_lanes[my_lane] = Some(parent_oid.clone());
                        lane_colors[my_lane] = my_color;
                        edges_down.push(GraphEdge {
                            from_lane: my_lane,
                            to_lane: my_lane,
                            color_idx: my_color,
                            is_merge_edge: false,
                        });
                    }
                }
            } else if let Some(existing) = existing {
                edges_down.push(GraphEdge {
                    from_lane: my_lane,
                    to_lane: existing,
                    color_idx: lane_colors[existing],
                    is_merge_edge: true,
                });
            } else {
                let target_lane = allocate_lane(
                    &mut active_lanes,
                    &mut lane_colors,
                    &mut next_color,
                    Some(parent_oid.clone()),
                );
                edges_down.push(GraphEdge {
                    from_lane: my_lane,
                    to_lane: target_lane,
                    color_idx: lane_colors[target_lane],
                    is_merge_edge: true,
                });
            }
        }

        // Trim trailing empty lanes so max_lanes stays minimal.
        while active_lanes.last().is_some_and(Option::is_none) {
            active_lanes.pop();
            lane_colors.pop();
        }

        let max_lanes = active_lanes
            .len()
            .max(my_lane + 1)
            .max(edges_down.iter().map(|e| e.to_lane + 1).max().unwrap_or(1));

        rows.push(GraphRow {
            lane: my_lane,
            color_idx: my_color,
            max_lanes,
            incoming_lanes,
            pass_through_lanes,
            edges_down,
        });
    }

    rows
}

fn allocate_lane(
    active_lanes: &mut Vec<Option<String>>,
    lane_colors: &mut Vec<usize>,
    next_color: &mut usize,
    expected_oid: Option<String>,
) -> usize {
    if let Some(empty_idx) = active_lanes.iter().position(Option::is_none) {
        active_lanes[empty_idx] = expected_oid;
        lane_colors[empty_idx] = *next_color;
        *next_color = next_color.wrapping_add(1);
        empty_idx
    } else {
        let idx = active_lanes.len();
        active_lanes.push(expected_oid);
        lane_colors.push(*next_color);
        *next_color = next_color.wrapping_add(1);
        idx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_history_uses_single_lane() {
        let commits = vec![
            ("c3".to_string(), vec!["c2".to_string()]),
            ("c2".to_string(), vec!["c1".to_string()]),
            ("c1".to_string(), vec![]),
        ];
        let rows = compute_graph_layout(&commits);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.lane == 0 && r.max_lanes == 1));
    }

    #[test]
    fn merge_commit_allocates_second_lane_and_collapses() {
        let commits = vec![
            ("m".to_string(), vec!["p1".to_string(), "p2".to_string()]),
            ("p2".to_string(), vec!["base".to_string()]),
            ("p1".to_string(), vec!["base".to_string()]),
            ("base".to_string(), vec![]),
        ];
        let rows = compute_graph_layout(&commits);
        assert_eq!(rows[0].lane, 0);
        assert_eq!(rows[0].edges_down.len(), 2);
        assert_eq!(rows[1].lane, 1);
        assert_eq!(rows[2].lane, 0);
        assert_eq!(rows[3].lane, 0);
        assert_eq!(rows[3].max_lanes, 1);
    }

    #[test]
    fn root_and_side_tips_do_not_leave_dangling_lanes() {
        // `side` is a tip whose parent `a` is already tracked by lane 0; `orphan` is a root tip.
        let commits = vec![
            ("orphan".to_string(), vec![]),
            ("main".to_string(), vec!["a".to_string()]),
            ("side".to_string(), vec!["a".to_string()]),
            ("a".to_string(), vec![]),
        ];
        let rows = compute_graph_layout(&commits);
        assert!(rows[1].pass_through_lanes.is_empty(), "orphan lane leaked");
        assert!(rows[3].pass_through_lanes.is_empty(), "side lane leaked");
        assert_eq!(rows[3].max_lanes, 1);
    }

    /// Lanes never move between rows, so the lanes leaving the bottom of row N must be exactly
    /// the lanes entering the top of row N+1. Checked on pseudo-random DAGs.
    #[test]
    fn rows_connect_on_random_histories() {
        use std::collections::BTreeSet;
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move |m: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % m
        };
        for _case in 0..200 {
            let n = 2 + next(60) as usize;
            // Commit i may only have parents j > i (input is topologically ordered, newest first).
            let commits: Vec<(String, Vec<String>)> = (0..n)
                .map(|i| {
                    let mut parents = Vec::new();
                    if i + 1 < n && next(10) != 0 {
                        let span = (n - i - 1) as u64;
                        parents.push(format!("c{}", i + 1 + next(span.min(4)) as usize));
                        if next(4) == 0 {
                            let p2 = format!("c{}", i + 1 + next(span) as usize);
                            if !parents.contains(&p2) {
                                parents.push(p2);
                            }
                        }
                    }
                    (format!("c{i}"), parents)
                })
                .collect();
            let rows = compute_graph_layout(&commits);
            for w in rows.windows(2) {
                let bottom: BTreeSet<usize> = w[0]
                    .edges_down
                    .iter()
                    .map(|e| e.to_lane)
                    .chain(w[0].pass_through_lanes.iter().map(|p| p.0))
                    .collect();
                let top: BTreeSet<usize> = w[1]
                    .incoming_lanes
                    .iter()
                    .map(|p| p.0)
                    .chain(w[1].pass_through_lanes.iter().map(|p| p.0))
                    .collect();
                assert_eq!(bottom, top, "broken lane between rows in {commits:?}");
            }
            let last = rows.last().expect("rows");
            assert!(last.pass_through_lanes.is_empty() && last.edges_down.is_empty());
        }
    }
}
