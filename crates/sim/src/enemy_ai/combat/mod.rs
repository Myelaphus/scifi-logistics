pub mod frontline;
pub mod intel;
pub mod operations;
pub mod tactics;

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::{
    BattleGroupMember, BattleGroupsState, SectorLineOrientation, is_sector_majority_lake,
    sector_cell_for_pos, sector_grid_dims,
};
use crate::config::{EnemyAiMode, GameConfig};
use crate::core::SimRng;
use crate::enemy_ai::EnemyAiState;
use crate::enemy_ai::combat::frontline::{
    advance_trailing_neutral_and_echelon_probes, partition_rows_for_groups, pick_band_column_cells,
    reconcile_unified_front_coverage, sort_groups_south_to_north,
};
use crate::enemy_ai::combat::intel::{HubThreatLevel, SectorIntelGrid};
use crate::enemy_ai::combat::operations::{
    OperationKind, apply_coordinated_operation, update_operation_plan,
};
use crate::enemy_ai::combat::tactics::{
    LaneDoctrine, SHATTERED_LIGHT_COUNT, SHATTERED_MIN_PEAK, assign_hold_with_retreat,
    build_lane_bands, column_has_reachable_sector, is_hold_line_reachable, lane_dry_fraction,
    lane_enemy_threat, lane_territory_fractions, occupied_by_other_red_groups,
    pick_advance_lane_cells, pick_safe_rebuild_cells, red_held_frontline_col, red_hub_shield_col,
    should_elastic_retreat,
};
use crate::fog::FogOfWar;
use crate::nav::{FactionNavGrids, NavGrid, NavPath};
use crate::territory::TerritoryState;
use crate::types::*;

const COMBAT_AI_DECISION_INTERVAL: f32 = 0.5;

/// Minimum Light Combat drones required in a Battle Group before the Enemy AI commits it
/// from rear staging to the active frontline (scales from 75% at aggressiveness 0.0 down
/// to 50% at aggressiveness 1.0).
pub(crate) fn base_commit_lights(aggr: f32, cfg: &GameConfig) -> usize {
    let aggr = aggr.clamp(0.0, 1.0);
    let base_commit_frac = 0.75 + (0.50 - 0.75) * aggr;
    ((cfg.battle_groups.max_light_combat.max(1) as f32) * base_commit_frac)
        .ceil()
        .max(1.0) as usize
}

type CombatAiUnitQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        &'static CombatUnit,
        Option<&'static NavPath>,
        Option<&'static BattleGroupMember>,
        Has<OverCapDisabled>,
    ),
>;

type CombatAiTrenchQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
    ),
    Without<CombatUnit>,
>;

