use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{
    BattleGroupMember, BattleGroupsState, SectorLineOrientation, sector_cell_center,
    sector_cell_for_pos, sector_cell_size, sector_grid_dims,
};
use crate::config::{EnemyAiMode, GameConfig};
use crate::enemy_ai::EnemyAiState;
use crate::fog::FogOfWar;
use crate::nav::NavGrid;
use crate::territory::TerritoryState;
use crate::types::*;

const COMBAT_AI_DECISION_INTERVAL: f32 = 0.5;
const SHATTERED_LIGHT_COUNT: usize = 4;
const SHATTERED_MIN_PEAK: usize = 6;
const ENEMY_THREAT_RADIUS: f32 = 360.0;

type CombatAiUnitQuery<'w, 's> = Query<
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

/// Average `(blue_fraction, red_fraction)` territory ownership across `cells`.
fn lane_territory_fractions(
    cells: &[(usize, usize)],
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> (f32, f32) {
    if cells.is_empty() {
        return (0.0, 0.0);
    }
    let mut blue_sum = 0.0_f32;
    let mut red_sum = 0.0_f32;
    for &c in cells {
        let (bf, rf) = territory.sector_territory_fractions(c, cfg);
        blue_sum += bf;
        red_sum += rf;
    }
    let n = cells.len() as f32;
    (blue_sum / n, red_sum / n)
}

/// Counts visible Blue combat units within `ENEMY_THREAT_RADIUS` of any cell center in `cells`.
fn lane_enemy_threat(cells: &[(usize, usize)], blue_units: &[Vec2], cfg: &GameConfig) -> usize {
    let rad_sq = ENEMY_THREAT_RADIUS * ENEMY_THREAT_RADIUS;
    blue_units
        .iter()
        .filter(|&&bp| {
            cells
                .iter()
                .any(|&c| sector_cell_center(c, cfg).distance_squared(bp) <= rad_sq)
        })
        .count()
}

fn occupied_by_other_red_groups(bgs: &BattleGroupsState, gid: u32) -> HashSet<(usize, usize)> {
    let mut occupied = HashSet::new();
    for g in bgs.groups(Faction::Red) {
        if g.id != gid {
            for &c in &g.hold_sector_line {
                occupied.insert(c);
            }
        }
    }
    occupied
}

/// Picks a safe rear sector (inside Red-controlled or uncontested rear territory, free of Blue
/// territory and visible Blue combat units) for a shattered or under-strength Red battle group
/// to rebuild safely back to combat-ready size (`>= 75%`).
#[allow(clippy::too_many_arguments)]
fn pick_safe_rebuild_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    start_rear_col: usize,
    red_col: usize,
    cols: usize,
    bands: &[Vec<usize>],
    preferred_band_idx: usize,
    nav: &NavGrid,
    territory: &TerritoryState,
    visible_blue: &[Vec2],
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    let occupied = occupied_by_other_red_groups(bgs, gid);
    let min_col = start_rear_col.min(red_col).min(cols.saturating_sub(1));
    let max_col = red_col.min(cols.saturating_sub(1));

    let mut best: Option<(f32, Vec<(usize, usize)>)> = None;
    for col in min_col..=max_col {
        for offset in 0..bands.len() {
            let band = &bands[(preferred_band_idx + offset) % bands.len()];
            let cells: Vec<(usize, usize)> = band.iter().map(|&r| (col, r)).collect();
            if cells.iter().any(|c| occupied.contains(c)) {
                continue;
            }
            let dry = lane_dry_fraction(&cells, nav, cfg);
            let (blue_frac, red_frac) = lane_territory_fractions(&cells, territory, cfg);
            let threat = lane_enemy_threat(&cells, visible_blue, cfg);

            // Strongly prefer completely safe, dry, Red-owned rear sectors near Red Hub.
            let mut score = if dry >= 0.40 {
                80.0
            } else {
                -90.0 + dry * 60.0
            };
            score += red_frac * 65.0;
            score -= blue_frac * 260.0;
            score -= threat as f32 * 95.0;
            // Mild preference for staying reasonably close to the rear Staging column without
            // crowding right on top of Red Hub unless closer columns are contested.
            let dist_from_hub = max_col.saturating_sub(col) as f32;
            score += (2.5 - (dist_from_hub - 1.0).abs()).max(0.0) * 6.0;
            score -= offset as f32 * 4.0;

            if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
                best = Some((score, cells));
            }
        }
    }
    best.map(|(_, cells)| cells)
}

