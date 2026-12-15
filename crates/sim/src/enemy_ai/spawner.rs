use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use rand::RngExt;

use crate::config::{EnemyAiMode, GameConfig, SpawnerPresetConfig};
use crate::core::SimRng;
use crate::enemy_ai::economy::find_build_spot;
use crate::enemy_ai::{EnemyAiNodes, EnemyAiState};
use crate::map::{clamp_to_map, snap_building_to_grid, spawn_completed_building, spawn_drone};
use crate::nav::NavGrid;
use crate::types::*;

type SpawnerBldgQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        Option<&'static BodyHalfExtents>,
        &'static Building,
    ),
    (Without<Drone>, Without<ConstructionSite>),
>;

type SpawnerSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        Option<&'static BodyHalfExtents>,
        &'static ConstructionSite,
    ),
    (Without<Drone>, Without<Building>),
>;

struct SpawnerObstacles {
    circles: Vec<(Vec2, f32)>,
    boxes: Vec<(Vec2, Vec2)>,
}

#[derive(SystemParam)]
pub(crate) struct SpawnerObstacleQueries<'w, 's> {
    bldgs_q: SpawnerBldgQuery<'w, 's>,
    sites_q: SpawnerSiteQuery<'w, 's>,
    nodes: EnemyAiNodes<'w, 's>,
}

/// Temporary fake-economy combat wave spawner for Red (when `cfg.enemy_ai.mode == Spawner`)
/// and optionally for Blue (when `cfg.enemy_ai.spawner.blue_spawner_enabled == true`, for testing).
///
/// Both factions share the active difficulty preset (`Easy` / `Medium` / `Hard`) and
/// `unlimited_ammo_and_power` setting. When auto-spawn is enabled for a faction, that faction is
/// also granted a Launch Station with 6 `UnlimitedSupplies` Surveillance drones (no battery
/// consumption, while still calculating traversable distance as if battery-powered).
/// Red battle groups are directed by `run_red_battle_group_ai`; Blue battle groups keep whatever
/// Hold/Retreat lines and stances the player selects.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_spawner_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    mut sim_rng: ResMut<SimRng>,
    mut ai: ResMut<EnemyAiState>,
    drones_q: Query<(&Faction, &Drone, &Transform, &Health), With<Drone>>,
    obstacles: SpawnerObstacleQueries,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let run_red = cfg.enemy_ai.mode == EnemyAiMode::Spawner;
    let run_blue = cfg.enemy_ai.spawner.blue_spawner_enabled;
    if !run_red && !run_blue {
        return;
    }

    let ai = &mut *ai;
    let preset = cfg.enemy_ai.spawner.preset(cfg.enemy_ai.difficulty);

    let mut red_hub_pos: Option<Vec2> = None;
    let mut blue_hub_pos: Option<Vec2> = None;
    for (faction, drone, tf, health) in drones_q.iter() {
        if health.is_destroyed() || drone.kind != DroneKind::Hub || health.is_disabled(&cfg.health)
        {
            continue;
        }
        match *faction {
            Faction::Red => red_hub_pos = Some(tf.translation.truncate()),
            Faction::Blue => blue_hub_pos = Some(tf.translation.truncate()),
        }
    }

    // Grant a Launch Station with 6 Surveillance drones once per match whenever auto-spawn is
    // enabled for a faction (including if Blue Spawner is toggled ON mid-match).
    let need_red_ls = run_red && !ai.red_spawner_launch_granted && red_hub_pos.is_some();
    let need_blue_ls = run_blue && !ai.blue_spawner_launch_granted && blue_hub_pos.is_some();
    if need_red_ls || need_blue_ls {
        let mut obs = collect_spawner_obstacles(red_hub_pos, blue_hub_pos, &obstacles, &cfg);
        if need_red_ls
            && let Some(hub_pos) = red_hub_pos
            && let Some(ls_pos) = grant_spawner_launch_station(
                &mut commands,
                Faction::Red,
                hub_pos,
                &obs.circles,
                &obs.boxes,
                &cfg,
            )
        {
            obs.boxes
                .push((ls_pos, BuildingKind::LaunchStation.half_extents(&cfg)));
            ai.red_spawner_launch_granted = true;
        }
        if need_blue_ls
            && let Some(hub_pos) = blue_hub_pos
            && grant_spawner_launch_station(
                &mut commands,
                Faction::Blue,
                hub_pos,
                &obs.circles,
                &obs.boxes,
                &cfg,
            )
            .is_some()
        {
            ai.blue_spawner_launch_granted = true;
        }
    }

    if run_red && let Some(hub_pos) = red_hub_pos {
        step_faction_spawner(
            &mut commands,
            Faction::Red,
            hub_pos,
            dt,
            preset,
            &cfg,
            &nav,
            &mut sim_rng,
            &mut ai.elapsed,
            &mut ai.light_spawn_timer,
            &mut ai.heavy_spawn_timer,
            &mut ai.artillery_spawn_timer,
        );
    }

    if run_blue && let Some(hub_pos) = blue_hub_pos {
        step_faction_spawner(
            &mut commands,
            Faction::Blue,
            hub_pos,
            dt,
            preset,
            &cfg,
            &nav,
            &mut sim_rng,
            &mut ai.blue_elapsed,
            &mut ai.blue_light_spawn_timer,
            &mut ai.blue_heavy_spawn_timer,
            &mut ai.blue_artillery_spawn_timer,
        );
    }
}

