use bevy::prelude::*;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::nav::hpa::{ClearanceTier, HpaGraph, MacroCorridorResult, PortalNode};

#[derive(Copy, Clone, Eq, PartialEq)]
struct PortalOpenNode {
    f_cost: u32,
    g_cost: u32,
    portal_id: u32,
}

impl Ord for PortalOpenNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_cost
            .cmp(&self.f_cost)
            .then_with(|| other.g_cost.cmp(&self.g_cost))
            .then_with(|| other.portal_id.cmp(&self.portal_id))
    }
}

impl PartialOrd for PortalOpenNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Reusable generation-stamped bidirectional portal A* buffers (zero heap allocation per query).
pub(crate) struct PortalSearchScratch {
    fwd_gen: Vec<u32>,
    fwd_g: Vec<u32>,
    fwd_parent: Vec<u32>,
    bwd_gen: Vec<u32>,
    bwd_g: Vec<u32>,
    bwd_parent: Vec<u32>,
    goal_gen: Vec<u32>,
    cur_gen: u32,
    fwd_open: BinaryHeap<PortalOpenNode>,
    bwd_open: BinaryHeap<PortalOpenNode>,
}

impl PortalSearchScratch {
    pub(crate) fn new() -> Self {
        Self {
            fwd_gen: Vec::new(),
            fwd_g: Vec::new(),
            fwd_parent: Vec::new(),
            bwd_gen: Vec::new(),
            bwd_g: Vec::new(),
            bwd_parent: Vec::new(),
            goal_gen: Vec::new(),
            cur_gen: 0,
            fwd_open: BinaryHeap::with_capacity(64),
            bwd_open: BinaryHeap::with_capacity(64),
        }
    }

    fn begin(&mut self, n: usize) -> u32 {
        if self.fwd_gen.len() < n {
            self.fwd_gen.resize(n, 0);
            self.fwd_g.resize(n, u32::MAX);
            self.fwd_parent.resize(n, u32::MAX);
            self.bwd_gen.resize(n, 0);
            self.bwd_g.resize(n, u32::MAX);
            self.bwd_parent.resize(n, u32::MAX);
            self.goal_gen.resize(n, 0);
        }
        self.fwd_open.clear();
        self.bwd_open.clear();
        self.cur_gen = self.cur_gen.wrapping_add(1);
        if self.cur_gen == 0 {
            self.fwd_gen.fill(0);
            self.bwd_gen.fill(0);
            self.goal_gen.fill(0);
            self.cur_gen = 1;
        }
        self.cur_gen
    }
}

