use bevy::prelude::*;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use crate::nav::grid::NavGrid;
use crate::nav::hpa::{ClearanceTier, MacroCorridorResult};

#[derive(Copy, Clone, Eq, PartialEq)]
struct AStarNode {
    f_cost: u32,
    g_cost: u32,
    local_idx: usize,
}

impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_cost
            .cmp(&self.f_cost)
            .then_with(|| other.g_cost.cmp(&self.g_cost))
            .then_with(|| other.local_idx.cmp(&self.local_idx))
    }
}

impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Reusable generation-stamped windowed A* scratch buffers.
/// Indexed relative to the active search window `(win_w * win_h)` so local searches (~4,096 cells)
/// stay hot inside L1/L2 CPU cache regardless of total map size (`10k`, `20k`, or `30k+`).
pub(crate) struct WindowedAStarScratch {
    g_scores: Vec<u32>,
    came_from: Vec<usize>,
    visited_gen: Vec<u32>,
    current_gen: u32,
    open: BinaryHeap<AStarNode>,
}

impl WindowedAStarScratch {
    pub(crate) fn new() -> Self {
        Self {
            g_scores: Vec::new(),
            came_from: Vec::new(),
            visited_gen: Vec::new(),
            current_gen: 0,
            open: BinaryHeap::with_capacity(512),
        }
    }

    fn begin_search(&mut self, win_cells: usize) -> u32 {
        if self.visited_gen.len() < win_cells {
            self.g_scores.resize(win_cells, u32::MAX);
            self.came_from.resize(win_cells, usize::MAX);
            self.visited_gen.resize(win_cells, 0);
        }
        self.open.clear();
        self.current_gen = self.current_gen.wrapping_add(1);
        if self.current_gen == 0 {
            self.visited_gen.fill(0);
            self.current_gen = 1;
        }
        self.current_gen
    }
}

/// Cache key for shared HPA* macro corridors (e.g. all 27 drones in a Battle Group marching
/// from the same `(start_chunk, start_region)` to the same `(goal_chunk, goal_region)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CorridorKey {
    pub start_chunk: u32,
    pub start_reg: u8,
    pub goal_chunk: u32,
    pub goal_reg: u8,
    pub tier: u8,
    pub constraint_hash: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedCorridor {
    pub reachable: bool,
    pub portals: Vec<Vec2>,
}

pub(crate) struct CorridorCache {
    nav_version: u64,
    entries: HashMap<CorridorKey, CachedCorridor>,
    pub hits: u64,
    pub misses: u64,
}