/// Picks the best unoccupied advance/frontline lane at `target_col` for a combat-ready Red
/// battle group, weighting dry passable ground, Red territory backing, Blue territory resistance,
/// and proximity to Blue's Hub lane when assaulting `blue_col`.
#[allow(clippy::too_many_arguments)]
fn pick_advance_lane_cells(
    bgs: &BattleGroupsState,
    gid: u32,
    target_col: usize,
    red_col: usize,
    blue_col: usize,
    blue_row: usize,
    cols: usize,
    bands: &[Vec<usize>],
    preferred_band_idx: usize,
    nav: &NavGrid,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> Option<Vec<(usize, usize)>> {
    let occupied = occupied_by_other_red_groups(bgs, gid);

    let mut candidate_cols = vec![target_col.min(cols.saturating_sub(1))];
    let mut back = target_col + 1;
    while back <= red_col && back < cols {
        candidate_cols.push(back);
        back += 1;
    }

    for col in candidate_cols {
        let mut best_in_col: Option<(f32, Vec<(usize, usize)>)> = None;
        for offset in 0..bands.len() {
            let band = &bands[(preferred_band_idx + offset) % bands.len()];
            let cells: Vec<(usize, usize)> = band.iter().map(|&r| (col, r)).collect();
            if cells.iter().any(|c| occupied.contains(c)) {
                continue;
            }
            let dry = lane_dry_fraction(&cells, nav, cfg);
            let (blue_frac, red_frac) = lane_territory_fractions(&cells, territory, cfg);
            // Measure Red territory backing immediately behind this lane (`col + 1`)
            let backing_cells: Vec<(usize, usize)> = band
                .iter()
                .map(|&r| ((col + 1).min(cols.saturating_sub(1)), r))
                .collect();
            let (_, backing_red_frac) = lane_territory_fractions(&backing_cells, territory, cfg);

            let mut score = if dry >= 0.40 {
                100.0
            } else {
                -80.0 + dry * 50.0
            };
            // Favor sectors anchored by Red territory and expanding into unclaimed/weakly held lanes
            score += backing_red_frac * 35.0 + red_frac * 25.0;
            if col == blue_col && band.contains(&blue_row) {
                // Directly assault Blue's Hub sector once the frontline reaches Blue's column
                score += 65.0;
            } else {
                score -= blue_frac * 30.0;
            }
            score -= offset as f32 * 8.0;

            if best_in_col.as_ref().is_none_or(|(bs, _)| score > *bs) {
                best_in_col = Some((score, cells));
            }
        }
        if let Some((_, best_cells)) = best_in_col {
            return Some(best_cells);
        }
    }
    None
}

/// Computes the westernmost column where Red currently holds meaningful territory (`>= 20%` Red
/// and at least as much Red as Blue in at least one sector), so a wiped-out spearhead resets its
/// frontline anchor back to Red's actual held territory.
fn red_held_frontline_col(
    blue_col: usize,
    red_col: usize,
    rows: usize,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> usize {
    let min_c = blue_col.min(red_col);
    for col in min_c..=red_col {
        for r in 0..rows {
            let (bf, rf) = territory.sector_territory_fractions((col, r), cfg);
            if rf >= 0.20 && rf >= bf {
                return col;
            }
        }
    }
    red_col.saturating_sub(1).max(min_c)
}

/// Battle-group-driven combat AI for Red:
/// - Assigns every Red battle group a non-overlapping Hold sector line (advancing solely by
///   assigning new Hold sectors — no auto-advance stances).
/// - Detects wiped-out/shattered or unsafe under-strength battle groups and immediately pulls
///   their Hold sector back into safe Red territory to rebuild to >= 75% instead of trickling
///   units into enemy fire.
/// - Takes Red and Blue territory ownership into account when choosing rebuild sectors,
///   re-anchoring a collapsed front, and selecting which sectors to advance onto in concert.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_red_battle_group_ai(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    mut ai: ResMut<EnemyAiState>,
    mut bgs: ResMut<BattleGroupsState>,
    combat_q: CombatAiUnitQuery,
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
        ai.rebuilding_groups.clear();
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

    let held_front_col = red_held_frontline_col(blue_col, red_col, rows, &territory, &cfg);
    let initial_front = red_col.saturating_sub(2).max(blue_col).min(held_front_col);
    let mut front_col = *ai.red_front_col.get_or_insert(initial_front);

    // Tally live ready-to-deploy Red Lights per BG, arrival status, and visible Blue combat units
    let mut group_total_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_arrived_lights: HashMap<u32, usize> = HashMap::new();
    let mut total_armed_red_lights = 0usize;
    let mut visible_blue_combat: Vec<Vec2> = Vec::new();
    let group_hold_map: HashMap<u32, Vec<(usize, usize)>> = bgs
        .groups(Faction::Red)
        .iter()
        .map(|g| (g.id, g.hold_sector_line.clone()))
        .collect();

    for (faction, drone, tf, health, combat, bg_mem, over_cap) in combat_q.iter() {
        if health.is_destroyed() || health.is_disabled(&cfg.health) || over_cap {
            continue;
        }
        let pos = tf.translation.truncate();
        if *faction == Faction::Blue {
            if fog.is_visible(Faction::Red, pos) {
                visible_blue_combat.push(pos);
            }
            continue;
        }
        if drone.kind != DroneKind::LightCombat || !combat.ready_to_deploy {
            continue;
        }
        if combat.ammo >= 1.0 {
            total_armed_red_lights += 1;
        }
        if let Some(m) = bg_mem {
            *group_total_lights.entry(m.group_id).or_insert(0) += 1;
            let cell = sector_cell_for_pos(pos, &cfg);
            let in_hold = group_hold_map
                .get(&m.group_id)
                .is_some_and(|cells| cells.contains(&cell));
            if combat.on_frontline || in_hold {
                *group_arrived_lights.entry(m.group_id).or_insert(0) += 1;
            }
        }
    }

    let advance_cooldown = match cfg.enemy_ai.mode {
        EnemyAiMode::Spawner => {
            cfg.enemy_ai
                .spawner
                .preset(cfg.enemy_ai.difficulty)
                .advance_cooldown_secs
        }
        EnemyAiMode::FullEconomy => {
            if total_armed_red_lights >= 35 {
                6.0
            } else {
                10.0
            }
        }
        EnemyAiMode::Disabled => return,
    };

    // Prune rebuilding state for groups that no longer exist
    let alive_ids: HashSet<u32> = bgs.groups(Faction::Red).iter().map(|g| g.id).collect();
    ai.rebuilding_groups.retain(|id| alive_ids.contains(id));

    // Snapshot group readiness, shattered status, and current Hold sector safety
    let group_infos: Vec<_> = bgs
        .groups(Faction::Red)
        .iter()
        .enumerate()
        .map(|(slot_idx, g)| {
            let ready = !g.is_below_light_threshold(&cfg);
            let shattered =
                g.light_count <= SHATTERED_LIGHT_COUNT && g.peak_count >= SHATTERED_MIN_PEAK;
            let has_hold = g.has_hold_sector_line();
            let hold_col = g.hold_sector_line.first().map(|&(c, _)| c);
            let (blue_frac, red_frac) =
                lane_territory_fractions(&g.hold_sector_line, &territory, &cfg);
            let threat = lane_enemy_threat(&g.hold_sector_line, &visible_blue_combat, &cfg);
            (
                g.id, slot_idx, ready, shattered, has_hold, hold_col, blue_frac, red_frac, threat,
            )
        })
        .collect();

    // Update rebuilding status:
    // - Combat-ready (>= 75%) groups exit rebuild mode.
    // - Shattered/wiped-out groups OR under-strength groups sitting on contested/Blue sectors
    //   enter rebuild mode so they pull back to safe Red territory instead of suiciding trickle units!
    for &(gid, _, ready, shattered, has_hold, _, blue_frac, _, threat) in &group_infos {
        if ready {
            ai.rebuilding_groups.remove(&gid);
        } else if shattered || (has_hold && (blue_frac >= 0.08 || threat > 0)) {
            ai.rebuilding_groups.insert(gid);
        }
    }

    // If no combat-ready Red BGs are holding `front_col` (e.g. spearhead was wiped out),
    // re-anchor `red_front_col` back to Red's actual held territory frontline.
    let any_ready_at_front = group_infos
        .iter()
        .any(|&(_, _, ready, _, _, hold_col, _, _, _)| ready && hold_col == Some(front_col));
    if !any_ready_at_front && front_col < held_front_col {
        front_col = held_front_col.max(blue_col);
        ai.red_front_col = Some(front_col);
    }

    // 1. Handle under-strength / rebuilding groups: relocate any shattered, unsafe, or unassigned
    //    under-strength BG strictly behind the frontline into a safe rear Red-owned sector until
    //    it rebuilds back to >= 75% strength.
    let safe_rear_start_col = (held_front_col.max(front_col) + 2).min(red_col);
    for &(gid, slot_idx, ready, _, has_hold, hold_col, blue_frac, red_frac, threat) in &group_infos
    {
        if ready {
            continue;
        }
        bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
        let is_rebuilding = ai.rebuilding_groups.contains(&gid);
        let min_safe_col = if is_rebuilding {
            safe_rear_start_col
        } else {
            held_front_col.min(red_col)
        };
        let hold_is_safe = has_hold
            && blue_frac < 0.05
            && threat == 0
            && hold_col.is_some_and(|c| c >= min_safe_col)
            && (red_frac >= 0.10 || hold_col.is_some_and(|c| c >= red_col.saturating_sub(2)));

        if !has_hold || !hold_is_safe {
            let start_col = if is_rebuilding {
                safe_rear_start_col
            } else {
                (front_col.max(held_front_col) + 1).min(red_col)
            };
            if let Some(cells) = pick_safe_rebuild_cells(
                &bgs,
                gid,
                start_col,
                red_col,
                cols,
                &bands,
                slot_idx,
                &nav,
                &territory,
                &visible_blue_combat,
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
    }

    // 2. Collect all combat-ready (>= 75% Lights) battle groups.
    let ready_groups: Vec<(u32, usize)> = group_infos
        .iter()
        .filter(|&&(_, _, ready, _, _, _, _, _, _)| ready)
        .map(|&(gid, slot_idx, ..)| (gid, slot_idx))
        .collect();

    if ready_groups.is_empty() {
        return;
    }

    // 3. Align lagging combat-ready battle groups onto `front_col` first so the frontline moves
    //    together in concert.
    let mut all_aligned_and_arrived = true;
    for &(gid, slot_idx) in &ready_groups {
        bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
        let cur_col = bgs
            .group(Faction::Red, gid)
            .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c));
        if cur_col != Some(front_col) {
            all_aligned_and_arrived = false;
            if let Some(cells) = pick_advance_lane_cells(
                &bgs, gid, front_col, red_col, blue_col, blue_row, cols, &bands, slot_idx, &nav,
                &territory, &cfg,
            ) {
                let _ = bgs.set_group_hold_line(Faction::Red, gid, cells, Some(red_hub_pos), &cfg);
                bgs.set_group_hold_orientation(
                    Faction::Red,
                    gid,
                    SectorLineOrientation::NorthSouth,
                );
            }
            continue;
        }

        let total = group_total_lights.get(&gid).copied().unwrap_or(0);
        let arrived = group_arrived_lights.get(&gid).copied().unwrap_or(0);
        if total == 0 || (arrived as f32 / total as f32) < 0.50 {
            all_aligned_and_arrived = false;
        }
    }

    // 4. Advance all combat-ready battle groups in concert by assigning the next Hold column
    //    toward Blue's Hub once aligned, formed up, and off advance cooldown.
    if !all_aligned_and_arrived || ai.red_advance_cooldown > 0.0 {
        return;
    }

    if front_col > blue_col {
        let next_col = front_col - 1;
        ai.red_front_col = Some(next_col);
        for &(gid, slot_idx) in &ready_groups {
            if let Some(cells) = pick_advance_lane_cells(
                &bgs, gid, next_col, red_col, blue_col, blue_row, cols, &bands, slot_idx, &nav,
                &territory, &cfg,
            ) {
                let _ = bgs.set_group_hold_line(Faction::Red, gid, cells, Some(red_hub_pos), &cfg);
                bgs.set_group_hold_orientation(
                    Faction::Red,
                    gid,
                    SectorLineOrientation::NorthSouth,
                );
            }
        }
        ai.red_advance_cooldown = advance_cooldown;
    }
}
