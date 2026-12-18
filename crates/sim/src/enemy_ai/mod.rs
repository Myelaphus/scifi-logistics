pub mod combat;
mod economy;
mod infra;
pub mod roles;
mod spawner;
pub mod surveillance;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

use crate::battle_groups::BattleGroupsState;
use crate::cliffs::TerrainElevation;
use crate::config::{EnemyAiMode, GameConfig};
use crate::core::{MatchResetWorld, SimSet};
use crate::enemy_ai::economy::{
    AiWorldEval, find_build_spot, pick_build_anchor, pick_next_building, pick_next_worker_for_hub,
};
use crate::enemy_ai::infra::{
    find_red_water_pump_spot, queue_missing_red_pipes, queue_red_power_pole,
};
use crate::enemy_ai::roles::{
    AiFactoryRole, AiWarehouseRole, assign_and_configure_specialized_buildings, prune_dead_roles,
};
use crate::fog::FogOfWar;
use crate::map::{
    build_grid_to_world, overlaps_ore_deposit, spawn_construction_site, spawn_water_pump_site,
    world_to_build_grid,
};
use crate::perf::{PerfScope, perf_begin, perf_end};
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

#[derive(SystemParam)]
pub(crate) struct EnemyAiNodes<'w, 's> {
    pub ore_q: Query<'w, 's, (&'static Transform, &'static OreDeposit)>,
    pub scrap_q: Query<'w, 's, (&'static Transform, &'static ScrapHeap)>,
    pub forest_q: Query<'w, 's, (&'static Transform, &'static ForestTile)>,
    pub water_q: Query<'w, 's, (&'static Transform, &'static WaterTile)>,
    pub oil_well_q: Query<'w, 's, &'static Transform, With<OilWell>>,
    pub terrain: Option<Res<'w, TerrainElevation>>,
}

#[derive(Resource, Default)]
pub struct EnemyAiState {
    pub timer: f32,
    pub elapsed: f32,
    pub commander_spawn_timer: f32,
    pub red_opening_commander_spawned: bool,
    pub light_spawn_timer: f32,
    pub ifv_spawn_timer: f32,
    pub heavy_spawn_timer: f32,
    pub artillery_spawn_timer: f32,
    pub supply_spawn_timer: f32,
    pub apc_spawn_timer: f32,
    pub tanker_spawn_timer: f32,
    pub blue_elapsed: f32,
    pub blue_commander_spawn_timer: f32,
    pub blue_opening_commander_spawned: bool,
    pub blue_light_spawn_timer: f32,
    pub blue_ifv_spawn_timer: f32,
    pub blue_heavy_spawn_timer: f32,
    pub blue_artillery_spawn_timer: f32,
    pub blue_supply_spawn_timer: f32,
    pub blue_apc_spawn_timer: f32,
    pub blue_tanker_spawn_timer: f32,
    /// True once Red has been granted its auto-spawner Launch Station + 6 Surveillance drones.
    pub red_spawner_launch_granted: bool,
    /// True once Blue has been granted its auto-spawner Launch Station + 6 Surveillance drones.
    pub blue_spawner_launch_granted: bool,
    /// True once Red has been granted its 3 infinite spawner Ammo Depots.
    pub red_spawner_depots_granted: bool,
    /// True once Blue has been granted its 3 infinite spawner Ammo Depots.
    pub blue_spawner_depots_granted: bool,
    /// True once Red has been granted its infinite spawner Diesel Storage Tank.
    pub red_spawner_diesel_tank_granted: bool,
    /// True once Blue has been granted its infinite spawner Diesel Storage Tank.
    pub blue_spawner_diesel_tank_granted: bool,
    /// Decision tick accumulator for Red's Surveillance AI controller.
    pub surveillance_timer: f32,
    /// Launch stagger cooldown between consecutive Red Surveillance drone sorties.
    pub surveillance_launch_cooldown: f32,
    /// Recently dispatched Red Surveillance targets `(world_pos, remaining_ttl_secs)` for spread.
    pub recent_surveil_targets: Vec<(Vec2, f32)>,
    pub factory_roles: HashMap<Entity, AiFactoryRole>,
    pub ammo_depot_roles: HashMap<Entity, ResourceKind>,
    pub warehouse_roles: HashMap<Entity, AiWarehouseRole>,
    pub red_front_col: Option<usize>,
    pub red_advance_cooldown: f32,
    pub combat_ai_timer: f32,
    /// Red battle groups currently shattered/rebuilding in a safe rear sector until >= 75% strength.
    pub rebuilding_groups: HashSet<u32>,
    /// Red battle groups that have reached >= 75% strength and are committed to frontline combat.
    /// Hysteresis: once committed, a BG stays in the fight even if it drops slightly below 75%,
    /// only withdrawing when Elastic Defense triggers or the BG becomes shattered.
    pub committed_groups: HashSet<u32>,
    /// Fog-fair per-sector intelligence grid (enemy power, shift deltas, Red attrition heat).
    pub intel: combat::intel::SectorIntelGrid,
    /// Active coordinated multi-battle-group operational maneuver.
    pub operation: combat::operations::OperationState,
    /// Seeded opening/BroadFront lane doctrine (rotates across seeds so Red doesn't always stack center).
    pub lane_doctrine: Option<combat::tactics::LaneDoctrine>,
    /// Match-variable unified front strategy, randomized row priorities, and dynamic push focus.
    pub front_strategy: combat::frontline::FrontStrategy,
}

