use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::config::GameConfig;
use crate::core::{MatchResetWorld, SimSet};
use crate::fog::FogOfWar;
use crate::map::{
    clamp_to_map, overlaps_ore_deposit, snap_building_to_grid, spawn_construction_site,
};
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

#[derive(SystemParam)]
struct EnemyAiNodes<'w, 's> {
    ore_q: Query<'w, 's, (&'static Transform, &'static OreDeposit)>,
    scrap_q: Query<'w, 's, (&'static Transform, &'static ScrapHeap)>,
}

#[derive(Resource, Default)]
pub struct EnemyAiState {
    pub timer: f32,
    pub elapsed: f32,
}

pub struct EnemyAiPlugin;

impl Plugin for EnemyAiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EnemyAiState>()
            .add_observer(on_match_reset_ai)
            .add_systems(FixedUpdate, run_enemy_ai.in_set(SimSet::Ai));
    }
}

fn on_match_reset_ai(_trigger: On<MatchResetWorld>, mut ai: ResMut<EnemyAiState>) {
    *ai = EnemyAiState::default();
}

type EnemyAiBuildingQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Faction,
        &'static Building,
        &'static Transform,
        &'static PowerStatus,
        &'static mut Inventory,
        Option<&'static mut FactoryState>,
        Option<&'static mut ProductionPaused>,
    ),
    Without<Drone>,
>;

