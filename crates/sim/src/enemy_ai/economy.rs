use bevy::prelude::*;
use std::collections::HashMap;

use crate::config::GameConfig;
use crate::enemy_ai::EnemyAiState;
use crate::enemy_ai::roles::{
    AiFactoryRole, AiWarehouseRole, count_depot_role, count_factory_role, count_warehouse_role,
};
use crate::map::{clamp_to_map, snap_building_to_grid};
use crate::power::PowerSummary;
use crate::territory::TerritoryState;
use crate::types::*;

/// Snapshot of Red's economy, combat readiness, and spatial layout for one AI decision tick.
pub struct AiWorldEval {
    pub hub_pos: Vec2,
    pub drone_counts: HashMap<DroneKind, usize>,
    pub bldg_counts: HashMap<BuildingKind, usize>,
    pub built_factories: usize,
    pub built_warehouses: usize,
    pub red_queued_sites: usize,
    pub pending_power_plants: usize,
    pub pending_power_demand: f32,
    pub lights: usize,
    pub heavies: usize,
    pub artys: usize,
    pub total_workers: usize,
    pub waiting_light_ammo: usize,
    pub waiting_light_shell: usize,
    pub waiting_exp_shell: usize,
    pub light_ammo_stock: f32,
    pub light_shell_stock: f32,
    pub exp_shell_stock: f32,
    pub red_metal: f32,
    pub red_armor_plates: f32,
    pub metal_starved_factories: usize,
    pub saturated_smelters: usize,
    pub saturated_recyclers: usize,
    pub metal_warehouses_full: bool,
    pub comp_warehouses_full: bool,
    pub revealed_scrap_nodes: Vec<Vec2>,
    pub revealed_ore_nodes: Vec<Vec2>,
    pub nearest_resource_pos: Option<Vec2>,
    pub power_plants: Vec<Vec2>,
    pub water_pumps: Vec<(Vec2, (i32, i32))>,
    pub has_active_water_pump: bool,
    pub power_poles: Vec<(Vec2, (i32, i32))>,
    pub uncovered_powered_positions: Vec<Vec2>,
    pub ammo_depots: Vec<Vec2>,
    pub powered_bldg_positions: Vec<Vec2>,
    pub underpowered_positions: Vec<Vec2>,
    pub occupied_circles: Vec<(Vec2, f32)>,
    pub occupied_boxes: Vec<(Vec2, Vec2)>,
}

impl AiWorldEval {
    pub fn count_d(&self, kind: DroneKind) -> usize {
        self.drone_counts.get(&kind).copied().unwrap_or(0)
    }

    pub fn count_b(&self, kind: BuildingKind) -> usize {
        self.bldg_counts.get(&kind).copied().unwrap_or(0)
    }
}

/// Picks the next worker for Red's Hub build queue (Hub can only build generalist Worker Drones).
pub fn pick_next_worker_for_hub(eval: &AiWorldEval, cfg: &GameConfig) -> Option<DroneKind> {
    let workers = eval.count_d(DroneKind::Worker);
    let harvesters = eval.count_d(DroneKind::Harvester);
    let miners = eval.count_d(DroneKind::Miner);
    let constructors = eval.count_d(DroneKind::Constructor);

    // Opening bootstrap: print 6 early Workers so Red builds, harvests Scrap & Wood, and hauls quickly
    // while keeping Metal & Battery Packs available for opening LightCombat drones.
    if workers < 6 {
        return Some(DroneKind::Worker);
    }
    if eval.lights < 2 {
        return None;
    }
    // Don't let Hub worker-printing siphon all Smelter Metal away from the opening LightCombat squad.
    if eval.lights < 4 && workers >= 8 {
        return None;
    }

    // Dynamic unbounded Worker scaling driven by active nodes & base size.
    let logistics_bldgs = eval.count_b(BuildingKind::Smelter)
        + eval.count_b(BuildingKind::RecyclingPlant)
        + eval.count_b(BuildingKind::Factory)
        + eval.count_b(BuildingKind::Warehouse)
        + eval.count_b(BuildingKind::AmmoDepot)
        + eval.count_b(BuildingKind::SupplyCache);

    // Account for drone labor stationed inside unpowered RecyclingPlant sorting bays (2 per plant).
    let recycling_staff = eval.count_b(BuildingKind::RecyclingPlant) * 2;
    let desired_workers = (6 + recycling_staff + (logistics_bldgs * 3) / 2).max(
        cfg.enemy_ai.target_constructors
            + cfg.enemy_ai.target_harvesters
            + cfg.enemy_ai.target_transports,
    );
    let _ = (harvesters, miners, constructors);
    if workers < desired_workers {
        Some(DroneKind::Worker)
    } else {
        None
    }
}

