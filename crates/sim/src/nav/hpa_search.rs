use bevy::prelude::*;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::nav::hpa::{
    CHUNK_CELLS, CLEAR_TIER_HEAVY, CLEAR_TIER_SMALL, ChunkData, ClearanceTier, HpaGraph,
    MacroCorridorResult, PortalNode,
};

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
    /// Reusable chunk-local BFS visited stamp (`32x32 = 1024` cells) for verifying intra-chunk
    /// connectivity around `is_forbidden` walls without heap allocation.
    local_vis: Vec<u32>,
    local_gen: u32,
    local_queue: std::collections::VecDeque<(usize, usize)>,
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
            local_vis: vec![0; CHUNK_CELLS * CHUNK_CELLS],
            local_gen: 0,
            local_queue: std::collections::VecDeque::with_capacity(128),
        }
    }

    /// Runs a zero-allocation 4-connected BFS strictly inside `chunk` from `start_cell`,
    /// avoiding cells with `clearance < min_clear` or `is_forbidden == true`.
    /// Returns the stamp ID written into `self.local_vis[ly * chunk.w + lx]` for all reachable cells.
    #[allow(clippy::too_many_arguments)]
    fn flood_chunk_respecting_forbidden(
        &mut self,
        chunk: &ChunkData,
        start_cell: (usize, usize),
        clearance: &[f32],
        cols: usize,
        min_clear: f32,
        cell_size: f32,
        hw: f32,
        hh: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> u32 {
        self.local_gen = self.local_gen.wrapping_add(1);
        if self.local_gen == 0 {
            self.local_vis.fill(0);
            self.local_gen = 1;
        }
        let stamp = self.local_gen;
        self.local_queue.clear();

        if start_cell.0 < chunk.cx0
            || start_cell.1 < chunk.cy0
            || start_cell.0 >= chunk.cx0 + chunk.w
            || start_cell.1 >= chunk.cy0 + chunk.h
        {
            return stamp;
        }
        let sx = start_cell.0 - chunk.cx0;
        let sy = start_cell.1 - chunk.cy0;
        let w = chunk.w;
        let h = chunk.h;
        self.local_vis[sy * w + sx] = stamp;
        self.local_queue.push_back((sx, sy));

        const DIRS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        while let Some((x, y)) = self.local_queue.pop_front() {
            for &(dx, dy) in &DIRS {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                    continue;
                }
                let (ux, uy) = (nx as usize, ny as usize);
                let l_idx = uy * w + ux;
                if self.local_vis[l_idx] == stamp {
                    continue;
                }
                let gx = chunk.cx0 + ux;
                let gy = chunk.cy0 + uy;
                if clearance[gy * cols + gx] < min_clear {
                    continue;
                }
                let wp = Vec2::new(gx as f32 * cell_size - hw, gy as f32 * cell_size - hh);
                if is_forbidden(wp) {
                    continue;
                }
                self.local_vis[l_idx] = stamp;
                self.local_queue.push_back((ux, uy));
            }
        }
        stamp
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
        clearance: &[f32],
        cell_cost_mul: &[u8],
        default_cost_mul: u8,
        cols: usize,
        rows: usize,
        cell_size: f32,
        map_width: f32,
        map_height: f32,
        force_hpa: bool,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
    ) -> MacroCorridorResult {
        if !self.has_built {
            return MacroCorridorResult::UseLocal;
        }
        if !self.same_global_component(start_cell, goal_cell, body_radius) {
            return MacroCorridorResult::Unreachable;
        }
        let (sqx, sqy) = self.cell_to_chunk(start_cell.0, start_cell.1);
        let (gqx, gqy) = self.cell_to_chunk(goal_cell.0, goal_cell.1);
        let tier = ClearanceTier::for_radius(body_radius);
        let req_clear = body_radius + 1.5;
        let s_cidx = self.chunk_index(sqx, sqy) as u32;
        let g_cidx = self.chunk_index(gqx, gqy) as u32;
        let s_reg = self.chunks[s_cidx as usize].region_at(start_cell.0, start_cell.1, tier);
        let g_reg = self.chunks[g_cidx as usize].region_at(goal_cell.0, goal_cell.1, tier);
        if s_reg == 0 || g_reg == 0 {
            return MacroCorridorResult::UseLocal;
        }
        if s_cidx == g_cidx && s_reg == g_reg {
            return MacroCorridorResult::UseLocal;
        }
        if !force_hpa && s_cidx != g_cidx && sqx.abs_diff(gqx) <= 1 && sqy.abs_diff(gqy) <= 1 {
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

        let sample_cost_mul = |p: Vec2| -> u32 {
            if cell_cost_mul.is_empty() || cols == 0 || rows == 0 {
                return default_cost_mul.max(10) as u32;
            }
            let cx = ((p.x + hw) / cell_size)
                .round()
                .clamp(0.0, (cols - 1) as f32) as usize;
            let cy = ((p.y + hh) / cell_size)
                .round()
                .clamp(0.0, (rows - 1) as f32) as usize;
            cell_cost_mul[cy * cols + cx].max(10) as u32
        };

        let weighted_octile = |a: Vec2, b: Vec2| -> u32 {
            let base = octile_world(a, b);
            let m = (sample_cost_mul(a.lerp(b, 0.25))
                + sample_cost_mul(a.lerp(b, 0.5))
                + sample_cost_mul(a.lerp(b, 0.75)))
                / 3;
            (base.saturating_mul(m) + 5) / 10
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
        let min_clear_tier = match tier {
            ClearanceTier::Small => CLEAR_TIER_SMALL,
            ClearanceTier::Heavy => CLEAR_TIER_HEAVY,
        }
        .min(req_clear);

        let chunk_touches_forbidden = |chunk: &ChunkData| -> bool {
            let x0 = chunk.cx0 as f32 * cell_size - hw;
            let y0 = chunk.cy0 as f32 * cell_size - hh;
            let x1 = (chunk.cx0 + chunk.w - 1) as f32 * cell_size - hw;
            let y1 = (chunk.cy0 + chunk.h - 1) as f32 * cell_size - hh;
            is_forbidden(Vec2::new(x0, y0))
                || is_forbidden(Vec2::new(x1, y0))
                || is_forbidden(Vec2::new(x0, y1))
                || is_forbidden(Vec2::new(x1, y1))
        };

        let portal_cell_in_chunk = |p: &PortalNode, cidx: u32| -> (usize, usize) {
            if p.chunk_a == cidx {
                p.cell_a
            } else {
                p.cell_b
            }
        };

        let mut best_cost: u32 = u32::MAX;
        let mut meet_portal: Option<u32> = None;

        // Seed goal-side portals (backward frontier). If the goal chunk intersects `is_forbidden`
        // (e.g. a river shallow crossing sitting just past a Hold line inside the same chunk),
        // run a fast 32x32 chunk-local BFS so portals only reachable through forbidden space are
        // never seeded!
        let g_chunk = &self.chunks[g_cidx as usize];
        let g_forb_stamp = if !g_chunk.uniformly_clear && chunk_touches_forbidden(g_chunk) {
            Some(scratch.flood_chunk_respecting_forbidden(
                g_chunk,
                goal_cell,
                clearance,
                cols,
                min_clear_tier,
                cell_size,
                hw,
                hh,
                is_forbidden,
            ))
        } else {
            None
        };
        let mut has_goal_portal = false;
        for &pid in &self.chunks[g_cidx as usize].portals {
            let p = &self.portals[pid as usize];
            if portal_matches_region(p, g_cidx, g_reg) && !is_forbidden(p.world_pos) {
                if let Some(stamp) = g_forb_stamp {
                    let pc = portal_cell_in_chunk(p, g_cidx);
                    let lx = pc.0 - g_chunk.cx0;
                    let ly = pc.1 - g_chunk.cy0;
                    if scratch.local_vis[ly * g_chunk.w + lx] != stamp {
                        continue;
                    }
                }
                let idx = pid as usize;
                scratch.goal_gen[idx] = gen_id;
                has_goal_portal = true;
                let g0 = weighted_octile(p.world_pos, goal_w)
                    .saturating_add(segment_extra(goal_w, p.world_pos));
                let h0 = octile_world(start_w, p.world_pos);
                scratch.bwd_gen[idx] = gen_id;
                scratch.bwd_g[idx] = g0;
                scratch.bwd_parent[idx] = u32::MAX;
                scratch.bwd_open.push(PortalOpenNode {
                    f_cost: g0.saturating_add(h0),
                    g_cost: g0,
                    portal_id: pid,
                });
            }
        }
        if !has_goal_portal {
            return MacroCorridorResult::Unreachable;
        }

        // Seed start-side portals (forward frontier), verifying chunk-local reachability when
        // starting in friendly space inside an obstacle chunk intersecting `is_forbidden`.
        let s_chunk = &self.chunks[s_cidx as usize];
        let s_forb_stamp =
            if !start_forb && !s_chunk.uniformly_clear && chunk_touches_forbidden(s_chunk) {
                Some(scratch.flood_chunk_respecting_forbidden(
                    s_chunk,
                    start_cell,
                    clearance,
                    cols,
                    min_clear_tier,
                    cell_size,
                    hw,
                    hh,
                    is_forbidden,
                ))
            } else {
                None
            };
        for &pid in &self.chunks[s_cidx as usize].portals {
            let p = &self.portals[pid as usize];
            if !portal_matches_region(p, s_cidx, s_reg) {
                continue;
            }
            let p_forb = is_forbidden(p.world_pos);
            if p_forb && !allow_retreat_step(start_w, p.world_pos) {
                // A portal's `world_pos` is the midpoint of a 16-cell (320px) border span; when
                // starting in forbidden space near a chunk corner, the midpoint may sit off-axis
                // from the retreat normal even though crossing that same border directly from
                // `start_w` is a valid retreat step.
                let border_proj = if p.cell_a.1 == p.cell_b.1 {
                    Vec2::new(p.world_pos.x, start_w.y)
                } else {
                    Vec2::new(start_w.x, p.world_pos.y)
                };
                if !(start_forb && allow_retreat_step(start_w, border_proj)) {
                    continue;
                }
            }
            if let Some(stamp) = s_forb_stamp {
                let pc = portal_cell_in_chunk(p, s_cidx);
                let lx = pc.0 - s_chunk.cx0;
                let ly = pc.1 - s_chunk.cy0;
                if scratch.local_vis[ly * s_chunk.w + lx] != stamp {
                    continue;
                }
            }
            let idx = pid as usize;
            let g0 = weighted_octile(start_w, p.world_pos).saturating_add(if p_forb {
                250
            } else {
                segment_extra(start_w, p.world_pos)
            });
            let h0 = octile_world(p.world_pos, goal_w);
            scratch.fwd_gen[idx] = gen_id;
            scratch.fwd_g[idx] = g0;
            scratch.fwd_parent[idx] = u32::MAX;
            if scratch.bwd_gen[idx] == gen_id {
                let cand = g0.saturating_add(scratch.bwd_g[idx]);
                if cand < best_cost {
                    best_cost = cand;
                    meet_portal = Some(pid);
                }
            }
            scratch.fwd_open.push(PortalOpenNode {
                f_cost: g0.saturating_add(h0),
                g_cost: g0,
                portal_id: pid,
            });
        }
        if scratch.fwd_open.is_empty() {
            return MacroCorridorResult::Unreachable;
        }

        // Use bidirectional search whenever starting in friendly space (99.9% of queries):
        // if either `start` or `goal` is inside a sealed pocket or behind a Hold line, the smaller
        // frontier empties in ~1-10 steps (< 0.005ms) instead of flooding the entire map!
        // Terminate only once both frontiers' minimum admissible `f_cost >= best_cost` so we
        // always find the true lowest-cost corridor around lakes and enemy territory.
        let use_bidirectional = !start_forb;

        while !scratch.fwd_open.is_empty() && (!use_bidirectional || !scratch.bwd_open.is_empty()) {
            let min_fwd_f = scratch
                .fwd_open
                .peek()
                .map(|n| n.f_cost)
                .unwrap_or(u32::MAX);
            let min_bwd_f = if use_bidirectional {
                scratch
                    .bwd_open
                    .peek()
                    .map(|n| n.f_cost)
                    .unwrap_or(u32::MAX)
            } else {
                u32::MAX
            };
            if min_fwd_f >= best_cost && min_bwd_f >= best_cost {
                break;
            }

            // 1. Expand 1 step from the forward frontier
            if min_fwd_f < best_cost
                && let Some(cur) = scratch.fwd_open.pop()
            {
                let pid = cur.portal_id as usize;
                if scratch.fwd_gen[pid] != gen_id || cur.g_cost > scratch.fwd_g[pid] {
                    continue;
                }
                if scratch.bwd_gen[pid] == gen_id {
                    let cand = cur.g_cost.saturating_add(scratch.bwd_g[pid]);
                    if cand < best_cost {
                        best_cost = cand;
                        meet_portal = Some(cur.portal_id);
                    }
                    if !use_bidirectional {
                        continue;
                    }
                }
                let cur_p = &self.portals[pid];
                let cur_w = cur_p.world_pos;
                let cur_forb = is_forbidden(cur_w);
                let mut verified_chunk: Option<(u32, u32)> = None;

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
                    if next_forb && !allow_retreat_step(cur_w, tp.world_pos) {
                        continue;
                    }
                    // When both portals are in friendly space inside an obstacle chunk touching
                    // `is_forbidden`, verify the intra-chunk path doesn't sneak through a hostile
                    // crossing inside that chunk!
                    let ec = &self.chunks[edge.chunk_idx as usize];
                    if !cur_forb && !next_forb && !ec.uniformly_clear && chunk_touches_forbidden(ec)
                    {
                        let stamp = match verified_chunk {
                            Some((vc, st)) if vc == edge.chunk_idx => st,
                            _ => {
                                let from_cell = portal_cell_in_chunk(cur_p, edge.chunk_idx);
                                let st = scratch.flood_chunk_respecting_forbidden(
                                    ec,
                                    from_cell,
                                    clearance,
                                    cols,
                                    min_clear_tier,
                                    cell_size,
                                    hw,
                                    hh,
                                    is_forbidden,
                                );
                                verified_chunk = Some((edge.chunk_idx, st));
                                st
                            }
                        };
                        let tc = portal_cell_in_chunk(tp, edge.chunk_idx);
                        let lx = tc.0 - ec.cx0;
                        let ly = tc.1 - ec.cy0;
                        if scratch.local_vis[ly * ec.w + lx] != stamp {
                            continue;
                        }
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
                    let prev_g = if scratch.fwd_gen[tid] == gen_id {
                        scratch.fwd_g[tid]
                    } else {
                        u32::MAX
                    };
                    if ng < prev_g {
                        scratch.fwd_gen[tid] = gen_id;
                        scratch.fwd_g[tid] = ng;
                        scratch.fwd_parent[tid] = cur.portal_id;
                        if scratch.bwd_gen[tid] == gen_id {
                            let cand = ng.saturating_add(scratch.bwd_g[tid]);
                            if cand < best_cost {
                                best_cost = cand;
                                meet_portal = Some(edge.target);
                            }
                        }
                        let h = octile_world(tp.world_pos, goal_w);
                        let nf = ng.saturating_add(h);
                        if nf < best_cost {
                            scratch.fwd_open.push(PortalOpenNode {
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
            let min_bwd_f = scratch
                .bwd_open
                .peek()
                .map(|n| n.f_cost)
                .unwrap_or(u32::MAX);
            if min_bwd_f < best_cost
                && let Some(cur) = scratch.bwd_open.pop()
            {
                let pid = cur.portal_id as usize;
                if scratch.bwd_gen[pid] != gen_id || cur.g_cost > scratch.bwd_g[pid] {
                    continue;
                }
                if scratch.fwd_gen[pid] == gen_id {
                    let cand = scratch.fwd_g[pid].saturating_add(cur.g_cost);
                    if cand < best_cost {
                        best_cost = cand;
                        meet_portal = Some(cur.portal_id);
                    }
                }
                let cur_p = &self.portals[pid];
                let cur_w = cur_p.world_pos;
                let mut verified_chunk: Option<(u32, u32)> = None;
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
                    let ec = &self.chunks[edge.chunk_idx as usize];
                    if !ec.uniformly_clear && chunk_touches_forbidden(ec) {
                        let stamp = match verified_chunk {
                            Some((vc, st)) if vc == edge.chunk_idx => st,
                            _ => {
                                let from_cell = portal_cell_in_chunk(cur_p, edge.chunk_idx);
                                let st = scratch.flood_chunk_respecting_forbidden(
                                    ec,
                                    from_cell,
                                    clearance,
                                    cols,
                                    min_clear_tier,
                                    cell_size,
                                    hw,
                                    hh,
                                    is_forbidden,
                                );
                                verified_chunk = Some((edge.chunk_idx, st));
                                st
                            }
                        };
                        let tc = portal_cell_in_chunk(tp, edge.chunk_idx);
                        let lx = tc.0 - ec.cx0;
                        let ly = tc.1 - ec.cy0;
                        if scratch.local_vis[ly * ec.w + lx] != stamp {
                            continue;
                        }
                    }
                    let extra = segment_extra(tp.world_pos, cur_w);
                    let ng = cur.g_cost.saturating_add(step).saturating_add(extra);
                    if ng >= best_cost {
                        continue;
                    }
                    let prev_g = if scratch.bwd_gen[tid] == gen_id {
                        scratch.bwd_g[tid]
                    } else {
                        u32::MAX
                    };
                    if ng < prev_g {
                        scratch.bwd_gen[tid] = gen_id;
                        scratch.bwd_g[tid] = ng;
                        scratch.bwd_parent[tid] = cur.portal_id;
                        if scratch.fwd_gen[tid] == gen_id {
                            let cand = scratch.fwd_g[tid].saturating_add(ng);
                            if cand < best_cost {
                                best_cost = cand;
                                meet_portal = Some(edge.target);
                            }
                        }
                        let h = octile_world(start_w, tp.world_pos);
                        let nf = ng.saturating_add(h);
                        if nf < best_cost {
                            scratch.bwd_open.push(PortalOpenNode {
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
        while cur != u32::MAX && scratch.fwd_gen[cur as usize] == gen_id {
            chain.push(self.portals[cur as usize].world_pos);
            cur = scratch.fwd_parent[cur as usize];
        }
        chain.reverse();

        if use_bidirectional && scratch.bwd_gen[meet as usize] == gen_id {
            let mut next = scratch.bwd_parent[meet as usize];
            while next != u32::MAX && scratch.bwd_gen[next as usize] == gen_id {
                chain.push(self.portals[next as usize].world_pos);
                next = scratch.bwd_parent[next as usize];
            }
        }
        MacroCorridorResult::Portals(chain)
    }
}
