use bevy::prelude::*;
use std::collections::VecDeque;

use crate::config::GameConfig;
use crate::map::clamp_to_map;
use crate::nav::grid::NavGrid;
use crate::nav::hpa::{CHUNK_CELLS, MacroCorridorResult};

/// Per-drone cached hierarchical path (`waypoints` = fine-grid smoothed local horizon,
/// `macro_portals` = remaining HPA* chunk border portals ahead) with stuck detection & sidestep.
#[derive(Component, Clone, Debug)]
pub struct NavPath {
    pub goal: Option<Vec2>,
    pub waypoints: VecDeque<Vec2>,
    /// Remaining HPA* macro portal checkpoints beyond the refined local window.
    pub macro_portals: VecDeque<Vec2>,
    pub nav_version: u64,
    /// Hash of active movement constraints (e.g. battle group hold-line boundary) to force repath on change.
    pub constraint_hash: u64,
    pub repath_timer: f32,
    pub last_check_pos: Vec2,
    pub stuck_timer: f32,
    pub sidestep_timer: f32,
    pub sidestep_sign: f32,
    /// Consecutive stuck-triggered repaths; drives exponential repath backoff (`0.5s -> 2.5s`)
    /// so a blocked drone doesn't hammer A* every 0.3s.
    pub stuck_repath_streak: u8,
    /// True when the latest path query proved `goal` is unreachable (e.g. across an un-crossed
    /// river or sealed behind a Hold front). Cleared automatically when `goal`, constraints, or
    /// `nav.version` change (such as a bridge being built).
    pub unreachable: bool,
}

impl Default for NavPath {
    fn default() -> Self {
        Self {
            goal: None,
            waypoints: VecDeque::new(),
            macro_portals: VecDeque::new(),
            nav_version: 0,
            constraint_hash: 0,
            repath_timer: 0.0,
            last_check_pos: Vec2::ZERO,
            stuck_timer: 0.0,
            sidestep_timer: 0.0,
            sidestep_sign: 1.0,
            stuck_repath_streak: 0,
            unreachable: false,
        }
    }
}

impl NavGrid {
    pub fn find_path(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
    ) -> VecDeque<Vec2> {
        self.find_path_filtered(start_world, goal_world, body_radius, &|_| false, &|_, _| {
            false
        })
    }

    pub fn find_path_filtered(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    ) -> VecDeque<Vec2> {
        self.find_path_weighted(
            start_world,
            goal_world,
            body_radius,
            is_forbidden,
            allow_retreat_step,
            &|_| 0,
        )
    }

    /// Finds a complete path (using Chunked HPA* + Windowed Local Refinement for cross-map goals,
    /// and direct windowed fine-grid A* for nearby goals).
    pub fn find_path_weighted(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
    ) -> VecDeque<Vec2> {
        let (mut local_wps, macro_tail, _, _) = self.find_path_hpa_windowed(
            start_world,
            goal_world,
            body_radius,
            0,
            is_forbidden,
            allow_retreat_step,
            extra_cell_cost,
            5_000,
        );
        local_wps.extend(macro_tail);
        local_wps
    }