/// Advanced Battle-Group-driven combat AI for Red:
/// - **Phase A:** Fog-fair `SectorIntelGrid` (visible Blue concentrations + Red casualty
///   `attrition_heat`), automatic Retreat lines, pre-emptive Elastic Defense (`Retreat` before
///   wipeout), and safe rear rebuilding for shattered BGs.
/// - **Phase B:** Reactive flank containment (`ContainThrust`) using `NorthSouth` blockers +
///   `EastWest` L-corner sectors against Blue thrusts, plus killzone avoidance.
/// - **Phase C:** Coordinated multi-BG operational maneuvers (`BroadFront`, `LocalBreakthrough`,
///   `FlankingHook`, `FeintAndShift`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_red_battle_group_ai(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    global_nav: Res<NavGrid>,
    faction_nav: Option<Res<FactionNavGrids>>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    mut sim_rng: Option<ResMut<SimRng>>,
    mut ai: ResMut<EnemyAiState>,
    mut bgs: ResMut<BattleGroupsState>,
    combat_q: CombatAiUnitQuery,
    trenches_q: CombatAiTrenchQuery,
) {
    let nav: &NavGrid = faction_nav.as_deref().map_or(&*global_nav, |fnv| &fnv.red);

    if cfg.enemy_ai.mode == EnemyAiMode::Disabled {
        return;
    }
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    ai.combat_ai_timer += dt;
    if ai.combat_ai_timer < COMBAT_AI_DECISION_INTERVAL {
        return;
    }
    let step_dt = ai.combat_ai_timer;
    ai.combat_ai_timer = 0.0;

    let Some(red_hub_pos) = territory.red_front.hub_pos else {
        return;
    };
    let blue_hub_pos = territory.blue_front.hub_pos;

    let (cols, rows) = sector_grid_dims(&cfg);
    let (red_col, red_row) = sector_cell_for_pos(red_hub_pos, &cfg);
    let (blue_col, blue_row) = blue_hub_pos
        .map(|p| sector_cell_for_pos(p, &cfg))
        .unwrap_or((1.min(cols.saturating_sub(1)), red_row));

    let center_row = (red_row + blue_row) / 2;
    let seed = sim_rng.as_deref().map(|r| r.seed).unwrap_or(0);
    let doctrine = *ai
        .lane_doctrine
        .get_or_insert_with(|| LaneDoctrine::from_seed(seed));
    let bands = build_lane_bands(center_row, rows, doctrine);
    if bands.is_empty() {
        return;
    }

    // Easternmost column whose vertical centerline lies strictly West of Red's Hub so Red
    // battle groups ALWAYS stay between Red's Hub and Blue (never regrouping behind the Hub).
    let hub_shield_col = red_hub_shield_col(red_hub_pos, red_col, red_row, blue_col, &cfg);
    let held_front_col = red_held_frontline_col(blue_col, hub_shield_col, rows, &territory, &cfg);
    let initial_front = hub_shield_col
        .saturating_sub(1)
        .max(blue_col)
        .min(held_front_col);
    let mut front_col = (*ai.red_front_col.get_or_insert(initial_front)).min(hub_shield_col);

    // Initialize and tick match-variable FrontStrategy using `SimRng` so Red varies its front
    // shaping, early-game row priorities, and push axes from match to match.
    {
        let mut fallback_rng = SimRng::from_seed(seed);
        let rng: &mut SimRng = match sim_rng.as_deref_mut() {
            Some(r) => r,
            None => &mut fallback_rng,
        };
        let EnemyAiState {
            ref intel,
            ref mut front_strategy,
            ..
        } = *ai;
        front_strategy.ensure_initialized(rows, center_row, rng);
        front_strategy.tick_dynamic_focus(
            step_dt,
            rows,
            center_row,
            front_col,
            blue_col,
            red_hub_pos,
            intel,
            nav,
            &territory,
            rng,
            &cfg,
        );
    }

    // 1. Collect fog-fair Blue observations, Blue trenches, and live Red combat rosters
    let mut group_total_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_arrived_hold: HashMap<u32, usize> = HashMap::new();
    let mut group_arrived_retreat: HashMap<u32, usize> = HashMap::new();
    let mut group_enroute_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_unreachable_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_hub_side_lights: HashMap<u32, usize> = HashMap::new();
    let mut group_sample_pos: HashMap<u32, Vec2> = HashMap::new();
    let mut total_armed_red_lights = 0usize;
    let mut visible_blue_positions: Vec<Vec2> = Vec::new();
    let mut visible_blue_weighted: Vec<(Vec2, f32)> = Vec::new();
    let mut live_red_combat: Vec<(Entity, Vec2)> = Vec::new();
    let light_r = cfg.drones.light_combat.body_radius;

    let group_lines: HashMap<u32, _> = bgs
        .groups(Faction::Red)
        .iter()
        .map(|g| {
            let hold_pts = bgs
                .resolve_group_line(Faction::Red, g.id, false, blue_hub_pos, -Vec2::X, &cfg)
                .map(|r| r.points)
                .unwrap_or_default();
            (
                g.id,
                (
                    g.hold_sector_line.clone(),
                    g.retreat_sector_line.clone(),
                    hold_pts,
                ),
            )
        })
        .collect();

    for (entity, faction, drone, tf, health, combat, nav_path_opt, bg_mem, over_cap) in
        combat_q.iter()
    {
        if health.is_destroyed() || health.is_disabled(&cfg.health) || over_cap {
            continue;
        }
        let pos = tf.translation.truncate();
        if *faction == Faction::Blue {
            if fog.is_visible(Faction::Red, pos) {
                visible_blue_positions.push(pos);
                let w = SectorIntelGrid::drone_power_weight(drone.kind);
                if w > 0.0 {
                    visible_blue_weighted.push((pos, w));
                }
            }
            continue;
        }
        live_red_combat.push((entity, pos));
        if drone.kind != DroneKind::LightCombat || !combat.ready_to_deploy {
            continue;
        }
        if combat.ammo >= 1.0 {
            total_armed_red_lights += 1;
        }
        if let Some(m) = bg_mem {
            *group_total_lights.entry(m.group_id).or_insert(0) += 1;
            group_sample_pos.entry(m.group_id).or_insert(pos);
            if nav.is_ground_reachable(red_hub_pos, pos, light_r) {
                *group_hub_side_lights.entry(m.group_id).or_insert(0) += 1;
            }
            let cell = sector_cell_for_pos(pos, &cfg);
            if let Some((hold_cells, ret_cells, hold_pts)) = group_lines.get(&m.group_id) {
                let near_hold_line = if hold_pts.len() >= 2 {
                    dist_to_open_polyline(pos, hold_pts) <= 95.0
                } else {
                    true
                };
                let arrived = combat.on_frontline && hold_cells.contains(&cell) && near_hold_line;
                if arrived {
                    *group_arrived_hold.entry(m.group_id).or_insert(0) += 1;
                } else if !hold_cells.is_empty() {
                    *group_enroute_lights.entry(m.group_id).or_insert(0) += 1;
                    if nav_path_opt.is_some_and(|p| p.unreachable) {
                        *group_unreachable_lights.entry(m.group_id).or_insert(0) += 1;
                    }
                }
                if ret_cells.contains(&cell) {
                    *group_arrived_retreat.entry(m.group_id).or_insert(0) += 1;
                }
            }
        }
    }

    let mut visible_blue_trenches: Vec<Vec2> = Vec::new();
    for (faction, bldg, tf, health) in trenches_q.iter() {
        if *faction == Faction::Blue
            && bldg.kind == BuildingKind::Trench
            && !health.is_destroyed()
            && fog.is_visible(Faction::Red, tf.translation.truncate())
        {
            visible_blue_trenches.push(tf.translation.truncate());
        }
    }

    // Update fog-fair SectorIntelGrid (Phase A) — runs even before Red's first BG forms so early
    // Surveillance sorties immediately feed spotted Blue movements into Red's tactical intel.
    ai.intel.update(
        step_dt,
        &cfg,
        &fog,
        front_col,
        &visible_blue_weighted,
        &visible_blue_trenches,
        &live_red_combat,
    );

    if bgs.groups(Faction::Red).is_empty() {
        ai.rebuilding_groups.clear();
        ai.committed_groups.clear();
        return;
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

    // Prune rebuilding & committed sets for removed groups
    let alive_ids: HashSet<u32> = bgs.groups(Faction::Red).iter().map(|g| g.id).collect();
    ai.rebuilding_groups.retain(|id| alive_ids.contains(id));
    ai.committed_groups.retain(|id| alive_ids.contains(id));

    // 1b. Dynamic terrain reachability & unreachable-sector give-up:
    //     If a river has no crossings or a bridge was destroyed, immediately abandon any Hold or
    //     Retreat line that is no longer ground-reachable (or where >= 75% of en-route Lights
    //     report `NavPath::unreachable`) and pull `front_col` back to the nearest reachable column.
    let group_origin = |gid: u32| -> Vec2 {
        let total = group_total_lights.get(&gid).copied().unwrap_or(0);
        let hub_side = group_hub_side_lights.get(&gid).copied().unwrap_or(0);
        if total == 0 || hub_side * 2 >= total {
            red_hub_pos
        } else {
            group_sample_pos.get(&gid).copied().unwrap_or(red_hub_pos)
        }
    };
    let mut abandoned_unreachable = false;
    let reach_checks: Vec<_> = bgs
        .groups(Faction::Red)
        .iter()
        .map(|g| {
            let origin = group_origin(g.id);
            let enroute = group_enroute_lights.get(&g.id).copied().unwrap_or(0);
            let unreach = group_unreachable_lights.get(&g.id).copied().unwrap_or(0);
            let hold_bad = g.has_hold_sector_line()
                && (!is_hold_line_reachable(
                    origin,
                    &g.hold_sector_line,
                    g.hold_single_orientation,
                    nav,
                    &cfg,
                ) || (enroute >= 2 && unreach >= 2 && unreach * 2 >= enroute));
            let retreat_bad = g.has_retreat_sector_line()
                && !is_hold_line_reachable(
                    origin,
                    &g.retreat_sector_line,
                    g.retreat_single_orientation,
                    nav,
                    &cfg,
                );
            (g.id, hold_bad, retreat_bad, g.stance)
        })
        .collect();
    for (gid, hold_bad, retreat_bad, stance) in reach_checks {
        if hold_bad {
            let _ = bgs.set_group_hold_line(Faction::Red, gid, Vec::new(), Some(red_hub_pos), &cfg);
            abandoned_unreachable = true;
        }
        if retreat_bad {
            let _ =
                bgs.set_group_retreat_line(Faction::Red, gid, Vec::new(), Some(red_hub_pos), &cfg);
            if stance == MovementStance::Retreat {
                bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
            }
        }
    }
    while front_col < hub_shield_col
        && !column_has_reachable_sector(front_col, rows, red_hub_pos, nav, &cfg)
    {
        front_col += 1;
        ai.red_front_col = Some(front_col);
        abandoned_unreachable = true;
    }
    if abandoned_unreachable {
        ai.operation.orders_applied = false;
        if !matches!(
            ai.operation.kind,
            OperationKind::BroadFront | OperationKind::DefendHub { .. }
        ) {
            ai.operation.switch_to(OperationKind::BroadFront);
        }
    }

    // Evaluate proximity-scaled Hub threat early so Critical Hub emergencies can immediately
    // mobilize forming BGs (>= 50% Lights) and disable elastic retreat on the Hub's doorstep.
    let hub_threat = ai
        .intel
        .assess_hub_threat(red_col, red_row, blue_col, &territory, &cfg);

    let aggr = cfg.enemy_ai.effective_aggressiveness();
    // Commit threshold scales from 75% Lights (passive) down to 50% Lights (relentless), dropping
    // to 50% during a Critical Hub emergency so nearby forming BGs rally to save the Hub.
    let min_commit_lights = if hub_threat.level == HubThreatLevel::Critical {
        let base_commit_frac = 0.75 + (0.50 - 0.75) * aggr;
        ((cfg.battle_groups.max_light_combat.max(1) as f32) * base_commit_frac.min(0.50))
            .ceil()
            .max(1.0) as usize
    } else {
        base_commit_lights(aggr, &cfg)
    };

    // 2. Snapshot group states & evaluate Phase A Elastic Defense / Shattered Rebuild
    //    Deploy-vs-withdraw hysteresis:
    //    - A fresh or rebuilding BG must reach `min_commit_lights` (`at_deploy_threshold`) to
    //      become `committed`.
    //    - Once committed, it stays on the frontline even if it drops below threshold, only
    //      pulling off the line when Elastic Defense triggers or it shatters.
    let group_infos: Vec<_> = bgs
        .groups(Faction::Red)
        .iter()
        .enumerate()
        .map(|(slot_idx, g)| {
            let at_deploy_threshold = g.light_count >= min_commit_lights;
            let shattered =
                g.light_count <= SHATTERED_LIGHT_COUNT && g.peak_count >= SHATTERED_MIN_PEAK;
            let has_hold = g.has_hold_sector_line();
            let has_retreat = g.has_retreat_sector_line();
            let hold_col = g.hold_sector_line.first().map(|&(c, _)| c);
            let (blue_frac, red_frac) =
                lane_territory_fractions(&g.hold_sector_line, &territory, &cfg);
            let threat = lane_enemy_threat(&g.hold_sector_line, &visible_blue_positions, &cfg);
            let near_red_hub = hub_threat.level == HubThreatLevel::Critical
                && g.hold_sector_line
                    .iter()
                    .any(|&(c, r)| c.abs_diff(red_col) <= 2 && r.abs_diff(red_row) <= 2);
            let elastic_retreat =
                should_elastic_retreat(g, &ai.intel, blue_frac, aggr, near_red_hub, &cfg);
            (
                g.id,
                slot_idx,
                at_deploy_threshold,
                shattered,
                has_hold,
                has_retreat,
                g.stance,
                hold_col,
                blue_frac,
                red_frac,
                threat,
                elastic_retreat,
            )
        })
        .collect();

    let mut retreating_groups: HashSet<u32> = HashSet::new();
    for &(
        gid,
        _,
        at_deploy_threshold,
        shattered,
        _has_hold,
        has_retreat,
        cur_stance,
        _,
        _blue_frac,
        _,
        _threat,
        elastic_retreat,
    ) in &group_infos
    {
        if at_deploy_threshold && !elastic_retreat {
            ai.rebuilding_groups.remove(&gid);
            ai.committed_groups.insert(gid);
            continue;
        }
        if shattered {
            // Already wiped out/shattered -> pull off the front into safe rear rebuild
            ai.committed_groups.remove(&gid);
            ai.rebuilding_groups.insert(gid);
            continue;
        }
        if cur_stance == MovementStance::Retreat {
            let total = group_total_lights.get(&gid).copied().unwrap_or(0);
            let at_retreat = group_arrived_retreat.get(&gid).copied().unwrap_or(0);
            let reached_retreat = !has_retreat || total == 0 || (at_retreat * 2 >= total);
            if reached_retreat {
                // Withdrawal complete -> switch to safe rear Hold rebuild until >= 75%
                ai.committed_groups.remove(&gid);
                ai.rebuilding_groups.insert(gid);
            } else {
                retreating_groups.insert(gid);
            }
            continue;
        }
        if elastic_retreat && has_retreat {
            // Phase A Elastic Defense: withdraw to pre-assigned Retreat line BEFORE wipeout!
            ai.committed_groups.remove(&gid);
            bgs.set_group_stance(Faction::Red, gid, MovementStance::Retreat);
            retreating_groups.insert(gid);
        }
        // Otherwise: if already in `committed_groups` (e.g. dropped from 15 -> 13 Lights),
        // STAY committed and keep fighting! If not yet committed, remain staging safely behind
        // the front until reaching >= 75%.
    }

    let is_group_ready = |gid: u32, ai: &EnemyAiState, retreating: &HashSet<u32>| -> bool {
        ai.committed_groups.contains(&gid)
            && !ai.rebuilding_groups.contains(&gid)
            && !retreating.contains(&gid)
    };

    // Re-anchor `red_front_col` back to Red's actual held territory if a deep spearhead collapsed
    // (no committed BG holds `front_col` and it sits 2+ columns ahead of Red's held territory).
    let any_ready_at_front = group_infos
        .iter()
        .any(|&(gid, _, _, _, _, _, _, hold_col, ..)| {
            is_group_ready(gid, &ai, &retreating_groups) && hold_col == Some(front_col)
        });
    if !any_ready_at_front && front_col + 1 < held_front_col {
        let mut candidate = held_front_col.saturating_sub(1).max(blue_col);
        while candidate < hub_shield_col
            && !column_has_reachable_sector(candidate, rows, red_hub_pos, nav, &cfg)
        {
            candidate += 1;
        }
        front_col = candidate;
        ai.red_front_col = Some(front_col);
    }

    // 3. Relocate under-strength / rebuilding groups behind the frontline into safe Red rear
    //    sectors (2-3 columns behind the active front, strictly in front of Red's Hub).
    let safe_rear_start_col = (held_front_col.max(front_col) + 2).min(hub_shield_col);
    for &(gid, slot_idx, _, _, has_hold, _, _, hold_col, blue_frac, red_frac, threat, _) in
        &group_infos
    {
        if is_group_ready(gid, &ai, &retreating_groups) || retreating_groups.contains(&gid) {
            continue;
        }
        bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
        let is_rebuilding = ai.rebuilding_groups.contains(&gid);
        // Shattered/rebuilding BGs regroup 2-3 sectors behind the front; newly forming BGs
        // assemble calmly near Red's Hub/rear instead of chasing `front_col` forward in trickles.
        let start_col = if is_rebuilding {
            safe_rear_start_col
        } else {
            hub_shield_col.saturating_sub(1).max(safe_rear_start_col)
        };
        let min_safe_col = safe_rear_start_col;
        let max_staging_col = hub_shield_col;
        let hold_is_safe = has_hold
            && blue_frac < 0.05
            && threat == 0
            && hold_col.is_some_and(|c| c >= min_safe_col && c <= max_staging_col)
            && (red_frac >= 0.10
                || hold_col.is_some_and(|c| c >= hub_shield_col.saturating_sub(1)));

        if (!has_hold || !hold_is_safe)
            && let Some(cells) = pick_safe_rebuild_cells(
                &bgs,
                gid,
                start_col,
                hub_shield_col,
                cols,
                &bands,
                slot_idx,
                group_origin(gid),
                nav,
                &territory,
                &ai.intel,
                &visible_blue_positions,
                &cfg,
            )
        {
            assign_hold_with_retreat(
                &mut bgs,
                gid,
                cells,
                SectorLineOrientation::NorthSouth,
                None,
                hub_shield_col,
                cols,
                red_hub_pos,
                blue_hub_pos,
                nav,
                &cfg,
            );
        }
    }

    // 4. Collect combat-ready (committed, non-retreating) Red BGs and compute arrival flags
    let ready_groups: Vec<(u32, usize)> = group_infos
        .iter()
        .filter(|&&(gid, ..)| is_group_ready(gid, &ai, &retreating_groups))
        .map(|&(gid, slot_idx, ..)| (gid, slot_idx))
        .collect();

    let mut group_arrived: HashMap<u32, bool> = HashMap::new();
    for &(gid, _) in &ready_groups {
        let total = group_total_lights.get(&gid).copied().unwrap_or(0);
        let arrived = group_arrived_hold.get(&gid).copied().unwrap_or(0);
        group_arrived.insert(gid, total > 0 && (arrived as f32 / total as f32) >= 0.75);
        bgs.set_group_stance(Faction::Red, gid, MovementStance::Hold);
    }

    // 5. Phase B + Phase C: Update and apply coordinated operational plan
    let EnemyAiState {
        ref intel,
        ref mut operation,
        ref front_strategy,
        ..
    } = *ai;
    update_operation_plan(
        step_dt,
        operation,
        front_col,
        red_col,
        blue_col,
        cols,
        rows,
        red_hub_pos,
        &ready_groups,
        &group_arrived,
        &hub_threat,
        intel,
        nav,
        &territory,
        front_strategy,
        aggr,
        &cfg,
    );

    if ready_groups.is_empty() {
        return;
    }

    let handled_by_op = apply_coordinated_operation(
        operation,
        &mut bgs,
        &ready_groups,
        &mut front_col,
        red_col,
        red_row,
        hub_shield_col,
        blue_col,
        blue_row,
        cols,
        rows,
        &bands,
        red_hub_pos,
        blue_hub_pos,
        nav,
        &territory,
        &hub_threat,
        intel,
        front_strategy,
        aggr,
        &cfg,
    );
    ai.red_front_col = Some(front_col);
    if handled_by_op {
        return;
    }

    // 6. Unified BroadFront:
    //    (a) Reconcile ready BGs onto disjoint vertical bands that cover EVERY sector row once
    //        enough BGs exist (or prioritize rows variably per match in the early game), with
    //        lake-resilient column offsets so obstacles never leave gaping holes.
    //    (b) Advance trailing BGs into neutral territory behind forward pushes and allow
    //        style-driven variable echelon probes (capped by `max_salient_lead`).
    //    (c) Advance the whole front in concert when the arrival quorum is reached.
    {
        let EnemyAiState {
            ref intel,
            ref mut front_strategy,
            ..
        } = *ai;
        let _ = reconcile_unified_front_coverage(
            &mut bgs,
            &ready_groups,
            front_col,
            hub_shield_col,
            blue_col,
            cols,
            rows,
            red_row,
            center_row,
            red_hub_pos,
            blue_hub_pos,
            front_strategy,
            intel,
            nav,
            &territory,
            &cfg,
        );
    }

    let mut aligned_and_arrived = 0usize;
    let min_probe_col = front_col
        .saturating_sub(ai.front_strategy.max_salient_lead)
        .max(blue_col);
    for &(gid, _) in &ready_groups {
        let cur_col = bgs
            .group(Faction::Red, gid)
            .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c));
        let in_forward_band =
            cur_col.is_some_and(|c| c <= front_col.saturating_add(1) && c >= min_probe_col);
        if in_forward_band && group_arrived.get(&gid).copied().unwrap_or(false) {
            aligned_and_arrived += 1;
        }
    }

    // Advance quorum scales from 100% (passive) down to 50% (aggressive) so trailing BGs don't
    // stall an entire offensive wave, while each BG must have >= 75% of its Lights formed up on
    // its Hold line before counting as arrived.
    let quorum_frac = 1.0 + (0.50 - 1.0) * aggr;
    let required_arrived = ((ready_groups.len() as f32) * quorum_frac).ceil().max(1.0) as usize;
    if aligned_and_arrived < required_arrived {
        // Bring trailing BGs forward into neutral territory behind any forward push, and allow
        // style-driven variable echelon probes while waiting for full-front quorum.
        let EnemyAiState {
            ref intel,
            ref mut front_strategy,
            ..
        } = *ai;
        let stepped = advance_trailing_neutral_and_echelon_probes(
            &mut bgs,
            &ready_groups,
            &group_arrived,
            &mut front_col,
            hub_shield_col,
            blue_col,
            cols,
            rows,
            center_row,
            red_hub_pos,
            blue_hub_pos,
            advance_cooldown,
            front_strategy,
            intel,
            nav,
            &territory,
            &cfg,
        );
        ai.red_front_col = Some(front_col);
        if stepped {
            return;
        }

        // Fallback unopposed flank probe when part of the front is engaged/contested by Blue
        let front_contested = ai.intel.column_blue_power(front_col) >= 2.0
            || ai.intel.column_blue_power(front_col.saturating_sub(1)) >= 2.0
            || ai.operation.elapsed_secs >= 12.0;
        if !front_contested {
            return;
        }
        ai.red_advance_cooldown = (ai.red_advance_cooldown - step_dt).max(0.0);
        if ai.red_advance_cooldown > 0.0 {
            return;
        }
        let mut probed_any = false;
        for &(gid, _) in &ready_groups {
            if !group_arrived.get(&gid).copied().unwrap_or(false) {
                continue;
            }
            let Some(cur_line) = bgs
                .group(Faction::Red, gid)
                .map(|g| g.hold_sector_line.clone())
            else {
                continue;
            };
            let Some(&(cur_col, _)) = cur_line.first() else {
                continue;
            };
            if cur_col <= min_probe_col || cur_col <= blue_col {
                continue;
            }
            let probe_col = cur_col - 1;
            let probe_cells: Vec<(usize, usize)> =
                cur_line.iter().map(|&(_, r)| (probe_col, r)).collect();
            let occupied = occupied_by_other_red_groups(&bgs, gid);
            if probe_cells.iter().any(|c| occupied.contains(c))
                || probe_cells
                    .iter()
                    .any(|&c| is_sector_majority_lake(c, nav, &cfg))
                || !is_hold_line_reachable(
                    group_origin(gid),
                    &probe_cells,
                    SectorLineOrientation::NorthSouth,
                    nav,
                    &cfg,
                )
            {
                continue;
            }
            let dry = lane_dry_fraction(&probe_cells, nav, &cfg);
            let blue_pwr = ai.intel.lane_blue_power(&probe_cells, false);
            let (bf, _) = lane_territory_fractions(&probe_cells, &territory, &cfg);
            if dry >= 0.45 && blue_pwr < 2.5 && bf < 0.25 {
                assign_hold_with_retreat(
                    &mut bgs,
                    gid,
                    probe_cells,
                    SectorLineOrientation::NorthSouth,
                    None,
                    hub_shield_col,
                    cols,
                    red_hub_pos,
                    blue_hub_pos,
                    nav,
                    &cfg,
                );
                probed_any = true;
            }
        }
        if probed_any {
            ai.red_advance_cooldown = advance_cooldown * 0.75;
        }
        return;
    }

    // Hold the newly formed sector line for `advance_cooldown` AFTER the quorum has actually
    // arrived on the line (never ticking down during cross-sector transit), then advance 1 column.
    ai.red_advance_cooldown = (ai.red_advance_cooldown - step_dt).max(0.0);
    if ai.red_advance_cooldown > 0.0 {
        // While holding `red_advance_cooldown`, still let trailing BGs behind a spearhead catch
        // up into neutral territory so the entire front stays unified!
        let EnemyAiState {
            ref intel,
            ref mut front_strategy,
            ..
        } = *ai;
        let _ = advance_trailing_neutral_and_echelon_probes(
            &mut bgs,
            &ready_groups,
            &group_arrived,
            &mut front_col,
            hub_shield_col,
            blue_col,
            cols,
            rows,
            center_row,
            red_hub_pos,
            blue_hub_pos,
            advance_cooldown,
            front_strategy,
            intel,
            nav,
            &territory,
            &cfg,
        );
        ai.red_front_col = Some(front_col);
        return;
    }

    if front_col > blue_col {
        let next_col = front_col.saturating_sub(1).max(blue_col);
        if !column_has_reachable_sector(next_col, rows, red_hub_pos, nav, &cfg) {
            return;
        }
        ai.red_front_col = Some(next_col);
        let ready_ids: Vec<u32> = ready_groups.iter().map(|&(id, _)| id).collect();
        let all_rows: Vec<usize> = (0..rows).collect();
        let target_bands = partition_rows_for_groups(
            &all_rows,
            ready_ids.len(),
            rows,
            center_row,
            next_col,
            &ai.front_strategy,
            &ai.intel,
            &territory,
            &cfg,
        );
        let ordered_gids = sort_groups_south_to_north(&bgs, &ready_ids, red_row);
        for (idx, (gid, band)) in ordered_gids.into_iter().zip(target_bands).enumerate() {
            // Preserve a flank BG that is ALREADY further west than `next_col` instead of pulling
            // it backwards!
            let cur_col = bgs
                .group(Faction::Red, gid)
                .and_then(|g| g.hold_sector_line.first().map(|&(c, _)| c));
            if cur_col.is_some_and(|c| c < next_col) {
                continue;
            }
            let picked = pick_band_column_cells(
                &bgs,
                gid,
                &band,
                next_col,
                hub_shield_col,
                blue_col,
                cols,
                group_origin(gid),
                nav,
                &territory,
                &ai.intel,
                &cfg,
            )
            .or_else(|| {
                pick_advance_lane_cells(
                    &bgs,
                    gid,
                    next_col,
                    hub_shield_col,
                    blue_col,
                    blue_row,
                    cols,
                    &bands,
                    idx,
                    group_origin(gid),
                    nav,
                    &territory,
                    &ai.intel,
                    aggr,
                    &cfg,
                )
            });
            if let Some(cells) = picked {
                assign_hold_with_retreat(
                    &mut bgs,
                    gid,
                    cells,
                    SectorLineOrientation::NorthSouth,
                    None,
                    hub_shield_col,
                    cols,
                    red_hub_pos,
                    blue_hub_pos,
                    nav,
                    &cfg,
                );
            }
        }
        ai.front_strategy.last_reconciled_ready_count = ready_groups.len();
        ai.red_advance_cooldown = advance_cooldown;
    }
}

fn dist_to_open_polyline(pos: Vec2, pts: &[Vec2]) -> f32 {
    let mut best_sq = f32::MAX;
    for seg in pts.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let ab = b - a;
        let len_sq = ab.length_squared();
        let t = if len_sq > 0.0001 {
            ((pos - a).dot(ab) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d_sq = pos.distance_squared(a + ab * t);
        if d_sq < best_sq {
            best_sq = d_sq;
        }
    }
    best_sq.sqrt()
}
