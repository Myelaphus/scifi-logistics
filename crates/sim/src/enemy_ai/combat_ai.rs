use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{
    BattleGroupMember, BattleGroupsState, SectorLineOrientation, sector_cell_center,
    sector_cell_for_pos, sector_cell_size, sector_grid_dims,
};
use crate::config::{EnemyAiMode, GameConfig};
use crate::enemy_ai::EnemyAiState;
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

const COMBAT_AI_DECISION_INTERVAL: f32 = 0.5;
const RAPID_ADVANCE_STEP_COOLDOWN: f32 = 3.0;

type RedCombatUnitQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static CombatUnit,
        Option<&'static BattleGroupMember>,
        Has<OverCapDisabled>,
    ),
>;

/// Builds disjoint, contiguous 1-2 row vertical lane bands covering `0..rows`, ordered outward
/// from `center_row` so Red's battle groups form a cohesive frontline from the center outward.
pub(crate) fn build_lane_bands(center_row: usize, rows: usize) -> Vec<Vec<usize>> {
    if rows == 0 {
        return Vec::new();
    }
    if rows == 1 {
        return vec![vec![0]];
    }
    let anchor_lo = center_row.saturating_sub(1).min(rows - 2);
    let mut bands: Vec<Vec<usize>> = Vec::new();
    bands.push(vec![anchor_lo, anchor_lo + 1]);

    let mut north = anchor_lo + 2;
    let mut south = anchor_lo;
    while north < rows || south > 0 {
        if north < rows {
            if north + 1 < rows {
                bands.push(vec![north, north + 1]);
                north += 2;
            } else {
                bands.push(vec![north]);
                north += 1;
            }
        }
        if south > 0 {
            if south >= 2 {
                bands.push(vec![south - 2, south - 1]);
                south -= 2;
            } else {
                bands.push(vec![0]);
                south = 0;
            }
        }
    }
    bands
}