    /// Returns `true` if a unit can locally bypass the obstacle between `a` and `b` within a tight
    /// `pad_cells`-padded window (without crossing `is_forbidden`) with total path length
    /// `<= a.distance(b) + max_detour`. Used by battle-group formations to distinguish small
    /// bypassable ponds/buildings from rivers or wide lakes that divide two opposing banks.
    pub fn can_locally_bypass_obstacle(
        &self,
        a: Vec2,
        b: Vec2,
        body_radius: f32,
        pad_cells: usize,
        max_detour: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> bool {
        let win = self.padded_window_for_points(&[a, b], pad_cells);
        let (wps, _, reached) = self.find_path_windowed(
            a,
            b,
            body_radius,
            is_forbidden,
            &|_, _| false,
            &|_| 0,
            1_400,
            Some(win),
        );
        if !reached {
            return false;
        }
        let mut prev = a;
        let mut total = 0.0_f32;
        for wp in &wps {
            total += prev.distance(*wp);
            prev = *wp;
        }
        total += prev.distance(b);
        total <= a.distance(b) + max_detour
    }

    /// Returns an approximate path length from `start_world` to `goal_world` respecting
    /// `is_forbidden` (or `None` if unreachable without crossing forbidden/impassable barriers).
    /// Used by cached formation layout to pick the single reachable near-bank side of a river.
    pub fn friendly_path_distance(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
    ) -> Option<f32> {
        let (local_wps, macro_tail, _, unreachable) = self.find_path_hpa_windowed(
            start_world,
            goal_world,
            body_radius,
            0,
            is_forbidden,
            &|_, _| false,
            &|_| 0,
            1_800,
        );
        if unreachable || (local_wps.is_empty() && macro_tail.is_empty()) {
            return None;
        }
        let mut prev = start_world;
        let mut total = 0.0_f32;
        for wp in local_wps.iter().chain(macro_tail.iter()) {
            total += prev.distance(*wp);
            prev = *wp;
        }
        total += prev.distance(goal_world);
        Some(total)
    }

    /// Chunked HPA* + Corridor Cache + Windowed Local Refinement planner.
    ///
    /// Returns `(local_waypoints, remaining_macro_portals, fine_grid_expansions, unreachable)`:
    /// - Rejects globally disconnected goals (e.g. across a 0-crossing river) in O(1).
    /// - For nearby goals (`<= 1` chunk apart), runs fine-grid A* inside a tight padded window
    ///   and automatically falls back to forced HPA* portal search if a long contiguous obstacle
    ///   (such as a river whose crossing is several chunks away) blocks the local window.
    /// - For cross-map goals (`> 1` chunk apart) or same-chunk split regions, resolves (or reuses
    ///   from `CorridorCache`) the abstract portal chain and refines ONLY the next 2 portals ahead.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn find_path_hpa_windowed(
        &self,
        start_world: Vec2,
        goal_world: Vec2,
        body_radius: f32,
        constraint_hash: u64,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
        max_expansions: usize,
    ) -> (VecDeque<Vec2>, VecDeque<Vec2>, usize, bool) {
        let skip_los_for_road = self.road_tile_count > 0
            && start_world.distance_squared(goal_world) > 100.0 * 100.0
            && self.has_road_near_segment(start_world, goal_world, 1)
            && !self.segment_mostly_on_road(start_world, goal_world);
        if !skip_los_for_road
            && start_world.distance_squared(goal_world) <= 900.0 * 900.0
            && self.line_of_sight_clear_filtered(start_world, goal_world, body_radius, &|p| {
                is_forbidden(p)
                    || (p.distance_squared(start_world) > 28.0 * 28.0 && extra_cell_cost(p) > 0)
            })
        {
            let mut wps = VecDeque::new();
            wps.push_back(goal_world);
            return (wps, VecDeque::new(), 0, false);
        }

        let Some(start_cell) = self.nearest_reachable_start_cell(start_world, body_radius) else {
            let mut wps = VecDeque::new();
            wps.push_back(goal_world);
            return (wps, VecDeque::new(), 0, false);
        };
        let (gcx, gcy) = self.world_to_cell(goal_world);
        let Some(goal_cell) =
            self.nearest_free_cell_filtered(gcx, gcy, body_radius, Some(start_world), is_forbidden)
        else {
            // Goal has no reachable non-forbidden cell within 56 cells (e.g. deep beyond Hold line)
            return (VecDeque::new(), VecDeque::new(), 0, true);
        };
        let resolved_goal = self.cell_to_world(goal_cell.0, goal_cell.1);

        match self.query_macro_corridor_cached(
            start_cell,
            goal_cell,
            body_radius,
            constraint_hash,
            false,
            is_forbidden,
            allow_retreat_step,
            extra_cell_cost,
        ) {
            MacroCorridorResult::UseLocal => {
                let win = self.padded_window_for_points(&[start_world, resolved_goal], CHUNK_CELLS);
                let (wps, exp, reached) = self.find_path_windowed(
                    start_world,
                    resolved_goal,
                    body_radius,
                    is_forbidden,
                    allow_retreat_step,
                    extra_cell_cost,
                    max_expansions.min(1_600),
                    Some(win),
                );
                if reached {
                    return (wps, VecDeque::new(), exp, false);
                }

                // Local 1-chunk window could not reach `resolved_goal` — a long contiguous
                // obstacle (like a river whose crossing is multiple chunks away) likely sits
                // between adjacent chunks! Fall back to forced HPA* portal search (cached for
                // all sibling units).
                match self.query_macro_corridor_cached(
                    start_cell,
                    goal_cell,
                    body_radius,
                    constraint_hash,
                    true,
                    is_forbidden,
                    allow_retreat_step,
                    extra_cell_cost,
                ) {
                    MacroCorridorResult::Portals(portals) => {
                        let rem = max_expansions.saturating_sub(exp).max(600);
                        let (lw, mt, re, failed) = self.refine_portal_horizon(
                            start_world,
                            resolved_goal,
                            portals,
                            body_radius,
                            is_forbidden,
                            allow_retreat_step,
                            extra_cell_cost,
                            rem,
                        );
                        return (lw, mt, exp + re, failed);
                    }
                    MacroCorridorResult::Unreachable => {
                        return (VecDeque::new(), VecDeque::new(), exp + 1, true);
                    }
                    MacroCorridorResult::UseLocal => {}
                }

                // Same-chunk U-shaped wall, river crossing, or heavy soft-cost zone (`extra_cell_cost`
                // inflating g-scores and starving the budget): retry with a 2-chunk pad, and if
                // weighted A* still hits its expansion budget without reaching `resolved_goal`,
                // fall back to unweighted A* (`&|_| 0`) so soft penalties like enemy territory or
                // transit bands never trap units on the wrong bank of a river!
                let wider =
                    self.padded_window_for_points(&[start_world, resolved_goal], CHUNK_CELLS * 2);
                let rem = max_expansions.saturating_sub(exp).max(1);
                let (wps2, exp2, reached2) = if exp < max_expansions {
                    self.find_path_windowed(
                        start_world,
                        resolved_goal,
                        body_radius,
                        is_forbidden,
                        allow_retreat_step,
                        extra_cell_cost,
                        rem,
                        Some(wider),
                    )
                } else {
                    (wps, 0, false)
                };
                if reached2 {
                    return (wps2, VecDeque::new(), exp + exp2, false);
                }
                let sealed = exp2 > 0 && exp2 < rem;
                if sealed {
                    return (VecDeque::new(), VecDeque::new(), exp + exp2, true);
                }
                // Budget exhausted under soft `extra_cell_cost` penalties — retry unweighted!
                let uw_limit = max_expansions.min(2_500);
                let (wps_uw, exp_uw, reached_uw) = self.find_path_windowed(
                    start_world,
                    resolved_goal,
                    body_radius,
                    is_forbidden,
                    allow_retreat_step,
                    &|_| 0,
                    uw_limit,
                    Some(wider),
                );
                if reached_uw {
                    (wps_uw, VecDeque::new(), exp + exp2 + exp_uw, false)
                } else if exp_uw < uw_limit {
                    (VecDeque::new(), VecDeque::new(), exp + exp2 + exp_uw, true)
                } else {
                    (wps_uw, VecDeque::new(), exp + exp2 + exp_uw, false)
                }
            }
            MacroCorridorResult::Unreachable => {
                // Instant HPA* rejection: goal is walled off, across an impassable river, or
                // sealed behind a Hold front. Return immediately without burning thousands of A* nodes!
                (VecDeque::new(), VecDeque::new(), 1, true)
            }
            MacroCorridorResult::Portals(portals) => {
                let (lw, mt, exp, failed) = self.refine_portal_horizon(
                    start_world,
                    resolved_goal,
                    portals,
                    body_radius,
                    is_forbidden,
                    allow_retreat_step,
                    extra_cell_cost,
                    max_expansions,
                );
                (lw, mt, exp, failed)
            }
        }
    }