impl CorridorCache {
    pub(crate) fn new() -> Self {
        Self {
            nav_version: 0,
            entries: HashMap::with_capacity(128),
            hits: 0,
            misses: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn get(&mut self, nav_version: u64, key: &CorridorKey) -> Option<CachedCorridor> {
        if self.nav_version != nav_version {
            self.entries.clear();
            self.nav_version = nav_version;
            return None;
        }
        if let Some(v) = self.entries.get(key) {
            self.hits += 1;
            Some(v.clone())
        } else {
            self.misses += 1;
            None
        }
    }

    pub(crate) fn insert(&mut self, nav_version: u64, key: CorridorKey, val: CachedCorridor) {
        if self.nav_version != nav_version {
            self.entries.clear();
            self.nav_version = nav_version;
        }
        if self.entries.len() >= 1024 {
            self.entries.clear();
        }
        self.entries.insert(key, val);
    }
}

impl NavGrid {
    /// Fine-grid A* restricted to an optional cell AABB `window = (min_cx, max_cx, min_cy, max_cy)`.
    /// Returns `(smoothed_waypoints, expanded_nodes, reached_goal)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn find_path_windowed(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
        max_expansions: usize,
        window: Option<(usize, usize, usize, usize)>,
    ) -> (VecDeque<Vec2>, usize, bool) {
        let mut result = VecDeque::new();
        let skip_los_for_road = self.road_tile_count > 0
            && start_world.distance_squared(goal_world) > 100.0 * 100.0
            && self.has_road_near_segment(start_world, goal_world, 1)
            && !self.segment_mostly_on_road(start_world, goal_world);
        if !skip_los_for_road
            && self.line_of_sight_clear_filtered(start_world, goal_world, body_radius, &|p| {
                is_forbidden(p)
                    || (p.distance_squared(start_world) > 28.0 * 28.0 && extra_cell_cost(p) > 0)
            })
        {
            result.push_back(goal_world);
            return (result, 0, true);
        }

        let (scx, scy) = self.world_to_cell(start_world);
        let (gcx, gcy) = self.world_to_cell(goal_world);

        let Some(start) = self.nearest_reachable_start_cell(start_world, body_radius) else {
            result.push_back(goal_world);
            return (result, 0, false);
        };
        let retreating_through_forb = is_forbidden(start_world) && is_forbidden(goal_world);
        let goal_opt = if retreating_through_forb {
            self.nearest_free_cell_filtered(gcx, gcy, body_radius, Some(start_world), &|_| false)
        } else {
            self.nearest_free_cell_filtered(gcx, gcy, body_radius, Some(start_world), is_forbidden)
        };
        let Some(goal) = goal_opt else {
            result.push_back(goal_world);
            return (result, 0, false);
        };
        if start == goal {
            result.push_back(self.cell_to_world(goal.0, goal.1));
            return (result, 0, true);
        }

        let (min_cx, max_cx, min_cy, max_cy) = match window {
            Some((x0, x1, y0, y1)) => (
                x0.min(start.0).min(goal.0),
                x1.max(start.0).max(goal.0).min(self.cols - 1),
                y0.min(start.1).min(goal.1),
                y1.max(start.1).max(goal.1).min(self.rows - 1),
            ),
            None => (0, self.cols - 1, 0, self.rows - 1),
        };
        let win_w = max_cx - min_cx + 1;
        let win_h = max_cy - min_cy + 1;
        let win_cells = win_w * win_h;

        let to_local = |cx: usize, cy: usize| -> usize { (cy - min_cy) * win_w + (cx - min_cx) };
        let start_l = to_local(start.0, start.1);
        let goal_l = to_local(goal.0, goal.1);

        let heuristic = |cx: usize, cy: usize| -> u32 {
            let dx = cx.abs_diff(goal.0) as u32;
            let dy = cy.abs_diff(goal.1) as u32;
            let diag = dx.min(dy);
            let straight = dx.max(dy) - diag;
            diag * 14 + straight * 10
        };

        let mut scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let gen_id = scratch.begin_search(win_cells);
        let WindowedAStarScratch {
            g_scores,
            came_from,
            visited_gen,
            open,
            ..
        } = &mut *scratch;

        visited_gen[start_l] = gen_id;
        g_scores[start_l] = 0;
        came_from[start_l] = usize::MAX;
        open.push(AStarNode {
            f_cost: heuristic(start.0, start.1),
            g_cost: 0,
            local_idx: start_l,
        });

        const DIRS: [(isize, isize, u32); 8] = [
            (1, 0, 10),
            (-1, 0, 10),
            (0, 1, 10),
            (0, -1, 10),
            (1, 1, 14),
            (1, -1, 14),
            (-1, 1, 14),
            (-1, -1, 14),
        ];

        let mut expanded = 0usize;
        let limit = max_expansions.max(1);
        let mut found = false;
        let mut best_l = start_l;
        let mut best_h = heuristic(start.0, start.1);
        let mut best_g = 0u32;

        while let Some(cur) = open.pop() {
            if cur.local_idx == goal_l {
                found = true;
                break;
            }
            if visited_gen[cur.local_idx] == gen_id && cur.g_cost > g_scores[cur.local_idx] {
                continue;
            }
            let cx = min_cx + (cur.local_idx % win_w);
            let cy = min_cy + (cur.local_idx / win_w);
            let cur_w = self.cell_to_world(cx, cy);
            let cur_forbidden = is_forbidden(cur_w);
            let ch = heuristic(cx, cy);
            if !cur_forbidden && (ch < best_h || (ch == best_h && cur.g_cost < best_g)) {
                best_h = ch;
                best_g = cur.g_cost;
                best_l = cur.local_idx;
            }
            expanded += 1;
            if expanded >= limit {
                break;
            }

            for &(dx, dy, step_cost) in &DIRS {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx < min_cx as isize
                    || ny < min_cy as isize
                    || nx > max_cx as isize
                    || ny > max_cy as isize
                {
                    continue;
                }
                let (ux, uy) = (nx as usize, ny as usize);
                if !self.is_passable(ux, uy, body_radius) {
                    continue;
                }
                let next_w = self.cell_to_world(ux, uy);
                let next_forbidden = is_forbidden(next_w);
                let retreat_ok = allow_retreat_step(cur_w, next_w);
                if next_forbidden && !retreat_ok {
                    continue;
                }
                if dx != 0 && dy != 0 {
                    let s1_ok = self.is_passable(ux, cy, body_radius)
                        && (cur_forbidden
                            || retreat_ok
                            || !is_forbidden(self.cell_to_world(ux, cy)));
                    let s2_ok = self.is_passable(cx, uy, body_radius)
                        && (cur_forbidden
                            || retreat_ok
                            || !is_forbidden(self.cell_to_world(cx, uy)));
                    if !s1_ok || !s2_ok {
                        continue;
                    }
                }
                let g_idx = uy * self.cols + ux;
                let terrain_step = (step_cost * self.cell_cost_mul[g_idx] as u32) / 10;
                let wall_penalty = if self.clearance[g_idx] < body_radius + 10.0 {
                    4
                } else {
                    0
                };
                let hostile_penalty = if next_forbidden {
                    if cur_forbidden { 6 } else { 25 }
                } else {
                    0
                };
                let transit_penalty = if next_forbidden {
                    0
                } else {
                    extra_cell_cost(next_w)
                };
                let ng =
                    cur.g_cost + terrain_step + wall_penalty + hostile_penalty + transit_penalty;
                let n_l = to_local(ux, uy);
                let prev_g = if visited_gen[n_l] == gen_id {
                    g_scores[n_l]
                } else {
                    u32::MAX
                };
                if ng < prev_g {
                    visited_gen[n_l] = gen_id;
                    g_scores[n_l] = ng;
                    came_from[n_l] = cur.local_idx;
                    let h = heuristic(ux, uy);
                    open.push(AStarNode {
                        f_cost: ng + h + (h >> 2),
                        g_cost: ng,
                        local_idx: n_l,
                    });
                }
            }
        }

        let target_l = if found {
            goal_l
        } else if best_l != start_l {
            best_l
        } else {
            result.push_back(self.cell_to_world(goal.0, goal.1));
            return (result, expanded, false);
        };

        let mut raw: Vec<Vec2> = Vec::new();
        let mut cur = target_l;
        while cur != start_l && cur != usize::MAX && visited_gen[cur] == gen_id {
            let cx = min_cx + (cur % win_w);
            let cy = min_cy + (cur / win_w);
            raw.push(self.cell_to_world(cx, cy));
            cur = came_from[cur];
        }
        drop(scratch);
        let escaped_start = start != (scx, scy);
        if escaped_start {
            raw.push(self.cell_to_world(start.0, start.1));
        }
        raw.reverse();

        if raw.len() <= 2 {
            for p in raw {
                result.push_back(p);
            }
            return (result, expanded, found);
        }

        let mut anchor = start_world;
        let mut i = 0;
        if escaped_start {
            result.push_back(raw[0]);
            anchor = raw[0];
            i = 1;
        }
        while i < raw.len() {
            let mut farthest = i;
            let anchor_penalized = extra_cell_cost(anchor) > 0;
            let anchor_on_road = self.road_tile_count > 0 && self.is_road_at(anchor);
            let mut saw_road = anchor_on_road;
            for (j, &cand) in raw.iter().enumerate().skip(i + 1) {
                if self.road_tile_count > 0 && self.is_road_at(raw[j - 1]) {
                    saw_road = true;
                }
                let cand_on_road = self.road_tile_count > 0 && self.is_road_at(cand);
                // Preserve road entry & exit waypoints so LOS smoothing never collapses an A* road
                // detour back into a straight shortcut over slower off-road terrain.
                if saw_road && (!anchor_on_road || !cand_on_road) {
                    break;
                }
                let avoid_transit = !anchor_penalized && extra_cell_cost(cand) == 0;
                let keep_on_road = anchor_on_road && cand_on_road;
                if self.line_of_sight_clear_filtered(anchor, cand, body_radius, &|p| {
                    is_forbidden(p)
                        || (avoid_transit && extra_cell_cost(p) > 0)
                        || (keep_on_road && !self.is_road_at(p))
                }) {
                    farthest = j;
                } else {
                    break;
                }
            }
            let wp = raw[farthest];
            result.push_back(wp);
            anchor = wp;
            i = farthest + 1;
        }

        (result, expanded, found)
    }

    /// Queries the HPA* portal graph (backed by `CorridorCache`) for a cross-map macro route.
    ///
    /// When `force_hpa` is `true` (or when `start` and `goal` lie in disconnected local regions
    /// of the same chunk, e.g. opposite banks of a river), runs portal A* even for `<= 1` chunk
    /// separation so units route around long contiguous obstacles via distant crossings.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn query_macro_corridor_cached(
        &self,
        start_cell: (usize, usize),
        goal_cell: (usize, usize),
        body_radius: f32,
        constraint_hash: u64,
        force_hpa: bool,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
    ) -> MacroCorridorResult {
        if !self.has_built {
            return MacroCorridorResult::UseLocal;
        }
        if !self
            .hpa
            .same_global_component(start_cell, goal_cell, body_radius)
        {
            return MacroCorridorResult::Unreachable;
        }

        let (sqx, sqy) = self.hpa.cell_to_chunk(start_cell.0, start_cell.1);
        let (gqx, gqy) = self.hpa.cell_to_chunk(goal_cell.0, goal_cell.1);
        let tier = ClearanceTier::for_radius(body_radius);
        let (start_chunk, start_reg) = self.hpa.region_at(start_cell.0, start_cell.1, tier);
        let (goal_chunk, goal_reg) = self.hpa.region_at(goal_cell.0, goal_cell.1, tier);
        if start_reg == 0 || goal_reg == 0 {
            return MacroCorridorResult::UseLocal;
        }
        if start_chunk == goal_chunk && start_reg == goal_reg {
            return MacroCorridorResult::UseLocal;
        }

        // Only cache when `body_radius <= 18.0` (exact match for Small/Heavy tiers), `start` is
        // not inside forbidden territory, and neither endpoint chunk is an obstacle chunk split by
        // `is_forbidden` (where one `reg` can span opposite banks across a forbidden crossing).
        let chunk_split_by_forb = |cidx: u32| -> bool {
            let ch = &self.hpa.chunks[cidx as usize];
            if ch.uniformly_clear {
                return false;
            }
            let hw = self.map_width * 0.5;
            let hh = self.map_height * 0.5;
            let x0 = ch.cx0 as f32 * self.cell_size - hw;
            let y0 = ch.cy0 as f32 * self.cell_size - hh;
            let x1 = (ch.cx0 + ch.w - 1) as f32 * self.cell_size - hw;
            let y1 = (ch.cy0 + ch.h - 1) as f32 * self.cell_size - hh;
            is_forbidden(Vec2::new(x0, y0))
                || is_forbidden(Vec2::new(x1, y0))
                || is_forbidden(Vec2::new(x0, y1))
                || is_forbidden(Vec2::new(x1, y1))
        };
        let can_cache = body_radius <= 18.0
            && !is_forbidden(self.cell_to_world(start_cell.0, start_cell.1))
            && !chunk_split_by_forb(start_chunk)
            && !chunk_split_by_forb(goal_chunk);
        let key = CorridorKey {
            start_chunk,
            start_reg,
            goal_chunk,
            goal_reg,
            tier: tier.as_u8(),
            constraint_hash,
        };
        if can_cache {
            let mut cc = self
                .corridor_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = cc.get(self.version, &key) {
                return if cached.reachable {
                    MacroCorridorResult::Portals(cached.portals)
                } else {
                    MacroCorridorResult::Unreachable
                };
            }
        }

        // For adjacent chunks (`<= 1` chunk apart) not yet in `CorridorCache`, prefer fast local
        // windowed A* first unless `force_hpa` is set (after local A* hit a long obstacle).
        // When `start_chunk == goal_chunk && start_reg != goal_reg` (a river bisects one chunk),
        // skip `UseLocal` and route directly through HPA* portals.
        if !force_hpa
            && start_chunk != goal_chunk
            && sqx.abs_diff(gqx) <= 1
            && sqy.abs_diff(gqy) <= 1
        {
            return MacroCorridorResult::UseLocal;
        }

        let res = self.hpa.find_macro_corridor(
            start_cell,
            goal_cell,
            body_radius,
            &self.clearance,
            &self.cell_cost_mul,
            self.default_cost_mul,
            self.cols,
            self.rows,
            self.cell_size,
            self.map_width,
            self.map_height,
            force_hpa,
            is_forbidden,
            allow_retreat_step,
            extra_cell_cost,
        );

        if can_cache {
            let mut cc = self
                .corridor_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match &res {
                MacroCorridorResult::Portals(portals) => {
                    cc.insert(
                        self.version,
                        key,
                        CachedCorridor {
                            reachable: true,
                            portals: portals.clone(),
                        },
                    );
                }
                MacroCorridorResult::Unreachable => {
                    cc.insert(
                        self.version,
                        key,
                        CachedCorridor {
                            reachable: false,
                            portals: Vec::new(),
                        },
                    );
                }
                MacroCorridorResult::UseLocal => {}
            }
        }
        res
    }
}