pub struct EnemyAiPlugin;

impl Plugin for EnemyAiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EnemyAiState>()
            .add_observer(on_match_reset_ai)
            .add_systems(
                FixedUpdate,
                (
                    perf_begin(PerfScope::SimEnemyAi),
                    run_enemy_ai,
                    spawner::run_spawner_enemy_ai,
                    perf_end(PerfScope::SimEnemyAi),
                    perf_begin(PerfScope::SimEnemyCombatAi),
                    combat::run_red_battle_group_ai,
                    surveillance::run_red_surveillance_ai,
                    perf_end(PerfScope::SimEnemyCombatAi),
                )
                    .chain()
                    .in_set(SimSet::Ai),
            );
    }
}

fn on_match_reset_ai(_trigger: On<MatchResetWorld>, mut ai: ResMut<EnemyAiState>) {
    *ai = EnemyAiState::default();
}

pub(crate) type EnemyAiBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static PowerStatus,
        &'static mut Inventory,
        Option<&'static mut FactoryState>,
        Option<&'static mut ProductionPaused>,
        Option<&'static BodyHalfExtents>,
        Option<&'static WaterPumpState>,
        Option<&'static PipeTile>,
        Option<&'static mut PowerPoleNode>,
    ),
    (Without<Drone>, Without<ConstructionSite>),
>;

pub(crate) type EnemyAiSiteQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Transform,
        &'static ConstructionSite,
        Option<&'static BodyHalfExtents>,
        Option<&'static WaterPumpState>,
        Option<&'static PipeTile>,
        Option<&'static mut PowerPoleNode>,
    ),
    Without<Building>,
>;