    /// Refines the first 1–2 portals from `portals` via windowed local fine-grid A* and returns
    /// `(local_waypoints, remaining_macro_portals, expanded_nodes, unreachable)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refine_portal_horizon(
        &self,
        start_world: Vec2,
        final_goal: Vec2,
        portals: Vec<Vec2>,
        body_radius: f32,
        is_forbidden: &impl Fn(Vec2) -> bool,
        allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
        extra_cell_cost: &impl Fn(Vec2) -> u32,
        max_expansions: usize,
    ) -> (VecDeque<Vec2>, VecDeque<Vec2>, usize, bool) {
        if portals.is_empty() {
            let win = self.padded_window_for_points(&[start_world, final_goal], CHUNK_CELLS);
            let limit = max_expansions.min(2_500);
            let (wps, exp, reached) = self.find_path_windowed(
                start_world,
                final_goal,
                body_radius,
                is_forbidden,
                allow_retreat_step,
                extra_cell_cost,
                limit,
                Some(win),
            );
            let failed = !reached && exp < limit;
            return if failed {
                (VecDeque::new(), VecDeque::new(), exp, true)
            } else {
                (wps, VecDeque::new(), exp, false)
            };
        }

        // Choose local refinement horizon: 2 portals ahead (or final_goal if <= 1 portal remains)
        let (local_target, remaining_start_idx, win_pts): (Vec2, usize, [Vec2; 3]) =
            if portals.len() == 1 {
                (final_goal, 1, [start_world, portals[0], final_goal])
            } else {
                (portals[1], 2, [start_world, portals[0], portals[1]])
            };

        let win = self.padded_window_for_points(&win_pts, 14);
        let first_limit = if portals.len() == 1 || is_forbidden(start_world) {
            max_expansions.min(2_200)
        } else {
            max_expansions.min(1_200)
        };
        let (mut local_wps, mut exp, reached) = self.find_path_windowed(
            start_world,
            local_target,
            body_radius,
            is_forbidden,
            allow_retreat_step,
            extra_cell_cost,
            first_limit,
            Some(win),
        );

        let mut used_idx = remaining_start_idx;
        if !reached {
            // Curved obstacle/lake or U-shaped river crossing bulged past the tight 14-cell pad
            // of the 2-portal span: fall back to a full-chunk-padded window (+4 cell margin so a
            // crossing at the far side of a 32-cell chunk is never clipped) to the immediate next
            // portal `portals[0]`, with a fresh expansion budget so the failed 2-portal attempt
            // cannot starve the guaranteed single-portal hop.
            let fallback_win =
                self.padded_window_for_points(&[start_world, portals[0]], CHUNK_CELLS + 4);
            let rem = max_expansions.clamp(1_600, 3_000);
            let (fb_wps, fb_exp, fb_reached) = self.find_path_windowed(
                start_world,
                portals[0],
                body_radius,
                is_forbidden,
                allow_retreat_step,
                extra_cell_cost,
                rem,
                Some(fallback_win),
            );
            exp += fb_exp;
            if !fb_reached && fb_exp < rem {
                // Exhausted the full chunk-padded window without reaching `portals[0]` — sealed off
                // (e.g. by a Hold front or dead-end terrain pocket). Stop cleanly instead of pacing.
                return (VecDeque::new(), VecDeque::new(), exp, true);
            }
            if !fb_reached {
                // Hit expansion cap under heavy soft penalties (e.g. enemy territory on a river
                // crossing): retry unweighted so soft costs never stall portal advancement.
                let (uw_wps, uw_exp, uw_reached) = self.find_path_windowed(
                    start_world,
                    portals[0],
                    body_radius,
                    is_forbidden,
                    allow_retreat_step,
                    &|_| 0,
                    rem,
                    Some(fallback_win),
                );
                exp += uw_exp;
                if !uw_reached && uw_exp < rem {
                    return (VecDeque::new(), VecDeque::new(), exp, true);
                }
                local_wps = uw_wps;
                used_idx = if uw_reached { 1 } else { 0 };
            } else {
                local_wps = fb_wps;
                used_idx = 1;
            }
        }

        let mut tail = VecDeque::with_capacity(portals.len().saturating_sub(used_idx) + 1);
        for &p in portals.iter().skip(used_idx) {
            tail.push_back(p);
        }
        if used_idx < portals.len() || remaining_start_idx >= 2 {
            // Final goal still lies beyond the locally refined target
            if tail
                .back()
                .is_none_or(|b| b.distance_squared(final_goal) > 25.0)
            {
                tail.push_back(final_goal);
            }
        }
        (local_wps, tail, exp, false)
    }

    fn padded_window_for_points(
        &self,
        pts: &[Vec2],
        pad_cells: usize,
    ) -> (usize, usize, usize, usize) {
        let mut min_cx = self.cols - 1;
        let mut max_cx = 0usize;
        let mut min_cy = self.rows - 1;
        let mut max_cy = 0usize;
        for &p in pts {
            let (cx, cy) = self.world_to_cell(p);
            min_cx = min_cx.min(cx);
            max_cx = max_cx.max(cx);
            min_cy = min_cy.min(cy);
            max_cy = max_cy.max(cy);
        }
        (
            min_cx.saturating_sub(pad_cells),
            (max_cx + pad_cells).min(self.cols - 1),
            min_cy.saturating_sub(pad_cells),
            (max_cy + pad_cells).min(self.rows - 1),
        )
    }
}

