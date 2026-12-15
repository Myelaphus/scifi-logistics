use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::battle_groups::{sector_cell_center, sector_cell_for_pos, sector_grid_dims};
use crate::config::{EnemyAiMode, GameConfig};
use crate::enemy_ai::EnemyAiState;
use crate::enemy_ai::combat::operations::OperationKind;
use crate::flight::{
    can_reach_surveil_target, dispatch_surveillance_mission, effective_surveil_power,
    resolve_aerial_return_pos,
};
use crate::fog::{FogCellState, FogOfWar};
use crate::map::clamp_to_map;
use crate::territory::TerritoryState;
use crate::types::*;

const SURVEIL_DECISION_INTERVAL: f32 = 1.0;
const SURVEIL_LAUNCH_COOLDOWN_NORMAL: f32 = 3.5;
const SURVEIL_LAUNCH_COOLDOWN_OIL_SEARCH: f32 = 2.0;
const RECENT_TARGET_TTL: f32 = 34.0;
const MIN_DISPATCH_SCORE: f32 = 14.0;

#[derive(SystemParam)]
pub(crate) struct SurveillanceResourceNodes<'w, 's> {
    oil_well_q: Query<'w, 's, &'static Transform, With<OilWell>>,
    ore_q: Query<'w, 's, (&'static Transform, &'static OreDeposit)>,
}

type SurveillanceStationQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static Health,
    ),
    Without<Drone>,
>;

type SurveillanceAerialQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Drone,
        &'static Transform,
        &'static Health,
        Option<&'static Power>,
        Has<UnlimitedSupplies>,
        (Has<MarkedForDecommission>, Has<OverCapDisabled>),
        &'static mut AerialFlight,
        &'static mut AerialTask,
    ),
>;