/// Picks the next building for Red to queue (no upper caps; driven by specialization and demand).
pub fn pick_next_building(
    ai: &EnemyAiState,
    eval: &AiWorldEval,
    power_sum: &PowerSummary,
    cfg: &GameConfig,
) -> Option<BuildingKind> {
    let workers = eval.count_d(DroneKind::Worker);
    let constructors = eval.count_d(DroneKind::Constructor) + workers / 2;
    let max_concurrent_sites = 2 + constructors / 3;
    if eval.red_queued_sites >= max_concurrent_sites {
        return None;
    }

    let harvesters = eval.count_d(DroneKind::Harvester);
    let miners = eval.count_d(DroneKind::Miner);
    let transports = eval.count_d(DroneKind::Transport);
    let gatherers = harvesters + miners + workers;
    let total_combat = eval.lights + eval.heavies + eval.artys;

    let has_bootstrap_econ = workers >= 2 || (harvesters >= 1 && transports >= 1);
    let projected_demand = power_sum.red_demand + eval.pending_power_demand;
    // Only request an extra PowerPlant when total generation capacity is genuinely approached
    // (coverage gaps are solved by PowerPoles, and unwatered/unfueled plants need pipes/wood).
    let built_plants_cap =
        eval.count_b(BuildingKind::PowerPlant) as f32 * cfg.buildings.power_plant.power_output;
    let needs_power_plant = eval.pending_power_plants == 0
        && eval.count_b(BuildingKind::PowerPlant) > 0
        && projected_demand > built_plants_cap * 0.94;

    // 1. Opening bootstrap sequence:
    //    RecyclingPlant FIRST (unpowered; staffed by Workers to recover Copper Wire from Scrap)
    //    -> WaterPump -> PowerPlant -> PowerPole (uses recovered Copper Wire) -> Smelter -> Factory
    if eval.count_b(BuildingKind::RecyclingPlant) == 0 {
        return Some(BuildingKind::RecyclingPlant);
    }
    let desired_water_pumps = ((eval.count_b(BuildingKind::PowerPlant).max(1) as f32
        * cfg.buildings.power_plant.water_consumption_rate)
        / cfg.buildings.water_pump.pump_rate.max(0.1))
    .ceil() as usize;
    if !eval.has_active_water_pump || eval.water_pumps.len() < desired_water_pumps {
        return Some(BuildingKind::WaterPump);
    }
    if eval.count_b(BuildingKind::PowerPlant) == 0 {
        return Some(BuildingKind::PowerPlant);
    }
    if eval.count_b(BuildingKind::PowerPole) == 0 {
        return Some(BuildingKind::PowerPole);
    }
    if !eval.uncovered_powered_positions.is_empty() {
        return Some(BuildingKind::PowerPole);
    }
    if eval.count_b(BuildingKind::Smelter) == 0 {
        return Some(BuildingKind::Smelter);
    }
    if !has_bootstrap_econ {
        return None;
    }
    if eval.count_b(BuildingKind::Factory) == 0 {
        // Factory #1: dedicated LightCombat
        return Some(BuildingKind::Factory);
    }
    if eval.lights < 2 {
        return None;
    }
    if eval.count_b(BuildingKind::Warehouse) == 0 {
        // Warehouse #1: Metal (+ early components until Warehouse #2 is built)
        return Some(BuildingKind::Warehouse);
    }
    if eval.lights < 3 {
        return None;
    }
    if eval.count_b(BuildingKind::Factory) < 2 {
        // Factory #2: dedicated LightAmmo
        return Some(BuildingKind::Factory);
    }
    if eval.count_b(BuildingKind::AmmoDepot) == 0 {
        // Depot #1: dedicated LightAmmo (Hub starts with 0 LightAmmo, so arm LightCombat early)
        return Some(BuildingKind::AmmoDepot);
    }
    if needs_power_plant {
        return Some(BuildingKind::PowerPlant);
    }
    if eval.lights < 4 {
        return None;
    }
    if eval.count_b(BuildingKind::SupplyCache) == 0 {
        // Dedicated BatteryPack staging cache for worker-class + LightCombat drones
        return Some(BuildingKind::SupplyCache);
    }
    if eval.count_b(BuildingKind::FuelingStation) == 0 {
        return Some(BuildingKind::FuelingStation);
    }

    // 2. Dynamic storage & processing scaling (no caps; driven by gatherers & actual saturation).
    //    Relieve full Warehouses (e.g. Copper Wire filling Components storage) BEFORE scaling
    //    additional Recycling Plants or Smelters so outputs never back up!
    let metal_whs = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Metal);
    let comp_whs = count_warehouse_role(&ai.warehouse_roles, AiWarehouseRole::Components);
    let has_pending_wh = eval.count_b(BuildingKind::Warehouse) > eval.built_warehouses;
    if !has_pending_wh
        && ((metal_whs > 0 && eval.metal_warehouses_full)
            || (comp_whs > 0 && eval.comp_warehouses_full))
    {
        return Some(BuildingKind::Warehouse);
    }

    let recyclers = eval.count_b(BuildingKind::RecyclingPlant);
    let smelters = eval.count_b(BuildingKind::Smelter);
    let desired_recyclers = if eval.revealed_scrap_nodes.is_empty() {
        recyclers
    } else {
        let by_harv = (harvesters + workers / 4).div_ceil(2).max(1);
        let extra = if eval.saturated_recyclers >= recyclers && eval.red_metal < 180.0 {
            1
        } else {
            0
        };
        by_harv.max(recyclers) + extra
    };
    let core_ready =
        eval.count_b(BuildingKind::Factory) >= 5 && eval.count_b(BuildingKind::AmmoDepot) >= 2;
    let recycler_limit = if core_ready {
        desired_recyclers
    } else {
        desired_recyclers.min(2)
    };
    if recyclers < recycler_limit {
        return Some(BuildingKind::RecyclingPlant);
    }

    let desired_smelters = {
        let by_flow = (recyclers + miners.div_ceil(2)).max(1);
        let extra = if eval.saturated_smelters >= smelters && eval.red_metal < 180.0 {
            1
        } else {
            0
        };
        by_flow.max(smelters) + extra
    };
    let smelter_limit = if core_ready {
        desired_smelters
    } else {
        desired_smelters.min(2)
    };
    if smelters < smelter_limit {
        return Some(BuildingKind::Smelter);
    }

    if eval.count_b(BuildingKind::Warehouse) < 2 && gatherers >= 2 {
        // Warehouse #2: dedicated Components (BatteryPack + ArmorPlate + CopperWire)
        return Some(BuildingKind::Warehouse);
    }

    // 3. Support infrastructure & specialized Factory tech tree
    if eval.count_b(BuildingKind::Factory) < 3 && eval.lights >= 4 {
        // Factory #3: SupportAndLight (Recharge, Supply, Repair, Hauler -> LightCombat)
        return Some(BuildingKind::Factory);
    }
    if eval.count_b(BuildingKind::RepairStation) == 0 && eval.lights >= 6 {
        return Some(BuildingKind::RepairStation);
    }
    if eval.count_b(BuildingKind::ParkingStation) == 0 && eval.lights >= 7 {
        return Some(BuildingKind::ParkingStation);
    }
    if eval.count_b(BuildingKind::LaunchStation) == 0 && eval.lights >= 7 {
        return Some(BuildingKind::LaunchStation);
    }

    // Heavy Combat branch: ArmorPlate Factory -> LightShell Depot -> LightShell Factory -> HeavyCombat Factory
    if eval.lights >= 6 {
        if count_factory_role(&ai.factory_roles, AiFactoryRole::ArmorPlate) == 0
            && eval.count_b(BuildingKind::Factory) < 4
        {
            return Some(BuildingKind::Factory);
        }
        if count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell) == 0
            && eval.count_b(BuildingKind::AmmoDepot) < 2
        {
            return Some(BuildingKind::AmmoDepot);
        }
        if eval.count_b(BuildingKind::Factory) < 5 {
            return Some(BuildingKind::Factory);
        }
        if eval.lights >= 12 && eval.count_b(BuildingKind::Factory) < 6 {
            return Some(BuildingKind::Factory);
        }
    }

    // Artillery branch: ExplodingShell Depot -> ExplodingShell Factory -> Artillery Factory
    if eval.lights >= 10 {
        if count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell) == 0
            && eval.count_b(BuildingKind::AmmoDepot) < 3
        {
            return Some(BuildingKind::AmmoDepot);
        }
        if eval.count_b(BuildingKind::Factory) < 8 {
            return Some(BuildingKind::Factory);
        }
    }

    // 4. Unbounded scaling of support stations, depots, trenches, and additional specialized Factories
    let diesel_drones = eval.count_d(DroneKind::Tanker)
        + eval.count_d(DroneKind::Supply)
        + eval.count_d(DroneKind::Repair)
        + eval.count_d(DroneKind::Hauler)
        + eval.lights
        + eval.heavies
        + eval.artys;
    if eval.count_b(BuildingKind::FuelingStation) < 1 + diesel_drones / 14 {
        return Some(BuildingKind::FuelingStation);
    }
    if eval.count_b(BuildingKind::SupplyCache) < 1 + (eval.lights + eval.total_workers) / 25 {
        return Some(BuildingKind::SupplyCache);
    }
    if eval.count_b(BuildingKind::RepairStation) < 1 + total_combat / 30 && eval.lights >= 6 {
        return Some(BuildingKind::RepairStation);
    }
    if eval.count_b(BuildingKind::ParkingStation) < 1 + eval.total_workers / 12 && eval.lights >= 7
    {
        return Some(BuildingKind::ParkingStation);
    }

    let light_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightAmmo);
    let shell_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::LightShell);
    let exp_d = count_depot_role(&ai.ammo_depot_roles, ResourceKind::ExplodingShell);
    let needs_extra_depot = (light_d > 0 && eval.lights > light_d * 35)
        || (shell_d > 0 && eval.heavies > shell_d * 14)
        || (exp_d > 0 && eval.artys > exp_d * 10);
    if needs_extra_depot {
        return Some(BuildingKind::AmmoDepot);
    }

    let target_trenches = if eval.lights >= 12 {
        6 + eval.lights / 20
    } else {
        0
    };
    if eval.count_b(BuildingKind::Trench) < target_trenches {
        return Some(BuildingKind::Trench);
    }

    // Unbounded Factory expansion whenever Metal is healthy, power is covered, and existing Factories are fed
    let ammo_bottleneck = eval.waiting_light_ammo >= 3
        || eval.waiting_light_shell >= 2
        || eval.waiting_exp_shell >= 2;
    if eval.lights >= 8
        && eval.underpowered_positions.is_empty()
        && ((eval.red_metal >= 160.0 && eval.metal_starved_factories <= 1)
            || (ammo_bottleneck && eval.red_metal >= 80.0))
    {
        return Some(BuildingKind::Factory);
    }

    None
}