/// Moves a drone along a radius-aware hierarchical path toward `goal`, with stuck detection
/// and local tangential sidestepping to avoid wedging on other drones or corners.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
) -> (Vec2, Vec2) {
    steer_with_nav_filtered(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        0,
        &|_| false,
        &|_, _| false,
    )
}

/// Like `steer_with_nav`, enforcing a hostile-territory predicate (`is_forbidden`).
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_filtered(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
) -> (Vec2, Vec2) {
    steer_with_nav_weighted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        constraint_hash,
        is_forbidden,
        allow_retreat_step,
        &|_| 0,
    )
}

/// Like `steer_with_nav`, with an optional deterministic per-tick A* expansion budget.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_budget(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    astar_budget: Option<&mut usize>,
) -> (Vec2, Vec2) {
    steer_with_nav_budgeted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        0,
        &|_| false,
        &|_, _| false,
        &|_| 0,
        astar_budget,
    )
}

/// Like `steer_with_nav_filtered`, additionally applying an `extra_cell_cost` transit penalty.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_weighted(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    extra_cell_cost: &impl Fn(Vec2) -> u32,
) -> (Vec2, Vec2) {
    steer_with_nav_budgeted(
        nav,
        path,
        pos,
        goal,
        speed,
        dt,
        cfg,
        body_radius,
        constraint_hash,
        is_forbidden,
        allow_retreat_step,
        extra_cell_cost,
        None,
    )
}