#[allow(clippy::too_many_arguments)]
fn run_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    power_sum: Res<PowerSummary>,
    territory: Res<TerritoryState>,
    battle_groups: Option<Res<BattleGroupsState>>,
    mut ai: ResMut<EnemyAiState>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    nodes: EnemyAiNodes,
    mut hub_q: Query<(&Faction, &Transform, &mut HubState, &Inventory), With<Drone>>,
    drones_q: Query<(&Faction, &Drone, &Health, Option<&CombatUnit>)>,
    mut sites_q: EnemyAiSiteQuery,
    mut bldgs_q: EnemyAiBuildingQuery,
) {
    if cfg.enemy_ai.mode != EnemyAiMode::FullEconomy {
        return;
    }
    let dt = time.delta_secs();
    ai.elapsed += dt;
    ai.timer += dt;
    if ai.timer < cfg.enemy_ai.decision_interval {
        return;
    }
    ai.timer = 0.0;

    // -------------------------------------------------------------------------
    // 1. Move Red Hub near starting scrap heap / ore deposit & deploy
    // -------------------------------------------------------------------------
    let all_node_positions: Vec<Vec2> = nodes
        .ore_q
        .iter()
        .map(|(otf, _)| otf.translation.truncate())
        .chain(
            nodes
                .scrap_q
                .iter()
                .map(|(stf, _)| stf.translation.truncate()),
        )
        .chain(
            nodes
                .forest_q
                .iter()
                .filter(|(_, f)| f.remaining > 0.05)
                .map(|(ftf, _)| ftf.translation.truncate()),
        )
        .chain(nodes.oil_well_q.iter().map(|tf| tf.translation.truncate()))
        .collect();
    let node_radius = cfg
        .map
        .ore_deposit_radius
        .max(cfg.map.scrap_heap_radius)
        .max(cfg.map.forest_tile_radius)
        .max(cfg.map.oil_well_radius);

    let mut red_hub_pos: Option<Vec2> = None;
    let mut red_hub_deployed = false;
    let mut hub_metal = 0.0_f32;

    for (faction, tf, mut hstate, inv) in hub_q.iter_mut() {
        if *faction != Faction::Red {
            continue;
        }
        let pos = tf.translation.truncate();
        red_hub_pos = Some(pos);
        hub_metal += inv.amount(ResourceKind::Metal);

        if hstate.mode == HubMode::Vehicle {
            let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
            let on_node = overlaps_ore_deposit(
                pos,
                cfg.drones.hub.body_radius,
                node_radius,
                all_node_positions.iter().copied(),
            ) || crate::map::overlaps_box_footprint(
                pos,
                hub_half_extents(&cfg),
                [],
                nodes
                    .water_q
                    .iter()
                    .filter(|(_, w)| w.remaining > WATER_DRY_EPS)
                    .map(|(wtf, _)| (wtf.translation.truncate(), water_half)),
            ) || nodes
                .terrain
                .as_deref()
                .is_some_and(|t| t.overlaps_cliff_or_ramp_footprint(pos, hub_half_extents(&cfg)));
            let nearest_node = nodes
                .scrap_q
                .iter()
                .filter(|(stf, s)| {
                    s.remaining > 10.0 && fog.is_revealed(Faction::Red, stf.translation.truncate())
                })
                .map(|(stf, _)| stf.translation.truncate())
                .chain(
                    nodes
                        .ore_q
                        .iter()
                        .filter(|(otf, o)| {
                            o.remaining > 10.0
                                && fog.is_revealed(Faction::Red, otf.translation.truncate())
                        })
                        .map(|(otf, _)| otf.translation.truncate()),
                )
                .min_by(|a, b| pos.distance(*a).total_cmp(&pos.distance(*b)));

            if let Some(node_pos) = nearest_node {
                let away = (pos - node_pos).normalize_or_zero();
                let dir = if away.length_squared() < 0.01 {
                    Vec2::X
                } else {
                    away
                };
                let desired = node_pos + dir * 115.0;
                if !on_node && (pos.distance(desired) <= 28.0 || ai.elapsed > 4.5) {
                    hstate.mode = HubMode::Building;
                    hstate.move_target = None;
                    red_hub_deployed = true;
                } else {
                    hstate.move_target = Some(desired);
                }
            } else if !on_node && ai.elapsed > 3.0 {
                hstate.mode = HubMode::Building;
                hstate.move_target = None;
                red_hub_deployed = true;
            }
        } else {
            red_hub_deployed = true;
        }
    }

    let (Some(hub_pos), true) = (red_hub_pos, red_hub_deployed) else {
        return;
    };

    // -------------------------------------------------------------------------
    // 2. Tally Red's current state & prune despawned specialized buildings
    // -------------------------------------------------------------------------
    let mut alive_red_bldgs = HashSet::new();
    for (e, f, _, _, _, _, _, _, _, _, _, _) in bldgs_q.iter() {
        if *f == Faction::Red {
            alive_red_bldgs.insert(e);
        }
    }
    prune_dead_roles(&mut ai, &alive_red_bldgs);

    let eval = evaluate_red_world(
        hub_pos,
        hub_metal,
        &ai,
        &cfg,
        &fog,
        &nodes,
        &all_node_positions,
        node_radius,
        &drones_q,
        &sites_q,
        &bldgs_q,
    );

    // -------------------------------------------------------------------------
    // 3. Hub worker production queue (dynamic, unbounded scaling)
    // -------------------------------------------------------------------------
    if let Some(worker_kind) = pick_next_worker_for_hub(&eval, &cfg) {
        for (f, _, mut hs, _) in hub_q.iter_mut() {
            if *f == Faction::Red && hs.build_queue.is_empty() {
                hs.build_queue.push_back(worker_kind);
            }
        }
    }

    // -------------------------------------------------------------------------
    // 4. Pipe connectivity between Red WaterPumps and Red PowerPlants
    // -------------------------------------------------------------------------
    queue_missing_red_pipes(
        &mut commands,
        &cfg,
        &mut queue_counter,
        &eval,
        &nodes,
        &bldgs_q,
        &sites_q,
    );

    // -------------------------------------------------------------------------
    // 5. Specialized structure placement (no hard caps)
    // -------------------------------------------------------------------------
    if let Some(kind) = pick_next_building(&ai, &eval, &power_sum, &cfg) {
        if kind == BuildingKind::WaterPump {
            if let Some(pump) = find_red_water_pump_spot(hub_pos, &fog, &eval, &nodes, &cfg) {
                spawn_water_pump_site(&mut commands, &cfg, &mut queue_counter, Faction::Red, pump);
            }
        } else if kind == BuildingKind::PowerPole {
            queue_red_power_pole(
                &mut commands,
                &cfg,
                &mut queue_counter,
                &eval,
                &mut bldgs_q,
                &mut sites_q,
            );
        } else {
            let pole_service = cfg.buildings.power_pole.service_radius;
            let anchor = pick_build_anchor(kind, &eval, &territory, battle_groups.as_deref(), &cfg);
            let (min_r, max_r) = match kind {
                BuildingKind::Trench => (15.0, 90.0),
                BuildingKind::PowerPlant => (45.0, 220.0),
                BuildingKind::AmmoDepot | BuildingKind::SupplyCache => (45.0, 240.0),
                _ if kind.requires_power() && !eval.power_poles.is_empty() => (45.0, 180.0),
                _ => (110.0, 360.0),
            };
            let pole_positions: Vec<Vec2> = eval.power_poles.iter().map(|&(p, _)| p).collect();
            let require_power_cover = if kind.requires_power() && !pole_positions.is_empty() {
                Some((pole_positions.as_slice(), (pole_service - 20.0).max(40.0)))
            } else {
                None
            };
            if let Some(spot) = find_build_spot(
                anchor,
                kind,
                min_r,
                max_r,
                &eval.occupied_circles,
                &eval.occupied_boxes,
                require_power_cover,
                &cfg,
            ) {
                spawn_construction_site(
                    &mut commands,
                    &cfg,
                    &mut queue_counter,
                    Faction::Red,
                    kind,
                    spot,
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // 5. Assign & enforce permanent specialized roles on Warehouses, Depots, Factories
    // -------------------------------------------------------------------------
    assign_and_configure_specialized_buildings(&mut ai, &eval, &cfg, &mut bldgs_q);
}

#[allow(clippy::too_many_arguments)]
fn evaluate_red_world(
    hub_pos: Vec2,
    hub_metal: f32,
    ai: &EnemyAiState,
    cfg: &GameConfig,
    fog: &FogOfWar,
    nodes: &EnemyAiNodes,
    all_node_positions: &[Vec2],
    node_radius: f32,
    drones_q: &Query<(&Faction, &Drone, &Health, Option<&CombatUnit>)>,
    sites_q: &EnemyAiSiteQuery,
    bldgs_q: &EnemyAiBuildingQuery,
) -> AiWorldEval {
    let mut drone_counts = HashMap::<DroneKind, usize>::new();
    let mut waiting_light_ammo = 0usize;
    let mut waiting_light_shell = 0usize;
    let mut waiting_exp_shell = 0usize;
    let mut total_workers = 0usize;

    for (f, d, h, combat) in drones_q.iter() {
        if *f == Faction::Red && !h.is_destroyed() {
            *drone_counts.entry(d.kind).or_insert(0) += 1;
            if d.kind.is_worker() {
                total_workers += 1;
            }
            if let Some(c) = combat
                && !c.ready_to_deploy
            {
                match c.ammo_kind {
                    ResourceKind::LightAmmo => waiting_light_ammo += 1,
                    ResourceKind::LightShell => waiting_light_shell += 1,
                    ResourceKind::ExplodingShell => waiting_exp_shell += 1,
                    _ => {}
                }
            }
        }
    }

    // Group revealed non-depleted resource tiles by patch_id so multi-tile patches
    // count as one patch each (rather than inflating Harvester/Miner quotas per tile).
    let mut scrap_patch_sums: HashMap<u32, (Vec2, usize)> = HashMap::new();
    let mut scrap_solo: Vec<Vec2> = Vec::new();
    for (stf, s) in nodes.scrap_q.iter() {
        let p = stf.translation.truncate();
        if s.remaining > 10.0 && fog.is_revealed(Faction::Red, p) {
            if s.patch_id != 0 {
                let entry = scrap_patch_sums
                    .entry(s.patch_id)
                    .or_insert((Vec2::ZERO, 0));
                entry.0 += p;
                entry.1 += 1;
            } else {
                scrap_solo.push(p);
            }
        }
    }
    let mut revealed_scrap_nodes: Vec<Vec2> = scrap_patch_sums
        .into_values()
        .map(|(sum, cnt)| sum / cnt as f32)
        .chain(scrap_solo)
        .collect();
    revealed_scrap_nodes.sort_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)));

    let mut ore_patch_sums: HashMap<u32, (Vec2, usize)> = HashMap::new();
    let mut ore_solo: Vec<Vec2> = Vec::new();
    for (otf, o) in nodes.ore_q.iter() {
        let p = otf.translation.truncate();
        if o.remaining > 10.0 && fog.is_revealed(Faction::Red, p) {
            if o.patch_id != 0 {
                let entry = ore_patch_sums.entry(o.patch_id).or_insert((Vec2::ZERO, 0));
                entry.0 += p;
                entry.1 += 1;
            } else {
                ore_solo.push(p);
            }
        }
    }
    let mut revealed_ore_nodes: Vec<Vec2> = ore_patch_sums
        .into_values()
        .map(|(sum, cnt)| sum / cnt as f32)
        .chain(ore_solo)
        .collect();
    revealed_ore_nodes.sort_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)));

    let nearest_resource_pos = revealed_scrap_nodes
        .iter()
        .chain(revealed_ore_nodes.iter())
        .copied()
        .min_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)));

    let mut bldg_counts = HashMap::<BuildingKind, usize>::new();
    let mut built_factories = 0usize;
    let mut built_warehouses = 0usize;
    let mut occupied_boxes = vec![(hub_pos, hub_half_extents(cfg))];
    let water_half = Vec2::splat(cfg.map.build_grid_size * 0.5);
    for (wtf, w) in nodes.water_q.iter() {
        if w.remaining > WATER_DRY_EPS {
            occupied_boxes.push((wtf.translation.truncate(), water_half));
        }
    }
    if let Some(terrain) = nodes.terrain.as_deref() {
        let base_range_sq = 2400.0_f32 * 2400.0_f32;
        for &(gx, gy) in terrain.cliff_cells.iter().chain(terrain.ramp_cells.iter()) {
            let p = build_grid_to_world(gx, gy, cfg);
            if p.distance_squared(hub_pos) <= base_range_sq {
                occupied_boxes.push((p, water_half));
            }
        }
    }
    let mut occupied_circles = Vec::new();
    for &np in all_node_positions {
        occupied_circles.push((np, node_radius + 14.0));
    }

    let mut power_plants = Vec::new();
    let mut water_pumps: Vec<(Vec2, (i32, i32))> = Vec::new();
    let mut has_active_water_pump = false;
    let mut power_poles: Vec<(Vec2, (i32, i32))> = Vec::new();
    let mut ammo_depots = Vec::new();
    let mut powered_bldg_positions = Vec::new();
    let mut underpowered_positions = Vec::new();

    let mut light_ammo_stock = 0.0_f32;
    let mut light_shell_stock = 0.0_f32;
    let mut exp_shell_stock = 0.0_f32;
    let mut red_metal = hub_metal;
    let mut red_armor_plates = 0.0_f32;
    let mut metal_starved_factories = 0usize;
    let mut saturated_smelters = 0usize;
    let mut saturated_recyclers = 0usize;

    let mut metal_wh_count = 0usize;
    let mut metal_wh_full_count = 0usize;
    let mut comp_wh_count = 0usize;
    let mut comp_wh_full_count = 0usize;

    for (e, f, b, tf, pstatus, inv, fac_state, prod_paused, half_opt, pump_opt, _, pole_opt) in
        bldgs_q.iter()
    {
        let p = tf.translation.truncate();
        let bhalf = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| b.kind.half_extents(cfg));
        occupied_boxes.push((p, bhalf));
        if *f != Faction::Red {
            continue;
        }
        *bldg_counts.entry(b.kind).or_insert(0) += 1;
        red_armor_plates += inv.amount(ResourceKind::ArmorPlate);
        if matches!(
            b.kind,
            BuildingKind::Warehouse | BuildingKind::Smelter | BuildingKind::Factory
        ) {
            red_metal += inv.amount(ResourceKind::Metal);
        }

        if b.kind.requires_power() {
            powered_bldg_positions.push(p);
            if pstatus.efficiency < 0.95 {
                underpowered_positions.push(p);
            }
        }

        match b.kind {
            BuildingKind::PowerPlant => power_plants.push(p),
            BuildingKind::WaterPump => {
                if let Some(wp) = pump_opt
                    && wp.has_water
                {
                    let lpos = build_grid_to_world(wp.land_cell.0, wp.land_cell.1, cfg);
                    water_pumps.push((lpos, wp.land_cell));
                    has_active_water_pump = true;
                }
            }
            BuildingKind::PowerPole => {
                let cell = pole_opt
                    .map(|pn| pn.cell)
                    .unwrap_or_else(|| world_to_build_grid(p, cfg));
                power_poles.push((p, cell));
            }
            BuildingKind::Smelter => {
                if inv.amount(ResourceKind::Ore) >= 45.0 {
                    saturated_smelters += 1;
                }
            }
            BuildingKind::RecyclingPlant => {
                if inv.amount(ResourceKind::Scrap) >= 45.0 {
                    saturated_recyclers += 1;
                }
            }
            BuildingKind::Warehouse => {
                built_warehouses += 1;
                let is_full = inv.total() >= inv.capacity * 0.75;
                match ai
                    .warehouse_roles
                    .get(&e)
                    .copied()
                    .unwrap_or(AiWarehouseRole::Metal)
                {
                    AiWarehouseRole::Metal => {
                        metal_wh_count += 1;
                        if is_full {
                            metal_wh_full_count += 1;
                        }
                    }
                    AiWarehouseRole::Components => {
                        comp_wh_count += 1;
                        if is_full {
                            comp_wh_full_count += 1;
                        }
                    }
                }
            }
            BuildingKind::AmmoDepot => {
                ammo_depots.push(p);
                light_ammo_stock += inv.amount(ResourceKind::LightAmmo);
                light_shell_stock += inv.amount(ResourceKind::LightShell);
                exp_shell_stock += inv.amount(ResourceKind::ExplodingShell);
            }
            BuildingKind::SupplyCache => {
                ammo_depots.push(p);
                light_ammo_stock += inv.amount(ResourceKind::LightAmmo);
                light_shell_stock += inv.amount(ResourceKind::LightShell);
                exp_shell_stock += inv.amount(ResourceKind::ExplodingShell);
            }
            BuildingKind::Factory => {
                built_factories += 1;
                let paused = prod_paused.is_some_and(|pp| pp.0);
                if !paused && let Some(rec) = fac_state.and_then(|fs| fs.effective_recipe()) {
                    let need_m = rec.metal_input_needed(cfg);
                    if need_m > 0.0 && inv.amount(ResourceKind::Metal) < need_m {
                        metal_starved_factories += 1;
                    }
                }
            }
            _ => {}
        }
    }

    let mut red_queued_sites = 0usize;
    let mut pending_power_plants = 0usize;
    let mut pending_power_demand = 0.0_f32;
    for (f, tf, site, half_opt, pump_opt, _, pole_opt) in sites_q.iter() {
        let p = tf.translation.truncate();
        let shalf = half_opt
            .map(|h| h.0)
            .unwrap_or_else(|| site.kind.half_extents(cfg));
        occupied_boxes.push((p, shalf));
        if *f == Faction::Red && !site.cancelled {
            // Cheap Pipe tiles don't stall Red's concurrent building site budget
            if site.kind != BuildingKind::Pipe {
                red_queued_sites += 1;
            }
            if site.kind == BuildingKind::PowerPlant {
                pending_power_plants += 1;
                power_plants.push(p);
            } else if site.kind == BuildingKind::WaterPump {
                if let Some(wp) = pump_opt {
                    let lpos = build_grid_to_world(wp.land_cell.0, wp.land_cell.1, cfg);
                    water_pumps.push((lpos, wp.land_cell));
                    has_active_water_pump = true;
                }
            } else if site.kind == BuildingKind::PowerPole {
                let cell = pole_opt
                    .map(|pn| pn.cell)
                    .unwrap_or_else(|| world_to_build_grid(p, cfg));
                power_poles.push((p, cell));
            } else if site.kind.requires_power() {
                pending_power_demand += site.kind.stats(cfg).power_draw;
                powered_bldg_positions.push(p);
            }
            *bldg_counts.entry(site.kind).or_insert(0) += 1;
        }
    }

    let pole_cover_r = cfg.buildings.power_pole.service_radius;
    let wire_max = cfg.buildings.power_pole.wire_max_distance.max(80.0);
    let mut uncovered_powered_positions: Vec<Vec2> = powered_bldg_positions
        .iter()
        .copied()
        .filter(|&bp| {
            !power_poles
                .iter()
                .any(|&(pp, _)| pp.distance(bp) <= pole_cover_r - 4.0)
        })
        .collect();
    // Ensure every PowerPlant is wired into at least one PowerPole within `wire_max_distance`
    for &plant_pos in &power_plants {
        if !power_poles
            .iter()
            .any(|&(pp, _)| pp.distance(plant_pos) <= wire_max - 8.0)
        {
            uncovered_powered_positions.push(plant_pos);
        }
    }

    let lights = drone_counts
        .get(&DroneKind::LightCombat)
        .copied()
        .unwrap_or(0);
    let heavies = drone_counts
        .get(&DroneKind::HeavyCombat)
        .copied()
        .unwrap_or(0);
    let artys = drone_counts
        .get(&DroneKind::Artillery)
        .copied()
        .unwrap_or(0);

    AiWorldEval {
        hub_pos,
        drone_counts,
        bldg_counts,
        built_factories,
        built_warehouses,
        red_queued_sites,
        pending_power_plants,
        pending_power_demand,
        lights,
        heavies,
        artys,
        total_workers,
        waiting_light_ammo,
        waiting_light_shell,
        waiting_exp_shell,
        light_ammo_stock,
        light_shell_stock,
        exp_shell_stock,
        red_metal,
        red_armor_plates,
        metal_starved_factories,
        saturated_smelters,
        saturated_recyclers,
        metal_warehouses_full: metal_wh_count > 0 && metal_wh_full_count == metal_wh_count,
        comp_warehouses_full: comp_wh_count > 0 && comp_wh_full_count == comp_wh_count,
        revealed_scrap_nodes,
        revealed_ore_nodes,
        nearest_resource_pos,
        power_plants,
        water_pumps,
        has_active_water_pump,
        power_poles,
        uncovered_powered_positions,
        ammo_depots,
        powered_bldg_positions,
        underpowered_positions,
        occupied_circles,
        occupied_boxes,
    }
}