pub fn pick_build_anchor(
    kind: BuildingKind,
    eval: &AiWorldEval,
    territory: &TerritoryState,
    battle_groups: Option<&crate::battle_groups::BattleGroupsState>,
    cfg: &GameConfig,
) -> Vec2 {
    let hub_pos = eval.hub_pos;
    let red_hold_centers: Vec<Vec2> = battle_groups
        .map(|bgs| {
            bgs.groups(Faction::Red)
                .iter()
                .filter(|g| g.has_hold_sector_line())
                .map(|g| {
                    let sum: Vec2 = g
                        .hold_sector_line
                        .iter()
                        .map(|&c| crate::battle_groups::sector_cell_center(c, cfg))
                        .sum();
                    sum / g.hold_sector_line.len().max(1) as f32
                })
                .collect()
        })
        .unwrap_or_default();

    match kind {
        BuildingKind::Trench => {
            if !red_hold_centers.is_empty() {
                let trench_idx = eval.count_b(BuildingKind::Trench);
                let pt = red_hold_centers[trench_idx % red_hold_centers.len()];
                let delta = pt - hub_pos;
                let max_trench_dist = 360.0;
                if delta.length() > max_trench_dist {
                    hub_pos + delta.normalize_or_zero() * max_trench_dist
                } else {
                    pt
                }
            } else {
                let fwd = territory.front(Faction::Red).normalized_front_dir();
                hub_pos + fwd * 240.0
            }
        }
        BuildingKind::PowerPlant => {
            if let Some(&(pump_pos, _)) = eval.water_pumps.first() {
                // Anchor PowerPlant close to the shoreline WaterPump so only a short Pipe is needed
                pump_pos.lerp(hub_pos, 0.22)
            } else if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.5)
            } else {
                hub_pos + Vec2::new(-70.0, 110.0)
            }
        }
        BuildingKind::Smelter => {
            // Anchor additional Smelters toward revealed Ore Deposits when available.
            let res_anchor = if eval.count_b(BuildingKind::Smelter) >= 2
                && !eval.revealed_ore_nodes.is_empty()
            {
                let idx = eval.count_b(BuildingKind::Smelter) % eval.revealed_ore_nodes.len();
                eval.revealed_ore_nodes[idx].lerp(hub_pos, 0.35)
            } else if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            };
            if let Some((near_pole, _)) = eval.power_poles.iter().copied().min_by(|a, b| {
                res_anchor
                    .distance(a.0)
                    .total_cmp(&res_anchor.distance(b.0))
            }) {
                res_anchor.lerp(near_pole, 0.55)
            } else {
                res_anchor
            }
        }
        BuildingKind::RecyclingPlant => {
            if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            }
        }
        BuildingKind::Warehouse => {
            if let Some(res_pos) = eval.nearest_resource_pos {
                res_pos.lerp(hub_pos, 0.45)
            } else {
                hub_pos + Vec2::new(-90.0, -90.0)
            }
        }
        BuildingKind::AmmoDepot | BuildingKind::SupplyCache => {
            let idx = eval.ammo_depots.len();
            let y_off = match idx % 3 {
                0 => 145.0,
                1 => -145.0,
                _ => 0.0,
            };
            let x_push = if !red_hold_centers.is_empty() {
                let avg_x = red_hold_centers.iter().map(|p| p.x).sum::<f32>()
                    / red_hold_centers.len() as f32;
                (avg_x + 160.0 - hub_pos.x).clamp(-450.0, -245.0)
            } else {
                -245.0
            };
            hub_pos + Vec2::new(x_push, y_off)
        }
        BuildingKind::Factory => {
            if eval.count_b(BuildingKind::Factory) == 1
                && let Some(&dp) = eval.ammo_depots.first()
            {
                let near_pole = eval
                    .power_poles
                    .iter()
                    .copied()
                    .min_by(|a, b| dp.distance(a.0).total_cmp(&dp.distance(b.0)))
                    .map(|(p, _)| p)
                    .unwrap_or(hub_pos);
                dp.lerp(near_pole, 0.5)
            } else if !eval.power_poles.is_empty() {
                let idx = eval.count_b(BuildingKind::Factory) % eval.power_poles.len();
                eval.power_poles[idx].0
            } else {
                hub_pos
            }
        }
        _ => eval
            .power_poles
            .iter()
            .copied()
            .min_by(|a, b| hub_pos.distance(a.0).total_cmp(&hub_pos.distance(b.0)))
            .map(|(p, _)| p)
            .unwrap_or(hub_pos),
    }
}