/// Like `steer_with_nav_weighted`, with an optional deterministic per-tick A* expansion budget
/// (`Some(&mut remaining_expansions)`). Uses Chunked HPA* + Corridor Cache + Windowed Local
/// Refinement so cross-map movement stays O(1) per tick even on 30k×15k maps.
#[allow(clippy::too_many_arguments)]
pub fn steer_with_nav_budgeted(
    nav: &NavGrid,
    path: &mut NavPath,
    pos: Vec2,
    goal: Vec2,
    speed: f32,
    dt: f32,
    cfg: &GameConfig,
    body_radius: f32,
    constraint_hash: u64,
    is_forbidden: &impl Fn(Vec2) -> bool,
    allow_retreat_step: &impl Fn(Vec2, Vec2) -> bool,
    extra_cell_cost: &impl Fn(Vec2) -> u32,
    mut astar_budget: Option<&mut usize>,
) -> (Vec2, Vec2) {
    if pos.distance(goal) <= 1.0 || speed <= 0.0 || dt <= 0.0 {
        return (pos, Vec2::ZERO);
    }

    path.repath_timer = (path.repath_timer - dt).max(0.0);
    path.sidestep_timer = (path.sidestep_timer - dt).max(0.0);

    let goal_changed = path.goal.is_none_or(|g| g.distance(goal) > 26.0);
    let constraint_changed = path.constraint_hash != constraint_hash;
    if goal_changed || constraint_changed {
        path.stuck_timer = 0.0;
        path.last_check_pos = pos;
        path.stuck_repath_streak = 0;
        path.sidestep_timer = 0.0;
        path.macro_portals.clear();
        path.unreachable = false;
    }
    if path.nav_version != nav.version {
        path.unreachable = false;
    }

    path.stuck_timer += dt;
    let mut stuck_detected = false;
    if path.stuck_timer >= 0.30 {
        let moved_dist = pos.distance(path.last_check_pos);
        if moved_dist < (speed * 0.14).max(4.0) {
            stuck_detected = true;
        } else {
            path.stuck_repath_streak = 0;
        }
        path.last_check_pos = pos;
        path.stuck_timer = 0.0;
    }
    let force_repath = stuck_detected && path.repath_timer <= 0.0;

    // Only check direct LOS when within 900u of `goal` and no nearby off-segment road offers a
    // faster corridor; avoids wasting cross-map raycasts while letting A*/HPA* detour onto roads.
    let dist_goal_sq = pos.distance_squared(goal);
    let skip_los_for_road = nav.road_tile_count > 0
        && dist_goal_sq > 100.0 * 100.0
        && nav.has_road_near_segment(pos, goal, 1)
        && !nav.segment_mostly_on_road(pos, goal);
    let direct_los_clear = !skip_los_for_road
        && dist_goal_sq <= 900.0 * 900.0
        && nav.line_of_sight_clear_filtered(pos, goal, body_radius, &|p| {
            is_forbidden(p) || (p.distance_squared(pos) > 28.0 * 28.0 && extra_cell_cost(p) > 0)
        });

    if direct_los_clear && !stuck_detected && path.sidestep_timer <= 0.0 {
        path.waypoints.clear();
        path.macro_portals.clear();
        path.goal = Some(goal);
        path.nav_version = nav.version;
        path.constraint_hash = constraint_hash;
        path.stuck_repath_streak = 0;
        path.unreachable = false;
        let delta = goal - pos;
        let dist = delta.length();
        let dir =
            apply_right_hand_road_bias(nav, pos, delta / dist, goal, body_radius, is_forbidden);
        let step = (speed * dt).min(dist);
        return (clamp_to_map(pos + dir * step, cfg, body_radius + 4.0), dir);
    }

    let pos_in_forb = is_forbidden(pos);
    let target = if direct_los_clear {
        path.waypoints.clear();
        path.macro_portals.clear();
        path.goal = Some(goal);
        path.nav_version = nav.version;
        path.constraint_hash = constraint_hash;
        path.unreachable = false;
        goal
    } else {
        if path.unreachable
            && !goal_changed
            && !constraint_changed
            && path.nav_version == nav.version
            && pos.distance_squared(path.last_check_pos) <= 24.0 * 24.0
        {
            return (pos, Vec2::ZERO);
        }

        let needs_full_repath = force_repath
            || goal_changed
            || constraint_changed
            || path.nav_version != nav.version
            || (path.waypoints.is_empty()
                && path.macro_portals.is_empty()
                && path.repath_timer <= 0.0);

        // Incremental windowed refinement: only advance the local horizon when the drone has
        // finished its current local waypoints OR is within 280u of the final local checkpoint.
        // Never advance early on open segments where LOS smoothing collapsed the window to 1 wp.
        const WINDOW_ADVANCE_TRIGGER_SQ: f32 = 280.0 * 280.0;
        let needs_window_advance = !needs_full_repath
            && !path.macro_portals.is_empty()
            && (path.waypoints.is_empty()
                || (path.waypoints.len() == 1
                    && pos.distance_squared(path.waypoints[0]) <= WINDOW_ADVANCE_TRIGGER_SQ));

        if needs_full_repath {
            let search_limit = match astar_budget.as_deref() {
                Some(&0) => 0,
                Some(&rem) => rem.min(4_500),
                None => 5_000,
            };
            if search_limit > 0 {
                let (local_wps, macro_tail, expanded, is_unreachable) = nav.find_path_hpa_windowed(
                    pos,
                    goal,
                    body_radius,
                    constraint_hash,
                    is_forbidden,
                    allow_retreat_step,
                    extra_cell_cost,
                    search_limit,
                );
                if let Some(rem) = astar_budget.as_deref_mut() {
                    *rem = rem.saturating_sub(expanded.max(1));
                }
                path.waypoints = local_wps;
                path.macro_portals = macro_tail;
                path.goal = Some(goal);
                path.nav_version = nav.version;
                path.constraint_hash = constraint_hash;
                let no_route =
                    is_unreachable || (path.waypoints.is_empty() && path.macro_portals.is_empty());
                path.unreachable = no_route;
                if no_route {
                    path.waypoints.clear();
                    path.macro_portals.clear();
                    path.sidestep_timer = 0.0;
                    path.last_check_pos = pos;
                    path.repath_timer = 1.50;
                    return (pos, Vec2::ZERO);
                }
                if force_repath && !goal_changed && !constraint_changed {
                    path.stuck_repath_streak = (path.stuck_repath_streak + 1).min(4);
                    let backoff = 0.50 * (1u32 << (path.stuck_repath_streak - 1)) as f32;
                    path.repath_timer = backoff.min(2.5);
                } else {
                    path.repath_timer = 0.50;
                }
            }
        } else if needs_window_advance {
            let search_limit = match astar_budget.as_deref() {
                Some(&0) => 0,
                Some(&rem) => rem.min(2_200),
                None => 2_200,
            };
            if search_limit > 0 {
                // Preserve any remaining unreached local horizon waypoint so we never cut across
                // a lake or corner that `waypoints[0]` was routing around!
                let mut portal_vec: Vec<Vec2> = Vec::with_capacity(path.macro_portals.len() + 1);
                if let Some(&cur_wp) = path.waypoints.front()
                    && pos.distance_squared(cur_wp) > 36.0 * 36.0
                {
                    portal_vec.push(cur_wp);
                }
                portal_vec.extend(path.macro_portals.iter().copied());
                let (local_wps, macro_tail, expanded, failed_unreachable) = nav
                    .refine_portal_horizon(
                        pos,
                        goal,
                        portal_vec,
                        body_radius,
                        is_forbidden,
                        allow_retreat_step,
                        extra_cell_cost,
                        search_limit,
                    );
                if let Some(rem) = astar_budget {
                    *rem = rem.saturating_sub(expanded.max(1));
                }
                if failed_unreachable {
                    path.waypoints.clear();
                    path.macro_portals.clear();
                    path.sidestep_timer = 0.0;
                    path.unreachable = true;
                    path.repath_timer = 1.50;
                    return (pos, Vec2::ZERO);
                }
                path.waypoints = local_wps;
                path.macro_portals = macro_tail;
            }
        }
        if path.unreachable {
            return (pos, Vec2::ZERO);
        }

        // Pop reached waypoints without cutting corners back into narrow gaps, hostile territory,
        // or penalized frontline troop bands. Ensure intermediate waypoints also pop cleanly when
        // retreating out of forbidden territory or when two drones pass the same checkpoint so
        // pairs can never get trapped spinning around a shared waypoint!
        while let Some(&wp) = path.waypoints.front() {
            let d_wp = pos.distance(wp);
            if path.waypoints.len() == 1 {
                let reach_r = if !path.macro_portals.is_empty() {
                    (body_radius * 1.6).max(24.0)
                } else {
                    (body_radius * 1.1).max(12.0)
                };
                if d_wp <= reach_r {
                    path.waypoints.pop_front();
                } else {
                    break;
                }
            } else {
                let next_wp = path.waypoints[1];
                let reach_r = (body_radius * 1.5).max(18.0);
                let avoid_transit = extra_cell_cost(pos) == 0 && extra_cell_cost(next_wp) == 0;
                let passed_along_leg =
                    d_wp <= (body_radius * 2.2).max(24.0) && (pos - wp).dot(next_wp - wp) >= 0.0;
                let can_pop = d_wp <= 6.0
                    || (pos_in_forb && d_wp <= reach_r)
                    || (passed_along_leg
                        && (pos_in_forb
                            || nav.line_of_sight_clear_filtered(
                                pos,
                                next_wp,
                                body_radius,
                                &|p| is_forbidden(p) || (avoid_transit && extra_cell_cost(p) > 0),
                            )))
                    || (d_wp <= reach_r
                        && nav.line_of_sight_clear_filtered(pos, next_wp, body_radius, &|p| {
                            is_forbidden(p) || (avoid_transit && extra_cell_cost(p) > 0)
                        }));
                if can_pop {
                    path.waypoints.pop_front();
                } else {
                    break;
                }
            }
        }

        path.waypoints
            .front()
            .copied()
            .or_else(|| path.macro_portals.front().copied())
            .unwrap_or(goal)
    };

    let delta = target - pos;
    let dist = delta.length();
    if dist <= 0.5 {
        return (pos, Vec2::ZERO);
    }
    let mut dir = delta / dist;

    // When stuck against live traffic (including along a lake shoreline or building wall in transit
    // where one side is blocked and the other side is open), pick a clearance-verified perpendicular
    // sidestep. Skip while an active sidestep is still in progress so tracked/wheeled vehicles can
    // finish turning & accelerating into the maneuver instead of flipping left/right every 0.3s,
    // and skip when docking right against a solid destination building.
    if stuck_detected && path.sidestep_timer <= 0.0 {
        // After 3+ consecutive stuck repaths without making progress, stop oscillating left/right
        // in dead-end pockets so the unit settles calmly until terrain or orders change.
        if path.stuck_repath_streak >= 3 {
            path.sidestep_timer = 0.0;
        } else {
            let here_clear = nav.exact_clearance(pos);
            let near_solid_goal = pos.distance(goal) <= body_radius + 110.0
                && nav.exact_clearance(goal) < body_radius;
            if here_clear >= body_radius + 3.0 || !near_solid_goal {
                let right = Vec2::new(dir.y, -dir.x);
                let probe = body_radius + 14.0;
                let mid_probe = probe * 0.5;
                let side_clearance = |side_dir: Vec2| -> f32 {
                    let mid = pos + side_dir * mid_probe;
                    let far = pos + side_dir * probe;
                    let mid_ok = !is_forbidden(mid) || allow_retreat_step(pos, mid);
                    let far_ok = !is_forbidden(far) || allow_retreat_step(pos, far);
                    if !mid_ok || !far_ok {
                        return -999.0;
                    }
                    nav.exact_clearance(mid).min(nav.exact_clearance(far))
                };
                let right_clear = side_clearance(right);
                let left_clear = side_clearance(-right);
                let min_side = body_radius + 3.0;
                if right_clear >= min_side || left_clear >= min_side {
                    path.sidestep_timer = 0.65;
                    if right_clear >= min_side && left_clear < min_side {
                        path.sidestep_sign = 1.0;
                    } else if left_clear >= min_side && right_clear < min_side {
                        path.sidestep_sign = -1.0;
                    } else if (right_clear - left_clear).abs() > 6.0 {
                        path.sidestep_sign = if right_clear > left_clear { 1.0 } else { -1.0 };
                    } else {
                        path.sidestep_sign = -path.sidestep_sign;
                    }
                } else {
                    path.sidestep_timer = 0.0;
                }
            } else {
                path.sidestep_timer = 0.0;
            }
        }
    }

    // Blend tangential sidestep only while the sidestep side remains clear of buildings & hostile zone
    if path.sidestep_timer > 0.0 {
        let right = Vec2::new(dir.y, -dir.x) * path.sidestep_sign;
        let probe = pos + right * (body_radius + 10.0);
        let probe_forb_ok = !is_forbidden(probe) || allow_retreat_step(pos, probe);
        if probe_forb_ok && nav.exact_clearance(probe) >= body_radius + 1.5 {
            dir = (dir * 0.62 + right * 0.78).normalize_or_zero();
        } else {
            path.sidestep_timer = 0.0;
        }
    } else {
        dir = apply_right_hand_road_bias(nav, pos, dir, goal, body_radius, is_forbidden);
    }

    let step = (speed * dt).min(dist.max(speed * dt * 0.5));
    let mut next_pos = clamp_to_map(pos + dir * step, cfg, body_radius + 4.0);
    if !pos_in_forb && is_forbidden(next_pos) && !allow_retreat_step(pos, next_pos) {
        path.sidestep_timer = 0.0;
        path.waypoints.clear();
        path.macro_portals.clear();
        next_pos = pos;
        dir = Vec2::ZERO;
    }
    (next_pos, dir)
}