/// Estimates the fraction of dry, passable ground along the N/S centerline of `cells`.
fn lane_dry_fraction(cells: &[(usize, usize)], nav: &NavGrid, cfg: &GameConfig) -> f32 {
    if cells.is_empty() {
        return 0.0;
    }
    let req_clear = cfg.drones.light_combat.body_radius + 2.0;
    let cell_h = sector_cell_size(cfg).y;
    let samples_per_cell = 8usize;
    let mut dry = 0usize;
    let mut total = 0usize;
    for &cell in cells {
        let center = sector_cell_center(cell, cfg);
        let y0 = center.y - cell_h * 0.45;
        let y1 = center.y + cell_h * 0.45;
        for i in 0..samples_per_cell {
            let t = (i as f32 + 0.5) / samples_per_cell as f32;
            let p = Vec2::new(center.x, y0 + (y1 - y0) * t);
            total += 1;
            if nav.exact_clearance(p) >= req_clear {
                dry += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        dry as f32 / total as f32
    }
}

/// Picks the best unoccupied lane of cells at `target_col` (or falling back behind the front
/// toward `red_col`) for battle group `gid`, preferring `preferred_band_idx` while strongly
/// preferring lanes with dry passable frontage (`>= 40%` dry) over submerged lake sectors.
#[allow(clippy::too_many_arguments)]
fn pick_lane_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    target_col: usize,
    red_col: usize,
    cols: usize,
    bands: &[Vec<usize>],
    preferred_band_idx: usize,
    nav: &NavGrid,
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    let mut occupied: HashSet<(usize, usize)> = HashSet::new();
    for g in bgs.groups(Faction::Red) {
        if g.id != gid {
            for &c in &g.hold_sector_line {
                occupied.insert(c);
            }
        }
    }

    // Try target_col first, then step back toward Red Hub if all lanes at target_col are full.
    let mut candidate_cols = vec![target_col.min(cols.saturating_sub(1))];
    let mut back = target_col + 1;
    while back <= red_col && back < cols {
        candidate_cols.push(back);
        back += 1;
    }

    for col in candidate_cols {
        let mut fallback_wet: Option<(f32, Vec<(usize, usize)>)> = None;
        for offset in 0..bands.len() {
            let band = &bands[(preferred_band_idx + offset) % bands.len()];
            let cells: Vec<(usize, usize)> = band.iter().map(|&r| (col, r)).collect();
            if cells.iter().all(|c| !occupied.contains(c)) {
                let dry = lane_dry_fraction(&cells, nav, cfg);
                if dry >= 0.40 {
                    return Some(cells);
                }
                if fallback_wet
                    .as_ref()
                    .is_none_or(|(best_d, _)| dry > *best_d)
                {
                    fallback_wet = Some((dry, cells));
                }
            }
        }
        if let Some((_, best_cells)) = fallback_wet {
            return Some(best_cells);
        }
    }
    None
}

/// First-pass battle-group-driven combat AI for Red:
/// - Assigns every Red battle group a non-overlapping Hold sector line.
/// - Holds battle groups below combat-ready size (75% Light Combat threshold) in place.
/// - Advances combat-ready battle groups **in concert** column-by-column toward Blue's Hub so
///   Red pushes and maintains a cohesive frontline instead of trickling forward piecemeal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_red_battle_group_ai(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    territory: Res<TerritoryState>,
    mut ai: ResMut<EnemyAiState>,
    mut bgs: ResMut<BattleGroupsState>,
    combat_q: RedCombatUnitQuery,
) {
    if cfg.enemy_ai.mode == EnemyAiMode::Disabled {
        return;
    }
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    ai.red_advance_cooldown = (ai.red_advance_cooldown - dt).max(0.0);
    ai.combat_ai_timer += dt;
    if ai.combat_ai_timer < COMBAT_AI_DECISION_INTERVAL {
        return;
    }
    ai.combat_ai_timer = 0.0;

    let Some(red_hub_pos) = territory.red_front.hub_pos else {
        return;
    };
    if bgs.groups(Faction::Red).is_empty() {
        return;
    }

    let (cols, rows) = sector_grid_dims(&cfg);
    let (red_col, red_row) = sector_cell_for_pos(red_hub_pos, &cfg);
    let (blue_col, blue_row) = territory
        .blue_front
        .hub_pos
        .map(|p| sector_cell_for_pos(p, &cfg))
        .unwrap_or((1.min(cols.saturating_sub(1)), red_row));

    let center_row = (red_row + blue_row) / 2;
    let bands = build_lane_bands(center_row, rows);
    if bands.is_empty() {
        return;
    }

    // Initialize coordinated frontline column 2 sectors West of Red Hub (toward Blue)
    let front_col = *ai
        .red_front_col
        .get_or_insert_with(|| red_col.saturating_sub(2).max(blue_col));

    // Count live, ready-to-deploy Red Lights per battle group and how many have reached their Hold sector
    let mut group_total_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_arrived_lights: HashMap<u32, usize> = HashMap::new();
    let mut total_armed_red_lights = 0usize;
    let group_hold_map: HashMap<u32, Vec<(usize, usize)>> = bgs
        .groups(Faction::Red)
        .iter()
        .map(|g| (g.id, g.hold_sector_line.clone()))
        .collect();

    for (faction, drone, tf, health, combat, bg_mem, over_cap) in combat_q.iter() {
        if *faction != Faction::Red
            || drone.kind != DroneKind::LightCombat
            || !combat.ready_to_deploy
            || health.is_destroyed()
            || health.is_disabled(&cfg.health)
            || over_cap
        {
            continue;
        }
        if combat.ammo >= 1.0 {
            total_armed_red_lights += 1;
        }
        if let Some(m) = bg_mem {
            *group_total_lights.entry(m.group_id).or_insert(0) += 1;
            let cell = sector_cell_for_pos(tf.translation.truncate(), &cfg);
            let in_hold = group_hold_map
                .get(&m.group_id)
                .is_some_and(|cells| cells.contains(&cell));
            if combat.on_frontline || in_hold {
                *group_arrived_lights.entry(m.group_id).or_insert(0) += 1;
            }
        }
    }

    let desired_stance = match cfg.enemy_ai.mode {
        EnemyAiMode::Spawner => cfg.enemy_ai.spawner.preset(cfg.enemy_ai.difficulty).stance,
        EnemyAiMode::FullEconomy => {
            if total_armed_red_lights >= 35 {
                MovementStance::RapidAdvance
            } else {
                MovementStance::SlowAdvance
            }
        }
        EnemyAiMode::Disabled => MovementStance::Hold,
    };

    // Snapshot Red battle group ids and combat readiness (same 75% Light Combat threshold)
    let group_infos: Vec<(u32, usize, bool, bool, Option<usize>)> = bgs
        .groups(Faction::Red)
        .iter()
        .enumerate()
        .map(|(slot_idx, g)| {
            let ready = !g.is_below_light_threshold(&cfg);
            let has_hold = g.has_hold_sector_line();
            let hold_col = g.hold_sector_line.first().map(|&(c, _)| c);
            (g.id, slot_idx, ready, has_hold, hold_col)
        })
        .collect();

    // 1. Assign initial Hold lines to any Red battle group without one, and keep any under-strength
    //    (< 75%) battle group holding its assigned staging/defensive sector.
    for &(gid, slot_idx, ready, has_hold, _) in &group_infos {
        if !has_hold {
            let initial_col = if ready || group_infos.iter().all(|x| !x.2) {
                front_col
            } else {
                (front_col + 1).min(red_col)
            };
            if let Some(cells) = pick_lane_cells(
                &bgs,
                gid,
                initial_col,
                red_col,
                cols,
                &bands,
                slot_idx,
                &nav,
                &cfg,
            ) {
                let _ = bgs.set_group_hold_line(Faction::Red, gid, cells, Some(red_hub_pos), &cfg);
                bgs.set_group_hold_orientation(
                    Faction::Red,
                    gid,
                    SectorLineOrientation::NorthSouth,
                );
            }
        }
        if !ready {
            bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
        }
    }

    // 2. Collect all combat-ready (>= 75% Lights) battle groups.
    let ready_groups: Vec<(u32, usize)> = group_infos
        .iter()
        .filter(|&&(_, _, ready, _, _)| ready)
        .map(|&(gid, slot_idx, _, _, _)| (gid, slot_idx))
        .collect();

    if ready_groups.is_empty() {
        return;
    }

    // 3. Bring any lagging ready battle groups up to `front_col` first so the frontline stays
    //    aligned before stepping forward together.
    let mut all_aligned_and_arrived = true;
    for &(gid, slot_idx) in &ready_groups {
        let cur_col = bgs
            .group(Faction::Red, gid)
            .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c));
        if cur_col != Some(front_col) {
            all_aligned_and_arrived = false;
            if let Some(cells) = pick_lane_cells(
                &bgs, gid, front_col, red_col, cols, &bands, slot_idx, &nav, &cfg,
            ) {
                let _ = bgs.set_group_hold_line(Faction::Red, gid, cells, Some(red_hub_pos), &cfg);
                bgs.set_group_hold_orientation(
                    Faction::Red,
                    gid,
                    SectorLineOrientation::NorthSouth,
                );
            }
            bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
            continue;
        }

        let total = group_total_lights.get(&gid).copied().unwrap_or(0);
        let arrived = group_arrived_lights.get(&gid).copied().unwrap_or(0);
        if total == 0 || (arrived as f32 / total as f32) < 0.50 {
            all_aligned_and_arrived = false;
        }
    }

    // 4. Advance all ready battle groups in concert once aligned and formed up.
    if !all_aligned_and_arrived {
        return;
    }
    if !matches!(
        desired_stance,
        MovementStance::SlowAdvance | MovementStance::RapidAdvance
    ) {
        return;
    }

    if front_col > blue_col {
        // Keep ready groups in Hold until the coordinated advance pause finishes
        for &(gid, _) in &ready_groups {
            bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
        }
        if ai.red_advance_cooldown > 0.0 {
            return;
        }

        let next_col = front_col - 1;
        ai.red_front_col = Some(next_col);
        for &(gid, slot_idx) in &ready_groups {
            if let Some(cells) = pick_lane_cells(
                &bgs, gid, next_col, red_col, cols, &bands, slot_idx, &nav, &cfg,
            ) {
                let _ = bgs.set_group_hold_line(Faction::Red, gid, cells, Some(red_hub_pos), &cfg);
                bgs.set_group_hold_orientation(
                    Faction::Red,
                    gid,
                    SectorLineOrientation::NorthSouth,
                );
                bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
            }
        }
        ai.red_advance_cooldown = match desired_stance {
            MovementStance::RapidAdvance => RAPID_ADVANCE_STEP_COOLDOWN,
            _ => cfg.territory.slow_advance_pause_secs,
        };
    } else {
        // Frontline has reached Blue's Hub column -> push directly onto Blue's Hub in concert
        for &(gid, _) in &ready_groups {
            bgs.set_group_stance(Faction::Red, gid, desired_stance);
        }
    }
}