/// Fog-fair Red AI Surveillance controller:
/// - Dispatches idle Red `Surveillance` drones strictly within their battery-equivalent flight
///   range (`can_reach_surveil_target`), staggered across sorties so multiple drones cover
///   distinct arcs/sectors without stacking.
/// - **Resource Scouting (Full Economy):** When Red has not yet revealed nearby `OilWell`s (or
///   secondary `OreDeposit`s) in its own `FogOfWar`, prioritizes sweeping unexplored terrain in
///   the `oil_min_start_dist` ring around Red's Hub (never peeking at unrevealed nodes).
/// - **Enemy Movement Reconnaissance (All Modes):** Scouts shrouded/stale sectors along the
///   frontline, north/south flank corridors, recent enemy sightings/movements, casualty killzones,
///   encroaching Blue territory, and active operation focus sectors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_red_surveillance_ai(
    time: Res<Time>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    territory: Res<TerritoryState>,
    mut ai: ResMut<EnemyAiState>,
    stations_q: SurveillanceStationQuery,
    mut aerial_q: SurveillanceAerialQuery,
    nodes: SurveillanceResourceNodes,
) {
    if cfg.enemy_ai.mode == EnemyAiMode::Disabled {
        return;
    }
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    // Decay recent surveillance target cooldowns & launch stagger timer
    for (_, ttl) in &mut ai.recent_surveil_targets {
        *ttl -= dt;
    }
    ai.recent_surveil_targets.retain(|(_, ttl)| *ttl > 0.0);
    ai.surveillance_launch_cooldown = (ai.surveillance_launch_cooldown - dt).max(0.0);

    ai.surveillance_timer += dt;
    if ai.surveillance_timer < SURVEIL_DECISION_INTERVAL {
        return;
    }
    ai.surveillance_timer = 0.0;

    if ai.surveillance_launch_cooldown > 0.0 {
        return;
    }

    let Some(red_hub_pos) = territory.red_front.hub_pos else {
        return;
    };

    // 1. Collect active airborne Red Surveillance mission targets (for de-duplication) and pick
    //    the best idle Red Surveillance drone ready to launch.
    let mut active_targets: Vec<Vec2> = Vec::new();
    let mut best_idle: Option<(Entity, bool, f32)> = None;

    for (
        entity,
        faction,
        drone,
        _tf,
        health,
        power_opt,
        unlimited,
        (marked_decomm, over_cap),
        flight,
        task,
    ) in aerial_q.iter()
    {
        if *faction != Faction::Red
            || drone.kind != DroneKind::Surveillance
            || health.is_destroyed()
        {
            continue;
        }
        if let AerialBehavior::Surveilling { target, .. } = task.state {
            active_targets.push(target);
            continue;
        }
        if health.is_disabled(&cfg.health)
            || marked_decomm
            || over_cap
            || !matches!(task.state, AerialBehavior::IdleGround)
        {
            continue;
        }
        let stats = drone.kind.stats(&cfg);
        let eff_power = effective_surveil_power(stats, power_opt, unlimited);
        // Battery-powered drones wait until >= 70% charged so they can fly meaningful sorties
        if !unlimited && eff_power < stats.max_power * 0.70 {
            continue;
        }
        if AerialFlight::max_surveil_radius(stats, eff_power) < 250.0 {
            continue;
        }
        let is_better = match best_idle {
            None => true,
            Some((prev_e, prev_parked, prev_pow)) => {
                (flight.parked_on_pad && !prev_parked)
                    || (flight.parked_on_pad == prev_parked
                        && (eff_power > prev_pow + 0.5
                            || ((eff_power - prev_pow).abs() <= 0.5
                                && entity.index() < prev_e.index())))
            }
        };
        if is_better {
            best_idle = Some((entity, flight.parked_on_pad, eff_power));
        }
    }

    let Some((drone_e, _, _)) = best_idle else {
        return;
    };

    let station_pos = |ls_e: Entity| -> Option<Vec2> {
        stations_q
            .get(ls_e)
            .ok()
            .filter(|(_, f, b, _, h)| {
                **f == Faction::Red
                    && b.kind == BuildingKind::LaunchStation
                    && !h.is_destroyed()
                    && !h.is_disabled(&cfg.health)
            })
            .map(|(_, _, _, tf, _)| tf.translation.truncate())
    };

    // 2. Fog-fair resource discovery check (strictly only revealed resources in Red's FogOfWar!)
    let mut revealed_oil_wells = 0usize;
    let mut revealed_ore_nodes = 0usize;
    if cfg.enemy_ai.mode == EnemyAiMode::FullEconomy {
        for tf in nodes.oil_well_q.iter() {
            let p = tf.translation.truncate();
            if p.distance(red_hub_pos) <= 3600.0 && fog.is_revealed(Faction::Red, p) {
                revealed_oil_wells += 1;
            }
        }
        for (tf, ore) in nodes.ore_q.iter() {
            if ore.remaining <= 10.0 {
                continue;
            }
            let p = tf.translation.truncate();
            if p.distance(red_hub_pos) <= 2200.0 && fog.is_revealed(Faction::Red, p) {
                revealed_ore_nodes += 1;
            }
        }
    }
    let seek_oil = cfg.enemy_ai.mode == EnemyAiMode::FullEconomy && revealed_oil_wells == 0;
    let seek_ore = cfg.enemy_ai.mode == EnemyAiMode::FullEconomy && revealed_ore_nodes < 2;

    // 3. Gather candidate points within this drone's reachable range and score them
    let Ok((_, _, drone, tf, health, power_opt, unlimited, _, mut flight, mut task)) =
        aerial_q.get_mut(drone_e)
    else {
        return;
    };

    let stats = drone.kind.stats(&cfg);
    let cur_pos = tf.translation.truncate();
    let return_pos = resolve_aerial_return_pos(&flight, cur_pos, &cfg, station_pos);
    let orbit_radius = stats.surveil_orbit_radius.max(30.0);
    let reveal_r = AerialFlight::surveil_reveal_radius(stats);
    let eff_power = effective_surveil_power(stats, power_opt, unlimited);
    let max_r = AerialFlight::max_surveil_radius(stats, eff_power) * 0.94;
    if max_r < 200.0 {
        return;
    }

    let (cols, rows) = sector_grid_dims(&cfg);
    let (red_col, _) = sector_cell_for_pos(red_hub_pos, &cfg);
    let front_col = ai
        .red_front_col
        .unwrap_or_else(|| red_col.saturating_sub(2))
        .min(cols.saturating_sub(1));

    let edge_margin = orbit_radius.min(60.0) + 40.0;
    let mut candidates: Vec<Vec2> = Vec::with_capacity(48);

    // 3a. Radial exploration rings around Red's Hub (covers the oil_min_start_dist band & dark flanks)
    let oil_ring_r = (cfg.map.oil_min_start_dist + 350.0).min(max_r * 0.94);
    let outer_ring_r = (max_r * 0.94).max(oil_ring_r);
    let mid_ring_r = (max_r * 0.58).max(750.0).min(oil_ring_r);

    for (ring_r, steps, phase) in [
        (outer_ring_r, 12usize, 0.15_f32),
        (oil_ring_r, 10usize, 0.31_f32),
        (mid_ring_r, 8usize, 0.0_f32),
    ] {
        for i in 0..steps {
            let angle = (i as f32 / steps as f32) * std::f32::consts::TAU + phase;
            let raw = return_pos + Vec2::from_angle(angle) * ring_r;
            let pt = clamp_to_map(raw, &cfg, edge_margin);
            if pt.distance(return_pos) >= 320.0 {
                candidates.push(pt);
            }
        }
    }

    // 3b. Tactical sector centers (plus clamped-to-range frontier points so drones can still peer
    //     forward with their reveal_radius toward sectors just beyond their flight radius!)
    for r in 0..rows {
        for c in 0..cols {
            let center = sector_cell_center((c, r), &cfg);
            let dist = return_pos.distance(center);
            if dist > max_r + reveal_r * 0.85 {
                continue;
            }
            let pt = if dist <= max_r {
                center
            } else {
                let dir = (center - return_pos).normalize_or_zero();
                clamp_to_map(return_pos + dir * max_r, &cfg, edge_margin)
            };
            candidates.push(pt);
        }
    }

    // Score every candidate strictly from Red's FogOfWar, SectorIntelGrid, Territory, and OperationState
    let mut best_target: Option<(f32, Vec2)> = None;
    for pt in candidates {
        if !can_reach_surveil_target(
            cur_pos,
            pt,
            return_pos,
            orbit_radius,
            stats,
            power_opt,
            unlimited,
            flight.is_airborne(),
        ) {
            continue;
        }
        if let Some(score) = score_surveil_candidate(
            pt,
            red_hub_pos,
            reveal_r,
            front_col,
            red_col,
            rows,
            seek_oil,
            seek_ore,
            &active_targets,
            &ai,
            &fog,
            &territory,
            &cfg,
        ) && score >= MIN_DISPATCH_SCORE
            && best_target.is_none_or(|(best_s, _)| score > best_s)
        {
            best_target = Some((score, pt));
        }
    }

    let Some((_, chosen_target)) = best_target else {
        return;
    };

    if dispatch_surveillance_mission(
        drone.kind,
        cur_pos,
        return_pos,
        chosen_target,
        health,
        power_opt,
        unlimited,
        &mut flight,
        &mut task,
        &cfg,
    ) {
        ai.recent_surveil_targets
            .push((chosen_target, RECENT_TARGET_TTL));
        ai.surveillance_launch_cooldown = if seek_oil {
            SURVEIL_LAUNCH_COOLDOWN_OIL_SEARCH
        } else {
            SURVEIL_LAUNCH_COOLDOWN_NORMAL
        };
    }
}

