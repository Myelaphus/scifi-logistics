use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use rand::RngExt;

use crate::battle_groups::BattleGroupsState;
use crate::config::{EnemyAiMode, GameConfig, SpawnerPresetConfig};
use crate::core::SimRng;
use crate::enemy_ai::combat::base_commit_lights;
use crate::enemy_ai::economy::find_build_spot;
use crate::enemy_ai::{EnemyAiNodes, EnemyAiState};
use crate::map::{
    build_grid_to_world, clamp_to_map, snap_building_to_grid, spawn_completed_building, spawn_drone,
};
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
/// Both factions share the active difficulty preset (`Easy` / `Medium` / `Hard`),
/// `unlimited_ammo_and_power`, and `ammo_consumption_enabled` settings. When auto-spawn is enabled
/// for a faction, that faction is also granted:
/// - A Launch Station with 6 `UnlimitedSupplies` Surveillance drones (no battery consumption, while
///   still calculating traversable distance as if battery-powered).
/// - Three infinite-ammo `AmmoDepot`s near its Hub (one each for `LightAmmo`, `LightShell`, and
///   `ExplodingShell`).
/// - One infinite-Diesel `StorageTank` near its Hub (filled with Diesel; does not drain when
///   drones refuel from it).
/// - Capped, slow-cadence `Supply`, `Apc`, and `Tanker` support drones. Diesel-powered drones
///   (combat and support) consume Diesel normally and refuel via Tankers / the base Diesel tank.
///
/// Red battle groups are directed by `run_red_battle_group_ai`; Blue battle groups keep whatever
/// Hold/Retreat lines and stances the player selects.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_spawner_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    nav: Res<NavGrid>,
    bgs: Res<BattleGroupsState>,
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
    let mut red_supply_count = 0usize;
    let mut blue_supply_count = 0usize;
    let mut red_apc_count = 0usize;
    let mut blue_apc_count = 0usize;
    let mut red_tanker_count = 0usize;
    let mut blue_tanker_count = 0usize;
    let mut red_commander_count = 0usize;
    let mut blue_commander_count = 0usize;
    for (faction, drone, tf, health) in drones_q.iter() {
        if health.is_destroyed() {
            continue;
        }
        if drone.kind == DroneKind::Supply {
            match *faction {
                Faction::Red => red_supply_count += 1,
                Faction::Blue => blue_supply_count += 1,
            }
        }
        if drone.kind == DroneKind::Apc {
            match *faction {
                Faction::Red => red_apc_count += 1,
                Faction::Blue => blue_apc_count += 1,
            }
        }
        if drone.kind == DroneKind::Tanker {
            match *faction {
                Faction::Red => red_tanker_count += 1,
                Faction::Blue => blue_tanker_count += 1,
            }
        }
        if drone.kind == DroneKind::Commander && !health.is_disabled(&cfg.health) {
            match *faction {
                Faction::Red => red_commander_count += 1,
                Faction::Blue => blue_commander_count += 1,
            }
        }
        if drone.kind != DroneKind::Hub || health.is_disabled(&cfg.health) {
            continue;
        }
        match *faction {
            Faction::Red => red_hub_pos = Some(tf.translation.truncate()),
            Faction::Blue => blue_hub_pos = Some(tf.translation.truncate()),
        }
    }

    // Grant a Launch Station (with 6 Surveillance drones), 3 infinite Ammo Depots, and 1 infinite
    // Diesel Storage Tank once per match whenever auto-spawn is enabled for a faction (including
    // mid-match toggles).
    let need_red_ls = run_red && !ai.red_spawner_launch_granted && red_hub_pos.is_some();
    let need_blue_ls = run_blue && !ai.blue_spawner_launch_granted && blue_hub_pos.is_some();
    let need_red_depots = run_red && !ai.red_spawner_depots_granted && red_hub_pos.is_some();
    let need_blue_depots = run_blue && !ai.blue_spawner_depots_granted && blue_hub_pos.is_some();
    let need_red_tank = run_red && !ai.red_spawner_diesel_tank_granted && red_hub_pos.is_some();
    let need_blue_tank = run_blue && !ai.blue_spawner_diesel_tank_granted && blue_hub_pos.is_some();
    if need_red_ls
        || need_blue_ls
        || need_red_depots
        || need_blue_depots
        || need_red_tank
        || need_blue_tank
    {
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
        if need_red_depots
            && let Some(hub_pos) = red_hub_pos
            && grant_spawner_ammo_depots(
                &mut commands,
                Faction::Red,
                hub_pos,
                &obs.circles,
                &mut obs.boxes,
                &cfg,
            )
        {
            ai.red_spawner_depots_granted = true;
        }
        if need_red_tank
            && let Some(hub_pos) = red_hub_pos
            && grant_spawner_diesel_tank(
                &mut commands,
                Faction::Red,
                hub_pos,
                &obs.circles,
                &mut obs.boxes,
                &cfg,
            )
        {
            ai.red_spawner_diesel_tank_granted = true;
        }
        if need_blue_ls
            && let Some(hub_pos) = blue_hub_pos
            && let Some(ls_pos) = grant_spawner_launch_station(
                &mut commands,
                Faction::Blue,
                hub_pos,
                &obs.circles,
                &obs.boxes,
                &cfg,
            )
        {
            obs.boxes
                .push((ls_pos, BuildingKind::LaunchStation.half_extents(&cfg)));
            ai.blue_spawner_launch_granted = true;
        }
        if need_blue_depots
            && let Some(hub_pos) = blue_hub_pos
            && grant_spawner_ammo_depots(
                &mut commands,
                Faction::Blue,
                hub_pos,
                &obs.circles,
                &mut obs.boxes,
                &cfg,
            )
        {
            ai.blue_spawner_depots_granted = true;
        }
        if need_blue_tank
            && let Some(hub_pos) = blue_hub_pos
            && grant_spawner_diesel_tank(
                &mut commands,
                Faction::Blue,
                hub_pos,
                &obs.circles,
                &mut obs.boxes,
                &cfg,
            )
        {
            ai.blue_spawner_diesel_tank_granted = true;
        }
    }

    // Gate additional Commanders (beyond the opening BG and replacing fallen Commanders) until
    // existing forming BGs reach combat-ready Light strength. Otherwise spawning a new Commander
    // every few minutes dilutes incoming Lights evenly across 7-8 uncommitted BGs and stalls
    // advances for 25+ minutes.
    let min_commit_lights = base_commit_lights(preset.aggressiveness, &cfg);
    let can_spawn_additional_commander = |faction: Faction, live_cmdrs: usize| -> bool {
        let groups = bgs.groups(faction);
        let assigned_cmdrs: usize = groups.iter().map(|g| g.commander_count).sum();
        let vacant_slots: usize = groups
            .iter()
            .filter(|g| g.has_room_for(DroneKind::Commander, &cfg))
            .count();
        let unassigned_cmdrs = live_cmdrs.saturating_sub(assigned_cmdrs);
        if vacant_slots > unassigned_cmdrs {
            return true;
        }
        if unassigned_cmdrs > 0 || groups.is_empty() {
            return false;
        }
        groups.iter().all(|g| {
            g.light_count >= min_commit_lights
                || match faction {
                    Faction::Red => ai.committed_groups.contains(&g.id),
                    Faction::Blue => g.peak_count > min_commit_lights,
                }
        })
    };
    let red_can_spawn_cmdr = can_spawn_additional_commander(Faction::Red, red_commander_count);
    let blue_can_spawn_cmdr = can_spawn_additional_commander(Faction::Blue, blue_commander_count);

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
            red_supply_count,
            red_apc_count,
            red_tanker_count,
            red_commander_count,
            red_can_spawn_cmdr,
            &mut ai.red_opening_commander_spawned,
            &mut ai.elapsed,
            &mut ai.commander_spawn_timer,
            &mut ai.light_spawn_timer,
            &mut ai.ifv_spawn_timer,
            &mut ai.heavy_spawn_timer,
            &mut ai.artillery_spawn_timer,
            &mut ai.supply_spawn_timer,
            &mut ai.apc_spawn_timer,
            &mut ai.tanker_spawn_timer,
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
            blue_supply_count,
            blue_apc_count,
            blue_tanker_count,
            blue_commander_count,
            blue_can_spawn_cmdr,
            &mut ai.blue_opening_commander_spawned,
            &mut ai.blue_elapsed,
            &mut ai.blue_commander_spawn_timer,
            &mut ai.blue_light_spawn_timer,
            &mut ai.blue_ifv_spawn_timer,
            &mut ai.blue_heavy_spawn_timer,
            &mut ai.blue_artillery_spawn_timer,
            &mut ai.blue_supply_spawn_timer,
            &mut ai.blue_apc_spawn_timer,
            &mut ai.blue_tanker_spawn_timer,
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
    if let Some(terrain) = obstacles.nodes.terrain.as_deref() {
        let base_range_sq = 1200.0_f32 * 1200.0_f32;
        for &(gx, gy) in terrain.cliff_cells.iter().chain(terrain.ramp_cells.iter()) {
            let p = build_grid_to_world(gx, gy, cfg);
            let near_hub = red_hub_pos.is_some_and(|h| p.distance_squared(h) <= base_range_sq)
                || blue_hub_pos.is_some_and(|h| p.distance_squared(h) <= base_range_sq);
            if near_hub {
                boxes.push((p, water_half));
            }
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

fn find_spawner_building_spot(
    anchor: Vec2,
    hub_pos: Vec2,
    kind: BuildingKind,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &[(Vec2, Vec2)],
    cfg: &GameConfig,
) -> Option<Vec2> {
    find_build_spot(
        anchor,
        kind,
        60.0,
        360.0,
        occupied_circles,
        occupied_boxes,
        None,
        cfg,
    )
    .or_else(|| {
        // Tighter clearance fallback if the Hub area is unusually crowded
        let half = kind.half_extents(cfg);
        let edge_margin = half.x.max(half.y) + 40.0;
        for ring in 1..=16 {
            let r = 80.0 + ring as f32 * 48.0;
            for step in 0..32 {
                let angle = (step as f32 / 32.0) * std::f32::consts::TAU;
                let raw = clamp_to_map(hub_pos + Vec2::from_angle(angle) * r, cfg, edge_margin);
                let cand = snap_building_to_grid(raw, kind, cfg);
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
    })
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
    let ls_pos = find_spawner_building_spot(
        anchor,
        hub_pos,
        BuildingKind::LaunchStation,
        occupied_circles,
        occupied_boxes,
        cfg,
    )?;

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
            .try_insert((flight, UnlimitedSupplies, ExemptFromDroneCap));
    }
    commands.entity(ls_entity).try_insert(ls_state);
    Some(ls_pos)
}

/// Grants three non-depleting (`infinite_supply = true`) Ammo Depots near `hub_pos`:
/// one each for `LightAmmo`, `LightShell`, and `ExplodingShell`.
fn grant_spawner_ammo_depots(
    commands: &mut Commands,
    faction: Faction,
    hub_pos: Vec2,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &mut Vec<(Vec2, Vec2)>,
    cfg: &GameConfig,
) -> bool {
    let fwd_x = match faction {
        Faction::Blue => 140.0,
        Faction::Red => -140.0,
    };
    let specs: [(ResourceKind, Vec2); 3] = [
        (ResourceKind::LightAmmo, Vec2::new(fwd_x, -90.0)),
        (ResourceKind::LightShell, Vec2::new(fwd_x, -190.0)),
        (ResourceKind::ExplodingShell, Vec2::new(fwd_x * 0.4, -140.0)),
    ];
    let half = BuildingKind::AmmoDepot.half_extents(cfg);
    let mut scratch_boxes = occupied_boxes.clone();
    let mut placements: Vec<(ResourceKind, Vec2)> = Vec::with_capacity(specs.len());

    for (ammo_kind, offset) in specs {
        let Some(pos) = find_spawner_building_spot(
            hub_pos + offset,
            hub_pos,
            BuildingKind::AmmoDepot,
            occupied_circles,
            &scratch_boxes,
            cfg,
        ) else {
            return false;
        };
        scratch_boxes.push((pos, half));
        placements.push((ammo_kind, pos));
    }

    for (ammo_kind, pos) in placements {
        let depot_e =
            spawn_completed_building(commands, cfg, faction, BuildingKind::AmmoDepot, pos);
        let mut inv = Inventory::new(cfg.buildings.ammo_depot.storage_capacity);
        inv.set_domain_slice(&ResourceKind::AMMO_TYPES);
        inv.set_allowed_slice(&[ammo_kind]);
        inv.add_unfiltered(ammo_kind, inv.capacity);
        inv.infinite_supply = true;
        commands.entity(depot_e).try_insert(inv);
        occupied_boxes.push((pos, half));
    }
    true
}

/// Grants one non-depleting (`infinite_supply = true`) Storage Tank pre-filled with Diesel near
/// `hub_pos` so Tanker drones can continuously refuel the faction's diesel-powered units.
fn grant_spawner_diesel_tank(
    commands: &mut Commands,
    faction: Faction,
    hub_pos: Vec2,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &mut Vec<(Vec2, Vec2)>,
    cfg: &GameConfig,
) -> bool {
    let fwd_x = match faction {
        Faction::Blue => 140.0,
        Faction::Red => -140.0,
    };
    let anchor = hub_pos + Vec2::new(fwd_x * 0.4, 150.0);
    let Some(pos) = find_spawner_building_spot(
        anchor,
        hub_pos,
        BuildingKind::StorageTank,
        occupied_circles,
        occupied_boxes,
        cfg,
    ) else {
        return false;
    };
    let tank_e = spawn_completed_building(commands, cfg, faction, BuildingKind::StorageTank, pos);
    let mut fluid = FluidStorage::new_filtered(
        cfg.buildings.storage_tank.fluid_capacity,
        Some(FluidKind::Diesel),
    );
    fluid.add(FluidKind::Diesel, fluid.capacity);
    fluid.infinite_supply = true;
    let tank_state = StorageTankState {
        producer_fed: true,
        connected_network_id: 0,
    };
    commands.entity(tank_e).try_insert((fluid, tank_state));
    occupied_boxes.push((pos, BuildingKind::StorageTank.half_extents(cfg)));
    true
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
    mut live_supply_drones: usize,
    mut live_apc_drones: usize,
    mut live_tanker_drones: usize,
    mut live_commanders: usize,
    can_spawn_additional_commander: bool,
    opening_commander_spawned: &mut bool,
    elapsed: &mut f32,
    commander_timer: &mut f32,
    light_timer: &mut f32,
    ifv_timer: &mut f32,
    heavy_timer: &mut f32,
    artillery_timer: &mut f32,
    supply_timer: &mut f32,
    apc_timer: &mut f32,
    tanker_timer: &mut f32,
) {
    *elapsed += dt;
    if *elapsed < preset.grace_period_secs {
        return;
    }

    let minutes_active = ((*elapsed - preset.grace_period_secs) / 60.0).max(0.0);
    let ramp =
        (1.0 + minutes_active * preset.ramp_per_minute).clamp(1.0, preset.max_ramp_mult.max(1.0));
    let unlimited_energy = cfg.enemy_ai.spawner.unlimited_ammo_and_power;
    let unlimited_ammo = unlimited_energy && !cfg.enemy_ai.spawner.ammo_consumption_enabled;

    let pick_spawn_pos = |sim_rng: &mut SimRng, kind: DroneKind| -> Vec2 {
        let body_r = kind.stats(cfg).body_radius;
        let hub_r = cfg.drones.hub.body_radius.max(40.0);
        let angle = sim_rng.rng.random_range(0.0..std::f32::consts::TAU);
        let dist = hub_r + body_r + sim_rng.rng.random_range(26.0..58.0);
        let raw_pos = clamp_to_map(hub_pos + Vec2::from_angle(angle) * dist, cfg, 40.0);
        nav.nearest_clear_point(raw_pos, body_r, Some(hub_pos))
    };

    let spawn_unit = |commands: &mut Commands, sim_rng: &mut SimRng, kind: DroneKind| {
        let pos = pick_spawn_pos(sim_rng, kind);
        let entity = spawn_drone(commands, cfg, faction, kind, pos);
        commands.entity(entity).try_insert(ExemptFromDroneCap);
        if unlimited_ammo {
            let mut cu = CombatUnit::new(kind, kind.stats(cfg).storage_capacity);
            cu.ammo = cu.max_ammo;
            cu.ready_to_deploy = true;
            commands.entity(entity).try_insert((cu, UnlimitedSupplies));
        } else if unlimited_energy && !kind.uses_diesel() {
            // Battery-powered drones (LightCombat) keep UnlimitedPower since spawner mode has no
            // battery factories, while Diesel-powered drones consume Diesel normally.
            commands.entity(entity).try_insert(UnlimitedPower);
        }
    };

    let spawn_supply = |commands: &mut Commands, sim_rng: &mut SimRng| {
        let pos = pick_spawn_pos(sim_rng, DroneKind::Supply);
        let entity = spawn_drone(commands, cfg, faction, DroneKind::Supply, pos);
        commands.entity(entity).try_insert(ExemptFromDroneCap);
    };

    let spawn_apc = |commands: &mut Commands, sim_rng: &mut SimRng| {
        let pos = pick_spawn_pos(sim_rng, DroneKind::Apc);
        let entity = spawn_drone(commands, cfg, faction, DroneKind::Apc, pos);
        commands.entity(entity).try_insert(ExemptFromDroneCap);
        if unlimited_ammo {
            let mut mw = MountedWeapon::new(
                ResourceKind::LightShell,
                DroneKind::Apc.stats(cfg).storage_capacity,
            );
            mw.ammo = mw.max_ammo;
            commands.entity(entity).try_insert((mw, UnlimitedSupplies));
        }
    };

    let spawn_tanker = |commands: &mut Commands, sim_rng: &mut SimRng| {
        let pos = pick_spawn_pos(sim_rng, DroneKind::Tanker);
        let entity = spawn_drone(commands, cfg, faction, DroneKind::Tanker, pos);
        commands.entity(entity).try_insert(ExemptFromDroneCap);
    };

    let max_commanders = cfg.battle_groups.max_groups.max(1);
    if !*opening_commander_spawned {
        *opening_commander_spawned = true;
        if live_commanders < max_commanders {
            spawn_unit(commands, sim_rng, DroneKind::Commander);
            live_commanders += 1;
        }
    }
    let cmdr_iv = preset.commander_interval_secs.max(10.0);
    if live_commanders < max_commanders {
        *commander_timer = (*commander_timer + dt * ramp).min(cmdr_iv);
        if *commander_timer >= cmdr_iv && can_spawn_additional_commander {
            *commander_timer -= cmdr_iv;
            spawn_unit(commands, sim_rng, DroneKind::Commander);
        }
    } else {
        *commander_timer = 0.0;
    }

    let light_iv = preset.light_interval_secs.max(0.5);
    *light_timer += dt * ramp;
    while *light_timer >= light_iv {
        *light_timer -= light_iv;
        spawn_unit(commands, sim_rng, DroneKind::LightCombat);
    }

    if *elapsed >= preset.ifv_unlock_secs {
        let ifv_iv = preset.ifv_interval_secs.max(1.0);
        *ifv_timer += dt * ramp;
        while *ifv_timer >= ifv_iv {
            *ifv_timer -= ifv_iv;
            spawn_unit(commands, sim_rng, DroneKind::Ifv);
        }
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

    let supply_iv = preset.supply_interval_secs.max(1.0);
    if live_supply_drones < preset.max_supply_drones {
        *supply_timer += dt;
        while *supply_timer >= supply_iv && live_supply_drones < preset.max_supply_drones {
            *supply_timer -= supply_iv;
            spawn_supply(commands, sim_rng);
            live_supply_drones += 1;
        }
    } else {
        *supply_timer = 0.0;
    }

    let apc_iv = preset.apc_interval_secs.max(1.0);
    if live_apc_drones < preset.max_apc_drones {
        *apc_timer += dt;
        while *apc_timer >= apc_iv && live_apc_drones < preset.max_apc_drones {
            *apc_timer -= apc_iv;
            spawn_apc(commands, sim_rng);
            live_apc_drones += 1;
        }
    } else {
        *apc_timer = 0.0;
    }

    let tanker_iv = preset.tanker_interval_secs.max(1.0);
    if live_tanker_drones < preset.max_tanker_drones {
        *tanker_timer += dt;
        while *tanker_timer >= tanker_iv && live_tanker_drones < preset.max_tanker_drones {
            *tanker_timer -= tanker_iv;
            spawn_tanker(commands, sim_rng);
            live_tanker_drones += 1;
        }
    } else {
        *tanker_timer = 0.0;
    }
}
