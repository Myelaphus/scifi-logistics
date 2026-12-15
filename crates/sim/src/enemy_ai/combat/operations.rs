use bevy::prelude::*;
use std::collections::HashMap;

use crate::battle_groups::{BattleGroupsState, SectorLineOrientation};
use crate::config::GameConfig;
use crate::enemy_ai::combat::intel::{BlueThrust, SectorIntelGrid};
use crate::enemy_ai::combat::tactics::{
    assign_hold_with_retreat, lane_dry_fraction, lane_territory_fractions, pick_advance_lane_cells,
    pick_single_sector_near,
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
        if crate::battle_groups::is_sector_majority_lake(cell, nav, cfg) {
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
    ready_groups: &[(u32, usize)],
    group_arrived: &HashMap<u32, bool>,
    intel: &SectorIntelGrid,
    nav: &NavGrid,
    territory: &TerritoryState,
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

    // 1. Phase B high-priority reactive check: if Blue launches an eastern salient/thrust past
    //    Red's frontline (or surges hard into `front_col`), contain it — UNLESS we just broke out
    //    into a counter-flanking offensive and Blue hasn't pushed any deeper east.
    let thrust_opt: Option<BlueThrust> = if front_col > blue_col {
        intel.detect_blue_thrust(front_col, red_col, territory, a, cfg)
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
            if assault_arrived
                && focus_blue_pwr < 3.0
                && target_col > blue_col
                && op.elapsed_secs >= min_op_duration * 0.6
            {
                op.kind = OperationKind::LocalBreakthrough {
                    focus_row,
                    pin_row,
                    target_col: target_col.saturating_sub(1).max(blue_col),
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
                if hook_col > blue_col {
                    op.kind = OperationKind::FlankingHook {
                        hook_north,
                        hook_col: hook_col.saturating_sub(1).max(blue_col),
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
                let north_opt =
                    evaluate_outer_flank(true, counter_col, rows, intel, nav, territory, a, cfg);
                let south_opt =
                    evaluate_outer_flank(false, counter_col, rows, intel, nav, territory, a, cfg);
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

    // 3a. Feint & Shift when deadlocked in a high-attrition stalemate with >= 3 ready BGs
    if ready_groups.len() >= 3 && intel.stalemate_secs >= stalemate_trigger {
        let feint_north = intel
            .blue_concentration_centroid()
            .is_none_or(|(_, avg_row, _)| avg_row < rows as f32 * 0.5);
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
        let north_opt = evaluate_outer_flank(true, next_col, rows, intel, nav, territory, a, cfg);
        let south_opt = evaluate_outer_flank(false, next_col, rows, intel, nav, territory, a, cfg);
        let mid_row = (rows as f32 - 1.0) * 0.5;
        let chosen_north = match (north_opt, south_opt) {
            (Some(_), None) => Some(true),
            (None, Some(_)) => Some(false),
            (Some((ns, _)), Some((ss, _))) => {
                // If Blue is clearly skewed to one half, hook the opposite flank;
                // if Blue is massed in the center, pick the stronger open edge (breaking ties
                // with `flank_toggle` so Red exploits both North and South unpredictably).
                if let Some((_, avg_row, _)) = blue_centroid
                    && (avg_row - mid_row).abs() >= 0.85
                {
                    Some(avg_row < mid_row)
                } else if (ns - ss).abs() > 8.0 {
                    Some(ns > ss)
                } else {
                    op.flank_toggle = !op.flank_toggle;
                    Some(op.flank_toggle)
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
        if dry >= 0.45 {
            let next_pwr = intel.lane_blue_power(&[(next_col, r)], false);
            let heat = intel.lane_attrition(&[(next_col, r)]);
            let (next_bf, _) = lane_territory_fractions(&[(next_col, r)], territory, cfg);
            let cost = next_pwr + heat * 0.8 + next_bf * 8.0;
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
    blue_col: usize,
    blue_row: usize,
    cols: usize,
    rows: usize,
    bands: &[Vec<usize>],
    red_hub_pos: Vec2,
    blue_hub_pos: Option<Vec2>,
    nav: &NavGrid,
    territory: &TerritoryState,
    intel: &SectorIntelGrid,
    aggressiveness: f32,
    cfg: &GameConfig,
) -> bool {
    match op.kind.clone() {
        OperationKind::BroadFront => false,

        OperationKind::ContainThrust {
            thrust_col,
            thrust_row,
            is_northern_half,
        } => {
            if op.orders_applied {
                return true;
            }
            let block_col = (thrust_col + 1).min(red_col);
            // Blocker BG: N/S Hold line directly east of Blue's thrust
            if let Some(&(blocker_gid, _)) = ready_groups.first() {
                let mut rows_pref = vec![thrust_row];
                if thrust_row + 1 < rows {
                    rows_pref.push(thrust_row + 1);
                }
                if thrust_row > 0 {
                    rows_pref.push(thrust_row - 1);
                }
                if let Some(cell) =
                    pick_single_sector_near(bgs, blocker_gid, block_col, &rows_pref, rows, nav, cfg)
                {
                    let mut hold_cells = vec![cell];
                    let second_row = if is_northern_half && cell.1 > 0 {
                        Some(cell.1 - 1)
                    } else if !is_northern_half && cell.1 + 1 < rows {
                        Some(cell.1 + 1)
                    } else {
                        None
                    };
                    if let Some(r2) = second_row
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
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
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
                    thrust_col.min(red_col)
                };
                if let Some(flank_cell) =
                    pick_single_sector_near(bgs, flank_gid, ew_col, &flank_rows, rows, nav, cfg)
                {
                    assign_hold_with_retreat(
                        bgs,
                        flank_gid,
                        vec![flank_cell],
                        SectorLineOrientation::EastWest,
                        Some(is_northern_half), // face North if sealing south of northern thrust, else South
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                }
            }

            // Surplus ready BGs (BG 3+): do NOT park passively on `block_col`! Send them west on
            // active counter-flanking / exploratory pushes down the open North and South edges.
            let counter_col = block_col.saturating_sub(1).max(blue_col);
            for (extra_i, &(gid, slot_idx)) in ready_groups.iter().skip(2).enumerate() {
                let try_north = (extra_i % 2 == 0) != is_northern_half;
                let outer_rows: Vec<usize> = if try_north {
                    (0..rows).rev().collect()
                } else {
                    (0..rows).collect()
                };
                let flank_viable = evaluate_outer_flank(
                    try_north,
                    counter_col,
                    rows,
                    intel,
                    nav,
                    territory,
                    aggressiveness,
                    cfg,
                )
                .is_some();
                if flank_viable
                    && let Some(cell) =
                        pick_single_sector_near(bgs, gid, counter_col, &outer_rows, rows, nav, cfg)
                {
                    assign_hold_with_retreat(
                        bgs,
                        gid,
                        vec![cell],
                        SectorLineOrientation::NorthSouth,
                        None,
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                } else if let Some(cells) = pick_advance_lane_cells(
                    bgs,
                    gid,
                    block_col,
                    red_col,
                    blue_col,
                    blue_row,
                    cols,
                    bands,
                    slot_idx,
                    nav,
                    territory,
                    intel,
                    aggressiveness,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        gid,
                        cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                }
            }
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
                let mut pin_cells = vec![(*front_col, pin_row)];
                let adj_r = if pin_row + 1 < rows && pin_row + 1 != focus_row {
                    Some(pin_row + 1)
                } else if pin_row > 0 && pin_row - 1 != focus_row {
                    Some(pin_row - 1)
                } else {
                    None
                };
                if let Some(r2) = adj_r
                    && !bgs.is_sector_taken_by_other_group(Faction::Red, pin_gid, (*front_col, r2))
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
                    red_col,
                    cols,
                    red_hub_pos,
                    blue_hub_pos,
                    cfg,
                );
            }

            // Assault BGs: concentrated narrow 1-sector lanes at `target_col` around `focus_row`!
            let mut focus_rows = vec![focus_row];
            for delta in 1..rows {
                if focus_row + delta < rows {
                    focus_rows.push(focus_row + delta);
                }
                if focus_row >= delta {
                    focus_rows.push(focus_row - delta);
                }
            }
            for &(assault_gid, _) in ready_groups.iter().skip(1) {
                if let Some(cell) = pick_single_sector_near(
                    bgs,
                    assault_gid,
                    target_col,
                    &focus_rows,
                    rows,
                    nav,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        assault_gid,
                        vec![cell],
                        SectorLineOrientation::NorthSouth,
                        None,
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                }
            }
            *front_col = (*front_col).min(target_col);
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
            // Anvil BG (first ready BG): holds `front_col` across from Blue's main concentration
            if let Some(&(anvil_gid, slot_idx)) = ready_groups.first()
                && let Some(cells) = pick_advance_lane_cells(
                    bgs,
                    anvil_gid,
                    *front_col,
                    red_col,
                    blue_col,
                    blue_row,
                    cols,
                    bands,
                    slot_idx,
                    nav,
                    territory,
                    intel,
                    aggressiveness,
                    cfg,
                )
            {
                assign_hold_with_retreat(
                    bgs,
                    anvil_gid,
                    cells,
                    SectorLineOrientation::NorthSouth,
                    None,
                    red_col,
                    cols,
                    red_hub_pos,
                    blue_hub_pos,
                    cfg,
                );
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
                intel,
                nav,
                territory,
                aggressiveness,
                cfg,
            )
            .is_some();

            for (hook_idx, &(hook_gid, _)) in ready_groups.iter().skip(1).enumerate() {
                // First hook BG takes the primary flank; second hook BG takes the opposite outer
                // flank if open (double pincer), else reinforces the primary flank.
                let use_opposite = hook_idx % 2 == 1 && opp_flank_open;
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
                        nav,
                        cfg,
                    ) {
                        let mut cells = vec![c0];
                        let east_c = (c0.0 + 1).min(red_col);
                        if east_c != c0.0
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
                            red_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            cfg,
                        );
                    }
                } else if let Some(c0) =
                    pick_single_sector_near(bgs, hook_gid, hook_col, target_rows, rows, nav, cfg)
                {
                    assign_hold_with_retreat(
                        bgs,
                        hook_gid,
                        vec![c0],
                        SectorLineOrientation::NorthSouth,
                        None,
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                }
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

            for &(gid, slot_idx) in ready_groups {
                if gid == feint_group_id {
                    if let Some(cell) =
                        pick_single_sector_near(bgs, gid, next_col, &feint_rows, rows, nav, cfg)
                    {
                        assign_hold_with_retreat(
                            bgs,
                            gid,
                            vec![cell],
                            SectorLineOrientation::NorthSouth,
                            None,
                            red_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            cfg,
                        );
                    }
                } else if exploiting {
                    if let Some(cell) =
                        pick_single_sector_near(bgs, gid, next_col, &exploit_rows, rows, nav, cfg)
                    {
                        assign_hold_with_retreat(
                            bgs,
                            gid,
                            vec![cell],
                            SectorLineOrientation::NorthSouth,
                            None,
                            red_col,
                            cols,
                            red_hub_pos,
                            blue_hub_pos,
                            cfg,
                        );
                    }
                } else if let Some(cells) = pick_advance_lane_cells(
                    bgs,
                    gid,
                    *front_col,
                    red_col,
                    blue_col,
                    blue_row,
                    cols,
                    bands,
                    slot_idx,
                    nav,
                    territory,
                    intel,
                    aggressiveness,
                    cfg,
                ) {
                    assign_hold_with_retreat(
                        bgs,
                        gid,
                        cells,
                        SectorLineOrientation::NorthSouth,
                        None,
                        red_col,
                        cols,
                        red_hub_pos,
                        blue_hub_pos,
                        cfg,
                    );
                }
            }
            if exploiting {
                *front_col = next_col;
            }
            op.orders_applied = true;
            op.applied_group_ids = ready_groups.iter().map(|&(id, _)| id).collect();
            true
        }
    }
}