/// Samples a 9-point stencil within `0.65 * reveal_r` around `center` in Red's `FogOfWar` and
/// returns `(unexplored_frac, shrouded_frac, visible_frac)`.
fn sample_red_fog_fractions(fog: &FogOfWar, center: Vec2, reveal_r: f32) -> (f32, f32, f32) {
    let r = reveal_r * 0.65;
    let d = r * std::f32::consts::FRAC_1_SQRT_2;
    let offsets = [
        Vec2::ZERO,
        Vec2::new(r, 0.0),
        Vec2::new(-r, 0.0),
        Vec2::new(0.0, r),
        Vec2::new(0.0, -r),
        Vec2::new(d, d),
        Vec2::new(-d, d),
        Vec2::new(d, -d),
        Vec2::new(-d, -d),
    ];
    let mut unexp = 0u32;
    let mut shroud = 0u32;
    let mut vis = 0u32;
    for off in offsets {
        match fog.state_at(Faction::Red, center + off) {
            FogCellState::Unexplored => unexp += 1,
            FogCellState::Shrouded => shroud += 1,
            FogCellState::Visible => vis += 1,
        }
    }
    let inv = 1.0 / offsets.len() as f32;
    (unexp as f32 * inv, shroud as f32 * inv, vis as f32 * inv)
}