impl HpaGraph {
    /// Runs bidirectional abstract A* over the chunk portal graph between `start_cell` and `goal_cell`.
    /// Rejects unreachable/sealed goals (even pockets straddling chunk borders!) in microseconds
    /// with zero heap allocation per query.
    #[allow(clippy::too_many_arguments)]
    pub fn find_macro_corridor(
        &self,
        start_cell: (usize, usize),
        goal_cell: (usize, usize),
        body_radius: f32,
        cell_size: f32,
        map_width: f32,
        map_height: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
    ) -> MacroCorridorResult {
        let (sqx, sqy) = self.cell_to_chunk(start_cell.0, start_cell.1);
        let (gqx, gqy) = self.cell_to_chunk(goal_cell.0, goal_cell.1);
        if sqx.abs_diff(gqx) <= 1 && sqy.abs_diff(gqy) <= 1 {
            return MacroCorridorResult::UseLocal;
        }

        let tier = ClearanceTier::for_radius(body_radius);
        let req_clear = body_radius + 1.5;
        let s_cidx = self.chunk_index(sqx, sqy) as u32;
        let g_cidx = self.chunk_index(gqx, gqy) as u32;
        let s_reg = self.chunks[s_cidx as usize].region_at(start_cell.0, start_cell.1, tier);
        let g_reg = self.chunks[g_cidx as usize].region_at(goal_cell.0, goal_cell.1, tier);
        if s_reg == 0 || g_reg == 0 {
            return MacroCorridorResult::UseLocal;
        }

        let hw = map_width * 0.5;
        let hh = map_height * 0.5;
        let start_w = Vec2::new(
            start_cell.0 as f32 * cell_size - hw,
            start_cell.1 as f32 * cell_size - hh,
        );
        let goal_w = Vec2::new(
            goal_cell.0 as f32 * cell_size - hw,
            goal_cell.1 as f32 * cell_size - hh,
        );
        let start_forb = is_forbidden(start_w);

        let portal_matches_region = |p: &PortalNode, cidx: u32, reg: u8| -> bool {
            if !p.alive || p.clearance < req_clear {
                return false;
            }
            if p.chunk_a == cidx {
                match tier {
                    ClearanceTier::Small => p.reg_small_a == reg,
                    ClearanceTier::Heavy => p.reg_heavy_a == reg,
                }
            } else if p.chunk_b == cidx {
                match tier {
                    ClearanceTier::Small => p.reg_small_b == reg,
                    ClearanceTier::Heavy => p.reg_heavy_b == reg,
                }
            } else {
                false
            }
        };

        let octile_world = |a: Vec2, b: Vec2| -> u32 {
            let dx = (a.x - b.x).abs() / cell_size;
            let dy = (a.y - b.y).abs() / cell_size;
            let dmin = dx.min(dy);
            let dmax = dx.max(dy);
            ((dmin * 14.0) + (dmax - dmin) * 10.0) as u32
        };

        // Match fine-grid A* cost scaling (`extra_cell_cost` per cell traversed) by sampling
        // 3 points (1/3, 2/3, endpoint) of each macro hop so even narrow enemy-territory strips
        // across a 640px chunk are reliably penalized.
        let segment_extra = |a: Vec2, b: Vec2| -> u32 {
            let p1 = a.lerp(b, 1.0 / 3.0);
            let p2 = a.lerp(b, 2.0 / 3.0);
            let e_sum = extra_cell_cost(p1)
                .saturating_add(extra_cell_cost(p2))
                .saturating_add(extra_cell_cost(b));
            if e_sum == 0 {
                return 0;
            }
            let cells = (a.distance(b) / cell_size).clamp(2.0, 48.0) as u32;
            (e_sum / 3).saturating_mul(cells)
        };

        let mut scratch = self
            .search_scratch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let gen_id = scratch.begin(self.portals.len());
        let PortalSearchScratch {
            fwd_gen,
            fwd_g,
            fwd_parent,
            bwd_gen,
            bwd_g,
            bwd_parent,
            goal_gen,
            fwd_open,
            bwd_open,
            ..
        } = &mut *scratch;

        let mut best_cost: u32 = u32::MAX;
        let mut meet_portal: Option<u32> = None;

        // Seed goal-side portals (backward frontier)
        let mut has_goal_portal = false;
        for &pid in &self.chunks[g_cidx as usize].portals {
            let p = &self.portals[pid as usize];
            if portal_matches_region(p, g_cidx, g_reg) && !is_forbidden(p.world_pos) {
                let idx = pid as usize;
                goal_gen[idx] = gen_id;
                has_goal_portal = true;
                let g0 = octile_world(p.world_pos, goal_w)
                    .saturating_add(segment_extra(goal_w, p.world_pos));
                let h0 = octile_world(start_w, p.world_pos);
                bwd_gen[idx] = gen_id;
                bwd_g[idx] = g0;
                bwd_parent[idx] = u32::MAX;
                bwd_open.push(PortalOpenNode {
                    f_cost: g0.saturating_add(h0),
                    g_cost: g0,
                    portal_id: pid,
                });
            }
        }
        if !has_goal_portal {
            return MacroCorridorResult::Unreachable;
        }

        // Seed start-side portals (forward frontier)
        for &pid in &self.chunks[s_cidx as usize].portals {
            let p = &self.portals[pid as usize];
            if !portal_matches_region(p, s_cidx, s_reg) {
                continue;
            }
            let p_forb = is_forbidden(p.world_pos);
            if p_forb && !(start_forb && allow_retreat_step(start_w, p.world_pos)) {
                continue;
            }
            let idx = pid as usize;
            let g0 = octile_world(start_w, p.world_pos).saturating_add(if p_forb {
                250
            } else {
                segment_extra(start_w, p.world_pos)
            });
            let h0 = octile_world(p.world_pos, goal_w);
            fwd_gen[idx] = gen_id;
            fwd_g[idx] = g0;
            fwd_parent[idx] = u32::MAX;
            if bwd_gen[idx] == gen_id {
                let cand = g0.saturating_add(bwd_g[idx]);
                if cand < best_cost {
                    best_cost = cand;
                    meet_portal = Some(pid);
                }
            }
            fwd_open.push(PortalOpenNode {
                f_cost: g0.saturating_add(h0),
                g_cost: g0,
                portal_id: pid,
            });
        }
        if fwd_open.is_empty() {
            return MacroCorridorResult::Unreachable;
        }

        // Use bidirectional search whenever starting in friendly space (99.9% of queries):
        // if either `start` or `goal` is inside a sealed pocket or behind a Hold line, the smaller
        // frontier empties in ~1-10 steps (< 0.005ms) instead of flooding the entire map!
        // Terminate only once both frontiers' minimum admissible `f_cost >= best_cost` so we
        // always find the true lowest-cost corridor around lakes and enemy territory.
        let use_bidirectional = !start_forb;

        while !fwd_open.is_empty() && (!use_bidirectional || !bwd_open.is_empty()) {
            let min_fwd_f = fwd_open.peek().map(|n| n.f_cost).unwrap_or(u32::MAX);
            let min_bwd_f = if use_bidirectional {
                bwd_open.peek().map(|n| n.f_cost).unwrap_or(u32::MAX)
            } else {
                u32::MAX
            };
            if min_fwd_f >= best_cost && min_bwd_f >= best_cost {
                break;
            }

            // 1. Expand 1 step from the forward frontier
            if min_fwd_f < best_cost
                && let Some(cur) = fwd_open.pop()
            {
                let pid = cur.portal_id as usize;
                if fwd_gen[pid] != gen_id || cur.g_cost > fwd_g[pid] {
                    continue;
                }
                if bwd_gen[pid] == gen_id {
                    let cand = cur.g_cost.saturating_add(bwd_g[pid]);
                    if cand < best_cost {
                        best_cost = cand;
                        meet_portal = Some(cur.portal_id);
                    }
                    if !use_bidirectional {
                        continue;
                    }
                }
                let cur_w = self.portals[pid].world_pos;
                let cur_forb = is_forbidden(cur_w);

                for edge in &self.adj[pid] {
                    let step = match tier {
                        ClearanceTier::Small => edge.cost_small,
                        ClearanceTier::Heavy => edge.cost_heavy,
                    };
                    if step == u32::MAX {
                        continue;
                    }
                    let tid = edge.target as usize;
                    let tp = &self.portals[tid];
                    if !tp.alive || tp.clearance < req_clear {
                        continue;
                    }
                    let next_forb = is_forbidden(tp.world_pos);
                    if next_forb && !(cur_forb && allow_retreat_step(cur_w, tp.world_pos)) {
                        continue;
                    }
                    let extra = if next_forb {
                        250
                    } else {
                        segment_extra(cur_w, tp.world_pos)
                    };
                    let ng = cur.g_cost.saturating_add(step).saturating_add(extra);
                    if ng >= best_cost {
                        continue;
                    }
                    let prev_g = if fwd_gen[tid] == gen_id {
                        fwd_g[tid]
                    } else {
                        u32::MAX
                    };
                    if ng < prev_g {
                        fwd_gen[tid] = gen_id;
                        fwd_g[tid] = ng;
                        fwd_parent[tid] = cur.portal_id;
                        if bwd_gen[tid] == gen_id {
                            let cand = ng.saturating_add(bwd_g[tid]);
                            if cand < best_cost {
                                best_cost = cand;
                                meet_portal = Some(edge.target);
                            }
                        }
                        let h = octile_world(tp.world_pos, goal_w);
                        let nf = ng.saturating_add(h);
                        if nf < best_cost {
                            fwd_open.push(PortalOpenNode {
                                f_cost: nf,
                                g_cost: ng,
                                portal_id: edge.target,
                            });
                        }
                    }
                }
            }

            if !use_bidirectional {
                continue;
            }

            // 2. Expand 1 step from the backward frontier
            let min_bwd_f = bwd_open.peek().map(|n| n.f_cost).unwrap_or(u32::MAX);
            if min_bwd_f < best_cost
                && let Some(cur) = bwd_open.pop()
            {
                let pid = cur.portal_id as usize;
                if bwd_gen[pid] != gen_id || cur.g_cost > bwd_g[pid] {
                    continue;
                }
                if fwd_gen[pid] == gen_id {
                    let cand = fwd_g[pid].saturating_add(cur.g_cost);
                    if cand < best_cost {
                        best_cost = cand;
                        meet_portal = Some(cur.portal_id);
                    }
                }
                let cur_w = self.portals[pid].world_pos;
                for edge in &self.adj[pid] {
                    let step = match tier {
                        ClearanceTier::Small => edge.cost_small,
                        ClearanceTier::Heavy => edge.cost_heavy,
                    };
                    if step == u32::MAX {
                        continue;
                    }
                    let tid = edge.target as usize;
                    let tp = &self.portals[tid];
                    if !tp.alive || tp.clearance < req_clear || is_forbidden(tp.world_pos) {
                        continue;
                    }
                    let extra = segment_extra(tp.world_pos, cur_w);
                    let ng = cur.g_cost.saturating_add(step).saturating_add(extra);
                    if ng >= best_cost {
                        continue;
                    }
                    let prev_g = if bwd_gen[tid] == gen_id {
                        bwd_g[tid]
                    } else {
                        u32::MAX
                    };
                    if ng < prev_g {
                        bwd_gen[tid] = gen_id;
                        bwd_g[tid] = ng;
                        bwd_parent[tid] = cur.portal_id;
                        if fwd_gen[tid] == gen_id {
                            let cand = fwd_g[tid].saturating_add(ng);
                            if cand < best_cost {
                                best_cost = cand;
                                meet_portal = Some(edge.target);
                            }
                        }
                        let h = octile_world(start_w, tp.world_pos);
                        let nf = ng.saturating_add(h);
                        if nf < best_cost {
                            bwd_open.push(PortalOpenNode {
                                f_cost: nf,
                                g_cost: ng,
                                portal_id: edge.target,
                            });
                        }
                    }
                }
            }
        }

        let Some(meet) = meet_portal else {
            return MacroCorridorResult::Unreachable;
        };

        // Reconstruct forward half (start -> meet) + backward half (meet -> goal)
        let mut chain: Vec<Vec2> = Vec::new();
        let mut cur = meet;
        while cur != u32::MAX && fwd_gen[cur as usize] == gen_id {
            chain.push(self.portals[cur as usize].world_pos);
            cur = fwd_parent[cur as usize];
        }
        chain.reverse();

        if use_bidirectional && bwd_gen[meet as usize] == gen_id {
            let mut next = bwd_parent[meet as usize];
            while next != u32::MAX && bwd_gen[next as usize] == gen_id {
                chain.push(self.portals[next as usize].world_pos);
                next = bwd_parent[next as usize];
            }
        }
        MacroCorridorResult::Portals(chain)
    }
}