#[allow(clippy::too_many_arguments)]
fn run_enemy_ai(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<GameConfig>,
    fog: Res<FogOfWar>,
    power_sum: Res<PowerSummary>,
    territory: Res<TerritoryState>,
    mut ai: ResMut<EnemyAiState>,
    mut queue_counter: ResMut<BuildQueueCounter>,
    nodes: EnemyAiNodes,
    mut hub_q: Query<(&Faction, &Transform, &mut HubState, &Inventory), With<Drone>>,
    drones_q: Query<(&Faction, &Drone, &Health, Option<&CombatUnit>)>,
    sites_q: Query<(&Faction, &Transform, &ConstructionSite)>,
    mut bldgs_q: EnemyAiBuildingQuery,
) {
    let dt = time.delta_secs();
    ai.elapsed += dt;
    ai.timer += dt;
    if ai.timer < cfg.enemy_ai.decision_interval {
        return;
    }
    ai.timer = 0.0;

    // -------------------------------------------------------------------------
    // 1. Move Red Hub near starting scrap heap / ore deposit & deploy into Building mode
    // -------------------------------------------------------------------------
    let mut red_hub_pos: Option<Vec2> = None;
    let mut red_hub_deployed = false;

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
        .collect();

    let node_radius = cfg.map.ore_deposit_radius.max(cfg.map.scrap_heap_radius);

    for (faction, tf, mut hstate, _inv) in hub_q.iter_mut() {
        if *faction != Faction::Red {
            continue;
        }
        let pos = tf.translation.truncate();
        red_hub_pos = Some(pos);

        if hstate.mode == HubMode::Vehicle {
            let on_node = overlaps_ore_deposit(
                pos,
                cfg.drones.hub.body_radius,
                node_radius,
                all_node_positions.iter().copied(),
            );
            // Find nearest revealed scrap heap or ore deposit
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
    // 2. Tally Red's current units & buildings (built + queued)
    // -------------------------------------------------------------------------
    let mut drone_counts = std::collections::HashMap::<DroneKind, usize>::new();
    let mut red_waiting_for_ammo = 0usize;
    for (f, d, h, combat) in drones_q.iter() {
        if *f == Faction::Red && !h.is_destroyed() {
            *drone_counts.entry(d.kind).or_insert(0) += 1;
            if let Some(c) = combat
                && !c.ready_to_deploy
            {
                red_waiting_for_ammo += 1;
            }
        }
    }
    let count_d = |k: DroneKind| drone_counts.get(&k).copied().unwrap_or(0);

    let mut bldg_counts = std::collections::HashMap::<BuildingKind, usize>::new();
    let mut occupied_boxes: Vec<(Vec2, Vec2)> = Vec::new();
    let mut occupied_circles: Vec<(Vec2, f32)> = vec![(hub_pos, cfg.drones.hub.body_radius + 12.0)];
    for &np in &all_node_positions {
        occupied_circles.push((np, node_radius + 14.0));
    }
    let has_revealed_scrap = nodes.scrap_q.iter().any(|(stf, s)| {
        s.remaining > 10.0 && fog.is_revealed(Faction::Red, stf.translation.truncate())
    });
    let has_revealed_ore = nodes.ore_q.iter().any(|(otf, o)| {
        o.remaining > 10.0 && fog.is_revealed(Faction::Red, otf.translation.truncate())
    });
    let nearest_resource_pos: Option<Vec2> = nodes
        .scrap_q
        .iter()
        .filter(|(_, s)| s.remaining > 10.0)
        .map(|(stf, _)| stf.translation.truncate())
        .chain(
            nodes
                .ore_q
                .iter()
                .filter(|(_, o)| o.remaining > 10.0)
                .map(|(otf, _)| otf.translation.truncate()),
        )
        .min_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)));

    let mut power_plants: Vec<Vec2> = Vec::new();
    let mut ammo_depots: Vec<Vec2> = Vec::new();
    let mut powered_bldg_positions: Vec<Vec2> = Vec::new();
    let mut underpowered_positions: Vec<Vec2> = Vec::new();
    let mut depot_ammo = std::collections::HashMap::<ResourceKind, f32>::new();
    let mut red_armor_plates = 0.0_f32;
    let mut red_queued_sites = 0usize;
    let mut pending_power_plants = 0usize;
    let mut pending_power_demand = 0.0_f32;

    for (f, b, tf, pstatus, inv, _, _) in bldgs_q.iter() {
        let p = tf.translation.truncate();
        occupied_boxes.push((p, b.kind.half_extents(&cfg)));
        if *f == Faction::Red {
            *bldg_counts.entry(b.kind).or_insert(0) += 1;
            red_armor_plates += inv.amount(ResourceKind::ArmorPlate);
            if b.kind == BuildingKind::PowerPlant {
                power_plants.push(p);
            }
            if b.kind.requires_power() {
                powered_bldg_positions.push(p);
                if pstatus.efficiency < 0.95 {
                    underpowered_positions.push(p);
                }
            }
            if matches!(b.kind, BuildingKind::AmmoDepot | BuildingKind::SupplyCache) {
                ammo_depots.push(p);
                for &ak in &ResourceKind::ACTIVE_AMMO_TYPES {
                    *depot_ammo.entry(ak).or_insert(0.0) += inv.amount(ak);
                }
            }
        }
    }
    for (f, tf, site) in sites_q.iter() {
        occupied_boxes.push((tf.translation.truncate(), site.kind.half_extents(&cfg)));
        if *f == Faction::Red {
            red_queued_sites += 1;
            if site.kind == BuildingKind::PowerPlant {
                pending_power_plants += 1;
            } else if site.kind.requires_power() {
                pending_power_demand += site.kind.stats(&cfg).power_draw;
            }
            *bldg_counts.entry(site.kind).or_insert(0) += 1;
        }
    }
    let count_b = |k: BuildingKind| bldg_counts.get(&k).copied().unwrap_or(0);

    // -------------------------------------------------------------------------
    // 3. Hub production queue: bootstrap 1 Constructor, 2 Harvesters, 2 Transports,
    //    then pause extra worker scaling until an initial LightCombat wave is out
    //    so the Hub doesn't starve the Factory for Metal.
    // -------------------------------------------------------------------------
    let lights_now = count_d(DroneKind::LightCombat);
    let heavies_now = count_d(DroneKind::HeavyCombat);
    let harvesters_now = count_d(DroneKind::Harvester);
    let miners_now = count_d(DroneKind::Miner);
    let transports_now = count_d(DroneKind::Transport);
    let constructors_now = count_d(DroneKind::Constructor);
    let gatherers_now = harvesters_now + miners_now;

    let hub_target = if constructors_now < 1 {
        Some(DroneKind::Constructor)
    } else if harvesters_now < 1 {
        Some(DroneKind::Harvester)
    } else if transports_now < 2.min(cfg.enemy_ai.target_transports) {
        Some(DroneKind::Transport)
    } else if harvesters_now < 2.min(cfg.enemy_ai.target_harvesters) {
        Some(DroneKind::Harvester)
    } else if lights_now < 3 {
        // Hold further worker scaling until the Factory outputs our opening combat screen
        None
    } else if transports_now < 3.min(cfg.enemy_ai.target_transports) {
        Some(DroneKind::Transport)
    } else if constructors_now < cfg.enemy_ai.target_constructors {
        Some(DroneKind::Constructor)
    } else if transports_now < cfg.enemy_ai.target_transports
        && (transports_now <= gatherers_now + 1
            || (harvesters_now >= cfg.enemy_ai.target_harvesters
                && (!has_revealed_ore || miners_now >= cfg.enemy_ai.target_miners)))
    {
        // Interleave Transports with Harvesters/Miners so hauling keeps pace with recycling + smelting
        Some(DroneKind::Transport)
    } else if has_revealed_scrap && harvesters_now < cfg.enemy_ai.target_harvesters {
        Some(DroneKind::Harvester)
    } else if has_revealed_ore && miners_now < cfg.enemy_ai.target_miners {
        Some(DroneKind::Miner)
    } else {
        None
    };
    if let Some(worker_kind) = hub_target {
        for (f, _, mut hs, _) in hub_q.iter_mut() {
            if *f == Faction::Red && hs.build_queue.is_empty() {
                hs.build_queue.push_back(worker_kind);
            }
        }
    }

    // -------------------------------------------------------------------------
    // 4. Structure placement progression (cap concurrent queued sites to 2, react
    //    to BOTH global and local power deficits without queueing duplicate Power
    //    Plants, and let DroneFactory produce opening LightCombat before expanding)
    // -------------------------------------------------------------------------
    let has_bootstrap_econ = harvesters_now >= 1 && transports_now >= 1;
    let projected_supply =
        power_sum.red_supply + pending_power_plants as f32 * cfg.buildings.power_plant.power_output;
    let projected_demand = power_sum.red_demand + pending_power_demand;
    let needs_power = pending_power_plants == 0
        && (projected_demand > projected_supply * 0.70 || !underpowered_positions.is_empty())
        && count_b(BuildingKind::PowerPlant) < 6;

    if red_queued_sites < 2 {
        let next_building: Option<BuildingKind> = if count_b(BuildingKind::PowerPlant) == 0 {
            Some(BuildingKind::PowerPlant)
        } else if count_b(BuildingKind::RecyclingPlant) == 0 {
            Some(BuildingKind::RecyclingPlant)
        } else if count_b(BuildingKind::Smelter) == 0 {
            Some(BuildingKind::Smelter)
        } else if !has_bootstrap_econ {
            // Hold Hub metal until the first Harvester & Transport are spawned
            None
        } else if needs_power {
            Some(BuildingKind::PowerPlant)
        } else if count_b(BuildingKind::Factory) == 0 {
            // Factory #1: dedicated Drones production
            Some(BuildingKind::Factory)
        } else if lights_now < 2 {
            // Let the first 2 LightCombat drones build before spending metal on support buildings
            // (Hub starts with 160 LightAmmo and an emergency recharge bay).
            None
        } else if count_b(BuildingKind::Warehouse) == 0 {
            Some(BuildingKind::Warehouse)
        } else if lights_now < 3 {
            // Finish the opening 3-drone combat screen before spending metal on Factory #2 & support buildings
            None
        } else if count_b(BuildingKind::Factory) < 2 {
            // Factory #2: dedicated Ammo production
            Some(BuildingKind::Factory)
        } else if count_b(BuildingKind::RechargeStation) == 0 {
            Some(BuildingKind::RechargeStation)
        } else if count_b(BuildingKind::SupplyCache) == 0 {
            Some(BuildingKind::SupplyCache)
        } else if count_b(BuildingKind::AmmoDepot) == 0 {
            Some(BuildingKind::AmmoDepot)
        } else if count_b(BuildingKind::RecyclingPlant) < 2 && harvesters_now >= 2 {
            Some(BuildingKind::RecyclingPlant)
        } else if count_b(BuildingKind::Smelter) < 2 && gatherers_now >= 2 {
            Some(BuildingKind::Smelter)
        } else if count_b(BuildingKind::Warehouse) < 2 && gatherers_now >= 2 {
            Some(BuildingKind::Warehouse)
        } else if count_b(BuildingKind::Factory) < 3 && lights_now >= 6 {
            // Factory #3: dedicated Armor Plate production for Heavy Combat drones
            Some(BuildingKind::Factory)
        } else if count_b(BuildingKind::AmmoDepot) < 2 && (lights_now >= 6 || heavies_now >= 1) {
            Some(BuildingKind::AmmoDepot)
        } else if count_b(BuildingKind::Factory) < 4
            && (lights_now >= 8 || heavies_now >= 1 || red_waiting_for_ammo >= 4)
        {
            // Factory #4: second combat drone / shell ammo factory
            Some(BuildingKind::Factory)
        } else if count_b(BuildingKind::RepairStation) == 0 && lights_now >= 6 {
            Some(BuildingKind::RepairStation)
        } else if count_b(BuildingKind::ParkingStation) == 0 && lights_now >= 7 {
            Some(BuildingKind::ParkingStation)
        } else if count_b(BuildingKind::Trench) < 6 && lights_now >= 8 {
            Some(BuildingKind::Trench)
        } else {
            None
        };

        if let Some(kind) = next_building {
            let pp_service = cfg.buildings.power_plant.service_radius;
            let anchor = match kind {
                BuildingKind::Trench => {
                    // Place trench near enemy-facing perimeter
                    let front = territory.front(Faction::Red);
                    if !front.sectors.is_empty() {
                        let trench_idx = count_b(BuildingKind::Trench);
                        let sector = (15 + (trench_idx % 7)) % front.sectors.len();
                        front.sector_point(sector, -18.0)
                    } else {
                        hub_pos + Vec2::new(-240.0, 0.0)
                    }
                }
                BuildingKind::PowerPlant => {
                    if !underpowered_positions.is_empty() {
                        let sum = underpowered_positions
                            .iter()
                            .copied()
                            .fold(Vec2::ZERO, |a, b| a + b);
                        sum / underpowered_positions.len() as f32
                    } else if !powered_bldg_positions.is_empty() {
                        let sum = powered_bldg_positions
                            .iter()
                            .copied()
                            .fold(Vec2::ZERO, |a, b| a + b);
                        sum / powered_bldg_positions.len() as f32
                    } else if let Some(res_pos) = nearest_resource_pos {
                        res_pos.lerp(hub_pos, 0.5)
                    } else {
                        hub_pos + Vec2::new(-70.0, 110.0)
                    }
                }
                BuildingKind::RecyclingPlant | BuildingKind::Smelter => {
                    // Keep powered processing buildings near both the resource-Hub axis AND a Power Plant
                    let econ_anchor = if let Some(res_pos) = nearest_resource_pos {
                        res_pos.lerp(hub_pos, 0.45)
                    } else {
                        hub_pos + Vec2::new(-90.0, -90.0)
                    };
                    if let Some(near_pp) = power_plants.iter().copied().min_by(|a, b| {
                        econ_anchor
                            .distance(*a)
                            .total_cmp(&econ_anchor.distance(*b))
                    }) {
                        econ_anchor.lerp(near_pp, 0.45)
                    } else {
                        econ_anchor
                    }
                }
                BuildingKind::Warehouse => {
                    if let Some(res_pos) = nearest_resource_pos {
                        res_pos.lerp(hub_pos, 0.45)
                    } else {
                        hub_pos + Vec2::new(-90.0, -90.0)
                    }
                }
                BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
                    // Stage Ammo Depots & Supply Caches on the front (west) edge of Red's base so
                    // waiting combat drones never clog worker roads around the Hub & resource nodes.
                    let y_off = if ammo_depots.is_empty() {
                        145.0
                    } else {
                        -145.0
                    };
                    hub_pos + Vec2::new(-245.0, y_off)
                }
                BuildingKind::Factory => {
                    // Anchor Factories near Power Plants (and toward Ammo Depots once 2+ exist)
                    if count_b(BuildingKind::Factory) == 1 {
                        if let Some(&dp) = ammo_depots.first() {
                            let near_pp = power_plants
                                .iter()
                                .copied()
                                .min_by(|a, b| dp.distance(*a).total_cmp(&dp.distance(*b)))
                                .unwrap_or(hub_pos);
                            dp.lerp(near_pp, 0.5)
                        } else {
                            power_plants
                                .iter()
                                .copied()
                                .min_by(|a, b| {
                                    hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b))
                                })
                                .unwrap_or(hub_pos)
                        }
                    } else {
                        power_plants
                            .iter()
                            .copied()
                            .min_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)))
                            .unwrap_or(hub_pos)
                    }
                }
                _ => {
                    // Production & service buildings: anchor near Power Plant well inside map
                    power_plants
                        .iter()
                        .copied()
                        .min_by(|a, b| hub_pos.distance(*a).total_cmp(&hub_pos.distance(*b)))
                        .unwrap_or(hub_pos)
                }
            };

            let (min_r, max_r) = match kind {
                BuildingKind::Trench => (15.0, 90.0),
                BuildingKind::PowerPlant => (55.0, 280.0),
                BuildingKind::AmmoDepot | BuildingKind::SupplyCache => (45.0, 240.0),
                _ if kind.requires_power() && !power_plants.is_empty() => (85.0, 340.0),
                _ => (110.0, 360.0),
            };

            let require_power_cover = if kind.requires_power() && !power_plants.is_empty() {
                Some((power_plants.as_slice(), pp_service - 20.0))
            } else {
                None
            };

            if let Some(spot) = find_build_spot(
                anchor,
                kind,
                min_r,
                max_r,
                &occupied_circles,
                &occupied_boxes,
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
    // 5. Assign unified Factories across Drones, Ammo, and Metals (Armor Plates)
    //    to minimize cross-section retooling downtime.
    // -------------------------------------------------------------------------
    let lights = count_d(DroneKind::LightCombat);
    let heavies = count_d(DroneKind::HeavyCombat);
    let artys = count_d(DroneKind::Artillery);
    let built_factories = bldgs_q
        .iter()
        .filter(|(f, b, _, _, _, _, _)| **f == Faction::Red && b.kind == BuildingKind::Factory)
        .count();

    let heavy_plate_cost = cfg.drones.heavy_combat.armor_plate_cost;
    let has_plates_for_heavy = red_armor_plates >= heavy_plate_cost;
    let ready_for_heavy = lights >= 6 && built_factories >= 3 && has_plates_for_heavy;
    let ready_for_arty = lights >= 7 && built_factories >= 3;

    let desired_factory_drone = if lights < 4 {
        // Establish an early defensive/expanding Light Combat screen first
        DroneKind::LightCombat
    } else if count_d(DroneKind::Recharge) < 1 {
        DroneKind::Recharge
    } else if count_d(DroneKind::Supply) < 1
        && (count_b(BuildingKind::AmmoDepot) > 0 || count_b(BuildingKind::SupplyCache) > 0)
    {
        DroneKind::Supply
    } else if count_d(DroneKind::Repair) < 1 {
        DroneKind::Repair
    } else if count_d(DroneKind::Hauler) < cfg.enemy_ai.target_haulers
        && count_b(BuildingKind::RepairStation) > 0
    {
        DroneKind::Hauler
    } else if lights >= 8 && count_d(DroneKind::Recharge) < cfg.enemy_ai.target_recharge_drones {
        DroneKind::Recharge
    } else if lights >= 8
        && count_d(DroneKind::Supply) < cfg.enemy_ai.target_supply_drones
        && (count_b(BuildingKind::AmmoDepot) > 0 || count_b(BuildingKind::SupplyCache) > 0)
    {
        DroneKind::Supply
    } else if lights >= 10 && count_d(DroneKind::Repair) < cfg.enemy_ai.target_repair_drones {
        DroneKind::Repair
    } else if ready_for_heavy
        && lights >= cfg.enemy_ai.heavy_per_lights
        && heavies < lights / cfg.enemy_ai.heavy_per_lights.max(1)
    {
        DroneKind::HeavyCombat
    } else if ready_for_arty
        && lights >= cfg.enemy_ai.artillery_per_lights
        && artys < lights / cfg.enemy_ai.artillery_per_lights.max(1)
    {
        DroneKind::Artillery
    } else {
        DroneKind::LightCombat
    };

    // Ammo stockpile snapshot
    let light_ammo = depot_ammo
        .get(&ResourceKind::LightAmmo)
        .copied()
        .unwrap_or(0.0);
    let light_shell = depot_ammo
        .get(&ResourceKind::LightShell)
        .copied()
        .unwrap_or(0.0);
    let exp_shell = depot_ammo
        .get(&ResourceKind::ExplodingShell)
        .copied()
        .unwrap_or(0.0);

    let built_warehouses = bldgs_q
        .iter()
        .filter(|(f, b, _, _, _, _, _)| **f == Faction::Red && b.kind == BuildingKind::Warehouse)
        .count();
    let mut fac_index = 0usize;
    let mut wh_index = 0usize;
    // Pause drone-producing Factories if unarmed combat drones start piling up waiting for ammo
    let throttle_drone_factories = red_waiting_for_ammo >= 5;

    for (f, b, _, _, mut inv, fac_state, prod_paused) in bldgs_q.iter_mut() {
        if *f != Faction::Red {
            continue;
        }
        if b.kind == BuildingKind::Warehouse {
            // When Red has 2+ Warehouses, reserve Warehouse #1 for refined/component resources
            // (exclude raw Ore & Scrap) so Miners/Harvesters can never fill all storage buffers with raw inputs.
            if built_warehouses >= 2
                && wh_index == 1
                && (inv.accepts(ResourceKind::Ore) || inv.accepts(ResourceKind::Scrap))
            {
                let mut mask = ResourceMask::EMPTY;
                mask.insert(ResourceKind::ScrapMetal);
                mask.insert(ResourceKind::Metal);
                mask.insert(ResourceKind::ArmorPlate);
                mask.insert(ResourceKind::BatteryPack);
                for &ak in &ResourceKind::ACTIVE_AMMO_TYPES {
                    mask.insert(ak);
                }
                inv.allowed_mask = Some(mask);
            }
            wh_index += 1;
        } else if b.kind == BuildingKind::Factory
            && let Some(mut fac) = fac_state
        {
            // Dedicated per-factory roles keep each factory inside one section:
            // #0 -> Drones, #1 -> Ammo, #2 -> Metals (Armor Plates), #3+ -> Drones / Shells
            let pick = match fac_index {
                0 => FactoryRecipe::Drone(desired_factory_drone),
                1 => {
                    let ammo_pick = if light_ammo >= 240.0 && artys > 0 && exp_shell < 45.0 {
                        ResourceKind::ExplodingShell
                    } else if light_ammo >= 240.0 && heavies > 0 && light_shell < 60.0 {
                        ResourceKind::LightShell
                    } else {
                        ResourceKind::LightAmmo
                    };
                    FactoryRecipe::Ammo(ammo_pick)
                }
                2 => FactoryRecipe::ArmorPlate,
                _ => {
                    if (artys > 0 && exp_shell < 70.0) || (heavies > 0 && light_shell < 100.0) {
                        let shell = if artys > 0 && exp_shell <= light_shell {
                            ResourceKind::ExplodingShell
                        } else {
                            ResourceKind::LightShell
                        };
                        FactoryRecipe::Ammo(shell)
                    } else if ready_for_heavy
                        && heavies < lights / cfg.enemy_ai.heavy_per_lights.max(1) + 1
                    {
                        FactoryRecipe::Drone(DroneKind::HeavyCombat)
                    } else if ready_for_arty
                        && artys < lights / cfg.enemy_ai.artillery_per_lights.max(1) + 1
                    {
                        FactoryRecipe::Drone(DroneKind::Artillery)
                    } else {
                        FactoryRecipe::Drone(DroneKind::LightCombat)
                    }
                }
            };

            let should_pause = match pick.section() {
                FactorySection::Drones => throttle_drone_factories,
                FactorySection::Metals => red_armor_plates >= 48.0,
                FactorySection::Ammo => false,
            };
            if let Some(mut pp) = prod_paused {
                pp.0 = should_pause;
            }

            // Never abort a batch mid-construction or during retooling downtime
            if fac.switch_timer <= 0.0 && fac.progress <= 0.01 && fac.selected != Some(pick) {
                fac.selected = Some(pick);
            }
            fac_index += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn find_build_spot(
    anchor: Vec2,
    kind: BuildingKind,
    min_r: f32,
    max_r: f32,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &[(Vec2, Vec2)],
    power_cover: Option<(&[Vec2], f32)>,
    cfg: &GameConfig,
) -> Option<Vec2> {
    // Always prioritize PowerPlant coverage first (trying wide 48u roads then 32u)
    // before ever falling back to uncovered spots.
    let half = kind.half_extents(cfg);
    let edge_margin = half.x.max(half.y) + 64.0;
    for require_power in [true, false] {
        if require_power && power_cover.is_none() {
            continue;
        }
        for &road_clearance in &[48.0_f32, 34.0_f32] {
            for ring in 0..8 {
                let r = min_r + (max_r - min_r) * (ring as f32 / 7.0);
                for step in 0..24 {
                    let angle = (step as f32 / 24.0) * std::f32::consts::TAU + ring as f32 * 0.19;
                    let raw = anchor + Vec2::from_angle(angle) * r;
                    let cand =
                        snap_building_to_grid(clamp_to_map(raw, cfg, edge_margin), kind, cfg);
                    // Reject points that got heavily squashed against the map edge
                    if cand.distance(raw) > cfg.map.build_grid_size * 1.5 + 12.0 {
                        continue;
                    }
                    if require_power
                        && let Some((plants, cover_r)) = power_cover
                        && !plants.iter().any(|p| p.distance(cand) <= cover_r)
                    {
                        continue;
                    }
                    let clear_circles = occupied_circles.iter().all(|&(op, or)| {
                        box_signed_distance(op, cand, half) >= or + road_clearance
                    });
                    let clear_boxes = occupied_boxes.iter().all(|&(bp, bhalf)| {
                        let dx = (cand.x - bp.x).abs() - (half.x + bhalf.x);
                        let dy = (cand.y - bp.y).abs() - (half.y + bhalf.y);
                        dx.max(dy) >= road_clearance
                    });
                    if clear_circles && clear_boxes {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}