#[allow(clippy::too_many_arguments)]
fn score_surveil_candidate(
    pt: Vec2,
    red_hub_pos: Vec2,
    reveal_r: f32,
    front_col: usize,
    red_col: usize,
    rows: usize,
    seek_oil: bool,
    seek_ore: bool,
    active_targets: &[Vec2],
    ai: &EnemyAiState,
    fog: &FogOfWar,
    territory: &TerritoryState,
    cfg: &GameConfig,
) -> Option<f32> {
    // Skip any area already covered by an airborne Red Surveillance drone
    if active_targets
        .iter()
        .any(|&t| t.distance(pt) < reveal_r * 1.15)
    {
        return None;
    }

    let (unexplored_frac, shrouded_frac, visible_frac) =
        sample_red_fog_fractions(fog, pt, reveal_r);
    if visible_frac >= 0.82 {
        return None;
    }

    let mut recent_penalty = 0.0_f32;
    for &(recent_pt, ttl) in &ai.recent_surveil_targets {
        if recent_pt.distance(pt) < reveal_r * 0.95 {
            recent_penalty += 90.0 * (ttl / RECENT_TARGET_TTL).clamp(0.0, 1.0);
        }
    }

    // -------------------------------------------------------------------------
    // 1. Resource Exploration Score (strictly fog-fair: scores unexplored fog in resource bands)
    // -------------------------------------------------------------------------
    let dist_hub = pt.distance(red_hub_pos);
    let mut resource_score = unexplored_frac * 24.0;
    if seek_oil && dist_hub >= (cfg.map.oil_min_start_dist - reveal_r * 0.5).max(0.0) {
        resource_score += unexplored_frac * 85.0;
    }
    if seek_ore && dist_hub <= 2200.0 {
        resource_score += unexplored_frac * 40.0;
    }

    // -------------------------------------------------------------------------
    // 2. Enemy Movement & Tactical Reconnaissance Score
    // -------------------------------------------------------------------------
    let (col, row) = sector_cell_for_pos(pt, cfg);
    let cell = ai.intel.cell((col, row));
    let obs = cell.map(|c| c.observed_blue_power).unwrap_or(0.0);
    let prev_obs = cell.map(|c| c.prev_blue_power).unwrap_or(0.0);
    let heat = cell.map(|c| c.attrition_heat).unwrap_or(0.0);
    let stale = cell.map(|c| c.staleness_secs).unwrap_or(60.0);
    let blue_delta = (obs - prev_obs).abs();
    let (blue_frac, red_frac) =
        territory.sector_territory_fractions_for(Faction::Red, (col, row), cfg);

    let dark_frac = (shrouded_frac + unexplored_frac * 0.65).clamp(0.0, 1.0);
    let mut movement_score = 0.0_f32;

    // Re-acquire stale Blue force sightings to track enemy movements
    if obs > 0.5 && stale >= 6.0 {
        movement_score += (obs.min(20.0) * 2.5 + 18.0) * dark_frac;
    }
    // Follow sectors where Blue strength recently shifted
    if blue_delta >= 1.5 && dark_frac > 0.25 {
        movement_score += blue_delta.min(10.0) * 3.0 * dark_frac;
    }
    // Scout sectors where Red recently suffered combat casualties
    if heat > 1.0 {
        movement_score += heat.min(15.0) * 2.5 * dark_frac;
    }
    // Monitor encroaching Blue territory within reachable range
    if blue_frac > 0.03 {
        movement_score += (blue_frac * 35.0 + 10.0) * dark_frac;
    }

    // Frontline & flank corridor watch
    let in_front_band = col >= front_col.saturating_sub(1) && col <= front_col + 1;
    let between_front_and_hub = col >= front_col.saturating_sub(1) && col <= red_col;
    let is_flank_row = row == 0 || row + 1 >= rows || row == 1 || row + 2 >= rows;
    if in_front_band {
        movement_score += (24.0 + (stale / 35.0).min(1.0) * 18.0) * dark_frac;
    }
    if is_flank_row && between_front_and_hub {
        movement_score += (20.0 + (stale / 35.0).min(1.0) * 16.0) * dark_frac;
    }
    if between_front_and_hub && red_frac < 0.35 {
        movement_score += 8.0 * dark_frac;
    }

    // Active operational maneuver alignment
    match ai.operation.kind {
        OperationKind::ContainThrust {
            thrust_col,
            thrust_row,
            ..
        } if col.abs_diff(thrust_col) <= 1 && row.abs_diff(thrust_row) <= 1 => {
            movement_score += 28.0 * dark_frac;
        }
        OperationKind::FlankingHook {
            hook_north,
            hook_col,
            ..
        } if ((hook_north && row + 2 >= rows) || (!hook_north && row <= 1))
            && col.abs_diff(hook_col) <= 1 =>
        {
            movement_score += 24.0 * dark_frac;
        }
        OperationKind::LocalBreakthrough {
            focus_row,
            target_col,
            ..
        } if col.abs_diff(target_col) <= 1 && row.abs_diff(focus_row) <= 1 => {
            movement_score += 22.0 * dark_frac;
        }
        _ => {}
    }

    // Slightly favor scouting westward (toward enemy approaches) over behind Red's Hub
    if pt.x < red_hub_pos.x {
        movement_score += 4.0 * dark_frac;
    }

    Some(resource_score + movement_score - recent_penalty)
}