fn collect_spawner_obstacles(
    red_hub_pos: Option<Vec2>,
    blue_hub_pos: Option<Vec2>,
    obstacles: &SpawnerObstacleQueries,
    cfg: &GameConfig,
) -> SpawnerObstacles {
    let mut circles: Vec<(Vec2, f32)> = Vec::new();
    let mut boxes: Vec<(Vec2, Vec2)> = Vec::new();

    let hub_half = hub_half_extents(cfg);
    if let Some(p) = red_hub_pos {
        boxes.push((p, hub_half));
    }
    if let Some(p) = blue_hub_pos {
        boxes.push((p, hub_half));
    }

    for (tf, half_opt, bldg) in obstacles.bldgs_q.iter() {
        let half = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| bldg.kind.half_extents(cfg));
        boxes.push((tf.translation.truncate(), half));
    }
    for (tf, half_opt, site) in obstacles.sites_q.iter() {
        let half = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| site.kind.half_extents(cfg));
        boxes.push((tf.translation.truncate(), half));
    }

    let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
    for (tf, water) in obstacles.nodes.water_q.iter() {
        if water.remaining > WATER_DRY_EPS {
            boxes.push((tf.translation.truncate(), water_half));
        }
    }
    for (tf, _) in obstacles.nodes.ore_q.iter() {
        circles.push((tf.translation.truncate(), cfg.map.ore_deposit_radius));
    }
    for (tf, _) in obstacles.nodes.scrap_q.iter() {
        circles.push((tf.translation.truncate(), cfg.map.scrap_heap_radius));
    }
    for (tf, forest) in obstacles.nodes.forest_q.iter() {
        if forest.remaining > 0.05 {
            circles.push((tf.translation.truncate(), cfg.map.forest_tile_radius));
        }
    }
    for tf in obstacles.nodes.oil_well_q.iter() {
        circles.push((tf.translation.truncate(), cfg.map.oil_well_radius));
    }

    SpawnerObstacles { circles, boxes }
}

