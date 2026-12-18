use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{BattleGroupsState, SectorLineOrientation, is_sector_majority_lake};
use crate::config::GameConfig;
use crate::enemy_ai::combat::frontline::{
    FrontAdvanceStyle, FrontStrategy, assign_surplus_front_screen,
};
use crate::enemy_ai::combat::intel::{BlueThrust, HubThreat, HubThreatLevel, SectorIntelGrid};
use crate::enemy_ai::combat::tactics::{
    assign_hold_with_retreat, bg_combat_power, column_has_reachable_sector, ensure_ns_facing_east,
    is_sector_reachable_from, lane_dry_fraction, lane_territory_fractions,
    occupied_by_other_red_groups, pick_advance_lane_cells, pick_single_sector_near,
};
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Coordinated multi-battle-group operational maneuver currently executed by Red AI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OperationKind {
    /// Cohesive step-by-step wall push across contiguous lanes.
    #[default]
    BroadFront,
    /// Highest priority: defend Red's Hub and counterattack opposing forces that have pushed
    /// deep into Red's half of the map or onto Red's Hub doorstep. Priority and committed force
    /// scale steeply as Blue gets closer to Red's Hub.
    DefendHub {
        level: HubThreatLevel,
        target_col: usize,
        target_row: usize,
    },
    /// Phase B: Reactive defense containing an eastern Blue salient with a N/S blocker + E/W L-corner.
    ContainThrust {
        thrust_col: usize,
        thrust_row: usize,
        is_northern_half: bool,
    },
    /// Phase C: Pin Blue's fortified sector while concentrating narrow 1-sector assault BGs on a weak gap.
    LocalBreakthrough {
        focus_row: usize,
        pin_row: usize,
        target_col: usize,
    },
    /// Phase C: Anvil holds Blue's main concentration while Hook BG(s) advance down the open flank
    /// and turn inward with East-West Hold sectors facing Blue's flank.
    FlankingHook {
        hook_north: bool,
        hook_col: usize,
        turn_inward: bool,
    },
    /// Phase C: Probe a secondary flank to draw Blue troops, then exploit the opposite flank.
    FeintAndShift {
        feint_group_id: u32,
        feint_north: bool,
        exploiting: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct OperationState {
    pub kind: OperationKind,
    pub elapsed_secs: f32,
    pub orders_applied: bool,
    /// Snapshot of ready BG IDs when `orders_applied` was last set; when new BGs become ready
    /// mid-operation (or active BGs drop out), orders re-apply so no ready BG idles at home.
    pub applied_group_ids: Vec<u32>,
    /// Cooldown preventing an immediate re-entry into `ContainThrust` right after breaking out
    /// into a counter-flanking offensive (unless Blue pushes even deeper east).
    pub contain_cooldown_secs: f32,
    /// Easternmost `thrust_col` that was last contained.
    pub last_contained_col: usize,
    /// Alternates North/South flank preference when Blue is massed symmetrically in the center.
    pub flank_toggle: bool,
}

impl OperationState {
    pub fn switch_to(&mut self, kind: OperationKind) {
        if self.kind != kind {
            self.kind = kind;
            self.elapsed_secs = 0.0;
            self.orders_applied = false;
            self.applied_group_ids.clear();
        }
    }
}

/// Evaluates whether the outer North or South map edge at `col` is dry and open enough for a
/// flanking advance or counter-flank. Returns `Some((score, best_row))` if viable.
#[allow(clippy::too_many_arguments)]
fn evaluate_outer_flank(
    north: bool,
    col: usize,
    rows: usize,
    origin: Vec2,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
    aggressiveness: f32,
    cfg: &GameConfig,
) -> Option<(f32, usize)> {
    if rows == 0 {
        return None;
    }
    let a = aggressiveness.clamp(0.0, 1.0);
    let max_hook_pwr = lerp(3.5, 7.5, a);
    let max_hook_bf = lerp(0.28, 0.52, a);
    let candidate_rows: [usize; 2] = if north {
        [rows - 1, rows.saturating_sub(2)]
    } else {
        [0, 1.min(rows - 1)]
    };

    let mut best: Option<(f32, usize)> = None;
    for (rank, &r) in candidate_rows.iter().enumerate() {
        if rank == 1 && r == candidate_rows[0] {
            continue;
        }
        let cell = (col, r);
        if crate::battle_groups::is_sector_majority_lake(cell, nav, cfg)
            || !is_sector_reachable_from(origin, cell, SectorLineOrientation::NorthSouth, nav, cfg)
        {
            continue;
        }
        let dry = lane_dry_fraction(&[cell], nav, cfg);
        if dry < 0.45 {
            continue;
        }
        let blue_pwr = intel.lane_blue_power(&[cell], false);
        let (blue_frac, _) = lane_territory_fractions(&[cell], territory, cfg);
        if blue_pwr >= max_hook_pwr || blue_frac >= max_hook_bf {
            continue;
        }
        let heat = intel.lane_attrition(&[cell]);
        let stale = intel.cell(cell).map(|c| c.staleness_secs).unwrap_or(0.0);
        let score = dry * 40.0 - blue_pwr * 6.0 - blue_frac * 25.0 - heat * 2.0
            + (stale / 30.0).min(1.0) * 10.0
            - rank as f32 * 4.0;
        if best.is_none_or(|(bs, _)| score > bs) {
            best = Some((score, r));
        }
    }
    best
}

/// Picks a dry, unoccupied defense/counterattack sector near `preferred` (preferring cells
/// directly on or adjacent to `threat_cell` and close to `red_hub_cell`).
#[allow(clippy::too_many_arguments)]
fn pick_hub_defense_cell(
    bgs: &BattleGroupsState,
    gid: u32,
    preferred: (usize, usize),
    threat_cell: (usize, usize),
    red_hub_cell: (usize, usize),
    origin: Vec2,
    cols: usize,
    rows: usize,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Option<(usize, usize)> {
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let is_usable = |c: (usize, usize)| -> bool {
        if c.0 >= cols
            || c.1 >= rows
            || occupied.contains(&c)
            || is_sector_majority_lake(c, nav, cfg)
        {
            return false;
        }
        let (orient, _, _) = defense_line_facing(c, threat_cell, red_hub_cell);
        is_sector_reachable_from(origin, c, orient, nav, cfg)
    };
    if is_usable(preferred) && lane_dry_fraction(&[preferred], nav, cfg) >= 0.30 {
        return Some(preferred);
    }

    let min_c = preferred.0.min(red_hub_cell.0).saturating_sub(2);
    let max_c = (preferred.0.max(red_hub_cell.0) + 2).min(cols.saturating_sub(1));
    let min_r = preferred.1.min(red_hub_cell.1).saturating_sub(2);
    let max_r = (preferred.1.max(red_hub_cell.1) + 2).min(rows.saturating_sub(1));

    let mut best: Option<(f32, (usize, usize))> = None;
    for c in min_c..=max_c {
        for r in min_r..=max_r {
            let cell = (c, r);
            if !is_usable(cell) {
                continue;
            }
            let dry = lane_dry_fraction(&[cell], nav, cfg);
            let d_pref = ((c.abs_diff(preferred.0) as f32).powi(2)
                + (r.abs_diff(preferred.1) as f32).powi(2))
            .sqrt();
            let d_threat = ((c.abs_diff(threat_cell.0) as f32).powi(2)
                + (r.abs_diff(threat_cell.1) as f32).powi(2))
            .sqrt();
            let d_hub = ((c.abs_diff(red_hub_cell.0) as f32).powi(2)
                + (r.abs_diff(red_hub_cell.1) as f32).powi(2))
            .sqrt();
            let score = if dry >= 0.35 {
                100.0
            } else {
                -40.0 + dry * 40.0
            } - d_pref * 28.0
                - d_threat * 12.0
                - d_hub * 4.0;
            if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
                best = Some((score, cell));
            }
        }
    }
    best.map(|(_, cell)| cell)
}

/// Computes `(orientation, desired_ew_north, want_ns_east)` so a defending/counterattacking BG
/// placed at `chosen` faces straight toward `threat_cell` (or outward from `red_hub_cell` when
/// assaulting directly inside `threat_cell`).
fn defense_line_facing(
    chosen: (usize, usize),
    threat_cell: (usize, usize),
    red_hub_cell: (usize, usize),
) -> (SectorLineOrientation, Option<bool>, bool) {
    let (dx, dy) = if chosen != threat_cell {
        (
            threat_cell.0 as isize - chosen.0 as isize,
            threat_cell.1 as isize - chosen.1 as isize,
        )
    } else {
        (
            threat_cell.0 as isize - red_hub_cell.0 as isize,
            threat_cell.1 as isize - red_hub_cell.1 as isize,
        )
    };
    if dy.abs() > dx.abs() {
        (SectorLineOrientation::EastWest, Some(dy > 0), false)
    } else {
        (SectorLineOrientation::NorthSouth, None, dx > 0)
    }
}

/// Evaluates battlefield intel and selects/updates Red's active `OperationState`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_operation_plan(
    dt: f32,
    op: &mut OperationState,
    front_col: usize,
    red_col: usize,
    blue_col: usize,
    cols: usize,
    rows: usize,
    red_hub_pos: Vec2,
    ready_groups: &[(u32, usize)],
    group_arrived: &HashMap<u32, bool>,
    hub_threat: &HubThreat,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
    strategy: &FrontStrategy,
    aggressiveness: f32,
    cfg: &GameConfig,
) {
    let a = aggressiveness.clamp(0.0, 1.0);
    let min_op_duration = lerp(12.0, 5.0, a);
    let max_op_duration = lerp(55.0, 18.0, a);
    let stalemate_trigger = lerp(45.0, 14.0, a);
    let contain_release_secs = lerp(10.0, 4.0, a);
    let contain_counter_secs = lerp(26.0, 11.0, a);
    let hook_pivot_timeout = lerp(22.0, 9.0, a);
    let feint_timeout = lerp(15.0, 7.0, a);

    op.elapsed_secs += dt;
    op.contain_cooldown_secs = (op.contain_cooldown_secs - dt).max(0.0);

    if ready_groups.is_empty() {
        op.switch_to(OperationKind::BroadFront);
        return;
    }

    // If the roster of ready BGs changed mid-operation (e.g. a newly built or rebuilt BG reached
    // readiness), re-apply operation orders so the new BG immediately joins the fight instead of
    // idling at its staging sector until the operation expires.
    let cur_ready_ids: Vec<u32> = ready_groups.iter().map(|&(id, _)| id).collect();
    if op.orders_applied && op.applied_group_ids != cur_ready_ids {
        op.orders_applied = false;
    }

    // 0. HIGHEST PRIORITY — Hub Defense & Active Counterattack:
    //    The closer opposing forces get to Red's Hub, the higher priority defense & counterattack
    //    takes over attacking Blue's Hub. Never suppressed by `contain_cooldown_secs` and never
    //    abandoned for a distant northern/southern flanking lane while the Hub threat persists.
    if hub_threat.level != HubThreatLevel::None {
        let desired = OperationKind::DefendHub {
            level: hub_threat.level,
            target_col: hub_threat.primary_col,
            target_row: hub_threat.primary_row,
        };
        if op.kind != desired {
            op.switch_to(desired);
        }
        return;
    } else if matches!(op.kind, OperationKind::DefendHub { .. }) {
        if op.elapsed_secs >= 4.0 {
            op.switch_to(OperationKind::BroadFront);
        } else {
            return;
        }
    }

    // 1. Phase B high-priority reactive check: if Blue launches an eastern salient/thrust past
    //    Red's frontline (or surges hard into `front_col`), contain it — UNLESS we just broke out
    //    into a counter-flanking offensive and Blue hasn't pushed any deeper east.
    let thrust_opt: Option<BlueThrust> = if front_col > blue_col {
        intel.detect_blue_thrust(front_col, red_col, blue_col, territory, a, cfg)
    } else {
        None
    };

    if let Some(thrust) = thrust_opt {
        let suppressed_by_counter =
            op.contain_cooldown_secs > 0.0 && thrust.col <= op.last_contained_col;
        if !suppressed_by_counter {
            let should_enter = match op.kind {
                OperationKind::ContainThrust {
                    thrust_col,
                    thrust_row,
                    ..
                } => thrust.col > thrust_col || thrust.row.abs_diff(thrust_row) >= 2,
                _ => true,
            };
            if should_enter {
                op.last_contained_col = thrust.col;
                op.switch_to(OperationKind::ContainThrust {
                    thrust_col: thrust.col,
                    thrust_row: thrust.row,
                    is_northern_half: thrust.is_northern_half,
                });
                return;
            }
        }
    } else if matches!(op.kind, OperationKind::ContainThrust { .. })
        && op.elapsed_secs >= contain_release_secs
    {
        // Thrust contained / cleared -> return to offensive planning
        op.switch_to(OperationKind::BroadFront);
    }

    // 2. Phase C progression & aggressive follow-through for active multi-phase operations
    match op.kind.clone() {
        OperationKind::LocalBreakthrough {
            focus_row,
            pin_row,
            target_col,
        } => {
            // Exploit & chain: once the assault BG arrives on a cleared/open breakthrough sector,
            // immediately step another column west instead of stalling for `max_op_duration`.
            let assault_arrived = ready_groups
                .get(1)
                .is_some_and(|&(id, _)| group_arrived.get(&id).copied().unwrap_or(false));
            let focus_blue_pwr = intel.lane_blue_power(&[(target_col, focus_row)], false);
            let next_target_col = target_col.saturating_sub(1).max(blue_col);
            if assault_arrived
                && focus_blue_pwr < 3.0
                && target_col > blue_col
                && op.elapsed_secs >= min_op_duration * 0.6
                && is_sector_reachable_from(
                    red_hub_pos,
                    (next_target_col, focus_row),
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                )
            {
                op.kind = OperationKind::LocalBreakthrough {
                    focus_row,
                    pin_row,
                    target_col: next_target_col,
                };
                op.elapsed_secs = 0.0;
                op.orders_applied = false;
                return;
            }
        }
        OperationKind::FlankingHook {
            hook_north,
            hook_col,
            turn_inward: false,
        } => {
            // Once the Hook BG (second ready BG) has arrived at `hook_col`, pivot inward!
            let hook_gid = ready_groups.get(1).map(|&(id, _)| id);
            if hook_gid.is_some_and(|id| group_arrived.get(&id).copied().unwrap_or(false))
                || op.elapsed_secs >= hook_pivot_timeout
            {
                op.kind = OperationKind::FlankingHook {
                    hook_north,
                    hook_col,
                    turn_inward: true,
                };
                op.elapsed_secs = 0.0;
                op.orders_applied = false;
                return;
            }
        }
        OperationKind::FlankingHook {
            hook_north,
            hook_col,
            turn_inward: true,
        } => {
            // Once the turned-inward Hook BG has arrived and cleared its flank, advance the hook
            // further west or hand off to BroadFront instead of sitting idle.
            let hook_arrived = ready_groups
                .get(1)
                .is_some_and(|&(id, _)| group_arrived.get(&id).copied().unwrap_or(false));
            let flank_cells: [(usize, usize); 2] = if hook_north {
                [(hook_col, rows - 1), (hook_col, rows.saturating_sub(2))]
            } else {
                [(hook_col, 0), (hook_col, 1.min(rows.saturating_sub(1)))]
            };
            let flank_clear = intel.lane_blue_power(&flank_cells, false) < 3.5;
            if hook_arrived && flank_clear && op.elapsed_secs >= min_op_duration {
                let next_hook_col = hook_col.saturating_sub(1).max(blue_col);
                if hook_col > blue_col
                    && evaluate_outer_flank(
                        hook_north,
                        next_hook_col,
                        rows,
                        red_hub_pos,
                        intel,
                        nav,
                        territory,
                        a,
                        cfg,
                    )
                    .is_some()
                {
                    op.kind = OperationKind::FlankingHook {
                        hook_north,
                        hook_col: next_hook_col,
                        turn_inward: false,
                    };
                    op.elapsed_secs = 0.0;
                    op.orders_applied = false;
                } else {
                    op.switch_to(OperationKind::BroadFront);
                }
                return;
            }
        }
        OperationKind::FeintAndShift {
            feint_group_id,
            feint_north,
            exploiting: false,
        } => {
            let blue_shifted_to_feint = intel.half_map_blue_delta(feint_north) >= 3.0;
            if blue_shifted_to_feint || op.elapsed_secs >= feint_timeout {
                op.kind = OperationKind::FeintAndShift {
                    feint_group_id,
                    feint_north,
                    exploiting: true,
                };
                op.orders_applied = false;
                return;
            }
        }
        OperationKind::ContainThrust {
            thrust_col,
            is_northern_half,
            ..
        } => {
            // Never freeze the entire army passively forever: once Blue's thrust has been held in
            // check for `contain_counter_secs` with enough ready BGs, launch a counter-flanking
            // `FlankingHook` (keeping BG 0 as the Anvil blocking the salient while surplus BGs
            // sweep west around Blue's exposed outer flank!).
            let min_counter_bgs = if a >= 0.60 { 2 } else { 3 };
            if op.elapsed_secs >= contain_counter_secs && ready_groups.len() >= min_counter_bgs {
                let counter_col = front_col.saturating_sub(1).max(blue_col);
                let north_opt = evaluate_outer_flank(
                    true,
                    counter_col,
                    rows,
                    red_hub_pos,
                    intel,
                    nav,
                    territory,
                    a,
                    cfg,
                );
                let south_opt = evaluate_outer_flank(
                    false,
                    counter_col,
                    rows,
                    red_hub_pos,
                    intel,
                    nav,
                    territory,
                    a,
                    cfg,
                );
                let chosen_north = match (north_opt, south_opt) {
                    (Some(_), None) => Some(true),
                    (None, Some(_)) => Some(false),
                    (Some((ns, _)), Some((ss, _))) => {
                        if (ns - ss).abs() > 8.0 {
                            Some(ns > ss)
                        } else {
                            Some(!is_northern_half)
                        }
                    }
                    (None, None) => None,
                };
                if let Some(hook_north) = chosen_north {
                    op.last_contained_col = thrust_col;
                    op.contain_cooldown_secs = lerp(10.0, 20.0, a);
                    op.switch_to(OperationKind::FlankingHook {
                        hook_north,
                        hook_col: counter_col,
                        turn_inward: false,
                    });
                    return;
                }
            }
            return;
        }
        _ => {}
    }

    // Respect commitment window before switching offensive plans unless BroadFront sees an opening
    let can_replan = match op.kind {
        OperationKind::BroadFront => {
            op.elapsed_secs >= lerp(8.0, 3.0, a) || ready_groups.len() >= 2
        }
        _ => op.elapsed_secs >= max_op_duration,
    };
    if !can_replan || ready_groups.len() < 2 || front_col <= blue_col {
        if (ready_groups.len() < 2 || (front_col <= blue_col && op.elapsed_secs >= max_op_duration))
            && op.kind != OperationKind::BroadFront
        {
            op.switch_to(OperationKind::BroadFront);
        }
        return;
    }
    if op.kind != OperationKind::BroadFront && op.elapsed_secs < min_op_duration {
        return;
    }

    // 3. Evaluate Phase C offensive opportunities (Feint & Shift, Flanking Hook, Local Breakthrough)
    let next_col = front_col.saturating_sub(1).max(blue_col);
    if !column_has_reachable_sector(next_col, rows, red_hub_pos, nav, cfg) {
        if op.kind != OperationKind::BroadFront && op.elapsed_secs >= max_op_duration {
            op.switch_to(OperationKind::BroadFront);
        }
        return;
    }

    // 3a. Feint & Shift when deadlocked in a high-attrition stalemate with >= 3 ready BGs
    if ready_groups.len() >= 3 && intel.stalemate_secs >= stalemate_trigger {
        let feint_north = intel
            .blue_concentration_centroid()
            .map(|(_, avg_row, _)| avg_row < rows as f32 * 0.5)
            .unwrap_or_else(|| match strategy.style {
                FrontAdvanceStyle::RollingEchelonNorth => true,
                FrontAdvanceStyle::RollingEchelonSouth => false,
                _ => strategy.active_push_row >= rows / 2,
            });
        let feint_gid = ready_groups.last().unwrap().0;
        op.switch_to(OperationKind::FeintAndShift {
            feint_group_id: feint_gid,
            feint_north,
            exploiting: false,
        });
        return;
    }

    // 3b. Flanking Hook: works both when Blue skews to one half AND when Blue forms a fortified
    //     center wall leaving the North and/or South map edges wide open!
    let blue_centroid = intel.blue_concentration_centroid();
    let mid_r = rows / 2;
    let center_cells: Vec<(usize, usize)> = [mid_r.saturating_sub(1), mid_r]
        .into_iter()
        .filter(|&r| r < rows)
        .map(|r| (next_col, r))
        .collect();
    let (center_bf, _) = lane_territory_fractions(&center_cells, territory, cfg);
    let has_blue_anchor = blue_centroid.is_some_and(|(_, _, pwr)| pwr >= 6.0) || center_bf >= 0.20;

    if has_blue_anchor && next_col + 1 < cols {
        let north_opt = evaluate_outer_flank(
            true,
            next_col,
            rows,
            red_hub_pos,
            intel,
            nav,
            territory,
            a,
            cfg,
        );
        let south_opt = evaluate_outer_flank(
            false,
            next_col,
            rows,
            red_hub_pos,
            intel,
            nav,
            territory,
            a,
            cfg,
        );
        let mid_row = (rows as f32 - 1.0) * 0.5;
        let chosen_north = match (north_opt, south_opt) {
            (Some(_), None) => Some(true),
            (None, Some(_)) => Some(false),
            (Some((ns, _)), Some((ss, _))) => {
                // If Blue is clearly skewed to one half, hook the opposite flank;
                // if Blue is massed in the center, vary North vs South using match strategy,
                // dynamic push focus, and `flank_toggle`.
                if let Some((_, avg_row, _)) = blue_centroid
                    && (avg_row - mid_row).abs() >= 0.85
                {
                    Some(avg_row < mid_row)
                } else if (ns - ss).abs() > 8.0 {
                    Some(ns > ss)
                } else {
                    match strategy.style {
                        FrontAdvanceStyle::RollingEchelonNorth => Some(true),
                        FrontAdvanceStyle::RollingEchelonSouth => Some(false),
                        _ => {
                            op.flank_toggle = !op.flank_toggle;
                            Some(op.flank_toggle ^ (strategy.active_push_row >= rows / 2))
                        }
                    }
                }
            }
            (None, None) => None,
        };
        if let Some(hook_north) = chosen_north {
            op.switch_to(OperationKind::FlankingHook {
                hook_north,
                hook_col: next_col,
                turn_inward: false,
            });
            return;
        }
    }

    // 3c. Local Breakthrough (Schwerpunkt) when Blue is heavily fortified in one row along
    //     `front_col` while another dry row in `next_col` is weakly held / unclaimed
    let mut strongest_blue: Option<(f32, usize)> = None;
    let mut weakest_dry: Option<(f32, usize)> = None;
    for r in 0..rows {
        let front_pwr = intel.lane_blue_power(&[(front_col, r)], true);
        let (front_bf, _) = lane_territory_fractions(&[(front_col, r)], territory, cfg);
        let resistance = front_pwr + front_bf * 10.0;
        if strongest_blue.is_none_or(|(s, _)| resistance > s) {
            strongest_blue = Some((resistance, r));
        }

        let dry = lane_dry_fraction(&[(next_col, r)], nav, cfg);
        if dry >= 0.45
            && !is_sector_majority_lake((next_col, r), nav, cfg)
            && is_sector_reachable_from(
                red_hub_pos,
                (next_col, r),
                SectorLineOrientation::NorthSouth,
                nav,
                cfg,
            )
        {
            let next_pwr = intel.lane_blue_power(&[(next_col, r)], false);
            let heat = intel.lane_attrition(&[(next_col, r)]);
            let (next_bf, _) = lane_territory_fractions(&[(next_col, r)], territory, cfg);
            let strat_bias = strategy.row_bias.get(r).copied().unwrap_or(0.0) * 0.25;
            let cost = next_pwr + heat * 0.8 + next_bf * 8.0 - strat_bias;
            if weakest_dry.is_none_or(|(w, _)| cost < w) {
                weakest_dry = Some((cost, r));
            }
        }
    }
    let min_strong_res = lerp(8.0, 4.5, a);
    let max_weak_cost = lerp(3.0, 6.5, a);
    if let (Some((strong_res, pin_row)), Some((weak_cost, focus_row))) =
        (strongest_blue, weakest_dry)
        && strong_res >= min_strong_res
        && weak_cost <= max_weak_cost
        && pin_row.abs_diff(focus_row) >= 1
    {
        op.switch_to(OperationKind::LocalBreakthrough {
            focus_row,
            pin_row,
            target_col: next_col,
        });
        return;
    }

    // Default fallback: cohesive BroadFront
    if op.kind != OperationKind::BroadFront && op.elapsed_secs >= max_op_duration {
        op.switch_to(OperationKind::BroadFront);
    }
}

/// Executes non-BroadFront coordinated operations by assigning concrete Hold + Retreat sector
/// lines (including narrow 1-sector spearheads and East-West L-corner / inward hooks) to ready
/// Red battle groups. Returns `true` if the operation handled ready-group orders this tick.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_coordinated_operation(
    op: &mut OperationState,
    bgs: &mut BattleGroupsState,
    ready_groups: &[(u32, usize)],
    front_col: &mut usize,
    red_col: usize,
    red_row: usize,
    hub_shield_col: usize,
    blue_col: usize,
    blue_row: usize,
    cols: usize,
    rows: usize,
    bands: &[Vec<usize>],
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    nav: &NavGrid,
    territory: &TerritoryState,
    hub_threat: &HubThreat,
    intel: &SectorIntelGrid,
    strategy: &FrontStrategy,
    aggressiveness: f32,
    cfg: &GameConfig,
) -> bool {
    let red_hub_cell = (red_col, red_row);
    let center_row = (red_row + blue_row) / 2;
    match op.kind.clone() {
        OperationKind::BroadFront => false,

        OperationKind::DefendHub {
            level,
            target_col,
            target_row,
        } => {
            if op.orders_applied {
                return true;
            }
            let fallback_threats = [((target_col, target_row), 10.0_f32)];
            let threats: &[((usize, usize), f32)] = if hub_threat.threat_sectors.is_empty() {
                &fallback_threats
            } else {
                &hub_threat.threat_sectors
            };

            // Proximity-scaled commitment:
            // - Critical (<= 3 sectors from Hub or on/behind Hub): commit ALL ready BGs.
            // - High (deep in Red's half, <= 6 sectors from Hub): commit enough BGs to match
            //   and counterattack the threat (minimum 2 BGs when available, all if <= 2 BGs).
            let commit_count = match level {
                HubThreatLevel::Critical => ready_groups.len(),
                HubThreatLevel::High => {
                    let needed = ((hub_threat.total_threat_power / 16.0).ceil() as usize) + 1;
                    needed.clamp(ready_groups.len().min(2), ready_groups.len())
                }
                HubThreatLevel::None => ready_groups.len(),
            };

            let committed_power: f32 = ready_groups
                .iter()
                .take(commit_count)
                .filter_map(|&(gid, _)| bgs.group(Faction::Red, gid))
                .map(bg_combat_power)
                .sum();
            let have_local_parity = committed_power >= hub_threat.total_threat_power * 0.85;

            for (idx, &(gid, _)) in ready_groups.iter().take(commit_count).enumerate() {
                let ((tc, tr), tpwr) = if idx < threats.len() {
                    threats[idx]
                } else {
                    threats[idx % threats.len()]
                };
                let threat_cell = (tc, tr);
                let my_power = bgs
                    .group(Faction::Red, gid)
                    .map(bg_combat_power)
                    .unwrap_or(15.0);
                let on_hub_doorstep =
                    (tc.abs_diff(red_col) <= 1 && tr.abs_diff(red_row) <= 1) || tc >= red_col;
                let direct_counterattack =
                    on_hub_doorstep || have_local_parity || my_power >= tpwr * 0.85;

                // Determine the ideal sector for this BG:
                // - Primary assignment per threat: counterattack directly into `(tc, tr)` when on
                //   the Hub's doorstep or when Red has parity; otherwise block 1 step toward Hub.
                // - Supporting BGs (extra BGs beyond distinct threats): take an adjacent flanking
                //   / crossfire sector (North or South of the threat, or between threat & Hub) so
                //   Red converges on and crushes Blue's invading BGs together.
                let preferred = if idx < threats.len() {
                    if direct_counterattack {
                        threat_cell
                    } else {
                        let step_c = match tc.cmp(&red_col) {
                            std::cmp::Ordering::Less => (tc + 1).min(red_col),
                            std::cmp::Ordering::Greater => tc.saturating_sub(1),
                            std::cmp::Ordering::Equal => tc,
                        };
                        let step_r = match tr.cmp(&red_row) {
                            std::cmp::Ordering::Less if tc.abs_diff(red_col) <= 1 => {
                                (tr + 1).min(rows.saturating_sub(1))
                            }
                            std::cmp::Ordering::Greater if tc.abs_diff(red_col) <= 1 => {
                                tr.saturating_sub(1)
                            }
                            _ => tr,
                        };
                        (step_c, step_r)
                    }
                } else {
                    // Supporting BG: pick an adjacent N/S crossfire cell or Hub-side screen cell
                    let prefer_north = tr <= red_row;
                    let adj_r = if prefer_north && tr + 1 < rows {
                        tr + 1
                    } else if !prefer_north && tr > 0 {
                        tr - 1
                    } else if tr + 1 < rows {
                        tr + 1
                    } else {
                        tr.saturating_sub(1)
                    };
                    let flank_c = if direct_counterattack {
                        tc
                    } else {
                        (tc + 1).min(red_col)
                    };
                    (flank_c, adj_r)
                };

                if let Some(chosen) = pick_hub_defense_cell(
                    bgs,
                    gid,
                    preferred,
                    threat_cell,
                    red_hub_cell,
                    red_hub_pos,
                    cols,
                    rows,
                    nav,
                    cfg,
                ) {
                    let (orient, desired_ew_north, want_ns_east) =
                        defense_line_facing(chosen, threat_cell, red_hub_cell);
                    assign_hold_with_retreat(
                        bgs,
                        gid,
                        vec![chosen],
                        orient,
                        desired_ew_north,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                    if orient == SectorLineOrientation::NorthSouth {
                        ensure_ns_facing_east(bgs, gid, want_ns_east, blue_hub_pos, cfg);
                    }
                }
            }

            // Surplus ready BGs (only possible in High threat with >= 3 BGs that already
            // outnumber the threat): seal all remaining uncovered front rows.
            let task_ids: HashSet<u32> = ready_groups
                .iter()
                .take(commit_count)
                .map(|&(id, _)| id)
                .collect();
            let surplus_ids: Vec<u32> = ready_groups
                .iter()
                .skip(commit_count)
                .map(|&(id, _)| id)
                .collect();
            assign_surplus_front_screen(
                bgs,
                &surplus_ids,
                &task_ids,
                (*front_col).min(hub_shield_col),
                hub_shield_col,
                blue_col,
                cols,
                rows,
                red_row,
                center_row,
                red_hub_pos,
                blue_hub_pos,
                strategy,
                intel,
                nav,
                territory,
                cfg,
            );

            // Anchor `front_col` to the active defense/counterattack column (if reachable) so
            // BroadFront resumes cleanly from here once the Hub threat is neutralized.
            let def_col = target_col.min(hub_shield_col);
            if column_has_reachable_sector(def_col, rows, red_hub_pos, nav, cfg) {
                *front_col = def_col;
            }
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }

        OperationKind::ContainThrust {
            thrust_col,
            thrust_row,
            is_northern_half,
        } => {
            if op.orders_applied {
                return true;
            }
            let block_col = (thrust_col + 1).min(hub_shield_col);
            // Blocker BG: N/S Hold line directly east of Blue's thrust
            if let Some(&(blocker_gid, _)) = ready_groups.first() {
                let mut rows_pref = vec![thrust_row];
                if thrust_row + 1 < rows {
                    rows_pref.push(thrust_row + 1);
                }
                if thrust_row > 0 {
                    rows_pref.push(thrust_row - 1);
                }
                if let Some(cell) = pick_single_sector_near(
                    bgs,
                    blocker_gid,
                    block_col,
                    &rows_pref,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                ) {
                    let mut hold_cells = vec![cell];
                    let second_row = if is_northern_half && cell.1 > 0 {
                        Some(cell.1 - 1)
                    } else if !is_northern_half && cell.1 + 1 < rows {
                        Some(cell.1 + 1)
                    } else {
                        None
                    };
                    if let Some(r2) = second_row
                        && !is_sector_majority_lake((block_col, r2), nav, cfg)
                        && is_sector_reachable_from(
                            red_hub_pos,
                            (block_col, r2),
                            SectorLineOrientation::NorthSouth,
                            nav,
                            cfg,
                        )
                        && !bgs.is_sector_taken_by_other_group(
                            Faction::Red,
                            blocker_gid,
                            (block_col, r2),
                        )
                    {
                        hold_cells.push((block_col, r2));
                        hold_cells.sort_by_key(|c| c.1);
                    }
                    assign_hold_with_retreat(
                        bgs,
                        blocker_gid,
                        hold_cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                }
            }

            // Second ready BG: East-West L-corner sector sealing the exposed flank of Blue's thrust
            if let Some(&(flank_gid, _)) = ready_groups.get(1) {
                let flank_rows: Vec<usize> = if is_northern_half {
                    // Seal south of a northern thrust, facing North (+Y) into the thrust
                    (0..thrust_row).rev().collect()
                } else {
                    // Seal north of a southern thrust, facing South (-Y) into the thrust
                    ((thrust_row + 1)..rows).collect()
                };
                let ew_col = if thrust_col >= block_col {
                    block_col.saturating_sub(1)
                } else {
                    thrust_col.min(hub_shield_col)
                };
                if let Some(flank_cell) = pick_single_sector_near(
                    bgs,
                    flank_gid,
                    ew_col,
                    &flank_rows,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::EastWest,
                    nav,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        flank_gid,
                        vec![flank_cell],
                        SectorLineOrientation::EastWest,
                        Some(is_northern_half), // face North if sealing south of northern thrust, else South
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                }
            }

            // Surplus ready BGs (BG 3+): let BG 3 launch an active counter-flank West if an
            // outer flank is wide open, and assign all other surplus BGs to seal the remaining
            // uncovered front rows so containment never rips holes across the map.
            let mut task_ids: HashSet<u32> =
                ready_groups.iter().take(2).map(|&(id, _)| id).collect();
            let mut screen_ids: Vec<u32> = Vec::new();
            let counter_col = block_col.saturating_sub(1).max(blue_col);
            for (extra_i, &(gid, _)) in ready_groups.iter().skip(2).enumerate() {
                if extra_i == 0 {
                    let try_north = !is_northern_half;
                    let outer_rows: Vec<usize> = if try_north {
                        (0..rows).rev().collect()
                    } else {
                        (0..rows).collect()
                    };
                    let flank_viable = evaluate_outer_flank(
                        try_north,
                        counter_col,
                        rows,
                        red_hub_pos,
                        intel,
                        nav,
                        territory,
                        aggressiveness,
                        cfg,
                    )
                    .is_some();
                    if flank_viable
                        && let Some(cell) = pick_single_sector_near(
                            bgs,
                            gid,
                            counter_col,
                            &outer_rows,
                            rows,
                            red_hub_pos,
                            SectorLineOrientation::NorthSouth,
                            nav,
                            cfg,
                        )
                    {
                        assign_hold_with_retreat(
                            bgs,
                            gid,
                            vec![cell],
                            SectorLineOrientation::NorthSouth,
                            None,
                            hub_shield_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            nav,
                            cfg,
                        );
                        task_ids.insert(gid);
                        continue;
                    }
                }
                screen_ids.push(gid);
            }
            assign_surplus_front_screen(
                bgs,
                &screen_ids,
                &task_ids,
                block_col,
                hub_shield_col,
                blue_col,
                cols,
                rows,
                red_row,
                center_row,
                red_hub_pos,
                blue_hub_pos,
                strategy,
                intel,
                nav,
                territory,
                cfg,
            );
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }

        OperationKind::LocalBreakthrough {
            focus_row,
            pin_row,
            target_col,
        } => {
            if op.orders_applied {
                return true;
            }
            // Pinning BG (first ready BG): holds wider 2-sector line on `front_col` opposite `pin_row`
            if let Some(&(pin_gid, _)) = ready_groups.first() {
                let mut pin_rows = vec![pin_row];
                for delta in 1..rows {
                    if pin_row + delta < rows {
                        pin_rows.push(pin_row + delta);
                    }
                    if pin_row >= delta {
                        pin_rows.push(pin_row - delta);
                    }
                }
                if let Some(c0) = pick_single_sector_near(
                    bgs,
                    pin_gid,
                    *front_col,
                    &pin_rows,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                ) {
                    let mut pin_cells = vec![c0];
                    let adj_r = if c0.1 + 1 < rows && c0.1 + 1 != focus_row {
                        Some(c0.1 + 1)
                    } else if c0.1 > 0 && c0.1 - 1 != focus_row {
                        Some(c0.1 - 1)
                    } else {
                        None
                    };
                    if let Some(r2) = adj_r
                        && !is_sector_majority_lake((*front_col, r2), nav, cfg)
                        && is_sector_reachable_from(
                            red_hub_pos,
                            (*front_col, r2),
                            SectorLineOrientation::NorthSouth,
                            nav,
                            cfg,
                        )
                        && !bgs.is_sector_taken_by_other_group(
                            Faction::Red,
                            pin_gid,
                            (*front_col, r2),
                        )
                    {
                        pin_cells.push((*front_col, r2));
                        pin_cells.sort_by_key(|c| c.1);
                    }
                    assign_hold_with_retreat(
                        bgs,
                        pin_gid,
                        pin_cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                }
            }

            // Assault BGs: commit 1-2 BGs as a concentrated spearhead around `focus_row`, while
            // all remaining ready BGs hold the unified front screen across every uncovered row!
            let mut focus_rows = vec![focus_row];
            for delta in 1..rows {
                if focus_row + delta < rows {
                    focus_rows.push(focus_row + delta);
                }
                if focus_row >= delta {
                    focus_rows.push(focus_row - delta);
                }
            }
            let assault_count = if ready_groups.len() >= 5 { 2 } else { 1 };
            let mut task_ids: HashSet<u32> = ready_groups
                .iter()
                .take(1 + assault_count)
                .map(|&(id, _)| id)
                .collect();
            for &(assault_gid, _) in ready_groups.iter().skip(1).take(assault_count) {
                if let Some(cell) = pick_single_sector_near(
                    bgs,
                    assault_gid,
                    target_col,
                    &focus_rows,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        assault_gid,
                        vec![cell],
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                } else {
                    task_ids.remove(&assault_gid);
                }
            }
            let screen_ids: Vec<u32> = ready_groups
                .iter()
                .skip(1 + assault_count)
                .map(|&(id, _)| id)
                .collect();
            assign_surplus_front_screen(
                bgs,
                &screen_ids,
                &task_ids,
                (*front_col).min(hub_shield_col),
                hub_shield_col,
                blue_col,
                cols,
                rows,
                red_row,
                center_row,
                red_hub_pos,
                blue_hub_pos,
                strategy,
                intel,
                nav,
                territory,
                cfg,
            );
            if column_has_reachable_sector(target_col, rows, red_hub_pos, nav, cfg) {
                *front_col = (*front_col).min(target_col);
            }
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }

        OperationKind::FlankingHook {
            hook_north,
            hook_col,
            turn_inward,
        } => {
            if op.orders_applied {
                return true;
            }
            // Anvil BG (first ready BG): explicitly anchors on `*front_col` directly across from
            // Blue's main concentration so it pins & blocks Blue while the Hook BG flanks (instead
            // of dodging away from Blue into the same outer lane!).
            if let Some(&(anvil_gid, slot_idx)) = ready_groups.first() {
                let anchor_row = intel
                    .blue_concentration_centroid()
                    .map(|(_, avg_r, _)| {
                        (avg_r.round() as isize).clamp(0, rows as isize - 1) as usize
                    })
                    .unwrap_or(red_row);
                let mut anvil_rows = vec![anchor_row];
                for delta in 1..rows {
                    if anchor_row + delta < rows {
                        anvil_rows.push(anchor_row + delta);
                    }
                    if anchor_row >= delta {
                        anvil_rows.push(anchor_row - delta);
                    }
                }
                if let Some(c0) = pick_single_sector_near(
                    bgs,
                    anvil_gid,
                    (*front_col).min(hub_shield_col),
                    &anvil_rows,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                ) {
                    let mut cells = vec![c0];
                    let adj_r = if hook_north && c0.1 > 0 {
                        Some(c0.1 - 1)
                    } else if !hook_north && c0.1 + 1 < rows {
                        Some(c0.1 + 1)
                    } else {
                        None
                    };
                    if let Some(r2) = adj_r
                        && !is_sector_majority_lake((c0.0, r2), nav, cfg)
                        && is_sector_reachable_from(
                            red_hub_pos,
                            (c0.0, r2),
                            SectorLineOrientation::NorthSouth,
                            nav,
                            cfg,
                        )
                        && !bgs.is_sector_taken_by_other_group(Faction::Red, anvil_gid, (c0.0, r2))
                    {
                        cells.push((c0.0, r2));
                        cells.sort_by_key(|c| c.1);
                    }
                    assign_hold_with_retreat(
                        bgs,
                        anvil_gid,
                        cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                } else if let Some(cells) = pick_advance_lane_cells(
                    bgs,
                    anvil_gid,
                    *front_col,
                    hub_shield_col,
                    blue_col,
                    blue_row,
                    cols,
                    bands,
                    slot_idx,
                    red_hub_pos,
                    nav,
                    territory,
                    intel,
                    aggressiveness,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        anvil_gid,
                        cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                }
            }

            // Hook BG(s): BG 1 drives down the primary outer flank (`hook_north`) and swings inward
            // E/W when `turn_inward == true`. If a 3rd+ BG is available and the OPPOSITE outer
            // flank is also dry & open, launch a simultaneous double-envelopment pincer on both
            // map edges!
            let primary_rows: Vec<usize> = if hook_north {
                (0..rows).rev().collect()
            } else {
                (0..rows).collect()
            };
            let opposite_rows: Vec<usize> = if hook_north {
                (0..rows).collect()
            } else {
                (0..rows).rev().collect()
            };
            let opp_flank_open = evaluate_outer_flank(
                !hook_north,
                hook_col,
                rows,
                red_hub_pos,
                intel,
                nav,
                territory,
                aggressiveness,
                cfg,
            )
            .is_some();

            let hook_slots = if opp_flank_open { 2usize } else { 1usize };
            let mut task_ids: HashSet<u32> = ready_groups
                .iter()
                .take(1 + hook_slots)
                .map(|&(id, _)| id)
                .collect();
            for (hook_idx, &(hook_gid, _)) in
                ready_groups.iter().skip(1).take(hook_slots).enumerate()
            {
                // First hook BG takes the primary flank; second hook BG takes the opposite outer
                // flank if open (double pincer). Remaining BGs (BG 4+ or BG 3+ on single hook)
                // maintain the unified front screen across all uncovered interior rows!
                let use_opposite = hook_idx == 1 && opp_flank_open;
                let this_north = if use_opposite {
                    !hook_north
                } else {
                    hook_north
                };
                let target_rows = if use_opposite {
                    &opposite_rows
                } else {
                    &primary_rows
                };
                if turn_inward {
                    if let Some(c0) = pick_single_sector_near(
                        bgs,
                        hook_gid,
                        hook_col,
                        target_rows,
                        rows,
                        red_hub_pos,
                        SectorLineOrientation::EastWest,
                        nav,
                        cfg,
                    ) {
                        let mut cells = vec![c0];
                        let east_c = (c0.0 + 1).min(hub_shield_col);
                        if east_c != c0.0
                            && !is_sector_majority_lake((east_c, c0.1), nav, cfg)
                            && is_sector_reachable_from(
                                red_hub_pos,
                                (east_c, c0.1),
                                SectorLineOrientation::EastWest,
                                nav,
                                cfg,
                            )
                            && !bgs.is_sector_taken_by_other_group(
                                Faction::Red,
                                hook_gid,
                                (east_c, c0.1),
                            )
                        {
                            cells.push((east_c, c0.1));
                        }
                        assign_hold_with_retreat(
                            bgs,
                            hook_gid,
                            cells,
                            SectorLineOrientation::EastWest,
                            Some(!this_north), // North hook faces South (-Y); South hook faces North (+Y)
                            hub_shield_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            nav,
                            cfg,
                        );
                    }
                } else if let Some(c0) = pick_single_sector_near(
                    bgs,
                    hook_gid,
                    hook_col,
                    target_rows,
                    rows,
                    red_hub_pos,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        hook_gid,
                        vec![c0],
                        SectorLineOrientation::NorthSouth,
                        None,
                        hub_shield_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        nav,
                        cfg,
                    );
                } else {
                    task_ids.remove(&hook_gid);
                }
            }
            // Pull the front screen forward behind a deep flanking hook in neutral territory
            let screen_col = (*front_col)
                .min(hook_col + strategy.max_salient_lead.max(1))
                .min(hub_shield_col);
            let screen_ids: Vec<u32> = ready_groups
                .iter()
                .skip(1 + hook_slots)
                .map(|&(id, _)| id)
                .collect();
            assign_surplus_front_screen(
                bgs,
                &screen_ids,
                &task_ids,
                screen_col,
                hub_shield_col,
                blue_col,
                cols,
                rows,
                red_row,
                center_row,
                red_hub_pos,
                blue_hub_pos,
                strategy,
                intel,
                nav,
                territory,
                cfg,
            );
            if screen_col < *front_col
                && column_has_reachable_sector(screen_col, rows, red_hub_pos, nav, cfg)
            {
                *front_col = screen_col;
            }
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }

        OperationKind::FeintAndShift {
            feint_group_id,
            feint_north,
            exploiting,
        } => {
            if op.orders_applied {
                return true;
            }
            let next_col = front_col.saturating_sub(1).max(blue_col);
            let feint_rows: Vec<usize> = if feint_north {
                (0..rows).rev().collect()
            } else {
                (0..rows).collect()
            };
            let exploit_rows: Vec<usize> = if feint_north {
                (0..rows).collect()
            } else {
                (0..rows).rev().collect()
            };

            let mut task_ids: HashSet<u32> = HashSet::new();
            let mut exploit_assigned = 0usize;
            let max_exploit_bgs = 2usize;
            let mut screen_ids: Vec<u32> = Vec::new();
            for &(gid, _) in ready_groups {
                if gid == feint_group_id {
                    if let Some(cell) = pick_single_sector_near(
                        bgs,
                        gid,
                        next_col,
                        &feint_rows,
                        rows,
                        red_hub_pos,
                        SectorLineOrientation::NorthSouth,
                        nav,
                        cfg,
                    ) {
                        assign_hold_with_retreat(
                            bgs,
                            gid,
                            vec![cell],
                            SectorLineOrientation::NorthSouth,
                            None,
                            hub_shield_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            nav,
                            cfg,
                        );
                        task_ids.insert(gid);
                    }
                } else if exploiting && exploit_assigned < max_exploit_bgs {
                    if let Some(cell) = pick_single_sector_near(
                        bgs,
                        gid,
                        next_col,
                        &exploit_rows,
                        rows,
                        red_hub_pos,
                        SectorLineOrientation::NorthSouth,
                        nav,
                        cfg,
                    ) {
                        assign_hold_with_retreat(
                            bgs,
                            gid,
                            vec![cell],
                            SectorLineOrientation::NorthSouth,
                            None,
                            hub_shield_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            nav,
                            cfg,
                        );
                        task_ids.insert(gid);
                        exploit_assigned += 1;
                    }
                } else {
                    screen_ids.push(gid);
                }
            }
            assign_surplus_front_screen(
                bgs,
                &screen_ids,
                &task_ids,
                if exploiting { next_col } else { *front_col },
                hub_shield_col,
                blue_col,
                cols,
                rows,
                red_row,
                center_row,
                red_hub_pos,
                blue_hub_pos,
                strategy,
                intel,
                nav,
                territory,
                cfg,
            );
            if exploiting && column_has_reachable_sector(next_col, rows, red_hub_pos, nav, cfg) {
                *front_col = next_col;
            }
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }
    }
}