/// Applies gentle right-hand-side lane discipline for ground traffic traveling along a road:
/// probes perpendicular to travel direction (`right = (dir.y, -dir.x)`) to locate the local road
/// curbs and biases movement toward the center of the right-hand lane without stepping off-road.
fn apply_right_hand_road_bias(
    nav: &NavGrid,
    pos: Vec2,
    dir: Vec2,
    goal: Vec2,
    body_radius: f32,
    is_forbidden: &impl Fn(Vec2) -> bool,
) -> Vec2 {
    if nav.road_tile_count == 0
        || !nav.is_road_at(pos)
        || pos.distance_squared(goal) <= 72.0 * 72.0
        || dir.length_squared() < 0.001
    {
        return dir;
    }
    let right = Vec2::new(dir.y, -dir.x);
    let probe_step = 8.0_f32;
    let max_probe = 168.0_f32;
    let probe_side = |side_dir: Vec2| -> f32 {
        let mut d = 0.0_f32;
        while d < max_probe {
            let next_d = d + probe_step;
            if !nav.is_road_at(pos + side_dir * next_d) {
                return d;
            }
            d = next_d;
        }
        max_probe
    };
    let d_right = probe_side(right);
    let d_left = probe_side(-right);
    // Inside a wide open intersection (both curbs exceed probe reach), hold straight heading
    if d_right >= max_probe - 1.0 && d_left >= max_probe - 1.0 {
        return dir;
    }
    let road_w = d_left + d_right;
    if road_w < 56.0 {
        return dir;
    }
    let capped_w = road_w.min(180.0);
    let center_off = (d_right - d_left) * 0.5;
    let desired_lane = (capped_w * 0.25)
        .min((capped_w * 0.5 - body_radius - 5.0).max(0.0))
        .max(0.0);
    let lat_err = center_off + desired_lane;
    if lat_err.abs() <= 3.0 {
        return dir;
    }
    let lat_bias = (lat_err / 24.0).clamp(-0.50, 0.50);
    let cand_dir = (dir + right * lat_bias).normalize_or_zero();
    let look = pos + cand_dir * (body_radius + 10.0);
    if nav.is_road_at(look) && !is_forbidden(look) && nav.exact_clearance(look) >= body_radius + 1.5
    {
        cand_dir
    } else {
        dir
    }
}