fn grant_spawner_launch_station(
    commands: &mut Commands,
    faction: Faction,
    hub_pos: Vec2,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &[(Vec2, Vec2)],
    cfg: &GameConfig,
) -> Option<Vec2> {
    let fwd_x = match faction {
        Faction::Blue => 140.0,
        Faction::Red => -140.0,
    };
    let anchor = hub_pos + Vec2::new(fwd_x, 80.0);
    let ls_pos = find_build_spot(
        anchor,
        BuildingKind::LaunchStation,
        60.0,
        360.0,
        occupied_circles,
        occupied_boxes,
        None,
        cfg,
    )
    .or_else(|| {
        // Tighter clearance fallback if the Hub area is unusually crowded
        let half = BuildingKind::LaunchStation.half_extents(cfg);
        let edge_margin = half.x.max(half.y) + 40.0;
        for ring in 1..=16 {
            let r = 80.0 + ring as f32 * 48.0;
            for step in 0..32 {
                let angle = (step as f32 / 32.0) * std::f32::consts::TAU;
                let raw = clamp_to_map(hub_pos + Vec2::from_angle(angle) * r, cfg, edge_margin);
                let cand = snap_building_to_grid(raw, BuildingKind::LaunchStation, cfg);
                let clear_circles = occupied_circles
                    .iter()
                    .all(|&(op, or)| box_signed_distance(op, cand, half) >= or + 6.0);
                let clear_boxes = occupied_boxes.iter().all(|&(bp, bhalf)| {
                    let dx = (cand.x - bp.x).abs() - (half.x + bhalf.x);
                    let dy = (cand.y - bp.y).abs() - (half.y + bhalf.y);
                    dx.max(dy) >= 6.0
                });
                if clear_circles && clear_boxes {
                    return Some(cand);
                }
            }
        }
        None
    })?;

    let ls_entity =
        spawn_completed_building(commands, cfg, faction, BuildingKind::LaunchStation, ls_pos);
    let pad_slots = BuildingKind::launch_pad_slots(ls_pos, cfg);
    let mut ls_state = LaunchStationState::default();
    for (pad_idx, pad_pos) in pad_slots.into_iter().enumerate() {
        let drone_e = spawn_drone(commands, cfg, faction, DroneKind::Surveillance, pad_pos);
        ls_state.pads[pad_idx] = Some(drone_e);
        let mut flight = AerialFlight::new(pad_pos);
        flight.home_pad = Some((ls_entity, pad_idx));
        flight.parked_on_pad = true;
        commands
            .entity(drone_e)
            .try_insert((flight, UnlimitedSupplies));
    }
    commands.entity(ls_entity).try_insert(ls_state);
    Some(ls_pos)
}

#[allow(clippy::too_many_arguments)]
fn step_faction_spawner(
    commands: &mut Commands,
    faction: Faction,
    hub_pos: Vec2,
    dt: f32,
    preset: &SpawnerPresetConfig,
    cfg: &GameConfig,
    nav: &NavGrid,
    sim_rng: &mut SimRng,
    elapsed: &mut f32,
    light_timer: &mut f32,
    heavy_timer: &mut f32,
    artillery_timer: &mut f32,
) {
    *elapsed += dt;
    if *elapsed < preset.grace_period_secs {
        return;
    }

    let minutes_active = ((*elapsed - preset.grace_period_secs) / 60.0).max(0.0);
    let ramp =
        (1.0 + minutes_active * preset.ramp_per_minute).clamp(1.0, preset.max_ramp_mult.max(1.0));
    let unlimited = cfg.enemy_ai.spawner.unlimited_ammo_and_power;

    let spawn_unit = |commands: &mut Commands, sim_rng: &mut SimRng, kind: DroneKind| {
        let body_r = kind.stats(cfg).body_radius;
        let hub_r = cfg.drones.hub.body_radius.max(40.0);
        let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
        let dist = hub_r + body_r + sim_rng.rng.random_range(26.0..58.0);
        let raw_pos = clamp_to_map(hub_pos + Vec2::from_angle(angle) * dist, cfg, 40.0);
        let pos = nav.nearest_clear_point(raw_pos, body_r, Some(hub_pos));

        let entity = spawn_drone(commands, cfg, faction, kind, pos);
        if unlimited {
            let mut cu = CombatUnit::new(kind, kind.stats(cfg).storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(entity).try_insert((cu, UnlimitedSupplies));
        }
    };

    let light_iv = preset.light_interval_secs.max(0.5);
    *light_timer += dt * ramp;
    while *light_timer >= light_iv {
        *light_timer -= light_iv;
        spawn_unit(commands, sim_rng, DroneKind::LightCombat);
    }

    if *elapsed >= preset.heavy_unlock_secs {
        let heavy_iv = preset.heavy_interval_secs.max(1.0);
        *heavy_timer += dt * ramp;
        while *heavy_timer >= heavy_iv {
            *heavy_timer -= heavy_iv;
            spawn_unit(commands, sim_rng, DroneKind::HeavyCombat);
        }
    }

    if *elapsed >= preset.artillery_unlock_secs {
        let arty_iv = preset.artillery_interval_secs.max(1.0);
        *artillery_timer += dt * ramp;
        while *artillery_timer >= arty_iv {
            *artillery_timer -= arty_iv;
            spawn_unit(commands, sim_rng, DroneKind::Artillery);
        }
    }
}