/// Searches expanding rings around `anchor` so Red's base can grow without hitting a hard footprint cap.
#[allow(clippy::too_many_arguments)]
pub fn find_build_spot(
    anchor: Vec2,
    kind: BuildingKind,
    min_r: f32,
    max_r: f32,
    occupied_circles: &[(Vec2, f32)],
    occupied_boxes: &[(Vec2, Vec2)],
    power_cover: Option<(&[Vec2], f32)>,
    cfg: &GameConfig,
) -> Option<Vec2> {
    let half = kind.half_extents(cfg);
    let edge_margin = half.x.max(half.y) + 64.0;
    let expanded_max_r = if kind == BuildingKind::Trench {
        max_r
    } else {
        (max_r * 3.0).min(1400.0)
    };

    for require_power in [true, false] {
        if require_power && power_cover.is_none() {
            continue;
        }
        for &road_clearance in &[48.0_f32, 34.0_f32] {
            let rings = if kind == BuildingKind::Trench { 8 } else { 18 };
            for ring in 0..rings {
                let t = ring as f32 / (rings - 1) as f32;
                let r = min_r + (expanded_max_r - min_r) * t;
                let steps = if r > max_r { 36 } else { 24 };
                for step in 0..steps {
                    let angle =
                        (step as f32 / steps as f32) * std::f32::consts::TAU + ring as f32 * 0.19;
                    let raw = anchor + Vec2::from_angle(angle) * r;
                    let cand =
                        snap_building_to_grid(clamp_to_map(raw, cfg, edge_margin), kind, cfg);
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
